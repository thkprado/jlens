//! A recursive JSON Schema: its shapes are followed as deep as an expression goes.

use std::collections::{BTreeMap, BTreeSet};

use jlens_core::Expression;
use jlens_schema::{LanguageService, Override, Schema, SchemaLoader, Shape};
use proptest::prelude::*;
use serde_json::{Value, json};

/// A tree whose nodes are the document itself.
fn tree() -> Value {
    json!({
        "type": "object",
        "required": ["name"],
        "properties": {
            "name": {"type": "string"},
            "kind": {"type": "string", "enum": ["leaf", "branch"]},
            "children": {"type": "array", "items": {"$ref": "#"}}
        }
    })
}

/// A linked list through a definition, with the forms a reference takes beside other keywords.
fn list() -> Value {
    json!({
        "type": "object",
        "properties": {
            "head": {"$ref": "#/$defs/node", "description": "The first node"},
            "plain": {"$ref": "#/$defs/point"}
        },
        "$defs": {
            "point": {"type": "object", "properties": {"x": {"type": "number"}}},
            "base": {
                "type": "object",
                "properties": {"id": {"type": "integer"}, "parent": {"$ref": "#/$defs/node"}}
            },
            "node": {
                "allOf": [{"$ref": "#/$defs/base"}],
                "type": "object",
                "description": "A node",
                "properties": {
                    "value": {"type": "number"},
                    "next": {"anyOf": [{"$ref": "#/$defs/node"}, {"type": "null"}]}
                }
            }
        }
    })
}

fn service(doc: &Value) -> LanguageService {
    LanguageService::new(Some(Schema::from_json_schema(doc).unwrap()))
}

fn codes(service: &LanguageService, text: &str) -> Vec<String> {
    service
        .diagnostics(text)
        .into_iter()
        .map(|d| d.code.to_string())
        .collect()
}

fn labels(service: &LanguageService, text: &str) -> Vec<String> {
    service
        .complete(text, text.len())
        .items
        .into_iter()
        .filter(|i| i.kind == jlens_schema::CompletionKind::Field)
        .map(|i| i.label)
        .collect()
}

fn uses(service: &LanguageService, text: &str) -> Value {
    let reads = Expression::compile(text).unwrap().reads();
    serde_json::to_value(service.uses(&reads)).unwrap()
}

#[test]
fn the_document_as_its_own_items() {
    let schema = Schema::from_json_schema(&tree()).unwrap();
    assert_eq!(schema.root.references, ["#"]);
    assert_eq!(schema.definitions.len(), 1);
    let service = LanguageService::new(Some(schema));
    let deep = "children.".repeat(40);
    assert_eq!(codes(&service, &format!("{deep}name")), [] as [&str; 0]);
    assert_eq!(codes(&service, &format!("{deep}nane")), ["W0201"]);
    assert_eq!(codes(&service, "nane"), ["W0201"]);
    assert_eq!(
        codes(&service, &format!("{deep}children[kind = 'leef']")),
        ["W0206"]
    );
    assert_eq!(labels(&service, &deep), ["name", "kind", "children"]);
    assert_eq!(labels(&service, ""), ["name", "kind", "children"]);
    let hover = service.hover("children.children", 10).unwrap();
    assert_eq!(hover.contents, "`children`: array<object>");
    // Every value below, wherever it is.
    assert_eq!(codes(&service, "**.name"), [] as [&str; 0]);
    assert_eq!(codes(&service, "**.nane"), ["W0201"]);
    assert_eq!(codes(&service, "children.*.nane"), ["W0201"]);
}

#[test]
fn a_definition_that_refers_to_itself() {
    let schema = Schema::from_json_schema(&list()).unwrap();
    // Only what is recursive is a definition: the others are copied in place, as before.
    assert_eq!(
        schema.definitions.keys().collect::<Vec<_>>(),
        ["node", "base"]
    );
    assert!(schema.root.fields["plain"].shape.references.is_empty());
    assert!(schema.shape_at("plain.x").is_some());
    let service = LanguageService::new(Some(schema.clone()));
    // A node has the fields of what it extends and its own, at any depth.
    assert_eq!(
        labels(&service, "head.next.next.parent."),
        ["value", "next", "id", "parent"]
    );
    assert_eq!(
        codes(&service, "head.next.next.parent.next.valu"),
        ["W0201"]
    );
    assert_eq!(
        codes(&service, "head.next.next.value + head.parent.id"),
        [] as [&str; 0]
    );
    // The description beside the reference is the field's; the definition gives the rest.
    let hover = service.hover("head", 1).unwrap();
    assert_eq!(hover.contents, "`head`: object\n\nThe first node");
    let hover = service.hover("head.next", 6).unwrap();
    assert_eq!(hover.contents, "`next`: object | null\n\nA node");
    assert!(schema.shape_at("head.next.next.parent.id").is_some());
    assert!(schema.shape_at("head.next.missing").is_none());
}

#[test]
fn definitions_that_refer_to_each_other() {
    let service = service(&json!({
        "$ref": "#/definitions/a",
        "definitions": {
            "a": {"type": "object", "properties": {"b": {"$ref": "#/definitions/b"}}},
            "b": {"type": "object", "properties": {
                "a": {"$ref": "#/definitions/a"},
                "n": {"type": "number"}
            }},
            // References that lead to no shape leave their place unknown.
            "loop": {"$ref": "#/definitions/pool"},
            "pool": {"anyOf": [{"$ref": "#/definitions/loop"}]},
            "holder": {"type": "object", "properties": {"x": {"$ref": "#/definitions/loop"}}}
        }
    }));
    assert_eq!(codes(&service, "b.a.b.a.b.n"), [] as [&str; 0]);
    assert_eq!(codes(&service, "b.a.b.a.n"), ["W0201"]);
    let unknown = LanguageService::new(Some(
        Schema::from_json_schema(&json!({
            "$ref": "#/definitions/holder",
            "definitions": {
                "loop": {"$ref": "#/definitions/pool"},
                "pool": {"anyOf": [{"$ref": "#/definitions/loop"}]},
                "holder": {"type": "object", "properties": {"x": {"$ref": "#/definitions/loop"}}}
            }
        }))
        .unwrap(),
    ));
    assert_eq!(codes(&unknown, "x.anything.at.all"), [] as [&str; 0]);
    assert_eq!(codes(&unknown, "y"), ["W0201"]);
    assert_eq!(
        uses(&unknown, "x.a")["input"],
        json!({
            "$": {"types": ["object"]},
            "x": {"unknown": true, "required": false},
            "x.a": {"unknown": true, "whole": true}
        })
    );
}

