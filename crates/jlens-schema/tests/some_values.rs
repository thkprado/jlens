//! What a schema says of some of the values where nothing tells what the others are, as a branch of
//! `anyOf` beside an open one does (0.41 #28): completion, hover and the list of fields have it,
//! and say that it is so, and nothing takes it for what the value is.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use jlens_core::Expression;
use jlens_schema::{
    CompletionKind, JsonType, LanguageService, ListedField, Override, Schema, Shape,
};
use serde_json::{Value, json};

fn load(document: &Value) -> Schema {
    Schema::from_json_schema(document).unwrap()
}

/// A schema whose field `x` is `place`, beside a field `id`.
fn with_x(place: &Value) -> Value {
    json!({"type": "object", "properties": {"x": place, "id": {"type": "string"}}})
}

fn person() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": {"type": "string", "description": "The name."},
            "kind": {"enum": ["a", "b"]},
            "tags": {"type": "array", "items": {"type": "string"}},
            "home": {"type": "object", "properties": {"city": {"type": "string"}}}
        }
    })
}

/// The names that completion offers at the end of `text`, each with its detail: no functions, nor
/// the words of the language.
fn offered(schema: &Schema, text: &str) -> Vec<(String, String)> {
    let service = LanguageService::new(Some(schema.clone()));
    let items = service.complete(text, text.len()).items.into_iter();
    items
        .filter(|item| {
            matches!(
                item.kind,
                CompletionKind::Field | CompletionKind::Value | CompletionKind::Variable
            )
        })
        .filter_map(|item| Some((item.label, item.detail?)))
        .collect()
}

fn hover(schema: &Schema, text: &str) -> String {
    let service = LanguageService::new(Some(schema.clone()));
    service.hover(text, text.len() - 1).unwrap().contents
}

fn codes(schema: &Schema, text: &str) -> Vec<String> {
    let service = LanguageService::new(Some(schema.clone()));
    let diagnostics = service.diagnostics(text).into_iter();
    diagnostics.map(|d| d.code.to_string()).collect()
}

fn listed(schema: &Schema) -> BTreeMap<String, ListedField> {
    let fields = schema.fields().into_iter();
    fields.map(|field| (field.path.clone(), field)).collect()
}

fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(a, b): &(&str, &str)| ((*a).to_owned(), (*b).to_owned());
    of.iter().map(owned).collect()
}

#[test]
fn a_branch_beside_an_open_one_is_offered() {
    let fields = pairs(&[
        ("name", "string (some values)"),
        ("kind", "string (some values)"),
        ("tags", "array<string> (some values)"),
        ("home", "object (some values)"),
    ]);
    // Beside an open branch; where the condition of an `if` holds; in the items of an array, or in
    // one position of a tuple; in a definition; and of arrays, beside what is said of objects.
    let condition = json!({"properties": {"kind": {"const": "a"}}});
    let objects = json!({"properties": {}, "if": {"minItems": 1}, "then": {"items": person()}});
    for place in [
        json!({"anyOf": [person(), {}]}),
        json!({"if": condition, "then": person()}),
        json!({"type": "array", "items": {"oneOf": [person(), {"type": "string"}, true]}}),
        json!({"type": "array", "items": false, "prefixItems": [{"anyOf": [{}, person()]}, {"type": "number"}]}),
        json!({"$defs": {"p": {"anyOf": [person(), {}]}}, "$ref": "#/properties/x/$defs/p"}),
        json!({"$defs": {"p": person()}, "anyOf": [{"$ref": "#/properties/x/$defs/p"}, {}]}),
        json!({"anyOf": [{"type": "array"}, {"type": "array", "anyOf": [objects, {}]}]}),
    ] {
        let schema = load(&with_x(&place));
        for text in ["x.", "x[", "x{", "($v := x; $v."] {
            let offered = offered(&schema, text);
            assert!(
                offered.starts_with(&fields),
                "{text} of {place}: {offered:?}"
            );
        }
        assert_eq!(
            offered(&schema, "x.home."),
            pairs(&[("city", "string (some values)")])
        );
        assert_eq!(
            offered(&schema, "x.kind = ")[..2],
            pairs(&[("\"a\"", "some values"), ("\"b\"", "some values")]),
            "{place}"
        );
        assert_eq!(
            hover(&schema, "x.name"),
            "`name`: string (some values)\n\nThe name."
        );
        assert!(hover(&schema, "x.kind").contains("Values: `\"a\"`, `\"b\"`"));

        // Nothing takes them for what the value is.
        for text in ["x.name + 1", "x.nope", "x.kind = 'c'", "x.home.nope"] {
            assert_eq!(codes(&schema, text), [""; 0], "{text} of {place}");
        }
        let service = LanguageService::new(Some(schema.clone()));
        assert_eq!(service.result_type("x.name").types, None, "{place}");
        let uses = service.uses(&Expression::compile("x.home.city").unwrap().reads());
        let uses = uses.input.unwrap();
        for (path, one) in uses.iter().filter(|(path, _)| path.contains("home")) {
            assert!(one.unknown && one.types.is_empty(), "{path} of {place}");
        }
    }
}

