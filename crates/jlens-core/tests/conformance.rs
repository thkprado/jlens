//! Runs the official JSONata test suite (`tests/jsonata-suite`, pinned to jsonata-js's main after 2.3.3).
//!
//! Every case becomes one test named `<group>/<file>` (or `<group>/<file>#<index>` for files
//! holding an array of cases). The semantics mirror `test/run-test-suite.js` from jsonata-js.
//!
//! * Cases listed in `tests/conformance/baseline.txt` must pass; all others are reported as
//!   ignored, so `cargo test` only fails on regressions. Run with `--include-ignored` to try
//!   every case.
//! * `tests/conformance/overrides.json` documents intentional deviations (`skip`,
//!   `alternateResult`, `alternateCode`), each with a reason.
//! * With `JLENS_CONFORMANCE_REPORT=1` the run writes `tests/conformance/REPORT.md` and never
//!   fails; adding `JLENS_UPDATE_BASELINE=1` also rewrites the baseline with the passing cases.
//!   `cargo xtask conformance` wraps both.
//! * Every case also runs as `steps:<id>`, which checks that the evaluation takes the same
//!   number of steps with and without a tracer (ADR 0018), whatever its outcome, as it is and
//!   inside a function of so many parameters that each lookup of a variable takes a step.
//! * Every case also runs as `audit:<id>`, which checks that its audit is read back from its JSON
//!   as it was, and that the text it shows of the expression compiles as the expression does.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jlens_core::audit::{AuditLevel, AuditOptions, AuditTree, CaptureLimits, explain};
use jlens_core::{Bindings, Document, Error, Expression, Options};
use libtest_mimic::{Arguments, Failed, Trial};
use serde_json::{Map, Value};

#[derive(Debug, Clone)]
enum Expect {
    Result(Value),
    Undefined,
    /// Expected error fields (`code`, and optionally `token`, `position`, `value`).
    Error(Map<String, Value>),
    /// The case file could not be parsed as JSON by serde_json.
    Unloadable(String),
}

#[derive(Debug, Clone)]
struct Case {
    id: String,
    group: String,
    expr: String,
    input: Option<Value>,
    bindings: Bindings,
    options: Options,
    expect: Expect,
}

#[derive(Debug, Clone, Default)]
struct Override {
    skip: bool,
    alternate_result: Option<Value>,
    alternate_code: Option<String>,
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {path:?}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parsing {path:?}: {e}"))
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("listing {dir:?}: {e}"))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    entries
}

fn load_cases(suite: &Path) -> Vec<Case> {
    let mut datasets = BTreeMap::new();
    for path in sorted_entries(&suite.join("datasets")) {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        datasets.insert(name, read_json(&path));
    }

    let mut cases = Vec::new();
    for group_dir in sorted_entries(&suite.join("groups")) {
        if !group_dir.is_dir() {
            continue;
        }
        let group = group_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        for file in sorted_entries(&group_dir) {
            if file.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
            let text = fs::read_to_string(&file).unwrap();
            match serde_json::from_str(&text) {
                Ok(Value::Array(items)) => {
                    for (i, item) in items.into_iter().enumerate() {
                        let id = format!("{group}/{stem}#{i}");
                        cases.push(to_case(id, &group, &group_dir, item, &datasets));
                    }
                }
                Ok(item) => {
                    let id = format!("{group}/{stem}");
                    cases.push(to_case(id, &group, &group_dir, item, &datasets));
                }
                // e.g. lone UTF-16 surrogates such as `\uD800`, which a Rust String cannot hold:
                // a file of several cases is read case by case, so only those that hold one fail
                Err(e) => match split_array(&text) {
                    Some(items) => {
                        for (i, item) in items.into_iter().enumerate() {
                            let id = format!("{group}/{stem}#{i}");
                            match serde_json::from_str(item) {
                                Ok(item) => {
                                    cases.push(to_case(id, &group, &group_dir, item, &datasets));
                                }
                                Err(e) => cases.push(unloadable(id, &group, e.to_string())),
                            }
                        }
                    }
                    None => {
                        cases.push(unloadable(format!("{group}/{stem}"), &group, e.to_string()));
                    }
                },
            }
        }
    }
    cases
}

