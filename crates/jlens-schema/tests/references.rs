//! A JSON Schema whose `$ref`s lead to other documents, to an `$id` or to an `$anchor`; the
//! report of those that lead nowhere; and a load bounded by the size of its schema.

use jlens_core::Expression;
use jlens_schema::{LanguageService, LoadReport, Schema, SchemaLoader};
use proptest::prelude::*;
use serde_json::{Value, json};

fn codes(service: &LanguageService, text: &str) -> Vec<String> {
    service
        .diagnostics(text)
        .into_iter()
        .map(|d| d.code.to_string())
        .collect()
}

fn uses(service: &LanguageService, text: &str) -> Value {
    let reads = Expression::compile(text).unwrap().reads();
    serde_json::to_value(service.uses(&reads)).unwrap()
}

/// What began at `started` took less than `seconds`, as a debug build on an Apple M1 counts them.
/// A slower machine, or one busy with other tests, has as much longer as a fixed work takes on it
/// at that moment, as in `jlens-regress`'s tests: CI's Intel Macs take four times as long.
fn assert_quick(started: std::time::Instant, seconds: f64, what: &str) {
    /// The seconds the work below takes there.
    const PACE: f64 = 0.05;
    let elapsed = started.elapsed().as_secs_f64();
    if elapsed < seconds {
        return;
    }
    let started = std::time::Instant::now();
    let mut n = 1u32;
    for i in 0..8_000_000 {
        n = std::hint::black_box(n.rotate_left(5) ^ i);
    }
    let pace = started.elapsed().as_secs_f64() / PACE;
    assert!(
        elapsed < seconds * pace,
        "{what}: {elapsed:.2} s, on a machine {pace:.1} times as slow"
    );
}

fn order() -> Value {
    json!({
        "$id": "https://example.com/schemas/order.json",
        "type": "object",
        "properties": {
            "customer": {"$ref": "common.json#/$defs/person"},
            "billing": {"$ref": "/schemas/common.json#address"},
            "carrier": {"$ref": "https://carriers.example/carrier.json"},
            "items": {"type": "array", "items": {"$ref": "#/$defs/item"}}
        },
        "$defs": {
            "item": {
                "type": "object",
                "properties": {"sku": {"type": "string"}, "origin": {"$ref": "common.json#address"}}
            }
        }
    })
}

fn common() -> Value {
    json!({
        "$defs": {
            "person": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "address": {"$ref": "#/$defs/address"},
                    "manager": {"$ref": "#/$defs/person"}
                }
            },
            "address": {
                "$anchor": "address",
                "type": "object",
                "properties": {"city": {"type": "string"}, "country": {"$ref": "countries.json"}}
            }
        }
    })
}

#[test]
fn a_document_given_by_its_uri() {
    let (common, countries) = (common(), json!({"type": "string", "enum": ["BR", "PT"]}));
    let loader = SchemaLoader::new()
        .document("https://example.com/schemas/common.json", &common)
        .document("https://example.com/schemas/countries.json", &countries);
    let (schema, report) = loader.load(&order()).unwrap();
    // The carrier's document was not given: the rest is read.
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({"unresolved": [{
            "place": "#/properties/carrier",
            "reference": "https://carriers.example/carrier.json",
            "uri": "https://carriers.example/carrier.json",
            "document": "https://carriers.example/carrier.json"
        }]})
    );
    assert_eq!(
        report.documents(),
        ["https://carriers.example/carrier.json"]
    );
    let service = LanguageService::new(Some(schema.clone()));
    assert_eq!(codes(&service, "customer.address.city"), [] as [&str; 0]);
    assert_eq!(codes(&service, "customer.address.town"), ["W0201"]);
    assert_eq!(codes(&service, "billing.country = 'XX'"), ["W0206"]);
    assert_eq!(codes(&service, "items.origin.city"), [] as [&str; 0]);
    assert_eq!(codes(&service, "items.origin.town"), ["W0201"]);
    // A person refers to itself in its own document.
    assert_eq!(
        codes(&service, "customer.manager.manager.address.town"),
        ["W0201"]
    );
    // Nothing is known under the carrier, and nothing is warned.
    assert_eq!(codes(&service, "carrier.anything.at.all"), [] as [&str; 0]);
    assert_eq!(codes(&service, "carier"), ["W0201"]);
    assert_eq!(
        uses(&service, "carrier.name")["input"],
        json!({
            "$": {"types": ["object"]},
            "carrier": {"unknown": true, "required": false},
            "carrier.name": {"unknown": true, "whole": true}
        })
    );

    // With the document, the place is read, and the answer about it changes.
    let carrier = json!({"type": "object", "properties": {"name": {"type": "string"}}});
    let loader = loader.document("https://carriers.example/carrier.json", &carrier);
    let (whole, report) = loader.load(&order()).unwrap();
    assert!(report.is_empty());
    assert_eq!(report, LoadReport::default());
    let whole = LanguageService::new(Some(whole));
    assert_eq!(codes(&whole, "carrier.nane"), ["W0201"]);
    let reads = Expression::compile("carrier.name").unwrap().reads();
    let changes = serde_json::to_value(service.uses(&reads).changes(&whole.uses(&reads))).unwrap();
    assert_eq!(
        changes["input"]["changed"]["carrier.name"]["unknown"],
        json!({"old": true, "new": false})
    );
}

#[test]
fn documents_that_are_missing() {
    // Alone, the schema loads: what it has of its own is checked.
    let (schema, report) = SchemaLoader::new().load(&order()).unwrap();
    assert_eq!(schema, Schema::from_json_schema(&order()).unwrap());
    assert_eq!(
        report.documents(),
        [
            "https://example.com/schemas/common.json",
            "https://carriers.example/carrier.json"
        ]
    );
    let places: Vec<&str> = report.unresolved.iter().map(|u| u.place.as_str()).collect();
    assert_eq!(
        places,
        [
            "#/properties/customer",
            "#/properties/billing",
            "#/properties/carrier",
            "#/$defs/item/properties/origin"
        ]
    );
    let service = LanguageService::new(Some(schema));
    assert_eq!(codes(&service, "items.sku"), [] as [&str; 0]);
    assert_eq!(codes(&service, "items.skew"), ["W0201"]);
    assert_eq!(codes(&service, "items.origin.town"), [] as [&str; 0]);

    // A document that is there, without the place: no document to give.
    let common = common();
    let (schema, report) = SchemaLoader::new()
        .document("https://example.com/schemas/common.json", &common)
        .load_at(
            "https://example.com/schemas/other.json",
            &json!({
                "type": "object",
                "properties": {
                    "a": {"$ref": "common.json#/$defs/nobody"},
                    "b": {"$ref": "common.json#nowhere"},
                    "c": {"$ref": "#/$defs/missing"},
                    "d": {"type": "string"}
                }
            }),
        )
        .unwrap();
    assert_eq!(report.unresolved.len(), 3);
    assert!(report.documents().is_empty());
    assert_eq!(
        report.unresolved[2].place,
        "https://example.com/schemas/other.json#/properties/c"
    );
    assert_eq!(
        report.unresolved[2].uri,
        "https://example.com/schemas/other.json#/$defs/missing"
    );
    let service = LanguageService::new(Some(schema));
    assert_eq!(codes(&service, "a.x & b.y & c.z & d"), [] as [&str; 0]);
    assert_eq!(codes(&service, "e"), ["W0201"]);
}

