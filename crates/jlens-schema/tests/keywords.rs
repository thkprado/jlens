//! The JSON Schema keywords a load reads, those it leaves out because they only narrow what a
//! place may hold, and those it reports as not read ([`LoadReport::unread`]); and the tuples
//! it tells are open ([`LoadReport::open_tuples`]).

use jlens_core::Expression;
use jlens_schema::{JsonType, LanguageService, LoadReport, Schema, SchemaLoader};
use proptest::prelude::*;
use serde_json::{Value, json};

fn codes(service: &LanguageService, text: &str) -> Vec<String> {
    service
        .diagnostics(text)
        .into_iter()
        .map(|d| d.code.to_string())
        .collect()
}

fn load(document: &Value) -> (LanguageService, LoadReport) {
    let (schema, report) = SchemaLoader::new().load(document).unwrap();
    (LanguageService::new(Some(schema)), report)
}

fn types(schema: &Schema, path: &str) -> Option<Vec<JsonType>> {
    schema.shape_at(path).map(|s| s.types.clone())
}

/// The schema of the property test: each keyword the load reads beyond those of 0.33, with
/// tuples read by position: alone, as the items of an array, and inside two arrays.
fn order() -> Value {
    json!({
        "type": "object",
        "required": ["kind", "lines", "point", "note"],
        "properties": {
            "kind": {"enum": ["person", "company"]},
            "lines": {
                "type": "array",
                "prefixItems": [{"type": "string"}],
                "items": {"type": "number"}
            },
            "point": {"type": "array", "items": [{"type": "number"}, {"type": "number"}]},
            "note": {"type": "string", "nullable": true},
            "extra": {"type": "object", "unevaluatedProperties": {"type": "integer"}},
            "rows": {
                "type": "array",
                "items": {
                    "type": "array",
                    "prefixItems": [{"type": "string"}, {"type": "number"}],
                    "items": false
                }
            },
            "cells": {
                "type": "array",
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "additionalProperties": true,
                        "properties": {"point": {
                            "type": "array",
                            "prefixItems": [{"type": "string"}, {"type": "number"}]
                        }}
                    }
                }
            }
        },
        "if": {"properties": {"kind": {"const": "company"}}},
        "then": {"required": ["tax"], "properties": {"tax": {"type": "string"}}},
        "else": {"properties": {"age": {"type": "integer"}, "tax": {"type": "number"}}},
        "dependentSchemas": {"age": {"properties": {"guardian": {"type": "string"}}}}
    })
}

fn order_samples() -> [Value; 3] {
    [
        json!({
            "kind": "company", "tax": "X1", "lines": ["head", 1, 2.5], "point": [1, 2, "z"],
            "note": null, "extra": {"a": 1}, "rows": [["a", 1], ["b", 2]],
            "cells": [[{"point": ["p"]}, {"point": ["q", 2]}], [{"point": ["r", 3, true]}]]
        }),
        json!({
            "kind": "person", "age": 30, "guardian": "Ann", "tax": 2, "lines": ["h"],
            "point": [3], "note": "n", "rows": [["c", 3]], "cells": [[{"point": ["s", 4]}]]
        }),
        json!({"kind": "person", "lines": [], "point": [], "note": "m"}),
    ]
}

#[test]
fn conditional_fields_are_optional_fields() {
    let (service, report) = load(&order());
    // Everything is read; its two open tuples are told (`open_tuples_are_told`).
    assert!(
        report.unread.is_empty() && report.unresolved.is_empty(),
        "{report:?}"
    );
    for text in ["tax", "age", "guardian", "age + 1", "guardian & 'x'"] {
        assert!(
            codes(&service, text).is_empty(),
            "{text}: {:?}",
            codes(&service, text)
        );
    }
    assert_eq!(codes(&service, "tx"), ["W0201"]);
    // `tax` is a string in `then` and a number in `else`: either, when it is there.
    let schema = Schema::from_json_schema(&order()).unwrap();
    assert_eq!(
        types(&schema, "tax"),
        Some(vec![JsonType::Number, JsonType::String])
    );
    // Required in `then` only: the field may be absent.
    assert!(!schema.root.fields["tax"].required);
    // `then` without `if` holds for nothing.
    let schema = Schema::from_json_schema(&json!({
        "properties": {"a": {"type": "string"}},
        "then": {"properties": {"b": {"type": "string"}}}
    }))
    .unwrap();
    assert_eq!(types(&schema, "b"), None);
}

#[test]
fn conditional_fields_at_any_depth() {
    let schema = json!({
        "type": "object",
        "properties": {
            "address": {"type": "object", "properties": {"city": {"type": "string"}}}
        },
        "if": {"required": ["address"]},
        "then": {"properties": {"address": {"properties": {"zip": {"type": "string"}}}}},
        "dependencies": {
            "address": {"properties": {"country": {"type": "string"}}},
            "city": ["address"]
        }
    });
    let (service, report) = load(&schema);
    assert!(report.is_empty());
    for text in ["address.zip", "address.city", "country"] {
        assert!(codes(&service, text).is_empty(), "{text}");
    }
    assert_eq!(codes(&service, "address.zipp"), ["W0201"]);
    // An object whose fields were not known stays one: a condition does not close it.
    let (service, _) = load(&json!({
        "type": "object",
        "if": {"required": ["a"]},
        "then": {"properties": {"b": {"type": "string"}}}
    }));
    assert!(codes(&service, "b & c").is_empty());
    // A condition that opens the object to other fields opens it.
    let (service, _) = load(&json!({
        "type": "object",
        "properties": {"a": {"type": "string"}},
        "if": {"required": ["a"]},
        "then": {"additionalProperties": {"type": "number"}}
    }));
    assert!(codes(&service, "other + 1").is_empty());
}

#[test]
fn conditions_add_no_fields_to_what_is_no_object() {
    // A schema of no type, or of another, gets no fields from its conditions, as from
    // `required`: it took them as a shape of no type that has fields, which read back as an
    // object (the review of `ab70df7`).
    let then = json!({"properties": {"a": {"type": "string"}}, "additionalProperties": false});
    for document in [
        json!({"if": {"properties": {"k": {"const": "a"}}}, "then": then}),
        json!({"type": "string", "if": {"minLength": 1}, "then": then}),
        json!({"dependentSchemas": {"k": then}}),
    ] {
        let schema = Schema::from_json_schema(&document).unwrap();
        assert!(schema.root.fields.is_empty(), "{document}");
        assert!(schema.root.other_fields.is_none(), "{document}");
        let back = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
        assert_eq!(back, schema, "{document}");
    }
}

#[test]
fn the_items_of_a_tuple() {
    let schema = Schema::from_json_schema(&order()).unwrap();
    // `prefixItems` and the rest, merged.
    assert_eq!(
        types(&schema, "lines[]"),
        Some(vec![JsonType::Number, JsonType::String])
    );
    // Draft-07's tuple, with no `additionalItems`: any item may follow, so the items are not
    // known, but for what some of them are, those at a position.
    assert_eq!(types(&schema, "point[]"), Some(vec![]));
    for (rest, expected) in [
        (
            json!({"additionalItems": false}),
            Some(vec![JsonType::Number]),
        ),
        (
            json!({"additionalItems": {"type": "string"}}),
            Some(vec![JsonType::Number, JsonType::String]),
        ),
        (json!({"maxItems": 1}), Some(vec![JsonType::Number])),
        // One item may follow, and be anything.
        (json!({"maxItems": 2}), Some(vec![])),
        (
            json!({"unevaluatedItems": {"type": "boolean"}}),
            Some(vec![JsonType::Boolean, JsonType::Number]),
        ),
        (
            json!({"prefixItems": [{"type": "string"}], "items": false}),
            Some(vec![JsonType::String]),
        ),
    ] {
        let mut point = json!({"type": "array", "items": [{"type": "number"}]});
        if rest.get("prefixItems").is_some() {
            point = json!({"type": "array"});
        }
        point
            .as_object_mut()
            .unwrap()
            .extend(rest.as_object().unwrap().clone());
        let schema = Schema::from_json_schema(&json!({"properties": {"point": point}})).unwrap();
        assert_eq!(types(&schema, "point[]"), expected, "{point}");
    }
    // `unevaluatedItems` alone holds for every item.
    let schema = Schema::from_json_schema(&json!({
        "properties": {"tags": {"type": "array", "unevaluatedItems": {"type": "string"}}}
    }))
    .unwrap();
    assert_eq!(types(&schema, "tags[]"), Some(vec![JsonType::String]));
}

