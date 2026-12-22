//! Evaluation logging and auditing (see ADR 0004).
//!
//! The evaluator reports what it does to a [`Tracer`]: it enters and leaves nodes, compares
//! operands, short-circuits `and`/`or`, takes conditional branches, binds variables and filters
//! sequences. Tracers turn these events into something useful:
//!
//! * [`AuditCollector`] builds an [`AuditTree`], which records how the result was reached with
//!   business labels from [annotations](crate::annotation). [`explain()`] summarizes it.
//! * [`JsonlTracer`] writes one JSON object per event, for offline analysis.
//! * `TracingTracer` (feature `tracing`) forwards events to the `tracing` crate.
//!
//! ```
//! use jlens_core::{Bindings, Expression, Options};
//! use jlens_core::audit::{AuditOptions, explain};
//! use serde_json::json;
//!
//! let expr = Expression::compile(
//!     r#"/** @label "Big order" */ total > 100 and /** @label "Known customer" */ customer != null"#,
//! ).unwrap();
//! let input = json!({"total": 250, "customer": null});
//! let (result, audit) =
//!     expr.evaluate_audited(Some(&input), &Bindings::new(), &Options::default(), &AuditOptions::decisions());
//! assert_eq!(result.unwrap(), Some(json!(false)));
//! let text = explain(&audit).to_string();
//! assert!(text.contains("✘ Known customer"));
//! ```

mod collector;
mod explain;
mod jsonl;
#[cfg(feature = "tracing")]
mod tracing_tracer;

pub use collector::AuditCollector;
pub use explain::{Explanation, ExplanationLine, explain};
pub use jsonl::JsonlTracer;
#[cfg(feature = "tracing")]
pub use tracing_tracer::TracingTracer;

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::ast::{Node, NodeId, Span};
use crate::error::Error;
use crate::json::clone_json;
use crate::value::{Inspect, MAX_NESTING, Value, nest};

/// Receives evaluation events. Every method has an empty default implementation.
///
/// Events nest: between `enter(node)` and the matching `exit(node)`, all events concern the
/// evaluation of `node` and of its descendants. The same node is entered many times when it is
/// evaluated for several items or inside a function called repeatedly.
pub trait Tracer {
    /// The evaluation starts.
    fn begin(&mut self, info: &EvalInfo) {
        let _ = info;
    }
    /// Evaluation of `node` against `input` starts.
    fn enter(&mut self, node: &Node, input: ValueRef<'_>) {
        let _ = (node, input);
    }
    /// Evaluation of `node` ends with a value or an error.
    fn exit(&mut self, node: &Node, outcome: Outcome<'_>) {
        let _ = (node, outcome);
    }
    /// A comparison (`=`, `!=`, `<`, `<=`, `>`, `>=`, `in`) is about to compare these operands.
    fn operands(&mut self, node: &Node, lhs: ValueRef<'_>, rhs: ValueRef<'_>) {
        let _ = (node, lhs, rhs);
    }
    /// The right side of `and`/`or` was not evaluated because the left side decided.
    fn short_circuit(&mut self, node: &Node) {
        let _ = node;
    }
    /// A conditional took a branch.
    fn branch(&mut self, node: &Node, taken: Branch) {
        let _ = (node, taken);
    }
    /// `$name := value` bound a variable.
    fn bind(&mut self, node: &Node, name: &str, value: ValueRef<'_>) {
        let _ = (node, name, value);
    }
    /// A predicate filter starts testing the items of a sequence.
    fn filter_begin(&mut self, predicate: &Node) {
        let _ = predicate;
    }
    /// A predicate filter tested one item.
    fn filter_item(&mut self, predicate: &Node, index: usize, item: ValueRef<'_>, passed: bool) {
        let _ = (predicate, index, item, passed);
    }
    /// A predicate filter finished.
    fn filter_end(&mut self, predicate: &Node) {
        let _ = predicate;
    }
    /// The steps the evaluation took, those a step limit counts (ADR 0018), given just before
    /// [`Tracer::end`].
    fn steps(&mut self, steps: u64) {
        let _ = steps;
    }
    /// The evaluation ended.
    fn end(&mut self, outcome: Outcome<'_>) {
        let _ = outcome;
    }
}

