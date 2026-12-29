//! What a load says of a place holds in every document that the schema is meant for: random
//! schemas, of the keywords that speak of what is in a value or of when a schema holds, against
//! random documents. What a schema says of a document is told here apart from the reader: whether
//! it is valid ([`valid`]), and whether the schemas that hold for it tell of all that is in it
//! ([`tells`]). So is whether samples are valid for the schema inferred from them.

use std::cell::Cell;
use std::collections::BTreeMap;

use proptest::prelude::*;
use serde_json::{Map, Value, json};

use super::{Importer, SchemaLoader};
use crate::shape::{JsonType, Override, Schema, Shape};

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
        let keywords = prop_oneof![
            2 => one("type", types().boxed()),
            4 => one("properties", named(&NAMES, 3).boxed()),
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

/// A schema with its two definitions, and documents drawn from what it says.
fn schema_and_documents() -> impl Strategy<Value = (Value, Vec<Value>)> {
    let root = (schema(), prop::bool::weighted(0.3), schema(), schema());
    let root = root.prop_map(|(root, object, d0, d1)| {
        let mut root = match root {
            Value::Object(root) => root,
            _ => Map::new(),
        };
        if object {
            root.insert("type".into(), "object".into());
        }
        root.insert("$defs".into(), json!({"d0": d0, "d1": d1}));
        Value::Object(root)
    });
    root.prop_perturb(|root, mut rng| {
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
    ]
}

#[test]
fn what_was_read_wrongly_holds() {
    for (schema, document) in read_wrongly() {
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
