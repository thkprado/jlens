//! What a load says of a place holds in every document that the schema is meant for: random
//! schemas, of the keywords that speak of what is in a value or of when a schema holds, against
//! random documents. What a schema says of a document is told here apart from the reader: whether
//! it is valid ([`valid`]), and whether the schemas that hold for it tell of all that is in it
//! ([`tells`]). So is whether samples are valid for the schema inferred from them.

use std::cell::Cell;
use std::collections::BTreeMap;

use jlens_core::Expression;
use proptest::prelude::*;
use serde_json::{Map, Value, json};

use super::{Importer, LEAST, LEAST_BUDGET, SchemaLoader};
use crate::room::{Limits, tests::within};
use crate::shape::{JsonType, Override, Schema, Sh, Shape, offered};
use crate::{LanguageService, ListedField, Uses, UsesChanges};

/// How many schemas of one value, one inside another, are followed: a `$ref` may lead back to its
/// own value, and then nothing tells what the schema says.
const DEEPEST: usize = 24;
/// How many schemas are followed for one document, all taken together.
const MOST: u32 = 3_000;

thread_local! {
    /// How many schemas may still be followed; `None` once one was not.
    static LEFT: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Whether a schema that is `depth` deep in others of the same value is followed.
fn follows(depth: usize) -> bool {
    let left = LEFT.get().filter(|_| depth <= DEEPEST);
    LEFT.set(left.and_then(|left| left.checked_sub(1)));
    LEFT.get().is_some()
}

type Keywords = Map<String, Value>;

/// What the `$ref` of `schema` leads to in the document `root`.
fn target<'s>(root: &'s Value, schema: &'s Keywords) -> Option<&'s Value> {
    let reference = schema.get("$ref")?.as_str()?;
    root.pointer(reference.strip_prefix('#')?)
}

fn schemas<'s>(schema: &'s Keywords, keyword: &str) -> impl Iterator<Item = &'s Value> {
    let listed = schema.get(keyword).and_then(Value::as_array);
    listed.into_iter().flatten()
}

fn named<'s>(schema: &'s Keywords, keyword: &str) -> impl Iterator<Item = (&'s String, &'s Value)> {
    let named = schema.get(keyword).and_then(Value::as_object);
    named.into_iter().flatten()
}

fn names(value: Option<&Value>) -> impl Iterator<Item = &str> {
    let names = value.and_then(Value::as_array);
    names.into_iter().flatten().filter_map(Value::as_str)
}

/// The patterns drawn, `^x` and `a$`.
fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_prefix('^') {
        Some(start) => name.starts_with(start),
        None => name.ends_with(pattern.trim_end_matches('$')),
    }
}

fn type_of(value: &Value) -> JsonType {
    match value {
        Value::Null => JsonType::Null,
        Value::Bool(_) => JsonType::Boolean,
        Value::Number(n) if n.as_f64().is_some_and(|n| n.fract() == 0.0) => JsonType::Integer,
        Value::Number(_) => JsonType::Number,
        Value::String(_) => JsonType::String,
        Value::Array(_) => JsonType::Array,
        Value::Object(_) => JsonType::Object,
    }
}

fn is_of(value: &Value, name: &str) -> bool {
    let actual = type_of(value);
    actual.name() == name || (name == "number" && actual == JsonType::Integer)
}

/// The schemas that `schema` itself gives to field `name`, but for `unevaluatedProperties`, and
/// whether it says anything of the name.
fn of_field<'s>(schema: &'s Keywords, name: &str, out: &mut Vec<&'s Value>) -> bool {
    let before = out.len();
    out.extend(
        named(schema, "properties")
            .filter(|(n, _)| *n == name)
            .map(|(_, s)| s),
    );
    let patterns = named(schema, "patternProperties");
    out.extend(patterns.filter(|(p, _)| matches(p, name)).map(|(_, s)| s));
    if out.len() == before {
        out.extend(schema.get("additionalProperties"));
    }
    out.len() > before
        || names(schema.get("required")).any(|n| n == name)
        || named(schema, "dependentRequired")
            .any(|(n, needs)| n == name || names(Some(needs)).any(|n| n == name))
        || named(schema, "dependentSchemas").any(|(n, _)| n == name)
}

/// The schema that `schema` gives to the item at `index`.
fn of_item(schema: &Keywords, index: usize) -> Option<&Value> {
    let position = schemas(schema, "prefixItems").nth(index);
    position.or_else(|| schema.get("items"))
}

/// What `schema` gives, by `keyword`, `unevaluatedProperties` or `unevaluatedItems`, to a part of
/// `value` that neither it nor a schema it holds with evaluates, as `evaluates` tells of each.
fn unevaluated<'s>(
    root: &'s Value,
    schema: &'s Keywords,
    keyword: &str,
    value: &Value,
    depth: usize,
    evaluates: impl Fn(&'s Keywords) -> bool,
) -> Option<&'s Value> {
    let given = schema.get(keyword)?;
    let mut parts = Vec::new();
    holding(root, schema, value, depth, true, &mut parts);
    let other = |p: &Keywords| !std::ptr::eq(p, schema) && p.contains_key(keyword);
    let evaluated = parts.iter().any(|p| other(p) || evaluates(p));
    (!evaluated).then_some(given)
}

/// The schemas that `schema`, which holds for the object `value`, gives to its field `name`.
fn to_field<'s>(
    root: &'s Value,
    schema: &'s Keywords,
    value: &Value,
    name: &str,
    depth: usize,
    out: &mut Vec<&'s Value>,
) -> bool {
    let said = of_field(schema, name, out);
    let evaluates = |p: &'s Keywords| {
        let mut given = Vec::new();
        of_field(p, name, &mut given);
        !given.is_empty()
    };
    let rest = unevaluated(
        root,
        schema,
        "unevaluatedProperties",
        value,
        depth,
        evaluates,
    );
    out.extend(rest);
    said || rest.is_some()
}

/// The schema that `schema`, which holds for the array `value`, gives to its item at `index`.
fn to_item<'s>(
    root: &'s Value,
    schema: &'s Keywords,
    value: &Value,
    index: usize,
    depth: usize,
) -> Option<&'s Value> {
    let evaluates = |p: &'s Keywords| of_item(p, index).is_some();
    let rest = || unevaluated(root, schema, "unevaluatedItems", value, depth, evaluates);
    of_item(schema, index).or_else(rest)
}

/// Whether the number `a` is no more than `b`, as integers where both are: a double does not hold
/// each of them.
fn at_most(a: &Value, b: &Value) -> bool {
    let whole = |n: &Value| {
        let double = || n.as_f64().filter(|n| n.fract() == 0.0);
        (n.as_i64().map(i128::from))
            .or_else(|| n.as_u64().map(i128::from))
            .or_else(|| double().map(|n| n as i128))
    };
    match (whole(a), whole(b)) {
        (Some(a), Some(b)) => a <= b,
        _ => a.as_f64() <= b.as_f64(),
    }
}

/// Whether `value` is valid for `schema`, one of the document `root`. `oneOf` is read as `anyOf`,
/// as the reader does.
fn valid(root: &Value, schema: &Value, value: &Value) -> bool {
    valid_at(root, schema, value, 0)
}

fn valid_at(root: &Value, schema: &Value, value: &Value, depth: usize) -> bool {
    let Value::Object(schema) = schema else {
        return *schema != Value::Bool(false);
    };
    if !follows(depth) {
        return true;
    }
    let holds = |schema: &Value| valid_at(root, schema, value, depth + 1);
    let within = |schema: &Value, value: &Value| valid_at(root, schema, value, 0);
    let typed = match schema.get("type") {
        Some(Value::String(name)) => is_of(value, name),
        listed @ Some(_) => names(listed).any(|name| is_of(value, name)),
        None => true,
    };
    let any = |keyword: &str| !schema.contains_key(keyword) || schemas(schema, keyword).any(&holds);
    let condition = match schema.get("if") {
        Some(test) => schema.get(if holds(test) { "then" } else { "else" }),
        None => None,
    };
    let told = match value {
        Value::Object(fields) => {
            let has = |name: &str| fields.contains_key(name);
            names(schema.get("required")).all(has)
                && named(schema, "dependentRequired")
                    .all(|(name, needs)| !has(name) || names(Some(needs)).all(has))
                && named(schema, "dependentSchemas").all(|(name, s)| !has(name) || holds(s))
                && fields.iter().all(|(name, field)| {
                    let mut given = Vec::new();
                    to_field(root, schema, value, name, depth, &mut given);
                    given.into_iter().all(|s| within(s, field))
                })
        }
        Value::Array(items) => {
            let bound = |keyword| schema.get(keyword).and_then(Value::as_u64);
            let length = items.len() as u64;
            bound("minItems").is_none_or(|n| n <= length)
                && bound("maxItems").is_none_or(|n| n >= length)
                && (items.iter().enumerate()).all(|(i, item)| {
                    to_item(root, schema, value, i, depth).is_none_or(|s| within(s, item))
                })
        }
        Value::Number(_) => {
            schema.get("minimum").is_none_or(|n| at_most(n, value))
                && schema.get("maximum").is_none_or(|n| at_most(value, n))
        }
        _ => true,
    };
    typed
        && told
        && schema.get("const").is_none_or(|c| c == value)
        && (!schema.contains_key("enum") || schemas(schema, "enum").any(|v| v == value))
        && target(root, schema).is_none_or(holds)
        && schemas(schema, "allOf").all(&holds)
        && any("anyOf")
        && any("oneOf")
        && condition.is_none_or(holds)
}

