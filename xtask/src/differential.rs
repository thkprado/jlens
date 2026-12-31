//! `cargo xtask differential`: generated expressions run in jlens and in jsonata-js 2.3.3,
//! which must agree on the result, or on the error: its code and all else that it tells (0.41 #24).
//!
//! The generator is seeded, so a run is reproduced by its seed. The cases go to
//! `target/differential/cases.json`; `benches/compare/differential.mjs` runs them in jsonata-js
//! and writes its outcomes next to them; the divergences are written to
//! `target/differential/divergences.json`.
//!
//! Thirteen kinds of disagreement are not divergences, and are counted apart (see "Differential
//! testing" in `docs/src/architecture/conformance.md`): a JavaScript exception inside jsonata-js,
//! which has no error code to compare; a case jsonata-js never finished; a result whose only
//! difference is where JavaScript puts the integer keys of an object; a jsonata-js result
//! with half of a character, which a jlens string cannot hold, or computed from a regular
//! expression match on such a half; an expression with a
//! regular expression literal on the left of `??` or `?:`, which the jsonata-js parser mangles;
//! different error codes from an expression whose array or object constructors jsonata-js
//! evaluates concurrently; a name that one item of such a constructor binds and another reads or
//! binds; an evaluation in which jsonata-js changed its input document, or grew an empty array
//! of a value the expression holds; a
//! wildcard that gives jsonata-js's internal flag `sequence` as a `true` item; an expression
//! that may meet one of the jsonata-js quirks that jlens dropped; a number that overflows to
//! infinity, where jlens fails and jsonata-js goes on, or that `$round` shifts to infinity and
//! back to NaN, where jlens keeps it; a large number whose digits jlens writes exactly; and a
//! time zone that is not a number, where jlens fails and jsonata-js writes "NaN".
//!
//! Errors that agree on the code are compared by their position, token, message and values too,
//! which the runner has jsonata-js give where the error happened (`CHANGES` in
//! `differential.mjs`). Of what they tell, two differences are not divergences: an error that jlens
//! places at a `~>`, and a function that jsonata-js writes in a message as its JavaScript object.

use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use jlens_core::ast::BinaryOp;
use jlens_core::{Bindings, Document, Expression, Node, NodeKind, Options};
use serde_json::{Value as JsonValue, json};

use crate::root;

/// Limits of an evaluation, the same in both engines.
const TIMEOUT_MS: u64 = 1000;
const MAX_DEPTH: usize = 500;

/// Error codes of the limits above (jsonata-js: depth, time; jlens: its own guardrails). A case
/// that hits one in either engine is skipped: the engines count depth differently.
const LIMIT_CODES: &[&str] = &["D1011", "D1012", "U1001"];

/// The most threads that evaluate the cases.
const THREADS: usize = 4;

/// How many divergences are printed; all of them are written to the file.
const PRINTED: usize = 10;

pub fn run(args: &[String]) -> Result<()> {
    let count = flag(args, "--cases")?.unwrap_or(1000);
    let seed = match flag(args, "--seed")? {
        Some(seed) => seed,
        None => SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos() as u64,
    };
    // A checkout of jsonata-js to run the cases in, from its sources, in place of the version
    // installed in benches/compare.
    let checkout = match args.iter().position(|a| a == "--jsonata-js") {
        None => None,
        Some(i) => {
            let path = args.get(i + 1).context("--jsonata-js needs a path")?;
            let path = std::path::absolute(path)?;
            if !path.join("src/jsonata.js").is_file() {
                bail!("{} does not contain src/jsonata.js", path.display());
            }
            Some(path)
        }
    };
    let compare = root().join("benches/compare");
    if checkout.is_none() && !compare.join("node_modules/jsonata").is_dir() {
        bail!("jsonata-js is not installed: run `npm install` in benches/compare");
    }

    let mut rng = Rng(seed);
    let inputs = inputs();
    let cases: Vec<(String, Option<usize>)> = (0..count)
        .map(|_| {
            let expr = expression(&mut rng, 4);
            let input = rng.below(inputs.len() + 1);
            (expr, (input < inputs.len()).then_some(input))
        })
        .collect();

    let dir = root().join("target/differential");
    fs::create_dir_all(&dir)?;
    // A file left by an earlier run would be mistaken for this run's.
    let _ = fs::remove_file(dir.join("divergences.json"));
    let cases_path = dir.join("cases.json");
    let outcomes_path = dir.join("outcomes.json");
    let file = json!({
        "seed": seed,
        "inputs": inputs,
        "bindings": variables(),
        "timeout": TIMEOUT_MS,
        "depth": MAX_DEPTH,
        "cases": cases
            .iter()
            .map(|(expr, input)| json!({"expr": expr, "input": input}))
            .collect::<Vec<_>>(),
    });
    fs::write(&cases_path, serde_json::to_string_pretty(&file)?)?;

    let mut node = Command::new("node");
    node.current_dir(&compare)
        .arg("differential.mjs")
        .arg(&cases_path)
        .arg(&outcomes_path);
    match &checkout {
        Some(path) => node.env("JSONATA_JS", path),
        None => node.env_remove("JSONATA_JS"),
    };
    let status = node
        .status()
        .context("running node (Node.js 20+ is needed)")?;
    if !status.success() {
        bail!("the jsonata-js runner failed: {status} (seed {seed})");
    }
    let mut reference: Vec<JsonValue> = serde_json::from_str(&fs::read_to_string(&outcomes_path)?)?;
    if reference.len() != cases.len() {
        bail!(
            "the jsonata-js runner wrote {} outcomes for {} cases (seed {seed})",
            reference.len(),
            cases.len()
        );
    }

    let mut bindings = Bindings::new();
    for (name, value) in variables().as_object().into_iter().flatten() {
        bindings = bindings.var(name.clone(), value.clone());
    }
    let options = Options::new()
        .timeout(std::time::Duration::from_millis(TIMEOUT_MS))
        .max_depth(MAX_DEPTH);
    // Of the cases that agree, those whose error a rule expects to be told otherwise.
    let (mut applied, mut quoted) = (0, 0);
    let (mut agreed, mut limits, mut crashed, mut hung, mut split) = (0, 0, 0, 0, 0);
    let (mut mangled, mut raced, mut mutated, mut flagged, mut dropped) = (0, 0, 0, 0, 0);
    let (mut overflowed, mut exact, mut timezone, mut shared, mut ordered) = (0, 0, 0, 0, 0);
    let mut divergences = Vec::new();
    let answers = answers(&cases, &inputs, &bindings, &options);
    for (((expr, input), expected), (actual, against)) in
        cases.iter().zip(&mut reference).zip(answers)
    {
        let changed_input = expected
            .as_object_mut()
            .and_then(|o| o.remove("mutated"))
            .is_some();
        let expected_details = expected.as_object_mut().and_then(|o| o.remove("details"));
        let expected = &*expected;
        if expected["hung"] == true {
            hung += 1;
            continue;
        }
        if expected["split"] == true {
            split += 1;
            continue;
        }
        let evaluate = |expr: &str| {
            written(evaluated(
                expr,
                input.map(|i| &inputs[i]),
                &bindings,
                &options,
            ))
            .0
        };
        let ((actual, details), (against, against_details)) = (actual, against);
        // Against a document, which converts its variables by what the expression reads, the
        // case gives what it gave.
        if !is_limit(&actual) && !is_limit(&against) && !same(&actual, &against) {
            divergences.push(json!({
                "expr": expr,
                "input": input,
                "jlens": actual,
                "jsonata-js": {"againstDocument": against},
            }));
        }
        if [&actual, expected].iter().any(|o| is_limit(o)) {
            limits += 1;
        } else if expected["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("js:"))
        {
            crashed += 1;
        } else if same(&actual, expected) {
            agreed += 1;
            // The same error may still be elsewhere, or tell something else.
            let differ = |other: &Option<JsonValue>| match (&details, other) {
                (Some(ours), Some(theirs)) => !same(ours, theirs),
                _ => false,
            };
            if differ(&against_details) {
                divergences.push(json!({
                    "expr": expr,
                    "input": input,
                    "jlens": {"error": actual["error"], "details": details},
                    "jsonata-js": {"againstDocument": against_details},
                }));
            }
            if differ(&expected_details) {
                let (ours, theirs) = (json!(details), json!(expected_details));
                if at_apply(expr, &ours, &theirs) {
                    applied += 1;
                } else if function_quoted(&ours, &theirs) {
                    quoted += 1;
                } else if splitting_regex(expr, input.map(|i| &inputs[i])) {
                    split += 1;
                } else if regex_before_default(expr) {
                    mangled += 1;
                } else if concurrent_binding(expr) {
                    shared += 1;
                } else if concurrent(expr) {
                    raced += 1;
                } else if changed_input {
                    mutated += 1;
                } else if dropped_quirk(expr) {
                    dropped += 1;
                } else {
                    divergences.push(json!({
                        "expr": expr,
                        "input": input,
                        "jlens": {"error": actual["error"], "details": ours},
                        "jsonata-js": {"error": expected["error"], "details": theirs},
                    }));
                }
            }
        } else if same(&js_key_order(&actual), expected) {
            ordered += 1;
        } else if splitting_regex(expr, input.map(|i| &inputs[i])) {
            split += 1;
        } else if regex_before_default(expr) {
            mangled += 1;
        } else if actual["error"].is_string() && expected["error"].is_string() && concurrent(expr) {
            raced += 1;
        } else if concurrent_binding(expr) {
            shared += 1;
        } else if changed_input {
            mutated += 1;
        } else if sequence_flag(expr, &actual, expected, &evaluate) {
            flagged += 1;
        } else if dropped_quirk(expr) || undefined_key(expr, expected, &evaluate) {
            dropped += 1;
        } else if exact_base_digits(expr, &actual, expected) {
            exact += 1;
        } else if overflowed_in_js(&actual, expected)
            || rounded_past_infinity(expr, &actual, expected)
            || no_date_written(expr, &actual, expected)
            || date_read_back(expr, &actual, expected, &evaluate)
            || infinity_unseen(expr, &actual, expected, &evaluate)
        {
            // jlens raises D1001 where a number overflows to infinity (`1 / 0`), which
            // jsonata-js passes on: to its result, where JSON writes `null`, or to an operator
            // that raises D1001 or another error later. `$fromMillis` raises it for NaN (from
            // `$toMillis` given a date that does not exist) and for a date beyond JavaScript's
            // range, which jsonata-js writes as "NaN". `$round` to a precision whose shift
            // overflows (`$round(3, 1e3)`) gives NaN in jsonata-js, `null` in JSON, and the
            // number unchanged in jlens (compatibility.md). A picture of `$fromMillis` that
            // writes no part of the date shows no "NaN" in jsonata-js's text, nor does a text
            // that `$toMillis` reads back, nor an infinity that is only looked into, compared,
            // counted or bound (`(1 / 0).a`).
            overflowed += 1;
        } else if timezone_nan(expr, &actual, expected, &evaluate) {
            // jlens raises D3150 where `$fromMillis` or `$now` is given a timezone that is not a
            // number, which jsonata-js reads as NaN and writes as "NaN" in every component, or
            // goes past to an error of its own, or to an answer that shows none of it.
            timezone += 1;
        } else {
            divergences.push(json!({
                "expr": expr,
                "input": input,
                "jlens": actual,
                "jsonata-js": expected,
            }));
        }
    }

    for d in divergences.iter().take(PRINTED) {
        println!("{}", d["expr"].as_str().unwrap_or_default());
        println!("  input:      {}", d["input"]);
        println!("  jlens:      {}", d["jlens"]);
        println!("  jsonata-js: {}\n", d["jsonata-js"]);
    }
    println!(
        "{count} cases (seed {seed}): {agreed} agree, {} differ",
        divergences.len()
    );
    println!(
        "skipped: {limits} (limits), {crashed} (jsonata-js crashed), {hung} (jsonata-js hung), \
         {ordered} (order of integer keys), \
         {split} (jsonata-js split a character), {mangled} (regex left of ?? or ?:), \
         {raced} (concurrent errors), {shared} (name shared by concurrent items), \
         {mutated} (jsonata-js changed its input), {flagged} (sequence as context), \
         {dropped} (dropped quirk), \
         {overflowed} (number out of range), \
         {exact} (exact digits of $formatBase), {timezone} (timezone not a number)"
    );
    println!(
        "told otherwise, among those that agree: {applied} (error placed at ~>), \
         {quoted} (function in a message)"
    );
    if !divergences.is_empty() {
        let path = dir.join("divergences.json");
        fs::write(&path, serde_json::to_string_pretty(&divergences)?)?;
        bail!(
            "jlens and jsonata-js differ; all divergences are in {}",
            path.display()
        );
    }
    Ok(())
}

pub(crate) fn flag(args: &[String], name: &str) -> Result<Option<u64>> {
    match args.iter().position(|a| a == name) {
        None => Ok(None),
        Some(i) => {
            let value = args
                .get(i + 1)
                .with_context(|| format!("{name} needs a value"))?;
            let n = value
                .parse()
                .with_context(|| format!("{name} takes a non-negative integer, not {value:?}"))?;
            Ok(Some(n))
        }
    }
}

/// The outcome of an evaluation in the form the jsonata-js runner writes, and the details of its
/// error.
type Outcome = (JsonValue, Option<JsonValue>);

/// The outcomes of each case in jlens, against its input and against a document of it. The
/// processors share the cases.
fn answers(
    cases: &[(String, Option<usize>)],
    inputs: &[JsonValue],
    bindings: &Bindings,
    options: &Options,
) -> Vec<(Outcome, Outcome)> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(THREADS));
    let answer = |(expr, input): &(String, Option<usize>)| {
        let input = input.map(|i| &inputs[i]);
        (
            written(evaluated(expr, input, bindings, options)),
            written(evaluated_document(expr, input, bindings, options)),
        )
    };
    std::thread::scope(|scope| {
        let parts: Vec<_> = cases
            .chunks(cases.len().div_ceil(threads).max(1))
            .map(|part| scope.spawn(move || part.iter().map(answer).collect::<Vec<_>>()))
            .collect();
        parts
            .into_iter()
            .flat_map(|part| part.join().expect("no case panics"))
            .collect()
    })
}