/// The texts of the items of a top-level JSON array, split at the commas outside strings and
/// nested values, without checking the items themselves; `None` when `text` is not an array.
fn split_array(text: &str) -> Option<Vec<&str>> {
    let body = text.trim().strip_prefix('[')?.strip_suffix(']')?;
    let mut items = Vec::new();
    let (mut depth, mut in_string, mut escaped, mut start) = (0usize, false, false, 0);
    for (i, b) in body.bytes().enumerate() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth = depth.checked_sub(1)?,
            b',' if depth == 0 => {
                items.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    let last = &body[start..];
    if !last.trim().is_empty() || !items.is_empty() {
        items.push(last);
    }
    (depth == 0 && !in_string).then_some(items)
}

fn unloadable(id: String, group: &str, reason: String) -> Case {
    Case {
        id,
        group: group.to_owned(),
        expr: String::new(),
        input: None,
        bindings: Bindings::new(),
        options: Options::default(),
        expect: Expect::Unloadable(reason),
    }
}

fn to_case(
    id: String,
    group: &str,
    group_dir: &Path,
    spec: Value,
    datasets: &BTreeMap<String, Value>,
) -> Case {
    let Value::Object(spec) = spec else {
        panic!("{id}: test case is not an object");
    };

    let expr = match (spec.get("expr"), spec.get("expr-file")) {
        (Some(Value::String(e)), _) => e.clone(),
        (_, Some(Value::String(file))) => fs::read_to_string(group_dir.join(file))
            .unwrap_or_else(|e| panic!("{id}: reading {file}: {e}")),
        _ => panic!("{id}: no expr"),
    };

    let input = if let Some(data) = spec.get("data") {
        Some(data.clone())
    } else {
        match spec.get("dataset") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) => Some(
                datasets
                    .get(name)
                    .unwrap_or_else(|| panic!("{id}: unknown dataset {name}"))
                    .clone(),
            ),
            Some(other) => panic!("{id}: invalid dataset {other}"),
        }
    };

    let bindings = match spec.get("bindings") {
        Some(Value::Object(map)) => map.clone().into_iter().collect(),
        _ => Bindings::new(),
    };

    let mut options = Options::default();
    if let (Some(limit), Some(depth)) = (spec.get("timelimit"), spec.get("depth")) {
        options.timeout = limit.as_u64().map(Duration::from_millis);
        options.max_depth = depth.as_u64().map(|d| d as usize);
    }

    let expect = if spec.contains_key("undefinedResult") {
        Expect::Undefined
    } else if let Some(result) = spec.get("result") {
        Expect::Result(result.clone())
    } else if let Some(Value::Object(err)) = spec.get("error") {
        Expect::Error(err.clone())
    } else if let Some(code) = spec.get("code") {
        let mut err = Map::new();
        err.insert("code".into(), code.clone());
        if let Some(token) = spec.get("token") {
            err.insert("token".into(), token.clone());
        }
        Expect::Error(err)
    } else {
        panic!("{id}: nothing to test in this test case");
    };

    // The suite's limits are those of an optimized engine. A debug build took more than the 10
    // seconds of `[1..10000000] ~> $count()` on a busy CI runner, so it gets ten times as long,
    // but for the cases that a limit has to stop.
    let stopped = matches!(&expect, Expect::Error(err) if err.get("code").is_some_and(|code| code == "U1001"));
    if cfg!(debug_assertions) && !stopped {
        options.timeout = options.timeout.map(|limit| limit * 10);
    }

    Case {
        id,
        group: group.to_owned(),
        expr,
        input,
        bindings,
        options,
        expect,
    }
}

fn load_overrides(path: &Path) -> BTreeMap<String, Override> {
    let Value::Object(map) = read_json(path) else {
        panic!("{path:?} must be an object");
    };
    map.into_iter()
        .filter(|(id, _)| !id.starts_with('$'))
        .map(|(id, spec)| {
            assert!(
                spec.get("reason").and_then(Value::as_str).is_some(),
                "override {id} must give a reason"
            );
            let o = Override {
                skip: spec.get("skip").and_then(Value::as_bool).unwrap_or(false),
                alternate_result: spec.get("alternateResult").cloned(),
                alternate_code: spec
                    .get("alternateCode")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            };
            (id, o)
        })
        .collect()
}

