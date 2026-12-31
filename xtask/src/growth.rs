//! `cargo xtask growth`: how the time of each built-in function and operator grows with its input.
//!
//! Each case of `benches/growth.json` runs at the sizes given, each four times the one before,
//! with `evaluate_with` and against a `Document`, and the report gives, for each step between two
//! sizes, the exponent `e` of a time that grows as `n^e`: 1 is linear, 2 quadratic. A case marked
//! `loop` calls something `n` times, and `natural` is quadratic in any implementation (`$reduce`
//! with `$append`). A case with `repeat` builds its expression from a piece written `n` times, and
//! times compiling it as well; `{i}` in the piece is its index. A case with `sizes` of its own
//! runs at those, against the first input, and its row names them: a piece nested with each
//! repetition stops at the parser's limit of 1,000 levels, below the sizes of a run. Times are
//! those of the fastest run.
//!
//! The times of `node benches/compare/growth.mjs`, the same cases in jsonata-js, come out in the
//! same format, on the inputs that `--write-inputs` leaves in `target/growth`.
//!
//! The forms under `reads` come after them, each with the time that the analysis of its expression
//! takes, for the fields read and for the sites (`growth_reads.rs`, whose head says how a form is
//! written). The unit tests of `jlens-core` count what each of them looks at.
//!
//! `--schema REV` times the forms under `schemas` instead, with the `jlens-schema` of a revision
//! (`.` is the working tree): what a schema's load takes, and what the language service does
//! (`growth_schemas.rs`, whose head says how a form is written). The unit tests of `jlens-schema`
//! count what each of them looks at.

use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use jlens_core::{Bindings, Document, Expression, Options};
use serde_json::{Map, Value, json};

use crate::ab;

#[path = "growth_reads.rs"]
mod reads;

/// The sizes of a run, unless `--sizes` gives others.
const SIZES: [usize; 4] = [1_000, 4_000, 16_000, 64_000];

/// What a size's time is measured for: at least this long, and at least [`MIN_RUNS`] runs.
const MIN_TIME: Duration = Duration::from_millis(40);
const MIN_RUNS: usize = 3;

/// A case that takes longer than this at a size stops there.
const BUDGET: Duration = Duration::from_secs(4);

/// An exponent past this is reported at the end. Linear code reads up to about 1.2 between sizes
/// that leave a cache, and a sort about 1.1.
const MARK: f64 = 1.3;