/// A case evaluated in jlens.
fn evaluated(
    expr: &str,
    input: Option<&JsonValue>,
    bindings: &Bindings,
    options: &Options,
) -> jlens_core::Result<Option<JsonValue>> {
    Expression::compile(expr)?.evaluate_with(input, bindings, options)
}

/// [`evaluated`], against a document.
fn evaluated_document(
    expr: &str,
    input: Option<&JsonValue>,
    bindings: &Bindings,
    options: &Options,
) -> jlens_core::Result<Option<JsonValue>> {
    let document = input.map_or_else(Document::undefined, Document::new);
    Expression::compile(expr)?.evaluate_document(&document, bindings, options)
}

fn written(result: jlens_core::Result<Option<JsonValue>>) -> Outcome {
    match result {
        Ok(Some(value)) => (json!({ "value": value }), None),
        Ok(None) => (json!({ "undefined": true }), None),
        Err(err) => (json!({ "error": err.code() }), Some(details(&err))),
    }
}

/// The position, the token, the message and the values of an error, as the runner writes them.
fn details(err: &jlens_core::Error) -> JsonValue {
    let mut details = json!(err);
    if let Some(details) = details.as_object_mut() {
        details.retain(|key, _| !matches!(key.as_str(), "code" | "span"));
        // The runner gives them in another order.
        details.sort_keys();
    }
    details
}

fn is_limit(outcome: &JsonValue) -> bool {
    outcome["error"]
        .as_str()
        .is_some_and(|code| LIMIT_CODES.contains(&code))
}

/// Whether an error is one that jlens places at a `~>`, and names by the function it applies, where
/// jsonata-js leaves it to the call around, or without a place: all the rest that it tells agrees.
fn at_apply(expr: &str, ours: &JsonValue, theirs: &JsonValue) -> bool {
    let rest = |details: &JsonValue| {
        let mut rest = details.clone();
        if let Some(rest) = rest.as_object_mut() {
            rest.retain(|key, _| !matches!(key.as_str(), "position" | "token" | "message"));
        }
        rest
    };
    ours["position"].as_u64().is_some_and(|position| {
        let end = jlens_core::Offsets::new(expr).to_byte(position as usize);
        expr[..end].ends_with("~>")
    }) && same(&rest(ours), &rest(theirs))
}

/// Whether two errors differ only in that jsonata-js's message writes a function as the
/// JavaScript object that holds it, where jlens leaves it out.
fn function_quoted(ours: &JsonValue, theirs: &JsonValue) -> bool {
    let but_message = |details: &JsonValue| {
        let mut rest = details.clone();
        let message = rest.as_object_mut().and_then(|o| o.remove("message"));
        (rest, message)
    };
    let ((ours, _), (theirs, message)) = (but_message(ours), but_message(theirs));
    let message = message.as_ref().and_then(JsonValue::as_str);
    message.is_some_and(|m| {
        m.contains(r#""_jsonata_function":true"#) || m.contains(r#""_jsonata_lambda":true"#)
    }) && same(&ours, &theirs)
}

/// Whether `expr` has a regular expression literal that may match half of a character outside
/// the BMP, and such a character is in `expr` or `input`. A jsonata-js pattern matches UTF-16
/// code units, so a negated class, `.`, `\S`, `\W`, `\D`, `\B` or a match of the empty string
/// can stop inside `𝄞`, where jlens's matches whole characters. The runner sees the difference only when
/// a lone surrogate reaches the result; here it need not (`$replace('𝄞', /[^a]/, '-')` is `--`
/// in jsonata-js, `-` in jlens).
fn splitting_regex(expr: &str, input: Option<&JsonValue>) -> bool {
    let astral = |text: &str| text.chars().any(|c| c > '\u{FFFF}');
    if !astral(expr) && !input.is_some_and(|i| astral(&i.to_string())) {
        return false;
    }
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        if let NodeKind::Regex { pattern, .. } = &node.kind {
            let mut escaped = false;
            let mut previous = '\0';
            for c in pattern.chars() {
                found |= if escaped {
                    matches!(c, 'S' | 'W' | 'D' | 'B')
                } else {
                    matches!(c, '.' | '?' | '*') || (c == '^' && previous == '[')
                };
                escaped = !escaped && c == '\\';
                previous = c;
            }
        }
    });
    found
}