#[test]
fn a_variable_and_a_list_beside_what_is_known() {
    let schema = load(&with_x(&json!({"anyOf": [person(), {}]})));
    assert_eq!(
        offered(&schema, "($v := x; $v"),
        pairs(&[("$v", "object (some values)")])
    );
    // What is known of every value comes first, and has no mark.
    let known = json!({"type": "object", "properties": {"zone": {"type": "number"}, "name": {}}});
    let schema = load(&json!({
        "type": "object",
        "properties": {"known": known, "x": {"anyOf": [person(), {}]}}
    }));
    assert_eq!(
        offered(&schema, "($v := known ? x : known; $v.")[..3],
        pairs(&[
            ("zone", "number"),
            ("name", "unknown"),
            ("kind", "string (some values)")
        ])
    );
}

#[test]
fn the_list_of_fields_says_which_only_some_have() {
    let schema = load(&with_x(&json!({"anyOf": [person(), {"type": "null"}, {}]})));
    let fields = listed(&schema);
    let x = &fields["x"];
    assert!(x.some_values && x.type_summary == "object | null");
    assert_eq!(x.types, [JsonType::Null, JsonType::Object]);
    let kind = &fields["x.kind"];
    assert!(kind.some_values && !kind.closed && kind.required == Some(false));
    assert_eq!(kind.enumeration, Some(vec![json!("a"), json!("b")]));
    assert!(fields["x.name"].some_values && fields["x.name"].required == Some(false));
    assert!(fields["x.tags[]"].some_values && fields["x.home.city"].some_values);
    assert!(!fields["id"].some_values && !fields["$"].some_values);
    // The mark is in what Java and JavaScript read, where it holds alone.
    let json = |path: &str| serde_json::to_value(&fields[path]).unwrap();
    assert_eq!(json("x.name")["someValues"], json!(true));
    assert_eq!(json("id").get("someValues"), None);
}

/// The shape of tox's `marker`: closed with `false` in one branch, which says no more than that its
/// objects do not have it.
#[test]
fn a_property_that_one_branch_does_not_have() {
    let branch = |kind: &str, marker: Value| json!({"type": "object", "properties": {"kind": {"const": kind}, "marker": marker}});
    let schema = load(&with_x(&json!({"anyOf": [
        branch("a", json!(false)), branch("b", json!({"type": "string"}))
    ]})));
    assert_eq!(
        offered(&schema, "x."),
        pairs(&[("kind", "string"), ("marker", "string")])
    );
    assert_eq!(codes(&schema, "x.marker + 1"), ["W0209"]);
    assert!(!listed(&schema)["x.marker"].some_values);
    // One that no object has is offered nowhere, whatever else is said of it.
    let schema = load(&with_x(&json!({
        "type": "object",
        "properties": {"old": false, "new": {"type": "string"}},
        "allOf": [{"properties": {"old": {"type": "string"}}}]
    })));
    assert_eq!(offered(&schema, "x."), pairs(&[("new", "string")]));
}

#[test]
fn it_is_written_back_in_words_that_others_read() {
    let schema = load(&with_x(&json!({"anyOf": [person(), {"minLength": 1}]})));
    let written = schema.to_json_schema();
    let branches = written["properties"]["x"]["anyOf"].as_array().unwrap();
    // The last branch takes any value: no value that the schema took is refused.
    assert_eq!(branches.len(), 2);
    assert_eq!(
        branches[0]["properties"]["name"]["type"],
        json!("string"),
        "{written}"
    );
    assert_eq!(branches[1], json!({}));
    assert_eq!(load(&written), schema);
}

#[test]
fn an_override_reaches_what_some_of_the_values_have() {
    let mut schema = load(&with_x(&json!({"anyOf": [person(), {}]})));
    let overrides: BTreeMap<String, Override> = serde_json::from_value(json!({
        "x.name": {"title": "Name"},
        "x.home.city": {"x-jlens-hidden": true},
        "x.kind": {"enum": ["a", "b", "c"]}
    }))
    .unwrap();
    assert!(schema.missing_override_paths(&overrides).is_empty());
    assert!(schema.apply_overrides(&overrides).is_empty());
    let name: &Shape = schema.shape_at("x.name").unwrap();
    assert_eq!(name.label.as_deref(), Some("Name"));
    assert_eq!(listed(&schema)["x.name"].label.as_deref(), Some("Name"));
    assert_eq!(offered(&schema, "x.home."), []);
    assert_eq!(offered(&schema, "x.kind = ")[2].1, "some values");
    assert_eq!(codes(&schema, "x.kind = 'z'"), [""; 0]);
    // A path that no value is known to have is still told.
    let missing: BTreeMap<String, Override> =
        serde_json::from_value(json!({"x.nome": {"title": "Name"}})).unwrap();
    assert_eq!(schema.missing_override_paths(&missing).len(), 1);
}

