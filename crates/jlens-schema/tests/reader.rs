//! The JSON Schema reader's second pass (0.38): tuples read as one position or another,
//! definitions beside the keywords of their `$ref`, `allOf` merged keyword by keyword, and deep
//! shapes walked within the stack.

use std::collections::BTreeMap;

use jlens_schema::{CompletionKind, JsonType, LanguageService, Override, Schema, Shape};
use serde_json::{Value, json};

fn load(document: Value) -> Schema {
    Schema::from_json_schema(&document).unwrap()
}

fn codes(schema: &Schema, text: &str) -> Vec<String> {
    LanguageService::new(Some(schema.clone()))
        .diagnostics(text)
        .into_iter()
        .map(|d| d.code.to_string())
        .collect()
}

fn required(schema: &Schema, parent: &str, name: &str) -> Option<bool> {
    schema
        .shape_at(parent)?
        .fields
        .get(name)
        .map(|f| f.required)
}

/// A list whose nodes have an `id`, a `name` and the `next` node, which may be `null`
/// (OpenAPI 3.0's `nullable`).
fn node() -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {"type": "string"},
            "name": {"type": "string"},
            "next": {"$ref": "#/$defs/node", "nullable": true}
        }
    })
}

#[test]
fn the_items_of_a_closed_tuple_are_one_position_or_another() {
    let schema = load(json!({
        "type": "object",
        "properties": {
            "pair": {
                "type": "array",
                "prefixItems": [{"enum": ["a"]}, {"enum": ["b"]}],
                "items": false
            },
            "mixed": {"type": "array", "prefixItems": [{"type": "string"}, {}], "items": false},
            "rows": {
                "type": "array",
                "prefixItems": [
                    {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]},
                    {"type": "object", "properties": {"name": {"type": "string"}}}
                ],
                "items": false
            }
        }
    }));
    // An item is `a` or `b`: neither is outside the values.
    assert!(codes(&schema, "pair[$ = 'b']").is_empty());
    assert_eq!(codes(&schema, "pair[$ = 'c']"), ["W0206"]);
    // The second position says nothing of its type.
    assert!(codes(&schema, "mixed[$ + 1 > 0]").is_empty());
    // Only the first row has an `id`.
    assert_eq!(required(&schema, "rows[]", "id"), Some(false));
    // Still written back as a closed tuple.
    let doc = schema.to_json_schema();
    assert_eq!(doc["properties"]["pair"]["items"], false);
    assert_eq!(Schema::from_json_schema(&doc).unwrap(), schema);
}

#[test]
fn a_reference_with_percent_encoding_reads_back_as_itself() {
    let schema = load(json!({
        "$defs": {"a b": {
            "type": "object",
            "properties": {"name": {"type": "string"}, "next": {"$ref": "#/$defs/a%20b"}}
        }},
        "type": "object",
        "properties": {"head": {"$ref": "#/$defs/a%20b"}}
    }));
    assert!(schema.definitions.contains_key("a b"));
    let doc = schema.to_json_schema();
    let back = Schema::from_json_schema(&doc).unwrap();
    assert_eq!(back, schema);
    assert_eq!(codes(&back, "head.next.nme"), ["W0201"]);
}

#[test]
fn keywords_beside_a_reference_to_a_definition_are_kept() {
    let schema = load(json!({
        "$defs": {"node": node()},
        "type": "object",
        "properties": {
            "head": {"$ref": "#/$defs/node", "required": ["id"]},
            "tail": {"$ref": "#/$defs/node", "type": "object", "required": ["id"]},
            "tagged": {"$ref": "#/$defs/node", "properties": {"tag": {"type": "string"}}}
        }
    }));
    assert_eq!(required(&schema, "head", "id"), Some(true));
    assert_eq!(
        schema.shape_at("head.id").unwrap().types,
        [JsonType::String]
    );
    assert!(!schema.definitions["node"].fields["id"].required);
    // The fields are those of the definition, not any field.
    assert_eq!(codes(&schema, "tail.nme"), ["W0201"]);
    assert!(codes(&schema, "tail.id & tail.next.name").is_empty());
    assert!(codes(&schema, "tagged.tag & tagged.name").is_empty());
    assert_eq!(codes(&schema, "tagged.tg"), ["W0201"]);
    assert_eq!(
        Schema::from_json_schema(&schema.to_json_schema()).unwrap(),
        schema
    );

    // Inside the definition, at every depth: the place is a definition of its own.
    let schema = load(json!({
        "$defs": {"item": {
            "type": "object",
            "properties": {
                "id": {"type": "string"},
                "child": {"$ref": "#/$defs/item", "required": ["id"]}
            }
        }},
        "type": "object",
        "properties": {"top": {"$ref": "#/$defs/item"}}
    }));
    // Written back, `item` no longer leads back to itself, and is copied: it reads the same.
    let back = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    for schema in [schema, back] {
        assert_eq!(required(&schema, "top", "id"), Some(false));
        for parent in ["top.child", "top.child.child", "top.child.child.child"] {
            assert_eq!(required(&schema, parent, "id"), Some(true), "{parent}");
        }
        assert_eq!(codes(&schema, "top.child.child.nme"), ["W0201"]);
    }
}