#[test]
fn what_an_expression_uses_of_it() {
    let service = service(&tree());
    assert_eq!(
        uses(&service, "children.children[kind = 'leaf'].name")["input"],
        json!({
            "$": {"types": ["object"]},
            "children": {"types": ["array"], "required": false},
            "children[]": {"types": ["object"]},
            "children[].children": {"types": ["array"], "required": false},
            "children[].children[]": {"types": ["object"]},
            "children[].children[].kind": {
                "whole": true, "types": ["string"], "enum": ["leaf", "branch"], "closed": true,
                "required": false
            },
            "children[].children[].name": {"whole": true, "types": ["string"], "required": true}
        })
    );
    // A value read whole is listed down to where the schema repeats.
    assert_eq!(
        uses(&service, "$string($)")["input"],
        json!({
            "$": {"whole": true, "types": ["object"]},
            "children": {"types": ["array"], "required": false},
            "children[]": {"types": ["object"]},
            "kind": {
                "types": ["string"], "enum": ["leaf", "branch"], "closed": true,
                "required": false
            },
            "name": {"types": ["string"], "required": true}
        })
    );
    let list = LanguageService::new(Some(Schema::from_json_schema(&list()).unwrap()));
    let all = uses(&list, "head.next.*")["input"].clone();
    assert_eq!(
        all.as_object().unwrap().keys().collect::<Vec<_>>(),
        [
            "$",
            "head",
            "head.next",
            "head.next.id",
            "head.next.next",
            "head.next.parent",
            "head.next.value"
        ]
    );
    assert_eq!(
        all["head.next"],
        json!({"whole": true, "types": ["null", "object"], "required": false})
    );
    // A change inside the definition shows in what is listed.
    let mut changed = self::list();
    changed["$defs"]["node"]["properties"]["value"]["type"] = json!("string");
    let changed = LanguageService::new(Some(Schema::from_json_schema(&changed).unwrap()));
    let reads = Expression::compile("head.next.*").unwrap().reads();
    let changes = serde_json::to_value(list.uses(&reads).changes(&changed.uses(&reads))).unwrap();
    assert_eq!(
        changes["input"]["changed"],
        json!({"head.next.value": {"types": {"old": ["number"], "new": ["string"]}}})
    );
}

#[test]
fn written_back_and_read_again() {
    for doc in [tree(), list()] {
        let schema = Schema::from_json_schema(&doc).unwrap();
        let written = schema.to_json_schema();
        let again = Schema::from_json_schema(&written).unwrap();
        assert_eq!(again, schema, "{written}");
        assert_eq!(again.to_json_schema(), written);
    }
    let written = Schema::from_json_schema(&tree()).unwrap().to_json_schema();
    assert_eq!(written["$ref"], "#/$defs/#");
    assert_eq!(
        written["$defs"]["#"]["properties"]["children"]["items"],
        json!({"$ref": "#/$defs/#"})
    );
}

#[test]
fn overrides_and_variables() {
    let mut schema = Schema::from_json_schema(&tree()).unwrap();
    let overrides: BTreeMap<String, Override> = serde_json::from_value(json!({
        "children[].children[].name": {"enum": ["a", "b"]},
        "children[].weight": {"type": "number"}
    }))
    .unwrap();
    let missing = schema.missing_override_paths(&overrides);
    assert_eq!(missing.len(), 1);
    assert_eq!(missing[0].path, "children[].weight");
    assert!(schema.apply_overrides(&overrides).is_empty());
    // The definition changed: every node has what the overrides say.
    assert!(schema.shape_at("weight").is_some());
    assert!(
        schema
            .shape_at("children[].children[].children[].weight")
            .is_some()
    );
    let service =
        LanguageService::new(Some(Schema::default())).with_variable_schema("tree", schema.clone());
    assert_eq!(codes(&service, "$tree.children[0].name = 'c'"), ["W0206"]);
    assert_eq!(codes(&service, "$tree.children.children.wait"), ["W0201"]);
    assert_eq!(
        uses(&service, "$tree.children.weight")["bindings"]["tree"]["children[].weight"],
        json!({"whole": true, "types": ["number"], "required": false})
    );
    // A shape alone has no definitions: what it refers to is unknown.
    let alone =
        LanguageService::new(Some(Schema::default())).with_variable("tree", Some(schema.root));
    assert_eq!(codes(&alone, "$tree.children.wait"), [] as [&str; 0]);
}

#[test]
fn an_override_follows_the_definition_that_has_its_path() {
    // Both definitions have `shared`, only the second `shared.only_b`: the override went into
    // the first, as the first that has `shared`, and created a field of no type there, where
    // `missing_override_paths` had found the path (the review of `ab70df7`).
    let node = |name: &str, field: &str| {
        json!({
            "type": "object",
            "properties": {
                "shared": {"type": "object", "properties": {field: {"type": "string"}}},
                "next": {"$ref": format!("#/$defs/{name}")}
            }
        })
    };
    let mut schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {"item": {"anyOf": [{"$ref": "#/$defs/a"}, {"$ref": "#/$defs/b"}]}},
        "$defs": {"a": node("a", "only_a"), "b": node("b", "only_b")}
    }))
    .unwrap();
    assert_eq!(schema.definitions.len(), 2);
    let overrides: BTreeMap<String, Override> =
        serde_json::from_value(json!({"item.shared.only_b": {"description": "B"}})).unwrap();
    assert!(schema.missing_override_paths(&overrides).is_empty());
    assert!(schema.apply_overrides(&overrides).is_empty());
    let leaf = schema.shape_at("item.shared.only_b").unwrap();
    assert_eq!(leaf.type_summary(), "string");
    assert_eq!(leaf.description.as_deref(), Some("B"));
    assert!(
        !schema.definitions["a"].fields["shared"]
            .shape
            .fields
            .contains_key("only_b")
    );
    // A path none of them has is created in the first that has the most of it.
    let overrides: BTreeMap<String, Override> =
        serde_json::from_value(json!({"item.shared.new": {"type": "number"}})).unwrap();
    assert_eq!(schema.missing_override_paths(&overrides).len(), 1);
    assert!(schema.apply_overrides(&overrides).is_empty());
    let shared = |name: &str| &schema.definitions[name].fields["shared"].shape;
    assert!(shared("a").fields.contains_key("new"));
    assert!(!shared("b").fields.contains_key("new"));
}

#[test]
fn many_definitions_that_all_refer_to_each_other() {
    let names: Vec<String> = (0..60).map(|i| format!("d{i}")).collect();
    let mut definitions = serde_json::Map::new();
    for name in &names {
        let properties: serde_json::Map<String, Value> = names
            .iter()
            .map(|other| (other.clone(), json!({"$ref": format!("#/$defs/{other}")})))
            .collect();
        definitions.insert(
            name.clone(),
            json!({"type": "object", "properties": properties}),
        );
    }
    let doc = json!({"$ref": "#/$defs/d0", "$defs": definitions});
    let schema = Schema::from_json_schema(&doc).unwrap();
    assert_eq!(schema.definitions.len(), 60);
    let service = LanguageService::new(Some(schema));
    assert_eq!(codes(&service, "d1.d2.d3.d59.d0.d7"), [] as [&str; 0]);
    assert_eq!(codes(&service, "d1.d2.d3.d59.d0.d77"), ["W0201"]);
    assert_eq!(codes(&service, "**.d77"), ["W0201"]);
    // Read whole, what is under each definition is listed once.
    let listed = uses(&service, "d1.d2")["input"].as_object().unwrap().len();
    assert_eq!(listed, 3 + 60 * 60);
}