#[test]
fn a_definition_that_refers_to_itself_for_some_values() {
    let schema = load(&json!({
        "type": "object",
        "properties": {"x": {"$ref": "#/$defs/node"}},
        "$defs": {"node": {"anyOf": [
            {"type": "object", "properties": {"id": {"type": "string"}, "next": {"$ref": "#/$defs/node"}}},
            {}
        ]}}
    }));
    let fields = pairs(&[
        ("id", "string (some values)"),
        ("next", "object (some values)"),
    ]);
    assert_eq!(offered(&schema, "x."), fields);
    assert_eq!(offered(&schema, "x.next.next.next."), fields);
    // Listed down to where it repeats.
    let listed: Vec<String> = listed(&schema).into_keys().collect();
    assert_eq!(listed, ["$", "x", "x.id", "x.next"]);
}

/// What is written back says the same when it is read, and is no longer at each turn: a definition
/// that says of some of its values only what leads back to it is copied into the places that it is
/// said of, and its own are among these.
#[test]
fn what_is_written_back_does_not_grow_at_each_load() {
    let parts = |then: Value| json!({"if": {"required": ["kind"]}, "then": then});
    let part = |mut beside: Value| {
        beside["type"] = json!("object");
        beside["properties"] = json!({"kind": {}});
        beside
    };
    let refers = parts(json!({"$ref": "#/$defs/parts"}));
    let mut rooted = part(refers.clone());
    rooted["$defs"] = json!({
        "parts": parts(json!({"properties": {"a": part(refers.clone()), "b": part(refers)}}))
    });
    let again = json!({"$ref": "#/$defs/d"});
    // A field that a pattern says is one of the definition too.
    let named =
        json!({"properties": {"b": {"type": "object"}}, "patternProperties": {"b$": again}});
    for document in [
        rooted,
        json!({"properties": {"c": again}, "$defs": {"d": {"if": {}, "then": named}}}),
        json!({"properties": {"b": again}, "$defs": {"d": {"anyOf": [named, {}]}}}),
        json!({"items": again, "$defs": {"d": {"dependentSchemas": {"b": named}}}}),
        json!({"$ref": "#/$defs/e", "$defs": {
            "e": {"anyOf": [{"allOf": [again]}]},
            "d": {"if": {}, "then": {
                "properties": {"ab": {"type": "object"}},
                "patternProperties": {"b$": {"$ref": "#/$defs/e"}}
            }}
        }}),
        // The first position of a tuple, which the items after it may be too.
        json!({"required": ["b"], "$defs": {"d": {"if": {}, "then": {"properties": {"a": again}}}},
            "patternProperties": {"b$": {"prefixItems": [again], "items": {"type": "number"}}}}),
        json!({"prefixItems": [{"patternProperties": {"^a": {"type": "object"}}}],
            "items": {"properties": {"a": {}}}}),
        // A pattern of both, where a pattern gives the object itself.
        json!({"required": ["ab"], "patternProperties": {"b$": {
            "properties": {"a": {}}, "patternProperties": {"^a": {}},
            "additionalProperties": {"properties": {}}
        }}}),
    ] {
        let schema = load(&document);
        assert_eq!(load(&schema.to_json_schema()), schema, "{document}");
    }
}

/// As deep as the reader allows and as wide as a document may be, on a small stack.
#[test]
fn deep_and_wide_ones_are_read_within_the_stack_and_the_time() {
    let mut deep = json!({"type": "string"});
    for _ in 0..63 {
        deep = json!({"anyOf": [{"type": "object", "properties": {"a": deep}}, {}]});
    }
    let branches = |all: &dyn Fn(usize) -> Value| -> Value {
        let mut branches: Vec<Value> = (0..10_000).map(all).collect();
        branches.push(json!({}));
        json!({"anyOf": branches})
    };
    let object = |name: String| json!({"type": "object", "properties": {name: {"type": "string"}}});
    let wide = [
        branches(&|n| object(format!("f{n}"))),
        branches(&|_| object("same".to_owned())),
        // Of the same names, told apart by what is inside them.
        branches(&|n| json!({"type": "object", "properties": {"f": object(format!("f{n}"))}})),
    ];
    let start = Instant::now();
    std::thread::scope(|scope| {
        let run = || {
            let schema = load(&deep);
            let text = ["a"; 63].join(".");
            assert_eq!(hover(&schema, &text), "`a`: string (some values)");
            assert_eq!(schema.fields().len(), 64);
            assert_eq!(load(&schema.to_json_schema()), schema);
            for wide in &wide {
                let schema = load(wide);
                assert!(!offered(&schema, "").is_empty());
                assert!(!schema.fields().is_empty());
                assert!(load(&schema.to_json_schema()) == schema);
            }
        };
        let thread = std::thread::Builder::new().stack_size(256 << 10);
        thread.spawn_scoped(scope, run).unwrap().join().unwrap();
    });
    assert!(start.elapsed() < Duration::from_secs(120));
}