/// A place that might have the fields of a schema that is missing gets no warning, whatever is
/// written beside the `$ref`.
#[test]
fn nothing_is_warned_beside_a_missing_reference() {
    let schema = Schema::from_json_schema(&json!({
        "type": "object",
        "properties": {
            "beside": {
                "$ref": "base.json",
                "type": "object",
                "properties": {"own": {"type": "string"}}
            },
            "all": {
                "allOf": [{"$ref": "base.json"}, {"properties": {"own": {"type": "string"}}}]
            },
            "any": {"anyOf": [{"$ref": "base.json"}, {"type": "null"}]},
            "list": {"type": "array", "items": {"$ref": "base.json"}},
            "known": {"type": "object", "properties": {"own": {"type": "string"}}}
        }
    }))
    .unwrap();
    let service = LanguageService::new(Some(schema));
    for place in ["beside", "all", "any", "list"] {
        assert_eq!(
            codes(&service, &format!("{place}.inherited")),
            [] as [&str; 0]
        );
    }
    assert_eq!(codes(&service, "known.inherited"), ["W0201"]);
    // What is known beside it is still completed.
    let text = "beside.";
    let labels: Vec<String> = service
        .complete(text, text.len())
        .items
        .into_iter()
        .filter(|i| i.kind == jlens_schema::CompletionKind::Field)
        .map(|i| i.label)
        .collect();
    assert_eq!(labels, ["own"]);
}

#[test]
fn ids_and_anchors() {
    // A document of several schemas, each with its own `$id`: a `$ref` is resolved against
    // the `$id` of the schema it is in, and a pointer starts at that schema.
    let bundle = json!({
        "$id": "https://example.com/root.json",
        "type": "object",
        "properties": {
            "a": {"$ref": "parts/a.json"},
            "b": {"$ref": "https://example.com/parts/b.json#/$defs/inner"},
            "c": {"$ref": "#here"},
            "d": {"$ref": "parts/a.json#local"},
            "old": {"$ref": "#legacy"}
        },
        "$defs": {
            "a": {
                "$id": "parts/a.json",
                "type": "object",
                "properties": {
                    "sibling": {"$ref": "b.json"},
                    "own": {"$ref": "#/$defs/leaf"},
                    "anchored": {"$ref": "#local"}
                },
                "$defs": {
                    "leaf": {"type": "object", "properties": {"leaf": {"type": "number"}}},
                    "other": {
                        "$anchor": "local",
                        "type": "object",
                        "properties": {"local": {"type": "boolean"}}
                    }
                }
            },
            "b": {
                "$id": "https://example.com/parts/b.json",
                "type": "object",
                "properties": {"b": {"type": "string"}},
                "$defs": {
                    "inner": {"type": "object", "properties": {"inner": {"type": "string"}}}
                }
            },
            "c": {
                "$anchor": "here",
                "type": "object",
                "properties": {"here": {"type": "string"}}
            },
            "old": {
                "$id": "#legacy",
                "type": "object",
                "properties": {"legacy": {"type": "string"}}
            }
        }
    });
    let (schema, report) = SchemaLoader::new().load(&bundle).unwrap();
    assert!(report.is_empty(), "{report:?}");
    for path in [
        "a.sibling.b",
        "a.own.leaf",
        "a.anchored.local",
        "b.inner",
        "c.here",
        "d.local",
        "old.legacy",
    ] {
        assert!(schema.shape_at(path).is_some(), "{path}");
    }
    assert!(schema.definitions.is_empty());
    // An anchor belongs to the schema it is in: the root has no `local`.
    let mut wrong = bundle.clone();
    wrong["properties"]["c"]["$ref"] = json!("#local");
    wrong["properties"]["e"] = json!({"$ref": "#/$defs/a/$defs/leaf"});
    wrong["$defs"]["a"]["properties"]["own"]["$ref"] = json!("#/$defs/a");
    let (schema, report) = SchemaLoader::new().load(&wrong).unwrap();
    let missing: Vec<&str> = report.unresolved.iter().map(|u| u.uri.as_str()).collect();
    assert_eq!(
        missing,
        [
            "https://example.com/parts/a.json#/$defs/a",
            "https://example.com/root.json#local"
        ]
    );
    assert!(schema.shape_at("e.leaf").is_some());

    // A document is known by its own `$id` as well as by the URI it was given with, and a
    // property named as a keyword is not one.
    let named = json!({
        "$id": "urn:example:named",
        "type": "object",
        "properties": {
            "$ref": {"type": "string"},
            "$id": {"type": "string"},
            "enum": {"$ref": "#/$defs/v"},
            "default": {"$ref": "#/$defs/v"}
        },
        "$defs": {"v": {"type": "object", "properties": {"v": {"type": "number"}}}}
    });
    let (schema, report) = SchemaLoader::new()
        .document("file:///schemas/named.json", &named)
        .load(&json!({
            "type": "object",
            "properties": {
                "one": {"$ref": "urn:example:named"},
                "two": {"$ref": "file:///schemas/named.json#/properties/enum"}
            }
        }))
        .unwrap();
    assert!(report.is_empty(), "{report:?}");
    for path in [
        "one.`$ref`",
        "one.`$id`",
        "one.enum.v",
        "one.default.v",
        "two.v",
    ] {
        assert!(schema.shape_at(path).is_some(), "{path}");
    }
}

#[test]
fn recursion_through_documents() {
    let node = json!({
        "type": "object",
        "properties": {
            "value": {"type": "number"},
            "children": {"type": "array", "items": {"$ref": "tree.json#/$defs/tree"}}
        }
    });
    let tree = json!({
        "$defs": {"tree": {"anyOf": [{"$ref": "node.json"}, {"type": "null"}]}},
        "type": "object",
        "properties": {"root": {"$ref": "#/$defs/tree"}, "again": {"$ref": "tree.json"}}
    });
    let (schema, report) = SchemaLoader::new()
        .document("node.json", &node)
        .load_at("tree.json", &tree)
        .unwrap();
    assert!(report.is_empty(), "{report:?}");
    let service = LanguageService::new(Some(schema.clone()));
    assert_eq!(
        codes(&service, "root.children.children.children.valu"),
        ["W0201"]
    );
    assert_eq!(
        codes(&service, "again.again.root.children.value"),
        [] as [&str; 0]
    );
    // Written back, it is one document that reads as the same schema.
    let written = schema.to_json_schema();
    assert_eq!(Schema::from_json_schema(&written).unwrap(), schema);
}

#[test]
fn what_is_missing_is_written_back_as_it_was() {
    let doc = json!({
        "type": "object",
        "properties": {
            "a": {"$ref": "other.json#/$defs/a"},
            "b": {"anyOf": [{"$ref": "other.json"}, {"$ref": "#/$defs/none"}, {"type": "null"}]}
        }
    });
    let (schema, report) = SchemaLoader::new().load(&doc).unwrap();
    let written = schema.to_json_schema();
    assert_eq!(
        written["properties"]["a"],
        json!({"$ref": "other.json#/$defs/a"})
    );
    let (again, same) = SchemaLoader::new().load(&written).unwrap();
    assert_eq!(again, schema);
    assert_eq!(same.documents(), report.documents());
    // Read again with the document, the place is known.
    let other =
        json!({"$defs": {"a": {"type": "object", "properties": {"x": {"type": "number"}}}}});
    let (known, _) = SchemaLoader::new()
        .document("other.json", &other)
        .load(&written)
        .unwrap();
    assert!(known.shape_at("a.x").is_some());
}

/// Definitions that each refer twice to the next: copied in place, level `n` is 2ⁿ shapes.
fn doubling(levels: usize) -> Value {
    let mut definitions = serde_json::Map::new();
    for level in 0..levels {
        let next = format!("#/$defs/d{}", level + 1);
        definitions.insert(
            format!("d{level}"),
            json!({"type": "object", "properties": {"l": {"$ref": next}, "r": {"$ref": next}}}),
        );
    }
    definitions.insert(
        format!("d{levels}"),
        json!({"type": "object", "properties": {"leaf": {"type": "string"}}}),
    );
    json!({"$ref": "#/$defs/d0", "$defs": definitions})
}

