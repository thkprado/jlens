//! The items of a tuple (`prefixItems`, or `items` as an array until draft-07) read by a
//! literal index: `point[1]` has the type of its position ([`Shape::prefix_items`]).
//!
//! [`Shape::prefix_items`]: jlens_schema::Shape::prefix_items

use std::collections::BTreeMap;

use jlens_schema::{CompletionKind, JsonType, LanguageService, Override, Schema, SchemaLoader};
use serde_json::{Value, json};

/// A point of two numbers that any item may follow (draft-07), an entry closed to its two
/// items, lines whose first item is a string and the rest numbers, rows that are tuples, and a
/// grid of arrays of cells that each have a pair.
fn document() -> Value {
    let pair = json!({"type": "array", "prefixItems": [{"type": "string"}, {"type": "number"}]});
    json!({
        "type": "object",
        "required": ["point", "entry", "lines", "rows", "grid"],
        "properties": {
            "point": {"type": "array", "items": [{"type": "number"}, {"type": "number"}]},
            "entry": {
                "type": "array",
                "prefixItems": [
                    {"type": "string"},
                    {
                        "type": "object",
                        "required": ["id"],
                        "properties": {
                            "id": {"type": "integer"},
                            "status": {"enum": ["open", "closed"]}
                        },
                        "additionalProperties": false
                    }
                ],
                "items": false
            },
            "lines": {
                "type": "array",
                "prefixItems": [{"type": "string"}],
                "items": {"type": "number"}
            },
            "rows": {"type": "array", "items": pair},
            "grid": {
                "type": "array",
                "items": {
                    "type": "array",
                    "items": {"type": "object", "properties": {"pair": pair}}
                }
            }
        }
    })
}

fn service() -> LanguageService {
    LanguageService::new(Some(Schema::from_json_schema(&document()).unwrap()))
}

fn codes(service: &LanguageService, text: &str) -> Vec<String> {
    service
        .diagnostics(text)
        .into_iter()
        .map(|d| d.code.to_string())
        .collect()
}

fn result(service: &LanguageService, text: &str) -> Option<Vec<JsonType>> {
    service.result_type(text).types
}