/// Whether `expr` has a regular expression literal on the left of `??` or `?:`. The jsonata-js
/// parser copies that side through JSON, which turns the regex into `{}`: the expression then
/// hangs (counted as such) or gives another result.
fn regex_before_default(expr: &str) -> bool {
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        if let NodeKind::Fallback { lhs, .. } = &node.kind {
            lhs.walk(&mut |n: &Node| found |= matches!(n.kind, NodeKind::Regex { .. }));
        }
    });
    found
}

/// Whether jsonata-js evaluates parts of `expr` concurrently: the items of an array constructor
/// and the values of an object constructor (`Promise.all`). When two of them fail, the error it
/// reports is the one raised first in its asynchronous schedule, not necessarily the first in
/// order, which jlens reports.
fn concurrent(expr: &str) -> bool {
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        found |= match &node.kind {
            NodeKind::Array { items } => items.len() > 1,
            // One pair makes several groups when the input is an array.
            NodeKind::Object { .. } => true,
            _ => node.attrs().group.is_some(),
        };
    });
    found
}

/// Whether one item of a constructor that jsonata-js evaluates concurrently binds a name that
/// another item reads or binds. What the other item sees depends on how many asynchronous steps
/// each takes (`($x := 1; [$x := 5, $x])` is `[5, 1]`, and `[5, 5]` with `0 + $x`); jlens
/// evaluates the items in order. The items of an array, and the values of an object, whose keys
/// jsonata-js evaluates in order first.
fn concurrent_binding(expr: &str) -> bool {
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        let values = |pairs: &'_ [(Node, Node)]| shared_name(pairs.iter().map(|(_, v)| v));
        found |= match &node.kind {
            NodeKind::Array { items } => shared_name(items.iter()),
            NodeKind::Object { pairs } => values(pairs),
            _ => false,
        } || node
            .attrs()
            .group
            .as_ref()
            .is_some_and(|g| values(&g.pairs));
    });
    found
}

/// Whether one of `items` binds, in the frame they share, a name that another mentions.
fn shared_name<'a>(items: impl Iterator<Item = &'a Node>) -> bool {
    let items: Vec<&Node> = items.collect();
    items.iter().enumerate().any(|(i, item)| {
        let mut bound = Vec::new();
        bound_names(item, &mut bound);
        items.iter().enumerate().any(|(j, other)| {
            let mut found = false;
            if i != j {
                other.walk(&mut |n: &Node| {
                    found |= matches!(&n.kind, NodeKind::Variable { name, .. } if bound.contains(&name.as_str()));
                });
            }
            found
        })
    })
}

/// The names `node` binds in the frame it is evaluated in: a block that binds has a frame of its
/// own, and so has a lambda's call, but their stages and group bind in the frame around them.
fn bound_names<'a>(node: &'a Node, names: &mut Vec<&'a str>) {
    match &node.kind {
        NodeKind::Block { .. } | NodeKind::Lambda(_) => {
            return node.for_each_attr_child(|c| bound_names(c, names));
        }
        NodeKind::Bind { lhs, .. } => {
            if let NodeKind::Variable { name, .. } = &lhs.kind {
                names.push(name);
            }
        }
        _ => {}
    }
    node.for_each_child(|c| bound_names(c, names));
}

/// Whether jsonata-js's result is jlens's with `true` items added, and `expr` has a wildcard. An
/// array that jsonata-js builds from a path carries the own property `sequence: true`, and its
/// wildcard enumerates the properties of an array item, flag included
/// (`$map([1, 2], function($e){ items.$ }).*`).
///
/// Without a context, the flag need not reach the result: a path whose first step is an array
/// constructor evaluates it on the sequence `[undefined]`, so a wildcard in it gives
/// `[undefined, true]`, and the path goes on where jlens's stops at `[]` (`[*].price` is
/// `undefined` in jsonata-js, `[]` in jlens). `$not()` in it takes that sequence for its
/// argument, which is not `undefined`, and gives `true` (`[$not()].a` is `undefined` in
/// jsonata-js, `[]` in jlens). The context is undefined without an input, and with one in a
/// predicate on nothing, which both engines evaluate once on `undefined`
/// (`nothing[1 * [*].price]`). Such a case counts too, whatever the outcomes.
///
/// Nor does it reach the result from a predicate, which it makes true
/// (`$map(['a'], function($e){ $filter([0], function($e){ false }) })[*]` is `[]` in jsonata-js,
/// and undefined in jlens). With `true` after the items of one wildcard, jlens gives (`evaluate`)
/// what jsonata-js gave (0.41 #12).
fn sequence_flag(
    expr: &str,
    actual: &JsonValue,
    expected: &JsonValue,
    evaluate: &dyn Fn(&str) -> JsonValue,
) -> bool {
    if sequence_first(expr) {
        return true;
    }
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut wildcards = Vec::new();
    compiled.ast().root.walk(&mut |node: &Node| {
        if matches!(node.kind, NodeKind::Wildcard) {
            wildcards.push(node.span);
        }
    });
    if let (Some(actual), Some(expected)) =
        (actual["value"].as_array(), expected["value"].as_array())
        && !wildcards.is_empty()
    {
        let unflagged: Vec<JsonValue> = expected.iter().filter(|v| **v != true).cloned().collect();
        if unflagged.len() != expected.len()
            && same(&JsonValue::Array(unflagged), &actual.clone().into())
        {
            return true;
        }
    }
    wildcards.iter().any(|span| {
        let flagged = format!(
            "{}($append(*, true)){}",
            &expr[..span.start],
            &expr[span.end..]
        );
        same(&evaluate(&flagged), expected)
    })
}

/// Whether `expr` has a path whose first step is an array constructor with a wildcard, or a
/// `$not` given no argument, in it.
fn sequence_first(expr: &str) -> bool {
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        if let NodeKind::Path { steps, .. } = &node.kind
            && steps.first().is_some_and(|s| s.attrs().cons_array)
        {
            steps[0].walk(&mut |n: &Node| {
                found |= match &n.kind {
                    NodeKind::Wildcard => true,
                    NodeKind::Function { procedure, args } => {
                        args.is_empty()
                            && matches!(&procedure.kind, NodeKind::Variable { name, .. } if name == "not")
                    }
                    _ => false,
                }
            });
        }
    });
    found
}

/// Whether `expr` may meet a jsonata-js quirk that jlens dropped (see "Differences" in
/// `docs/src/language/compatibility.md`): a regex literal, alone or in a block or an array
/// constructor, applied with `~>` to anything but a string literal, which jsonata-js matches as
/// JavaScript's `String(value)`; `$substringBefore` or `$substringAfter`
/// whose `chars` is not a string literal, which jsonata-js searches as "undefined" when missing;
/// `$replace` whose replacement is neither a string literal nor a lambda, which jsonata-js
/// writes as "undefined" when missing; and an order-by after a step that binds `@`, `#` or an
/// ancestor, binding a position (`#$j`), which jsonata-js leaves unbound. And
/// `$fromMillis` with a computed picture, where a marker with an unknown component and a
/// presentation gives jsonata-js the text "undefined" and jlens `D3132`. And a left side of `??`
/// or `?:` that binds, in the frame it is evaluated in, a name it reads: jsonata-js evaluates
/// that side twice, so the second sees the first's binding
/// (`$count($x := [$x, 1]) ?: 0` is 5 there, 4 in jlens).
fn dropped_quirk(expr: &str) -> bool {
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        found |= match &node.kind {
            NodeKind::Path { steps, .. } => steps.iter().enumerate().any(|(ii, step)| {
                matches!(step.kind, NodeKind::Sort { .. })
                    && steps[..ii].iter().any(|s| s.attrs().tuple)
                    && step.attrs().index.is_some()
            }),
            NodeKind::Apply { lhs, rhs } => gives_regex(rhs) && !string_literal(lhs),
            NodeKind::Function { procedure, args } => match &procedure.kind {
                NodeKind::Variable { name, .. }
                    if name == "substringBefore" || name == "substringAfter" =>
                {
                    !args.get(1).is_some_and(string_literal)
                }
                // The replacement, third or, with the input as the string, second: neither a
                // string literal nor a lambda may be missing, which jsonata-js writes as
                // "undefined" (or fails on, given a regex) and jlens as nothing.
                NodeKind::Variable { name, .. } if name == "replace" => args
                    .get(2)
                    .or(args.get(1).filter(|_| args.len() == 2))
                    .is_some_and(|a| !string_literal(a) && !matches!(a.kind, NodeKind::Lambda(_))),
                NodeKind::Variable { name, .. } if name == "fromMillis" => {
                    args.get(1).is_some_and(|a| !string_literal(a))
                }
                _ => false,
            },
            NodeKind::Lambda(def) => tail_fallback_call(&def.body),
            NodeKind::Fallback { lhs, .. } => {
                let mut bound = Vec::new();
                bound_names(lhs, &mut bound);
                !bound.is_empty() && reads_any(lhs, &bound)
            }
            _ => false,
        };
    });
    found
}