/// Adds to `out` the schemas that hold for `value`, for which `schema` is valid: `schema`, the
/// target of its `$ref`, its branches that the value has the shape of and the conditions it meets;
/// with `tests`, their `if` too, which evaluates what is in a value that meets it.
fn holding<'s>(
    root: &'s Value,
    schema: &'s Keywords,
    value: &Value,
    depth: usize,
    tests: bool,
    out: &mut Vec<&'s Keywords>,
) {
    if !follows(depth) {
        return;
    }
    out.push(schema);
    let test = |s: &Value| valid_at(root, s, value, depth + 1);
    let branches = schemas(schema, "anyOf").chain(schemas(schema, "oneOf"));
    let condition = schema
        .get("if")
        .map(|s| if test(s) { "then" } else { "else" });
    let depends = named(schema, "dependentSchemas").filter(|(name, _)| value.get(name).is_some());
    let also = (target(root, schema).into_iter())
        .chain(schemas(schema, "allOf"))
        .chain(branches.filter(|s| test(s)))
        .chain(condition.and_then(|keyword| schema.get(keyword)))
        .chain(schema.get("if").filter(|s| tests && test(s)))
        .chain(depends.map(|(_, s)| s));
    for schema in also.filter_map(Value::as_object).collect::<Vec<_>>() {
        holding(root, schema, value, depth + 1, tests, out);
    }
}

/// Whether the schemas that hold for `value`, those of `schemas` with what they lead to, tell of
/// all that is in it: a type that one gives, or the one that its keywords are of where none gives
/// any, and at each object the fields that one names, unless none lists any. Another document may
/// be valid, but what a schema names nowhere is what the diagnostics warn about.
fn tells(root: &Value, schemas: &[&Value], value: &Value) -> bool {
    let mut parts = Vec::new();
    for schema in schemas.iter().filter_map(|s| s.as_object()) {
        holding(root, schema, value, 0, false, &mut parts);
    }
    let has = |keywords: &[&str]| {
        parts
            .iter()
            .any(|p| keywords.iter().any(|k| p.contains_key(*k)))
    };
    let objects = has(&[
        "properties",
        "patternProperties",
        "additionalProperties",
        "unevaluatedProperties",
    ]);
    // `items: true` says nothing, not even that the value is an array.
    let given = |p: &&Keywords, keyword| p.get(keyword).is_some_and(|s| *s != Value::Bool(true));
    let rest = |p: &&Keywords| !p.contains_key("items") && given(p, "unevaluatedItems");
    let arrays = has(&["prefixItems"]) || parts.iter().any(|p| given(p, "items") || rest(p));
    let typed = has(&["type", "enum", "const"])
        || (!objects && !arrays)
        || (objects && value.is_object())
        || (arrays && value.is_array());
    // A schema of no `type` that only speaks of arrays is not one that an object is meant for.
    let of_arrays = |p: &&Keywords| {
        let items = ["prefixItems", "items", "unevaluatedItems"];
        items.iter().any(|k| p.contains_key(*k)) && !p.contains_key("type")
    };
    if !typed || (value.is_object() && parts.iter().any(of_arrays)) {
        return false;
    }
    match value {
        Value::Object(fields) => fields.iter().all(|(name, field)| {
            let mut given = Vec::new();
            // Every part is asked, not the first that says something.
            let mut said = false;
            for part in &parts {
                said |= to_field(root, part, value, name, 0, &mut given);
            }
            (said || !objects) && tells(root, &given, field)
        }),
        Value::Array(items) => items.iter().enumerate().all(|(i, item)| {
            let given = parts.iter().filter_map(|p| to_item(root, p, value, i, 0));
            tells(root, &given.collect::<Vec<_>>(), item)
        }),
        _ => true,
    }
}

/// Whether `document` is valid for `schema` and has nothing that the schemas that hold for it do
/// not tell of: a document for which all that a load of `schema` says holds.
fn expected(schema: &Value, document: &Value) -> bool {
    LEFT.set(Some(MOST));
    let expected = valid(schema, schema, document) && tells(schema, &[schema], document);
    expected && LEFT.get().is_some()
}

/// What a value that has one of `shapes`, those of `schema`, cannot be that `value` is, with where.
fn contradiction(schema: &Schema, shapes: &[&Shape], value: &Value) -> Option<String> {
    // A shape that refers to nothing the schema defines may be anything.
    let unknown = |s: &&Shape| (s.references.iter()).any(|r| !schema.definitions.contains_key(r));
    let members: Vec<&Shape> = shapes.iter().flat_map(|s| schema.members(s)).collect();
    let nowhere = shapes.iter().any(|s| schema.members(s).is_empty());
    if nowhere || shapes.iter().any(unknown) || members.iter().any(|m| m.types.is_empty()) {
        return None;
    }
    let actual = type_of(value);
    let of_type: Vec<&Shape> = (members.into_iter())
        .filter(|m| {
            m.types.contains(&actual)
                || (actual == JsonType::Integer && m.types.contains(&JsonType::Number))
        })
        .collect();
    if of_type.is_empty() {
        return Some(format!(" is no {}", actual.name()));
    }
    let lists = |m: &&Shape| (m.enumeration.as_ref()).is_none_or(|values| values.contains(value));
    if !of_type.iter().any(|m| m.enumeration_inferred || lists(m)) {
        return Some(format!(" is never {value}"));
    }
    match value {
        Value::Object(fields) => {
            let mut always = of_type[0].fields.iter().filter(|(_, f)| f.required);
            let missing = always.find(|(name, _)| {
                let required = |m: &&Shape| m.fields.get(*name).is_some_and(|f| f.required);
                !fields.contains_key(*name) && of_type.iter().all(required)
            });
            if let Some((name, _)) = missing {
                return Some(format!(" always has {name}"));
            }
            fields.iter().find_map(|(name, value)| {
                let shapes: Vec<&Shape> =
                    of_type.iter().filter_map(|m| m.field_shape(name)).collect();
                if shapes.is_empty() {
                    return Some(format!(" has no {name}"));
                }
                contradiction(schema, &shapes, value).map(|c| format!(".{name}{c}"))
            })
        }
        Value::Array(items) => {
            let length = items.len() as u64;
            let least = of_type.iter().map(|m| m.min_items.unwrap_or(0)).min();
            let most = of_type
                .iter()
                .map(|m| m.max_items.unwrap_or(u64::MAX))
                .max();
            if least.is_some_and(|n| n > length) || most.is_some_and(|n| n < length) {
                return Some(format!(" never has {length} items"));
            }
            items.iter().enumerate().find_map(|(i, item)| {
                // Read by a step over every item, and by a literal index.
                let every: Option<Vec<&Shape>> =
                    of_type.iter().map(|m| m.items.as_deref()).collect();
                let here: Option<Vec<&Shape>> = (of_type.iter())
                    .map(|m| m.prefix_items.get(i).or(m.items.as_deref()))
                    .collect();
                let wrong = |shapes: Option<Vec<&Shape>>| contradiction(schema, &shapes?, item);
                (wrong(every).map(|c| format!("[]{c}")))
                    .or_else(|| wrong(here).map(|c| format!("[{i}]{c}")))
            })
        }
        _ => None,
    }
}

/// What `value` has that the schemas that hold for it, those of `schemas` in `root`, give a type
/// or list by name, and that `shapes`, those of `schema`, do not offer: a type, or a field.
fn unoffered(
    root: &Value,
    schemas: &[&Value],
    schema: &Schema,
    shapes: &[&Shape],
    value: &Value,
) -> Option<String> {
    let mut parts = Vec::new();
    for schema in schemas.iter().filter_map(|s| s.as_object()) {
        holding(root, schema, value, 0, false, &mut parts);
    }
    let offered = shapes.iter().flat_map(|s| offered(s, &schema.definitions));
    let offered: Vec<Sh<'_>> = offered.collect();
    let typed = |p: &&Keywords| ["type", "enum", "const"].iter().any(|k| p.contains_key(*k));
    let actual = type_of(value);
    let of_type = |s: &Sh<'_>| (s.types.iter()).any(|ty| is_of(value, ty.name()));
    if parts.iter().any(typed) && !offered.iter().any(of_type) {
        return Some(format!(" may be a {}", actual.name()));
    }
    match value {
        Value::Object(fields) => fields.iter().find_map(|(name, field)| {
            let lists = |p: &&Keywords| named(p, "properties").any(|(n, _)| n == name);
            let listed = |s: &Sh<'_>| s.fields.contains_key(name);
            if parts.iter().any(lists) && !offered.iter().any(listed) {
                return Some(format!(" may have {name}"));
            }
            let mut given = Vec::new();
            for part in &parts {
                to_field(root, part, value, name, 0, &mut given);
            }
            // A pattern of some of the objects gives the shape that a name it matches is offered
            // with, whatever others say of the names that they do not list. One that several of
            // them match has none that is known.
            let matched = |s: &Sh<'_>| {
                let other = s.other_fields.iter().flat_map(|other| &other.patterns);
                other.filter(|(pattern, _)| matches(pattern, name)).count()
            };
            let matched = offered.iter().map(matched).max().unwrap_or(0);
            if matched > usize::from(parts.iter().any(lists)) {
                return None;
            }
            let shapes = offered.iter().filter_map(|s| s.shape.field_shape(name));
            let shapes: Vec<&Shape> = shapes.collect();
            unoffered(root, &given, schema, &shapes, field).map(|c| format!(".{name}{c}"))
        }),
        Value::Array(items) => items.iter().enumerate().find_map(|(i, item)| {
            let given = parts.iter().filter_map(|p| to_item(root, p, value, i, 0));
            let given: Vec<&Value> = given.collect();
            // A position is told by the arrays that list it, and by what is said of every item.
            let shapes = (offered.iter().map(|s| s.shape))
                .flat_map(|s| s.prefix_items.get(i).into_iter().chain(s.items.as_deref()));
            let shapes: Vec<&Shape> = shapes.collect();
            // A step over the array takes any item, and has what each of them does.
            let any = offered.iter().filter_map(|s| s.shape.items.as_deref());
            let any: Vec<&Shape> = any.collect();
            let missing = |shapes| unoffered(root, &given, schema, shapes, item);
            missing(&shapes)
                .map(|c| format!("[{i}]{c}"))
                .or_else(|| missing(&any).map(|c| format!("[]{c}")))
        }),
        _ => None,
    }
}

