//! Criterion benchmarks: `cargo bench -p jlens-core`.
//!
//! The workload (`benches/cases.json` at the repository root) is shared with the comparison
//! against jsonata-js (`benches/compare`), so the numbers can be put side by side.
//!
//! Groups:
//! - `compile`: parsing and post-processing;
//! - `evaluate`: evaluating each case against a 200-item document, or against its own input;
//! - `document`: converting that document (with and without dropping it), parsing it cut by
//!   what the cases read, and parsing a wide document whole and cut; and
//!   `evaluate_document`: the cases against it converted once;
//! - `audit`: the shipping rule without a tracer, and with audits at each level;
//! - `rules`: the workload's `rules`, some thousands of expressions of one shape against one
//!   small document, each evaluated many times in a row, then one evaluation each in turn.

use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use jlens_core::audit::AuditOptions;
use jlens_core::{Bindings, Document, Expression, Options};
use serde_json::Value;

fn benches_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../benches")
}

/// The cases of `benches/cases.json`, as `(name, source, input)`, where `input` is the case's
/// own input, if it has one, and the workload's input document.
type Case = (String, String, Option<Value>);

fn workload() -> (Vec<Case>, Value) {
    let dir = benches_dir();
    let read = |file: &str| -> Value {
        serde_json::from_str(&fs::read_to_string(dir.join(file)).unwrap()).unwrap()
    };
    let spec = read("cases.json");
    let input = read(spec["input"].as_str().unwrap());
    let cases = spec["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|case| {
            let source = match (case.get("expr"), case.get("file")) {
                (Some(expr), _) => expr.as_str().unwrap().to_owned(),
                (None, Some(file)) => fs::read_to_string(dir.join(file.as_str().unwrap())).unwrap(),
                _ => panic!("a case needs `expr` or `file`"),
            };
            let own = case.get("input").map(|file| read(file.as_str().unwrap()));
            (case["name"].as_str().unwrap().to_owned(), source, own)
        })
        .collect();
    (cases, input)
}

fn compile(c: &mut Criterion) {
    let (cases, _) = workload();
    let mut group = c.benchmark_group("compile");
    for (name, source, _) in cases
        .iter()
        .filter(|(n, ..)| ["path", "group-by", "shipping rule"].contains(&n.as_str()))
    {
        group.bench_function(name.as_str(), |b| {
            b.iter(|| Expression::compile(black_box(source)).unwrap())
        });
    }
    group.finish();
}

fn evaluate(c: &mut Criterion) {
    let (cases, input) = workload();
    let bindings = Bindings::new();
    let mut group = c.benchmark_group("evaluate");
    for (name, source, own) in &cases {
        let expr = Expression::compile(source).unwrap();
        let input = own.as_ref().unwrap_or(&input);
        // Every case must succeed, or the benchmark measures an error path.
        expr.evaluate(Some(input), &bindings).unwrap();
        group.bench_function(name.as_str(), |b| {
            b.iter(|| expr.evaluate(Some(black_box(input)), &bindings).unwrap())
        });
    }
    group.finish();
}

fn document(c: &mut Criterion) {
    let (cases, input) = workload();
    let text = serde_json::to_string(&input).unwrap();
    let mut group = c.benchmark_group("document");
    group.bench_function("Document::parse", |b| {
        b.iter(|| Document::parse(black_box(&text)).unwrap())
    });
    group.bench_function("Document::new", |b| {
        b.iter(|| Document::new(black_box(&input)))
    });
    // Counted against a budget with no limit, as the C API, Java and Python convert (0.40 #2).
    let budget = std::sync::Arc::new(jlens_core::MemoryBudget::new(usize::MAX));
    group.bench_function("Document::parse_within", |b| {
        b.iter(|| Document::parse_within(black_box(&text), None, &budget).unwrap())
    });
    group.bench_function("Document::new_within", |b| {
        b.iter(|| Document::new_within(black_box(&input), &budget).unwrap())
    });
    // The two steps of `Document::new`: converting, then dropping the converted document.
    group.bench_function("Document::new without drop", |b| {
        b.iter_with_large_drop(|| Document::new(black_box(&input)))
    });
    group.bench_function("serde_json::from_str", |b| {
        b.iter(|| serde_json::from_str::<Value>(black_box(&text)).unwrap())
    });
    // Cut by what the cases read: one case, then the union of all of them.
    let exprs: Vec<_> = cases
        .iter()
        .map(|(_, source, _)| Expression::compile(source).unwrap())
        .collect();
    let read = exprs[1].reads().input().unwrap().clone();
    group.bench_function("Document::parse_cut names over items", |b| {
        b.iter(|| Document::parse_cut(black_box(&text), &read).unwrap())
    });
    let union = exprs.iter().map(|e| e.reads()).reduce(|a, b| a.union(&b));
    let union = union.unwrap().input().unwrap().clone();
    group.bench_function("Document::parse_cut union", |b| {
        b.iter(|| Document::parse_cut(black_box(&text), &union).unwrap())
    });
    // A wide document: 1,000 records of 40 fields, of which a rule reads two.
    let wide = wide_document();
    let rule = Expression::compile("$sum(records[status = 'open'].amount)").unwrap();
    let read = rule.reads().input().unwrap().clone();
    group.bench_function("wide Document::parse", |b| {
        b.iter(|| Document::parse(black_box(&wide)).unwrap())
    });
    group.bench_function("wide Document::parse_cut", |b| {
        b.iter(|| Document::parse_cut(black_box(&wide), &read).unwrap())
    });
    // A document of many `null` members: the wide one's records with every other field `null`,
    // read with them and without (0.40 #42), whole and cut to the fields of a rule.
    let sparse = sparse_document();
    let whole = jlens_core::DocumentOptions::new();
    let cut = whole.cut(&read);
    for (name, options) in [
        ("sparse Document::parse", whole),
        (
            "sparse Document::parse, null fields dropped",
            whole.drop_null_fields(true),
        ),
        ("sparse Document::parse_cut", cut),
        (
            "sparse Document::parse_cut, null fields dropped",
            cut.drop_null_fields(true),
        ),
    ] {
        group.bench_function(name, |b| {
            b.iter(|| Document::parse_with(black_box(&sparse), &options).unwrap())
        });
    }
    group.finish();

    // The cases again, against a document converted once.
    let doc = Document::new(&input);
    let bindings = Bindings::new();
    let options = Options::default();
    let mut group = c.benchmark_group("evaluate_document");
    for (name, source, own) in &cases {
        let expr = Expression::compile(source).unwrap();
        let own = own.as_ref().map(Document::new);
        let doc = own.as_ref().unwrap_or(&doc);
        group.bench_function(name.as_str(), |b| {
            b.iter(|| {
                expr.evaluate_document(black_box(doc), &bindings, &options)
                    .unwrap()
            })
        });
    }
    group.finish();
}