#[test]
fn nullable_adds_null() {
    let (service, report) = load(&order());
    assert!(report.unread.is_empty());
    assert!(codes(&service, "note = null").is_empty());
    let schema = Schema::from_json_schema(&json!({
        "properties": {
            "status": {"type": "string", "enum": ["open", "closed"], "nullable": true},
            "any": {"nullable": true}
        }
    }))
    .unwrap();
    assert_eq!(
        types(&schema, "status"),
        Some(vec![JsonType::Null, JsonType::String])
    );
    let status = schema.shape_at("status").unwrap();
    assert_eq!(
        status.enumeration.as_ref().unwrap().last(),
        Some(&Value::Null)
    );
    // With no type, `nullable` says nothing: the types stay unknown.
    assert_eq!(types(&schema, "any"), Some(vec![]));
}

#[test]
fn unevaluated_properties_as_additional_properties() {
    let (service, _) = load(&order());
    assert!(codes(&service, "extra.b + 1").is_empty());
    assert_eq!(codes(&service, "extra.b > 'a'"), ["W0208"]);
    // The fields of the branches are evaluated: `false` closes the object to the others.
    let (service, _) = load(&json!({
        "allOf": [{"properties": {"a": {"type": "string"}}}],
        "properties": {"b": {"type": "string"}},
        "unevaluatedProperties": false
    }));
    assert!(codes(&service, "a & b").is_empty());
    assert_eq!(codes(&service, "c"), ["W0201"]);
}

#[test]
fn keywords_that_narrow_are_left_out() {
    // Each of these only takes values away: leaving it out cannot give a false warning.
    let narrowing = json!({
        "type": "object",
        "required": ["a"],
        "properties": {
            "a": {
                "type": "string", "minLength": 1, "maxLength": 9, "pattern": "^x",
                "not": {"const": "xy"}, "contentMediaType": "text/plain"
            },
            "n": {
                "type": "number", "multipleOf": 2, "exclusiveMinimum": 0,
                "exclusiveMaximum": 9, "deprecated": true, "readOnly": true
            },
            "list": {
                "type": "array", "items": {"type": "string"}, "maxItems": 3,
                "uniqueItems": true, "contains": {"const": "x"}, "minContains": 1
            }
        },
        "minProperties": 1, "maxProperties": 5, "propertyNames": {"pattern": "^[a-z]"},
        "dependentRequired": {"n": ["list"]}, "$comment": "c", "default": {}
    });
    let (service, report) = load(&narrowing);
    assert!(report.is_empty(), "{report:?}");
    assert!(codes(&service, "a & n & list").is_empty());
    let schema = Schema::from_json_schema(&narrowing).unwrap();
    assert_eq!(types(&schema, "a"), Some(vec![JsonType::String]));
    assert_eq!(types(&schema, "list[]"), Some(vec![JsonType::String]));
}

#[test]
fn keywords_not_read_are_reported() {
    let tree = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$dynamicAnchor": "node",
        "type": "object",
        "properties": {
            "name": {"type": "string"},
            "children": {"type": "array", "items": {"$dynamicRef": "#node"}},
            "code": {"type": ["string", "int"]},
            "legacy": {"$recursiveRef": "#"},
            "size": {"type": 5}
        }
    });
    let (service, report) = load(&tree);
    let unread: Vec<(&str, &str)> = report
        .unread
        .iter()
        .map(|u| (u.place.as_str(), u.keyword.as_str()))
        .collect();
    assert_eq!(
        unread,
        [
            ("#/properties/children/items", "$dynamicRef"),
            ("#/properties/code", "type"),
            ("#/properties/legacy", "$recursiveRef"),
            ("#/properties/size", "type"),
        ]
    );
    assert!(!report.is_empty());
    assert!(report.unresolved.is_empty());
    // Nothing is warned under them; the rest of the schema is checked as usual.
    for text in [
        "children.anything",
        "code = 1",
        "code = null",
        "legacy.x",
        "size & 1",
    ] {
        assert!(codes(&service, text).is_empty(), "{text}");
    }
    assert_eq!(codes(&service, "nme"), ["W0201"]);
    // The JSON form every package gives.
    let json = serde_json::to_value(&report).unwrap();
    assert_eq!(
        json["unread"][1],
        json!({"place": "#/properties/code", "keyword": "type"})
    );
    assert_eq!(json.get("unresolved"), None);
    // A place met twice, through two `$ref`s, is reported once, in a document given with a URI.
    let (_, report) = SchemaLoader::new()
        .load_at(
            "https://example.com/a.json",
            &json!({
                "properties": {"x": {"$ref": "#/$defs/d"}, "y": {"$ref": "#/$defs/d"}},
                "$defs": {"d": {"type": "integer32"}}
            }),
        )
        .unwrap();
    assert_eq!(report.unread.len(), 1);
    assert_eq!(
        report.unread[0].place,
        "https://example.com/a.json#/$defs/d"
    );
}

#[test]
fn open_tuples_are_told() {
    // `point` and the `point` of the cells say nothing of the items after them; `lines` has
    // `items` for the rest, and `rows` closes its tuple.
    let (service, report) = load(&order());
    let places: Vec<&str> = (report.open_tuples.iter())
        .map(|t| t.place.as_str())
        .collect();
    let cell = "#/properties/cells/items/items/properties/point";
    assert_eq!(places, ["#/properties/point", cell]);
    assert!(!report.is_empty());
    // The JSON form every package gives.
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({"openTuples": [{"place": "#/properties/point"}, {"place": cell}]})
    );
    // The tuple is read all the same: a literal index inside it is checked, and nothing else.
    assert_eq!(codes(&service, "point[1] > 'a'"), ["W0208"]);
    assert!(codes(&service, "point[2] > 'a'").is_empty());
    assert!(codes(&service, "point.($ > 'a')").is_empty());

    // What says what follows the tuple, or that it is all there is, leaves nothing to tell;
    // `true` says that the tuple is open on purpose.
    let pair = json!([{"type": "number"}, {"type": "number"}]);
    for (rest, open) in [
        (json!({"items": pair}), true),
        (json!({"items": pair, "maxItems": 3}), true),
        (json!({"items": pair, "minItems": 2}), true),
        (json!({"items": pair, "contains": {"const": 1}}), true),
        (json!({"items": pair, "maxItems": 2}), false),
        (json!({"items": pair, "maxItems": 1}), false),
        (json!({"items": pair, "additionalItems": false}), false),
        (json!({"items": pair, "additionalItems": true}), false),
        (
            json!({"items": pair, "additionalItems": {"type": "string"}}),
            false,
        ),
        (json!({"items": pair, "unevaluatedItems": false}), false),
        (
            json!({"items": pair, "unevaluatedItems": false, "contains": {"const": 1}}),
            false,
        ),
        // The items a branch gives are known, whatever follows the tuple.
        (
            json!({"items": pair, "allOf": [{"items": {"type": "number"}}]}),
            false,
        ),
        (json!({"prefixItems": pair}), true),
        (json!({"prefixItems": pair, "items": false}), false),
        (json!({"prefixItems": pair, "items": true}), false),
        (
            json!({"prefixItems": pair, "items": {"type": "number"}}),
            false,
        ),
        (json!({"prefixItems": []}), false),
        (json!({"items": {"type": "number"}}), false),
    ] {
        let (_, report) = load(&json!({"properties": {"point": rest}}));
        let places: Vec<&str> = (report.open_tuples.iter())
            .map(|t| t.place.as_str())
            .collect();
        let expected: &[&str] = if open { &["#/properties/point"] } else { &[] };
        assert_eq!(places, expected, "{rest}");
        assert!(report.unread.is_empty() && report.unresolved.is_empty());
    }

    // A tuple met twice, through two `$ref`s, is told once, at its place in a document given
    // with a URI; one that nothing of the schema leads to is not read, and so not told.
    let (_, report) = SchemaLoader::new()
        .load_at(
            "https://example.com/a.json",
            &json!({
                "properties": {"x": {"$ref": "#/$defs/d"}, "y": {"$ref": "#/$defs/d"}},
                "$defs": {"d": {"prefixItems": pair}, "unused": {"prefixItems": pair}}
            }),
        )
        .unwrap();
    assert_eq!(report.open_tuples.len(), 1);
    assert_eq!(
        report.open_tuples[0].place,
        "https://example.com/a.json#/$defs/d"
    );

    // Beside a `$ref` that is not followed and a keyword that is not read, each in its list.
    let (_, report) = load(&json!({
        "properties": {
            "a": {"$ref": "gone.json", "prefixItems": pair},
            "b": {"type": "int", "prefixItems": pair},
            "c": {"type": "array", "items": {"prefixItems": pair}}
        }
    }));
    let places: Vec<&str> = (report.open_tuples.iter())
        .map(|t| t.place.as_str())
        .collect();
    assert_eq!(places, ["#/properties/a", "#/properties/c/items"]);
    assert_eq!(report.unresolved[0].place, "#/properties/a");
    assert_eq!(report.unread[0].place, "#/properties/b");

    // What `to_json_schema` writes of an open tuple is read back as one.
    let schema = Schema::from_json_schema(&json!({"properties": {"point": {"items": pair}}}));
    let (_, report) = load(&schema.unwrap().to_json_schema());
    assert_eq!(report.open_tuples[0].place, "#/properties/point");
}