/// Whether a schema of the value of `root`, one that holds for some values or for all, gives a
/// field `name`, or says that there is none, but for the `unevaluatedProperties` of `root` itself.
fn may_be_given(root: &Value, name: &str) -> bool {
    let mut seen: Vec<&Value> = Vec::new();
    let mut pending = vec![root];
    while let Some(schema) = pending.pop() {
        let Some(keywords) = schema.as_object() else {
            continue;
        };
        if seen.iter().any(|other| std::ptr::eq(*other, schema)) {
            continue;
        }
        seen.push(schema);
        let mut given = Vec::new();
        of_field(keywords, name, &mut given);
        given.extend(
            keywords
                .get("unevaluatedProperties")
                .filter(|_| seen.len() > 1),
        );
        // What closes the object to the others gives none of them.
        let closed = ["additionalProperties", "unevaluatedProperties"].map(|keyword| {
            keywords
                .get(keyword)
                .filter(|rest| **rest == Value::Bool(false))
        });
        let closes = |given: &Value| {
            let mut closed = closed.iter().flatten();
            closed.any(|rest| std::ptr::eq(*rest, given))
        };
        if given.iter().any(|given| !closes(given)) {
            return true;
        }
        pending.extend(target(root, keywords));
        for keyword in ["allOf", "anyOf", "oneOf"] {
            pending.extend(schemas(keywords, keyword));
        }
        pending.extend(
            ["if", "then", "else"]
                .iter()
                .filter_map(|keyword| keywords.get(*keyword)),
        );
        pending.extend(named(keywords, "dependentSchemas").map(|(_, schema)| schema));
    }
    false
}

const TYPES: [&str; 7] = [
    "null", "boolean", "integer", "number", "string", "array", "object",
];
/// The names of the fields drawn, which the patterns tell apart.
const NAMES: [&str; 4] = ["a", "b", "c", "ab"];

fn one_of(names: &'static [&'static str]) -> impl Strategy<Value = Value> {
    prop::sample::select(names).prop_map(Value::from)
}

fn some_names() -> impl Strategy<Value = Value> {
    prop::collection::vec(one_of(&NAMES), 1..3).prop_map(Value::from)
}

fn types() -> impl Strategy<Value = Value> {
    prop_oneof![
        one_of(&TYPES),
        prop::collection::vec(one_of(&TYPES), 2).prop_map(Value::from),
    ]
}

fn scalar() -> impl Strategy<Value = Value> {
    let values = [
        json!(null),
        json!(true),
        json!(1),
        json!(2.5),
        json!("s"),
        json!("t"),
    ];
    prop::sample::select(values.to_vec())
}

fn definition() -> impl Strategy<Value = Value> {
    one_of(&["#/$defs/d0", "#/$defs/d1"])
}

/// A schema of up to three levels, whose `$ref`s lead to two definitions.
fn schema() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        5 => types().prop_map(|types| json!({"type": types})),
        1 => Just(json!({})),
        1 => Just(json!(true)),
        1 => scalar().prop_map(|value| json!({"const": value})),
        1 => prop::collection::vec(scalar(), 2).prop_map(|values| json!({"enum": values})),
        1 => some_names().prop_map(|names| json!({"required": names})),
        1 => definition().prop_map(|target| json!({"$ref": target})),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        let rest = prop_oneof![1 => Just(json!(true)), 2 => Just(json!(false)), 2 => inner.clone()];
        let rest = rest.boxed();
        let listed = |count| prop::collection::vec(inner.clone(), count).prop_map(Value::from);
        let named = |names: &'static [&'static str], most: usize| {
            let named = (prop::sample::select(names), inner.clone());
            let named = named.prop_map(|(name, schema)| (name.to_owned(), schema));
            prop::collection::vec(named, 1..=most)
                .prop_map(|all| Value::Object(all.into_iter().collect()))
        };
        let needed = (prop::sample::select(&NAMES[..]), some_names());
        let needed = needed.prop_map(|(name, names)| json!({name: names}));
        let one = |keyword: &'static str, value: BoxedStrategy<Value>| {
            value.prop_map(move |value| vec![(keyword, value)]).boxed()
        };
        let condition = (
            inner.clone(),
            prop::option::weighted(0.8, inner.clone()),
            prop::option::of(inner.clone()),
        );
        let condition = condition.prop_map(|(test, then, other)| {
            let told = [("then", then), ("else", other)].into_iter();
            let told = told.filter_map(|(keyword, schema)| Some((keyword, schema?)));
            std::iter::once(("if", test)).chain(told).collect()
        });
        let tuple = (listed(1..3), prop::option::of(rest.clone()));
        let tuple = tuple.prop_map(|(positions, items)| {
            let items = items.map(|items| ("items", items));
            std::iter::once(("prefixItems", positions))
                .chain(items)
                .collect()
        });
        let field = prop_oneof![8 => inner.clone(), 1 => Just(json!(false))];
        let fields = (prop::sample::select(&NAMES[..]), field);
        let fields = fields.prop_map(|(name, schema)| (name.to_owned(), schema));
        let fields = prop::collection::vec(fields, 1..=3)
            .prop_map(|all| Value::Object(all.into_iter().collect()));
        let keywords = prop_oneof![
            2 => one("type", types().boxed()),
            4 => one("properties", fields.boxed()),
            1 => one("required", some_names().boxed()),
            1 => one("allOf", listed(1..3).boxed()),
            1 => one("anyOf", listed(2..4).boxed()),
            1 => one("oneOf", listed(2..4).boxed()),
            1 => condition.boxed(),
            1 => one("dependentRequired", needed.boxed()),
            1 => one("dependentSchemas", named(&NAMES, 1).boxed()),
            1 => one("additionalProperties", rest.clone()),
            1 => one("patternProperties", named(&["^a", "b$"], 1).boxed()),
            1 => one("items", inner.clone().boxed()),
            1 => tuple.boxed(),
            1 => one("minItems", (0..3_u64).prop_map(Value::from).boxed()),
            1 => one("maxItems", (0..3_u64).prop_map(Value::from).boxed()),
            1 => one("unevaluatedProperties", rest.clone()),
            1 => one("unevaluatedItems", rest.clone()),
            1 => one("$ref", definition().boxed()),
        ];
        prop::collection::vec(keywords, 1..4).prop_map(|keywords: Vec<Vec<(&str, Value)>>| {
            let keywords = keywords.into_iter().flatten();
            Value::Object(
                keywords
                    .map(|(keyword, value)| (keyword.to_owned(), value))
                    .collect(),
            )
        })
    })
}

/// `root` with a `$ref` to `d1`, which tells nothing of some of its values, and has the others of
/// `d0`, which leads back to it. What `d0` says is at hand in part alone there
/// (`Definition::aside`), as it is for any definition past the budget.
fn around(mut root: Value, d0: Value) -> Value {
    root["$ref"] = "#/$defs/d1".into();
    root["$defs"] = json!({
        "d0": {"oneOf": [d0, {"type": "null", "allOf": [{"$ref": "#/$defs/d1"}]}]},
        "d1": {"oneOf": [{"$ref": "#/$defs/d0"}, {}]}
    });
    root
}

/// `root` as one of the schemas of `outer`, which may speak of the same fields, where it says by
/// `rest` what those are that it does not give (`unevaluatedProperties`).
fn inside(mut root: Keywords, outer: &Value, rest: Value) -> Keywords {
    root.insert("unevaluatedProperties".into(), rest);
    let mut outer = outer.as_object().cloned().unwrap_or_default();
    outer.insert("allOf".into(), json!([root]));
    outer
}

/// A schema with its two definitions. One of ten has the form of [`around`], and one of ten is
/// [`inside`] another, which are seldom drawn by chance.
fn schema_and_definitions() -> impl Strategy<Value = Value> {
    let rest =
        prop_oneof![3 => types().prop_map(|types| json!({"type": types})), 1 => Just(json!(false))];
    let forms = (prop::bool::weighted(0.1), prop::option::weighted(0.1, rest));
    let flags = (prop::bool::weighted(0.3), forms);
    let root = (schema(), flags, schema(), schema());
    root.prop_map(|(root, (object, (back, rest)), d0, d1)| {
        let mut root = match root {
            Value::Object(root) => root,
            _ => Map::new(),
        };
        if let Some(rest) = rest {
            root = inside(root, &d1, rest);
        }
        if object {
            root.insert("type".into(), "object".into());
        }
        if back {
            return around(Value::Object(root), d0);
        }
        root.insert("$defs".into(), json!({"d0": d0, "d1": d1}));
        Value::Object(root)
    })
}

/// A schema with its definitions, and documents drawn from what it says.
fn schema_and_documents() -> impl Strategy<Value = (Value, Vec<Value>)> {
    schema_and_definitions().prop_perturb(|root, mut rng| {
        let mut draw = |count: usize| rng.next_u32() as usize % count;
        let documents = (0..12).map(|_| document(&mut draw, &root, &[&root], 3));
        let documents = documents.collect();
        (root, documents)
    })
}