/// A schema of a few definitions whose places refer to each other at random.
fn document() -> impl Strategy<Value = Value> {
    let target = prop::sample::select(vec![
        "#",
        "#/$defs/a",
        "#/$defs/b",
        "#/$defs/c",
        "#/$defs/a/properties/x",
        "#/properties/p/items",
        "#/$defs/missing",
    ]);
    let place = (target, 0..8u8).prop_map(|(target, form)| match form {
        0 => json!({"$ref": target}),
        1 => json!({"$ref": target, "description": "d", "type": "object"}),
        2 => json!({"anyOf": [{"$ref": target}, {"type": "null"}]}),
        3 => json!({"type": "array", "items": {"$ref": target}}),
        4 => json!({"allOf": [{"$ref": target}], "properties": {"own": {"type": "string"}}}),
        5 => json!({"type": "string", "enum": ["a", "b"]}),
        6 => json!({
            "allOf": [{"$ref": target}],
            "if": {"required": ["own"]},
            "then": {"properties": {"own": {"type": "string"}}}
        }),
        _ => json!({"type": "array", "items": {"type": "array", "items": {"$ref": target}}}),
    });
    prop::collection::vec(place, 9).prop_map(|p| {
        json!({
            "type": "object",
            "properties": {"p": p[0], "q": p[1], "r": p[2]},
            "$defs": {
                "a": {"type": "object", "properties": {"x": p[3], "y": p[4]}},
                "b": p[5],
                "c": {"oneOf": [p[6], p[7]], "properties": {"z": p[8]}}
            }
        })
    })
}

fn expression() -> impl Strategy<Value = String> {
    let step = prop::sample::select(vec![
        "p",
        "q",
        "r",
        "x",
        "y",
        "z",
        "own",
        "*",
        "**",
        "p[x = 'a']",
        "$",
        "q.y",
        "nope",
    ]);
    prop::collection::vec(step, 1..12).prop_map(|steps| steps.join("."))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    /// Whatever refers to whatever, the schema loads or fails with a message, and the service
    /// answers: no stack overflow, no endless walk.
    #[test]
    fn a_schema_of_references_never_hangs(doc in document(), text in expression()) {
        let Ok(schema) = Schema::from_json_schema(&doc) else {
            return Ok(());
        };
        // What is written back reads as the same schema, but for the definitions that
        // nothing refers to, which are not written; and for those a cycle of `$ref`s kept
        // that its shapes lost, which the next reading copies in their places.
        let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
        let twice = Schema::from_json_schema(&again.to_json_schema()).unwrap();
        if twice.definitions.keys().eq(again.definitions.keys()) {
            // A `$ref` that leads nowhere is written under `$defs` once what is written has the
            // place that it names, which the next reading then names so.
            let same = twice == again || twice.to_json_schema() == again.to_json_schema();
            prop_assert!(same, "{:?}\n{:?}", twice, again);
        } else {
            prop_assert!(same_meaning(&twice, &again), "{}", again.to_json_schema());
        }
        let service = LanguageService::new(Some(schema.clone()))
            .with_variable_schema("v", schema.clone());
        for d in service.diagnostics(&text) {
            prop_assert!(d.span.end <= text.len());
        }
        service.complete(&format!("{text}."), text.len() + 1);
        service.hover(&text, text.len() / 2);
        let reads = Expression::compile(&text).unwrap().reads();
        let uses = service.uses(&reads);
        // Every path listed is one the schema reads, unless it says nothing of it.
        for (path, used) in uses.input.iter().flatten() {
            prop_assert!(used.unknown || schema.shape_at(path).is_some(), "{}", path);
        }
        let whole = Expression::compile("$eval('1')").unwrap().reads();
        prop_assert!(service.uses(&whole).input.is_some());
    }
}

/// How a definition of [`chain`] refers to the next.
const LINKS: [&str; 6] = ["alone", "beside", "allOf", "anyOf", "items", "twice"];

/// A chain of definitions, each with a number of levels of its own (`a.a.a`) above the `$ref` to
/// the next, written as one of [`LINKS`], and maybe a `$ref` back to one before it; the last has
/// the field `last`. Answers with the schema and the path of that field.
fn chain(links: &[(usize, &str, Option<usize>)]) -> (Value, String) {
    let mut definitions = serde_json::Map::new();
    let mut path = String::new();
    for (index, (levels, link, back)) in links.iter().enumerate() {
        let next = json!({"$ref": format!("#/$defs/d{}", index + 1)});
        let own = json!({"own": {"type": "string"}});
        let mut definition = match *link {
            "alone" => next,
            "beside" => json!({"$ref": next["$ref"], "type": "object", "properties": own}),
            "allOf" => json!({"allOf": [next], "type": "object", "properties": own}),
            "anyOf" => json!({"anyOf": [next, {"type": "null"}]}),
            "items" => json!({"type": "array", "items": next}),
            _ => json!({"type": "object", "properties": {"a": next, "b": next}}),
        };
        path.push_str(if *link == "twice" { "a." } else { "" });
        for level in 0..*levels {
            let mut properties = json!({"a": definition});
            if let (0, Some(back)) = (level, back) {
                let back = format!("#/$defs/d{}", back % (index + 1));
                properties["back"] = json!({"$ref": back});
            }
            definition = json!({"type": "object", "properties": properties});
        }
        path.push_str(&"a.".repeat(*levels));
        definitions.insert(format!("d{index}"), definition);
    }
    let last = json!({"type": "object", "properties": {"last": {"type": "number"}}});
    definitions.insert(format!("d{}", links.len()), last);
    let schema = json!({"$ref": "#/$defs/d0", "$defs": definitions});
    (schema, path + "last")
}

