//! The fields of a schema, listed ([`Schema::fields`]): what completion and hover tell of each,
//! with its own `x-` keywords.

use std::collections::BTreeMap;

use jlens_schema::{JsonType, ListedField, Override, Schema, SchemaLoader};
use serde_json::{Value, json};

fn listed(schema: &Schema) -> BTreeMap<String, ListedField> {
    schema
        .fields()
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect()
}

/// An order whose fields carry an application's own keys, a customer behind a `$ref` with
/// keys of its own and of its place, a hidden field with fields under it, and an unknown place.
fn order() -> Value {
    json!({
        "$defs": {
            "customer": {
                "type": "object",
                "title": "Customer",
                "x-entity": "customer",
                "required": ["name"],
                "properties": {"name": {"type": "string", "x-attribute-id": 2}}
            }
        },
        "type": "object",
        "title": "Order",
        "x-entity": "order",
        "required": ["id"],
        "properties": {
            "id": {"type": "integer", "description": "The key", "x-attribute-id": 1},
            "customer": {"$ref": "#/$defs/customer", "x-attribute-id": 3, "x-entity": "buyer"},
            "audit": {
                "type": "object",
                "x-jlens-hidden": true,
                "properties": {"by": {"type": "string"}}
            },
            "carrier": {"$ref": "carrier.json", "description": "Who ships it"},
            "code": {"type": ["string", "null"], "x-jlens-domain": "codes"},
            "odd name": {"anyOf": [{"type": "number"}, {"type": "string"}]}
        }
    })
}

/// The case of `fixtures/fields/cases.json`, which every package lists with the same JSON.
#[test]
fn the_shared_case() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/fields/cases.json"
    );
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let (schema, _) = SchemaLoader::new().load(&fixture["schema"]).unwrap();
    let service = jlens_schema::LanguageService::new(Some(schema));
    assert_eq!(
        serde_json::to_value(service.fields()).unwrap(),
        fixture["fields"]
    );
    assert!(jlens_schema::LanguageService::new(None).fields().is_empty());
}

#[test]
fn each_field_with_what_completion_and_hover_tell() {
    let (schema, _) = SchemaLoader::new().load(&order()).unwrap();
    let fields = listed(&schema);
    assert_eq!(
        fields.keys().collect::<Vec<_>>(),
        [
            "$",
            "`odd name`",
            "carrier",
            "code",
            "customer",
            "customer.name",
            "id"
        ]
    );
    let root = &fields["$"];
    assert_eq!(
        (root.label.as_deref(), root.required),
        (Some("Order"), None)
    );
    assert_eq!(root.extensions["x-entity"], "order");

    let id = &fields["id"];
    assert_eq!(id.types, [JsonType::Integer]);
    assert_eq!(
        (id.required, id.description.as_deref()),
        (Some(true), Some("The key"))
    );
    assert_eq!(id.extensions["x-attribute-id"], 1);

    // The place's own keys first, then the definition's; its label is the definition's.
    let customer = &fields["customer"];
    assert_eq!(customer.label.as_deref(), Some("Customer"));
    assert_eq!(
        serde_json::to_value(&customer.extensions).unwrap(),
        json!({"x-attribute-id": 3, "x-entity": "buyer"})
    );
    assert_eq!(fields["customer.name"].required, Some(true));

    // A `$ref` not followed: unknown, but what its place says is still listed.
    let carrier = &fields["carrier"];
    assert_eq!(
        (carrier.type_summary.as_str(), carrier.types.len()),
        ("unknown", 0)
    );
    assert_eq!(carrier.description.as_deref(), Some("Who ships it"));

    let code = &fields["code"];
    assert_eq!(code.type_summary, "string | null");
    assert_eq!(code.domain.as_deref(), Some("codes"));
    assert_eq!(fields["`odd name`"].type_summary, "number | string");
}