/// A value that `schemas`, those of `root`, may be meant for: of a type that one gives or speaks
/// of, with the fields that they name, seldom another. `draw` gives a number under the one it is
/// given.
fn document(
    draw: &mut impl FnMut(usize) -> usize,
    root: &Value,
    schemas: &[&Value],
    levels: usize,
) -> Value {
    // The schemas of the value: a branch of each `anyOf`, and a condition as met or not.
    let mut parts: Vec<&Keywords> = Vec::new();
    let mut pending: Vec<(&Value, usize)> = schemas.iter().map(|schema| (*schema, 0)).collect();
    while let Some((schema, depth)) = pending.pop() {
        let Some(schema) = schema.as_object().filter(|_| depth <= 6) else {
            continue;
        };
        // Definitions that lead to themselves by several ways make as many of one as the powers of
        // these, and a field takes something of each: one case in millions took ten minutes.
        if parts.len() == 100 {
            break;
        }
        parts.push(schema);
        let mut also: Vec<&Value> = target(root, schema).into_iter().collect();
        also.extend(self::schemas(schema, "allOf"));
        for keyword in ["anyOf", "oneOf"] {
            let branches: Vec<&Value> = self::schemas(schema, keyword).collect();
            also.extend((!branches.is_empty()).then(|| branches[draw(branches.len())]));
        }
        if schema.contains_key("if") {
            let met = draw(2) == 0;
            let keywords: &[&str] = if met { &["if", "then"] } else { &["else"] };
            also.extend(keywords.iter().filter_map(|keyword| schema.get(*keyword)));
        }
        if draw(2) == 0 {
            also.extend(named(schema, "dependentSchemas").map(|(_, schema)| schema));
        }
        pending.extend(also.into_iter().map(|schema| (schema, depth + 1)));
    }
    let listed = parts.iter().flat_map(|part| {
        part.get("const")
            .into_iter()
            .chain(self::schemas(part, "enum"))
    });
    let listed: Vec<&Value> = listed.collect();
    if !listed.is_empty() && draw(8) > 0 {
        return listed[draw(listed.len())].clone();
    }
    let mut kinds: Vec<&str> = Vec::new();
    for part in &parts {
        kinds.extend(part.get("type").and_then(Value::as_str));
        kinds.extend(names(part.get("type")));
        let speaks = |keywords: &[&str]| keywords.iter().any(|keyword| part.contains_key(*keyword));
        kinds.extend(
            speaks(&[
                "properties",
                "required",
                "patternProperties",
                "additionalProperties",
                "unevaluatedProperties",
            ])
            .then_some("object"),
        );
        kinds.extend(speaks(&["prefixItems", "items", "unevaluatedItems"]).then_some("array"));
    }
    if kinds.is_empty() || draw(12) == 0 {
        kinds = TYPES.to_vec();
    }
    match kinds[draw(kinds.len())] {
        "null" => json!(null),
        "boolean" => json!(true),
        "integer" => json!(1),
        "number" => json!([1.0, 2.5][draw(2)]),
        "string" => json!(["s", "t"][draw(2)]),
        "array" if levels == 0 => json!([]),
        "array" => {
            let items = (0..draw(4)).map(|index| {
                let given = parts.iter().filter_map(|part| {
                    of_item(part, index).or_else(|| part.get("unevaluatedItems"))
                });
                let given: Vec<&Value> = given.collect();
                document(draw, root, &given, levels - 1)
            });
            items.collect()
        }
        _ => {
            let mut fields = Map::new();
            for name in NAMES {
                let (mut given, mut said) = (Vec::new(), false);
                for part in &parts {
                    let before = given.len();
                    said |= of_field(part, name, &mut given);
                    if given.len() == before {
                        given.extend(part.get("unevaluatedProperties"));
                    }
                }
                said |= !given.is_empty();
                let required = parts
                    .iter()
                    .any(|part| names(part.get("required")).any(|n| n == name));
                if required || draw(if said { 2 } else { 6 }) == 0 {
                    let field = match levels {
                        0 => json!("s"),
                        _ => document(draw, root, &given, levels - 1),
                    };
                    fields.insert(name.to_owned(), field);
                }
            }
            fields.into()
        }
    }
}