#[test]
fn a_load_bounded_by_the_size_of_its_schema() {
    // A few levels are copied in place, as always.
    let small = Schema::from_json_schema(&doubling(8)).unwrap();
    assert!(small.definitions.is_empty());
    assert!(small.shape_at("l.r.l.r.l.r.l.r.leaf").is_some());

    // Many are not: the targets that would be copied too often are kept once.
    for levels in [20, 30, 64, 400] {
        let schema = Schema::from_json_schema(&doubling(levels)).unwrap();
        assert!(!schema.definitions.is_empty(), "{levels}");
        assert!(schema.definitions.len() <= levels, "{levels}");
        let service = LanguageService::new(Some(schema.clone()));
        let down = "l.r.".repeat(levels / 2);
        assert_eq!(codes(&service, &format!("{down}leaf")), [] as [&str; 0]);
        assert_eq!(codes(&service, &format!("{down}leef")), ["W0201"]);
        assert_eq!(codes(&service, "l.r.leaf"), ["W0201"]);
        // Written back, it reads as a schema that answers the same.
        let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
        assert!(again.shape_at(&format!("{down}leaf")).is_some());
        // Read whole, each definition is listed once.
        let listed = uses(&service, "$string($)")["input"]
            .as_object()
            .unwrap()
            .len();
        assert!(listed < 200_000, "{levels}: {listed}");
    }
}

/// Three schemas whose shapes repeat a part at each level, without any `$ref`, `levels` deep:
/// a closed tuple, whose items are its positions again; patterns beside the other fields of a
/// branch of `allOf`, which they take as well; and a tuple that is one branch of `anyOf`, whose
/// positions take the items of another.
fn repeating(levels: usize) -> [Value; 3] {
    let leaf = json!({"type": "string"});
    let (mut tuple, mut patterns, mut either) = (leaf.clone(), leaf.clone(), leaf);
    for _ in 0..levels {
        tuple = json!({"type": "array", "prefixItems": [tuple], "items": false});
        let object = json!({"type": "object"});
        patterns = json!({
            "type": "object",
            "patternProperties": {"^a": object, "^b": object, "^c": object, "^d": object},
            "allOf": [{"additionalProperties": patterns}]
        });
        let text = json!({"type": "string"});
        either = json!({"anyOf": [
            {"type": "array", "prefixItems": [text, text, text, text, text]},
            {"type": "array", "items": either}
        ]});
    }
    [tuple, patterns, either]
}

#[test]
fn shapes_that_repeat_their_parts_within_the_budget() {
    // A few levels are read whole.
    let [tuple, patterns, either] = repeating(4);
    for document in [&tuple, &patterns, &either] {
        let (_, report) = SchemaLoader::new().load(document).unwrap();
        assert!(report.simplified.is_empty(), "{document}: {report:?}");
    }
    let tuple = Schema::from_json_schema(&tuple).unwrap();
    let service = LanguageService::new(Some(tuple));
    assert_eq!(codes(&service, "$[0][0][0][0] = 'a'"), [] as [&str; 0]);
    assert_eq!(codes(&service, "$[0][0][0][0] = 1"), ["W0210"]);

    // Many levels load in a moment: past the load's budget, the copies a schema repeats are
    // left out, which leaves their places unknown, and the report tells where.
    // (31 levels are 62 deep, below the reader's 64.)
    for levels in [25, 31] {
        for document in repeating(levels) {
            let started = std::time::Instant::now();
            let (schema, report) = SchemaLoader::new().load(&document).unwrap();
            // It takes 0.2 s in a debug build, but 2 on Windows when the recursion ends right
            // past the stack's guard, where each of its last calls opens a segment of the stack.
            assert_quick(started, 8.0, &format!("{levels} levels"));
            assert!(!report.simplified.is_empty(), "{levels}");
            assert!(!report.is_empty());
            // Written back, it reads again.
            Schema::from_json_schema(&schema.to_json_schema()).unwrap();
        }
    }
}

/// `n` fields of an object, of strings, each named after `of` and its number.
fn listed(of: usize, n: usize) -> Value {
    let field = |i| (format!("f{of}_{i}"), json!({"type": "string"}));
    Value::Object((0..n).map(field).collect())
}

/// `anyOf` of `n` objects that list four fields each and say `more` of the others.
fn objects(n: usize, more: impl Fn(usize) -> Value) -> Value {
    let branch = |b| {
        let mut branch = json!({"type": "object", "properties": listed(b, 4)});
        let more = more(b).as_object().unwrap().clone();
        branch.as_object_mut().unwrap().extend(more);
        branch
    };
    json!({"anyOf": (0..n).map(branch).collect::<Vec<_>>()})
}

/// `key` of `first`, then of `n` times `rest`.
fn beside(key: &str, first: Value, n: usize, rest: Value) -> Value {
    json!({key: std::iter::once(first).chain(vec![rest; n]).collect::<Vec<_>>()})
}

/// A tuple of `n` strings, to which more items may be added.
fn tuple(n: usize) -> Value {
    json!({"type": "array", "prefixItems": vec![json!({"type": "string"}); n], "maxItems": n + 1})
}

/// `key` of `n` objects with a pattern of their own beside their other fields.
fn patterns(key: &str, n: usize) -> Value {
    let branch = |i| {
        json!({
            "type": "object",
            "patternProperties": {format!("^x{i}-"): {"type": "string"}},
            "additionalProperties": {"type": "string"}
        })
    };
    json!({key: (0..n).map(branch).collect::<Vec<_>>()})
}

/// `n` schemas by name, `d0` and on, as `schema` gives each.
fn named(n: usize, schema: impl Fn(usize) -> Value) -> Value {
    Value::Object((0..n).map(|i| (format!("d{i}"), schema(i))).collect())
}

/// `n` definitions of an object that refers to itself, each read once.
fn recursive(n: usize) -> Value {
    let to = |i| json!({"$ref": format!("#/$defs/d{i}")});
    named(
        n,
        |i| json!({"type": "object", "properties": {"next": to(i)}}),
    )
}