#[test]
fn overrides_are_in_and_hidden_fields_are_out() {
    let mut schema = Schema::from_json_schema(&order()).unwrap();
    let overrides: BTreeMap<String, Override> = serde_json::from_value(json!({
        "id": {"title": "Order number"},
        "code": {"x-jlens-hidden": true},
        "audit": {"x-jlens-hidden": false},
        "items[].sku": {"type": "string", "enum": ["a", "b"]}
    }))
    .unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    let fields = listed(&schema);
    assert_eq!(fields["id"].label.as_deref(), Some("Order number"));
    assert!(!fields.contains_key("code"));
    assert!(fields.contains_key("audit.by"));
    let sku = &fields["items[].sku"];
    assert_eq!(sku.enumeration, Some(vec![json!("a"), json!("b")]));
    assert!(sku.closed);
    assert_eq!(fields["items"].type_summary, "array<object>");
}

/// Roadmap 0.40 #16: an override is a fragment of JSON Schema, so the schema written from it
/// says what it says, with the same keywords, an application's own `x-` keywords among them.
#[test]
fn an_override_says_what_the_schema_written_says() {
    let mut schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "status": {"type": "string", "x-attribute-id": "A17", "x-kept": 1},
            "code": {"type": "string"}
        }
    }))
    .unwrap();
    let written = json!({
        "title": "Status",
        "description": "Where the order is",
        "enum": ["open", "closed"],
        "format": "word",
        "examples": ["open"],
        "x-jlens-domain": "statuses",
        "x-attribute-id": "B2",
        "x-acme": {"order": [1]}
    });
    let overrides: BTreeMap<String, Override> = serde_json::from_value(json!({
        "status": written,
        "code": {"x-jlens-hidden": true}
    }))
    .unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    let doc = schema.to_json_schema();
    let status = &doc["properties"]["status"];
    for (keyword, value) in written.as_object().unwrap() {
        assert_eq!(&status[keyword], value, "{keyword}");
    }
    // The override replaces the keyword it names and keeps the others.
    assert_eq!(status["x-kept"], 1);
    assert_eq!(doc["properties"]["code"]["x-jlens-hidden"], true);
    // Read back, the schema written is the same.
    let again = Schema::from_json_schema(&doc).unwrap().to_json_schema();
    assert_eq!(again["properties"], doc["properties"]);
}

/// The names of before 0.40 are refused with the keyword that replaced them, and the
/// `x-jlens-` keywords an override does not take, so that a misspelt one is not kept silently.
#[test]
fn an_override_refuses_the_old_names_and_jlens_marks() {
    let error = |o: serde_json::Value| {
        serde_json::from_value::<Override>(o)
            .unwrap_err()
            .to_string()
    };
    for (old, new) in [
        ("label", "title"),
        ("hidden", "x-jlens-hidden"),
        ("domain", "x-jlens-domain"),
    ] {
        let message = error(json!({old: true}));
        assert!(message.contains(&format!("`{new}`")), "{message}");
    }
    for mark in [
        "x-jlens-hiden",
        "x-jlens-presence",
        "x-jlens-enum-inferred",
        "x-jlens-min-items-inferred",
        "x-jlens-samples",
    ] {
        let message = error(json!({mark: 1}));
        assert!(message.contains(mark), "{message}");
    }
    assert!(error(json!({"titel": "x"})).contains("`title`"));
    assert!(error(json!({"title": 1})).contains("`title`"));
    assert!(error(json!({"type": "text"})).contains("`type`"));
    // `null` leaves a keyword unset, as before.
    let o: Override = serde_json::from_value(json!({"title": null, "type": null})).unwrap();
    assert_eq!(o, Override::default());
}