fn load_baseline(path: &Path) -> BTreeSet<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

/// Deep equality with JavaScript number semantics (`1` equals `1.0`).
fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_equal(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_equal(v, w)))
        }
        _ => a == b,
    }
}

fn check_error(err: &Error, expected: &Map<String, Value>) -> Result<(), Failed> {
    for (field, want) in expected {
        let got = match field.as_str() {
            // The suite runner raises U1001 from its own timeout/depth guard; jlens enforces the
            // same limits through `Options`, which report D1011 (depth) or D1012 (timeout).
            "code" if want == "U1001" && matches!(err.code(), "D1011" | "D1012") => continue,
            "code" => Some(Value::String(err.code().to_owned())),
            "token" => err.token().map(|t| Value::String(t.to_owned())),
            "position" => err.position().map(Value::from),
            "value" => err.value().cloned(),
            _ => continue,
        };
        if !got.as_ref().is_some_and(|g| json_equal(g, want)) {
            return Err(
                format!("error field `{field}`: expected {want}, got {got:?} ({err})").into(),
            );
        }
    }
    Ok(())
}

fn run_case(case: &Case, ov: Option<&Override>) -> Result<(), Failed> {
    if let Expect::Unloadable(reason) = &case.expect {
        return Err(format!("case file cannot be loaded: {reason}").into());
    }
    let mut expect = case.expect.clone();
    if let Some(ov) = ov {
        if let Some(result) = &ov.alternate_result {
            expect = Expect::Result(result.clone());
        }
        if let Some(code) = &ov.alternate_code {
            let mut err = Map::new();
            err.insert("code".into(), Value::String(code.clone()));
            expect = Expect::Error(err);
        }
    }

    let outcome = Expression::compile(&case.expr)
        .and_then(|expr| expr.evaluate_with(case.input.as_ref(), &case.bindings, &case.options));

    match (outcome, &expect) {
        (Ok(None), Expect::Undefined) => Ok(()),
        (Ok(Some(got)), Expect::Result(want)) if json_equal(&got, want) => Ok(()),
        (Err(err), Expect::Error(want)) => check_error(&err, want),
        (Ok(got), _) => Err(format!("expected {expect:?}, got {got:?}").into()),
        (Err(err), _) => Err(format!("expected {expect:?}, got error {err}").into()),
    }
}

/// Checks that a case takes the same steps with and without a tracer, as it is and in a block of
/// a function of 1,100 parameters, which each lookup from there passes and counts: the fast path
/// of `$x.a.b` counted none of them (0.41 #11).
fn check_steps(case: &Case) -> Result<(), Failed> {
    same_steps(case, &case.expr)?;
    let parameters: String = (0..1_100).map(|i| format!("$unused{i}, ")).collect();
    let deep = format!(
        "($unused := function({parameters}$last) {{ ($own := 0; ({}\n)) }}; $unused())",
        case.expr
    );
    same_steps(case, &deep).map_err(|e| {
        let told = e.message().unwrap_or_default();
        format!("inside a function of many parameters, {told}").into()
    })
}

