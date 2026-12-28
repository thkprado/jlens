//! The program `cargo xtask ab --mode schema` builds for each revision it compares, against that
//! revision's `jlens-schema`. It is also a module of xtask's tests, so that it keeps compiling
//! against the current API and its schemas keep the forms below.
//!
//! Usage: `probe <sample ms> [case]...`. It loads the schemas that it writes (those named, or
//! all of them) with `SchemaLoader::load_asking`, as `jlens check --schema` and the language
//! server load theirs, and prints, for each, its name, a tab and the fastest time of one load in
//! nanoseconds, over five samples of about `sample ms` each. The time counts the drop of what the
//! load answers, and not the copies of the documents that it is given.
//!
//! Real schemas are large and have licenses of their own, so the program writes three, each of a
//! form that a measure of 0.40 or a review of it found slow:
//!
//! - thousands of definitions that lead back to one another, as in FHIR's schema: each is read
//!   once and kept, so that what a load does besides, for each schema, weighs the most there
//!   (0.40 #61, #81);
//! - branches that list many fields, as in the schemas of events: what each branch says of the
//!   fields that only the others list is part of its shape (0.40 #72);
//! - a hundred documents that the load asks for, those of one folder leading to the next one's.
//!   Nothing leads back, so each is read again in the place of every `$ref` to it.

use std::collections::BTreeMap;
use std::env;
use std::hint::black_box;
use std::process::exit;
use std::time::{Duration, Instant};

use jlens_schema::{Schema, SchemaLoader};
use serde_json::{Map, Value, json};

const SAMPLES: usize = 5;
const WARM_UP: Duration = Duration::from_millis(20);

/// Where the schemas are, which gives their documents a path from them.
const FOLDER: &str = "https://example.com/schemas/";

/// A schema to load, and the documents that its `$ref`s lead to, by their paths from it.
struct Case {
    name: &'static str,
    schema: Value,
    documents: BTreeMap<String, Value>,
}

pub fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some((sample, wanted)) = args.split_first() else {
        eprintln!("usage: probe <sample ms> [case]...");
        exit(2);
    };
    let sample = Duration::from_millis(sample.parse().unwrap_or_else(|_| fail("bad sample")));
    for case in cases() {
        if wanted.is_empty() || wanted.iter().any(|name| name == case.name) {
            println!("{}\t{}", case.name, fastest(&case, sample));
        }
    }
}

fn cases() -> [Case; 3] {
    let case = |name, schema, documents| Case {
        name,
        schema,
        documents,
    };
    [
        case("2,000 definitions", definitions(2_000), BTreeMap::new()),
        case("300 branches", branches(300, 30), BTreeMap::new()),
        case("100 documents", parts(20), documents(5, 20)),
    ]
}

/// Loads `case`, taking from `documents` those that the load asks for. A schema that is not read
/// whole fails, or the probe measures something else.
fn load(case: &Case, documents: &mut BTreeMap<String, Value>) -> Result<Schema, String> {
    let uri = format!("{FOLDER}schema.json");
    let loaded = SchemaLoader::new().load_asking(&uri, black_box(&case.schema), |_, path| {
        Ok(documents.remove(path.unwrap_or_default()))
    });
    match loaded? {
        (schema, report) if report.is_empty() => Ok(schema),
        (_, report) => Err(format!("not read whole: {report:?}")),
    }
}

/// `count` definitions that lead to others: to the next one, so that each leads to them all, and
/// to two far from it. The schema is one of every twentieth.
fn definitions(count: usize) -> Value {
    let to = |n: usize| json!({"$ref": format!("#/$defs/type{}", n % count)});
    let definitions: Map<String, Value> = (0..count)
        .map(|n| {
            let mut fields = fields(8, "");
            fields.insert("next".into(), to(n + 1));
            fields.insert("owner".into(), to(7 * n + 3));
            fields.insert("parts".into(), list(to(31 * n + 11)));
            (format!("type{n}"), object(fields))
        })
        .collect();
    let some: Vec<Value> = (0..count).step_by(20).map(to).collect();
    json!({"$defs": definitions, "oneOf": some})
}

/// A list of events of `count` kinds, each with the fields of every event and an object of
/// `own` fields that no other kind lists. The kinds differ in what they say of its other fields.
fn branches(count: usize, own: usize) -> Value {
    let kinds: Vec<Value> = (0..count)
        .map(|kind| {
            let mut data = object(fields(own, &format!("_{kind}")));
            match kind % 100 {
                // Each field that another kind lists takes a copy of this shape...
                0 => data["additionalProperties"] = json!({"type": "string"}),
                // ...or is tested against this pattern, which no other kind has.
                1 => data["patternProperties"] = json!({format!("^x{kind}-"): {}}),
                n if n % 4 == 0 => data["additionalProperties"] = true.into(),
                n if n % 4 == 1 => data["patternProperties"] = json!({"^x-": {}}),
                _ => {}
            }
            let event = json!({"kind": {"const": format!("event{kind}")}, "data": data});
            json!({"allOf": [{"$ref": "#/$defs/event"}, {"properties": event}]})
        })
        .collect();
    let event = json!({"type": "object", "properties": fields(4, ""), "required": ["field0"]});
    json!({"$defs": {"event": event}, "type": "array", "items": {"oneOf": kinds}})
}

