//! The JSON Schema reader's second pass (0.38): tuples read as one position or another,
//! definitions beside the keywords of their `$ref`, `allOf` merged keyword by keyword, and deep
//! shapes walked within the stack.

use std::collections::BTreeMap;

use jlens_schema::{
    CompletionKind, JsonType, LanguageService, Override, Schema, SchemaLoader, Shape,
};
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
fn override_paths_take_at_most_64_steps() {
    // Each step of a path that an override creates is a shape inside the one before: a longer
    // path built a chain of shapes deeper than any value, which overflowed the stack (0.39 #20),
    // and past 64 one whose schema did not load (0.40 #62).
    let path = |steps: usize| format!("{}a", "a.".repeat(steps - 1));
    let overrides = |path: &str| -> BTreeMap<String, Override> {
        let described = serde_json::from_value(json!({"description": "deep"})).unwrap();
        BTreeMap::from([(path.to_owned(), described)])
    };
    let mut schema = Schema::default();
    assert!(schema.apply_overrides(&overrides(&path(64))).is_empty());
    let deepest = schema.shape_at(&path(64)).unwrap();
    assert_eq!(deepest.description.as_deref(), Some("deep"));
    let loaded = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    assert_eq!(loaded.root, schema.root);
    // `[]` is a step too.
    for longer in [format!("{}[]", path(64)), path(65), path(1000), path(6000)] {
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
    // Through a reference, the steps are those inside the definition: a recursive schema's
    // paths may be longer.
    let tree = json!({"type": "object", "properties": {"a": {"$ref": "#"}}});
    let mut tree = Schema::from_json_schema(&tree).unwrap();
    assert!(tree.apply_overrides(&overrides(&path(900))).is_empty());
    let node = tree.shape_at(&path(900)).unwrap();
    assert_eq!(node.description.as_deref(), Some("deep"));
    // A chain of 1,000 shapes, made in code, compares, serializes, is shown and drops on a small
    // stack (0.40 #9).
    let mut schema = Schema::default();
    let mut deepest = &mut schema.root;
    for _ in 0..1000 {
        deepest = &mut deepest.fields.entry("a".to_owned()).or_default().shape;
    }
    deepest.description = Some("deep".to_owned());
    for kib in [128, 256] {
        let (schema, copy) = (schema.clone(), schema.clone());
        std::thread::Builder::new()
            .stack_size(kib << 10)
            .spawn(move || {
                assert!(schema == copy);
                assert!(serde_json::to_string(&schema).unwrap().contains("deep"));
                // `Debug` shows it all, indented or not (0.41 #21).
                for shown in [format!("{schema:?}"), format!("{schema:#?}")] {
                    assert_eq!(shown.matches("\"fields\"").count(), 1000);
                    assert!(shown.contains("deep"));
                }
                drop((schema, copy));
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
fn the_schema_inferred_from_a_sample_of_any_depth_loads() {
    // A sample nested more than 64 levels gave a schema that the load refused as nested too deep
    // (0.40 #62).
    fn nest(kind: usize, level: usize, inside: Value) -> Value {
        match (kind, level % 3) {
            (0, _) | (2, 1 | 2) => json!({"a": inside, "b": 1}),
            _ => json!([inside, {"c": "x"}]),
        }
    }
    for levels in [1, 62, 63, 64, 65, 66, 200, 1000] {
        for kind in 0..3 {
            let sample = (0..levels).fold(json!("x"), |inside, i| nest(kind, i, inside));
            let samples = [sample, json!(null)];
            let schema = Schema::infer(&samples);
            let written = schema.to_json_schema();
            let loaded = Schema::from_json_schema(&written)
                .unwrap_or_else(|e| panic!("{levels} levels of kind {kind}: {e}"));
            assert_eq!(loaded.root, schema.root.without_state(), "{levels}, {kind}");
            jlens_core::drop_json(written);
            samples.into_iter().for_each(jlens_core::drop_json);
        }
    }
    // The last level tells an object and an array, not what they hold.
    let sample = (0..65).fold(json!({"deep": 1}), |inside, _| json!({ "a": inside }));
    let schema = Schema::infer(&[sample]);
    let path = |steps: usize| format!("{}a", "a.".repeat(steps - 1));
    let last = schema.shape_at(&path(64)).unwrap();
    assert_eq!(last.type_summary(), "object");
    assert!(last.fields.is_empty());
    let service = LanguageService::new(Some(schema));
    let read = format!("{}.any", path(65));
    assert!(
        service.diagnostics(&read).is_empty(),
        "nothing is known there"
    );
}

#[test]
fn a_schema_as_deep_as_the_reader_allows_loads_within_the_stack() {
    // Each level two schemas deep: a branch of `anyOf`, which counts none, and a field of it.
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
    // The same through `allOf`.
    let parts = |levels: usize| {
        let mut doc = json!({"type": "string"});
        for _ in 0..levels {
            doc = json!({"allOf": [{"type": "object", "properties": {"a": doc}}]});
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
    let (deepest, deeper) = (branches(64), branches(65));
    let (merged, conditional) = (parts(64), conditions(64));
    let loaded = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(256 << 10)
            .spawn_scoped(scope, || {
                (
                    Schema::from_json_schema(&deepest).is_ok(),
                    Schema::from_json_schema(&deeper).is_err(),
                    Schema::from_json_schema(&merged).is_ok(),
                    Schema::from_json_schema(&conditional).is_ok(),
                )
            })
            .unwrap()
            .join()
            .unwrap()
    });
    assert_eq!(loaded, (true, true, true, true));
}

/// A value `levels` deep: arrays, or objects of one field.
fn nested(levels: usize, object: bool) -> Value {
    let mut value = Value::from(1);
    for _ in 0..levels {
        value = match object {
            true => [("a".to_owned(), value)].into_iter().collect(),
            false => Value::Array(vec![value]),
        };
    }
    value
}

/// An object of one member, moved into it: `json!` would copy the value by recursion.
fn holding(name: &str, value: Value) -> Value {
    [(name.to_owned(), value)].into_iter().collect()
}

/// The keywords whose values a schema keeps as written, each with a value of `levels`.
fn kept_values(levels: usize, object: bool) -> [(&'static str, Value); 4] {
    let listed = |value| Value::Array(vec![value]);
    [
        ("enum", listed(nested(levels, object))),
        ("const", nested(levels, object)),
        ("examples", listed(nested(levels, object))),
        ("x-acme", nested(levels, object)),
    ]
}

/// The levels of the values a schema keeps that a test on a thread of `kib` takes: 64, the most
/// it keeps. The derived clone of a type that holds one takes 31 KiB of the stack for them in a
/// release build, and 160 in a debug one.
fn kept_levels(kib: usize) -> usize {
    match cfg!(debug_assertions) && kib < 256 {
        true => 16,
        false => 64,
    }
}

/// The values a schema keeps nest at most 64 levels: a schema or an override with one deeper is
/// refused, and what is kept clones, compares, serializes and drops on a thread of 128 KiB. An
/// override whose `title` was 990 levels deep overflowed one of 512 KiB as it was refused, and
/// a schema with such an `example` one of 128 KiB as it was dropped (0.40 #57).
#[test]
fn the_values_a_schema_keeps_are_bounded() {
    fn run(kept: usize) {
        for object in [false, true] {
            for (keyword, value) in kept_values(kept, object) {
                let field = holding("f", holding(keyword, value));
                let doc = holding("properties", field);
                let schema = Schema::from_json_schema(&doc).unwrap();
                let copy = schema.clone();
                assert!(copy == schema, "{keyword}");
                let text = serde_json::to_string(&schema).unwrap();
                assert!(text.len() > 2 * kept, "{keyword}");
                let written = schema.to_json_schema();
                let kept = if keyword == "const" { "enum" } else { keyword };
                assert!(written["properties"]["f"].get(kept).is_some(), "{keyword}");
                let fields = LanguageService::new(Some(schema)).fields();
                assert!(fields.clone() == fields);
                assert_eq!(fields.last().map(|f| f.path.as_str()), Some("f"));
                assert!(!serde_json::to_string(&fields).unwrap().is_empty());
                drop((copy, fields));
                jlens_core::drop_json(written);
                jlens_core::drop_json(doc);
            }
            for levels in [65, 990] {
                for (keyword, value) in kept_values(levels, object) {
                    let doc = holding(keyword, value);
                    let refused = Schema::from_json_schema(&doc).unwrap_err();
                    assert!(refused.contains(&format!("`{keyword}`")), "{refused}");
                    jlens_core::drop_json(doc);
                }
            }
            // An override, given as JSON values to a binding: read, and refused.
            let read = |keyword: &str, value: Value| {
                jlens_core::deserialize_json::<Override>(holding(keyword, value))
            };
            for (keyword, value) in kept_values(kept, object) {
                if keyword != "const" {
                    let given = read(keyword, value).unwrap();
                    let copy = given.clone();
                    assert!(copy == given, "{keyword}");
                    assert!(serde_json::to_string(&copy).unwrap().len() > 2 * kept);
                }
            }
            for keyword in [
                "title",
                "description",
                "type",
                "enum",
                "format",
                "examples",
                "x-jlens-hidden",
                "x-jlens-domain",
                "x-acme",
                "label",
                "other",
            ] {
                assert!(read(keyword, nested(990, object)).is_err(), "{keyword}");
                let listed = Value::Array(vec![nested(990, object)]);
                assert!(read(keyword, listed).is_err(), "{keyword}");
            }
            // A literal the caller gives, as deep as it is.
            let literal = nested(990, object);
            assert!(jlens_schema::value_literal(&literal, '"').len() > 990);
            // A document given to the load, which reads what the `$ref` leads to.
            let schema = json!({"$ref": "https://example.org/b.json#/a"});
            let mut given = Some(holding("b", literal));
            let loaded = SchemaLoader::new().load_asking("", &schema, |_, _| Ok(given.take()));
            assert_eq!(loaded.unwrap().1.unresolved.len(), 1);
        }
    }
    for kib in [128, 256] {
        std::thread::Builder::new()
            .stack_size(kib << 10)
            .spawn(move || run(kept_levels(kib)))
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("failed on a stack of {kib} KiB"));
    }
}

/// What an override refuses, by keyword, and what it reads, as when each of its members was read
/// as a JSON value first (0.40 #57).
#[test]
fn an_override_reads_its_members_one_by_one() {
    let read = |doc: Value| serde_json::from_value::<Override>(doc);
    let whole = read(json!({
        "title": "T", "description": null, "type": ["integer", "number", "null"],
        "enum": [1, 1.5, "a", null, true, {"b": [-2]}], "examples": [], "format": null,
        "x-jlens-hidden": false, "x-acme": {}
    }))
    .unwrap();
    assert_eq!(whole.title.as_deref(), Some("T"));
    assert_eq!(whole.description, None);
    assert_eq!(whole.types, Some(vec![JsonType::Null, JsonType::Number]));
    let listed = vec![
        json!(1),
        json!(1.5),
        json!("a"),
        json!(null),
        json!(true),
        json!({"b": [-2]}),
    ];
    assert_eq!(whole.enumeration, Some(listed));
    assert_eq!(whole.examples, Some(Vec::new()));
    assert_eq!(whole.hidden, Some(false));
    assert_eq!(whole.extensions["x-acme"], json!({}));
    assert_eq!(read(json!({"type": null})).unwrap().types, None);
    for doc in [
        json!({"title": 1}),
        json!({"type": []}),
        json!({"type": "text"}),
        json!({"enum": "a"}),
        json!({"x-jlens-hidden": "yes"}),
        json!({"x-jlens-presence": 1}),
        json!({"unknown": 1}),
        json!([]),
        json!(null),
    ] {
        assert!(read(doc.clone()).is_err(), "{doc}");
    }
    // JSON text tells where, once.
    let error = serde_json::from_str::<Override>("{\n\"title\": 1}").unwrap_err();
    assert_eq!((error.line(), error.column()), (2, 10), "{error}");
    assert_eq!(error.to_string().matches("at line").count(), 1, "{error}");
}