/// Checks that the untraced evaluation takes the steps the audited one reports: it succeeds, or
/// fails as it would without a limit, with that many steps, and fails with `U1006` with one less.
fn same_steps(case: &Case, source: &str) -> Result<(), Failed> {
    let Ok(expr) = Expression::compile(source) else {
        return Ok(());
    };
    let input = case.input.as_ref();
    let (traced, audit) = expr.evaluate_audited(
        input,
        &case.bindings,
        &case.options,
        &AuditOptions::decisions(),
    );
    let timed_out = |outcome: &Result<_, Error>| matches!(outcome, Err(e) if e.code() == "D1012");
    if timed_out(&traced) {
        return Ok(());
    }
    let steps = audit.header.steps;
    let run = |steps| {
        let options = case.options.clone().max_steps(steps);
        expr.evaluate_with(input, &case.bindings, &options)
    };
    let within = run(steps);
    if timed_out(&within) {
        return Ok(());
    }
    if let Err(e) = &within
        && e.code() == "U1006"
    {
        return Err(format!("the audit counts {steps} steps, the evaluation takes more").into());
    }
    if steps > 0 {
        match run(steps - 1) {
            Err(e) if e.code() == "U1006" => {}
            outcome if timed_out(&outcome) => {}
            outcome => {
                return Err(format!(
                    "the audit counts {steps} steps, the evaluation takes fewer: {outcome:?}"
                )
                .into());
            }
        }
    }
    Ok(())
}

/// Checks what an application that keeps audits as JSON has (0.41 #18): read back, an audit is what
/// it was, and so is its explanation; and the text of its root, whole, compiles as the expression.
fn check_audit(case: &Case) -> Result<(), Failed> {
    let Ok(expr) = Expression::compile(&case.expr) else {
        return Ok(());
    };
    let limits = CaptureLimits {
        max_source: usize::MAX,
        ..CaptureLimits::default()
    };
    for level in [AuditLevel::Decisions, AuditLevel::Full] {
        let options = AuditOptions { level, limits };
        let input = case.input.as_ref();
        let (_, audit) = expr.evaluate_audited(input, &case.bindings, &case.options, &options);
        let text = serde_json::to_string(&audit)?;
        let read = AuditTree::from_json(&text)?;
        if serde_json::to_string(&read)? != text {
            return Err(format!("read back, {text} is another").into());
        }
        let shown = explain(&audit).to_string();
        if explain(&read).to_string() != shown {
            return Err(format!("read back, {shown} is another").into());
        }
        let source = audit.root.map(|root| root.source).unwrap_or_default();
        let again = Expression::compile(&source)
            .map_err(|e| Failed::from(format!("{source} does not compile: {e}")))?;
        if without_places(again.ast()) != without_places(expr.ast()) {
            return Err(format!("{source} is another expression").into());
        }
    }
    Ok(())
}

/// The JSON of a syntax tree without where its nodes are, nor what their comments say.
fn without_places(ast: &jlens_core::ast::Ast) -> Value {
    fn remove(value: &mut Value) {
        match value {
            Value::Array(items) => items.iter_mut().for_each(remove),
            Value::Object(fields) => {
                fields.shift_remove("span");
                fields.shift_remove("annotation");
                fields.values_mut().for_each(remove);
            }
            _ => {}
        }
    }
    let mut json = serde_json::to_value(ast).unwrap_or_default();
    remove(&mut json);
    json
}

/// Checks that a case with variables gives against a document what it gives elsewhere, as a
/// document's variables are converted differently.
fn check_document(case: &Case) -> Result<(), Failed> {
    let Ok(expr) = Expression::compile(&case.expr) else {
        return Ok(());
    };
    let elsewhere = expr.evaluate_with(case.input.as_ref(), &case.bindings, &case.options);
    let document = case
        .input
        .as_ref()
        .map_or_else(Document::undefined, Document::new);
    let against = expr.evaluate_document(&document, &case.bindings, &case.options);
    let timed_out = |outcome: &Result<_, Error>| matches!(outcome, Err(e) if e.code() == "D1012");
    if timed_out(&elsewhere) || timed_out(&against) {
        return Ok(());
    }
    match (elsewhere, against) {
        (Ok(a), Ok(b)) if a == b => Ok(()),
        (Err(a), Err(b)) if a.code() == b.code() => Ok(()),
        (a, b) => Err(format!("evaluate_with gives {a:?}, evaluate_document {b:?}").into()),
    }
}

