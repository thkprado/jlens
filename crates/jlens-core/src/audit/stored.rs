//! Audits read back from the JSON they were written as.

use serde::Deserialize;
use serde::de::{Deserializer, Error, IgnoredAny};
use serde_json::{Map, Value as JsonValue};

use super::{
    AuditError, AuditNode, AuditTree, Branch, FilterAudit, MAX_TREE_DEPTH, OutcomeKind, drop_nodes,
};
use crate::ast::{NodeId, Span};
use crate::json::{FromObject, drop_json, parse_json_within, read_within};
use crate::value::MAX_NESTING;

/// The levels of a node's JSON: each of its tree is two, a node and the list that holds it, and
/// what nests the deepest is a value in the sample of a filter of the deepest node.
const NODE_LEVELS: usize = 2 * MAX_TREE_DEPTH + 2 + MAX_NESTING;

impl AuditTree {
    /// Reads an audit from the JSON it was written as, by `serde_json::to_string`, by `jlens eval
    /// --audit json` or by the package of another language, in this version of jlens or in an
    /// earlier one.
    ///
    /// `serde_json::from_str` stops at 127 levels, which the audit of 64 conditions joined by
    /// `and` passes, as each level of its tree is two of its JSON. This reads whatever an audit
    /// may hold, on a stack of any size, and [`drop_tree`](super::drop_tree) drops it so.
    ///
    /// ```
    /// use jlens_core::audit::{AuditOptions, AuditTree, explain};
    /// use jlens_core::{Bindings, Expression, Options};
    /// use serde_json::json;
    ///
    /// let checks: Vec<String> = (0..100).map(|n| format!("total > {n}")).collect();
    /// let expr = Expression::compile(&checks.join(" and ")).unwrap();
    /// let input = json!({"total": 250});
    /// let (_, audit) =
    ///     expr.evaluate_audited(Some(&input), &Bindings::new(), &Options::default(), &AuditOptions::decisions());
    /// let stored = serde_json::to_string(&audit).unwrap();
    /// assert!(serde_json::from_str::<AuditTree>(&stored).is_err());
    /// let read = AuditTree::from_json(&stored).unwrap();
    /// assert_eq!(explain(&read).to_string(), explain(&audit).to_string());
    /// ```
    pub fn from_json(text: &str) -> Result<AuditTree, serde_json::Error> {
        let mut json = parse_json_within(text, NODE_LEVELS + 1)?;
        // What nests deep is taken out, and put back in what the rest is read as.
        let root = json.get_mut("root").map(JsonValue::take);
        let result = (json.get_mut("header"))
            .and_then(|header| header.get_mut("result"))
            .map(JsonValue::take);
        let read = FromObject::<AuditTree>::deserialize(&json);
        drop_json(json);
        let read = match (read, root) {
            (Ok(FromObject(tree)), None | Some(JsonValue::Null)) => Ok(tree),
            (Ok(FromObject(tree)), Some(root)) => node(root).map(|root| AuditTree {
                root: Some(root),
                ..tree
            }),
            (Err(e), root) => {
                root.into_iter().for_each(drop_json);
                Err(e)
            }
        };
        match read {
            Ok(mut tree) => {
                tree.header.result = result;
                Ok(tree)
            }
            Err(e) => {
                result.into_iter().for_each(drop_json);
                Err(e)
            }
        }
    }
}

/// Reads a value that is there: `null` is itself, where an [`Option`] reads it as nothing. What is
/// undefined is not written.
pub(super) fn present<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<JsonValue>, D::Error> {
    read_within(deserializer, MAX_NESTING).map(Some)
}

/// A node reads its JSON whole, then that JSON without recursion, as deep as an audit nests.
impl<'de> Deserialize<'de> for AuditNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        node(read_within(deserializer, NODE_LEVELS)?).map_err(D::Error::custom)
    }
}