/// Whether jsonata-js looked up the key "undefined", as `$lookup` does there for one that is
/// undefined and jlens does not (compatibility.md): with that key for each call of `$lookup` that
/// is given none, jlens gives (`evaluate`) what jsonata-js gave (0.41 #12).
fn undefined_key(expr: &str, expected: &JsonValue, evaluate: &dyn Fn(&str) -> JsonValue) -> bool {
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut written: Vec<(usize, &str)> = Vec::new();
    compiled.ast().root.walk(&mut |node: &Node| {
        if let NodeKind::Function { procedure, args } = &node.kind
            && matches!(&procedure.kind, NodeKind::Variable { name, .. } if name == "lookup")
            && let Some(key) = args.get(1).or(args.first())
        {
            written.push((key.span.start, "(("));
            written.push((key.span.end, ") ?? 'undefined')"));
        }
    });
    written.sort_by_key(|(at, _)| *at);
    let mut named = String::new();
    let mut from = 0;
    for (at, text) in &written {
        named += &expr[from..*at];
        named += text;
        from = *at;
    }
    named += &expr[from..];
    !written.is_empty() && same(&evaluate(&named), expected)
}

/// Whether `node` reads one of `names`, other than as the target of a binding.
fn reads_any(node: &Node, names: &[&str]) -> bool {
    match &node.kind {
        NodeKind::Variable { name, .. } => names.contains(&name.as_str()),
        NodeKind::Bind { rhs, .. } => reads_any(rhs, names),
        _ => {
            let mut found = false;
            node.for_each_child(|c| found |= reads_any(c, names));
            found
        }
    }
}

/// Whether `node` is a string literal that nothing filters or groups: `''[false]` is undefined,
/// which jsonata-js turns into the text "undefined" where a quirk above reads it.
fn string_literal(node: &Node) -> bool {
    matches!(node.kind, NodeKind::String { .. })
        && node.attrs().stages.is_empty()
        && node.attrs().predicate.is_empty()
        && node.attrs().group.is_none()
}

/// Whether `node` is a regex literal, or a block that ends with one or an array constructor of
/// one (`(/a/)`, `[/a/][0]`), which jsonata-js reads since its pull request #860.
fn gives_regex(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Regex { .. } => true,
        NodeKind::Block { exprs, .. } => exprs.last().is_some_and(gives_regex),
        NodeKind::Array { items } => matches!(&items[..], [item] if gives_regex(item)),
        _ => false,
    }
}

/// Whether a `??` or `?:` in tail position of `node`, a lambda's body, has a call in tail
/// position of its left side. jsonata-js evaluates that side twice, the second time as a tail
/// call, whose built-in that takes the context gets null when a built-in calls the lambda back:
/// on an object, `$map('x', function($e){ $boolean() ?? 1 })` is `false` there, `true` in jlens,
/// which evaluates that side once, as `$boolean()` alone is outside a lambda.
fn tail_fallback_call(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Condition {
            then, otherwise, ..
        } => tail_fallback_call(then) || otherwise.as_deref().is_some_and(tail_fallback_call),
        NodeKind::Fallback { lhs, rhs, .. } => {
            tail_call(lhs) || tail_fallback_call(lhs) || tail_fallback_call(rhs)
        }
        NodeKind::Block { exprs, .. } => exprs.last().is_some_and(tail_fallback_call),
        _ => false,
    }
}

/// Whether `node` is a call, or ends in one through a block, a condition, `??` or `?:`.
fn tail_call(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Function { .. } => true,
        NodeKind::Condition {
            then, otherwise, ..
        } => tail_call(then) || otherwise.as_deref().is_some_and(tail_call),
        NodeKind::Fallback { lhs, rhs, .. } => tail_call(lhs) || tail_call(rhs),
        NodeKind::Block { exprs, .. } => exprs.last().is_some_and(tail_call),
        _ => false,
    }
}

/// Whether jlens wrote the exact digits of `$formatBase` where jsonata-js did not: from 2^53, in a
/// radix that is not a power of two, jsonata-js writes zeros below the number's precision, so
/// the results differ only where jsonata-js has a zero.
fn exact_base_digits(expr: &str, actual: &JsonValue, expected: &JsonValue) -> bool {
    let (jlens, js) = (actual.to_string(), expected.to_string());
    expr.contains("$formatBase(")
        && jlens.len() == js.len()
        && jlens
            .bytes()
            .zip(js.bytes())
            .all(|(a, b)| a == b || b == b'0')
}

/// Whether jlens raised D1001 where jsonata-js shows what an infinity or a NaN leaves: an
/// error of its own, or a value holding `null` (as JSON writes both) or a date it could not
/// write (`nan_text`). jsonata-js giving a value where none of them shows is a divergence.
fn overflowed_in_js(actual: &JsonValue, expected: &JsonValue) -> bool {
    actual["error"] == "D1001"
        && (expected["error"].is_string()
            || expected
                .get("value")
                .is_some_and(|v| holds(v, &|v| v.is_null() || nan_text(v))))
}

/// Whether jlens raised D1001 where jsonata-js gave a text, from an expression that calls
/// `$fromMillis` with a picture that writes no part of the date: a NaN or a date out of range,
/// which jsonata-js writes as "NaN" in every component (`overflowed_in_js`), shows nowhere in
/// the "+00:00" or "GMT-03:30" of `'[Z01:01]'` or `'[z]'`, nor in a picture without markers
/// (0.40 #46).
fn no_date_written(expr: &str, actual: &JsonValue, expected: &JsonValue) -> bool {
    if actual["error"] != "D1001"
        || !expected
            .get("value")
            .is_some_and(|v| holds(v, &|v| v.is_string()))
    {
        return false;
    }
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut found = false;
    compiled.ast().root.walk(&mut |node: &Node| {
        if let NodeKind::Function { procedure, args } = &node.kind
            && matches!(&procedure.kind, NodeKind::Variable { name, .. } if name == "fromMillis")
            && let Some(NodeKind::String { value }) = args.get(1).map(|picture| &picture.kind)
        {
            found |= zone_markers_alone(value);
        }
    });
    found
}

/// Whether jlens raised D1001 for a date that `$toMillis` would have read back in jsonata-js: its
/// `$fromMillis` writes a NaN as "0NaN-NaN-NaN", which no picture matches, so that
/// `$toMillis($fromMillis(…), …)` is undefined there and the NaN shows nowhere (0.40 #67). With
/// `()`, which is undefined, in the call's place, jlens gives (`evaluate`) what jsonata-js gave.
fn date_read_back(
    expr: &str,
    actual: &JsonValue,
    expected: &JsonValue,
    evaluate: &dyn Fn(&str) -> JsonValue,
) -> bool {
    if actual["error"] != "D1001" || expected["error"].is_string() {
        return false;
    }
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let call = |node: &Node, called: &str| match &node.kind {
        NodeKind::Function { procedure, .. } => {
            matches!(&procedure.kind, NodeKind::Variable { name, .. } if name == called)
        }
        _ => false,
    };
    let mut spans = Vec::new();
    compiled.ast().root.walk(&mut |node: &Node| {
        if let NodeKind::Function { args, .. } = &node.kind
            && call(node, "toMillis")
            && args.first().is_some_and(|date| call(date, "fromMillis"))
        {
            spans.push(node.span);
        }
    });
    spans.iter().any(|span| {
        let without = format!("{}(){}", &expr[..span.start], &expr[span.end..]);
        same(&evaluate(&without), expected)
    })
}

/// Whether jlens raised D1001 for a number that overflowed of which jsonata-js's answer shows
/// nothing, as the infinity it passes on was only looked into, compared, counted or bound there
/// (0.40 #81): `(1 / 0).a` is undefined, since a number has no fields. With a number near the
/// largest, of the sign that the operands give, in the place of one arithmetic operator, jlens
/// gives (`evaluate`) what jsonata-js gave.
fn infinity_unseen(
    expr: &str,
    actual: &JsonValue,
    expected: &JsonValue,
    evaluate: &dyn Fn(&str) -> JsonValue,
) -> bool {
    if actual["error"] != "D1001" || expected["error"].is_string() {
        return false;
    }
    let Ok(compiled) = Expression::compile(expr) else {
        return false;
    };
    let mut finite = Vec::new();
    compiled.ast().root.walk(&mut |node: &Node| {
        let NodeKind::Binary { op, lhs, rhs } = &node.kind else {
            return;
        };
        let below_zero = |side: &Node| format!("(({}) < 0)", &expr[side.span.start..side.span.end]);
        let negative = match op {
            BinaryOp::Add | BinaryOp::Sub => below_zero(lhs),
            BinaryOp::Mul | BinaryOp::Div => format!("{} != {}", below_zero(lhs), below_zero(rhs)),
            _ => return,
        };
        finite.push(format!(
            "{}({negative} ? -1e308 : 1e308){}",
            &expr[..node.span.start],
            &expr[node.span.end..]
        ));
    });
    finite.iter().any(|expr| same(&evaluate(expr), expected))
}

/// Whether every marker of a date picture is the time zone's, `[Z…]` or `[z…]`; `[[` is a
/// bracket of the text.
fn zone_markers_alone(picture: &str) -> bool {
    let mut chars = picture.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '[' {
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            continue;
        }
        let marker: String = chars.by_ref().take_while(|&c| c != ']').collect();
        if !matches!(marker.trim_start().chars().next(), Some('Z' | 'z')) {
            return false;
        }
    }
    true
}