/// `schema` as a load reads it: whole, with a budget of `budget` values to copy, and written back
/// and read again.
fn readings(schema: &Value, budget: u64) -> [(Schema, &'static str); 3] {
    let loader = SchemaLoader::new();
    let (whole, _) = loader.load(schema).unwrap();
    let few = Importer::within(loader.index("", schema), schema, budget).read(schema);
    let again = Schema::from_json_schema(&whole.to_json_schema()).unwrap();
    [
        (whole, "whole"),
        (few.unwrap().0, "within its budget"),
        (again, "again"),
    ]
}

/// Schemas with a document that each is meant for, of which 0.40.0, or the reader that followed it
/// while it was written, said what is not so.
fn read_wrongly() -> Vec<(Value, Value)> {
    vec![
        // The types, the fields, the patterns and the lengths that a branch or a condition gives to
        // some of the values.
        (
            json!({"properties": {}, "anyOf": [{"type": "number"}, {}]}),
            json!(1),
        ),
        (
            json!({"items": {}, "if": {}, "then": {"type": "null"}}),
            json!(null),
        ),
        (
            json!({
                "type": "object",
                "dependentSchemas": {"a": {"properties": {"c": {"type": "number"}}}}
            }),
            json!({"c": "s"}),
        ),
        (
            json!({"type": "object", "if": {}, "else": {"properties": {"b": {"type": "null"}}}}),
            json!({"b": 1}),
        ),
        (
            json!({"properties": {"a": {}}, "anyOf": [{"properties": {"b": {}}}, {}]}),
            json!({"b": 1}),
        ),
        (
            json!({"properties": {"c": {}}, "anyOf": [{"additionalProperties": {}}, {}]}),
            json!({"ab": "s"}),
        ),
        (
            json!({"properties": {"ab": {}}, "anyOf": [{"patternProperties": {"^a": {}}}, {}]}),
            json!({"a": 1}),
        ),
        (
            json!({"allOf": [{"type": "array", "oneOf": [{}, {"maxItems": 2}]}]}),
            json!([1, 1, 1]),
        ),
        (
            json!({"prefixItems": [{}], "oneOf": [{}, {"unevaluatedItems": false}]}),
            json!([1]),
        ),
        // Fields that are only named.
        (
            json!({"properties": {"b": {}}, "oneOf": [{}, {"required": ["ab"]}]}),
            json!({"ab": 1}),
        ),
        (
            json!({"properties": {"ab": {}}, "if": {}, "then": {"required": ["a"]}}),
            json!({"a": 1}),
        ),
        (
            json!({"properties": {"a": {}}, "dependentRequired": {"c": ["b"]}}),
            json!({"b": 1, "c": 1}),
        ),
        (
            json!({"properties": {"a": {}}, "dependentSchemas": {"b": {}}}),
            json!({"b": 1}),
        ),
        // Keywords of objects or arrays, beside types that they say nothing of.
        (
            json!({"type": ["array", "integer"], "allOf": [{"items": {}}]}),
            json!(1),
        ),
        (
            json!({"type": ["string", "array"], "anyOf": [{"properties": {}}, {"const": "s"}]}),
            json!([]),
        ),
        (
            json!({
                "properties": {"b": {"allOf": [
                    {"type": ["null", "array"]},
                    {"$ref": "#/$defs/d1"}
                ]}},
                "$defs": {"d1": {"items": {}}}
            }),
            json!({"b": null}),
        ),
        (
            json!({
                "properties": {"b": {"properties": {}, "$ref": "#/$defs/d0"}},
                "$defs": {"d0": {"oneOf": [{"type": "array"}, {}]}}
            }),
            json!({"b": []}),
        ),
        // What the schemas of a value give, for `unevaluatedProperties` and `unevaluatedItems`.
        (
            json!({"anyOf": [{"additionalProperties": {}}], "unevaluatedProperties": false}),
            json!({"b": 1}),
        ),
        (
            json!({"anyOf": [{"oneOf": [{}, {"items": {}}]}], "unevaluatedItems": false}),
            json!([1]),
        ),
        (
            json!({
                "if": {"$ref": "#/$defs/d1"},
                "unevaluatedItems": false,
                "$defs": {"d1": {"items": {}}}
            }),
            json!([1]),
        ),
        (
            json!({
                "$ref": "#/$defs/d0",
                "unevaluatedProperties": {"type": "array"},
                "$defs": {"d0": {"additionalProperties": true}}
            }),
            json!({"c": true}),
        ),
        // What a pattern, or the shape of the other fields or items, says of what another schema
        // lists.
        (
            json!({
                "properties": {"a": {"properties": {}}},
                "patternProperties": {"^a": {"type": "integer"}}
            }),
            json!({"a": 1}),
        ),
        (
            json!({
                "additionalProperties": {"type": "string"},
                "$ref": "#/$defs/d1",
                "$defs": {"d1": {"properties": {"a": {"properties": {}}}}}
            }),
            json!({"a": "s"}),
        ),
        (
            json!({
                "prefixItems": [{}, {"type": "array"}],
                "$ref": "#/$defs/d1",
                "$defs": {"d1": {"items": {"additionalProperties": false}}}
            }),
            json!([{}, []]),
        ),
        // Past the budget.
        (
            json!({"allOf": [
                {"items": {"unevaluatedProperties": true}},
                {"prefixItems": [{}, {"properties": {"ab": true}}], "items": {}}
            ]}),
            json!([{}, {"b": 1}]),
        ),
        (
            json!({
                "properties": {"b": {"$ref": "#/$defs/d0"}},
                "$defs": {"d0": {"properties": {
                    "b": {"$ref": "#/properties/b", "required": ["a"]}
                }}}
            }),
            json!({"b": {"b": {"a": 1}}}),
        ),
        (
            json!({
                "if": {"anyOf": [
                    {"type": "null", "additionalProperties": true},
                    {"enum": [2.5, null]}
                ]},
                "then": {"$ref": "#/$defs/d1"},
                "else": {"oneOf": [{"$ref": "#/$defs/d0"}, {"type": "null"}]},
                "additionalProperties": true,
                "$defs": {
                    "d0": {"minItems": 0},
                    "d1": {
                        "oneOf": [
                            {"type": "null"},
                            {
                                "$ref": "#/$defs/d0",
                                "oneOf": [{}, {"type": "number"}, {"const": null}]
                            }
                        ],
                        "unevaluatedProperties": {"const": null}
                    }
                }
            }),
            json!(2.5),
        ),
        // Definitions that do not tell what their values are.
        (
            json!({
                "allOf": [{
                    "anyOf": [{"$ref": "#/$defs/d1"}, {}],
                    "unevaluatedProperties": false
                }],
                "$defs": {"d1": {"anyOf": [
                    {"properties": {"b": {"$ref": "#/$defs/d1"}, "a": {}}},
                    {"required": ["a"]}
                ]}}
            }),
            json!({"a": {"b": null}}),
        ),
        (
            json!({
                "$ref": "#/$defs/d0",
                "$defs": {
                    "d0": {"$ref": "#/$defs/d1", "properties": {"a": {"type": "null"}}},
                    "d1": {
                        "dependentSchemas": {"a": {"$ref": "#/$defs/d1"}},
                        "anyOf": [
                            {"minItems": 0},
                            {"patternProperties": {"^a": {"$ref": "#/$defs/d0"}}}
                        ]
                    }
                }
            }),
            json!({"ab": {"ab": {}}}),
        ),
        (
            json!({
                "oneOf": [
                    {
                        "unevaluatedProperties": {"type": ["null", "boolean"]},
                        "if": {"type": ["null", "object"]},
                        "then": {"$ref": "#/$defs/d0"}
                    },
                    {"type": ["object", "array"]}
                ],
                "properties": {"a": {"$ref": "#/$defs/d1"}},
                "$defs": {
                    "d0": {"oneOf": [
                        {
                            "additionalProperties": true,
                            "if": {"type": "null"},
                            "then": {"$ref": "#/$defs/d1"},
                            "else": {"type": "null"}
                        },
                        {"type": ["object", "null"]}
                    ]},
                    "d1": {"patternProperties": {"^a": {"const": true}}}
                }
            }),
            json!({"a": null}),
        ),
        (
            json!({
                "items": {
                    "properties": {"b": {"type": "null"}},
                    "if": {"const": "s"},
                    "then": {"type": "string"},
                    "anyOf": [{"$ref": "#/$defs/d0"}, true, {"$ref": "#/$defs/d1"}]
                },
                "oneOf": [{"type": "null"}, {}, {"type": "null"}],
                "$defs": {
                    "d0": {},
                    "d1": {"$ref": "#/$defs/d0", "dependentRequired": {"ab": ["b"]}}
                }
            }),
            json!(["s", {"b": null, "ab": 1}, {"b": null}]),
        ),
        (
            json!({
                "allOf": [
                    {
                        "unevaluatedProperties": true,
                        "oneOf": [{"const": null}, {"$ref": "#/$defs/d1"}]
                    },
                    {
                        "oneOf": [{"type": "null"}, {"type": ["null", "array"]}],
                        "prefixItems": [{"const": null}]
                    }
                ],
                "$defs": {"d1": {"unevaluatedItems": {
                    "anyOf": [{"type": "boolean"}, {}],
                    "patternProperties": {"^a": {"enum": [null, null]}}
                }}}
            }),
            json!([null, {}]),
        ),
        (
            json!({
                "$ref": "#/$defs/d1",
                "oneOf": [{"items": {"const": null}}, {"$ref": "#/$defs/d0"}],
                "$defs": {
                    "d0": {"properties": {"a": {"$ref": "#/$defs/d0"}}},
                    "d1": {"anyOf": [{"type": ["array", "null"]}, {"$ref": "#/$defs/d0"}]}
                }
            }),
            json!([true, true, {"ab": [1, null, "t"]}]),
        ),
        // What `unevaluatedProperties` says of a field that only one branch gives.
        (
            json!({
                "properties": {"a": {"properties": {"a": {"type": "null"}}}},
                "if": {"required": ["a"]},
                "then": {
                    "unevaluatedProperties": {"const": 2.5},
                    "anyOf": [
                        {"patternProperties": {"^a": {"type": "string"}}},
                        {"type": "object"}
                    ]
                }
            }),
            json!({"a": 2.5, "b": 2.5}),
        ),
        // What one `unevaluatedProperties` says of it, beside another around that one.
        (
            json!({
                "$ref": "#/$defs/d1",
                "unevaluatedProperties": {"type": "array"},
                "$defs": {"d1": {
                    "unevaluatedProperties": {"type": "boolean"},
                    "anyOf": [
                        {"patternProperties": {"^a": {"type": "object"}}, "required": ["c"]},
                        {"properties": {"c": true}},
                        {"type": "object", "patternProperties": {"^x": {"type": "null"}}}
                    ],
                    "dependentRequired": {"b": ["b"]}
                }}
            }),
            json!({"a": {}, "c": true}),
        ),
        // What it says beside one that a branch gives to every field, of some of the values alone,
        // and beside what another says in a branch.
        (
            json!({
                "anyOf": [
                    {"properties": {"a": {"type": "null"}}},
                    {"additionalProperties": {"type": "boolean"}}
                ],
                "unevaluatedProperties": {"type": "null"}
            }),
            json!({"b": null}),
        ),
        (
            json!({
                "oneOf": [
                    {"properties": {"c": {"type": "null"}}},
                    {
                        "properties": {"a": {"type": "null"}},
                        "unevaluatedProperties": {"type": "null"}
                    }
                ],
                "unevaluatedProperties": {"const": true}
            }),
            json!({"a": true}),
        ),
        // And of one that a branch lists and leaves open, as the schema around it does.
        (
            json!({
                "allOf": [{
                    "dependentSchemas": {"b": {"properties": {"c": {}}}},
                    "unevaluatedProperties": {"type": "number"}
                }],
                "properties": {"c": {}}
            }),
            json!({"b": 1, "c": "s"}),
        ),
        (
            json!({
                "$ref": "#/$defs/d0",
                "properties": {"b": true},
                "$defs": {"d0": {
                    "anyOf": [{"required": ["c"]}, {"properties": {"b": {}}}],
                    "unevaluatedProperties": {"type": "boolean"}
                }}
            }),
            json!({"b": "s"}),
        ),
        (
            json!({
                "type": "object",
                "allOf": [{
                    "if": {"properties": {"b": true}, "required": ["a"]},
                    "unevaluatedProperties": {"type": "array"}
                }],
                "properties": {"b": {}}
            }),
            json!({"a": [], "b": "s"}),
        ),
        (
            json!({
                "allOf": [{
                    "anyOf": [{"properties": {"c": {"items": {}}}}, {}],
                    "unevaluatedProperties": {"type": "null"}
                }],
                "properties": {"c": {"items": {}}}
            }),
            json!({"c": [1]}),
        ),
        // What a definition says under a condition, beside what closes the object, and beside
        // what only names a field.
        (
            json!({
                "unevaluatedProperties": false,
                "anyOf": [{}, {"$ref": "#/$defs/d0"}],
                "$defs": {"d0": {"if": {}, "then": {"patternProperties": {
                    "^a": {"anyOf": [{"$ref": "#/$defs/d0"}, {"type": "null"}]}
                }}}}
            }),
            json!({"ab": null}),
        ),
        (
            json!({
                "type": "object",
                "dependentRequired": {"c": ["a"]},
                "if": {"required": ["c"]},
                "then": {"$ref": "#/$defs/d1"},
                "else": {"properties": {"a": {"type": "null"}}},
                "$defs": {"d1": {"properties": {"b": {"$ref": "#/$defs/d1"}}}}
            }),
            json!({"a": "t", "c": null}),
        ),
        // The types of listed values, beside a reference to a definition that is kept and what
        // speaks of objects or arrays alone.
        (
            json!({
                "enum": [true, "s"],
                "allOf": [{"$ref": "#/$defs/d0"}],
                "properties": {},
                "$defs": {"d0": {"properties": {"a": {"$ref": "#/$defs/d0"}}}}
            }),
            json!(true),
        ),
        (
            json!({
                "const": null,
                "allOf": [{
                    "allOf": [{"$ref": "#/$defs/d0"}],
                    "unevaluatedProperties": {"type": "null"}
                }],
                "$defs": {"d0": {"items": {"$ref": "#/$defs/d0"}}}
            }),
            json!(null),
        ),
        (
            json!({
                "const": true,
                "allOf": [{"$ref": "#/$defs/d0", "items": {}}],
                "$defs": {"d0": {"additionalProperties": {"$ref": "#/$defs/d0"}}}
            }),
            json!(true),
        ),
        // A bound beside one of several references to a definition that is kept.
        (
            json!({
                "anyOf": [{"$ref": "#/$defs/d1"}, {"minItems": 1, "allOf": [{"$ref": "#/$defs/d1"}]}],
                "$defs": {"d1": {"type": "array", "items": {"$ref": "#/$defs/d1"}}}
            }),
            json!([]),
        ),
        (
            json!({
                "anyOf": [
                    {"maxItems": 3, "allOf": [{"$ref": "#/$defs/d1"}]},
                    {"maxItems": 1, "allOf": [{"$ref": "#/$defs/d1"}]}
                ],
                "$defs": {"d1": {"type": "array", "items": {"$ref": "#/$defs/d1"}}}
            }),
            json!([[], []]),
        ),
        // A position of one branch, whose items are all given: `unevaluatedItems` speaks of it in
        // the values of the other.
        (
            json!({
                "$ref": "#/$defs/d0",
                "prefixItems": [{"additionalProperties": true}],
                "$defs": {"d0": {
                    "anyOf": [
                        {"prefixItems": [{"type": "null"}], "items": true},
                        {"additionalProperties": true}
                    ],
                    "unevaluatedItems": {"type": "string"}
                }}
            }),
            json!(["t"]),
        ),
        // A name that a definition gives `false` to, whose other fields have a type.
        (
            json!({
                "$ref": "#/$defs/d1",
                "properties": {"c": {"type": "object"}},
                "$defs": {
                    "d0": {
                        "$ref": "#/$defs/d1",
                        "properties": {"ab": {"type": "null"}, "c": false}
                    },
                    "d1": {"oneOf": [
                        {"$ref": "#/$defs/d0"},
                        {"properties": {"c": {}}, "unevaluatedProperties": {"$ref": "#/$defs/d0"}}
                    ]}
                }
            }),
            json!({"c": {"ab": "s"}}),
        ),
        // The positions of a branch that says of its values that they are those of a definition,
        // and nothing of their type, beside branches of `null`.
        (
            json!({
                "$ref": "#/$defs/d1",
                "anyOf": [
                    {"type": "null"},
                    {"$ref": "#/$defs/d0", "oneOf": [{"type": "null"}, {"$ref": "#/$defs/d1"}]}
                ],
                "$defs": {
                    "d0": {"prefixItems": [
                        {"type": "null", "properties": {"c": {"$ref": "#/$defs/d1"}}}
                    ]},
                    "d1": {"prefixItems": [{"$ref": "#/$defs/d0"}]}
                }
            }),
            json!([null]),
        ),
        (
            json!({
                "prefixItems": [{"oneOf": [{"type": "null"}, {}]}],
                "anyOf": [
                    {"unevaluatedProperties": true},
                    {
                        "$ref": "#/$defs/d1",
                        "anyOf": [{"type": "null"}, {"$ref": "#/$defs/d0"}],
                        "additionalProperties": true
                    },
                    {"type": "null"}
                ],
                "$defs": {
                    "d0": {
                        "properties": {"a": {"$ref": "#/$defs/d0"}},
                        "anyOf": [{"properties": {"a": {"type": "null"}}}, {"type": "null"}]
                    },
                    "d1": {"prefixItems": [{"type": "boolean"}], "additionalProperties": true}
                }
            }),
            json!([true, null]),
        ),
        // Two unions with a definition that says nothing of arrays, of which one tells the items
        // of some that the other does not.
        (
            json!({
                "allOf": [
                    {"anyOf": [
                        {"$ref": "#/$defs/d0"},
                        {"prefixItems": [{"type": "null"}, {"type": "null"}]}
                    ]},
                    {"anyOf": [{"$ref": "#/$defs/d0"}, {"prefixItems": [{"type": "null"}]}]}
                ],
                "$defs": {"d0": {"properties": {"a": {"$ref": "#/$defs/d0"}}}}
            }),
            json!([null, "s"]),
        ),
        (
            json!({
                "allOf": [
                    {"anyOf": [{"$ref": "#/$defs/d0"}, {"items": {"type": "null"}}]},
                    {"anyOf": [{"$ref": "#/$defs/d0"}, {"type": "array"}]}
                ],
                "$defs": {"d0": {"properties": {"a": {"$ref": "#/$defs/d0"}}}}
            }),
            json!(["s"]),
        ),
        // An object that one schema closes but for the field of a branch, or those of a definition,
        // which another says the shape of.
        (
            json!({"allOf": [
                {"additionalProperties": {"type": "null"}},
                {
                    "anyOf": [{"properties": {"a": {"properties": {}}}}, {}],
                    "unevaluatedProperties": false
                }
            ]}),
            json!({"a": null}),
        ),
        (
            json!({
                "additionalProperties": {"type": "null"},
                "$ref": "#/$defs/d0",
                "$defs": {
                    "d0": {
                        "anyOf": [{}, {"$ref": "#/$defs/d1"}],
                        "unevaluatedProperties": false
                    },
                    "d1": {"properties": {"c": {"$ref": "#/$defs/d1"}}}
                }
            }),
            json!({"c": null}),
        ),
        (
            json!({
                "allOf": [
                    {"$ref": "#/$defs/d1", "unevaluatedProperties": false},
                    {"additionalProperties": {"type": "null"}}
                ],
                "$defs": {"d1": {"properties": {"c": {"$ref": "#/$defs/d1"}}}}
            }),
            json!({"c": null}),
        ),
        // An object that one closes where there is no room to say of its fields what another does:
        // nothing is known of the value, whatever else its schema says.
        (
            json!({
                "anyOf": [
                    {"const": null},
                    {
                        "oneOf": [{"type": "null"}, {}],
                        "additionalProperties": {"type": "null"}
                    }
                ],
                "additionalProperties": false
            }),
            json!(null),
        ),
        // A position of one branch, and arrays that a definition says nothing of beside those
        // whose items it tells, where it is kept for want of room.
        (
            json!({
                "allOf": [{"oneOf": [{"type": "null"}, {"type": "array"}]}],
                "oneOf": [{"prefixItems": [{"type": "null"}]}, {"$ref": "#/$defs/d1"}],
                "$defs": {"d1": {"oneOf": [
                    {"type": "number"},
                    {"properties": {"b": {"type": "array"}}},
                    {"items": {"type": "null"}}
                ]}}
            }),
            json!([["s"]]),
        ),
        // The fields that some of the values of a definition may have and it does not list, beside
        // those that a schema lists: one that refers to itself by another that tells no type.
        (
            json!({
                "$ref": "#/$defs/d1",
                "properties": {"b": {"type": "null"}},
                "$defs": {
                    "d0": {
                        "oneOf": [
                            {"type": ["null", "object"]},
                            {"type": "null", "allOf": [{"$ref": "#/$defs/d1"}]}
                        ],
                        "unevaluatedProperties": true
                    },
                    "d1": {"oneOf": [{"$ref": "#/$defs/d0"}, {}]}
                }
            }),
            json!({"ab": 1.0}),
        ),
        // What a definition says that is read for its types and names alone, past the budget.
        (
            json!({
                "if": {"prefixItems": [{"type": "null"}]},
                "then": {"$ref": "#/$defs/d1", "type": "object"},
                "additionalProperties": {"properties": {"a": {"type": "null"}}},
                "$defs": {
                    "d0": {},
                    "d1": {
                        "$ref": "#/$defs/d0",
                        "properties": {
                            "c": {"oneOf": [{"$ref": "#/$defs/d1"}, {"type": "null"}]},
                            "b": {"properties": {"b": {"type": "number"}}}
                        }
                    }
                }
            }),
            json!({"c": {"a": null, "b": {"b": 1.0}}}),
        ),
    ]
}

/// As [`read_wrongly`], for schemas of the form that [`around`] gives: what the definition says of
/// its fields, of those that some of its objects have, of the others and of its items, beside what
/// the root says of the same.
fn read_wrongly_around() -> Vec<(Value, Value)> {
    let b = json!({"b": {"type": "null"}});
    let c = json!({"properties": {"c": {"properties": {"a": {"type": "null"}}}}});
    let c_has_b = json!({"c": {"properties": {"b": {}}}});
    let cases = [
        (
            json!({"properties": b}),
            json!({"type": "object", "patternProperties": {"^a": {"type": "number"}}}),
            json!({"ab": 1.0}),
        ),
        (
            json!({"properties": b}),
            json!({"type": "object", "anyOf": [
                {"properties": {"p": {"type": "null"}}},
                {"properties": {"q": {}}}
            ]}),
            json!({"p": null}),
        ),
        (
            c.clone(),
            json!({"type": "object", "properties": c_has_b}),
            json!({"c": {"b": 1}}),
        ),
        (
            c.clone(),
            json!({"type": "object", "properties": c_has_b, "additionalProperties": true}),
            json!({"c": {"b": 1}}),
        ),
        (
            c,
            json!({"type": "object", "additionalProperties": {"type": "number"}}),
            json!({"c": 1}),
        ),
        // Of an object that is closed to the fields that no schema gives.
        (
            json!({"properties": b, "unevaluatedProperties": false}),
            json!({"type": "object", "properties": {"p": {}}}),
            json!({"p": null}),
        ),
        (
            json!({"properties": b, "unevaluatedProperties": {"type": "null"}}),
            json!({"type": "object", "patternProperties": {"^p": {"type": "number"}}}),
            json!({"p": 1}),
        ),
        (
            json!({"patternProperties": {"b$": {}}, "unevaluatedProperties": false}),
            json!({"patternProperties": {"^a": {"type": "number"}}}),
            json!({"a": 1.0}),
        ),
        (
            json!({"prefixItems": [{"additionalProperties": true}, {"type": "null"}]}),
            json!({"prefixItems": [{"const": null}]}),
            json!([null]),
        ),
        (
            json!({"items": {"properties": {"a": {}}}}),
            json!({"items": {"patternProperties": {"b$": {"type": "null"}}}}),
            json!([{"b": null}]),
        ),
    ];
    let cases = cases.into_iter();
    cases
        .map(|(root, d0, document)| (around(root, d0), document))
        .collect()
}

#[test]
fn what_was_read_wrongly_holds() {
    for (schema, document) in read_wrongly().into_iter().chain(read_wrongly_around()) {
        assert!(expected(&schema, &document), "{schema}: {document}");
        for budget in 0..60 {
            for (loaded, how) in readings(&schema, budget) {
                let wrong = contradiction(&loaded, &[&loaded.root], &document);
                assert_eq!(wrong, None, "{schema}, read {how}, {budget}: {document}");
            }
        }
    }
}

proptest! {
    /// No load says of a place what a document that the schema is meant for is not: a type, a value
    /// or a length that it has not, a field that it lacks or that is not there (0.41 #16). Nor does
    /// one that its budget cuts short, which leaves unknown what it did not read, nor a schema
    /// written back.
    #[test]
    fn what_a_load_says_holds(
        (schema, documents) in schema_and_documents(),
        budget in 0..60_u64,
    ) {
        let readings = readings(&schema, budget);
        for document in documents.iter().filter(|document| expected(&schema, document)) {
            for (loaded, how) in &readings {
                let wrong = contradiction(loaded, &[&loaded.root], document);
                prop_assert_eq!(wrong, None, "read {} of {}", how, document);
            }
        }
    }
}

proptest! {
    /// All that a document has of what a schema that holds for it tells, a type or a field by its
    /// name, completion offers at its place, as what the values are or as what some of them are:
    /// no load drops it for want of a schema that tells of them all (0.41 #28).
    #[test]
    fn what_a_schema_tells_of_is_offered((schema, documents) in schema_and_documents()) {
        // What a recursive definition says of some of its values is told down to a few levels, and
        // what is beside a `$ref` to it is not all told.
        prop_assume!(!recurses(&schema));
        let [(whole, _), _, (again, _)] = readings(&schema, 0);
        prop_assume!(whole.definitions.is_empty() && !any_lost(&whole.root));
        for document in documents.iter().filter(|document| expected(&schema, document)) {
            for (loaded, how) in [(&whole, "whole"), (&again, "again")] {
                LEFT.set(Some(MOST));
                let missing = unoffered(&schema, &[&schema], loaded, &[&loaded.root], document);
                prop_assert_eq!(missing, None, "read {} of {}: {}", how, document, schema);
            }
        }
    }

    /// A field that no schema of an object gives is what `unevaluatedProperties` says, whichever of
    /// them names it: a load tells of it what it does of one that none of them names (0.41.1 #3).
    #[test]
    fn what_no_schema_gives_is_unevaluated(
        mut schema in schema_and_definitions(),
        needed in prop::option::of(some_names()),
    ) {
        // One that leads to itself is read once for all that refer to it, where nothing tells what
        // it only names.
        prop_assume!(!recurses(&schema));
        schema["type"] = "object".into();
        schema["unevaluatedProperties"] = json!({"type": "string"});
        if let Some(needed) = needed {
            schema["required"] = needed;
        }
        let (loaded, _) = SchemaLoader::new().load(&schema).unwrap();
        let types = |name| loaded.root.field_shape(name).map(|shape| &shape.types[..]);
        // There is no such field where `additionalProperties` closes the object, and what an `if`
        // gives by a pattern or by a `$ref` may be any.
        let unevaluated = Some(&[JsonType::String][..]);
        prop_assume!(types("z") == unevaluated);
        for name in NAMES.into_iter().filter(|name| !may_be_given(&schema, name)) {
            prop_assert_eq!(types(name), unevaluated, "{}: {}", name, schema);
        }
    }

    /// What some of the values are changes no warning, no type of a result and nothing of what an
    /// expression uses: each is as with the same schema that does not tell it (0.41 #28).
    #[test]
    fn what_some_of_the_values_are_is_for_completion_alone(
        schema in schema_and_documents().prop_map(|(schema, _)| schema),
        texts in prop::collection::vec(expression(), 1..8),
    ) {
        let (loaded, _) = SchemaLoader::new().load(&schema).unwrap();
        let mut all = loaded.clone();
        for shape in std::iter::once(&mut all.root).chain(all.definitions.values_mut()) {
            without_some(shape);
        }
        let services = [loaded, all].map(|schema| LanguageService::new(Some(schema)));
        for text in &texts {
            // Some of what is drawn is no expression: `$` or `**` before `%`, `[]` before a step.
            let Ok(expression) = Expression::compile(text) else { continue };
            let reads = expression.reads();
            let [some, all] = services.each_ref().map(|service| {
                let warnings = service.diagnostics(text);
                let warnings = warnings.into_iter().map(|d| (d.code, d.span, d.message));
                let result = format!("{:?}", service.result_type(text));
                (warnings.collect::<Vec<_>>(), result, service.uses(&reads))
            });
            prop_assert_eq!(some, all, "{}: {}", text, schema);
        }
    }
}

/// Adds to the schemas in `schema` what describes a value: its names, its format, what an application
/// says of it. `draw` gives a number under the one it is given.
fn describe(schema: &mut Value, draw: &mut dyn FnMut(usize) -> usize) {
    let Value::Object(keywords) = schema else {
        return;
    };
    for (keyword, value) in keywords.iter_mut() {
        match (keyword.as_str(), value) {
            ("properties" | "patternProperties" | "$defs" | "dependentSchemas", named) => {
                let named = named.as_object_mut().into_iter();
                named.for_each(|named| named.values_mut().for_each(|s| describe(s, draw)));
            }
            ("allOf" | "anyOf" | "oneOf" | "prefixItems", Value::Array(all)) => {
                all.iter_mut().for_each(|schema| describe(schema, draw));
            }
            ("const" | "enum" | "dependentRequired", _) => {}
            (_, schema) => describe(schema, draw),
        }
    }
    const WORDS: [&str; 3] = ["one", "two", "three"];
    for keyword in [
        "title",
        "description",
        "format",
        "x-jlens-domain",
        "x-id",
        "x-note",
    ] {
        if draw(6) == 0 {
            keywords.insert(keyword.to_owned(), WORDS[draw(3)].into());
        }
    }
    if draw(12) == 0 {
        keywords.insert("x-jlens-hidden".to_owned(), true.into());
    }
}

/// An object whose fields may each be any of `schema`, of its definitions and of others, which lead
/// back to that: a load keeps what stands for them all once, however short the schema is.
fn any_of_them(schema: Value, draw: &mut dyn FnMut(usize) -> usize) -> Value {
    let mut root = schema;
    let named = root.as_object_mut().and_then(|root| root.remove("$defs"));
    let mut definitions = match named {
        Some(Value::Object(named)) => named,
        _ => Map::new(),
    };
    let mut all: Vec<Value> = definitions.values().cloned().chain([root]).collect();
    let (any, two) = (
        json!({"$ref": "#/$defs/any"}),
        json!({"$ref": "#/$defs/two"}),
    );
    all.extend([
        json!({"type": "object", "additionalProperties": two}),
        json!({"items": two}),
        json!({"type": "null"}),
        json!({"anyOf": [two, {"type": "null"}]}),
        json!({"type": "object", "properties": {"a": {"type": "integer"}, "b": any}}),
        json!({}),
    ]);
    let mut branches = Vec::new();
    for (i, mut schema) in all.into_iter().enumerate() {
        if draw(4) == 0 {
            continue;
        }
        if let Value::Object(keywords) = &mut schema
            && draw(2) == 0
        {
            let (keyword, inside) = match draw(3) {
                0 => ("items", any.clone()),
                _ => ("properties", json!({["a", "b", "c"][draw(3)]: any})),
            };
            keywords.entry(keyword).or_insert(inside);
        }
        definitions.insert(format!("e{i}"), schema);
        branches.push(json!({"$ref": format!("#/$defs/e{i}")}));
    }
    definitions.insert(
        "two".to_owned(),
        json!({"anyOf": branches.iter().take(2).collect::<Vec<_>>()}),
    );
    let first = branches.first().cloned().unwrap_or(json!({}));
    branches.push(json!({"type": "array", "items": any}));
    definitions.insert("any".to_owned(), json!({"anyOf": branches}));
    let fields = json!({
        "a": any,
        "b": {"$ref": "#/$defs/any", "title": "b"},
        "c": {"anyOf": [any, {"type": "null"}]},
        "d": {"anyOf": [any, first]},
        "e": {"type": "array", "items": any},
        "f": {"anyOf": [two, {}]}
    });
    json!({"type": "object", "properties": fields, "$defs": definitions})
}

/// A service over a schema, and one over the same with other names, values and keywords here and
/// there: two versions of it.
fn versions() -> impl Strategy<Value = [LanguageService; 2]> {
    let schemas = schema_and_definitions().prop_perturb(|schema, mut rng| {
        let mut draw = |count: usize| rng.next_u32() as usize % count;
        let mut old = schema;
        if draw(2) == 0 {
            old = any_of_them(old, &mut draw);
        }
        describe(&mut old, &mut draw);
        let mut new = old.clone();
        describe(&mut new, &mut draw);
        [old, new]
    });
    schemas.prop_map(|schemas| {
        // Of most of what they refer to, a large schema has no copies.
        LEAST.set(0);
        let services = schemas.map(|schema| {
            let (loaded, _) = SchemaLoader::new().load(&schema).unwrap();
            LanguageService::new(Some(loaded))
        });
        LEAST.set(LEAST_BUDGET);
        services
    })
}

/// What each of `services` tells, within these limits, of what `text` uses and of its fields.
fn told(services: &[LanguageService; 2], text: &str, limits: Limits) -> [Told; 2] {
    // Some of what is drawn is no expression.
    let expression = Expression::compile(text).or_else(|_| Expression::compile("$"));
    let reads = expression.unwrap().reads();
    within(limits, || {
        (services.each_ref()).map(|service| (service.uses(&reads), service.fields()))
    })
}

type Told = (Uses, Vec<ListedField>);

/// The paths of the input at which something changed, added or not.
fn changed(changes: &UsesChanges) -> Vec<&String> {
    let input = &changes.input;
    let one = input.added.keys().chain(input.removed.keys());
    one.chain(input.changed.keys()).collect()
}

proptest! {
    /// A definition of many shapes is read once for all the places that refer to it, and each is
    /// told as if it were read there (0.41 #29).
    #[test]
    fn what_is_read_once_is_told_as_if_at_each_place(services in versions(), text in expression()) {
        let [once, each] = [0, usize::MAX].map(|few| {
            told(&services, &text, Limits { few, ..Limits::OURS })
        });
        prop_assert_eq!(once, each);
    }

    /// Where an answer leaves out what it told before, what changed is told at the same paths, and
    /// nothing did where the schema is the same (0.41 #29).
    #[test]
    fn what_is_left_out_is_compared_by_its_digest(services in versions(), text in expression()) {
        let [whole, short] = [Limits::OURS, Limits { again: 0, short: 0, ..Limits::OURS }]
            .map(|limits| told(&services, &text, limits));
        for (one, other) in whole.iter().zip(&short) {
            for (old, new) in [(one, other), (other, one)] {
                prop_assert_eq!(old.0.changes(&new.0), UsesChanges::default());
            }
            // What an entry has is what it had, and it says which of its members are left out.
            for (one, other) in one.1.iter().zip(&other.1) {
                let [mut one, other] = [one, other].map(|f| serde_json::to_value(f).unwrap());
                let omitted = other.get("omitted").and_then(Value::as_object).cloned();
                let mut other = other;
                other.as_object_mut().unwrap().remove("omitted");
                for (name, digest) in omitted.into_iter().flatten() {
                    prop_assert_eq!(digest.as_str().map(str::len), Some(16));
                    let told = one.as_object_mut().unwrap().remove(&name);
                    prop_assert!(told.is_some(), "{}", name);
                    prop_assert!(other.get(&name).is_none(), "{}", name);
                }
                prop_assert_eq!(one, other);
            }
        }
        let all = whole[0].0.changes(&whole[1].0);
        for (old, new) in [(&short, &short), (&whole, &short), (&short, &whole)] {
            let changes = old[0].0.changes(&new[1].0);
            prop_assert_eq!(changed(&changes), changed(&all));
        }
    }

    /// An answer that may not hold all that is read says so, tells of what it lists as one that may,
    /// and has a change where that would have one (0.41 #29).
    #[test]
    fn what_is_not_listed_is_told(
        services in versions(),
        text in expression(),
        held in 0..12_000_usize,
        of_schema in 0..8_usize,
    ) {
        let [whole, part] = [Limits::OURS, Limits { held, of_schema, ..Limits::OURS }]
            .map(|limits| told(&services, &text, limits));
        for (whole, part) in whole.iter().zip(&part) {
            let (all, listed) = (whole.0.input.iter().flatten(), part.0.input.iter().flatten());
            let all: BTreeMap<_, _> = all.collect();
            let mut found = 0;
            let mut out = false;
            for (path, one) in listed {
                let mut one = one.clone();
                out |= one.omitted.remove("paths").is_some();
                match all.get(path) {
                    Some(told) => {
                        prop_assert_eq!(&one, *told, "{}", path);
                        found += 1;
                    }
                    // Of the positions of tuples that are read alike, the nearest is listed, and not
                    // the last found.
                    None => prop_assert!(out && path.contains(['0', '1', '2']), "{}", path),
                }
            }
            prop_assert!(out || found == all.len());
            prop_assert_eq!(part.0.changes(&part.0), UsesChanges::default());
        }
        if !whole[0].0.changes(&whole[1].0).is_empty() {
            prop_assert!(!part[0].0.changes(&part[1].0).is_empty());
        }
    }
}

proptest! {
    /// What is written back reads as the same, most of it the first time and the rest in a few
    /// turns, and is no longer at each: it would have no end in a program that reads a schema, and
    /// writes it back, each time that someone changes a field (0.41 #28).
    #[test]
    fn what_is_written_back_is_no_longer_at_each_turn((schema, _) in schema_and_documents()) {
        const TURNS: usize = 8;
        let (mut read, _) = SchemaLoader::new().load(&schema).unwrap();
        let mut lengths = Vec::new();
        while lengths.len() < TURNS {
            let written = read.to_json_schema();
            let again = Schema::from_json_schema(&written).unwrap();
            if again == read {
                return Ok(());
            }
            lengths.push(written.to_string().len());
            read = again;
        }
        // What a definition that leads to itself says may read in one way and in another by turns.
        let (first, last) = lengths.split_at(TURNS / 2);
        prop_assert!(last.iter().max() <= first.iter().max(), "{:?}: {}", lengths, schema);
    }
}

/// Whether a definition of `root` refers to itself, at any level.
fn recurses(root: &Value) -> bool {
    let definitions = root.get("$defs").and_then(Value::as_object);
    definitions.into_iter().flat_map(Map::values).any(|start| {
        let mut pending = vec![start];
        let mut seen: Vec<*const Value> = Vec::new();
        while let Some(value) = pending.pop() {
            let inside = value.as_object().into_iter().flat_map(Map::values);
            pending.extend(inside.chain(value.as_array().into_iter().flatten()));
            let Some(to) = value.as_object().and_then(|s| target(root, s)) else {
                continue;
            };
            if std::ptr::eq(to, start) {
                return true;
            }
            if !seen.contains(&std::ptr::from_ref(to)) {
                seen.push(to);
                pending.push(to);
            }
        }
        false
    })
}

/// Whether nothing is known of `shape`, or of one inside it, as what a schema says of it was left
/// out: a definition refers to itself for the same value.
fn any_lost(shape: &Shape) -> bool {
    shape.lost || shape.inside().any(any_lost)
}

/// Leaves out what `shape` tells of some of the values, and the items of which that is all it
/// tells, as a load leaves out those of which it tells nothing.
fn without_some(shape: &mut Shape) {
    shape.some_values.clear();
    if shape.known_items().is_none() {
        shape.items = None;
    }
    let (inside, _) = shape.inside_mut();
    inside.for_each(without_some);
}

/// An expression that reads the fields drawn, one that parses.
fn expression() -> impl Strategy<Value = String> {
    let step = prop::sample::select(vec![
        "a",
        "b",
        "c",
        "ab",
        "ab",
        "a[0]",
        "b[1]",
        "c[0][1]",
        "a[b = 1]",
        "b[$ > 1]",
        "c[]",
        "*",
        "**",
        "$",
        "%",
        "[a, b]",
        "(a; b)",
        "{'k': a}",
        "$count($)",
        "a[b][0]",
    ]);
    let path = prop::collection::vec(step, 1..4).prop_map(|steps| match steps.join(".") {
        // `%` has no parent where a path starts.
        path if path.starts_with('%') => format!("a.{path}"),
        path => path,
    });
    let forms = vec![
        "P",
        "P + 1",
        "P = 's'",
        "P = Q",
        "Q in P",
        "$sum(P)",
        "$exists(P) and Q",
        "P ? Q : 1",
        "$map(P, function($v) { $v.a })",
        "$keys(P)",
        "$merge([P, Q])",
        "P{b: Q}",
        "P^(b)",
        "($x := P; $x.b & 's')",
        "$sift(P, function($v) { $v })",
        "P ~> |a|{'b': 1}|",
        "$uppercase(P)",
        "$zip(P, Q)",
        "-P",
        "P#$i.b[$i]",
        "P@$x.a[$x.b]",
        "$reverse(P)[0]",
    ];
    (prop::sample::select(forms), path.clone(), path).prop_map(|(form, p, q)| {
        form.replace("$exists(P) and Q", &format!("$exists({p}) and {q}"))
            .replace('P', &p)
            .replace('Q', &q)
    })
}

/// Samples whose scalars are a few, which repeat.
fn samples() -> impl Strategy<Value = Vec<Value>> {
    let values = [
        json!(null),
        json!(true),
        json!(1),
        json!(1.0),
        json!(2.5),
        json!((1_i64 << 53) + 1),
        json!(-(1_i64 << 53) - 1),
        json!(i64::MIN),
        json!(u64::MAX),
        json!("open"),
        json!("paid"),
        json!("2024-01-02"),
    ];
    let few = prop::collection::vec(prop::sample::select(values.to_vec()), 1..5);
    few.prop_flat_map(|few| {
        let value = prop::sample::select(few).prop_recursive(3, 12, 3, |inner| {
            let fields =
                prop::collection::btree_map(prop::sample::select(&NAMES[..]), inner.clone(), 0..4);
            let object = |(name, value): (&str, Value)| (name.to_owned(), value);
            prop_oneof![
                prop::collection::vec(inner, 0..3).prop_map(Value::from),
                fields.prop_map(move |fields| Value::Object(
                    fields.into_iter().map(object).collect()
                )),
            ]
        });
        prop::collection::vec(value, 1..10)
    })
}

/// Overrides that give the types of a few paths, one inside another or not.
fn types_given() -> impl Strategy<Value = BTreeMap<String, Override>> {
    let paths = &["", "a", "a.b", "a[]", "[]", "[].a", "b", "ab.c", "c[].a"][..];
    let types = prop::collection::vec(one_of(&TYPES), 1..3);
    let given = types.prop_map(|types| serde_json::from_value(json!({"type": types})).unwrap());
    prop::collection::btree_map(
        prop::sample::select(paths).prop_map(str::to_owned),
        given,
        0..4,
    )
}

proptest! {
    /// The samples are valid for the schema inferred from them, and hold what a load of it says;
    /// it is read back as it was written, with overrides of the types too, beside which nothing
    /// is left of the others (0.41 #16).
    #[test]
    fn what_is_inferred_takes_its_samples(samples in samples(), overrides in types_given()) {
        let mut schema = Schema::infer(&samples);
        let mut one_by_one = Schema::new();
        samples.iter().for_each(|sample| one_by_one.observe(sample));
        prop_assert_eq!(&one_by_one, &schema);
        let read_back = |schema: &Schema| {
            let written = schema.to_json_schema();
            let (read, report) = SchemaLoader::new().load(&written).unwrap();
            assert!(report.is_empty(), "{written}: {report:?}");
            assert_eq!(read.root, schema.root.without_state(), "{written}");
            (written, read)
        };
        let (written, read) = read_back(&schema);
        for sample in &samples {
            LEFT.set(Some(MOST));
            prop_assert!(valid(&written, &written, sample), "{} of {}", sample, written);
            prop_assert_eq!(contradiction(&read, &[&read.root], sample), None, "{}", sample);
        }
        prop_assert!(schema.apply_overrides(&overrides).is_empty());
        read_back(&schema);
        for (path, given) in &overrides {
            let below = |other: &&String| {
                let rest = other.strip_prefix(path.as_str());
                rest.is_some_and(|rest| !rest.is_empty())
            };
            let shape = schema.shape_at(path).unwrap();
            let types = given.types.as_ref().unwrap();
            if !overrides.keys().any(|other| below(&other)) {
                prop_assert_eq!(&shape.types, types, "{}", path);
            }
            let has = |some: &[JsonType]| some.iter().any(|ty| shape.types.contains(ty));
            prop_assert!(has(&[JsonType::Object]) || shape.fields.is_empty());
            let arrays = shape.items.is_some() || shape.min_items.is_some();
            prop_assert!(has(&[JsonType::Array]) || !arrays);
            prop_assert!(has(&[JsonType::Integer, JsonType::Number]) || shape.minimum.is_none());
            prop_assert!(has(&[JsonType::String]) || shape.format.is_none());
            // The list of the scalars seen would refuse the object that a path below declares.
            let listed = shape.enumeration.is_some();
            prop_assert!(!listed || !has(&[JsonType::Object, JsonType::Array]), "{}", path);
            for value in shape.enumeration.iter().flatten().chain(&shape.examples) {
                let typed = shape.types.iter().any(|ty| is_of(value, ty.name()));
                prop_assert!(typed, "{} at {}", value, path);
            }
        }
    }
}