/// Facts about an evaluation, given to [`Tracer::begin`].
#[derive(Debug, Clone)]
pub struct EvalInfo<'a> {
    /// Source text of the expression.
    pub source: &'a str,
    /// The evaluation's timestamp (`$millis()`), in milliseconds since the epoch.
    pub timestamp: f64,
}

/// A read-only view of a run-time value.
#[derive(Clone, Copy)]
pub struct ValueRef<'a>(pub(crate) &'a dyn Inspect);

impl ValueRef<'_> {
    /// The value as JSON (`None` for undefined and functions, and for a value nested more than
    /// 1,000 levels deep).
    pub fn to_json(&self) -> Option<JsonValue> {
        self.0.to_json()
    }

    /// The value as JSON, truncated according to `limits`.
    pub fn capture(&self, limits: &CaptureLimits) -> Option<JsonValue> {
        self.0.capture(limits)
    }

    /// Whether the value is undefined.
    pub fn is_undefined(&self) -> bool {
        self.0.signature_symbol() == 'm'
    }

    /// The value if it is a boolean.
    pub fn as_bool(&self) -> Option<bool> {
        self.0.as_bool()
    }

    /// The JSONata type name (`string`, `number`, `boolean`, `null`, `array`, `object`,
    /// `function`, or `undefined`).
    pub fn type_name(&self) -> &'static str {
        match self.0.signature_symbol() {
            'm' => "undefined",
            'l' => "null",
            'b' => "boolean",
            'n' => "number",
            's' => "string",
            'a' => "array",
            'o' => "object",
            _ => "function",
        }
    }
}

impl std::fmt::Debug for ValueRef<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// How the evaluation of a node ended.
#[derive(Debug, Clone, Copy)]
pub enum Outcome<'a> {
    /// It produced a value (possibly undefined).
    Value(ValueRef<'a>),
    /// It raised an error.
    Error(&'a Error),
}

/// The branch taken by a conditional.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Branch {
    /// The condition held.
    Then,
    /// The condition did not hold and there is an `else` part.
    Else,
    /// The condition did not hold and there is no `else` part.
    None,
}

/// How much an [`AuditCollector`] records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditLevel {
    /// Nothing; the tree only has a header.
    Off,
    /// Only nodes that decide something: comparisons, `and`/`or`, conditionals, variable
    /// bindings, nodes producing booleans, filters, and annotated nodes.
    #[default]
    Decisions,
    /// Every evaluated node, with its input.
    Full,
}

/// The levels an [`AuditTree`] nests at most, its root included: a node that would make it
/// deeper, as in the audit of a deep recursion, is dropped as one past
/// [`CaptureLimits::max_nodes`] is, its recorded descendants going to its parent, and
/// `truncated` is set. Each level of the tree is two of its JSON form.
pub const MAX_TREE_DEPTH: usize = 250;

/// Bounds on what an audit captures, so that large inputs produce bounded audits.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureLimits {
    /// Items kept from an array (and fields from an object) in captured values.
    pub max_items: usize,
    /// Characters kept from a string, and from an object's key, in captured values.
    pub max_string: usize,
    /// Nesting depth kept in captured values.
    pub max_depth: usize,
    /// Rejected items kept as samples per filter.
    pub max_rejected: usize,
    /// Nodes recorded in the tree, the root included; past it, a node is dropped, its parent
    /// adopting its recorded descendants and filters, and `truncated` is set. It also bounds,
    /// with a floor of 10,000, the nodes being evaluated at once that an [`AuditCollector`]
    /// keeps: past them, as in a tail recursion of millions of calls, a node is not recorded,
    /// its filters going to the deepest node kept, and `truncated` is set.
    pub max_nodes: usize,
    /// Characters of source text kept per node.
    pub max_source: usize,
}