/// The schema of the second property test: `anyOf` and `oneOf`, whose values have the shape of
/// one branch or another.
fn party() -> Value {
    json!({
        "type": "object",
        "required": ["party", "code", "tag"],
        "properties": {
            "party": {"anyOf": [
                {
                    "type": "object",
                    "required": ["id", "name"],
                    "properties": {"id": {"type": "number"}, "name": {"type": "string"}}
                },
                {
                    "type": "object",
                    "required": ["id"],
                    "properties": {"id": {"type": "string"}, "tax": {"type": "string"}}
                }
            ]},
            "code": {"anyOf": [{"type": "string"}, {}]},
            "tag": {"oneOf": [
                {"const": "a"},
                {"type": "null"},
                {"enum": ["b", "c"]}
            ]}
        },
        "oneOf": [
            {"required": ["x"], "properties": {"x": {"type": "number"}}},
            {"properties": {"y": {"type": "string"}}}
        ]
    })
}

fn party_samples() -> [Value; 3] {
    [
        json!({"party": {"id": 1, "name": "n"}, "code": "s", "tag": "a", "x": 2}),
        json!({"party": {"id": "i", "tax": "t"}, "code": 3, "tag": null, "y": "w"}),
        json!({"party": {"id": "j"}, "code": {"k": 1}, "tag": "c"}),
    ]
}

#[test]
fn any_of_is_one_branch_or_another() {
    let (service, report) = load(&party());
    assert!(report.is_empty(), "{report:?}");
    let expecting = |types: &[JsonType], text: &str| {
        let service = service.clone().with_result_type(types.iter().copied());
        codes(&service, text)
    };
    // Required by one branch only: a party of the other has no name.
    assert_eq!(expecting(&[JsonType::String], "party.name"), ["W0214"]);
    assert_eq!(expecting(&[JsonType::Number], "x"), ["W0214"]);
    // Required by both, of either type.
    assert_eq!(
        expecting(&[JsonType::Number, JsonType::String], "party.id"),
        Vec::<String>::new()
    );
    // A branch with no type: `code` may be anything, so nothing is warned about.
    for text in ["code = 1", "code + 1", "code.k"] {
        assert!(codes(&service, text).is_empty(), "{text}");
    }
    assert!(expecting(&[JsonType::Number], "code").is_empty());
    // The values of `tag`: those each branch lists, and `null`.
    let schema = Schema::from_json_schema(&party()).unwrap();
    assert_eq!(
        types(&schema, "tag"),
        Some(vec![JsonType::Null, JsonType::String])
    );
    assert!(codes(&service, "tag = 'c' or tag = null").is_empty());
    assert_eq!(codes(&service, "tag = 'd'"), ["W0206"]);
}

/// The types a JSON value has, as the typing names them.
fn types_of(value: &Value) -> Vec<JsonType> {
    match value {
        Value::Null => vec![JsonType::Null],
        Value::Bool(_) => vec![JsonType::Boolean],
        Value::Number(n) if n.as_f64().is_some_and(|f| f.fract() == 0.0) => {
            vec![JsonType::Integer, JsonType::Number]
        }
        Value::Number(_) => vec![JsonType::Number],
        Value::String(_) => vec![JsonType::String],
        Value::Array(_) => vec![JsonType::Array],
        Value::Object(_) => vec![JsonType::Object],
    }
}

#[rustfmt::skip]
const TOKENS: &[&str] = &[
    "kind", "tax", "age", "guardian", "lines", "point", "note", "extra", "rows", "cells", "a", ".",
    "[0]", "[1]", "[", "]", "(", ")", "1", "'s'", "null", "+", ">", "=", "and", "&", "$sum(",
    "$count(", "$exists(", "$string(", ",", " ",
];

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(TOKENS), 0..14).prop_map(|t| t.join(""))
}

/// The tokens of the second property test; the first five are fields of the root.
#[rustfmt::skip]
const PARTY_TOKENS: &[&str] = &[
    "party", "code", "tag", "x", "y", "id", "name", "tax", "k", ".", "[0]", "[", "]", "(", ")",
    "1", "'a'", "null", "+", ">", "=", "and", "&", "$sum(", "$count(", "$exists(", "$string(",
    ",", " ",
];

fn party_text() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(PARTY_TOKENS), 0..14).prop_map(|t| t.join(""))
}