/// The arguments: `[--case TEXT]... [--sizes N,N] [--write-inputs | --schema REV]`. A debug build
/// is no measure of anything, so that this one builds the release and runs it.
pub fn run(args: &[String]) -> Result<()> {
    let schemas = args.iter().any(|arg| arg == "--schema");
    if cfg!(debug_assertions) && !schemas {
        let status = Command::new(env!("CARGO"))
            .args(["run", "--quiet", "--release", "-p", "xtask", "--", "growth"])
            .args(args)
            .status()
            .context("running cargo")?;
        if !status.success() {
            bail!("the release build failed");
        }
        return Ok(());
    }
    let mut sizes = SIZES.to_vec();
    let mut wanted = Vec::new();
    let mut write_inputs = false;
    let mut revision = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--case" => wanted.push(args.next().context("--case needs a text")?.clone()),
            "--sizes" => {
                let list = args.next().context("--sizes needs a list")?;
                sizes = list
                    .split(',')
                    .map(|n| n.parse().context("--sizes needs numbers"))
                    .collect::<Result<_>>()?;
            }
            "--write-inputs" => write_inputs = true,
            "--schema" => revision = Some(args.next().context("--schema needs a revision")?),
            other => bail!("unknown argument {other:?}"),
        }
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let spec = root.join("benches/growth.json");
    if let Some(revision) = revision {
        let sizes: Vec<String> = sizes.iter().map(usize::to_string).collect();
        let mut args = vec![spec.to_string_lossy().into_owned(), sizes.join(",")];
        args.extend(wanted);
        return ab::growth(revision, &args);
    }
    let text = fs::read_to_string(spec)?;
    let spec: Value = serde_json::from_str(&text)?;
    let inputs: Vec<(Value, Document)> = sizes
        .iter()
        .map(|&n| {
            let input = input(n);
            let document = Document::new(&input);
            (input, document)
        })
        .collect();
    if write_inputs {
        let dir = root.join("target/growth");
        fs::create_dir_all(&dir)?;
        for (&n, (input, _)) in sizes.iter().zip(&inputs) {
            fs::write(dir.join(format!("input-{n}.json")), input.to_string())?;
        }
    }

    let header: Vec<String> = sizes.iter().map(usize::to_string).collect();
    println!("case\tmode\t{}\texponents", header.join("\t"));
    let mut marked = Vec::new();
    let is_wanted =
        |name: &str| wanted.is_empty() || wanted.iter().any(|w| name.contains(w.as_str()));
    for case in spec["cases"].as_array().into_iter().flatten() {
        let name = case["name"].as_str().unwrap_or_default();
        if !is_wanted(name) {
            continue;
        }
        let own: Option<Vec<usize>> = case["sizes"].as_array().map(|list| {
            list.iter()
                .filter_map(Value::as_u64)
                .map(|n| usize::try_from(n).unwrap_or(usize::MAX))
                .collect()
        });
        let (case_sizes, note) = match &own {
            Some(list) => (list.as_slice(), at(list)),
            None => (sizes.as_slice(), String::new()),
        };
        for mode in ["evaluate", "document"] {
            let mut times = Vec::new();
            let mut stop = None;
            for (i, &n) in case_sizes.iter().enumerate() {
                let (input, document) = if own.is_some() {
                    &inputs[0]
                } else {
                    &inputs[i]
                };
                match measure(case, n, mode, input, document) {
                    Ok(time) => {
                        times.push(time);
                        if time > BUDGET {
                            break;
                        }
                    }
                    Err(code) => {
                        stop = Some(code);
                        break;
                    }
                }
            }
            let natural = case["natural"] == true;
            let stop = stop.map_or(String::new(), |code| format!(" stopped by {code}"));
            let mark = if natural { " (natural)" } else { "" };
            let cells = case_sizes.len().max(sizes.len());
            let row = Row(name, mode, &times, &note);
            marked.extend(row.print(case_sizes, cells, &stop, mark));
        }
    }
    for form in reads::forms(&text) {
        if !is_wanted(&form.name) {
            continue;
        }
        let note = at(&form.sizes);
        let bounded = (form.bounded.as_ref()).map(|why| format!(" (bounded: {why})"));
        for mode in ["reads", "sites"] {
            let mut times = Vec::new();
            for &n in &form.sizes {
                let expression = Expression::compile(&form.written(n))
                    .with_context(|| format!("{} at {n}", form.name))?;
                let analysed = fastest(|| {
                    match mode {
                        "reads" => drop(black_box(expression.reads())),
                        _ => drop(black_box(expression.sites_with(&Bindings::new()))),
                    }
                    anyhow::Ok(())
                });
                times.push(analysed?);
            }
            let cells = form.sizes.len().max(sizes.len());
            let row = Row(&form.name, mode, &times, &note);
            marked.extend(row.print(&form.sizes, cells, "", bounded.as_deref().unwrap_or("")));
        }
    }
    println!("\npast {MARK} at the last step:");
    for line in marked {
        println!("  {line}");
    }
    Ok(())
}

/// The times of a case in one of the modes: its name, the mode, the times at each size and a note on
/// the sizes.
struct Row<'a>(&'a str, &'a str, &'a [Duration], &'a str);

impl Row<'_> {
    /// Prints the row, of `cells` times, with the exponent of each step between two `sizes`; gives it
    /// again, with `mark`, where the last is past [`MARK`].
    fn print(&self, sizes: &[usize], cells: usize, stop: &str, mark: &str) -> Option<String> {
        let Row(name, mode, times, note) = self;
        let exponents = exponents(sizes, times);
        let shown: Vec<String> = times.iter().map(|t| micros(*t)).collect();
        let list: Vec<String> = exponents.iter().map(|e| format!("{e:.2}")).collect();
        let list = list.join(" ");
        println!("{name}\t{mode}\t{}\t{list}{note}{stop}", pad(shown, cells));
        (exponents.last().is_some_and(|e| *e > MARK))
            .then(|| format!("{name}, {mode}: {list}{note}{mark}"))
    }
}

/// The note on the sizes of a case that has its own.
fn at(sizes: &[usize]) -> String {
    let shown: Vec<String> = sizes.iter().map(usize::to_string).collect();
    format!(" (at {})", shown.join(", "))
}

fn pad(mut cells: Vec<String>, len: usize) -> String {
    cells.resize(len, "-".to_owned());
    cells.join("\t")
}

fn micros(time: Duration) -> String {
    format!("{:.1}", time.as_secs_f64() * 1e6)
}