fn write_report(path: &Path, cases: &[Case], passed: &BTreeSet<String>) {
    let mut per_group: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for case in cases {
        let entry = per_group.entry(&case.group).or_default();
        entry.1 += 1;
        if passed.contains(&case.id) {
            entry.0 += 1;
        }
    }
    let total = cases.len();
    let ok = passed.len();
    let pct = |p: usize, t: usize| {
        if t == 0 {
            0.0
        } else {
            100.0 * p as f64 / t as f64
        }
    };

    let mut out = String::new();
    writeln!(out, "# JSONata conformance report\n").unwrap();
    writeln!(
        out,
        "Suite: jsonata-js 2.3.3 and main at `6c3971e` (`tests/jsonata-suite`). Generated by `cargo xtask conformance`.\n"
    )
    .unwrap();
    writeln!(out, "**Total: {ok} / {total} ({:.1}%)**\n", pct(ok, total)).unwrap();
    writeln!(out, "| Group | Passed | Total | % |\n|---|---:|---:|---:|").unwrap();
    for (group, (p, t)) in per_group {
        writeln!(out, "| {group} | {p} | {t} | {:.1} |", pct(p, t)).unwrap();
    }
    fs::write(path, out).unwrap();
    println!(
        "conformance: {ok} / {total} ({:.1}%) — report at {}",
        pct(ok, total),
        path.display()
    );
}

fn main() {
    let root = workspace_root();
    let suite = root.join("tests/jsonata-suite");
    let conformance = root.join("tests/conformance");

    let cases = load_cases(&suite);
    let overrides = Arc::new(load_overrides(&conformance.join("overrides.json")));
    let baseline = load_baseline(&conformance.join("baseline.txt"));
    let report_mode = std::env::var_os("JLENS_CONFORMANCE_REPORT").is_some();
    let passed = Arc::new(Mutex::new(BTreeSet::new()));

    let mut trials: Vec<Trial> = cases
        .iter()
        .map(|case| {
            let ov = overrides.get(&case.id).cloned();
            let skip = ov.as_ref().is_some_and(|o| o.skip);
            let expected_to_pass = baseline.contains(&case.id);
            let (id, group) = (case.id.clone(), case.group.clone());
            let case = case.clone();
            let passed = Arc::clone(&passed);
            Trial::test(id, move || {
                if skip {
                    return Ok(());
                }
                let result = run_case(&case, ov.as_ref());
                if result.is_ok() {
                    passed.lock().unwrap().insert(case.id.clone());
                }
                result
            })
            .with_kind(group)
            .with_ignored_flag(skip || (!expected_to_pass && !report_mode))
        })
        .collect();
    if !report_mode {
        trials.extend(
            cases
                .iter()
                .filter(|case| !matches!(case.expect, Expect::Unloadable(_)))
                .map(|case| {
                    let case = case.clone();
                    Trial::test(format!("steps:{}", case.id), move || check_steps(&case))
                        .with_kind("steps")
                }),
        );
        trials.extend(
            cases
                .iter()
                .filter(|case| !matches!(case.expect, Expect::Unloadable(_)))
                .map(|case| {
                    let case = case.clone();
                    Trial::test(format!("audit:{}", case.id), move || check_audit(&case))
                        .with_kind("audit")
                }),
        );
        trials.extend(
            cases
                .iter()
                .filter(|case| {
                    !matches!(case.expect, Expect::Unloadable(_))
                        && case.bindings.iter().next().is_some()
                })
                .map(|case| {
                    let case = case.clone();
                    Trial::test(format!("document:{}", case.id), move || {
                        check_document(&case)
                    })
                    .with_kind("document")
                }),
        );
    }

    let mut args = Arguments::from_args();
    if report_mode {
        args.include_ignored = true;
        args.quiet = true;
    }
    let conclusion = libtest_mimic::run(&args, trials);

    if report_mode {
        let passed = passed.lock().unwrap();
        write_report(&conformance.join("REPORT.md"), &cases, &passed);
        if std::env::var_os("JLENS_UPDATE_BASELINE").is_some() {
            let mut text = String::from(
                "# Conformance cases that must keep passing. Regenerate with\n\
                 # `cargo xtask conformance --update-baseline`.\n",
            );
            for id in passed.iter() {
                text.push_str(id);
                text.push('\n');
            }
            fs::write(conformance.join("baseline.txt"), text).unwrap();
        }
        return;
    }
    conclusion.exit();
}