/// Checks what the typing says of `text` on `samples`, documents of `schema`: the types of
/// the result, whether it may be undefined, and that no field of the root that `root_names`
/// lists is warned about as unknown: anywhere, where no object under the root has a field of
/// that name, or else as the first step of the text.
fn types_hold(
    schema: &Value,
    samples: &[Value],
    (root_names, anywhere): (&[&str], bool),
    text: &str,
) -> Result<(), TestCaseError> {
    let schema = Schema::from_json_schema(schema).unwrap();
    let service = LanguageService::new(Some(schema)).with_result_type([JsonType::Boolean]);
    let diagnostics = service.diagnostics(text);
    for d in &diagnostics {
        prop_assert!(
            d.span.start <= d.span.end && d.span.end <= text.len(),
            "{d:?}"
        );
        prop_assert!(
            d.code != "W0201"
                || !root_names.contains(&&text[d.span.start..d.span.end])
                || !(anywhere || d.span.start == 0),
            "{d:?}"
        );
    }
    let result = service.result_type(text);
    if let (Some(types), Ok(expr)) = (&result.types, jlens_core::Expression::compile(text)) {
        let options = jlens_core::Options::default().max_steps(10_000);
        let bindings = jlens_core::Bindings::new();
        for sample in samples {
            match expr.evaluate_with(Some(sample), &bindings, &options) {
                Ok(None) => prop_assert!(result.undefined.is_some(), "undefined: {result:?}"),
                Ok(Some(value)) => {
                    let actual = types_of(&value);
                    prop_assert!(
                        actual.iter().any(|t| types.contains(t)),
                        "{value} on {sample}: {result:?}"
                    );
                }
                Err(_) => {}
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    /// What the typing says of a result holds on documents that follow a schema with the
    /// keywords of this file, and a warning that a field does not exist is never given for
    /// a field one of them has.
    #[test]
    fn the_keywords_read_type_as_their_documents(text in text()) {
        // Each name of the schema is a field of the root in one of the samples.
        types_hold(&order(), &order_samples(), (&TOKENS[..10], true), &text)?;
    }

    /// The same for `anyOf` and `oneOf`, on a document of each branch.
    #[test]
    fn branches_type_as_their_documents(text in party_text()) {
        // `party` is an object, which may be warned about having a field `party`.
        types_hold(&party(), &party_samples(), (&PARTY_TOKENS[..5], false), &text)?;
    }
}

#[test]
fn branches_of_all_of_hold_both() {
    // The other fields of two branches: a field either requires is required.
    let document = json!({"type": "object", "allOf": [
        {"additionalProperties": {
            "type": "object",
            "required": ["id"],
            "properties": {"id": {"type": "string"}}
        }},
        {"additionalProperties": {"type": "object", "properties": {"id": {"minLength": 1}}}}
    ]});
    let (service, _) = load(&document);
    let schema = Schema::from_json_schema(&document).unwrap();
    let other = schema.root.other_field("k").unwrap();
    assert!(other.fields["id"].required);
    assert_eq!(codes(&service, "k.id"), [] as [&str; 0]);

    // An object that one closes to other fields is closed, whatever the branches opened.
    let document = json!({
        "anyOf": [
            {"type": "object", "properties": {"a": {"type": "string"}}},
            {"type": "object"}
        ],
        "unevaluatedProperties": false
    });
    let (service, _) = load(&document);
    assert_eq!(codes(&service, "a"), [] as [&str; 0]);
    assert_eq!(codes(&service, "typo"), ["W0201"]);

    // The values both list, whatever the order of the branches, or of `enum` and `const`.
    let status = json!({"type": "string", "enum": ["open", "closed"]});
    let open = json!({"const": "open"});
    for document in [
        json!({"properties": {"status": {"allOf": [status, open]}}}),
        json!({"properties": {"status": {"allOf": [open, status]}}}),
        json!({"properties": {"status": {"type": "string", "enum": ["open", "closed"], "const": "open"}}}),
        json!({"properties": {"status": {"allOf": [{"$ref": "#/$defs/status"}], "const": "open"}}, "$defs": {"status": status}}),
    ] {
        let (service, _) = load(&document);
        assert_eq!(
            codes(&service, "status = 'open'"),
            [] as [&str; 0],
            "{document}"
        );
        assert_eq!(
            codes(&service, "status = 'closed'"),
            ["W0206"],
            "{document}"
        );
    }
    // A number is listed by its value.
    let document = json!({"properties": {"n": {"enum": [1, 2], "const": 1.0}}});
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_eq!(
        schema.shape_at("n").unwrap().enumeration,
        Some(vec![json!(1)])
    );
    // A declared list beside an inferred one is declared.
    let inferred = json!({"enum": ["a", "b"], "x-jlens-enum-inferred": true});
    let document = json!({"properties": {"s": {"allOf": [inferred, {"enum": ["a", "b"]}]}}});
    let (service, _) = load(&document);
    assert_eq!(codes(&service, "s = 'c'"), ["W0206"]);
}

/// The values that several schemas list are told apart by what they are, as JSON Schema compares
/// them: a number is the same however it is written, and so is an object whose members come in
/// another order. Two long integers are not, though JSONata reads both as one number.
#[test]
fn a_value_that_several_schemas_list_is_listed_once() {
    let listed = |document: Value| {
        let schema = Schema::from_json_schema(&document).unwrap();
        Value::from(schema.root.enumeration.clone().unwrap())
    };
    let either = |a: Value, b: Value| listed(json!({"anyOf": [{"enum": a}, {"enum": b}]}));
    let both = |a: Value, b: Value| listed(json!({"allOf": [{"enum": a}, {"enum": b}]}));
    assert_eq!(
        either(json!([1, "a", 0]), json!([1.0, "b", -0.0, "a"])),
        json!([1, "a", 0, "b"])
    );
    assert_eq!(
        both(json!([1, "a", 2]), json!([2.0, "b", 1])),
        json!([1, 2])
    );
    let (one, other) = (json!({"a": 1, "b": [2]}), json!({"b": [2.0], "a": 1}));
    assert_eq!(
        either(json!([one]), json!([other, {"a": 1}])),
        json!([one, {"a": 1}])
    );
    assert_eq!(both(json!([one, 1]), json!([other])), json!([one]));
    let (long, next) = (9_007_199_254_740_992_u64, 9_007_199_254_740_993_u64);
    assert_eq!(
        either(json!([long]), json!([next, long])),
        json!([long, next])
    );
    assert_eq!(both(json!([long, next]), json!([next])), json!([next]));
}

/// The same in lists of any length: of many values or examples, or of many definitions, each is
/// once, where the first is.
#[test]
fn long_lists_have_each_once() {
    let load = |document: &Value| Schema::from_json_schema(document).unwrap();
    for count in [10, 1_000] {
        // Each twice, the second time written in another way.
        let numbers: Vec<Value> = (0..2 * count)
            .map(|i| match i < count {
                true => json!(i),
                false => json!(f64::from(i - count)),
            })
            .collect();
        let once = &numbers[..count as usize];
        let branches = |keyword: &str| -> Value {
            let branch = |value: &Value| json!({"type": "number", keyword: [value]});
            json!({"anyOf": numbers.iter().map(branch).collect::<Vec<_>>()})
        };
        assert_eq!(
            load(&branches("enum")).root.enumeration.as_deref(),
            Some(once)
        );
        assert_eq!(load(&branches("examples")).root.examples, once);
        let both = json!({"allOf": [{"examples": numbers}, {"type": "number", "examples": once}]});
        assert_eq!(load(&both).root.examples, once);
        // A few written in the schema itself are left as they are written.
        let written = load(&json!({"type": "number", "examples": numbers}));
        let expected = if count == 10 { &numbers[..] } else { once };
        assert_eq!(written.root.examples, expected);
        let name = |i: i32| format!("d{}", i % count);
        let refers = |i| json!({"$ref": format!("#/$defs/{}", name(i))});
        let definitions = (0..count).map(|i| {
            let next = json!({"next": refers(i)});
            (name(i), json!({"type": "object", "properties": next}))
        });
        let definitions: serde_json::Map<_, _> = definitions.collect();
        let refers: Vec<Value> = (0..2 * count).map(refers).collect();
        let any = json!({"anyOf": refers, "$defs": definitions});
        let schema = load(&any);
        let names: Vec<String> = (0..count).map(name).collect();
        assert_eq!(schema.root.references, names);
        // What a condition says waits for the rest to be read, in the document and in a definition.
        let said = json!({"properties": {
            "x": {"type": "number", "examples": once},
            "y": {"anyOf": &refers[..count as usize]}
        }});
        let told = json!({
            "type": "object",
            "properties": {"next": {"$ref": "#/$defs/told"}},
            "if": {"required": ["z"]},
            "then": said,
            "else": said
        });
        let mut document = told.clone();
        document["$defs"] = any["$defs"].clone();
        document["$defs"]["told"] = told;
        let schema = load(&document);
        for shape in [&schema.root, &schema.definitions["told"]] {
            assert_eq!(shape.fields["x"].shape.examples, once);
            assert_eq!(shape.fields["y"].shape.references, names);
        }
        // In the definitions too, each read after the document, which has such a list itself.
        let holds = |a: &str, b: &str| {
            let to = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
            let fields = json!({"a": to(a), "b": to(b), "x": branches("examples")});
            json!({"type": "object", "properties": fields})
        };
        let mut document = holds("one", "two");
        document["$defs"] = json!({"one": holds("one", "two"), "two": holds("two", "one")});
        let schema = load(&document);
        assert_eq!(schema.definitions.len(), 2);
        for shape in schema.definitions.values().chain([&schema.root]) {
            assert_eq!(shape.fields["x"].shape.examples, once);
        }
    }
}

#[test]
fn items_false_without_a_tuple_beside() {
    // The positions of a branch, closed by `unevaluatedItems`, read as a closed tuple.
    let pair = json!({"type": "array", "prefixItems": [{"type": "string"}, {"type": "number"}]});
    let direct = json!({
        "type": "array",
        "prefixItems": [{"type": "string"}, {"type": "number"}],
        "items": false
    });
    let through = json!({"allOf": [pair], "unevaluatedItems": false});
    let (direct, _) = load(&direct);
    let (through, _) = load(&through);
    for service in [&direct, &through] {
        assert_eq!(codes(service, "$[$ = true]"), ["W0210"]);
        assert_eq!(codes(service, "$[$ = 'a']"), [] as [&str; 0]);
    }
    let schema = Schema::from_json_schema(&json!({"allOf": [pair], "unevaluatedItems": false}));
    let schema = schema.unwrap();
    assert_eq!(schema.root.max_items, Some(2));
    let items = schema.root.items.as_deref().unwrap();
    assert_eq!(items.types, [JsonType::Number, JsonType::String]);

    // A branch that gives the items leaves none unevaluated.
    let every = json!({"allOf": [{"type": "array", "items": {"type": "string"}}], "unevaluatedItems": false});
    let schema = Schema::from_json_schema(&every).unwrap();
    assert_eq!(schema.root.max_items, None);

    // `items: false` alone, or beside the positions of a branch: an empty array.
    for document in [
        json!({"type": "array", "items": false}),
        json!({"allOf": [pair], "items": false}),
    ] {
        let schema = Schema::from_json_schema(&document).unwrap();
        assert_eq!(schema.root.max_items, Some(0), "{document}");
        assert!(schema.root.types.contains(&JsonType::Array));
    }
}

/// Five readings the review of `8e80a9a` found wrong (0.39 #48), each read as JSON Schema
/// holds it.
#[test]
fn readings_the_review_found() {
    // No pattern says nothing of the other fields, alone or beside a branch's.
    let (service, _) = load(&json!({"type": "object", "patternProperties": {}}));
    assert_eq!(codes(&service, "foo"), [] as [&str; 0]);
    let document = json!({
        "type": "object",
        "patternProperties": {},
        "allOf": [{"additionalProperties": {"type": "number"}}]
    });
    let (service, _) = load(&document);
    assert_eq!(codes(&service, "foo + 1"), [] as [&str; 0]);
    assert_eq!(codes(&service, "foo = 'a'"), ["W0210"]);

    // A field one branch lists may be another's other field, or any field of an open object.
    let number = json!({"type": "object", "properties": {"a": {"type": "number"}}});
    for other in [
        json!({"type": "object", "additionalProperties": {"type": "string"}}),
        json!({"type": "object", "patternProperties": {"^a$": {"type": "string"}}}),
        json!({"type": "object"}),
        json!({}),
    ] {
        let document = json!({"anyOf": [number, other]});
        let (service, _) = load(&document);
        assert_eq!(
            codes(&service, "a = 'hello'"),
            [] as [&str; 0],
            "{document}"
        );
    }
    // A branch that closes its object, or that is no object, gives the field nothing.
    for other in [
        json!({"type": "object", "properties": {"b": {"type": "string"}}, "additionalProperties": false}),
        json!({"type": "string"}),
    ] {
        let document = json!({"anyOf": [number, other]});
        let (service, _) = load(&document);
        assert_eq!(codes(&service, "a = 'hello'"), ["W0210"], "{document}");
    }

    // A condition's `$ref` beside a schema that may be anything leaves it so.
    let document = json!({
        "$defs": {"node": {
            "type": "object",
            "properties": {"a": {"type": "string"}, "next": {"$ref": "#/$defs/node"}}
        }},
        "if": {"properties": {"kind": {"const": "node"}}},
        "then": {"$ref": "#/$defs/node"}
    });
    let (service, _) = load(&document);
    assert_eq!(codes(&service, "other"), [] as [&str; 0]);

    // `allOf` of a tuple and of `items`: the first item has both; and beside a `$ref`.
    let tuple = json!({"type": "array", "prefixItems": [
        {"type": "object", "properties": {"a": {"type": "number"}}}
    ]});
    let items = json!({"type": "array", "items": {
        "type": "object", "properties": {"b": {"type": "string"}}
    }});
    for document in [
        json!({"allOf": [tuple, items]}),
        json!({"allOf": [items, tuple]}),
        json!({"allOf": [tuple], "items": items["items"]}),
        json!({"allOf": [items], "prefixItems": tuple["prefixItems"]}),
    ] {
        let (service, _) = load(&document);
        assert_eq!(codes(&service, "$[0].b"), [] as [&str; 0], "{document}");
        assert_eq!(codes(&service, "$[0].a"), [] as [&str; 0], "{document}");
        assert_eq!(codes(&service, "$[0].c"), ["W0201"], "{document}");
    }
    // `anyOf` of closed tuples of different lengths: the short one has no item past its end.
    let document = json!({"anyOf": [
        {"type": "array", "prefixItems": [{"type": "string"}, {"type": "number"}], "items": false},
        {"type": "array", "prefixItems": [{"type": "array", "items": {"type": "string"}}], "items": false}
    ]});
    let (service, _) = load(&document);
    assert_eq!(codes(&service, "$[1] + 1"), [] as [&str; 0]);
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_eq!(schema.root.prefix_items[1].types, [JsonType::Number]);

    // `type` beside `type` under `allOf`, or beside a `$ref`: the types both give.
    for x in [
        json!({"allOf": [{"type": ["string", "null"]}, {"type": "string"}]}),
        json!({"$ref": "#/$defs/maybe", "type": "string"}),
        json!({"anyOf": [{"type": "string"}, {"type": "null"}], "type": "string"}),
    ] {
        let document = json!({
            "type": "object",
            "required": ["x"],
            "properties": {"x": x},
            "$defs": {"maybe": {"type": ["string", "null"]}}
        });
        let schema = Schema::from_json_schema(&document).unwrap();
        assert_eq!(
            types(&schema, "x"),
            Some(vec![JsonType::String]),
            "{document}"
        );
        let service = LanguageService::new(Some(schema)).with_result_type([JsonType::String]);
        assert_eq!(codes(&service, "x"), [] as [&str; 0], "{document}");
    }
    // An integer is a number; types with none in common are read as before, as either.
    let document = json!({"allOf": [{"type": "number"}, {"type": ["integer", "string"]}]});
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_eq!(schema.root.types, [JsonType::Integer]);
    let document = json!({"allOf": [{"type": "number"}, {"type": "string"}]});
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_eq!(schema.root.types, [JsonType::Number, JsonType::String]);

    // An inferred enumeration does not depend on where the `null`s are, nor counts them.
    let infer = |values: &[Value]| Schema::infer(values).root.enumeration.clone();
    let listed = Some(vec![json!("a"), json!("b"), json!(null)]);
    assert_eq!(
        infer(&[json!(null), json!("a"), json!("b"), json!("a")]),
        listed
    );
    assert_eq!(
        infer(&[json!("a"), json!("b"), json!("a"), json!(null)]),
        listed
    );
    assert_eq!(infer(&[json!("a"), json!("b"), json!(null)]), None);
    assert_eq!(
        infer(&[json!({}), json!("a"), json!("a"), json!("b")]),
        None
    );
}

/// The codes of `text` for `document`, whose load reports nothing.
fn told(document: &Value, text: &str) -> Vec<String> {
    let (service, report) = load(document);
    assert!(report.is_empty(), "{document}: {report:?}");
    codes(&service, text)
}

const NOTHING: [&str; 0] = [];

/// A branch or a condition that does not list a field says nothing of it: the field is what the
/// rest of the schema says, or is not known (0.41 #16).
#[test]
fn a_branch_says_nothing_of_the_fields_it_does_not_list() {
    // A branch narrows `value` to a number in its own objects, not in those of the other.
    let document = json!({
        "type": "object",
        "properties": {"kind": {"type": "string"}, "value": {"type": ["string", "number"]}},
        "oneOf": [
            {"properties": {"kind": {"const": "number"}, "value": {"type": "number"}}},
            {"properties": {"kind": {"const": "text"}}}
        ]
    });
    for text in ["value = 'abc'", "$contains(value, 'b')", "value < 'b'"] {
        assert_eq!(told(&document, text), NOTHING, "{text}");
    }
    assert_eq!(told(&document, "value = true"), ["W0210"]);
    // Nor does `then` narrow what the rest of the schema only requires.
    let document = json!({
        "type": "object",
        "properties": {"kind": {"enum": ["percent", "free"]}},
        "required": ["kind", "value"],
        "if": {"properties": {"kind": {"const": "percent"}}},
        "then": {"properties": {"value": {"type": "number"}}}
    });
    assert_eq!(told(&document, "value = 'free of charge'"), NOTHING);
    let document = json!({
        "type": "object",
        "required": ["c"],
        "dependentSchemas": {"n": {"properties": {"c": {"type": "null"}}}}
    });
    assert_eq!(told(&document, "c + 1"), NOTHING);

    // Where the object may have any other field, one that a branch lists may be there without it.
    let branches = json!([
        {"properties": {"kind": {"const": "a"}, "n": {"type": "number"}}},
        {"properties": {"kind": {"const": "b"}}}
    ]);
    let mut document = json!({
        "type": "object",
        "properties": {"kind": {"type": "string"}},
        "additionalProperties": true,
        "oneOf": branches
    });
    assert_eq!(told(&document, "n = 'x'"), NOTHING);
    // Where nothing says that it may, only the objects of the branch have the field; and one that
    // the object gives a shape to has it in the others.
    document
        .as_object_mut()
        .unwrap()
        .remove("additionalProperties");
    assert_eq!(told(&document, "n = 'x'"), ["W0210"]);
    document["additionalProperties"] = json!({"type": "string"});
    assert_eq!(told(&document, "n = 'x'"), NOTHING);
    assert_eq!(told(&document, "n = true"), ["W0210"]);
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "additionalProperties": true,
        "if": {"required": ["k"]},
        "then": {"properties": {"n": {"type": "boolean"}}}
    }));
    assert_eq!(types(&schema.unwrap(), "n"), Some(vec![]));

    // What each branch says holds together: a field that all of them list, or that `then` and
    // `else` do, is as one or another says.
    let document = json!({
        "type": "object",
        "additionalProperties": true,
        "if": {"required": ["k"]},
        "then": {"properties": {"n": {"type": "boolean"}}},
        "else": {"properties": {"n": {"type": "string"}}}
    });
    assert_eq!(told(&document, "n = 1"), ["W0210"]);
    assert_eq!(told(&document, "n = 'x'"), NOTHING);

    // The same of items: a tuple of one branch does not narrow the arrays of another.
    let document = json!({
        "type": "array",
        "items": {"type": ["string", "number"]},
        "anyOf": [{"prefixItems": [{"type": "number"}], "items": {}}, {"minItems": 2}]
    });
    assert_eq!(told(&document, "$[0] = 'x'"), NOTHING);
    assert_eq!(told(&document, "$[0] = true"), ["W0210"]);
}