/// 1,000 records of 40 fields: strings, numbers, a nested object and an array.
/// [`wide_document`] with every other of a record's 34 text fields `null`, and its amount in
/// one record of four: about a third of the text is members whose value is `null`.
fn sparse_document() -> String {
    let mut document: Value = serde_json::from_str(&wide_document()).unwrap();
    for (i, record) in document["records"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .enumerate()
    {
        for f in (i % 2..34).step_by(2) {
            record[format!("field{f}")] = Value::Null;
        }
        if i % 4 == 0 {
            record["amount"] = Value::Null;
        }
    }
    serde_json::to_string(&document).unwrap()
}

fn wide_document() -> String {
    let records: Vec<Value> = (0..1000)
        .map(|i| {
            let mut record = serde_json::Map::new();
            record.insert("id".into(), Value::from(i));
            record.insert("status".into(), Value::from(["open", "closed"][i % 2]));
            record.insert("amount".into(), Value::from(i as f64 * 1.5));
            for f in 0..34 {
                record.insert(
                    format!("field{f}"),
                    Value::from(format!("value {i} of {f}")),
                );
            }
            record.insert(
                "address".into(),
                serde_json::json!({"street": "Main St", "number": i}),
            );
            record.insert("tags".into(), serde_json::json!(["a", "b", "c"]));
            record.insert("score".into(), Value::from(i % 7));
            Value::Object(record)
        })
        .collect();
    serde_json::to_string(&serde_json::json!({ "records": records })).unwrap()
}

fn audit(c: &mut Criterion) {
    let (cases, input) = workload();
    let (_, source, _) = cases.iter().find(|(n, ..)| n == "shipping rule").unwrap();
    let expr = Expression::compile(source).unwrap();
    let bindings = Bindings::new();
    let options = Options::default();
    let mut group = c.benchmark_group("audit");
    group.bench_function("no tracer", |b| {
        b.iter(|| expr.evaluate(Some(black_box(&input)), &bindings).unwrap())
    });
    for (level, audit) in [
        ("decisions", AuditOptions::decisions()),
        ("full", AuditOptions::full()),
    ] {
        group.bench_function(level, |b| {
            b.iter(|| expr.evaluate_audited(Some(black_box(&input)), &bindings, &options, &audit))
        });
    }
    group.finish();
}

/// The workload's `rules`: `count` expressions that differ in their literals (`{n}` is 1,000 plus
/// the rule's number), evaluated as `cargo xtask ab`'s probe evaluates them (`ab_probe.rs`): each
/// 1,000 times before the next, which finds its compiled expression in the processor's caches,
/// then each once before the next, as an application with thousands of rules evaluates them.
fn rules(c: &mut Criterion) {
    const ROW: usize = 1_000;
    // The order of the evaluations is not that of the compilations: see the probe's `STRIDE`.
    const STRIDE: usize = 787;
    let dir = benches_dir();
    let spec: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap();
    let rules = &spec["rules"];
    let count = rules["count"].as_u64().unwrap() as usize;
    assert!(!count.is_multiple_of(STRIDE));
    let template = rules["expr"].as_str().unwrap();
    let exprs: Vec<Expression> = (0..count)
        .map(|n| Expression::compile(&template.replace("{n}", &(1000 + n).to_string())).unwrap())
        .collect();
    let doc = Document::new(&rules["input"]);
    let bindings = Bindings::new();
    let options = Options::default();
    let mut group = c.benchmark_group("rules");
    for (name, row) in [("in a row", ROW), ("in turn", 1)] {
        let mut call = 0;
        group.bench_function(format!("{} {name}", rules["name"].as_str().unwrap()), |b| {
            b.iter(|| {
                let expr = &exprs[call / row * STRIDE % count];
                call += 1;
                expr.evaluate_document(black_box(&doc), &bindings, &options)
                    .unwrap()
            })
        });
    }
    group.finish();
}

fn config() -> Criterion {
    Criterion::default()
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
}

criterion_group! {
    name = benches;
    config = config();
    targets = compile, evaluate, document, audit, rules
}
criterion_main!(benches);
