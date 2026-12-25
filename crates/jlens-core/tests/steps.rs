//! The step limit (ADR 0018): exact counts that change only on purpose.
//!
//! The table is `steps.json`: a change to a count shows there, and goes in the changelog under
//! its own heading.

use jlens_core::audit::AuditOptions;
use jlens_core::{Bindings, Expression, HostFunction, Options};
use serde_json::{Value, json};

/// The table, shared with the WebAssembly package's JS suite and the Python package's pytest.
const TABLE: &str = include_str!("steps.json");

fn table() -> Value {
    serde_json::from_str(TABLE).expect("steps.json is JSON")
}

/// The input the table's expressions are evaluated against.
fn input() -> Value {
    table()["input"].clone()
}

/// Each expression of the table and the steps it takes.
fn counts() -> Vec<(String, u64)> {
    let table = table();
    let groups = table["groups"].as_array().expect("groups");
    groups
        .iter()
        .flat_map(|group| group["counts"].as_array().expect("counts"))
        .map(|entry| {
            let source = entry[0].as_str().expect("an expression");
            (source.to_owned(), entry[1].as_u64().expect("a count"))
        })
        .collect()
}

fn evaluate(
    expr: &Expression,
    input: &Value,
    bindings: &Bindings,
    steps: u64,
) -> Result<Option<Value>, jlens_core::Error> {
    expr.evaluate_with(Some(input), bindings, &Options::new().max_steps(steps))
}

/// Checks that `source` takes exactly `steps` steps: it succeeds with that budget, fails with
/// `U1006` with one less, and an audit reports that many.
fn check(source: &str, input: &Value, bindings: &Bindings, steps: u64) -> Vec<String> {
    let expr = Expression::compile(source).unwrap();
    let mut failures = Vec::new();
    let (_, audit) = expr.evaluate_audited(
        Some(input),
        bindings,
        &Options::new(),
        &AuditOptions::decisions(),
    );
    if audit.header.steps != steps {
        failures.push(format!(
            "{source}: the audit counts {} steps, not {steps}",
            audit.header.steps
        ));
    }
    if let Err(e) = evaluate(&expr, input, bindings, steps) {
        failures.push(format!("{source}: fails with {steps} steps: {e}"));
    }
    if let Some(fewer) = steps.checked_sub(1) {
        match evaluate(&expr, input, bindings, fewer) {
            Err(e) if e.code() == "U1006" => {
                assert_eq!(e.value(), Some(&json!(fewer)), "{source}");
            }
            outcome => failures.push(format!("{source}: {outcome:?} with {fewer} steps")),
        }
    }
    failures
}