/// `properties` says nothing of a value that is no object, nor `items` of one that is no array:
/// a part of a schema that has them without a `type` narrows none that the rest gives (0.41 #16).
#[test]
fn keywords_of_objects_and_arrays_leave_the_other_types() {
    let percent = json!({"required": ["percent"], "properties": {"percent": {"type": "number"}}});
    let amount = json!({"required": ["amount"], "properties": {"amount": {"type": "number"}}});
    let tags = json!({"items": {"type": "string"}});
    let object = |discount: &Value| {
        json!({
            "type": "object",
            "required": ["discount"],
            "properties": {"discount": discount},
            "$defs": {"percent": percent, "tags": tags}
        })
    };
    // As when the keywords are written beside the `type`.
    let types = [["object", "null"], ["object", "string"], ["array", "null"]];
    for (types, name) in types.iter().zip(["percent", "percent", "tags"]) {
        let own = if name == "tags" { &tags } else { &percent };
        let reference = json!({"$ref": format!("#/$defs/{name}")});
        let mut direct = own.clone();
        direct["type"] = json!(types);
        let direct = Schema::from_json_schema(&object(&direct)).unwrap();
        for discount in [
            json!({"type": types, "allOf": [own]}),
            json!({"type": types, "allOf": [reference]}),
            json!({"type": types, "$ref": reference["$ref"]}),
            json!({"allOf": [{"type": types}, own]}),
            json!({"allOf": [own, {"type": types}]}),
        ] {
            let schema = Schema::from_json_schema(&object(&discount)).unwrap();
            assert_eq!(schema, direct, "{discount}");
        }
    }
    // The branches of `anyOf`, which are both of objects.
    let document = object(&json!({"type": ["object", "null"], "anyOf": [percent, amount]}));
    assert_eq!(told(&document, "discount = null"), NOTHING);
    assert_eq!(told(&document, "discount = 1"), ["W0210"]);
    assert_eq!(
        told(&document, "discount.percent + discount.amount"),
        NOTHING
    );
    assert_eq!(told(&document, "discount.rate"), ["W0201"]);
    let schema = Schema::from_json_schema(&document).unwrap();
    let service = LanguageService::new(Some(schema)).with_result_type([JsonType::Null]);
    assert_eq!(codes(&service, "discount"), ["W0213"]);

    // Where no `type` is given, these keywords tell what the value is, as before.
    let document = object(&json!({"allOf": [percent]}));
    assert_eq!(told(&document, "discount = null"), ["W0210"]);
    // And a type that leaves out the values they speak of leaves out what they say of them.
    let schema = Schema::from_json_schema(&json!({"type": "string", "allOf": [percent]})).unwrap();
    assert_eq!(schema.root.types, [JsonType::String]);
    assert!(schema.root.fields.is_empty());
}