#[test]
fn all_of_merges_each_keyword() {
    let schema = load(json!({
        "$defs": {"names": {"type": "array", "items": {"type": "string"}}},
        "type": "object",
        "properties": {
            "list": {"allOf": [{"type": "array", "items": {"type": "string"}}, {"minItems": 2}]},
            "most": {"allOf": [
                {"type": "array", "minItems": 1},
                {"type": "array", "minItems": 3}
            ]},
            "count": {"allOf": [
                {"type": "number", "minimum": 0, "examples": [1]},
                {"maximum": 10, "x-jlens-hidden": true, "examples": [5]}
            ]},
            "inherited": {"$ref": "#/$defs/names", "items": {"description": "A name"}},
            "branch": {
                "allOf": [{"type": "array", "items": {"type": "string"}}],
                "items": {"description": "A name"}
            }
        }
    }));
    let at = |path: &str| schema.shape_at(path).unwrap();
    assert_eq!(at("list").min_items, Some(2));
    assert_eq!(at("most").min_items, Some(3));
    let count = at("count");
    assert_eq!((count.minimum, count.maximum), (Some(0.0), Some(10.0)));
    assert!(count.hidden);
    assert_eq!(count.examples, [json!(1), json!(5)]);
    for path in ["inherited[]", "branch[]"] {
        assert_eq!(at(path).types, [JsonType::String], "{path}");
        assert_eq!(at(path).description.as_deref(), Some("A name"), "{path}");
    }
}

#[test]
fn a_definition_hidden_hides_the_fields_that_refer_to_it() {
    let schema = load(json!({
        "$defs": {"secret": {
            "type": "object",
            "x-jlens-hidden": true,
            "properties": {"key": {"type": "string"}, "inner": {"$ref": "#/$defs/secret"}}
        }},
        "type": "object",
        "properties": {"name": {"type": "string"}, "secret": {"$ref": "#/$defs/secret"}}
    }));
    let service = LanguageService::new(Some(schema.clone()));
    let labels: Vec<String> = (service.complete("", 0).items.into_iter())
        .filter(|i| i.kind == CompletionKind::Field)
        .map(|i| i.label)
        .collect();
    assert_eq!(labels, ["name"]);
    let paths: Vec<String> = schema.fields().into_iter().map(|f| f.path).collect();
    assert_eq!(paths, ["$", "name"]);
}

#[test]
fn nothing_is_indexed_inside_extensions() {
    let schema = load(json!({
        "$defs": {"item": {"$anchor": "item", "type": "number"}},
        "type": "object",
        "properties": {"n": {"$ref": "#item"}},
        "x-meta": {"$anchor": "item", "type": "string"}
    }));
    assert_eq!(schema.shape_at("n").unwrap().types, [JsonType::Number]);
}

#[test]
fn an_object_in_all_of_keeps_the_other_branch_closed() {
    let closed = json!({"properties": {"id": {"type": "string"}}, "additionalProperties": false});
    for object in [
        json!({"type": "object"}),
        json!({"type": "object", "required": ["id"]}),
    ] {
        let schema = load(json!({"allOf": [object, closed]}));
        assert_eq!(codes(&schema, "typo"), ["W0201"], "{object}");
        assert!(codes(&schema, "id").is_empty());
        assert_eq!(schema.to_json_schema()["additionalProperties"], false);
    }
}

#[test]
fn a_required_field_has_the_shape_of_the_other_fields() {
    let schema = load(json!({
        "type": "object",
        "required": ["id"],
        "additionalProperties": {"type": "number"}
    }));
    assert_eq!(schema.root.fields["id"].shape.types, [JsonType::Number]);
    let schema = load(json!({
        "type": "object",
        "properties": {"a": {"type": "string"}},
        "required": ["a", "b"],
        "patternProperties": {"^b": {"type": "boolean"}}
    }));
    assert_eq!(schema.root.fields["b"].shape.types, [JsonType::Boolean]);
    assert!(schema.root.fields["b"].required);
}

#[test]
fn a_nullable_reference_to_a_definition() {
    let schema = load(json!({
        "$defs": {"node": node()},
        "type": "object",
        "properties": {"head": {"$ref": "#/$defs/node"}}
    }));
    assert!(codes(&schema, "head.next = null").is_empty());
    assert!(codes(&schema, "head.next.next.name").is_empty());
    assert_eq!(codes(&schema, "head.next.nme"), ["W0201"]);
    // Written back as one or the other, not both at once, which no value is.
    let doc = schema.to_json_schema();
    assert_eq!(
        doc["$defs"]["node"]["properties"]["next"],
        json!({"anyOf": [{"$ref": "#/$defs/node"}, {"type": "null"}]})
    );
    assert_eq!(Schema::from_json_schema(&doc).unwrap(), schema);
}

