//! The native memory a schema's load takes (0.40 #72, #75): a test binary of its own, since the
//! allocator's peak is the process's and no other test's may count in it.
//!
//! A branch of `anyOf` may have the fields that another lists, and gives each a shape. Every
//! branch gave one to every field, even where nothing is known of it: a schema of 128 KB, of 400
//! objects with ten fields each, held 1.6 million shapes, over a gigabyte.
//!
//! The `$ref`s of a schema read again what they lead to, within the load's budget. It was 16 times
//! the schema, with no end: one of 1.4 MB held two million shapes. And a field weighed nothing in
//! it where no schema stands for it, one that is required and not listed or whose schema is `true`:
//! 34 KB of them held a gigabyte.

use jlens_capi::exports::jlens_native_memory_peak;
use jlens_schema::{Schema, SchemaLoader};
use serde_json::{Map, Value, json};

const MIB: u64 = 1024 * 1024;

/// The most the process may hold. The schemas below are 34 to 140 KB, and each load takes 20 MiB
/// or less; with the documents and what mimalloc keeps, which counts 32 MiB at a time on Windows,
/// the process holds 100.
const BOUND: u64 = 256 * MIB;

/// The most it may hold for a schema of 1.4 MB, whose `$ref`s read again half a million values, the
/// most they may: with as many as its own, 650,000 shapes of 580 bytes each. The process holds
/// 480 MiB on Windows and 512 on Linux and macOS.
const LARGE_BOUND: u64 = 768 * MIB;

/// An object of `n` members, the name and the value of each given by `member`.
fn members(n: usize, member: impl Fn(usize) -> (String, Value)) -> Value {
    Value::Object((0..n).map(member).collect::<Map<_, _>>())
}

/// `n` fields of an object, of strings.
fn fields(of: usize, n: usize) -> Value {
    members(n, |i| (format!("f{of}_{i}"), json!({"type": "string"})))
}

/// `anyOf` of 400 objects that list ten fields each, and say `others` of the rest.
fn objects(others: &Value) -> Value {
    let branch = |b| {
        let mut branch = json!({"type": "object", "properties": fields(b, 10)});
        (branch.as_object_mut().unwrap()).extend(others.as_object().unwrap().clone());
        branch
    };
    json!({"anyOf": (0..400).map(branch).collect::<Vec<_>>()})
}

/// Loads `schema`, and checks that the process has held no more than `bound`.
fn load_within(bound: u64, schema: &Value) -> Schema {
    let text = schema.to_string();
    let (loaded, _) = SchemaLoader::new().load(schema).unwrap();
    let peak = jlens_native_memory_peak();
    assert!(
        peak <= bound,
        "{} MiB for {} KB: {}...",
        peak / MIB,
        text.len() / 1024,
        &text[..200]
    );
    loaded
}

/// The peak never goes down, so the schemas come in the order of their bounds.
#[test]
fn a_load_takes_memory_in_proportion_to_its_schema() {
    let mut schemas = vec![
        // Nothing is known of the other fields.
        objects(&json!({"additionalProperties": true})),
        objects(&json!({"patternProperties": {"": {}}, "additionalProperties": false})),
        // Something is, which the budget of the load has room for, up to a point.
        objects(&json!({"additionalProperties": {"type": "string"}})),
        objects(&json!({"additionalProperties": {"description": "any"}})),
        objects(&json!({"patternProperties": {"^f": {"type": "string"}}})),
    ];
    // One object lists every field, and the others none.
    let mut branches = vec![json!({"type": "object"}); 2000];
    branches.push(json!({"type": "object", "properties": fields(0, 2000)}));
    schemas.push(json!({"anyOf": branches}));
    // A thousand places of an object of a thousand fields that no schema stands for, required and
    // not listed, or listed as `true`, or as many patterns.
    let names: Vec<String> = (0..1000).map(|i| format!("r{i}")).collect();
    let nothing = members(1000, |i| (format!("n{i}"), json!(true)));
    for definition in [
        json!({"type": "object", "required": names}),
        json!({"type": "object", "properties": nothing}),
        json!({"type": "object", "patternProperties": nothing}),
    ] {
        schemas.push(json!({
            "$defs": {"d": definition},
            "properties": members(1000, |i| (format!("p{i}"), json!({"$ref": "#/$defs/d"})))
        }));
    }
    for schema in &schemas {
        load_within(BOUND, schema);
    }

    // Places with a keyword beside their `$ref`, where a definition that leads back to itself is
    // copied while the budget lasts: a hundred fields for each, three million in all.
    let mut definition = json!({"type": "object", "properties": fields(0, 100)});
    definition["properties"]["f0_0"] = json!({"$ref": "#/$defs/d"});
    let place = json!({"$ref": "#/$defs/d", "required": ["f0_1"]});
    let large = json!({
        "$defs": {"d": definition},
        "properties": members(30_000, |i| (format!("p{i}"), place.clone()))
    });
    let schema = load_within(LARGE_BOUND, &large);
    // The first places have the copy, and the last refer to the definition.
    let place = |i: usize| &schema.root.fields[&format!("p{i}")].shape;
    assert_eq!(place(0).fields.len(), 100);
    assert_eq!(place(29_999).references, ["d"]);
}