/// The exponent of each step between two sizes measured.
fn exponents(sizes: &[usize], times: &[Duration]) -> Vec<f64> {
    (1..times.len())
        .map(|i| {
            let time = times[i].as_secs_f64() / times[i - 1].as_secs_f64();
            let size = sizes[i] as f64 / sizes[i - 1] as f64;
            time.ln() / size.ln()
        })
        .collect()
}

/// The fastest run of a case, or the code of the error that stopped it.
fn measure(
    case: &Value,
    n: usize,
    mode: &str,
    input: &Value,
    document: &Document,
) -> std::result::Result<Duration, String> {
    let source = source(case, n);
    let bindings = Bindings::new();
    let options = Options::default();
    let built = case["repeat"].is_string();
    let compiled = Expression::compile(&source).map_err(|e| e.code().to_owned());
    let run = |compiled: &Expression| {
        if mode == "evaluate" {
            compiled.evaluate_with(Some(black_box(input)), &bindings, &options)
        } else {
            compiled.evaluate_document(black_box(document), &bindings, &options)
        }
        .map_err(|e| e.code().to_owned())
    };
    let compiled = compiled?;
    fastest(|| {
        if built {
            let again = Expression::compile(black_box(&source)).map_err(|e| e.code().to_owned())?;
            black_box(run(&again)?);
        } else {
            black_box(run(&compiled)?);
        }
        Ok(())
    })
}

/// The fastest of the runs of `run`, or the error that stopped them.
fn fastest<E>(
    mut run: impl FnMut() -> std::result::Result<(), E>,
) -> std::result::Result<Duration, E> {
    let mut fastest = Duration::MAX;
    let mut spent = Duration::ZERO;
    let mut runs = 0;
    while runs < MIN_RUNS || spent < MIN_TIME {
        let start = Instant::now();
        run()?;
        let time = start.elapsed();
        fastest = fastest.min(time);
        spent += time;
        runs += 1;
        // A run this long says what it can: the next size is what matters.
        if time > BUDGET / 4 {
            break;
        }
    }
    Ok(fastest)
}

/// The expression of a case at a size.
fn source(case: &Value, n: usize) -> String {
    let Some(piece) = case["repeat"].as_str() else {
        return case["expr"].as_str().unwrap_or_default().to_owned();
    };
    let mut text = case["prefix"].as_str().unwrap_or_default().to_owned();
    for i in 0..n {
        text.push_str(&piece.replace("{i}", &i.to_string()));
    }
    text.push_str(case["suffix"].as_str().unwrap_or_default());
    text
}

/// A multiplicative walk through `0..n`, so that sorted input does not flatter a sort.
fn scattered(i: usize, n: usize) -> usize {
    i.wrapping_mul(7_919) % n
}

/// The input of size `n`: every array has `n` items, and each text about `10 n` bytes.
fn input(n: usize) -> Value {
    let record = |i: usize| {
        let place = scattered(i, n);
        json!({
            "id": i,
            "key": format!("k{place}"),
            "group": format!("g{}", i % 8),
            "val": place,
            "tags": [i, i + 1],
        })
    };
    let recs: Vec<Value> = (0..n).map(record).collect();
    let mut wide = Map::new();
    for i in 0..n {
        wide.insert(format!("k{i}"), json!(i));
    }
    let repeated = |word: &str| word.repeat(10 * n / word.len());
    json!({
        "n": n,
        "nums": (0..n).map(|i| scattered(i, n)).collect::<Vec<_>>(),
        "rev": (0..n).rev().map(|i| scattered(i, n)).collect::<Vec<_>>(),
        "few": (0..n).map(|i| i % 8).collect::<Vec<_>>(),
        "zeros": vec![0; n],
        "strs": (0..n).map(|i| format!("s{}", scattered(i, n))).collect::<Vec<_>>(),
        "same": (0..n).map(|i| json!({ "a": i })).collect::<Vec<_>>(),
        "singles": (0..n).map(|i| json!({ format!("k{i}"): i })).collect::<Vec<_>>(),
        "pairs": (0..n).map(|i| json!([i, i + 1])).collect::<Vec<_>>(),
        "wraps": (0..n).map(|i| json!({ "rec": { "id": i } })).collect::<Vec<_>>(),
        "recs2": recs.clone(),
        "recs": recs,
        "wide": wide,
        "text": repeated("lorem ipsum dolor "),
        "unicode": repeated("coração ταχύς 日本語 "),
    })
}