#[test]
fn an_override_beside_a_reference_changes_the_definition_s_field() {
    let mut schema = load(json!({
        "$defs": {"node": node()},
        "type": "object",
        "properties": {"head": {"$ref": "#/$defs/node"}}
    }));
    let overrides: BTreeMap<String, Override> =
        serde_json::from_value(json!({"head.next.name": {"description": "The name"}})).unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    let name = schema.shape_at("head.next.name").unwrap();
    assert_eq!(name.types, [JsonType::String]);
    assert_eq!(name.description.as_deref(), Some("The name"));
    assert!(
        schema.definitions["node"].fields["next"]
            .shape
            .fields
            .is_empty()
    );
}

#[test]
fn deep_shapes_are_walked_within_the_stack() {
    // Each level an array of the next, past what a small stack holds.
    let mut shape = Shape::default();
    for _ in 0..100_000 {
        let mut outer = Shape::default();
        outer.types = vec![JsonType::Array];
        outer.items = Some(Box::new(shape));
        shape = outer;
    }
    let schema = Schema {
        root: shape,
        ..Schema::default()
    };
    let walked = std::thread::Builder::new()
        .stack_size(256 << 10)
        .spawn(move || {
            let doc = schema.to_json_schema();
            let copy = schema.root.without_state();
            let summary = schema.root.type_summary();
            let deep = summary.starts_with("array<array<");
            // A shape drops the shapes inside without recursion (0.39 #20), and so does
            // `drop_json` a JSON value.
            drop((schema, copy));
            jlens_core::drop_json(doc);
            deep
        })
        .unwrap()
        .join()
        .unwrap();
    assert!(walked);
}

#[test]
fn override_paths_take_at_most_1000_steps() {
    // Each step of a path that an override creates is a shape inside the one before: a longer
    // path built a chain of shapes deeper than any value, which overflowed the stack (0.39 #20).
    let path = |steps: usize| format!("{}a", "a.".repeat(steps - 1));
    let overrides = |path: &str| -> BTreeMap<String, Override> {
        let described = serde_json::from_value(json!({"description": "deep"})).unwrap();
        BTreeMap::from([(path.to_owned(), described)])
    };
    let mut schema = Schema::default();
    assert!(schema.apply_overrides(&overrides(&path(1000))).is_empty());
    let deepest = schema.shape_at(&path(1000)).unwrap();
    assert_eq!(deepest.description.as_deref(), Some("deep"));
    // `[]` is a step too.
    for longer in [format!("{}[]", path(1000)), path(1001), path(6000)] {
        assert_eq!(
            schema.apply_overrides(&overrides(&longer)),
            std::slice::from_ref(&longer)
        );
        assert!(
            schema
                .missing_override_paths(&overrides(&longer))
                .is_empty()
        );
    }
    // The chain of 1,000 shapes compares, serializes and drops on a small stack (0.40 #9).
    let copy = schema.clone();
    std::thread::Builder::new()
        .stack_size(128 << 10)
        .spawn(move || {
            assert!(schema == copy);
            assert!(serde_json::to_string(&schema).unwrap().contains("deep"));
            drop((schema, copy));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_schema_as_deep_as_the_reader_allows_loads_within_the_stack() {
    // Each level two schemas deep: a branch of `anyOf`, and a field of it.
    let branches = |levels: usize| {
        let mut doc = json!({"type": "string"});
        for _ in 0..levels {
            doc = json!({
                "allOf": [{"type": "object"}],
                "anyOf": [
                    {"type": "object", "properties": {"a": doc}},
                    {"type": "object", "additionalProperties": {"type": "string"}}
                ]
            });
        }
        doc
    };
    // And through the fields of `then`, which hold for some values only.
    let conditions = |levels: usize| {
        let mut doc = json!({"type": "string"});
        for _ in 0..levels {
            doc = json!({"type": "object", "if": {"required": ["a"]}, "then": {"properties": {"a": doc}}});
        }
        doc
    };
    // Built here: a document this deep takes more stack to build than to read.
    let (shallow, deep, conditional) = (branches(32), branches(48), conditions(30));
    let loaded = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn_scoped(scope, || {
                (
                    Schema::from_json_schema(&shallow).is_ok(),
                    Schema::from_json_schema(&deep).is_err(),
                    Schema::from_json_schema(&conditional).is_ok(),
                )
            })
            .unwrap()
            .join()
            .unwrap()
    });
    assert_eq!(loaded, (true, true, true), "{loaded:?}");
}