#[test]
fn a_literal_index_has_the_type_of_its_position() {
    let service = service();
    let number = Some(vec![JsonType::Number]);
    let string = Some(vec![JsonType::String]);
    // An open tuple: its items are not known, its positions are.
    assert_eq!(result(&service, "point"), Some(vec![JsonType::Array]));
    assert_eq!(result(&service, "point[1]"), number);
    assert_eq!(codes(&service, r#"point[1] > "a""#), ["W0208"]);
    assert!(codes(&service, "point[0] + point[1]").is_empty());
    // A closed one, and one with a schema for the rest.
    assert_eq!(result(&service, "entry[0]"), string);
    assert_eq!(result(&service, "entry[1]"), Some(vec![JsonType::Object]));
    assert_eq!(codes(&service, "entry[0] + 1"), ["W0209"]);
    assert_eq!(result(&service, "lines[0]"), string);
    assert_eq!(codes(&service, "lines[0] > 1"), ["W0208"]);
    // The context of an expression, a variable and a block are read the same way.
    assert_eq!(result(&service, "$.point[0]"), number);
    assert_eq!(result(&service, "($p := point; $p[1])"), number);
    assert_eq!(result(&service, "(entry)[0]"), string);
    // The body of a step over the entry is evaluated against each of its items.
    let body = service.clone().with_context_path("entry");
    assert_eq!(
        result(&body, "$[0]"),
        Some(vec![JsonType::String, JsonType::Object])
    );
    // That of a step over the rows, against each row, as inside `rows.( … )`: only a second
    // `[]` goes over its items.
    for path in ["rows", "rows[]"] {
        let row = service.clone().with_context_path(path);
        assert_eq!(result(&row, "$"), Some(vec![JsonType::Array]), "{path}");
        assert_eq!(result(&row, "$[0]"), string, "{path}");
        assert_eq!(codes(&row, "$[0] + 1"), ["W0209"], "{path}");
        assert!(codes(&row, "$[1] + 1").is_empty(), "{path}");
    }
    assert_eq!(codes(&service, "rows.($[0] + 1)"), ["W0209"]);
    // Any item may follow the two of a row: an item of one is unknown.
    let item = service.clone().with_context_path("rows[][]");
    assert_eq!(result(&item, "$"), None);
}

#[test]
fn other_indexes_have_the_type_of_every_item() {
    let service = service();
    // Past the tuple, from the end, and computed: any item of an open tuple is unknown.
    for text in [
        r#"point[2] > "a""#,
        r#"point[-1] > "a""#,
        r#"point[$i] > "a""#,
        r#"point[1.5] > "a""#,
        r#"point[$ > 1][0] > "a""#,
    ] {
        assert!(
            codes(&service, text).is_empty(),
            "{text}: {:?}",
            codes(&service, text)
        );
    }
    assert_eq!(result(&service, "point[2]"), None);
    // A filter after the index keeps the item or not.
    assert_eq!(codes(&service, r#"point[1][true] > "a""#), ["W0208"]);
    // The items after the first of `lines` are numbers, which the type of every item has
    // beside the string of the first.
    let either = Some(vec![JsonType::Number, JsonType::String]);
    assert_eq!(result(&service, "lines[1]"), either);
    assert_eq!(result(&service, "lines[-1]"), either);
    assert!(codes(&service, "lines[1] > 1").is_empty());
    assert_eq!(
        result(&service, "entry[-1]"),
        Some(vec![JsonType::String, JsonType::Object])
    );
}

#[test]
fn an_index_after_an_index_reads_the_item() {
    let service = service();
    // The second row, then its second item.
    assert_eq!(result(&service, "rows[1][1]"), Some(vec![JsonType::Number]));
    assert_eq!(codes(&service, r#"rows[0][1] > "a""#), ["W0208"]);
    assert_eq!(codes(&service, "rows[0][0] + 1"), ["W0209"]);
    assert!(codes(&service, "rows[0][1] + 1").is_empty());
    assert_eq!(
        result(&service, "($r := rows; $r[0][0])"),
        Some(vec![JsonType::String])
    );
    // A step over the rows reads every item of every row.
    assert_eq!(result(&service, "rows[1]"), Some(vec![JsonType::Array]));
    assert_eq!(result(&service, "rows[0]"), Some(vec![JsonType::Array]));
    // A cell of the grid is inside two arrays: `pair` is read of every cell of a row, and
    // the index is one into the items of them all.
    assert!(codes(&service, r#"grid.pair[1] > "a""#).is_empty());
    assert!(codes(&service, "grid.pair[0] > 1").is_empty());
}

/// A predicate after a computed index reads the item the index selects where the index is a
/// number, the same for every item, as after a literal one (jsonata-js#861, in 2.3.0), and
/// the sequence it keeps otherwise: an index the typing cannot tell is either.
#[test]
fn an_index_after_a_computed_index_reads_the_item_it_selects() {
    let shape = |schema: Value| Some(Schema::from_json_schema(&schema).unwrap().root);
    let numbers = json!({"type": "array", "items": {"type": "number"}});
    let schema = json!({
        "type": "object",
        "required": ["rows"],
        "properties": {"rows": {"type": "array", "items": numbers}}
    });
    let service = LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()))
        .with_variable("arr", shape(json!({"type": "array", "items": numbers})))
        .with_variable("k", shape(json!({"type": "integer"})))
        .with_variable("i", None);
    let number = Some(vec![JsonType::Number]);
    let row = Some(vec![JsonType::Array]);
    let either = Some(vec![JsonType::Number, JsonType::Array]);
    // `$k` is a number: a row, then an item of it.
    assert_eq!(result(&service, "$arr[$k][0]"), number);
    assert_eq!(result(&service, "rows[$k][0]"), number);
    assert_eq!(result(&service, "rows[$k + 1][0]"), number);
    assert!(codes(&service, "rows[$k][0] + 1").is_empty());
    assert_eq!(codes(&service, r#"rows[$k][0] > "a""#), ["W0208"]);
    // A test keeps rows, and the index takes the first of them.
    assert_eq!(result(&service, "rows[$[0] > 1][0]"), row);
    assert_eq!(result(&service, "rows[true][0]"), row);
    // `$i` may be anything: a row, or an item of one.
    assert_eq!(result(&service, "rows[$i][0]"), either);
    assert_eq!(result(&service, "$arr[$i][0]"), either);
}

/// `[]` before a filter outside a path keeps what the filter gives an array, as jsonata-js
/// does: `1[][0]` is `[1]`, and an index that selects an array gives that array. Without a
/// filter, `1[]` is `1`; `1[][0] + 1` fails with `T2001`, as `[1] + 1` does.
#[test]
fn a_kept_array_before_a_filter_outside_a_path_is_an_array() {
    let service = service();
    let array = Some(vec![JsonType::Array]);
    for text in [
        "1[][0]",
        r#""a"[][0]"#,
        "1[][0][0]",
        "(1)[][0]",
        "[1, 2][][$ > 1]",
        "(grid)[][0]",
        "(point)[][0]",
    ] {
        assert_eq!(result(&service, text), array, "{text}");
    }
    assert_eq!(result(&service, "1[]"), Some(vec![JsonType::Integer]));
    assert_eq!(result(&service, "1[0]"), Some(vec![JsonType::Integer]));
    assert_eq!(codes(&service, "1[][0] + 1"), codes(&service, "[1] + 1"));
    assert_eq!(codes(&service, "1[][0] + 1"), ["W0215"]);
    assert!(codes(&service, "1[0] + 1").is_empty());
}

#[test]
fn completion_and_hover_follow_the_position() {
    let service = service();
    let labels = |text: &str| -> Vec<String> {
        let completions = service.complete(text, text.len());
        (completions.items.into_iter())
            .filter(|i| i.kind == CompletionKind::Field)
            .map(|i| i.label)
            .collect()
    };
    assert_eq!(labels("entry[1]."), ["id", "status"]);
    assert_eq!(labels("entry[1][id > 1]."), ["id", "status"]);
    // The first item is a string, which has no field.
    assert!(labels("entry[0].").is_empty());
    assert_eq!(codes(&service, "entry[1].nme"), ["W0201"]);
    assert!(codes(&service, "entry[1].id + 1").is_empty());
    // The values of a field of the position.
    let text = "entry[1].status = ";
    let values: Vec<String> = (service.complete(text, text.len()).items.into_iter())
        .filter(|i| i.kind == CompletionKind::Value)
        .map(|i| i.label)
        .collect();
    assert_eq!(values, ["\"open\"", "\"closed\""]);
    assert_eq!(codes(&service, r#"entry[1].status = "done""#), ["W0206"]);
    let text = "entry[1].status";
    let hover = service.hover(text, text.len() - 2).unwrap();
    assert!(
        hover.contents.starts_with("`status`: "),
        "{}",
        hover.contents
    );
    let hover = service.hover("entry[1].id", 10).unwrap();
    assert!(
        hover.contents.starts_with("`id`: integer"),
        "{}",
        hover.contents
    );
}

#[test]
fn positions_of_branches_and_references() {
    let load =
        |document: Value| LanguageService::new(Some(Schema::from_json_schema(&document).unwrap()));
    let pair = |first: &str, second: &str| json!({"type": "array", "prefixItems": [{"type": first}, {"type": second}]});
    // One branch or another: a position has the type of either.
    let service = load(json!({"properties": {"p": {"anyOf": [
        pair("number", "string"), pair("number", "boolean")
    ]}}}));
    assert_eq!(result(&service, "p[0]"), Some(vec![JsonType::Number]));
    assert_eq!(
        result(&service, "p[1]"),
        Some(vec![JsonType::Boolean, JsonType::String])
    );
    // A branch that is an array of anything tells no position; one of numbers tells them all.
    let service = load(json!({"properties": {
        "p": {"anyOf": [pair("number", "string"), {"type": "array"}]},
        "q": {"anyOf": [pair("number", "string"), {"type": "array", "items": {"type": "number"}}]}
    }}));
    assert_eq!(result(&service, "p[0]"), None);
    assert_eq!(result(&service, "q[0]"), Some(vec![JsonType::Number]));
    assert_eq!(
        result(&service, "q[1]"),
        Some(vec![JsonType::Number, JsonType::String])
    );
    // A tuple by reference, recursive too, and one that every branch of `allOf` describes.
    let service = load(json!({
        "properties": {
            "p": {"$ref": "#/$defs/pair"},
            "tree": {"$ref": "#/$defs/tree"},
            "both": {"allOf": [pair("number", "string"), {"minItems": 2}]}
        },
        "$defs": {
            "pair": pair("string", "number"),
            "tree": {"type": "array", "prefixItems": [
                {"type": "string"},
                {"type": "array", "items": {"$ref": "#/$defs/tree"}}
            ]}
        }
    }));
    assert_eq!(result(&service, "p[1]"), Some(vec![JsonType::Number]));
    assert_eq!(result(&service, "tree[0]"), Some(vec![JsonType::String]));
    assert_eq!(
        result(&service, "tree[1][0][0]"),
        Some(vec![JsonType::String])
    );
    assert_eq!(result(&service, "both[1]"), Some(vec![JsonType::String]));
}

#[test]
fn a_closed_tuple_stays_closed() {
    let schema = Schema::from_json_schema(&document()).unwrap();
    // `items: false` keeps the array to its tuple; a tuple with a rest has no such bound.
    assert_eq!(schema.shape_at("entry").unwrap().max_items, Some(2));
    assert_eq!(schema.shape_at("lines").unwrap().max_items, None);
    assert_eq!(schema.shape_at("point").unwrap().max_items, None);
    // Written back as it was, and so read back the same.
    let exported = schema.to_json_schema();
    let entry = &exported["properties"]["entry"];
    assert_eq!(entry["items"], json!(false));
    assert_eq!(entry.get("maxItems"), None);
    assert_eq!(Schema::from_json_schema(&exported).unwrap(), schema);

    // Draft-07's `additionalItems: false`, and `maxItems`, at a tuple or not.
    let at = |document: Value| Schema::from_json_schema(&document).unwrap().root.max_items;
    let pair = json!([{"type": "string"}, {"type": "number"}]);
    assert_eq!(
        at(json!({"type": "array", "items": pair, "additionalItems": false})),
        Some(2)
    );
    assert_eq!(
        at(
            json!({"type": "array", "prefixItems": pair, "items": {"type": "number"}, "maxItems": 3})
        ),
        Some(3)
    );
    assert_eq!(
        at(json!({"type": "array", "prefixItems": pair, "maxItems": 1})),
        Some(1)
    );
    assert_eq!(
        at(json!({"type": "array", "items": {"type": "number"}, "maxItems": 5})),
        Some(5)
    );
    // Every branch of `allOf` holds: the fewest; one branch of `anyOf` or another: the most.
    assert_eq!(
        at(json!({"allOf": [{"type": "array", "maxItems": 4}, {"maxItems": 2}]})),
        Some(2)
    );
    assert_eq!(
        at(json!({"anyOf": [{"type": "array", "maxItems": 4}, {"type": "array", "maxItems": 2}]})),
        Some(4)
    );
    assert_eq!(
        at(json!({"anyOf": [{"type": "array", "maxItems": 4}, {"type": "array"}]})),
        None
    );
    // A bound past the tuple is written as it is, beside the items.
    let schema = Schema::from_json_schema(&json!({
        "type": "array", "prefixItems": pair, "items": {"type": "number"}, "maxItems": 3
    }))
    .unwrap();
    let exported = schema.to_json_schema();
    assert_eq!(exported["maxItems"], 3);
    assert_eq!(Schema::from_json_schema(&exported).unwrap(), schema);
}

#[test]
fn positions_survive_a_round_trip_and_take_overrides() {
    let mut schema = Schema::from_json_schema(&document()).unwrap();
    let exported = schema.to_json_schema();
    assert_eq!(
        exported["properties"]["point"],
        json!({"type": "array", "prefixItems": [{"type": "number"}, {"type": "number"}]})
    );
    assert_eq!(
        exported["properties"]["lines"]["items"]["type"],
        json!(["number", "string"])
    );
    assert_eq!(Schema::from_json_schema(&exported).unwrap(), schema);
    // The serialized form names them as JSON Schema does. Any item may follow these, and some of
    // the items are what the positions tell.
    let shape = serde_json::to_value(schema.shape_at("point").unwrap()).unwrap();
    assert_eq!(shape["prefixItems"][1]["types"], json!(["number"]));
    assert_eq!(
        shape["items"],
        json!({"types": [], "someValues": [{"types": ["number"]}]})
    );
    // An override of the items of a tuple is one of each position it leads to, too.
    let overrides: BTreeMap<String, Override> = serde_json::from_value(json!({
        "entry[].status": {"enum": ["open", "closed", "held"]},
        "entry[].note": {"type": "string"},
        "rows[][]": {"description": "A cell"}
    }))
    .unwrap();
    assert!(schema.apply_overrides(&overrides).is_empty());
    let entry = schema.shape_at("entry").unwrap();
    // The first item is a string: it has no `status` to override, and gets the new field.
    assert!(!entry.prefix_items[0].fields.contains_key("status"));
    assert!(entry.prefix_items[0].fields.contains_key("note"));
    assert_eq!(
        entry.prefix_items[1].fields["status"]
            .shape
            .enumeration
            .as_ref()
            .map(Vec::len),
        Some(3)
    );
    let row = schema.shape_at("rows[]").unwrap();
    assert_eq!(row.prefix_items[1].description.as_deref(), Some("A cell"));
    let service = LanguageService::new(Some(schema));
    assert!(codes(&service, r#"entry[1].status = "held""#).is_empty());
    assert!(codes(&service, "entry[1].note & entry.note").is_empty());
}

#[test]
fn a_closed_tuple_simplified_by_the_load_is_written_within_a_budget() {
    // Each position's other fields are a large definition: the load merges the positions into
    // the items within its budget of copies, then leaves the items unknown. Writing it back
    // compared the positions merged again with no budget, quadratic in them (200: 4.5 s).
    let big: serde_json::Map<String, Value> = (0..80)
        .map(|i| (format!("f{i}"), json!({"type": "string"})))
        .collect();
    let positions: Vec<Value> = (0..200)
        .map(|i| {
            json!({
                "properties": {format!("k{i}"): {"type": "null"}},
                "additionalProperties": {"$ref": "#/$defs/big"}
            })
        })
        .collect();
    let document = json!({
        "$defs": {"big": {"type": "object", "properties": big}},
        "type": "array",
        "prefixItems": positions,
        "items": false
    });
    let started = std::time::Instant::now();
    let (schema, report) = SchemaLoader::new().load(&document).unwrap();
    let load = started.elapsed();
    assert!(!report.simplified.is_empty());
    // The export copies within a budget of the schema's size, as the load does: about twice as
    // long here, where the copies of `big` make the schema larger than the document (20 times
    // in debug, 30 in release, before).
    let started = std::time::Instant::now();
    let exported = schema.to_json_schema();
    let elapsed = started.elapsed();
    assert!(elapsed < load * 6, "{elapsed:?} to write, {load:?} to load");
    // The tuple is still closed when read back.
    let back = Schema::from_json_schema(&exported).unwrap();
    assert_eq!(back.root.max_items, Some(200));
    assert_eq!(back.root.prefix_items.len(), 200);
}