/// `unevaluatedProperties` and `unevaluatedItems` speak of what no schema that holds for the value
/// gives: what a branch or a condition does is of its own values, and of the others' it is one of
/// the rest (0.41 #16).
#[test]
fn unevaluated_speaks_of_what_no_schema_of_the_value_gives() {
    let flag = json!({"properties": {"b": {"type": "boolean"}}});
    let object = |keyword: &str, said: &Value, rest: Value| {
        let mut document = json!({"type": "object", "properties": {"a": {"type": "number"}}});
        document[keyword] = said.clone();
        document["unevaluatedProperties"] = rest;
        document
    };
    let either = json!([flag, {"required": ["a"]}]);
    for (keyword, said) in [
        ("anyOf", &either),
        ("oneOf", &either),
        ("dependentSchemas", &json!({"a": flag})),
    ] {
        let document = object(keyword, said, json!({"type": "string"}));
        for (text, expected) in [
            ("a = 'x'", &["W0210"][..]),
            ("b = true", &[]),
            ("b = 'x'", &[]),
            ("b = 1", &["W0210"]),
            ("c = 'x'", &[]),
            ("c = true", &["W0210"]),
        ] {
            assert_eq!(told(&document, text), expected, "{text}: {document}");
        }
        // Closed to the rest, the object has the field of the branch still.
        let document = object(keyword, said, json!(false));
        assert_eq!(told(&document, "b = true"), NOTHING, "{document}");
        assert_eq!(told(&document, "b = 'x'"), ["W0210"], "{document}");
        assert_eq!(told(&document, "c"), ["W0201"], "{document}");
    }
    // A schema that gives every field, or every item, leaves nothing to them.
    let document = object(
        "allOf",
        &json!([{"additionalProperties": {"type": "boolean"}}]),
        json!({"type": "string"}),
    );
    assert_eq!(told(&document, "b = true"), NOTHING);
    let document = json!({
        "type": "array",
        "anyOf": [{"items": {"type": "number"}}, {"minItems": 1}],
        "unevaluatedItems": false
    });
    assert_eq!(told(&document, "$[2] = 1"), NOTHING);
    // The first item is a number for one branch, and one of the rest for the other.
    let document = json!({
        "type": "array",
        "anyOf": [{"prefixItems": [{"type": "number"}]}, {"minItems": 1}],
        "unevaluatedItems": {"type": "string"}
    });
    let (service, _) = load(&document);
    assert_eq!(codes(&service, "$[0] = 1"), NOTHING);
    assert_eq!(codes(&service, "$[0] = 'x'"), NOTHING);
}