impl Default for CaptureLimits {
    fn default() -> Self {
        CaptureLimits {
            max_items: 10,
            max_string: 200,
            max_depth: 4,
            max_rejected: 5,
            max_nodes: 10_000,
            max_source: 200,
        }
    }
}

/// Settings for [`crate::Expression::evaluate_audited`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct AuditOptions {
    /// What to record.
    pub level: AuditLevel,
    /// Bounds on captured values and tree size.
    pub limits: CaptureLimits,
}

impl AuditOptions {
    /// Records decisions only (the default).
    pub fn decisions() -> Self {
        AuditOptions::default()
    }

    /// Records every evaluated node.
    pub fn full() -> Self {
        AuditOptions {
            level: AuditLevel::Full,
            ..AuditOptions::default()
        }
    }
}

/// The audit of one evaluation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditTree {
    /// What was evaluated, when, and how it ended.
    pub header: AuditHeader,
    /// The root of the recorded tree (absent with [`AuditLevel::Off`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<AuditNode>,
    /// Number of recorded nodes.
    pub node_count: usize,
    /// Whether nodes were dropped because of [`CaptureLimits::max_nodes`] or
    /// [`MAX_TREE_DEPTH`].
    pub truncated: bool,
}

/// The header of an [`AuditTree`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditHeader {
    /// `jlens-core` and its version.
    pub engine: String,
    /// FNV-1a 64-bit hash of the expression source, in hexadecimal.
    pub expression_hash: String,
    /// FNV-1a 64-bit hash of the input document's JSON text, in hexadecimal.
    pub input_hash: String,
    /// The evaluation timestamp in ISO 8601, as JavaScript's `toISOString` writes it: `$now()`
    /// for the years 0 to 9999, a sign and six digits for the others (`+010000-01-01T00:00:00.000Z`).
    pub timestamp: String,
    /// Wall-clock duration of the evaluation, in milliseconds.
    pub duration_ms: f64,
    /// The steps the evaluation took, which an untraced evaluation takes too: the number to
    /// compare with `Options::max_steps` (ADR 0018).
    #[serde(default)]
    pub steps: u64,
    /// The level the audit was recorded at.
    pub level: AuditLevel,
    /// The result of the evaluation (absent when undefined or on error).
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "deep::option"
    )]
    pub result: Option<JsonValue>,
    /// The error, if the evaluation failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<AuditError>,
}

// The result nests up to 1,000 levels, which `serde_json` clones by recursion (0.40 #57). Its
// drop is the compiler's, as an [`AuditNode`]'s: [`drop_tree`] avoids it.
impl Clone for AuditHeader {
    fn clone(&self) -> Self {
        let AuditHeader {
            engine,
            expression_hash,
            input_hash,
            timestamp,
            duration_ms,
            steps,
            level,
            result,
            error,
        } = self;
        AuditHeader {
            engine: engine.clone(),
            expression_hash: expression_hash.clone(),
            input_hash: input_hash.clone(),
            timestamp: timestamp.clone(),
            duration_ms: *duration_ms,
            steps: *steps,
            level: *level,
            result: result.as_ref().map(clone_json),
            error: error.clone(),
        }
    }
}

/// An error recorded in an audit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditError {
    /// The JSONata error code.
    pub code: String,
    /// The message.
    pub message: String,
}

impl From<&Error> for AuditError {
    fn from(e: &Error) -> Self {
        AuditError {
            code: e.code().to_owned(),
            message: e.message(),
        }
    }
}

/// The result kind of an audited node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutcomeKind {
    /// It produced `true`.
    True,
    /// It produced `false`.
    False,
    /// It produced another value.
    Value,
    /// It produced undefined.
    Undefined,
    /// It raised an error.
    Error,
}