/// Whether jlens raised D3150 for a timezone that is not a number, from an expression that calls
/// `$fromMillis` or `$now`, where jsonata-js wrote the NaN date (`nan_text`), or went on to raise
/// an error of its own later, as `overflowed_in_js` takes for D1001: `$x.($fromMillis('', 'x'))`
/// over `[1, 'two']` is D3150 at `1` in jlens, T0411 at `'two'` in jsonata-js. Or whose answer
/// shows none of it, as from a picture without a component (`$fromMillis(0, 'a', 'x')` is "a"):
/// with +00:00 for such a time zone, jlens gives (`evaluate`) what jsonata-js gave (0.41 #12).
fn timezone_nan(
    expr: &str,
    actual: &JsonValue,
    expected: &JsonValue,
    evaluate: &dyn Fn(&str) -> JsonValue,
) -> bool {
    actual["error"] == "D3150"
        && (expr.contains("$fromMillis(") || expr.contains("$now("))
        && (expected["error"].is_string()
            || expected.get("value").is_some_and(|v| holds(v, &nan_text))
            || same(&evaluate(&format!("{IN_UTC}{expr})")), expected))
}

/// A block, less its last expression, in which `$fromMillis` and `$now` take a time zone that is
/// not a number for +00:00.
const IN_UTC: &str = r"(
    $zone_ := function($z){ $exists($z) and $not($contains($z, /^\s*[-+]?\d/)) ? '0000' : $z };
    $from_ := $fromMillis;
    $now_ := $now;
    $fromMillis := function($n, $p, $z)<n-s?s?:s>{ $from_($n, $p, $zone_($z)) };
    $now := function($p, $z)<s?s?:s>{ $now_($p, $zone_($z)) };
    ";

/// Whether `value` is a string jsonata-js writes for a NaN or an infinity: with `NaN` or
/// `Infinity` in it, the numbers of a NaN date, or without a letter or a digit, where a NaN
/// date's names, words and roman numerals were written as empty strings (`"||||"`).
fn nan_text(value: &JsonValue) -> bool {
    value.as_str().is_some_and(|s| {
        s.contains("NaN") || s.contains("Infinity") || !s.chars().any(char::is_alphanumeric)
    })
}

/// Whether `value`, or a value inside it (an item, a field's value), meets `test`.
fn holds(value: &JsonValue, test: &dyn Fn(&JsonValue) -> bool) -> bool {
    test(value)
        || match value {
            JsonValue::Array(items) => items.iter().any(|v| holds(v, test)),
            JsonValue::Object(fields) => fields.values().any(|v| holds(v, test)),
            _ => false,
        }
}

/// Whether jsonata-js gave `null` where jlens gave a number, from an expression that calls
/// `$round`.
fn rounded_past_infinity(expr: &str, actual: &JsonValue, expected: &JsonValue) -> bool {
    expr.contains("$round(")
        && expected.get("value").is_some_and(JsonValue::is_null)
        && actual["value"].is_number()
}

/// JSON equality, where numbers are compared as floating-point values (jsonata-js writes `1`
/// for the `1.0` jlens may hold) and the keys of an object must come in the same order.
fn same(a: &JsonValue, b: &JsonValue) -> bool {
    match (a, b) {
        (JsonValue::Number(x), JsonValue::Number(y)) => x.as_f64() == y.as_f64(),
        (JsonValue::Array(x), JsonValue::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same(x, y))
        }
        (JsonValue::Object(x), JsonValue::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((kx, vx), (ky, vy))| kx == ky && same(vx, vy))
        }
        _ => a == b,
    }
}

/// `value` with the keys of each object where JavaScript puts them: the integer keys first,
/// ascending, then the others in their order. jlens keeps the order of insertion. It holds for
/// arrays and objects that `$string` wrote, in a string or a key.
fn js_key_order(value: &JsonValue) -> JsonValue {
    match value {
        JsonValue::Array(items) => items.iter().map(js_key_order).collect(),
        JsonValue::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(key, _)| array_index(key).unwrap_or(u64::MAX));
            fields
                .into_iter()
                .map(|(key, value)| (js_key_order_written(key), js_key_order(value)))
                .collect()
        }
        JsonValue::String(text) => JsonValue::String(js_key_order_written(text)),
        _ => value.clone(),
    }
}

/// `text` with the keys of each array or object written in it, as [`js_key_order`] puts them:
/// the whole text, or a part of it, as a template string writes one between others
/// (`«a {{'3': 1, '2.5': 2}}»`).
fn js_key_order_written(text: &str) -> String {
    let mut ordered = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(['{', '[']) {
        ordered.push_str(&rest[..start]);
        rest = &rest[start..];
        let mut values = serde_json::Deserializer::from_str(rest).into_iter::<JsonValue>();
        match values.next() {
            Some(Ok(value)) => {
                ordered.push_str(&js_key_order(&value).to_string());
                rest = &rest[values.byte_offset()..];
            }
            _ => {
                ordered.push_str(&rest[..1]);
                rest = &rest[1..];
            }
        }
    }
    ordered.push_str(rest);
    ordered
}

/// The number `key` writes, if JavaScript takes it for an array index: 0 to 2^32 - 2, written as
/// JavaScript would write it.
fn array_index(key: &str) -> Option<u64> {
    let index: u64 = key.parse().ok()?;
    (index < u64::from(u32::MAX) && index.to_string() == key).then_some(index)
}

/// The input documents; a case uses one of them, or none.
fn inputs() -> Vec<JsonValue> {
    vec![
        json!({
            "a": {"b": [1, 2, {"b": "x"}]},
            "items": [{"price": 2, "a": "p"}, {"price": 3.5, "a": null}, {"price": "4"}],
            "s": "hello 𝄞",
            "n": 7
        }),
        json!([1, 2.5, "3", null, true, {"a": 1}, [4, [5]]]),
        json!("text"),
        json!({"a": [{"b": 1}, {"b": [2, 3]}], "price": 10, "items": []}),
    ]
}

fn variables() -> JsonValue {
    json!({"x": [1, "two", null], "n": 0.1})
}

#[rustfmt::skip]
const LEAVES: &[&str] = &[
    "a", "b", "items", "price", "s", "n", "$", "$$", "$x", "$n", "1", "0", "3", "-2.5", "0.1",
    "1e3", "'s'", "''", "'12'", "true", "false", "null", "[]", "{}", "items.price", "a.b",
    "$x[1]", "$[0]", "*", "**", "$y", "$z", "$w", "$e",
];

/// The names an expression binds: a parameter of the lambdas below, a name of no parameter, a
/// variable of the host.
const BOUND: &[&str] = &["$y", "$z", "$w", "$x"];

const STEPS: &[&str] = &["a", "b", "items", "price", "s", "n", "$", "*", "$string()"];

#[rustfmt::skip]
const OPERATORS: &[&str] = &[
    "+", "-", "*", "/", "%", "=", "!=", "<", "<=", ">", ">=", "and", "or", "in", "&", "..", "??",
    "?:",
];

/// Built-in functions whose results do not depend on the clock or on chance.
#[rustfmt::skip]
const FUNCTIONS: &[&str] = &[
    "$string", "$number", "$sum", "$count", "$max", "$min", "$average", "$keys", "$values",
    "$reverse", "$sort", "$distinct", "$uppercase", "$lowercase", "$trim", "$pad", "$length",
    "$boolean", "$not", "$exists", "$type", "$abs", "$floor", "$ceil", "$round", "$power",
    "$sqrt", "$append", "$spread", "$merge", "$lookup", "$substring", "$substringBefore",
    "$substringAfter", "$split", "$join", "$contains", "$replace", "$formatNumber",
    "$formatBase", "$formatInteger", "$parseInteger", "$fromMillis", "$toMillis", "$zip",
    "$single", "$base64encode", "$encodeUrlComponent", "$assert", "$error", "$match",
    "$base64decode", "$encodeUrl", "$decodeUrl", "$decodeUrlComponent",
];

/// Strings for the functions that read text: matched by the patterns below, or decoded.
#[rustfmt::skip]
const TEXTS: &[&str] = &[
    "s", "'banana'", "'Hello World'", "'a1 b22 c333'", "'aabbcc'", "'tic-tac-toe'",
    r"'line1\nline2'", "''", "'%E2%82%AC%20x'", "'%zz'", "'aGVsbG8='", "'4pyTIOKCrA=='", "'x y'",
];

/// Regular expression literals, none of them catastrophic. `/x?/` matches the empty string,
/// which `$replace` and `$split` treat apart.
#[rustfmt::skip]
const REGEXES: &[&str] = &[
    "/l+/", "/o/i", "/[aeiou]/", r"/(\w)(\w)/", r"/\d+/", "/^h/im", r"/\s/", r"/(.)\1/",
    "/[^a-z ]/", "/b(an)*a/", "/x?/", "/𝄞/", "/e|o/", r"/\bt/", "/a.c/", "/^line/m",
];

/// Replacements for `$replace`: group references, a literal `$`, a group that does not exist.
#[rustfmt::skip]
const REPLACEMENTS: &[&str] = &[
    "'$0'", "'<$1>'", "'$$'", "'$2$1'", "'x'", "''", "'$9'", "'$12'",
    "function($m){ $uppercase($m.match) }", "function($m){ $m.groups[0] }",
    "function($m){ $string($m.index) }",
];