/// A schema that only requires a field does not give it: whichever one of the value does, and
/// whatever the others say of other fields, it has the shape of `unevaluatedProperties`, as one
/// that none of them names (0.41.1 #3).
#[test]
fn a_field_only_required_is_one_that_no_schema_of_the_value_gives() {
    let with = |more: Value| {
        let mut document = json!({
            "type": "object",
            "properties": {"id": {"type": "integer"}},
            "unevaluatedProperties": {"type": "string"}
        });
        (document.as_object_mut().unwrap()).extend(more.as_object().unwrap().clone());
        document
    };
    let email = json!({"required": ["email"]});
    let phone = json!({"properties": {"phone": {"type": "number"}}});
    let any = json!([phone, {}]);
    let id = json!({"required": ["id"]});
    let dashed = json!({"patternProperties": {"^x-": {}}});
    // A definition that leads back to itself, which is read apart from what refers to it.
    let tree = json!({"properties": {"child": {"$ref": "#/$defs/d"}}});
    let definition = |more: Value, d: &Value| {
        let mut document = with(more);
        document["$defs"] = json!({"d": d});
        document
    };
    let to_d = json!({"$ref": "#/$defs/d"});
    for document in [
        with(json!({"required": ["email"]})),
        with(json!({"required": ["email"], "anyOf": any})),
        with(json!({"required": ["email"], "allOf": [{"type": "object"}]})),
        with(json!({"required": ["email"], "if": id, "then": phone})),
        with(json!({"anyOf": [email]})),
        with(json!({"anyOf": [email, {"required": ["phone"]}]})),
        with(json!({"oneOf": [email, {"required": ["phone"]}]})),
        with(json!({"anyOf": [email, email]})),
        with(json!({"allOf": [{"allOf": [email]}]})),
        with(json!({"allOf": [{"anyOf": [email, {}]}]})),
        with(json!({"anyOf": [{"allOf": [email]}, {}]})),
        with(json!({"if": id, "then": email})),
        with(json!({"if": id, "else": email})),
        with(json!({"if": email, "then": phone})),
        with(json!({"if": {"not": email}, "then": {}})),
        with(json!({"dependentRequired": {"id": ["email"]}, "anyOf": any})),
        with(json!({"dependentRequired": {"email": ["id"]}, "anyOf": any})),
        with(json!({"dependencies": {"id": ["email"]}})),
        with(json!({"dependentSchemas": {"id": email}})),
        with(json!({"dependentSchemas": {"email": {}}})),
        with(json!({"not": email, "anyOf": any})),
        // Beside a pattern that does not match its name, and one of a branch that may have it not.
        with(json!({"anyOf": [email, {}], "patternProperties": {"^x-": {}}})),
        with(json!({"anyOf": [email, dashed]})),
        with(json!({
            "required": ["email"],
            "anyOf": [{"patternProperties": {"^e": false}}, {}]
        })),
        with(json!({"anyOf": [email, {}], "if": dashed, "then": {}})),
        with(json!({"anyOf": [email, {"properties": {"email": false}}]})),
        with(json!({"required": ["email"], "anyOf": [{"additionalProperties": false}, {}]})),
        // Where the schema is a `$ref`, or one is beside.
        definition(json!({"$ref": "#/$defs/d"}), &email),
        definition(json!({"allOf": [to_d]}), &email),
        definition(json!({"anyOf": [to_d, {}]}), &email),
        definition(json!({"if": id, "then": to_d}), &email),
        definition(json!({"anyOf": [email, {}], "allOf": [to_d]}), &phone),
        definition(json!({"required": ["email"], "$ref": "#/$defs/d"}), &tree),
        definition(json!({"required": ["email"], "allOf": [to_d]}), &tree),
        definition(json!({"required": ["email"], "anyOf": [to_d, {}]}), &tree),
        // However many refer to it, it is looked at once.
        definition(
            json!({"required": ["email"], "anyOf": vec![to_d.clone(); 300]}),
            &tree,
        ),
        // However many branches one has that is read where it is referred to.
        definition(
            json!({"anyOf": [email, {}], "$ref": "#/$defs/d"}),
            &json!({"anyOf": vec![phone.clone(); 300]}),
        ),
        // Where a schema around it requires it.
        json!({"allOf": [with(json!({"anyOf": any}))], "required": ["email"]}),
        json!({"allOf": [with(json!({"if": id, "then": phone}))], "required": ["email"]}),
        json!({"allOf": [with(json!({"anyOf": any}))], "anyOf": [email, {}]}),
        json!({
            "$ref": "#/$defs/d",
            "required": ["email"],
            "$defs": {"d": with(json!({"anyOf": any}))}
        }),
    ] {
        let (schema, _) = SchemaLoader::new().load(&document).unwrap();
        assert_eq!(
            types(&schema, "email"),
            Some(vec![JsonType::String]),
            "{document}"
        );
        assert_eq!(told(&document, "email * 2"), ["W0209"], "{document}");
        assert_eq!(told(&document, "email & 'x'"), NOTHING, "{document}");
    }
    // One that a schema gives, in some of the values alone, may be what this one says there.
    let listed = json!({"properties": {"email": {}}});
    let unread = json!({"properties": {"email": {"type": "number", "$dynamicRef": "#meta"}}});
    for document in [
        with(json!({"anyOf": [email, {"properties": {"email": {}}}]})),
        with(json!({"anyOf": [email, {"properties": {"email": {"type": "number"}}}]})),
        with(json!({"required": ["email"], "if": id, "then": {"properties": {"email": {}}}})),
        with(json!({"required": ["email"], "if": {"properties": {"email": {}}}})),
        with(json!({"required": ["email"], "if": {"properties": {"email": {"type": "number"}}}})),
        with(json!({"anyOf": [email, {}], "patternProperties": {"^e": {}}})),
        with(json!({"anyOf": [email, {"patternProperties": {"^e": {"type": "number"}}}]})),
        with(json!({"required": ["email"], "if": {"patternProperties": {"^e": {}}}})),
        with(json!({"required": ["email"], "anyOf": [{"additionalProperties": {}}, {}]})),
        with(json!({"required": ["email"], "anyOf": [{"unevaluatedProperties": {}}, {}]})),
        with(json!({"required": ["email"], "anyOf": [{"$dynamicRef": "#meta"}, {}]})),
        with(json!({"anyOf": [email, unread]})),
        with(json!({"required": ["email"], "if": {"$dynamicRef": "#meta"}})),
        json!({"allOf": [with(json!({"if": {"$dynamicRef": "#meta"}}))], "required": ["email"]}),
        json!({"allOf": [with(json!({"anyOf": [listed, {}]}))], "required": ["email"]}),
        json!({"allOf": [with(json!({"anyOf": [listed, {}]}))], "properties": {"email": {}}}),
        with(json!({"required": ["email"], "anyOf": [{"$ref": "#/$defs/nowhere"}, {}]})),
        definition(
            json!({"required": ["email"], "anyOf": [to_d, {}]}),
            &json!({
                "properties": {"email": {"type": "number"}, "child": {"$ref": "#/$defs/d"}}
            }),
        ),
        definition(
            json!({"required": ["email"], "if": to_d}),
            &json!({"properties": {"email": {}}}),
        ),
    ] {
        let (schema, _) = SchemaLoader::new().load(&document).unwrap();
        let service = LanguageService::new(Some(schema));
        assert_eq!(codes(&service, "email * 2"), NOTHING, "{document}");
    }
}