/// Definitions that lead one to the next load whatever their number, though the copies of 33
/// passed the levels a load reads until 0.40 #61: the copy that would pass them is a
/// definition, and every level is known.
#[test]
fn a_chain_of_definitions_is_known_whatever_its_length() {
    for link in LINKS {
        for (count, levels) in [
            (33, 1),
            (64, 1),
            (65, 1),
            (400, 1),
            (30, 7),
            (3, 63),
            (200, 0),
        ] {
            let (document, path) = chain(&vec![(levels, link, None); count]);
            let schema = Schema::from_json_schema(&document)
                .unwrap_or_else(|e| panic!("{link}, {count} of {levels}: {e}"));
            let service = LanguageService::new(Some(schema));
            let known = service.diagnostics(&path);
            assert!(known.is_empty(), "{link}, {count} of {levels}: {known:?}");
            // Of arrays inside arrays, the service steps through so many and no more.
            if link == "items" && levels == 0 {
                continue;
            }
            let unknown = service.diagnostics(&format!("{path}t"));
            assert_eq!(unknown.len(), 1, "{link}, {count} of {levels}");
            assert_eq!(unknown[0].code, "W0201");
        }
    }
    // A chain whose copies fit is copied, as before.
    let (short, _) = chain(&[(1, "alone", None); 32]);
    assert!(
        Schema::from_json_schema(&short)
            .unwrap()
            .definitions
            .is_empty()
    );
    let (long, _) = chain(&[(1, "alone", None); 65]);
    assert_eq!(
        Schema::from_json_schema(&long).unwrap().definitions.len(),
        1
    );
    // The levels of one document or definition are bounded as they were.
    let (deep, _) = chain(&[(65, "alone", None)]);
    assert!(Schema::from_json_schema(&deep).is_err());
    // A target that says nothing counts none where it is written, under the deepest of another.
    let under = |levels: usize, schema: Value| {
        (0..levels).fold(schema, |schema, _| json!({"properties": {"a": schema}}))
    };
    let last = format!("#/$defs/d{}", "/properties/a".repeat(41));
    let within = |levels: usize| {
        let mut document = under(levels, json!({"$ref": "#/$defs/d"}));
        document["$defs"] = json!({"d": under(41, json!({}))});
        document["properties"]["last"] = json!({"$ref": last});
        Schema::from_json_schema(&document).unwrap()
    };
    assert_eq!(within(24).definitions.len(), 0);
    assert_eq!(within(25).definitions.len(), 1);
}