#[rustfmt::skip]
const NUMBERS: &[&str] = &[
    "0", "7", "21", "-42", "3.7", "1999", "1234.5678", "-0.5", "0.000123", "12345678", "1e21",
];

#[rustfmt::skip]
const NUMBER_PICTURES: &[&str] = &[
    "'#,##0.00'", "'0.###'", "'0.0e0'", "'#,##0.0#;(#,##0.0#)'", "'00%'", "'#‰'", "'#,###'",
    "'000.000'", "'#0.0##'", "'#,##,##0'", "'#'", "'.00'",
];

#[rustfmt::skip]
const INTEGER_PICTURES: &[&str] = &[
    "'0'", "'000'", "'#,##0'", "'w'", "'W'", "'Ww'", "'I'", "'i'", "'a'", "'A'", "'1;o'",
    "'w;o'", "'#0'", "'01'",
];

/// Milliseconds since the epoch: the epoch, a leap day, before 1970, the last year 9999 moment.
#[rustfmt::skip]
const MILLIS: &[&str] = &[
    "0", "1700000000000", "951782400000", "-86400000", "1e12", "253402300799999", "1234",
];

#[rustfmt::skip]
const DATE_PICTURES: &[&str] = &[
    "'[Y0001]-[M01]-[D01]'", "'[H01]:[m01]:[s01].[f001]'", "'[FNn], [D1o] [MNn] [Y]'",
    "'[Y,2]-[M,2]'", "'[h]:[m01] [P]'", "'[Z01:01]'", "'[z]'", "'[d] [F1] [W] [w]'",
    "'[X0001]-W[W01]-[F1]'", "'[MNn,3-3] [Dwo] [YI]'", "'[D01]/[M01]/[Y0001] [H01]:[m01]'",
    "'[Y0001][M01][D01]'", "'[s].[f01] [f]'",
];

/// The pictures above that give the date: `$toMillis` takes the parts a picture leaves out from
/// the clock.
#[rustfmt::skip]
const FULL_DATE_PICTURES: &[&str] = &[
    "'[Y0001]-[M01]-[D01]'", "'[FNn], [D1o] [MNn] [Y]'", "'[Y,2]-[M,2]'",
    "'[X0001]-W[W01]-[F1]'", "'[MNn,3-3] [Dwo] [YI]'", "'[D01]/[M01]/[Y0001] [H01]:[m01]'",
    "'[Y0001][M01][D01]'",
];

#[rustfmt::skip]
const TIMEZONES: &[&str] = &["'+0530'", "'-0800'", "'0000'", "'+01:00'", "'-0330'"];

#[rustfmt::skip]
const DATES: &[&str] = &[
    "'2024-02-29'", "'2024-02-29T12:34:56Z'", "'2024-02-29T12:34:56.789+05:30'", "'1999'",
    "'2024-13-01'", "'not a date'",
];

/// An expression from a small grammar, at most `depth` levels deep.
fn expression(rng: &mut Rng, depth: u32) -> String {
    if depth == 0 || rng.below(4) == 0 {
        return rng.pick(LEAVES).to_owned();
    }
    let e = |rng: &mut Rng| expression(rng, depth - 1);
    let list = |rng: &mut Rng| {
        let items: Vec<String> = (0..rng.below(4)).map(|_| e(rng)).collect();
        items.join(", ")
    };
    // A path step: a literal there is a static error (`S0213`), so a name or a block.
    let step = |rng: &mut Rng| match rng.below(2) {
        0 => rng.pick(STEPS).to_owned(),
        _ => format!("({})", e(rng)),
    };
    match rng.below(25) {
        0..=2 => {
            let l = e(rng);
            let op = rng.pick(OPERATORS);
            format!("({l} {op} {})", e(rng))
        }
        3 => format!("{}[{}]", e(rng), e(rng)),
        4 => format!("{}.{}", e(rng), step(rng)),
        5 | 6 => {
            let f = rng.pick(FUNCTIONS);
            format!("{f}({})", list(rng))
        }
        7 => format!("({} ? {} : {})", e(rng), e(rng), e(rng)),
        8 => format!("[{}]", list(rng)),
        9 => format!("{{{}: {}}}", e(rng), e(rng)),
        10 => format!("($y := {}; {})", e(rng), e(rng)),
        11 => format!("($f := function($y){{ {} }}; $f({}))", e(rng), e(rng)),
        12 => format!("{}^({})", e(rng), e(rng)),
        13 => format!("{}{{{}: {}}}", e(rng), e(rng), e(rng)),
        14 => match rng.below(6) {
            0 => format!("$map({}, function($e){{ {} }})", e(rng), e(rng)),
            1 => format!("$filter({}, function($e){{ {} }})", e(rng), e(rng)),
            2 => format!("$reduce({}, function($l, $r){{ {} }})", e(rng), e(rng)),
            3 => format!("$sort({}, function($l, $r){{ {} }})", e(rng), e(rng)),
            // An object's values and keys: a body that reads them, or any expression.
            f => {
                let f = if f == 4 { "$sift" } else { "$each" };
                let body = match rng.below(5) {
                    0 => "$v".to_owned(),
                    1 => "$k".to_owned(),
                    2 => "$k & '=' & $string($v)".to_owned(),
                    3 => "$type($v) = 'number'".to_owned(),
                    _ => e(rng),
                };
                format!("{f}({}, function($v, $k){{ {body} }})", e(rng))
            }
        },
        15 => format!("items#$i[$i < 2].{}", step(rng)),
        16 => format!("items@$o.{}", step(rng)),
        17 => format!("{} ~> |items|{{'p': {}}}|", e(rng), e(rng)),
        18 => regex_call(rng, depth),
        19 => picture_call(rng, depth),
        20 => codec_call(rng, depth),
        21 => {
            let params = rng.pick(&["$y", "$y, $z"]);
            let body = unblocked(rng, depth);
            format!("($f := function({params}){{ {body} }}; $f({}))", list(rng))
        }
        22 => distinct_call(rng, depth),
        // Template strings (0.37 #8): escapes, a path step, and a part that binds a name a later
        // part reads, as the parts are evaluated in order in both engines.
        23 => match rng.below(3) {
            0 => format!(r"«a {{{}}} \{{b\}} {{{}}}»", e(rng), e(rng)),
            1 => format!("items.<<{{{}}}>>", e(rng)),
            _ => {
                let (bound, read) = binding(rng, depth);
                format!("«{{{bound}}}-{{{read}}}»")
            }
        },
        _ => constructed(rng, depth),
    }
}

/// A binding, and something that reads its name: the name, an expression that takes more steps
/// to read it, or any expression. The binding is left without a block, which would be its frame.
fn binding(rng: &mut Rng, depth: u32) -> (String, String) {
    let name = rng.pick(BOUND);
    let bound = format!("{name} := {}", expression(rng, depth - 1));
    let read = match rng.below(3) {
        0 => name.to_owned(),
        1 => format!("$string({name})"),
        _ => expression(rng, depth - 1),
    };
    (bound, read)
}

/// A lambda's body that binds in the frame of the call: the arguments are named by the function
/// until a name that is no parameter's arrives (`Vars::Call` in `eval.rs`).
fn unblocked(rng: &mut Rng, depth: u32) -> String {
    let (bound, read) = binding(rng, depth);
    let e = expression(rng, depth - 1);
    match rng.below(6) {
        0 => bound,
        // A function's arguments are evaluated in order in both engines.
        1 => format!("$append({bound}, {read})"),
        2 => format!("{e} ? {bound} : {read}"),
        3 => format!("{e}[{bound}]"),
        4 => format!("[{bound}, {read}]"),
        // A closure over the frame.
        _ => format!("$append($w := function($z){{ {e} }}, $w({read}))"),
    }
}

/// An array or object constructor with a binding in its frame, which another of its parts reads.
/// The keys of an object are evaluated in order, before its values, in both engines. Or a
/// predicate or group on a block or lambda, which binds in the frame around it (0.38 #6), here a
/// block of its own or the block that reads it.
fn constructed(rng: &mut Rng, depth: u32) -> String {
    let (bound, read) = binding(rng, depth);
    match rng.below(6) {
        0 => format!("[{bound}, {read}]"),
        1 => format!("[{read}, {bound}]"),
        2 => format!("{{'a': {bound}, 'b': {read}}}"),
        3 => {
            let name = rng.pick(BOUND);
            format!("{{{name} := $string({bound}): {read}}}")
        }
        _ => {
            let name = rng.pick(BOUND);
            let e = expression(rng, depth - 1);
            let target = match rng.below(2) {
                0 => format!("({e})"),
                _ => format!("function(){{ {e} }}"),
            };
            let attached = match rng.below(2) {
                0 => format!("{target}[{bound}]"),
                _ => format!("{target}{{'a': {bound}}}"),
            };
            let attached = match rng.below(2) {
                0 => format!("({attached})"),
                _ => attached,
            };
            format!("({name} := 0; {attached}; {read})")
        }
    }
}