/// A field that only some of the schemas give has the shape that these give to it, where none of
/// the others lets it be anything: in an object that `unevaluatedProperties` closes, and where
/// `then` and `else` both give it. So what only requires or names it takes nothing from it
/// (0.41.1 #3).
#[test]
fn what_some_schemas_give_holds_where_no_other_may_be() {
    const NUMBER: JsonType = JsonType::Number;
    const STRING: JsonType = JsonType::String;
    let plain = |more: Value| {
        let mut document = json!({
            "type": "object",
            "properties": {"id": {"type": "integer"}}
        });
        (document.as_object_mut().unwrap()).extend(more.as_object().unwrap().clone());
        document
    };
    let closed = |more: Value| {
        let mut document = plain(more);
        document["unevaluatedProperties"] = false.into();
        document
    };
    let name = json!({"required": ["a"]});
    let text = json!({"properties": {"a": {"type": "string"}}});
    let number = json!({"properties": {"a": {"type": "number"}}});
    let any = json!({"properties": {"a": {}}});
    let other = json!({"properties": {"b": {"type": "number"}}});
    let id = json!({"required": ["id"]});
    for (document, expected) in [
        (
            closed(json!({"required": ["a"], "anyOf": [text, {}]})),
            &[STRING][..],
        ),
        (
            closed(json!({"required": ["a"], "anyOf": [text, other]})),
            &[STRING],
        ),
        (
            closed(json!({"required": ["a"], "if": id, "then": text})),
            &[STRING],
        ),
        (
            closed(json!({"required": ["a"], "if": id, "else": text})),
            &[STRING],
        ),
        (closed(json!({"anyOf": [name, text]})), &[STRING]),
        (closed(json!({"anyOf": [name, text, other]})), &[STRING]),
        (
            closed(json!({"anyOf": [{"allOf": [name, other]}, text]})),
            &[STRING],
        ),
        (
            closed(json!({
                "anyOf": [{"required": ["a"], "properties": {"b": {"type": "number"}}}, text, number]
            })),
            &[NUMBER, STRING],
        ),
        (
            closed(json!({"anyOf": [name, text, number]})),
            &[NUMBER, STRING],
        ),
        (closed(json!({"if": name, "then": text})), &[STRING]),
        (
            closed(json!({"if": name, "then": text, "else": number})),
            &[NUMBER, STRING],
        ),
        (
            closed(json!({"dependentRequired": {"id": ["a"]}, "anyOf": [text, {}]})),
            &[STRING],
        ),
        (
            closed(json!({"dependentSchemas": {"id": text}, "anyOf": [name, {}]})),
            &[STRING],
        ),
        (
            closed(json!({"dependencies": {"id": text}, "anyOf": [name, {}]})),
            &[STRING],
        ),
        (
            closed(json!({"dependentRequired": {"a": ["a"]}, "anyOf": [text, {}]})),
            &[STRING],
        ),
        (
            closed(
                json!({"anyOf": [text, {"allOf": [other], "dependentRequired": {"id": ["a"]}}]}),
            ),
            &[STRING],
        ),
        (
            closed(json!({"allOf": [{"anyOf": [name, {}]}, {"anyOf": [text, {}]}]})),
            &[STRING],
        ),
        (
            closed(json!({
                "required": ["a"],
                "anyOf": [{"properties": {"a": {"$ref": "#/$defs/text"}}}, {}],
                "$defs": {"text": {"type": "string"}}
            })),
            &[STRING],
        ),
        (
            plain(json!({
                "allOf": [{"if": id, "then": text, "else": text}],
                "dependentSchemas": {"id": {"properties": {"a": {"type": ["number", "string"]}}}},
                "unevaluatedProperties": {"type": "null"}
            })),
            &[STRING],
        ),
        // What the one that tells it says of it besides is no more than that.
        (
            plain(json!({
                "anyOf": [
                    {"properties": {"a": {"type": "string"}}, "if": any},
                    {"properties": {"b": {}}}
                ],
                "unevaluatedProperties": {"type": "number"}
            })),
            &[NUMBER, STRING],
        ),
        (
            plain(json!({
                "anyOf": [
                    {"properties": {"a": {"type": "string"}}, "patternProperties": {"^a": {}}},
                    {"properties": {"b": {}}}
                ],
                "unevaluatedProperties": {"type": "number"}
            })),
            &[NUMBER, STRING],
        ),
        // One that gives it in every object tells what it is, whatever the others say.
        (
            plain(json!({"required": ["a"], "if": id, "then": text, "else": text})),
            &[STRING],
        ),
        (
            plain(json!({"required": ["a"], "if": id, "then": text, "else": number})),
            &[NUMBER, STRING],
        ),
        (
            plain(json!({
                "if": id,
                "then": text,
                "else": text,
                "unevaluatedProperties": {"type": "null"}
            })),
            &[STRING],
        ),
        (
            plain(json!({
                "patternProperties": {"^a": {"type": "string"}},
                "required": ["a"],
                "if": id,
                "then": {"properties": {"a": {"type": ["number", "string"]}}},
                "else": {"properties": {"a": {"type": ["number", "string"]}}}
            })),
            &[STRING],
        ),
        (
            plain(json!({
                "required": ["a"],
                "if": id,
                "then": {"$ref": "#/$defs/text"},
                "else": {"$ref": "#/$defs/number"},
                "$defs": {"text": text, "number": number}
            })),
            &[NUMBER, STRING],
        ),
    ] {
        let (schema, _) = SchemaLoader::new().load(&document).unwrap();
        let mut types = types(&schema, "a").unwrap_or_default();
        types.sort_by_key(|ty| ty.name());
        assert_eq!(types, expected, "{document}");
        assert_eq!(told(&document, "a = true"), ["W0210"], "{document}");
    }
    // It may be anything where one says nothing of it, or where some objects have it unsaid.
    for document in [
        closed(json!({"required": ["a"], "anyOf": [text, any]})),
        closed(json!({"anyOf": [name, text, {"additionalProperties": {}}]})),
        closed(json!({"required": ["a"], "anyOf": [text, {"patternProperties": {"^a": {}}}]})),
        closed(json!({"required": ["a"], "if": any, "then": text})),
        plain(json!({"required": ["a"], "if": id, "then": text})),
        plain(json!({"required": ["a"], "if": id, "else": text})),
        plain(json!({"required": ["a"], "if": id, "then": text, "else": {}})),
        plain(json!({"required": ["a"], "if": id, "then": text, "else": any})),
        plain(
            json!({"properties": {"a": {}}, "required": ["b"], "if": id, "then": text, "else": text}),
        ),
        plain(json!({"required": ["a"], "anyOf": [text, {}]})),
    ] {
        assert_eq!(told(&document, "a * 2"), NOTHING, "{document}");
    }

    // What a definition that leads back to itself says of it is in the reference to it that the
    // object has, and so is what stands beside a `$ref` that leads back to it.
    let node = json!({"properties": {"a": {"type": "number"}, "child": {"$ref": "#/$defs/d"}}});
    let to_d = json!({"$ref": "#/$defs/d"});
    let inner = json!({
        "type": "object",
        "required": ["a"],
        "allOf": [{"$ref": "#/$defs/d", "properties": {"a": {"type": "number"}}}],
        "unevaluatedProperties": {"type": "string"}
    });
    for (more, d, path) in [
        (json!({"$ref": "#/$defs/d"}), &node, "a"),
        (json!({"anyOf": [to_d, {}]}), &node, "a"),
        (json!({"if": id, "then": to_d}), &node, "a"),
        (
            json!({"properties": {"child": inner}}),
            &json!({"properties": {"child": inner}}),
            "child.child.a",
        ),
    ] {
        let mut document = plain(more);
        document["required"] = json!(["a"]);
        document["unevaluatedProperties"] = json!({"type": "string"});
        document["$defs"] = json!({"d": d});
        let told = |operation: &str| told(&document, &format!("{path} {operation}"));
        assert_eq!(told("= true"), ["W0210"], "{document}");
        assert_eq!(told("* 2"), NOTHING, "{document}");
        assert_eq!(told("& 'x'"), NOTHING, "{document}");
    }

    // One that the schemas of every object forbid is none of its fields, whatever the others say
    // of it.
    let forbidden = json!({"properties": {"a": false}});
    for document in [
        closed(json!({"allOf": [forbidden], "anyOf": [text, {}]})),
        closed(json!({"allOf": [forbidden], "anyOf": [name, text]})),
        plain(json!({
            "if": id,
            "then": forbidden,
            "else": forbidden,
            "unevaluatedProperties": {"type": "string"}
        })),
    ] {
        let (schema, _) = SchemaLoader::new().load(&document).unwrap();
        let written = schema.to_json_schema();
        assert_eq!(
            written["properties"].get("a"),
            None,
            "{document}: {written}"
        );
    }

    // The values that they list are those that it has.
    let kind = |value: &str| json!({"properties": {"a": {"const": value}}});
    let (one, two) = (kind("one"), kind("two"));
    for document in [
        plain(json!({"required": ["a"], "if": id, "then": one, "else": two})),
        closed(json!({"required": ["a"], "anyOf": [one, two]})),
        closed(json!({"required": ["a"], "anyOf": [one, two, {}]})),
    ] {
        assert_eq!(told(&document, "a = 'two'"), NOTHING, "{document}");
        assert_eq!(told(&document, "a = 'three'"), ["W0206"], "{document}");
    }
}

/// A change of what the field is, that no schema gives or that some do, is one of what an
/// expression that reads it uses, though others only name it (0.41.1 #3).
#[test]
fn a_change_of_a_field_that_others_only_name_is_told() {
    let used = |document: &Value| {
        let (service, _) = load(document);
        service.uses(&Expression::compile("email").unwrap().reads())
    };
    let email = json!({"required": ["email"]});
    let phone = json!({"properties": {"phone": {"type": "number"}}});
    let object = |ty: &str, more: &Value| {
        let mut document = json!({"type": "object", "unevaluatedProperties": {"type": ty}});
        (document.as_object_mut().unwrap()).extend(more.as_object().unwrap().clone());
        document
    };
    for more in [
        json!({"required": ["email"], "anyOf": [phone, {}]}),
        json!({"anyOf": [email, phone]}),
        json!({"if": phone, "then": email}),
    ] {
        let [old, new] = ["string", "number"].map(|ty| used(&object(ty, &more)));
        let changes = old.changes(&new).input;
        assert!(changes.changed.contains_key("email"), "{more}: {changes:?}");
        assert!(old.changes(&old).is_empty(), "{more}");
    }
    let closed = |ty: &str| {
        let given = json!({"properties": {"email": {"type": ty}}});
        json!({
            "type": "object",
            "required": ["email"],
            "anyOf": [given, phone],
            "unevaluatedProperties": false
        })
    };
    let [old, new] = ["string", "number"].map(|ty| used(&closed(ty)));
    let changes = old.changes(&new).input;
    assert!(changes.changed.contains_key("email"), "{changes:?}");
}

/// What is said of a field in two places holds together, though one of them is a pattern that
/// matches its name; and what an `if` tests may be there (0.41 #16).
#[test]
fn what_patterns_and_tests_say_of_the_fields() {
    let document = json!({
        "type": "object",
        "properties": {
            "ab": {"type": "object", "properties": {"x": {"type": "string"}}},
            "b": {"type": "number"}
        },
        "patternProperties": {
            "^a": {"properties": {"y": {"type": "number"}}},
            "^b": {"type": ["number", "string"]}
        }
    });
    assert_eq!(told(&document, "ab.x & ab.y"), NOTHING);
    assert_eq!(told(&document, "ab.z"), ["W0201"]);
    assert_eq!(told(&document, "b = 'x'"), ["W0210"]);

    let document = json!({
        "type": "object",
        "properties": {"a": {"type": "string"}},
        "if": {
            "properties": {"vip": {"const": true}},
            "anyOf": [{"required": ["since"]}, {"not": {"required": ["until"]}}]
        },
        "then": {"properties": {"gift": {"type": "string"}}}
    });
    for name in ["vip", "since", "until", "gift"] {
        assert_eq!(told(&document, name), NOTHING, "{name}");
    }
    assert_eq!(told(&document, "gifts"), ["W0201"]);
    // It says nothing of what they are: the test may fail.
    assert_eq!(told(&document, "vip = 'no'"), NOTHING);

    // But where the schema of the test, or of the branch, says what the field is, it is so.
    let document = json!({
        "type": "object",
        "properties": {"in": {"type": "string"}},
        "dependentSchemas": {"in": {
            "properties": {"style": {"type": "string"}, "deep": {"type": "boolean"}},
            "if": {"properties": {"style": {"const": "form"}}},
            "then": {"properties": {"explode": {"type": "boolean"}}},
            "anyOf": [{"required": ["deep"]}, {"required": ["name"]}]
        }}
    });
    for name in ["style", "deep", "explode"] {
        assert_eq!(told(&document, &format!("{name} + 1")), ["W0209"], "{name}");
    }
    assert_eq!(told(&document, "name + 1"), NOTHING);
}