/// Where a value may have one of many shapes, a field is told as where it may have one of a few: of
/// no known type, and not required, where one of them is an object of which no field is told.
#[test]
fn a_field_of_one_of_many_shapes_is_as_of_one_of_a_few() {
    let field = |count: usize, open: bool| {
        // A definition that leads back to itself is a shape apart, wherever a `$ref` gives it.
        let of = |name: &str, more: Value| {
            let (mut shape, again) = (json!({"type": "object"}), format!("#/$defs/{name}"));
            shape["properties"] = more;
            shape["properties"]["next"] = json!({"$ref": again});
            (name.to_owned(), shape)
        };
        let text = json!({"f": {"type": "string"}});
        let mut definitions: Vec<_> = (0..count)
            .map(|n| of(&format!("d{n}"), text.clone()))
            .collect();
        definitions.push(of("other", json!({"f": {"type": "number"}, "g": {}})));
        if open {
            let again = json!({"$ref": "#/$defs/open"});
            definitions.push((
                "open".to_owned(),
                json!({"type": ["object", "array"], "items": again}),
            ));
        }
        let names = definitions.iter().map(|(name, _)| name);
        let branches: Vec<Value> = names
            .map(|name| json!({"$ref": format!("#/$defs/{name}")}))
            .collect();
        let definitions: serde_json::Map<_, _> = definitions.into_iter().collect();
        let written = json!({"anyOf": branches, "$defs": definitions});
        let fields = listed(&SchemaLoader::new().load(&written).unwrap().0);
        ["f", "g"].map(|name| fields.get(name).map(|f| (f.types.clone(), f.required)))
    };
    let (text, number) = (JsonType::String, JsonType::Number);
    for count in [2, 100] {
        let told = field(count, false);
        let expected = [vec![number, text], vec![]].map(|types| Some((types, Some(false))));
        assert_eq!(told, expected, "{count}");
        let unknown = Some((vec![], Some(false)));
        assert_eq!(
            field(count, true),
            [unknown.clone(), unknown],
            "{count}, with one of any fields"
        );
    }
}

/// The type of a value that may be any of the definitions that another stands for, which lead back to
/// it, has each type once, and each array by its items (0.41 #29).
#[test]
fn the_type_in_words_of_many_definitions() {
    let any = json!({"$ref": "#/$defs/any"});
    let node = |types: Value, name: &str| json!({"type": types, "properties": {(name): any}});
    let array = |items: Value| json!({"type": "array", "items": items});
    let mut definitions = json!({
        "d0": node(json!("object"), "next"),
        "d1": array(node(json!("object"), "next")),
        "d2": node(json!(["object", "string"]), "back"),
        "d3": array(node(json!(["number", "object"]), "next")),
        "d4": array(node(json!("object"), "back")),
        "d5": node(json!(["object", "null"]), "other")
    });
    let refs: Vec<_> = (0..6)
        .map(|i| json!({"$ref": format!("#/$defs/d{i}")}))
        .collect();
    definitions["any"] = json!({"anyOf": refs});
    let document = json!({
        "type": "object",
        "properties": {
            "a": any,
            "b": {"anyOf": [{"type": "null"}, any]},
            "c": {"anyOf": [{"type": "integer"}, any]},
            "d": array(any.clone())
        },
        "$defs": definitions
    });
    let fields = listed(&Schema::from_json_schema(&document).unwrap());
    let all = "object | array<object> | string | array<number | object>";
    for (path, summary) in [
        ("a", format!("{all} | null")),
        ("b", format!("{all} | null")),
        ("c", format!("integer | {all} | null")),
        ("d", format!("array<{all} | null>")),
    ] {
        assert_eq!(fields[path].type_summary, summary, "{path}");
    }
}

#[test]
fn a_recursive_schema_down_to_where_it_repeats() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "name": {"type": "string"},
            "children": {"type": "array", "items": {"$ref": "#"}}
        }
    }))
    .unwrap();
    let paths: Vec<String> = schema.fields().into_iter().map(|f| f.path).collect();
    assert_eq!(paths, ["$", "children", "children[]", "name"]);
}

