//! The native memory a schema's load takes (0.40 #72): a test binary of its own, since the
//! allocator's peak is the process's and no other test's may count in it.
//!
//! A branch of `anyOf` may have the fields that another lists, and gives each a shape. Every
//! branch gave one to every field, even where nothing is known of it: a schema of 128 KB, of 400
//! objects with ten fields each, held 1.6 million shapes, over a gigabyte.

use jlens_capi::exports::jlens_native_memory_peak;
use jlens_schema::SchemaLoader;
use serde_json::{Map, Value, json};

const MIB: u64 = 1024 * 1024;

/// The most the process may hold. The schemas below are 90 to 140 KB, and each load takes 20 MiB
/// or less; with the documents and what mimalloc keeps, which counts 32 MiB at a time on Windows,
/// the process holds 100.
const BOUND: u64 = 256 * MIB;

/// `n` fields of an object, of strings.
fn fields(of: usize, n: usize) -> Value {
    let field = |i| (format!("f{of}_{i}"), json!({"type": "string"}));
    Value::Object((0..n).map(field).collect::<Map<_, _>>())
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

#[test]
fn a_union_takes_memory_in_proportion_to_its_size() {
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

    for schema in schemas {
        let text = schema.to_string();
        let (loaded, _) = SchemaLoader::new().load(&schema).unwrap();
        let peak = jlens_native_memory_peak();
        drop(loaded);
        assert!(
            peak <= BOUND,
            "{} MiB for {} KB: {}...",
            peak / MIB,
            text.len() / 1024,
            &text[..200]
        );
    }
}