/// An object of a part for each of the `count` documents of the first folder of [`documents`].
fn parts(count: usize) -> Value {
    let part = |n| {
        (
            format!("part{n}"),
            json!({"$ref": format!("folder0/part{n}.json")}),
        )
    };
    json!({"type": "object", "properties": (0..count).map(part).collect::<Map<_, _>>()})
}

/// `folders` folders of `count` documents. Each document leads to two of the next folder and to
/// two definitions of its own, and has another that nothing leads to.
fn documents(folders: usize, count: usize) -> BTreeMap<String, Value> {
    let path = |folder: usize, n: usize| format!("folder{folder}/part{}.json", n % count);
    let document = |folder: usize, n: usize| {
        let mut own = fields(8, "");
        own.insert("price".into(), json!({"$ref": "#/$defs/price"}));
        own.insert("lines".into(), list(json!({"$ref": "#/$defs/line"})));
        if folder + 1 < folders {
            let to = |n| json!({"$ref": format!("../{}", path(folder + 1, n))});
            own.insert("next".into(), to(n + 1));
            own.insert("owner".into(), to(7 * n + 3));
        }
        let mut document = object(own);
        document["$id"] = format!("{FOLDER}{}", path(folder, n)).into();
        document["$defs"] = json!({
            "price": object(fields(3, "")),
            "line": object(fields(6, "")),
            "unused": object(fields(20, ""))
        });
        (path(folder, n), document)
    };
    (0..folders * count)
        .map(|at| document(at / count, at % count))
        .collect()
}

/// `count` fields that lead to no other schema, in the forms that fields take. `end` ends their
/// names.
fn fields(count: usize, end: &str) -> Map<String, Value> {
    let field = |n: usize| match n % 8 {
        0 => json!({"type": "string", "description": "What tells one record from another."}),
        1 => json!({"enum": ["draft", "active", "retired"], "description": "Its state."}),
        2 => json!({"type": "string", "format": "date-time", "description": "Its last change."}),
        3 => json!({"type": "number", "minimum": 0, "description": "What it is worth."}),
        4 => json!({"type": "integer"}),
        5 => json!({"type": "boolean", "description": "Whether people may see it."}),
        6 => json!({"type": ["string", "null"], "maxLength": 20}),
        _ => list(json!({"type": "string"})),
    };
    (0..count)
        .map(|n| (format!("field{n}{end}"), field(n)))
        .collect()
}

/// An object that has `fields` alone, the first of them always.
fn object(fields: Map<String, Value>) -> Value {
    let first = fields.keys().next().cloned();
    json!({
        "type": "object",
        "description": "A record that people keep.",
        "properties": fields,
        "required": [first],
        "additionalProperties": false
    })
}

fn list(items: Value) -> Value {
    json!({"type": "array", "items": items, "description": "Those of the record."})
}

/// The fastest time of one load of `case`, in nanoseconds, over `SAMPLES` batches that each take
/// about `sample`.
fn fastest(case: &Case, sample: Duration) -> u128 {
    let average = |long: Duration| {
        let (mut taken, mut loads) = (Duration::ZERO, 0);
        while taken < long {
            let mut documents = case.documents.clone();
            let start = Instant::now();
            if let Err(e) = load(case, &mut documents).map(black_box) {
                fail(&format!("{}: {e}", case.name));
            }
            taken += start.elapsed();
            loads += 1;
        }
        taken.as_nanos() / loads
    };
    average(WARM_UP);
    let samples = (0..SAMPLES).map(|_| average(sample));
    samples.min().unwrap_or_default()
}

fn fail(message: &str) -> ! {
    eprintln!("probe: {message}");
    exit(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The definitions that a load of `case` keeps, once it has asked for all of its documents.
    fn kept(case: &Case) -> usize {
        let mut documents = case.documents.clone();
        let schema = load(case, &mut documents).unwrap_or_else(|e| panic!("{}: {e}", case.name));
        assert!(documents.is_empty(), "{}: {documents:?}", case.name);
        schema.definitions.len()
    }

    #[test]
    fn a_load_reads_each_schema_whole_and_in_its_form() {
        let cases = cases();
        assert_eq!(cases.each_ref().map(kept), [2_000, 0, 0]);
        assert_eq!(cases[2].documents.len(), 100);
    }
}