/// A bound beside a definition that is kept, as a recursive one is, is that of some of the arrays:
/// the definition speaks of objects alone, and lets an array be of any length.
#[test]
fn a_bound_beside_a_kept_definition_is_not_that_of_every_array() {
    let schema = load(&json!({
        "type": "array",
        "items": {
            "type": ["array", "null"],
            "anyOf": [{"$ref": "#/$defs/node"}, {"unevaluatedItems": false}]
        },
        "$defs": {"node": {"properties": {"next": {"$ref": "#/$defs/node"}}}}
    }));
    assert_eq!(schema.shape_at("[]").unwrap().max_items, None);
}

/// What some of the items of a tuple have begins with what each position tells, so that a load of
/// what is written back says the same: where two tuples give a position, neither alone tells it.
#[test]
fn some_of_the_items_are_what_a_position_of_two_tuples_is() {
    let tuple = |name: &str, others: &str| {
        json!({
            "type": "array",
            "prefixItems": [{"type": "object", "properties": {name: {"type": "string"}}}],
            "items": {"anyOf": [{"type": others}, {}]}
        })
    };
    let schema = load(&json!({
        "type": "array",
        "prefixItems": [tuple("a", "string")],
        "items": tuple("b", "number")
    }));
    let items = schema.shape_at("[][]").unwrap();
    let told: Vec<Vec<&str>> = (items.some_values.iter())
        .map(|some| some.fields.keys().map(String::as_str).collect())
        .collect();
    assert_eq!(told, [vec!["a", "b"], vec!["a"], vec![], vec!["b"], vec![]]);
    assert_eq!(load(&schema.to_json_schema()), schema);
}

/// What a schema says of items is left out of a value that is no array, nor are those of the
/// definitions it refers to: `**` would take it for one that it knows nothing of.
#[test]
fn a_value_that_is_no_array_keeps_nothing_of_items() {
    let schema = load(&json!({
        "$ref": "#/$defs/d0",
        "$defs": {
            "d0": {"type": "null", "$ref": "#/$defs/d1"},
            "d1": {"unevaluatedItems": {"const": null}, "$ref": "#/$defs/d0"}
        }
    }));
    assert_eq!(schema.root.types, [JsonType::Null]);
    assert_eq!(schema.root.items, None);
}

/// Any item may follow the positions of a tuple with no `items`, the usual form until draft-07, or
/// with one that takes anything: some of the items are what a position tells. It is written back
/// without `items`, as it is said no more.
#[test]
fn some_of_the_items_of_an_open_tuple_are_what_its_positions_tell() {
    let person = json!({"type": "object", "properties": {"name": {"type": "string"}}});
    let pair = json!([person, {"enum": ["a", "b"]}]);
    for (tuple, open) in [
        (json!({"prefixItems": pair}), true),
        (json!({"items": pair}), true),
        (json!({"items": pair, "additionalItems": true}), true),
        (json!({"prefixItems": pair, "items": {}}), true),
        (
            json!({"prefixItems": pair, "items": {"type": "null"}}),
            false,
        ),
        (json!({"prefixItems": pair, "items": false}), false),
    ] {
        let schema = load(&with_x(&tuple));
        let known = pairs(&[("name", "string")]);
        assert_eq!(offered(&schema, "x[0]."), known, "{tuple}");
        let some = pairs(&[("name", "string (some values)")]);
        assert_eq!(
            offered(&schema, "x."),
            if open { some } else { known },
            "{tuple}"
        );
        assert_eq!(listed(&schema)["x[].name"].some_values, open, "{tuple}");
        // One of the items may be anything, and have the field.
        assert_eq!(codes(&schema, "x.nope").is_empty(), open, "{tuple}");
        let written = schema.to_json_schema();
        assert_eq!(
            written["properties"]["x"].get("items").is_none(),
            open,
            "{written}"
        );
        assert_eq!(load(&written), schema);
    }
}