#[test]
fn fields_required_and_not_listed() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {"a": {"type": "string"}},
        "allOf": [{"required": ["a", "b"]}]
    }))
    .unwrap();
    let fields = listed(&schema);
    assert_eq!(fields["a"].required, Some(true));
    assert_eq!(
        (fields["b"].required, fields["b"].type_summary.as_str()),
        (Some(true), "unknown")
    );
}

#[test]
fn the_keywords_of_an_application_survive_a_round_trip() {
    let document = json!({
        "type": "object",
        "x-entity": {"name": "order", "version": 2},
        "properties": {"id": {"type": "string", "x-attribute-id": "a1", "x-jlens-other": true}}
    });
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_eq!(schema.root.extensions["x-entity"]["version"], 2);
    // Those of jlens that it does not read are kept too; those it reads are not extensions.
    let id = &schema.root.fields["id"].shape;
    assert_eq!(
        id.extensions.keys().collect::<Vec<_>>(),
        ["x-attribute-id", "x-jlens-other"]
    );
    let exported = schema.to_json_schema();
    assert_eq!(exported["properties"]["id"]["x-attribute-id"], "a1");
    assert_eq!(Schema::from_json_schema(&exported).unwrap(), schema);
    let hidden = Schema::from_json_schema(&json!({"x-jlens-hidden": true, "x-a": 1})).unwrap();
    assert_eq!(hidden.root.extensions.keys().collect::<Vec<_>>(), ["x-a"]);
    // The JSON form of a listed field reads back.
    for field in schema.fields() {
        let value = serde_json::to_value(&field).unwrap();
        assert_eq!(serde_json::from_value::<ListedField>(value).unwrap(), field);
    }
}

/// The example of the schema guide, and of the WebAssembly and Java guides.
#[test]
fn the_example_of_the_guides() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "required": ["status"],
        "properties": {
            "status": {"type": "string", "title": "Status", "enum": ["open", "closed"],
                       "x-attribute-id": "A17"},
            "lines": {"type": "array", "items": {"type": "object", "properties": {
                "sku": {"type": "string", "x-jlens-domain": "products"}}}},
            "internal": {"type": "string", "x-jlens-hidden": true}
        }
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(schema.fields()).unwrap(),
        json!([
            {"path": "$", "typeSummary": "object", "types": ["object"]},
            {"path": "lines", "typeSummary": "array<object>", "types": ["array"], "required": false},
            {"path": "lines[]", "typeSummary": "object", "types": ["object"]},
            {"path": "lines[].sku", "typeSummary": "string", "types": ["string"], "required": false,
             "domain": "products"},
            {"path": "status", "typeSummary": "string", "types": ["string"], "required": true,
             "label": "Status", "enum": ["open", "closed"], "closed": true,
             "extensions": {"x-attribute-id": "A17"}}
        ])
    );
}

/// What each of many branches says of the fields that it does not list is joined at once: the
/// answer is that of the branches joined two by two, one in another.
#[test]
fn branches_joined_at_once_as_two_by_two() {
    let text = json!({"type": "string"});
    let objects = [
        json!({"patternProperties": {"^a": text}, "additionalProperties": false}),
        json!({"patternProperties": {"^a": {"type": "number"}}, "additionalProperties": false}),
        json!({"patternProperties": {"^a": text}}),
        json!({"patternProperties": {"^b": {"type": "boolean"}}, "additionalProperties": {"type": "number"}}),
        json!({"additionalProperties": text}),
        json!({"additionalProperties": false}),
        json!({}),
        json!({"patternProperties": {"^a": {}}, "additionalProperties": false}),
        json!({"patternProperties": {"^b": {"type": "null"}, "^a": text}, "additionalProperties": {"type": "array"}}),
        json!({"properties": {"ab": text}, "additionalProperties": false}),
    ];
    let told = |document: &Value| {
        let schema = Schema::from_json_schema(document).unwrap();
        let fields = schema.fields().into_iter();
        let fields = fields.map(|f| (f.path, (f.types, f.required, f.some_values)));
        fields.collect::<BTreeMap<_, _>>()
    };
    let object = |at: usize| {
        let mut object = objects[at].clone();
        object["type"] = json!("object");
        object
    };
    for all in 0..objects.len().pow(3) {
        let [a, b, c] = [0, 1, 2].map(|n| object(all / objects.len().pow(n) % objects.len()));
        let once = told(&json!({"anyOf": [a, b, c]}));
        let apart = told(&json!({"anyOf": [{"anyOf": [a, b]}, c]}));
        assert_eq!(once, apart, "{a} {b} {c}");
    }
}