/// One evaluation of one node.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditNode {
    /// The syntax-tree node (`Node::id`).
    pub node: NodeId,
    /// The node type (`binary`, `path`, `function`, ...).
    pub kind: String,
    /// The operator, function or variable name, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// Byte range of the node in the expression source.
    pub span: Span,
    /// The node's source text without its comments, its white space collapsed and shortened
    /// to [`CaptureLimits::max_source`] characters (an ellipsis marks the cut).
    pub source: String,
    /// `@label` of the node's annotation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `@message` of the node's annotation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// `@id` of the node's annotation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    /// The context value (recorded with [`AuditLevel::Full`] only).
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "deep::option"
    )]
    pub input: Option<JsonValue>,
    /// The value produced.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "deep::option"
    )]
    pub output: Option<JsonValue>,
    /// How the evaluation ended.
    pub outcome: OutcomeKind,
    /// The error, when `outcome` is `error`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<AuditError>,
    /// The compared values, for comparisons.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "deep::operands"
    )]
    pub operands: Option<[Option<JsonValue>; 2]>,
    /// For `and`/`or`: the right side was not evaluated.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub short_circuited: bool,
    /// For conditionals: the branch taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<Branch>,
    /// For `$name := value`: the variable bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
    /// Predicate filters applied while evaluating this node.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub filters: Vec<FilterAudit>,
    /// Recorded evaluations nested inside this one.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        default,
        serialize_with = "deep::nodes"
    )]
    pub children: Vec<AuditNode>,
}

// The clone of a node follows the nodes it holds by recursion, [`MAX_TREE_DEPTH`] levels deep:
// deeper than a small thread's stack holds (a thread of 128 KiB overflowed, 0.40 #9). Each node
// clones its children on a stack `grow` makes room on, and the values it captured as
// `clone_json` does. Its drop is the compiler's, which
// [`drop_tree`] avoids, so that a node's fields can still be moved out of it.
impl Clone for AuditNode {
    fn clone(&self) -> Self {
        let AuditNode {
            node,
            kind,
            op,
            span,
            source,
            label,
            message,
            check_id,
            input,
            output,
            outcome,
            error,
            operands,
            short_circuited,
            branch,
            binding,
            filters,
            children,
        } = self;
        crate::stack::grow(|| AuditNode {
            node: *node,
            kind: kind.clone(),
            op: op.clone(),
            span: *span,
            source: source.clone(),
            label: label.clone(),
            message: message.clone(),
            check_id: check_id.clone(),
            input: input.as_ref().map(clone_json),
            output: output.as_ref().map(clone_json),
            outcome: *outcome,
            error: error.clone(),
            operands: (operands.as_ref())
                .map(|[lhs, rhs]| [lhs, rhs].map(|value| value.as_ref().map(clone_json))),
            short_circuited: *short_circuited,
            branch: *branch,
            binding: binding.clone(),
            filters: filters.clone(),
            children: children.clone(),
        })
    }
}

impl AuditNode {
    /// Whether the node evaluated to `true` (`Some(true)`), `false` (`Some(false)`), or
    /// something else (`None`).
    pub fn passed(&self) -> Option<bool> {
        match self.outcome {
            OutcomeKind::True => Some(true),
            OutcomeKind::False => Some(false),
            _ => None,
        }
    }
}

/// Statistics of a predicate filter (`items[price > 10]`).
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterAudit {
    /// The predicate node.
    pub node: NodeId,
    /// The predicate's source text without its comments, its white space collapsed and
    /// shortened to [`CaptureLimits::max_source`] characters (an ellipsis marks the cut).
    pub source: String,
    /// `@label` of the predicate's annotation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `@id` of the predicate's annotation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_id: Option<String>,
    /// Items tested.
    pub tested: usize,
    /// Items that passed.
    pub passed: usize,
    /// A sample of the items that did not pass.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        default,
        serialize_with = "deep::values"
    )]
    pub rejected: Vec<JsonValue>,
}

