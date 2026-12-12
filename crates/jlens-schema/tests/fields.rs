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