/// The branches say of the fields that a pattern matches, or of any other field, what they would
/// say of a field that they list.
#[test]
fn a_pattern_of_the_branches_is_read_as_a_field_of_theirs() {
    let values = [
        json!({}),
        json!({"type": "string"}),
        json!({"enum": ["a", 1, {}]}),
        json!({"properties": {"b": {"type": "number"}}}),
        json!({"type": ["object", "null"], "properties": {"c": {}}}),
        json!({"items": {"type": "boolean"}, "dependentRequired": {"d": ["e"]}}),
        json!({"examples": [1]}),
        json!({"$ref": "#/$defs/node", "description": "One of a list."}),
        json!({"if": {"required": ["b"]}, "then": {"type": "object"}}),
    ];
    let node = json!({"type": "object", "properties": {"next": {"$ref": "#/$defs/node"}}});
    let count = values.len();
    for all in 0..count.pow(3) {
        let each = [0, 1, 2].map(|n| &values[all / count.pow(n) % count]);
        let load = |branches: Value| {
            let document = json!({"anyOf": branches, "$defs": {"node": node}});
            Schema::from_json_schema(&document).unwrap().root
        };
        let object = |keyword: &str, value: Value| json!({"type": "object", keyword: value});
        let listing = |value: &Value| object("properties", json!({"a": value}));
        let matching = |value: &Value| object("patternProperties", json!({"^a$": value}));
        let others = |value: &Value| object("additionalProperties", value.clone());
        let [a, b, c] = each;
        // What the branches before the first with the pattern say of any field is joined once.
        for (branches, listed) in [
            (
                [matching(a), matching(b), matching(c)],
                each.map(listing).into(),
            ),
            (
                [matching(a), others(b), others(c)],
                each.map(listing).into(),
            ),
            (
                [others(a), matching(b), others(c)],
                each.map(listing).into(),
            ),
            (
                [others(a), others(b), matching(c)],
                json!([{"anyOf": [listing(a), listing(b)]}, listing(c)]),
            ),
        ] {
            let (read, listed) = (load(branches.clone().into()), load(listed));
            let (_, shape) = &read.other_fields.as_deref().unwrap().patterns[0];
            assert_eq!(shape, &listed.fields["a"].shape, "{branches:?}");
        }
    }
}

/// What a schema says beside its branches of the fields that they do not give
/// (`unevaluatedProperties`) is said of one that a pattern of a branch gives too: some of the
/// objects are of another branch, which says nothing of it.
#[test]
fn what_is_said_beside_the_branches_reaches_the_patterns_of_one() {
    let either = json!({"oneOf": [{"type": "object"}, {"properties": {"ab": {}}}]});
    let pattern = |name: &str| json!({"patternProperties": {(name): {}}});
    for branches in [
        json!([pattern("^x-"), either]),
        json!([either, pattern("^x-")]),
        json!([pattern("^x-"), either, pattern("^y-"), either]),
    ] {
        let document = json!({"anyOf": branches, "unevaluatedProperties": {"examples": [1]}});
        let schema = Schema::from_json_schema(&document).unwrap();
        let others = schema.root.other_fields.as_deref().unwrap();
        for (pattern, shape) in &others.patterns {
            assert_eq!(shape.examples, [1], "{pattern} of {branches}");
        }
        assert_eq!(others.rest.as_ref().unwrap().examples, [1], "{branches}");
    }
}