// Its sample is as deep as [`CaptureLimits::max_depth`] lets it be (see [`AuditHeader`]'s).
impl Clone for FilterAudit {
    fn clone(&self) -> Self {
        let FilterAudit {
            node,
            source,
            label,
            check_id,
            tested,
            passed,
            rejected,
        } = self;
        FilterAudit {
            node: *node,
            source: source.clone(),
            label: label.clone(),
            check_id: check_id.clone(),
            tested: *tested,
            passed: *passed,
            rejected: rejected.iter().map(clone_json).collect(),
        }
    }
}

/// Drops an audit tree without recursion: its nodes nest up to [`MAX_TREE_DEPTH`] levels, and
/// the values they capture up to [`CaptureLimits::max_depth`] levels below each, as the result
/// does up to 1,000; dropped by `serde_json` and the compiler's drop glue, a level at a time
/// by recursion, they can overflow a small stack, such as a thread of 128 KiB (see
/// [`crate::drop_json`]).
pub fn drop_tree(tree: AuditTree) {
    if let Some(result) = tree.header.result {
        crate::drop_json(result);
    }
    drop_nodes(tree.root.into_iter().collect());
}

/// Drops nodes, and the nodes and values they hold, without recursion.
fn drop_nodes(mut pending: Vec<AuditNode>) {
    while let Some(mut node) = pending.pop() {
        pending.append(&mut node.children);
        let operands = node.operands.into_iter().flatten().flatten();
        let rejected = node.filters.into_iter().flat_map(|filter| filter.rejected);
        node.input
            .into_iter()
            .chain(node.output)
            .chain(operands)
            .chain(rejected)
            .for_each(crate::drop_json);
    }
}

/// The serialization of the values an audit captures and of its nodes, which nest deep: the
/// values grow the stack every 16 levels ([`crate::json::Deep`]), and each node
/// is serialized on a stack grown as [`crate::stack::grow`] grows it, so that the derived
/// serialization does not recurse past what the stack has left.
mod deep {
    use serde::ser::{Serialize, Serializer};
    use serde_json::Value as JsonValue;

    use super::AuditNode;
    use crate::json::Deep as Json;

    /// A captured value as compact JSON text, then dropped (see [`crate::drop_json`]).
    #[cfg_attr(not(feature = "tracing"), allow(dead_code))]
    pub(super) fn into_text(value: JsonValue) -> String {
        let text = crate::json::json_text(&value);
        crate::drop_json(value);
        text
    }

    /// Writes `value` to `out` as a line of compact JSON, then drops it (see
    /// [`crate::drop_json`]).
    pub(super) fn write_line(
        out: &mut impl std::io::Write,
        value: JsonValue,
    ) -> std::io::Result<()> {
        let written = serde_json::to_writer(&mut *out, &Json(&value, 0));
        crate::drop_json(value);
        written?;
        out.write_all(b"\n")
    }

    /// A node, serialized by its derived implementation.
    struct Node<'a>(&'a AuditNode);

    impl Serialize for Node<'_> {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            crate::stack::grow(|| self.0.serialize(serializer))
        }
    }

    pub(super) fn option<S: Serializer>(
        value: &Option<JsonValue>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value
            .as_ref()
            .map(|value| Json(value, 0))
            .serialize(serializer)
    }

    pub(super) fn operands<S: Serializer>(
        operands: &Option<[Option<JsonValue>; 2]>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        operands
            .as_ref()
            .map(|[a, b]| {
                [
                    a.as_ref().map(|a| Json(a, 0)),
                    b.as_ref().map(|b| Json(b, 0)),
                ]
            })
            .serialize(serializer)
    }

    pub(super) fn values<S: Serializer>(
        values: &[JsonValue],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(values.iter().map(|value| Json(value, 0)))
    }

    pub(super) fn nodes<S: Serializer>(
        nodes: &[AuditNode],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(nodes.iter().map(Node))
    }
}