#[test]
fn exact_counts() {
    let input = input();
    let failures: Vec<String> = counts()
        .iter()
        .flat_map(|(source, steps)| check(source, &input, &Bindings::new(), *steps))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn host_callbacks_spend_the_budget() {
    let twice = HostFunction::new(2, |args, call| {
        let f = call.function(0).expect("a function");
        let once = f.call(args.get(1..).unwrap_or_default())?;
        f.call(&[once])
    });
    let bindings = Bindings::new().function("twice", twice);
    // The call, its name and its arguments, then each call back: a step, and the body's
    // 3 nodes.
    let failures = check("$twice(function($x){ $x + 1 }, 1)", &input(), &bindings, 12);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn an_exhausted_budget_fails_every_evaluation() {
    let expr = Expression::compile("1").unwrap();
    let err = evaluate(&expr, &input(), &Bindings::new(), 0).unwrap_err();
    assert_eq!(err.code(), "U1006");
    assert_eq!(err.value(), Some(&json!(0)));
}

/// `$eval` reports other errors of its text as `D3121`, but not the budget's.
#[test]
fn eval_does_not_hide_an_exhausted_budget() {
    let expr = Expression::compile(r#"$eval("$sum([1..10].($ * 2))")"#).unwrap();
    let err = evaluate(&expr, &input(), &Bindings::new(), 10).unwrap_err();
    assert_eq!(err.code(), "U1006");
}

/// A regular expression that backtracks catastrophically stops under a step limit alone.
#[test]
fn catastrophic_regexes_stop_on_steps() {
    let source = format!("$contains('{}!', /^(a+)+$/)", "a".repeat(40));
    let expr = Expression::compile(&source).unwrap();
    let started = std::time::Instant::now();
    let err = evaluate(&expr, &input(), &Bindings::new(), 1_000).unwrap_err();
    assert_eq!(err.code(), "U1006");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// A regular expression literal spends the steps compiling it takes the first time an evaluation
/// meets it, whether that evaluation compiles it or an earlier one did, so that the count does
/// not tell which came first (0.40 #64).
#[test]
fn compiling_a_regex_spends_the_same_steps_each_time() {
    let pattern = r"\p{C}".repeat(500);
    for (source, times) in [
        (format!("$contains('a', /{pattern}/iu)"), 1),
        (format!("[1..3].$contains('a', /{pattern}/iu)"), 1),
        (
            format!("[$contains('a', /{pattern}/iu), $contains('a', /{pattern}/iu)]"),
            2,
        ),
        // Its error too, found where the pattern ends.
        (format!("$contains('a', /{pattern}**/iu)"), 1),
        // The text `$eval` parses is another tree each time.
        (
            format!(
                "$eval(\"$contains('a', /{}/iu)\")",
                pattern.replace('\\', r"\\")
            ),
            1,
        ),
    ] {
        let short = source
            .replace(&pattern, "x")
            .replace(&pattern.replace('\\', r"\\"), "x");
        let count = |source: &str| {
            let expr = Expression::compile(source).unwrap();
            let counts = [(); 3].map(|()| {
                let (_, audit) = expr.evaluate_audited(
                    None,
                    &Bindings::new(),
                    &Options::new(),
                    &AuditOptions::decisions(),
                );
                audit.header.steps
            });
            assert_eq!(counts, [counts[0]; 3], "{}", &source[..20]);
            counts[0]
        };
        let steps = count(&source);
        // The pattern takes hundreds of steps, once for each literal, and what reading its text
        // takes.
        let compiling = steps - count(&short);
        assert!(
            (150 * times..300 * times).contains(&compiling),
            "{compiling}"
        );

        // The same budget is enough, or not, for the evaluation that compiles it and the next.
        for (budget, enough) in [(steps, true), (steps - 1, false), (steps / 2, false)] {
            let expr = Expression::compile(&source).unwrap();
            for evaluation in ["first", "second"] {
                let result = evaluate(&expr, &Value::Null, &Bindings::new(), budget);
                let stopped = result.as_ref().is_err_and(|e| e.code() == "U1006");
                assert_eq!(stopped, !enough, "{evaluation}, {budget}: {result:?}");
            }
        }
    }
}

/// The review of `ab70df7`'s cases: a failure that takes the bounds of 65,000 groups off the
/// backtrack stack counted one step, so the first ran 0.7 s under 100 steps and found no match,
/// and the second matched, the failures of its loop's iterations popping what they had pushed;
/// the control, without the empty alternative, stopped (0.40 #26). Each stops now, the first in
/// 2 ms in a release build.
#[test]
fn failures_that_pop_many_groups_spend_steps() {
    let groups = "()".repeat(65_000);
    let input = serde_json::json!("a".repeat(1024));
    for source in [
        format!("$contains($, /^a*{groups}x/)"),
        format!("$contains('b', /^b(?:{groups}x|){{511}}/)"),
        format!("$contains('b', /^b({groups}){{511}}/)"),
    ] {
        let expr = Expression::compile(&source).unwrap();
        let err = evaluate(&expr, &input, &Bindings::new(), 100).unwrap_err();
        assert_eq!(err.code(), "U1006", "{}", &source[..20]);
    }
}

/// Each group of a match is a visit, and so are the bytes of its text, which a match object
/// copies: 1,000 matches of 65,500 groups held 2.6 GB within 5,000 steps, and 250 groups one
/// within another over 2 MB copied 500 MB within a step (0.40 #70).
#[test]
fn the_groups_of_a_match_spend_steps() {
    let groups = "()".repeat(20_000);
    let nested = format!("{}a*{}b", "(".repeat(250), ")".repeat(250));
    let short = json!("a".repeat(200));
    let long = json!("a".repeat(200_000) + "b");
    // What the search takes alone is well within these steps.
    let cases = [
        (&groups, "a", "", &short, 1_500),
        (&nested, "", "?", &long, 1_500),
    ];
    for (groups, after, optional, input, budget) in cases {
        let re = format!("/{groups}{after}{optional}/");
        for source in [
            format!("$count($match($, {re}))"),
            format!("$replace($, {re}, 'x')"),
            format!("$split($, {re})"),
            format!("$match($, function($s){{ {re}($s) }}, 100)"),
        ] {
            let expr = Expression::compile(&source).unwrap();
            let result = evaluate(&expr, input, &Bindings::new(), budget);
            let code = result.map_err(|e| e.code().to_owned()).err();
            assert_eq!(code.as_deref(), Some("U1006"), "{}", &source[..24]);
        }
    }
}

/// A predicate evaluated once for all the items spends the steps of each, also when a timeout's
/// read of the clock falls inside it (found with `PROPTEST_CASES=100000`).
#[test]
fn a_constant_predicate_counts_its_steps_across_a_clock_read() {
    // More steps than the clock is read every, so one read falls inside the predicate.
    let source = format!("($i := 0; [1, 2, 3][{}])", vec!["$i"; 300].join(" + "));
    let expr = Expression::compile(&source).unwrap();
    let (_, audit) = expr.evaluate_audited(
        Some(&input()),
        &Bindings::new(),
        &Options::new(),
        &AuditOptions::decisions(),
    );
    let steps = audit.header.steps;
    let options = Options::new().timeout(std::time::Duration::from_secs(60));
    let within = expr.evaluate_with(
        Some(&input()),
        &Bindings::new(),
        &options.clone().max_steps(steps),
    );
    assert_eq!(within.unwrap(), Some(json!(1)));
    let fewer = expr.evaluate_with(
        Some(&input()),
        &Bindings::new(),
        &options.max_steps(steps - 1),
    );
    assert_eq!(fewer.unwrap_err().code(), "U1006");
}

/// What an evaluation read after its last step counts when an error ends it, as when a result
/// does: a predicate evaluated once counts the long literal it read at once, and an audit, which
/// takes the general path, left it to a next step that did not come (found with
/// `PROPTEST_CASES=100000`, 0.40 #14).
#[test]
fn what_is_read_before_an_error_counts() {
    let long = "p".repeat(40_000);
    for source in [
        "{1['LONG']: a}",
        "{1['LONG'][0]: a}",
        "[1, 2]{$['LONG']: a}",
        "($a := 'LONG' & '1'; {1[$a = $a]: 2})",
        "{('LONG'; 1): 2}",
        "$sum(1['LONG'] & '')",
    ] {
        let expr = Expression::compile(&source.replace("LONG", &long)).unwrap();
        let audited = |options: &Options| {
            let level = AuditOptions::decisions();
            expr.evaluate_audited(Some(&input()), &Bindings::new(), options, &level)
        };
        let (result, audit) = audited(&Options::new());
        let failed = result.unwrap_err().code().to_owned();
        let steps = audit.header.steps;
        // Two steps' worth of the literal's bytes, or more, among them.
        for (limit, code) in [
            (steps, &*failed),
            (steps - 1, "U1006"),
            (steps - 2, "U1006"),
        ] {
            let plain = evaluate(&expr, &input(), &Bindings::new(), limit).unwrap_err();
            assert_eq!(plain.code(), code, "{source} within {limit}");
            let (result, audit) = audited(&Options::new().max_steps(limit));
            assert_eq!(
                result.unwrap_err().code(),
                code,
                "{source} within {limit}, audited"
            );
            assert!(audit.header.steps <= limit, "{source} within {limit}");
        }
    }
}

/// A transform walks what it stores for the object it is stored in and for functions, but no
/// value of the input, which can hold neither, whether something read it before or not: an audit
/// reads the arrays it records, and counted their items (0.40 #14).
#[test]
fn storing_a_value_of_the_input_takes_the_same_steps_read_or_not() {
    let input = json!({"list": (0..5_000).collect::<Vec<_>>()});
    let bindings = Bindings::new().var("list", input["list"].clone());
    for (source, steps) in [
        ("{} ~> |$|{'k': $list}|", 11),
        ("($k := $list; {} ~> |$|{'k': $k}|)", 14),
        ("($count($list); {} ~> |$|{'k': $list}|)", 15),
        ("{} ~> |$|{'k': $$.list}|", 13),
        // An array the evaluation made is walked, its items visits.
        ("($k := [1..5000]; {} ~> |$|{'k': $k}|)", 30),
    ] {
        let failures = check(source, &input, &bindings, steps);
        assert!(failures.is_empty(), "{failures:#?}");
        let expr = Expression::compile(source).unwrap();
        let full = AuditOptions::full();
        let (_, audit) = expr.evaluate_audited(Some(&input), &bindings, &Options::new(), &full);
        assert_eq!(audit.header.steps, steps, "{source}, audited in full");
    }
}