/// `$distinct` over an array long enough to leave comparing items one by one: past 16 kept and 8
/// left. The items repeat, and equal ones may differ in the order of their fields or a zero's sign.
fn distinct_call(rng: &mut Rng, depth: u32) -> String {
    let n = 25 + rng.below(40);
    let m = 17 + rng.below(30);
    let item = match rng.below(9) {
        0 => format!("$e % {m}"),
        1 => format!("'k' & ($e % {m})"),
        2 => format!("{{'a': $e % {m}, 'b': [$e % 3, 's']}}"),
        3 => format!("($e % 2 = 0 ? {{'a': $e % {m}, 'b': 1}} : {{'b': 1, 'a': $e % {m}}})"),
        4 => format!("[$e % {m}, {{'c': ($e % 2 - 0.5) * 0}}]"),
        // First fields that tell few items apart, or none, and an item that lacks them.
        5 => format!("{{'g': $e % 3, 'b': [$e % {m}]}}"),
        6 => format!("{{'g': 's', 'b': {{'c': $e % {m}}}}}"),
        7 => format!("($e = 30 ? [$e] : {{'a': $e % {m}, 'b': [1]}})"),
        _ => expression(rng, depth - 1),
    };
    format!("$distinct($map([1..{n}], function($e){{ {item} }}))")
}