/// A name, how many things the schema says side by side, whether it is read whole, and the
/// schema.
type SideBySide = (&'static str, usize, bool, fn(usize) -> Value);

/// Schemas that say many things side by side: branches that list fields, positions or patterns of
/// their own, the fields an object requires, and what holds for some of the values alone. Each has
/// as many as took over 10 s in a debug build before 0.40 #72, or was read whole where it is not
/// now, or the reverse. Those of conditions are of 0.41 #16, which reads them all.
const SIDE_BY_SIDE: &[SideBySide] = &[
    ("closed objects", 1500, true, |n| objects(n, |_| json!({}))),
    ("open objects", 600, true, |n| {
        objects(n, |_| json!({"additionalProperties": true}))
    }),
    ("open objects beside one", 600, true, |n| {
        let one = json!({"type": "object", "properties": listed(0, n)});
        beside("anyOf", one, n, json!({"type": "object"}))
    }),
    ("objects of one pattern", 1200, true, |n| {
        let more = json!({"patternProperties": {"^x-": {}}, "additionalProperties": false});
        objects(n, |_| more.clone())
    }),
    ("fields required of patterns", 600, true, |n| {
        // Long to compile, quick to match.
        let pattern = |i| format!("^(x|extension|vendor)_{i}(_[a-z]+)*$");
        let patterns = (0..n).map(|i| (pattern(i), json!({"type": "string"})));
        json!({
            "type": "object",
            "patternProperties": Value::Object(patterns.collect()),
            "required": (0..n).map(|i| format!("x_{i}")).collect::<Vec<_>>()
        })
    }),
    ("fields required and not listed", 20_000, true, |n| {
        let names = |of: &str| (0..n).map(|i| format!("{of}{i}")).collect::<Vec<_>>();
        json!({"type": "object", "required": names("a"), "anyOf": [
            {"required": names("b")}, {"required": names("b")}
        ]})
    }),
    ("fields required and listed", 60_000, true, |n| {
        let names = (0..n).map(|i| format!("f0_{i}")).collect::<Vec<_>>();
        json!({"type": "object", "properties": listed(0, n), "required": names})
    }),
    ("objects of other strings", 1000, false, |n| {
        objects(n, |_| json!({"additionalProperties": {"type": "string"}}))
    }),
    ("objects of a pattern each", 600, false, |n| {
        objects(
            n,
            |b| json!({"patternProperties": {format!("^x{b}-"): {}}, "additionalProperties": false}),
        )
    }),
    ("patterns", 2000, false, |n| patterns("anyOf", n)),
    ("patterns of `allOf`", 3600, false, |n| patterns("allOf", n)),
    ("arrays beside a tuple", 2400, false, |n| {
        let strings = json!({"type": "array", "items": {"type": "string"}});
        beside("anyOf", tuple(n), n, strings)
    }),
    ("items of `allOf` beside a tuple", 3000, false, |n| {
        beside("allOf", tuple(n), n, json!({"items": {"minLength": 1}}))
    }),
    ("conditions on a tuple", 2800, false, |n| {
        let mut document = tuple(n);
        document["dependentSchemas"] = named(n, |_| json!({"items": {"properties": {"a": {}}}}));
        document
    }),
    ("conditions on every field", 5000, false, |n| {
        let strings = |_| json!({"additionalProperties": {"type": "string"}});
        json!({
            "type": "object", "properties": listed(0, n), "dependentSchemas": named(n, strings)
        })
    }),
    ("conditions on what is left", 1500, false, |n| {
        let of_a_pattern =
            |i| json!({"patternProperties": {format!("^x{i}-"): {"type": "string"}}});
        json!({
            "type": "object", "properties": listed(0, n),
            "dependentSchemas": named(n, of_a_pattern), "unevaluatedProperties": false
        })
    }),
    ("conditions beside references", 2000, true, |n| {
        let to = |i| json!({"$ref": format!("#/$defs/d{i}")});
        json!({
            "$defs": recursive(n), "anyOf": (0..n).map(to).collect::<Vec<_>>(),
            "dependentSchemas": named(n, to)
        })
    }),
    ("conditions one in another", 100, true, |n| {
        let fields = |i: usize| listed(i, 20);
        (0..n).fold(json!({"properties": fields(n)}), |inside, i| {
            json!({"properties": fields(i), "if": {"required": ["kind"]}, "then": inside})
        })
    }),
];

/// The load of a schema takes a time in proportion to its size, whatever its branches list
/// side by side. Each was asked for every field that another lists, each of its patterns
/// compiled again for each, and the walks went on past the budget (0.40 #72).
#[test]
fn what_branches_list_side_by_side_loads_in_time() {
    for &(name, n, whole, document) in SIDE_BY_SIDE {
        let document = document(n);
        let started = std::time::Instant::now();
        let (_, report) = SchemaLoader::new().load(&document).unwrap();
        assert_quick(started, 8.0, name);
        assert_eq!(report.simplified.is_empty(), whole, "{name}: {report:?}");
    }
}

/// A name tested against a pattern counts in the budget by the steps it takes, few as they are:
/// these take hundreds each, and none enough to ask the interrupt of a match.
#[test]
fn slow_patterns_count_by_their_steps() {
    let document = |pattern: fn(usize) -> String| {
        objects(
            300,
            |b| json!({"patternProperties": {pattern(b): {}}, "additionalProperties": false}),
        )
    };
    for (pattern, whole) in [
        ((|b| format!("^\\w+-{b}$")) as fn(usize) -> String, true),
        (|b| format!("^(\\w+)+-{b}$"), false),
    ] {
        let (_, report) = SchemaLoader::new().load(&document(pattern)).unwrap();
        assert_eq!(report.simplified.is_empty(), whole, "{}", pattern(0));
    }
}

/// A field that an object requires is asked of its patterns until one settles it, as nothing is
/// known of a field whose name one may match: those after it do not count, however slow.
#[test]
fn required_fields_ask_no_pattern_past_the_one_that_settles_them() {
    let patterns = (0..300).map(|i| (format!("^(a+)+b{i}$"), json!({})));
    let document = json!({
        "type": "object",
        "patternProperties": Value::Object(patterns.collect()),
        "required": (0..300).map(|i| format!("{}{i}", "a".repeat(40))).collect::<Vec<_>>()
    });
    let (schema, report) = SchemaLoader::new().load(&document).unwrap();
    assert!(report.simplified.is_empty(), "{report:?}");
    assert_eq!(schema.root.fields.len(), 300);
}

/// A copy weighs the text it keeps, not one value: a leaf with 200 KiB of `description` and of
/// an extension's value, repeated 2¹¹ times by a DAG of `$ref`s or by nested closed tuples,
/// would take gigabytes (0.39 #48).
#[test]
fn copies_weigh_their_text() {
    let long = "x".repeat(100 * 1024);
    let leaf = json!({"type": "string", "description": long, "x-blob": long});
    let mut definitions = serde_json::Map::new();
    for level in 0..11 {
        let next = format!("#/$defs/d{}", level + 1);
        definitions.insert(
            format!("d{level}"),
            json!({"type": "object", "properties": {"a": {"$ref": next}, "b": {"$ref": next}}}),
        );
    }
    definitions.insert("d11".into(), leaf.clone());
    let dag = json!({"$ref": "#/$defs/d0", "$defs": definitions});
    let mut tuple = leaf;
    for _ in 0..11 {
        tuple = json!({"type": "array", "prefixItems": [tuple], "items": false});
    }
    for document in [dag, tuple] {
        let started = std::time::Instant::now();
        let (schema, report) = SchemaLoader::new().load(&document).unwrap();
        assert_quick(started, 2.0, "the load");
        // What the shapes hold stays of the order of the schema's own text.
        let written = serde_json::to_string(&schema.to_json_schema()).unwrap();
        assert!(written.len() < 64 * 1024 * 1024, "{}", written.len());
        assert!(!schema.definitions.is_empty() || !report.simplified.is_empty());
    }
}

/// So does all that it makes or looks at, whether or not a schema stands for it: a field that is
/// required and not listed is a field of its own, as is one whose schema is `true`, and an
/// application's keyword is kept with its name. Copied in a thousand places, each of these
/// definitions would make a million of them, or hold 100 MB of names (0.40 #75).
#[test]
fn copies_weigh_all_they_take() {
    let names = |of: &str| (0..1000).map(|i| format!("{of}{i}")).collect::<Vec<_>>();
    let each = |of: &str, value: Value| {
        let members = names(of).into_iter().map(|name| (name, value.clone()));
        Value::Object(members.collect())
    };
    let definitions = [
        json!({"type": "object", "required": names("r")}),
        json!({"type": "object", "allOf": [{"required": names("r")}]}),
        json!({"type": "object", "properties": {"a": {}}, "required": vec!["a"; 1000]}),
        json!({"type": "object", "properties": each("f", json!(true))}),
        json!({"type": "object", "patternProperties": each("^p", json!(true))}),
        json!({"type": "object", "dependentSchemas": each("d", json!(true))}),
        each("x-", json!("")),
        json!({"type": "string", format!("x-{}", "k".repeat(100_000)): true}),
    ];
    for definition in definitions {
        let load = |places: usize| {
            let place = |i| (format!("p{i}"), json!({"$ref": "#/$defs/d"}));
            let places = Value::Object((0..places).map(place).collect());
            let document = json!({"$defs": {"d": definition}, "properties": places});
            Schema::from_json_schema(&document).unwrap()
        };
        // In a few places it is copied, as always; in many it is read once.
        let few = load(20);
        assert!(few.definitions.is_empty());
        let many = load(1000);
        assert_eq!(many.definitions.len(), 1);
        assert_eq!(many.definitions["d"], few.root.fields["p0"].shape);
    }
}

/// `n` fields, `p0` and on, each as `field` gives it.
fn each(n: usize, field: impl Fn(usize) -> Value) -> Value {
    Value::Object((0..n).map(|i| (format!("p{i}"), field(i))).collect())
}

/// What a schema writes once and many of its places need is not made for each: the URI of a
/// long `$id`, of which these would take 200 MB and more. What must have it weighs in the load's
/// budget, and past that says less, while each place is read, or unknown, as before (0.40 #77).
#[test]
fn places_under_a_long_id() {
    let id = format!("https://example.com/{}/s.json", "k".repeat(100_000));
    let under = |field: &dyn Fn(usize) -> Value| {
        json!({
            "$id": id,
            "$defs": {"d": {"$anchor": "a", "type": "object", "properties": {"x": {}}}},
            "type": "object",
            "properties": each(2000, field)
        })
    };
    let load = |document: &Value| {
        let started = std::time::Instant::now();
        let (schema, report) = SchemaLoader::new().load(document).unwrap();
        assert_quick(started, 5.0, "the load");
        (LanguageService::new(Some(schema)), report)
    };
    let none = [] as [&str; 0];

    // Those that are there, by a pointer and by an anchor.
    let there = ["#/$defs/d", "#a"];
    let (service, report) = load(&under(&|i| json!({"$ref": there[i % 2]})));
    assert!(report.is_empty());
    for place in ["p0", "p1", "p1998", "p1999"] {
        assert_eq!(codes(&service, &format!("{place}.x")), none);
        assert_eq!(codes(&service, &format!("{place}.y")), ["W0201"]);
    }

    // Those that are not: each is told, and unknown whatever is beside it.
    let own = json!({"type": "object", "properties": {"own": {}}});
    let missing = |i: usize| json!({"allOf": [{"$ref": format!("#/no{i}")}, own]});
    let (service, report) = load(&under(&missing));
    assert_eq!(report.unresolved.len(), 2000);
    for (i, unresolved) in report.unresolved.iter().enumerate() {
        assert_eq!(unresolved.place, format!("#/properties/p{i}/allOf/0"));
        assert_eq!(unresolved.reference, format!("#/no{i}"));
        assert_eq!(unresolved.document, None);
        let uri = &unresolved.uri;
        let end = format!("/s.json#/no{i}");
        assert!(uri.starts_with("https://example.com/kk") && uri.ends_with(&end));
        assert!(uri.len() <= 256 && uri.contains('…') || *uri == format!("{id}#/no{i}"));
    }
    // The names of the places in the schema count in the same budget, and come first.
    let whole = report.unresolved.iter().filter(|u| u.uri.len() > 256);
    assert!(whole.count() < 1000);
    for place in ["p0", "p1000", "p1999"] {
        assert_eq!(codes(&service, &format!("{place}.any.more")), none);
    }

    // Documents that no one gave: past the budget one is told as its `$ref` is written.
    let documents = |i: usize| json!({"allOf": [{"$ref": format!("a{i}.json")}, own]});
    let (service, report) = load(&under(&documents));
    assert_eq!(report.unresolved.len(), 2000);
    let whole = |i: usize| id.replace("s.json", &format!("a{i}.json"));
    let mut named = 0;
    for (i, unresolved) in report.unresolved.iter().enumerate() {
        assert_eq!(unresolved.reference, format!("a{i}.json"));
        assert!(unresolved.uri.ends_with(&unresolved.reference));
        if unresolved.document.as_ref() == Some(&whole(i)) {
            assert_eq!(unresolved.uri, whole(i));
            named += 1;
        }
    }
    assert!(named < 1000, "{named}");
    for place in ["p0", "p1000", "p1999"] {
        assert_eq!(codes(&service, &format!("{place}.any.more")), none);
    }

    // Schemas with an `$id` of their own: past the budget, what is under one is unknown, and told.
    let ids = |i: usize| {
        json!({
            "$id": format!("x{i}.json"),
            "$defs": {"d": {"type": "object", "properties": {"x": {}}}},
            "$ref": "#/$defs/d"
        })
    };
    let (service, report) = load(&under(&ids));
    let told: Vec<&str> = report.unresolved.iter().map(|u| &*u.place).collect();
    assert!((1000..2000).contains(&told.len()), "{}", told.len());
    for i in (0..2000).step_by(20) {
        let known = !told.contains(&&*format!("#/properties/p{i}"));
        let warned: &[&str] = if known { &["W0201"] } else { &[] };
        assert_eq!(codes(&service, &format!("p{i}.x")), none);
        assert_eq!(codes(&service, &format!("p{i}.y")), warned);
    }
}

/// A URI as long as a real one gets, a kilobyte say of folders whose names are escaped, is whole
/// everywhere.
#[test]
fn a_long_uri_within_the_budget_is_whole() {
    let id = format!("file:///{}/s.json", "%E6%97%A5".repeat(120));
    let document = json!({"$id": id, "type": "object", "properties": each(100, |i| {
        let missing = ["#/none", "other.json#/x"][i % 2];
        json!({"$ref": format!("{missing}{i}")})
    })});
    let (schema, report) = SchemaLoader::new().load(&document).unwrap();
    let other = id.replace("s.json", "other.json");
    assert_eq!(report.documents(), [&other]);
    for (i, unresolved) in report.unresolved.iter().enumerate() {
        let (uri, document) = match i % 2 {
            0 => (format!("{id}#/none{i}"), None),
            _ => (format!("{other}#/x{i}"), Some(other.clone())),
        };
        assert_eq!((&unresolved.uri, &unresolved.document), (&uri, &document));
        assert_eq!(schema.root.fields[&format!("p{i}")].shape.references, [uri]);
    }
    let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    assert_eq!(again, schema);
}

/// The places a report names are made only once each is found, however many others are around it
/// under the same names, and past the budget keep their two ends.
#[test]
fn places_under_a_long_name() {
    let long = "k".repeat(100_000);
    let point = json!({"prefixItems": [{"type": "number"}]});
    let document = json!({"properties": {
        "first": point,
        long.clone(): {"properties": each(2000, |_| point.clone())}
    }});
    let (_, report) = SchemaLoader::new().load(&document).unwrap();
    assert_eq!(report.open_tuples.len(), 2001);
    assert_eq!(report.open_tuples[0].place, "#/properties/first");
    let around = format!("#/properties/{long}/properties");
    assert_eq!(report.open_tuples[1].place, format!("{around}/p0"));
    let last = &report.open_tuples[2000].place;
    assert!(last.starts_with("#/properties/kk") && last.ends_with("kk/properties/p1999"));
    assert!(last.contains('…') && last.len() <= 256, "{last}");
    let whole = report.open_tuples.iter().filter(|t| t.place.len() > 256);
    assert!((1..1000).contains(&whole.count()));
}

/// A definition's name is in every place that refers to it: a long one is cut, and those of many
/// definitions that would have the same one are told apart by a number, not by as many quotes, nor
/// by one more each time that what is written back is read.
#[test]
fn names_of_definitions_are_short() {
    let none = [] as [&str; 0];
    let written_back = |schema: &Schema| {
        assert!(schema.definitions.keys().all(|name| name.len() <= 256));
        let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
        assert!(again == *schema);
    };
    // Two whose names have the same ends.
    let long = |middle: &str| format!("{}{middle}{}", "k".repeat(50_000), "k".repeat(50_000));
    let list = |field: &str, anchor: &str| {
        json!({"$anchor": anchor, "type": "object", "properties": {
            "next": {"$ref": format!("#{anchor}")},
            field: {}
        }})
    };
    let document = json!({
        "$defs": {long("a"): list("x", "a"), long("b"): list("y", "b")},
        "type": "object",
        "properties": {
            "a": {"$ref": format!("#/$defs/{}", long("a"))},
            "b": {"$ref": format!("#/$defs/{}", long("b"))},
            "places": {"type": "object", "properties": each(2000, |i| {
                let anchor = ["#a", "#b"][i % 2];
                json!({"$ref": anchor})
            })}
        }
    });
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_eq!(schema.definitions.len(), 2);
    written_back(&schema);
    let service = LanguageService::new(Some(schema));
    for (place, has, not) in [
        ("a", "x", "y"),
        ("b", "y", "x"),
        ("places.p1998", "x", "y"),
        ("places.p1999", "y", "x"),
    ] {
        assert_eq!(codes(&service, &format!("{place}.next.next.{has}")), none);
        assert_eq!(
            codes(&service, &format!("{place}.next.next.{not}")),
            ["W0201"]
        );
    }

    // As many as there are schemas with an `$id`, each of which leads back to itself as `#`.
    let document = json!({"type": "object", "properties": each(5000, |i| {
        json!({"$id": format!("u{i}"), "type": "object", "properties": {
            "next": {"$ref": "#"},
            format!("x{i}"): {}
        }})
    })});
    let started = std::time::Instant::now();
    let schema = Schema::from_json_schema(&document).unwrap();
    assert_quick(started, 5.0, "the load");
    assert_eq!(schema.definitions.len(), 5000);
    written_back(&schema);
    let service = LanguageService::new(Some(schema));
    assert_eq!(codes(&service, "p7.next.next.x7"), none);
    assert_eq!(codes(&service, "p7.next.next.x8"), ["W0201"]);
    assert_eq!(codes(&service, "p4999.next.next.x4999"), none);

    // Two that only refer to each other: a load gives one of them another name.
    let mut document = json!({
        "$ref": "#/$defs/a",
        "minItems": 1,
        "$defs": {"a": {"$ref": "#/$defs/b"}, "b": {"$ref": "#/$defs/a"}}
    });
    for _ in 0..20 {
        let schema = Schema::from_json_schema(&document).unwrap();
        let names: Vec<&String> = schema.definitions.keys().collect();
        assert_eq!(names.len(), 2);
        assert!(names.iter().all(|name| name.len() <= 3), "{names:?}");
        document = schema.to_json_schema();
    }
}

/// A `$ref` whose base is not known, as it is under a keyword that holds no schemas, leaves its
/// place unknown too: what is beside it does not say all there is.
#[test]
fn a_ref_of_no_known_base_leaves_its_place_unknown() {
    let document = json!({
        "type": "object",
        "properties": {"a": {"allOf": [
            {"$ref": "#/examples/0"},
            {"type": "object", "properties": {"own": {"type": "string"}}}
        ]}},
        "examples": [{"$ref": "other.json"}]
    });
    let (schema, report) = SchemaLoader::new().load(&document).unwrap();
    assert_eq!(report.unresolved.len(), 1);
    assert_eq!(report.unresolved[0].place, "#/examples/0");
    let service = LanguageService::new(Some(schema.clone()));
    assert_eq!(codes(&service, "a.other"), [] as [&str; 0]);
    let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
    assert_eq!(again, schema);
}

/// A target inside another, each read by one `$ref` alone, doubles as well.
#[test]
fn targets_inside_each_other() {
    let mut doc = json!({"type": "object", "properties": {"leaf": {"type": "string"}}});
    for depth in (0..40).rev() {
        let inside = format!("#{}", "/properties/in".repeat(depth + 1));
        doc = json!({
            "type": "object",
            "properties": {"in": doc, "ref": {"$ref": inside}}
        });
    }
    let schema = Schema::from_json_schema(&doc).unwrap();
    let path = "ref.in.".repeat(20);
    assert!(schema.shape_at(&format!("{path}leaf")).is_some());
    assert!(schema.shape_at(&format!("{path}loaf")).is_none());
}

/// The shapes of `schema`, those of its definitions included.
fn shapes(schema: &Schema) -> usize {
    let mut count = 0;
    let mut pending = vec![&schema.root];
    pending.extend(schema.definitions.values());
    while let Some(shape) = pending.pop() {
        count += 1;
        pending.extend(shape.fields.values().map(|field| &field.shape));
        pending.extend(shape.items.as_deref());
        pending.extend(&shape.prefix_items);
        if let Some(other) = &shape.other_fields {
            pending.extend(other.patterns.iter().map(|(_, pattern)| pattern));
            pending.extend(other.rest.as_deref());
        }
    }
    count
}

/// The target of a `$ref` with a keyword beside it is a definition once the budget has no room for
/// a copy, and its reading is in the budget too: the `$ref`s under it were all copied in place, so
/// that 2 KB of definitions that double, reached by one such `$ref`, made two million shapes
/// (0.40 #79).
#[test]
fn a_definition_beside_a_keyword_is_in_the_budget() {
    for levels in [8, 17, 40, 400] {
        let mut document = doubling(levels);
        document["required"] = json!(["l"]);
        let schema = Schema::from_json_schema(&document).unwrap();
        assert_eq!(schema.definitions.is_empty(), levels == 8, "{levels}");
        let shapes = shapes(&schema);
        assert!(shapes < 105_000, "{levels}: {shapes}");
        let service = LanguageService::new(Some(schema));
        let down = "l.r.".repeat(levels / 2) + if levels % 2 == 0 { "" } else { "l." };
        assert_eq!(codes(&service, &format!("{down}leaf")), [] as [&str; 0]);
        assert_eq!(codes(&service, &format!("{down}leef")), ["W0201"]);
    }
}

/// Past the budget a target inside others is read once, however many are around it: each of them
/// was a definition, and read again all that is inside. 60 around an object of 30,000 fields,
/// 800 KB of schema, held over two gigabytes (0.40 #79).
#[test]
fn targets_inside_each_other_are_read_once() {
    const DEEP: usize = 40;
    type Around = (&'static str, fn(Value) -> Value, &'static str);
    let around: [Around; 4] = [
        (
            "/properties/in",
            |inside| json!({"properties": {"in": inside}}),
            ".in",
        ),
        ("/items", |inside| json!({"items": inside}), "[0]"),
        ("/allOf/0", |inside| json!({"allOf": [inside]}), ""),
        (
            "/additionalProperties",
            |inside| json!({"additionalProperties": inside}),
            ".any",
        ),
    ];
    for (pointer, wrap, step) in around {
        for beside in [None, Some(json!(["f0"]))] {
            let mut target = json!({"type": "object", "properties": listed(0, 4000)});
            for _ in 0..DEEP {
                target = wrap(target);
            }
            let place = |depth: usize| {
                let mut place = json!({"$ref": format!("#/$defs/d{}", pointer.repeat(depth))});
                if let Some(names) = &beside {
                    place["required"] = names.clone();
                }
                (format!("p{depth}"), place)
            };
            let document = json!({
                "$defs": {"d": target},
                "properties": Value::Object((0..=DEEP).map(place).collect())
            });
            let schema = Schema::from_json_schema(&document).unwrap();
            // The object alone is a definition, and those around it are copied.
            assert_eq!(schema.definitions.len(), 1, "{pointer}");
            let shapes = shapes(&schema);
            assert!(shapes < 20_000, "{pointer}: {shapes}");
            if beside.is_some() {
                // Within the budget it is copied beside the keyword, which then holds for it.
                let copy = &schema.root.fields[&format!("p{DEEP}")].shape;
                assert!(copy.fields["f0"].required, "{pointer}");
            }
            let service = LanguageService::new(Some(schema));
            for depth in [0, DEEP / 2, DEEP] {
                let path = format!("p{depth}{}", step.repeat(DEEP - depth));
                assert_eq!(
                    codes(&service, &format!("{path}.f0_9")),
                    [] as [&str; 0],
                    "{path}"
                );
                assert_eq!(
                    codes(&service, &format!("{path}.f9_0")),
                    ["W0201"],
                    "{path}"
                );
            }
        }
    }
}

/// A place with a keyword beside its `$ref` asks whether its target is being copied, and asked it of
/// every target on the way, where one only refers to another: 20,000 places and as many targets in
/// a chain, 1.6 MB of schema, took 17 s (0.40 #79).
#[test]
fn a_chain_of_references_is_not_walked_for_each_place() {
    const MANY: usize = 20_000;
    let place = |target: &str| json!({"$ref": format!("#/$defs/{target}"), "required": ["a"]});
    let places = |target: &str| {
        (0..MANY)
            .map(|i| (format!("p{i}"), place(target)))
            .collect::<serde_json::Map<_, _>>()
    };
    let next = |i: usize| {
        (
            format!("c{i}"),
            json!({"$ref": format!("#/$defs/c{}", i + 1)}),
        )
    };
    let mut chain: serde_json::Map<_, _> = (0..MANY).map(next).collect();
    chain.insert(format!("c{MANY}"), json!({"properties": {"a": {}}}));
    let chain = json!({"$defs": chain, "properties": places("c0")});
    // Two that lead to each other, among others.
    let mut others: serde_json::Map<_, _> =
        (0..MANY).map(|i| (format!("t{i}"), json!({}))).collect();
    others.insert("a".into(), json!({"$ref": "#/$defs/b"}));
    others.insert("b".into(), json!({"$ref": "#/$defs/a"}));
    let mut two = places("a");
    two.extend((0..MANY).map(|i| (format!("q{i}"), json!({"$ref": format!("#/$defs/t{i}")}))));
    let two = json!({"$defs": others, "properties": two});
    for (document, unknown) in [(chain, false), (two, true)] {
        let started = std::time::Instant::now();
        let schema = Schema::from_json_schema(&document).unwrap();
        assert_quick(started, 8.0, "the load");
        for path in ["p0", "p19999"] {
            assert_eq!(
                schema.shape_at(&format!("{path}.a")).is_none(),
                unknown,
                "{path}"
            );
        }
    }
}

/// Two documents whose places refer to each other at random, by pointer, `$id` and anchor.
fn documents() -> impl Strategy<Value = (Value, Value)> {
    let target = prop::sample::select(vec![
        "#",
        "#/$defs/a",
        "#b",
        "b.json",
        "other.json",
        "other.json#/$defs/x",
        "other.json#y",
        "main.json#/$defs/a/properties/p",
        "urn:example:inner",
        "urn:example:inner#/properties/i",
        "missing.json#/a",
        "#/$defs/missing",
        "other.json#missing",
        "%zz#%FF",
    ]);
    let place = (target, 0..7u8).prop_map(|(target, form)| match form {
        0 => json!({"$ref": target}),
        1 => json!({"$ref": target, "type": "object", "properties": {"own": {"type": "string"}}}),
        2 => json!({"anyOf": [{"$ref": target}, {"type": "null"}]}),
        3 => json!({"type": "array", "items": {"$ref": target}}),
        // Tuples that say nothing of the items after them, beside a `$ref` and alone.
        4 => json!({"$ref": target, "prefixItems": [{"$ref": target}, {"type": "string"}]}),
        5 => json!({"type": "array", "items": [{"$ref": target}]}),
        _ => json!({"type": "string", "enum": ["a", "b"]}),
    });
    prop::collection::vec(place, 10).prop_map(|p| {
        let main = json!({
            "type": "object",
            "properties": {"p": p[0], "q": p[1], "r": p[2]},
            "$defs": {
                "a": {"type": "object", "properties": {"p": p[3], "q": p[4]}},
                "b": {"$anchor": "b", "$id": "b.json", "properties": {"x": p[5]}},
                "inner": {"$id": "urn:example:inner", "properties": {"i": p[6]}}
            }
        });
        let other = json!({
            "type": "object",
            "properties": {"x": p[7]},
            "$defs": {"x": p[8], "y": {"$anchor": "y", "properties": {"y": p[9]}}}
        });
        (main, other)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    /// Whatever refers to whatever, the load ends, reports only what leads nowhere, and the
    /// service answers.
    #[test]
    fn references_between_documents_never_hang(
        (main, other) in documents(),
        steps in prop::collection::vec(
            prop::sample::select(vec!["p", "q", "r", "x", "y", "i", "own", "*", "**", "nope"]),
            1..10,
        ),
    ) {
        let text = steps.join(".");
        let loader = SchemaLoader::new().document("other.json", &other);
        for loader in [loader, SchemaLoader::new()] {
            let Ok((schema, report)) = loader.load_at("main.json", &main) else {
                continue;
            };
            for unresolved in &report.unresolved {
                prop_assert!(unresolved.place.contains("#/"), "{:?}", unresolved);
            }
            // An open tuple is told at the place of a schema that has one.
            for tuple in &report.open_tuples {
                let (uri, pointer) = tuple.place.split_once('#').unwrap();
                let document = if uri == "main.json" { &main } else { &other };
                let schema = document.pointer(pointer);
                let is_tuple = |s: &Value| {
                    s.get("prefixItems").is_some() || s.get("items").is_some_and(Value::is_array)
                };
                prop_assert!(schema.is_some_and(is_tuple), "{:?}", tuple);
            }
            let service = LanguageService::new(Some(schema.clone()));
            for d in service.diagnostics(&text) {
                prop_assert!(d.span.end <= text.len());
            }
            service.complete(&format!("{text}."), text.len() + 1);
            let reads = Expression::compile(&text).unwrap().reads();
            for (path, used) in service.uses(&reads).input.iter().flatten() {
                // The path of a position is read by no one.
                let read = path.contains(|c: char| c.is_ascii_digit())
                    || schema.shape_at(path).is_some();
                prop_assert!(used.unknown || read, "{}", path);
            }
            // Written back, it reads as the same schema once more.
            let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
            let twice = Schema::from_json_schema(&again.to_json_schema()).unwrap();
            prop_assert_eq!(&twice, &again);
        }
    }
}

#[test]
fn a_load_asks_for_the_documents_it_misses_and_for_theirs() {
    let main = json!({"properties": {"a": {"$ref": "a.json"}, "gone": {"$ref": "gone.json"}}});
    let mut asked = Vec::new();
    let (schema, report) = SchemaLoader::new()
        .load_asking("https://example.com/s/main.json", &main, |uri, relative| {
            asked.push(uri.to_owned());
            Ok(match relative {
                Some("a.json") => Some(json!({"properties": {"b": {"$ref": "sub/b.json"}}})),
                Some("sub/b.json") => Some(json!({
                    "properties": {
                        "back": {"$ref": "../a.json"},
                        "gone": {"$ref": "../gone.json"},
                        "n": {"type": "number"}
                    }
                })),
                _ => None,
            })
        })
        .unwrap();
    // Each document once, though two places name `gone.json` and two loads miss it.
    assert_eq!(
        asked,
        [
            "https://example.com/s/a.json",
            "https://example.com/s/gone.json",
            "https://example.com/s/sub/b.json"
        ]
    );
    assert_eq!(report.documents(), ["https://example.com/s/gone.json"]);
    let service = LanguageService::new(Some(schema));
    let codes = |text: &str| -> Vec<String> {
        service
            .diagnostics(text)
            .into_iter()
            .map(|d| d.code)
            .collect()
    };
    assert_eq!(codes("a.b.back.b.m"), ["W0201"]);
    assert!(codes("a.b.back.b.n").is_empty());
    assert!(codes("a.b.gone.anything").is_empty());
}

/// A `$ref` written as an absolute path names a place of the file system, not a file beside
/// the schema: its document is asked for without a path (roadmap 0.39 #50). Under an `https:`
/// `$id`, the same `$ref` is a place beside the schema's URI.
#[test]
fn a_file_named_by_an_absolute_path_is_not_beside_the_schema() {
    let main = json!({"properties": {
        "a": {"$ref": "/etc/a.json"},
        "b": {"$ref": "file:///etc/b.json"},
        "c": {"$ref": "/etc/c.json"},
        "c2": {"$ref": "../../etc/c.json"},
        "d": {"$ref": "d.json"}
    }});
    let ask = |base: &str, schema: &serde_json::Value| {
        let mut asked = Vec::new();
        SchemaLoader::new()
            .load_asking(base, schema, |uri, relative| {
                asked.push((uri.to_owned(), relative.map(str::to_owned)));
                Ok(None)
            })
            .unwrap();
        asked.sort();
        asked
    };
    let relative = |p: &str| Some(p.to_owned());
    assert_eq!(
        ask("file:///work/s/main.json", &main),
        [
            ("file:///etc/a.json".to_owned(), None),
            ("file:///etc/b.json".to_owned(), None),
            // A relative `$ref` leads there too.
            (
                "file:///etc/c.json".to_owned(),
                relative("../../etc/c.json")
            ),
            ("file:///work/s/d.json".to_owned(), relative("d.json")),
        ]
    );
    let under_id = json!({"$id": "https://example.com/s/main.json", "$ref": "/s/common.json"});
    assert_eq!(
        ask("file:///work/s/main.json", &under_id),
        [(
            "https://example.com/s/common.json".to_owned(),
            relative("common.json")
        )]
    );
}

/// A relative `$ref` resolved against an `$id` written as an absolute path names a place of
/// the file system, as the same `$ref` written absolute does (roadmap 0.40 #36): its document
/// is asked for without a path. Relative `$id`s keep the path, and the document's own `$id` is
/// the base of the paths; a document given for a path counts its own `$id` too.
#[test]
fn a_ref_under_an_absolute_id_is_not_beside_the_schema() {
    let ask = |schema: &serde_json::Value, given: &[(&str, serde_json::Value)]| {
        let mut asked = Vec::new();
        SchemaLoader::new()
            .load_asking("file:///work/s/main.json", schema, |uri, relative| {
                asked.push((uri.to_owned(), relative.map(str::to_owned)));
                Ok(given
                    .iter()
                    .find(|(path, _)| Some(*path) == relative)
                    .map(|(_, document)| document.clone()))
            })
            .unwrap();
        asked.sort();
        asked
    };
    let relative = |p: &str| Some(p.to_owned());
    let main = json!({"properties": {
        "a": {"$id": "file:///outside/anchor.json", "$ref": "secret.json"},
        "b": {"$id": "/elsewhere/anchor.json", "properties": {"c": {"$ref": "other.json"}}},
        "d": {"$id": "sub/anchor.json", "$ref": "kept.json"},
        "e": {"$id": "file:///outside/x.json", "properties": {
            "f": {"$id": "y/z.json", "$ref": "deeper.json"}
        }}
    }});
    assert_eq!(
        ask(&main, &[]),
        [
            ("file:///elsewhere/other.json".to_owned(), None),
            ("file:///outside/secret.json".to_owned(), None),
            ("file:///outside/y/deeper.json".to_owned(), None),
            (
                "file:///work/s/sub/kept.json".to_owned(),
                relative("sub/kept.json")
            ),
        ]
    );
    // The document's own `$id`, even absolute, is the base of the paths.
    let own = json!({"$id": "file:///elsewhere/main.json", "$ref": "beside.json"});
    assert_eq!(
        ask(&own, &[]),
        [(
            "file:///elsewhere/beside.json".to_owned(),
            relative("beside.json")
        )]
    );
    // A document given for a path: its own `$id` is one more on the way.
    let main = json!({"properties": {"a": {"$ref": "common.json"}}});
    let common = json!({"$id": "file:///outside/common.json", "$ref": "secret.json"});
    assert_eq!(
        ask(&main, &[("common.json", common)]),
        [
            ("file:///outside/secret.json".to_owned(), None),
            (
                "file:///work/s/common.json".to_owned(),
                relative("common.json")
            ),
        ]
    );
}

#[test]
fn a_load_that_asks_fails_with_the_answer_s_error_and_stops_asking() {
    let main = json!({"$ref": "a.json"});
    let failed = SchemaLoader::new().load_asking("", &main, |_, _| Err("unreadable".into()));
    assert_eq!(failed.unwrap_err(), "unreadable");

    // More documents than a load asks for: it ends, and reports those it did not ask for.
    let branches: Vec<_> = (0..300)
        .map(|i| json!({"$ref": format!("d{i}.json")}))
        .collect();
    let mut asked = 0;
    let (_, report) = SchemaLoader::new()
        .load_asking("", &json!({"anyOf": branches}), |_, _| {
            asked += 1;
            Ok(Some(json!({"type": "string"})))
        })
        .unwrap();
    assert_eq!(asked, 256);
    assert_eq!(report.documents().len(), 44);
}

/// The documents a load asks for are each read once, and the schema once, whatever their number
/// (0.40 #61): reading them all again for each answer took this one minutes.
#[test]
fn a_long_chain_of_documents_is_read_once() {
    let mut properties: serde_json::Map<String, Value> = (0..20_000)
        .map(|i| (format!("p{i}"), json!({"type": "string"})))
        .collect();
    properties.insert("first".into(), json!({"$ref": "d0.json"}));
    let main = json!({"type": "object", "properties": properties});
    // Each refers twice to the next: copied in place, they would be 2^250.
    let mut asked = Vec::new();
    let started = std::time::Instant::now();
    let (schema, report) = SchemaLoader::new()
        .load_asking("file:///work/main.json", &main, |uri, relative| {
            asked.push(uri.to_owned());
            let next = format!("d{}.json", asked.len());
            assert_eq!(
                relative,
                Some(format!("d{}.json", asked.len() - 1).as_str())
            );
            Ok(Some(match asked.len() {
                250 => json!({"properties": {"n": {"type": "number"}}}),
                _ => json!({"properties": {"a": {"$ref": next}, "b": {"$ref": next}}}),
            }))
        })
        .unwrap();
    assert_quick(started, 10.0, "the load");
    assert_eq!(asked.len(), 250);
    assert!(report.is_empty(), "{report:?}");
    let service = LanguageService::new(Some(schema));
    let path = format!("first.{}", "a.b.a.".repeat(83));
    assert!(service.diagnostics(&format!("{path}n")).is_empty());
    assert_eq!(service.diagnostics(&format!("{path}m"))[0].code, "W0201");
}

/// What a load does not read is not asked for: the keywords another takes the place of, and
/// the schemas nothing leads to.
#[test]
fn a_load_asks_for_no_document_it_would_not_read() {
    let to = |name: &str| json!({"$ref": format!("{name}.json")});
    let main = json!({
        "properties": {
            "list": {"items": to("read1"), "additionalItems": to("no1"), "unevaluatedItems": to("no2")},
            "tuple": {"prefixItems": [to("read2")], "items": to("read3"), "additionalItems": to("no3")},
            "old": {"items": [to("read4")], "additionalItems": to("read5")},
            "some": {"contains": to("no4"), "unevaluatedItems": to("no5")},
            "object": {"additionalProperties": true, "unevaluatedProperties": to("no6")},
            "branch": {"then": to("no7"), "not": to("no8"), "enum": [to("no9")]},
            "scope": {"$dynamicRef": "#x", "$ref": "no10.json", "properties": {"a": to("no11")}}
        },
        "$defs": {"unused": to("no12"), "used": to("read6")},
        "anyOf": [{"$ref": "#/$defs/used"}]
    });
    let mut asked = Vec::new();
    let load = SchemaLoader::new().load_asking("", &main, |uri, _| {
        asked.push(uri.trim_end_matches(".json").to_owned());
        Ok(None)
    });
    load.unwrap();
    asked.sort();
    assert_eq!(
        asked,
        ["read1", "read2", "read3", "read4", "read5", "read6"]
    );
}

/// A document given later may hold a schema that another was missing for: one with the URI of
/// a document no one gave, or an `$anchor` of a document that has none.
#[test]
fn a_document_given_later_answers_for_another() {
    let main = json!({"properties": {
        "a": {"$ref": "gone.json#/properties/x"},
        "b": {"$ref": "#later"},
        "c": {"$ref": "bundle.json"}
    }});
    let bundle = json!({"$defs": {
        "gone": {"$id": "gone.json", "properties": {"x": {"$ref": "last.json"}}},
        "more": {"$id": "main.json", "$defs": {"l": {"$anchor": "later", "$ref": "other.json"}}}
    }});
    let mut asked = Vec::new();
    let (schema, report) = SchemaLoader::new()
        .load_asking("https://example.com/main.json", &main, |uri, relative| {
            asked.push(uri.rsplit('/').next().unwrap_or_default().to_owned());
            Ok(match relative {
                Some("bundle.json") => Some(bundle.clone()),
                Some("last.json" | "other.json") => {
                    Some(json!({"properties": {"n": {"type": "number"}}}))
                }
                _ => None,
            })
        })
        .unwrap();
    // The last two are asked for together, in no order that is promised.
    asked[2..].sort();
    assert_eq!(
        asked,
        ["gone.json", "bundle.json", "last.json", "other.json"]
    );
    assert!(report.is_empty(), "{report:?}");
    let service = LanguageService::new(Some(schema));
    assert!(service.diagnostics("[a.n, b.n]").is_empty());
    assert_eq!(service.diagnostics("[a.m, b.m]").len(), 2);
}