/// A schema as deep as a load reads is written as one that loads: the `anyOf` of a shape that
/// has its definition's shape or its own is no level, nor is a field that is only required,
/// written as `{}` (0.40 #61).
#[test]
fn the_deepest_schema_is_written_as_one_that_loads() {
    let under = |levels: usize, schema: Value| {
        (0..levels).fold(
            schema,
            |s, _| json!({"type": "object", "properties": {"a": s}}),
        )
    };
    let own = json!({"type": "object", "properties": {"own": {"type": "string"}}});
    let either = json!({"anyOf": [{"$ref": "#"}, own]});
    let both = json!({"allOf": [{"$ref": "#"}], "properties": own["properties"]});
    let required = json!({"type": "object", "required": ["name"]});
    for (deepest, levels) in [(either, 63), (both, 63), (required, 64)] {
        let schema = Schema::from_json_schema(&under(levels, deepest.clone())).unwrap();
        let written = schema.to_json_schema();
        let again = Schema::from_json_schema(&written).unwrap_or_else(|e| panic!("{e}: {deepest}"));
        assert_eq!(again.to_json_schema(), written);
        assert!(Schema::from_json_schema(&under(levels + 2, deepest)).is_err());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    /// A chain of definitions of any length and form loads, knows its last field, and is
    /// written back as itself.
    #[test]
    fn a_chain_of_definitions_loads(
        links in prop::collection::vec(
            (0..40usize, prop::sample::select(LINKS.to_vec()), prop::option::weighted(0.2, 0..40usize)),
            1..40,
        ),
    ) {
        // An array where the definition before says an object is no value at all.
        let apart = |(levels, link, back)| match link {
            "items" => (std::cmp::max(levels, 1), link, back),
            _ => (levels, link, back),
        };
        // The path of the last field is an expression, of 1,000 steps at most.
        let mut steps = 0;
        let within = |(levels, ..): &(usize, &str, Option<usize>)| {
            steps += levels + 1;
            steps < 1_000
        };
        let links: Vec<_> = links.into_iter().map(apart).take_while(within).collect();
        let (document, path) = chain(&links);
        let schema = Schema::from_json_schema(&document);
        prop_assert!(schema.is_ok(), "{:?}", schema.err());
        let schema = schema.unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let known = service.diagnostics(&path);
        prop_assert!(known.is_empty(), "{:?}", known);
        let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
        let twice = Schema::from_json_schema(&again.to_json_schema()).unwrap();
        prop_assert_eq!(&twice, &again);
        let service = LanguageService::new(Some(again));
        let known = service.diagnostics(&path);
        prop_assert!(known.is_empty(), "{:?}", known);
    }
}

/// What `shapes` of `schema` mean together, `depth` steps deep: the types any of them gives
/// (`any` when one says nothing of its type), their descriptions, and the same of the shapes of
/// their fields (as the typing reads them, with those of the members open to a field) and of
/// their items. Each is read through the definitions it refers to ([`Schema::members`]), so a
/// definition means what its copy in its place means.
fn meaning(schema: &Schema, shapes: &[&Shape], depth: usize) -> Value {
    let mut members: Vec<&Shape> = Vec::new();
    let mut unknown = false;
    for shape in shapes {
        let found = schema.members(shape);
        unknown |= found.is_empty();
        for member in found {
            if !members.iter().any(|m| std::ptr::eq(*m, member)) {
                members.push(member);
            }
        }
    }
    let any = members
        .iter()
        .any(|m| m.types.is_empty() && m.references.is_empty());
    let types: BTreeSet<&str> = if any {
        BTreeSet::from(["any"])
    } else {
        members
            .iter()
            .flat_map(|m| &m.types)
            .map(|t| t.name())
            .collect()
    };
    let descriptions: BTreeSet<&str> = members
        .iter()
        .filter_map(|m| m.description.as_deref())
        .collect();
    let mut out = json!({"types": types, "descriptions": descriptions, "unknown": unknown});
    if depth == 0 {
        return out;
    }
    let names: BTreeSet<&str> = members
        .iter()
        .flat_map(|m| m.fields.keys())
        .map(String::as_str)
        .collect();
    for name in names {
        let fields: Vec<&Shape> = members
            .iter()
            .filter_map(|m| m.fields.get(name).map(|f| &f.shape).or(m.other_field(name)))
            .collect();
        out[name] = meaning(schema, &fields, depth - 1);
    }
    let items: Vec<&Shape> = members.iter().filter_map(|m| m.items.as_deref()).collect();
    if !items.is_empty() {
        out["[]"] = meaning(schema, &items, depth - 1);
    }
    out
}

/// Whether `a` and `b` mean the same ([`meaning`]), as deep as the definitions of either go
/// and two steps more.
fn same_meaning(a: &Schema, b: &Schema) -> bool {
    let depth = a.definitions.len().max(b.definitions.len()) + 2;
    meaning(a, &[&a.root], depth) == meaning(b, &[&b.root], depth)
}

/// A case of `a_schema_of_references_never_hangs` (0.39 #31): written back, the schema read as
/// other definitions the second time (`a`, `b`, `c` and `#`, then `b` and `#`), the same shapes
/// copied in their places (roadmap 0.40 #8). `#/properties/p/items` leads to nothing, `p`
/// being a `$ref`, so the branches of `c` merged left its field `z` unknown; written back as
/// its text, it led to `p`'s copy, so `a` and `c` were no longer on a cycle, and the next
/// reading copied them. Written under `$defs` (0.40 #17), it leads to nothing still, and the
/// schema reads back the same.
#[test]
fn the_definitions_of_cycles_kept_when_read_back() {
    let doc = json!({
        "type": "object",
        "properties": {
            "p": {"$ref": "#/$defs/b"},
            "q": {"$ref": "#/$defs/a"},
            "r": {"$ref": "#", "description": "d", "type": "object"}
        },
        "$defs": {
            "a": {"type": "object", "properties": {
                "x": {"$ref": "#/$defs/b", "description": "d", "type": "object"},
                "y": {"anyOf": [{"$ref": "#/$defs/c"}, {"type": "null"}]}
            }},
            "b": {"type": "array", "items": {"$ref": "#/$defs/a/properties/x"}},
            "c": {
                "oneOf": [
                    {"allOf": [{"$ref": "#/properties/p/items"}], "if": {"required": ["own"]},
                     "then": {"properties": {"own": {"type": "string"}}}},
                    {"$ref": "#/$defs/b"}
                ],
                "properties": {"z": {"$ref": "#/$defs/a"}}
            }
        }
    });
    let schema = Schema::from_json_schema(&doc).unwrap();
    let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    let twice = Schema::from_json_schema(&again.to_json_schema()).unwrap();
    let names = |schema: &Schema| schema.definitions.keys().cloned().collect::<Vec<_>>();
    assert_eq!(names(&again), ["b", "a", "#", "c"]);
    assert_eq!(twice, again);
    // The meaning tells the shapes apart: `a.x` without its description, say.
    let mut other = twice.clone();
    let x = &mut other.definitions["a"].fields["x"].shape;
    assert!(x.description.take().is_some());
    assert!(!same_meaning(&other, &again));
}

/// The second case of roadmap 0.40 #8: `q.y` is `c`, open to other fields, or an object whose
/// `own` is a string.
fn open_branch() -> Value {
    json!({
        "type": "object",
        "properties": {
            "p": {"type": "array", "items": {"$ref": "#"}},
            "q": {"anyOf": [{"$ref": "#/$defs/a"}, {"type": "null"}]},
            "r": {"$ref": "#"}
        },
        "$defs": {
            "a": {"type": "object", "properties": {
                "x": {"$ref": "#/$defs/b"},
                "y": {"allOf": [{"$ref": "#/$defs/c"}],
                      "properties": {"own": {"type": "string"}}}
            }},
            "b": {"$ref": "#/$defs/a/properties/x", "description": "d", "type": "object"},
            "c": {
                "oneOf": [
                    {"$ref": "#/$defs/a/properties/x", "description": "d", "type": "object"},
                    {"type": "string", "enum": ["a", "b"]}
                ],
                "properties": {"z": {"anyOf": [{"$ref": "#/properties/p/items"}, {"type": "null"}]}}
            }
        }
    })
}

/// `q.y` of [`open_branch`], read through its definitions, stands for both its shapes. `c.z`, which
/// only one of `c`'s branches tells once it is written back, still leads to `a` as what some of the
/// values are, so that `a` is a definition each time (it was copied the second, until roadmap
/// 0.41 #28).
#[test]
fn a_field_of_one_branch_beside_an_open_one_read_back() {
    let schema = Schema::from_json_schema(&open_branch()).unwrap();
    let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    let z = &again.definitions["c"].fields["z"].shape;
    assert!(z.references.is_empty() && z.types.is_empty());
    assert_eq!(z.some_values[0].references, ["#/properties/p/items"]);
    let twice = Schema::from_json_schema(&again.to_json_schema()).unwrap();
    assert!(again.definitions.contains_key("a"));
    assert_eq!(twice, again);
}

/// Hover reads a field from every shape that gives it, as the typing does: in [`open_branch`]
/// read back once, `q.y.own` is a string or a field `c` is open to, so it may be anything, as
/// it is read back twice, once `c`'s copy merges both. Hover read it from the first shape that
/// listed it, a string, until roadmap 0.40 #17.
#[test]
fn hover_reads_a_field_as_the_typing_does() {
    let schema = Schema::from_json_schema(&open_branch()).unwrap();
    let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    let twice = Schema::from_json_schema(&again.to_json_schema()).unwrap();
    let hover = |schema: &Schema| {
        let service = LanguageService::new(Some(schema.clone()));
        service.hover("q.y.own", 5).map(|h| h.contents)
    };
    assert_eq!(hover(&again).as_deref(), Some("`own`: unknown"));
    assert_eq!(hover(&again), hover(&twice));
}

/// An object of its own beside a definition stays closed to other fields, or to all but those of
/// its patterns, when the schema is read back, whether anything is known of the definition or not.
/// The fuzz target `json_schema` found it open while 0.41 #16 was written.
#[test]
fn an_object_closed_beside_a_definition_read_back() {
    for name in ["list", "nowhere"] {
        for patterns in [None, Some(json!({"^a": {"type": "null"}}))] {
            let mut closed = json!({"type": "object", "additionalProperties": false});
            if let Some(patterns) = patterns {
                closed["patternProperties"] = patterns;
            }
            let either = json!([{"$ref": format!("#/$defs/{name}")}, closed]);
            let schema = Schema::from_json_schema(&json!({
                "type": "object",
                "properties": {"value": {"anyOf": either}, "list": {"$ref": "#/$defs/list"}},
                "$defs": {
                    "list": {"type": "object", "properties": {"next": {"$ref": "#/$defs/list"}}}
                }
            }));
            let written = schema.unwrap().to_json_schema();
            assert_eq!(written["properties"]["value"]["anyOf"], either);
            let again = Schema::from_json_schema(&written).unwrap();
            assert_eq!(again.to_json_schema(), written);
        }
    }
}

/// A `$ref` that leads to nothing is written back as its text, unless the text leads somewhere
/// in the document written: `#/properties/p/items` does once `p`'s target is copied in its
/// place, so it is written under `$defs`, where nothing is. Roadmap 0.40 #17.
#[test]
fn a_reference_to_nothing_written_back() {
    let doc = json!({
        "type": "object",
        "properties": {
            "p": {"$ref": "#/$defs/b"},
            "s": {"$ref": "#/properties/p/items"},
            "t": {"$ref": "#/definitions/b"}
        },
        "$defs": {"b": {"type": "array", "items": {"type": "string"}}}
    });
    let schema = Schema::from_json_schema(&doc).unwrap();
    assert_eq!(
        schema.shape_at("s").unwrap().references,
        ["#/properties/p/items"]
    );
    let written = schema.to_json_schema();
    assert_eq!(
        written["properties"]["s"],
        json!({"$ref": "#/$defs/#~1properties~1p~1items"})
    );
    // A text that leads nowhere in the document written stays.
    assert_eq!(
        written["properties"]["t"],
        json!({"$ref": "#/definitions/b"})
    );
    let again = Schema::from_json_schema(&written).unwrap();
    assert!(same_meaning(&again, &schema));
    assert_eq!(again.to_json_schema(), written);
}

/// The three cases of the review of `13dfd9c` (roadmap 0.38 #15).
#[test]
fn unknown_fields_unions_and_untyped_branches_of_recursive_schemas() {
    // A field of no shape is listed, also under an array that holds itself.
    let array = service(&json!({"type": "array", "items": {"$ref": "#"}}));
    assert_eq!(
        uses(&array, "foo")["input"],
        json!({
            "$": {"types": ["array"]},
            "[]": {"types": ["array"]},
            "[].foo": {"unknown": true, "whole": true}
        })
    );
    // Read whole, a union with a definition listed already gives its fields from all the
    // shapes: `next.name` may be the definition's.
    let union = service(&json!({
        "$defs": {"n": {"type": "object", "properties": {
            "name": {"type": "string"},
            "next": {"anyOf": [
                {"$ref": "#/$defs/n"},
                {"type": "object", "required": ["name"], "properties": {"name": {"type": "integer"}}}
            ]}
        }}},
        "$ref": "#/$defs/n"
    }));
    assert_eq!(
        uses(&union, "$string($)")["input"]["next.name"],
        json!({"types": ["integer", "string"], "required": false})
    );
    // A branch with no type may be anything: the types are unknown, as the summary says.
    let untyped = json!({
        "$defs": {"a": {"type": "object", "properties": {
            "v": {"type": "string"},
            "self": {"$ref": "#/$defs/a"}
        }}},
        "anyOf": [{"$ref": "#/$defs/a"}, {"type": "object", "properties": {"v": {}}}]
    });
    assert_eq!(
        uses(&service(&untyped), "v")["input"]["v"],
        json!({"whole": true, "required": false})
    );
    let fields = Schema::from_json_schema(&untyped).unwrap().fields();
    let v = fields.iter().find(|f| f.path == "v").unwrap();
    assert_eq!(
        (v.type_summary.as_str(), v.types.as_slice()),
        ("unknown", &[][..])
    );
}

/// The cases of the review of `62d38dc` in the reader, `uses` and the overrides (roadmap 0.38
/// #26).
#[test]
fn branches_keywords_and_cycles_beside_a_definition_kept() {
    let node = json!({"type": "object", "properties": {
        "name": {"type": "string"},
        "next": {"$ref": "#/$defs/node"}
    }});
    // A branch that may be anything leaves the value open, read and written back.
    let open = json!({"$defs": {"node": node}, "anyOf": [{"$ref": "#/$defs/node"}, {}]});
    assert_eq!(codes(&service(&open), "typo"), [] as [&str; 0]);
    let back = Schema::from_json_schema(&open).unwrap().to_json_schema();
    assert_eq!(codes(&service(&back), "typo"), [] as [&str; 0]);
    let with_true = json!({"$defs": {"node": node}, "anyOf": [{"$ref": "#/$defs/node"}, true]});
    assert_eq!(codes(&service(&with_true), "typo"), [] as [&str; 0]);

    // The keywords beside a `$ref` kept as a definition hold for it too.
    let beside = |keywords: Value| {
        let mut head = json!({"$ref": "#/$defs/node"});
        head.as_object_mut()
            .unwrap()
            .extend(keywords.as_object().unwrap().clone());
        json!({"$defs": {"node": node}, "type": "object", "properties": {"head": head}})
    };
    let conditional = beside(json!({
        "if": {"required": ["name"]},
        "then": {"properties": {"extra": {"type": "string"}}}
    }));
    assert_eq!(codes(&service(&conditional), "head.extra"), [] as [&str; 0]);
    assert_eq!(codes(&service(&conditional), "head.typo"), ["W0201"]);
    let dependent = beside(json!({
        "dependentSchemas": {"name": {"properties": {"extra": {"type": "string"}}}}
    }));
    assert_eq!(codes(&service(&dependent), "head.extra"), [] as [&str; 0]);
    let bounded = Schema::from_json_schema(&beside(json!({
        "minimum": 1, "format": "date", "x-jlens-domain": "days"
    })))
    .unwrap();
    let head = bounded.shape_at("head").unwrap();
    assert_eq!(head.minimum, Some(1.0));
    assert_eq!(head.format.as_deref(), Some("date"));
    assert_eq!(head.domain.as_deref(), Some("days"));
    // Beside a part, the bounds narrow it.
    let narrowed = Schema::from_json_schema(&json!({
        "allOf": [{"type": "array", "minItems": 3, "minimum": 10, "maximum": 20}],
        "minItems": 1, "minimum": 5, "maximum": 30
    }))
    .unwrap();
    assert_eq!(
        (
            narrowed.root.min_items,
            narrowed.root.minimum,
            narrowed.root.maximum
        ),
        (Some(3), Some(10.0), Some(20.0))
    );

    // A copy cut where it leads back to a schema being copied stays an intersection.
    let cycle = json!({
        "$defs": {
            "a": {"type": "object", "properties": {
                "child": {"$ref": "#/$defs/b", "properties": {"id": {"enum": ["ok"]}}}
            }},
            "b": {"$ref": "#/$defs/a", "required": ["id"]}
        },
        "$ref": "#/$defs/b"
    });
    assert_eq!(codes(&service(&cycle), "child.id = 'bad'"), ["W0206"]);
    assert_eq!(codes(&service(&cycle), "child.child.id = 'bad'"), ["W0206"]);
    let back = Schema::from_json_schema(&cycle).unwrap().to_json_schema();
    assert_eq!(codes(&service(&back), "child.id = 'bad'"), ["W0206"]);

    // A field one branch lacks is not required.
    let union = json!({
        "$defs": {"a": {"type": "object", "required": ["x"], "properties": {
            "x": {"type": "string"},
            "self": {"$ref": "#/$defs/a"}
        }}},
        "anyOf": [
            {"$ref": "#/$defs/a"},
            {"type": "object", "required": ["y"], "properties": {"y": {"type": "string"}}}
        ]
    });
    let used = uses(&service(&union), "x & y")["input"].clone();
    assert_eq!(
        (&used["x"]["required"], &used["y"]["required"]),
        (&json!(false), &json!(false))
    );
    let fields = Schema::from_json_schema(&union).unwrap().fields();
    for name in ["x", "y"] {
        let field = fields.iter().find(|f| f.path == name).unwrap();
        assert_eq!(field.required, Some(false));
    }

    // A `nullable` reference: an override reaches the definition, which hides its values.
    let nullable = json!({
        "$defs": {"node": {"type": "object", "x-jlens-hidden": true, "properties": {
            "value": {"type": "number"},
            "next": {"$ref": "#/$defs/node", "nullable": true}
        }}},
        "type": "object",
        "properties": {"head": {"$ref": "#/$defs/node", "nullable": true}, "shown": {"type": "string"}}
    });
    let mut schema = Schema::from_json_schema(&nullable).unwrap();
    let overrides: BTreeMap<String, Override> =
        serde_json::from_value(json!({"head.next.extra": {"type": "string"}})).unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    assert!(schema.shape_at("head.extra").is_some());
    // The reference itself is left as it was.
    assert!(
        schema.definitions["node"].fields["next"]
            .shape
            .fields
            .is_empty()
    );
    assert_eq!(labels(&service(&nullable), ""), ["shown"]);
}

/// What stands beside a definition kept is read as closely as beside another schema (0.41 #16): an
/// object of a branch stays closed to the fields that it does not list, as the export tells other
/// validators; and a schema with no `type` beside a definition that gives one has no values of
/// other types.
#[test]
fn what_stands_beside_a_definition_is_read_as_closely() {
    let node = json!({"type": "object", "properties": {
        "name": {"type": "string"},
        "next": {"$ref": "#/$defs/node"}
    }});
    let with_node = |mut schema: Value| {
        schema["$defs"] = json!({"node": node});
        schema
    };
    let reference = json!({"$ref": "#/$defs/node"});
    let closed = |field: &str| {
        json!({
            "type": "object",
            "properties": {field: {"type": "string"}},
            "additionalProperties": false
        })
    };
    let open = json!({"type": "object", "properties": {"c": {"type": "string"}}});
    let inner = json!({"anyOf": [reference, closed("a")]});
    for (branches, stays) in [
        (json!([reference, closed("a"), {"type": "string"}]), true),
        (json!([inner, closed("b"), {"type": "string"}]), true),
        (json!([reference, closed("a"), open]), false),
        (json!([inner, open]), false),
    ] {
        let document = with_node(json!({"anyOf": branches}));
        let written = Schema::from_json_schema(&document)
            .unwrap()
            .to_json_schema();
        let beside = written["anyOf"].as_array().unwrap().last().unwrap();
        let told = beside.get("additionalProperties");
        assert_eq!(told, stays.then_some(&json!(false)), "{written}");
    }
    // Not closed to a field said of them all, which the definition may have.
    let document = with_node(json!({
        "anyOf": [reference, closed("a")],
        "properties": {"label": {"type": "string"}}
    }));
    assert_eq!(
        codes(&service(&document), "label & name & a"),
        [] as [&str; 0]
    );
    assert_eq!(codes(&service(&document), "label + 1"), ["W0209"]);
    assert_eq!(codes(&service(&document), "typo"), ["W0201"]);

    // An item, or an array of them, where an item gives no type itself: with `allOf`, it is an
    // object as a node is; with `anyOf`, it may be an array of anything where the schema says that
    // the value may be one.
    let labelled = json!({"properties": {
        "label": {"type": "string"},
        "item": {"$ref": "#/$defs/item"}
    }});
    let one_or_more = json!([
        {"$ref": "#/$defs/item"},
        {"type": "array", "items": {"$ref": "#/$defs/item"}}
    ]);
    let known = ["W0209", "W0215"];
    for (keyword, beside, expected) in [
        ("allOf", json!({}), &known[..]),
        ("allOf", json!({"type": ["array", "object"]}), &known),
        ("anyOf", json!({}), &known),
        ("anyOf", json!({"type": ["array", "object"]}), &["W0215"]),
        ("anyOf", json!({"unevaluatedItems": false}), &["W0215"]),
    ] {
        let mut document = beside;
        document["anyOf"] = one_or_more.clone();
        document["$defs"] = json!({"node": node, "item": {keyword: [reference, labelled]}});
        let mut told = codes(&service(&document), "label + 1");
        told.sort();
        assert_eq!(told, expected, "{document}");
    }
}

/// What a definition says of some of its values, where it does not tell what they are, is read into
/// each place that refers to it: twice, one inside the other, where it says that what is inside
/// them is one of its values again, and no deeper than a schema is read. What is past that is not
/// known (0.41 #16).
#[test]
fn what_a_definition_says_of_some_values_is_read_so_far() {
    let of_a_kind = |then: Value| json!({"if": {"required": ["kind"]}, "then": then});
    let object = |own: Value, then: Value| {
        let mut object = of_a_kind(then);
        object["type"] = json!("object");
        object["properties"] = own;
        object
    };
    let part = object(json!({"kind": {}}), json!({"$ref": "#/$defs/parts"}));
    let mut document = part.clone();
    document["$defs"] = json!({"parts": of_a_kind(json!({"properties": {"a": part, "b": part}}))});
    // All of it would be 2⁶⁴ objects: the load would say less of every place.
    let (schema, report) = SchemaLoader::new().load(&document).unwrap();
    assert!(report.simplified.is_empty(), "{report:?}");
    let service = LanguageService::new(Some(schema));
    for (expression, expected) in [
        ("a + 1", &["W0209"][..]),
        ("a.typo", &["W0201"]),
        ("a.b.typo + 1", &[]),
    ] {
        assert_eq!(codes(&service, expression), expected, "{expression}");
    }

    let under = |levels: usize, schema: Value| {
        (0..levels).fold(schema, |s, _| object(json!({"a": s}), json!({})))
    };
    let mut document = under(
        50,
        object(json!({"kind": {}}), json!({"$ref": "#/$defs/deep"})),
    );
    document["$defs"] =
        json!({"deep": of_a_kind(json!({"properties": {"a": under(30, json!({}))}}))});
    let schema = Schema::from_json_schema(&document).unwrap();
    let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    assert_eq!(again.to_json_schema(), schema.to_json_schema());
    let service = LanguageService::new(Some(schema));
    for (levels, expected) in [(60, &["W0201"][..]), (70, &[])] {
        let path = format!("{}.typo", vec!["a"; levels].join("."));
        assert_eq!(codes(&service, &path), expected, "{levels}");
    }
}

/// What it says of a field that the object lists is read into the field, in the document and in a
/// definition that leads back to itself alike: no warning may say that a field there is unknown
/// (0.41 #28).
#[test]
fn what_a_definition_says_of_a_listed_field_is_read_into_it() {
    let object = json!({
        "type": "object",
        "properties": {"f": {"type": "object", "properties": {"x": {}}}},
        "if": {"required": ["kind"]},
        "then": {"$ref": "#/$defs/parts"}
    });
    let parts = json!({"if": {"required": ["kind"]}, "then": {"properties": {
        "f": {"properties": {"y": {"type": "string"}}},
        "g": {"$ref": "#/$defs/parts"}
    }}});
    let mut document = object.clone();
    document["$defs"] = json!({"parts": parts});
    let mut node = object;
    node["properties"]["next"] = json!({"$ref": "#/$defs/node"});
    let nodes = json!({"$ref": "#/$defs/node", "$defs": {"node": node, "parts": parts}});
    for (document, path) in [(&document, "f"), (&nodes, "f"), (&nodes, "next.next.f")] {
        let back = Schema::from_json_schema(document).unwrap().to_json_schema();
        for document in [document, &back] {
            let of = |field: &str| codes(&service(document), &format!("{path}.{field}"));
            assert_eq!([of("x"), of("y")], [[""; 0]; 2], "{path} in {document}");
            assert_eq!(of("nope"), ["W0201"], "{path} in {document}");
        }
    }
}

/// The cases of the review of `7dde824` in the reader (roadmap 0.38 #34).
#[test]
fn open_branches_conditions_and_references_through_a_wrapper() {
    let node = json!({"type": "object", "properties": {
        "name": {"type": "string"},
        "a": {"type": "string"},
        "next": {"$ref": "#/$defs/node"}
    }});
    // A branch that may be anything leaves the value open, beside a `nullable` reference too.
    let nullable = json!({"$defs": {"node": node}, "anyOf": [
        {"$ref": "#/$defs/node", "nullable": true}, {}
    ]});
    let nested = json!({"$defs": {"node": node}, "anyOf": [
        {"anyOf": [{"$ref": "#/$defs/node"}, {"type": "null"}]}, {}
    ]});
    for open in [nullable, nested] {
        assert_eq!(codes(&service(&open), "typo"), [] as [&str; 0]);
        let back = Schema::from_json_schema(&open).unwrap().to_json_schema();
        assert_eq!(codes(&service(&back), "typo"), [] as [&str; 0], "{back}");
    }

    // `then` and `else` are one or the other.
    let conditional = json!({
        "type": "object",
        "properties": {"kind": {"type": "string"}},
        "if": {"properties": {"kind": {"const": "a"}}},
        "then": {"properties": {
            "code": {"const": "A"},
            "detail": {"type": "object", "required": ["x"], "properties": {"x": {"type": "string"}}}
        }},
        "else": {"properties": {
            "code": {"const": "B"},
            "detail": {"type": "object", "required": ["y"], "properties": {"y": {"type": "string"}}}
        }}
    });
    assert_eq!(codes(&service(&conditional), "code = 'B'"), [] as [&str; 0]);
    assert_eq!(codes(&service(&conditional), "code = 'C'"), ["W0206"]);
    let detail = Schema::from_json_schema(&conditional).unwrap();
    let detail = &detail.shape_at("detail").unwrap().fields;
    assert_eq!((detail["x"].required, detail["y"].required), (false, false));
    // So are the other fields of the branches of `anyOf`.
    let others = json!({"anyOf": [
        {"type": "object", "additionalProperties": {"type": "string"}},
        {"type": "object", "additionalProperties": true}
    ]});
    assert_eq!(codes(&service(&others), "foo = 1"), [] as [&str; 0]);
    // And the items of a branch and those `unevaluatedItems` gives.
    let unevaluated = json!({
        "allOf": [{"type": "array", "items": {"const": "A"}}],
        "unevaluatedItems": {"const": "B"}
    });
    assert_eq!(codes(&service(&unevaluated), "$[$ = 'B']"), [] as [&str; 0]);
    assert_eq!(codes(&service(&unevaluated), "$[$ = 'C']"), ["W0206"]);

    // The keywords beside a `$ref` to a `$ref` hold for the definition it leads to.
    let wrapped = json!({
        "$defs": {"node": node, "wrapper": {"$ref": "#/$defs/node"}},
        "type": "object",
        "properties": {
            "x": {"$ref": "#/$defs/wrapper", "properties": {"a": {"const": "only"}}},
            "y": {"$ref": "#/$defs/wrapper", "required": ["a"]}
        }
    });
    assert_eq!(codes(&service(&wrapped), "x.a = 'wrong'"), ["W0206"]);
    assert_eq!(codes(&service(&wrapped), "x.typo"), ["W0201"]);
    let back = Schema::from_json_schema(&wrapped).unwrap().to_json_schema();
    assert_eq!(codes(&service(&back), "x.a = 'wrong'"), ["W0206"]);
    let schema = Schema::from_json_schema(&wrapped).unwrap();
    assert!(schema.shape_at("y").unwrap().fields["a"].required);
    // A copy that leads back to the wrapper being copied, whose place keeps its own keywords.
    let back = json!({
        "$defs": {
            "node": {"type": "object", "properties": {
                "a": {"type": "string"},
                "next": {"$ref": "#/$defs/wrapper", "required": ["a"]}
            }},
            "wrapper": {"$ref": "#/$defs/node"}
        },
        "$ref": "#/$defs/wrapper",
        "minProperties": 1,
        "type": "object"
    });
    let schema = Schema::from_json_schema(&back).unwrap();
    assert!(!schema.root.fields["a"].required);
    for path in ["next", "next.next", "next.next.next"] {
        assert!(
            schema.shape_at(path).unwrap().fields["a"].required,
            "{path}"
        );
    }
    // A copy cut where it leads back, through a wrapper, to a schema being copied.
    let cycle = json!({
        "$defs": {
            "a": {"type": "object", "properties": {
                "child": {"$ref": "#/$defs/w", "properties": {"id": {"enum": ["ok"]}}}
            }},
            "b": {"$ref": "#/$defs/a", "required": ["id"]},
            "w": {"$ref": "#/$defs/b"}
        },
        "$ref": "#/$defs/b"
    });
    assert_eq!(codes(&service(&cycle), "child.id = 'bad'"), ["W0206"]);
    assert_eq!(codes(&service(&cycle), "child.child.id = 'bad'"), ["W0206"]);

    // The conditions beside a branch of `allOf` that only refers to a definition.
    let beside = |keywords: Value| {
        let mut head = json!({"allOf": [{"$ref": "#/$defs/node"}]});
        head.as_object_mut()
            .unwrap()
            .extend(keywords.as_object().unwrap().clone());
        json!({"$defs": {"node": node}, "type": "object", "properties": {"head": head}})
    };
    let conditional = beside(json!({
        "if": {"required": ["name"]},
        "then": {"properties": {"extra": {"type": "string"}}}
    }));
    assert_eq!(codes(&service(&conditional), "head.extra"), [] as [&str; 0]);
    assert_eq!(codes(&service(&conditional), "head.typo"), ["W0201"]);
    let dependent = beside(json!({
        "dependentSchemas": {"name": {"properties": {"extra": {"type": "string"}}}}
    }));
    assert_eq!(codes(&service(&dependent), "head.extra"), [] as [&str; 0]);
    assert_eq!(codes(&service(&dependent), "head.typo"), ["W0201"]);
    // The definition's fields are known still.
    assert_eq!(codes(&service(&conditional), "head.name"), [] as [&str; 0]);
    assert_eq!(codes(&service(&dependent), "head.next.typo"), ["W0201"]);

    // `unevaluatedItems` after a tuple that a branch leaves open: an item is at a position or
    // after them.
    let after = json!({
        "allOf": [{"type": "array", "prefixItems": [{"const": "A"}]}],
        "unevaluatedItems": {"const": "B"}
    });
    assert_eq!(
        codes(&service(&after), "$[$ = 'A' or $ = 'B']"),
        [] as [&str; 0]
    );
    assert_eq!(codes(&service(&after), "$[$ = 'C']"), ["W0206"]);
}