/// One of the given strings, or now and then any expression.
fn either(rng: &mut Rng, items: &[&'static str], depth: u32) -> String {
    if rng.below(5) == 0 {
        expression(rng, depth - 1)
    } else {
        rng.pick(items).to_owned()
    }
}

/// A function that takes a regular expression, applied to a text.
fn regex_call(rng: &mut Rng, depth: u32) -> String {
    let text = either(rng, TEXTS, depth);
    let regex = rng.pick(REGEXES);
    // A block or an array constructor that starts with the regex (jsonata-js#860).
    let regex = match rng.below(8) {
        0 => format!("({regex})"),
        1 => format!("[{regex}][0]"),
        _ => regex.to_string(),
    };
    let limit = |rng: &mut Rng| match rng.below(3) {
        0 => String::new(),
        _ => format!(", {}", either(rng, &["0", "1", "2", "-1"], depth)),
    };
    match rng.below(6) {
        0 => format!("$match({text}, {regex}{})", limit(rng)),
        1 => {
            let replacement = either(rng, REPLACEMENTS, depth);
            format!("$replace({text}, {regex}, {replacement}{})", limit(rng))
        }
        2 => format!("$split({text}, {regex}{})", limit(rng)),
        3 => format!("$contains({text}, {regex})"),
        // A regex is a function: applied, it gives the first match.
        4 => format!("({text} ~> {regex})"),
        _ => format!("$filter($split({text}, ' '), function($e){{ $contains($e, {regex}) }})"),
    }
}

/// A formatting function with a valid picture, or a parser given what its formatter wrote.
fn picture_call(rng: &mut Rng, depth: u32) -> String {
    match rng.below(7) {
        0 => {
            let number = either(rng, NUMBERS, depth);
            let picture = rng.pick(NUMBER_PICTURES);
            let options = match rng.below(4) {
                0 => ", {'decimal-separator': ',', 'grouping-separator': '.'}",
                1 => ", {'percent': 'pc', 'zero-digit': '٠'}",
                _ => "",
            };
            format!("$formatNumber({number}, {picture}{options})")
        }
        1 => {
            let number = either(rng, NUMBERS, depth);
            format!("$formatInteger({number}, {})", rng.pick(INTEGER_PICTURES))
        }
        2 => {
            let number = either(rng, NUMBERS, depth);
            let picture = rng.pick(INTEGER_PICTURES);
            format!("$parseInteger($formatInteger({number}, {picture}), {picture})")
        }
        3 | 4 => {
            let millis = either(rng, MILLIS, depth);
            let picture = rng.pick(DATE_PICTURES);
            let timezone = match rng.below(3) {
                0 => format!(", {}", rng.pick(TIMEZONES)),
                _ => String::new(),
            };
            format!("$fromMillis({millis}, {picture}{timezone})")
        }
        5 => {
            let millis = either(rng, MILLIS, depth);
            let picture = rng.pick(FULL_DATE_PICTURES);
            format!("$toMillis($fromMillis({millis}, {picture}), {picture})")
        }
        _ => match rng.below(2) {
            0 => format!("$toMillis({})", either(rng, DATES, depth)),
            _ => format!("$fromMillis({})", either(rng, MILLIS, depth)),
        },
    }
}

/// A decoder, given a text or what its encoder wrote.
fn codec_call(rng: &mut Rng, depth: u32) -> String {
    let (encode, decode) = match rng.below(3) {
        0 => ("$base64encode", "$base64decode"),
        1 => ("$encodeUrl", "$decodeUrl"),
        _ => ("$encodeUrlComponent", "$decodeUrlComponent"),
    };
    let text = either(rng, TEXTS, depth);
    match rng.below(3) {
        0 => format!("{decode}({encode}({text}))"),
        1 => format!("{decode}({text})"),
        _ => format!("{encode}({text})"),
    }
}

/// SplitMix64: small, fast, and the same on every platform.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub(crate) fn pick(&mut self, items: &[&'static str]) -> &'static str {
        items[self.below(items.len())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `expr` gives in jlens with no input and no variables.
    fn alone(expr: &str) -> JsonValue {
        written(evaluated(expr, None, &Bindings::new(), &Options::new())).0
    }

    #[test]
    fn an_error_jlens_raises_is_skipped_only_beside_what_jsonata_js_gives_for_it() {
        let d1001 = json!({"error": "D1001"});
        for js in [
            json!({"error": "D3001"}),
            json!({"value": null}),
            json!({"value": [1, null]}),
            json!({"value": {"a": "NaN-NaN"}}),
            json!({"value": "||||"}),
        ] {
            assert!(overflowed_in_js(&d1001, &js), "{js}");
        }
        for js in [
            json!({"value": 42}),
            json!({"value": "a"}),
            json!({"value": true}),
        ] {
            assert!(!overflowed_in_js(&d1001, &js), "{js}");
        }
        assert!(!overflowed_in_js(
            &json!({"error": "D3150"}),
            &json!({"value": null})
        ));

        // `$toMillis` reads no date in the text of a NaN, so that nothing shows it (0.40 #67).
        let evaluate = alone;
        let read =
            "$toMillis($fromMillis($toMillis('2024-13-01'), '[Y0001][M01]'), '[Y0001][M01]')";
        for (expr, js, excused) in [
            (read.to_owned(), json!({"undefined": true}), true),
            (format!("[{read}, 1]"), json!({"value": [1]}), true),
            (format!("{read} ?? 'a'"), json!({"value": "a"}), true),
            (read.to_owned(), json!({"value": 42}), false),
            (format!("[{read}, 1 / 0]"), json!({"value": [2]}), false),
            (
                "$toMillis('2024') + 1 / 0".to_owned(),
                json!({"undefined": true}),
                false,
            ),
        ] {
            assert_eq!(evaluate(&expr), d1001, "{expr}");
            assert_eq!(
                date_read_back(&expr, &d1001, &js, &evaluate),
                excused,
                "{expr}"
            );
        }
        let d3150 = json!({"error": "D3150"});
        let read_back = json!({"undefined": true});
        assert!(!date_read_back(read, &d3150, &read_back, &evaluate));

        // An infinity only looked into, compared, counted or bound shows nowhere either: each of
        // the first eight is what jsonata-js gives (0.40 #81). The second is one that 40,000
        // cases met with `$n / 0` (0.40 #72).
        for (expr, js, excused) in [
            ("(1 / 0).s.(null)", json!({"undefined": true}), true),
            ("$decodeUrl((1 / 0).n[a])", json!({"undefined": true}), true),
            ("[(1e308 * 10).a, 1]", json!({"value": [1]}), true),
            ("-1 / 0 < 5", json!({"value": true}), true),
            ("1e308 / -0.1 < 5", json!({"value": true}), true),
            ("(-1e308 - 1e308) > 5", json!({"value": false}), true),
            ("$count(1 / 0)", json!({"value": 1}), true),
            ("($x := 1 / 0; 5)", json!({"value": 5}), true),
            ("-1 / 0 < 5", json!({"value": false}), false),
            ("(1 / 0).s", json!({"value": 1}), false),
            ("1 / 0", json!({"value": 42}), false),
            ("[1 / 0, 2 / 0]", json!({"value": [1e308, 1e308]}), false),
        ] {
            assert_eq!(evaluate(expr), d1001, "{expr}");
            assert_eq!(
                infinity_unseen(expr, &d1001, &js, &evaluate),
                excused,
                "{expr}"
            );
        }
        let unseen = json!({"undefined": true});
        assert!(!infinity_unseen(
            "(1 / 0).s",
            &json!({"error": "T2001"}),
            &unseen,
            &evaluate
        ));

        // A picture that writes the time zone alone, or no marker, shows no NaN (0.40 #46).
        let zone = "$fromMillis($parseInteger($formatInteger(-42, 'i'), 'i'), '[Z01:01]', '-0330')";
        assert!(!overflowed_in_js(&d1001, &json!({"value": "-03:30"})));
        assert!(no_date_written(zone, &d1001, &json!({"value": "-03:30"})));
        for (expr, js) in [
            (
                "[$fromMillis(1e17, 'in [z ]'), 1]",
                json!(["in GMT+00:00", 1]),
            ),
            ("$fromMillis(1e17, '[[a]]')", json!("[a]")),
        ] {
            assert!(
                no_date_written(expr, &d1001, &json!({"value": js})),
                "{expr}"
            );
        }
        for (expr, js) in [
            ("$fromMillis(1e17, '[Z01:01] [Y]')", json!("+00:00 1")),
            ("$fromMillis(1e17, '[Y]') & $now('[Z]')", json!("1+00:00")),
            ("$fromMillis(1e17) & 'a'", json!("a")),
            ("$fromMillis(1e17, $p)", json!("a")),
            (zone, json!(42)),
        ] {
            assert!(
                !no_date_written(expr, &d1001, &json!({"value": js})),
                "{expr}"
            );
        }
        assert!(!no_date_written(
            zone,
            &json!({"error": "D3150"}),
            &json!({"value": "-03:30"})
        ));

        let zone = |expr: &str, js| timezone_nan(expr, &d3150, &js, &evaluate);
        let expr = "$fromMillis(0.5, '[Dw]', 'abc')";
        assert!(zone(expr, json!({"value": ""})));
        assert!(zone(expr, json!({"value": "NaN-NaN"})));
        assert!(!zone(expr, json!({"value": "two"})));
        assert!(zone(expr, json!({"error": "T0411"})));
        assert!(!zone("$string(1)", json!({"value": ""})));
        // What jsonata-js gives where the picture writes no component, or nothing shows the text.
        let read_back = "[$toMillis($fromMillis(0, '12', 'x'), '[FNn]'), 1]";
        for (expr, js, other) in [
            ("$fromMillis(0, 'a', 'x')", json!("a"), json!("b")),
            ("(5).($fromMillis('a', 'x'))", json!("a"), json!("b")),
            (read_back, json!([1]), json!([2])),
            ("($now('[Y]', 'x'); 1)", json!(1), json!(2)),
        ] {
            assert_eq!(evaluate(expr), d3150, "{expr}");
            assert!(zone(expr, json!({"value": js})), "{expr}");
            assert!(!zone(expr, json!({"value": other})), "{expr}");
        }
    }

    #[test]
    fn a_wildcard_sees_the_flag_of_a_sequence_only_where_it_explains_the_answer() {
        let evaluate = alone;
        // Each call gives an empty sequence, or one of two items.
        let empty = "$map(['a', 'b'], function($e){ $filter([0], function($i){ false }) })";
        let pairs = "$map(['a', 'b'], function($e){ $filter([1, 2], function($i){ true }) })";
        for (expr, js, excused) in [
            // What jsonata-js gives.
            (format!("{empty}[*]"), json!({"value": [[], []]}), true),
            (
                format!("{empty}[$count(*) = 1]"),
                json!({"value": [[], []]}),
                true,
            ),
            (
                format!("{pairs}.*"),
                json!({"value": [1, 2, true, 1, 2, true]}),
                true,
            ),
            (
                format!("{pairs}[*]"),
                json!({"value": [[1, 2], [1, 2]]}),
                true,
            ),
            // Other answers, and an expression without a wildcard.
            (format!("{empty}[*]"), json!({"value": [[]]}), false),
            (format!("{pairs}.*"), json!({"value": [1, 2, 3]}), false),
            (format!("{empty}[$]"), json!({"value": [[], []]}), false),
        ] {
            let actual = evaluate(&expr);
            assert!(!same(&actual, &js), "{expr}");
            assert_eq!(
                sequence_flag(&expr, &actual, &js, &evaluate),
                excused,
                "{expr}: {js}"
            );
        }
    }

    #[test]
    fn a_missing_key_is_looked_up_as_undefined_only_where_it_explains_the_answer() {
        let evaluate = alone;
        let each = |key: &str| format!("$map([1, 2], function($e){{ $lookup([1, 2], {key}) }})");
        for (expr, js, excused) in [
            // What jsonata-js gives.
            ("$lookup([{'undefined': 3}], a)", json!({"value": 3}), true),
            (&each("a"), json!({"value": [[], []]}), true),
            (
                "$lookup({'k': 1}, $lookup({'undefined': 'k'}, a))",
                json!({"value": 1}),
                true,
            ),
            // Other answers, and a call that is given a key.
            (&each("a"), json!({"value": [[]]}), false),
            ("$lookup([{'b': 3}], 'a')", json!({"value": 3}), false),
            ("$count(a)", json!({"value": 1}), false),
        ] {
            assert!(!same(&evaluate(expr), &js), "{expr}");
            assert_eq!(undefined_key(expr, &js, &evaluate), excused, "{expr}: {js}");
        }
    }

    #[test]
    fn a_name_counts_only_between_concurrent_items_of_one_frame() {
        for shared in [
            "[$x := 5, $x]",
            "[$x, $x := 5]",
            "[$x := 1, $x := 2]",
            "[[$x := 5], ($y := 1; $x)]",
            "[$x := 5, $map([1], function($e){ $x })]",
            "{'a': $x := 5, 'b': $x}",
            "a{'a': $x := 5, 'b': $x}",
            // A block's or a lambda's predicate binds in the frame around it.
            "[(1)[$x := 5], $x]",
            "[function(){ 1 }{'a': $x := 5}, $x]",
        ] {
            assert!(concurrent_binding(shared), "{shared}");
        }
        for apart in [
            "[$x, $x]",
            "[($x := 5; $x), $x]",
            "[((1)[$x := 5]), $x]",
            "[function($e){ $x := 5 }, $x]",
            "{'a': $x := 5}",
            "{($x := 'k'): $x}",
            "$append($x := 5, $x)",
        ] {
            assert!(!concurrent_binding(apart), "{apart}");
        }
    }

    #[test]
    fn a_call_left_of_a_tail_default_is_a_dropped_quirk() {
        for dropped in [
            "function($e){ $boolean() ?? 1 }",
            "function($e){ $boolean() ?: 1 }",
            "function($e){ ($y := $z; ($boolean() ?? $floor($[0]))) }",
            "function($e){ $e ? 0 : ($e ? $string() : 1) ?? 2 }",
            "function($e){ 0 ?? ($string() ?: 1) }",
        ] {
            assert!(dropped_quirk(dropped), "{dropped}");
        }
        for kept in [
            "$boolean() ?? 1",
            "function($e){ 1 ?? $boolean() }",
            "function($e){ ($boolean() ?? 1; 2) }",
            "function($e){ [$boolean() ?? 1] }",
            "function($e){ $e.($boolean() ?? 1) }",
        ] {
            assert!(!dropped_quirk(kept), "{kept}");
        }
    }

    #[test]
    fn digits_of_large_numbers_differ_only_where_jsonata_js_has_zeros() {
        let digits =
            json!({"value": "212120220222112010021212002200000020022221100201112201012210221"});
        let zeros =
            json!({"value": "212120220222112010021212002200000000000000000000000000000000000"});
        assert!(exact_base_digits("$formatBase(1e30, 3)", &digits, &zeros));
        assert!(!exact_base_digits("$string(1e30)", &digits, &zeros));
    }

    #[test]
    fn an_error_is_told_otherwise_only_at_an_apply_or_with_a_function_in_its_message() {
        let error = |position: usize, token: &str, value: i32, message: &str| json!({"position": position, "token": token, "value": value, "message": message});
        let expr = "'𝄞' & (5 ~> $uppercase)";
        let ours = error(12, "uppercase", 5, "ours");
        assert!(at_apply(expr, &ours, &json!({"value": 5, "message": "m"})));
        assert!(at_apply(expr, &ours, &error(3, "g", 5, "theirs")));
        // Another value, or a place that is no `~>`.
        assert!(!at_apply(expr, &ours, &error(3, "g", 6, "theirs")));
        let elsewhere = error(6, "&", 5, "ours");
        assert!(!at_apply(expr, &elsewhere, &error(3, "g", 5, "theirs")));

        let quoted = error(12, "uppercase", 5, r#"m: {"_jsonata_function":true}"#);
        assert!(function_quoted(&ours, &quoted));
        assert!(!function_quoted(
            &ours,
            &error(12, "uppercase", 5, "theirs")
        ));
        assert!(!function_quoted(
            &error(13, "uppercase", 5, "ours"),
            &quoted
        ));
    }

    #[test]
    fn integer_keys_go_first_as_in_javascript() {
        let value = json!([{"b": 1, "2": {"z": 0, "1": 0}, "01": 2, "1": 3, "4294967295": 4}]);
        let ordered = json!([{"1": 3, "2": {"1": 0, "z": 0}, "b": 1, "01": 2, "4294967295": 4}]);
        assert!(same(&js_key_order(&value), &ordered));
        assert!(!same(&value, &ordered));
    }

    #[test]
    fn integer_keys_written_by_string_go_first_too() {
        let written = r#"{"b":1,"2":[{"z":0,"1":0}]}"#;
        let ordered = r#"{"2":[{"1":0,"z":0}],"b":1}"#;
        let value = json!({ written: written, "s": "{not json" });
        let expected = json!({ ordered: ordered, "s": "{not json" });
        assert!(same(&js_key_order(&value), &expected));
        // Within other text, as a template string writes it, and more than once.
        let within = format!("a {{b}} {written} [1, {written}] {{");
        let expected = format!("a {{b}} {ordered} [1,{ordered}] {{");
        assert_eq!(js_key_order_written(&within), expected);
    }
}