/// Reads a node and those it holds.
fn node(json: JsonValue) -> Result<AuditNode, serde_json::Error> {
    // The nodes read, each after the one that holds it, whose place it has, and those of one node
    // the last first; and those still to read, with the place of what holds them and their level.
    let mut read: Vec<(AuditNode, usize)> = Vec::new();
    let mut pending = vec![(json, 0, 1)];
    while let Some((json, parent, level)) = pending.pop() {
        let place = read.len();
        let failed = match one(json) {
            Ok((node, children)) => {
                read.push((node, parent));
                let deeper = !children.is_empty() && level == MAX_TREE_DEPTH;
                pending.extend(children.into_iter().map(|child| (child, place, level + 1)));
                deeper.then(|| {
                    serde_json::Error::custom(format!(
                        "an audit nests more than {MAX_TREE_DEPTH} levels deep"
                    ))
                })
            }
            Err(e) => Some(e),
        };
        if let Some(e) = failed {
            pending.into_iter().for_each(|(json, ..)| drop_json(json));
            drop_nodes(read.into_iter().map(|(node, _)| node).collect());
            return Err(e);
        }
    }
    loop {
        let Some((node, parent)) = read.pop() else {
            return Err(serde_json::Error::custom("no node"));
        };
        match read.get_mut(parent) {
            Some((parent, _)) => parent.children.push(node),
            None => return Ok(node),
        }
    }
}

/// Reads one node, and gives the JSON of those it holds.
fn one(json: JsonValue) -> Result<(AuditNode, Vec<JsonValue>), serde_json::Error> {
    let read = FromObject::<Flat>::deserialize(&json);
    let mut fields = match json {
        JsonValue::Object(fields) => fields,
        other => {
            drop_json(other);
            Map::new()
        }
    };
    let flat = match read {
        Ok(FromObject(flat)) => flat,
        Err(e) => {
            drop_json(JsonValue::Object(fields));
            return Err(e);
        }
    };
    let undefined = flat.undefined_operands;
    let operand = |(at, value): (usize, JsonValue)| match (value, undefined) {
        // An audit written before 0.41 does not tell which of these are undefined.
        (JsonValue::Null, None) => None,
        (JsonValue::Null, Some(undefined)) if undefined[at] => None,
        (value, _) => Some(value),
    };
    let operands = items(fields.remove("operands")).into_iter().enumerate();
    let filters = items(fields.remove("filters"));
    let filters = flat.filters.into_iter().zip(filters);
    let node = AuditNode {
        node: flat.node,
        kind: flat.kind,
        op: flat.op,
        span: flat.span,
        source: flat.source,
        label: flat.label,
        message: flat.message,
        check_id: flat.check_id,
        input: fields.remove("input"),
        output: fields.remove("output"),
        outcome: flat.outcome,
        error: flat.error,
        operands: operands.map(operand).collect::<Vec<_>>().try_into().ok(),
        short_circuited: flat.short_circuited,
        branch: flat.branch,
        binding: flat.binding,
        filters: filters.map(|(flat, json)| filter(flat, json)).collect(),
        children: Vec::new(),
    };
    let children = items(fields.remove("children"));
    drop_json(JsonValue::Object(fields));
    Ok((node, children))
}

fn filter(flat: FlatFilter, mut json: JsonValue) -> FilterAudit {
    let rejected = items(json.get_mut("rejected").map(JsonValue::take));
    drop_json(json);
    FilterAudit {
        node: flat.node,
        source: flat.source,
        label: flat.label,
        check_id: flat.check_id,
        tested: flat.tested,
        passed: flat.passed,
        rejected,
    }
}

/// The items of a field that is a list or is not there, as what [`Flat`] looked at is.
fn items(list: Option<JsonValue>) -> Vec<JsonValue> {
    match list {
        Some(JsonValue::Array(items)) => items,
        other => {
            other.into_iter().for_each(drop_json);
            Vec::new()
        }
    }
}

/// The fields of an [`AuditNode`], those that nest deep looked at and not read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Flat {
    node: NodeId,
    kind: String,
    op: Option<String>,
    span: Span,
    source: String,
    label: Option<String>,
    message: Option<String>,
    check_id: Option<String>,
    outcome: OutcomeKind,
    error: Option<AuditError>,
    #[serde(rename = "operands")]
    _operands: Option<[IgnoredAny; 2]>,
    undefined_operands: Option<[bool; 2]>,
    #[serde(default)]
    short_circuited: bool,
    branch: Option<Branch>,
    binding: Option<String>,
    #[serde(default)]
    filters: Vec<FlatFilter>,
    #[serde(rename = "children", default)]
    _children: Vec<IgnoredAny>,
}

/// The fields of a [`FilterAudit`], its sample looked at and not read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FlatFilter {
    node: NodeId,
    source: String,
    label: Option<String>,
    check_id: Option<String>,
    tested: usize,
    passed: usize,
    #[serde(rename = "rejected", default)]
    _rejected: Vec<IgnoredAny>,
}