/// Captures a value as JSON within `limits`. Truncated arrays end with a `"… N more"` string,
/// truncated objects with a `"…": "N more"` field unless a field kept has the key `…`, and
/// strings and keys with `…`.
pub(crate) fn capture(v: &Value<'_>, limits: &CaptureLimits, depth: usize) -> Option<JsonValue> {
    Some(match v {
        Value::Undefined => return None,
        Value::Function(_) => JsonValue::String("<function>".into()),
        Value::String(s) => {
            let (mut t, more) = s.prefix(limits.max_string);
            if more {
                t.push('…');
            }
            JsonValue::String(t)
        }
        Value::Array(_) | Value::Object(_) if depth >= limits.max_depth.min(MAX_NESTING) => {
            JsonValue::String("…".into())
        }
        Value::Array(a) => {
            let mut items: Vec<JsonValue> = a
                .items()
                .iter()
                .take(limits.max_items)
                .map(|i| {
                    nest(depth + 1, || capture(i, limits, depth + 1)).unwrap_or(JsonValue::Null)
                })
                .collect();
            if a.items().len() > limits.max_items {
                items.push(JsonValue::String(format!(
                    "… {} more",
                    a.items().len() - limits.max_items
                )));
            }
            JsonValue::Array(items)
        }
        Value::Object(o) => {
            let o = o.borrow();
            let mut map = serde_json::Map::new();
            for (k, v) in o.iter().take(limits.max_items) {
                if let Some(j) = nest(depth + 1, || capture(v, limits, depth + 1)) {
                    // A key is cut as a string is (0.39 #43); of two cut alike, the first stays.
                    map.entry(cut(k, limits.max_string)).or_insert(j);
                }
            }
            if o.len() > limits.max_items {
                // After the fields, never in place of one: a key `…`, or every key cut at a
                // `max_string` of 0, took the place of the count and lost its value (0.39 #43).
                map.entry("…")
                    .or_insert_with(|| format!("{} more", o.len() - limits.max_items).into());
            }
            JsonValue::Object(map)
        }
        other => other.to_json()?,
    })
}

/// The first `max` characters of `s`, followed by `…` when more follow.
fn cut(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_owned(),
    }
}

/// FNV-1a, 64 bits, as 16 hexadecimal digits.
pub(crate) fn fnv1a(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// A short description of a node for audits: its kind and operator/name.
pub(crate) fn describe(node: &Node) -> (&'static str, Option<String>) {
    use crate::ast::NodeKind;
    let op = match &node.kind {
        NodeKind::Binary { op, .. } => Some(op.symbol().to_owned()),
        NodeKind::Function { procedure, .. } | NodeKind::Partial { procedure, .. } => {
            match &procedure.kind {
                NodeKind::Variable { name, .. } => Some(format!("${name}")),
                NodeKind::Path { steps, .. } => match &steps[0].kind {
                    NodeKind::Variable { name, .. } => Some(format!("${name}")),
                    NodeKind::Name { name } => Some(name.clone()),
                    _ => None,
                },
                _ => None,
            }
        }
        NodeKind::Variable { name, .. } => Some(format!("${name}")),
        NodeKind::Name { name } => Some(name.clone()),
        NodeKind::Bind { lhs, .. } => match &lhs.kind {
            NodeKind::Variable { name, .. } => Some(format!("${name}")),
            _ => None,
        },
        _ => None,
    };
    (node.type_name(), op)
}

/// The source text of `span`, whitespace-normalized and shortened to `max` characters.
pub(crate) fn snippet(source: &str, span: Span, max: usize) -> String {
    let text = source.get(span.start..span.end).unwrap_or_default();
    // Drop comments (annotations show up as labels instead).
    let mut without_comments = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        without_comments.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => rest = "",
        }
    }
    without_comments.push_str(rest);
    let collapsed = without_comments
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() > max {
        let mut s: String = collapsed.chars().take(max).collect();
        s.push('…');
        s
    } else {
        collapsed
    }
}
