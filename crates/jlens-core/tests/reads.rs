//! The fields an expression reads (ADR 0016): every case of the official suite gives the same
//! result, or fails with the same error code, on its input and bindings cut by its `Reads`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jlens_core::audit::AuditOptions;
use jlens_core::reads::Reads;
use jlens_core::{Bindings, Document, Error, Expression, HostFunction, Options};
use serde_json::{Map, Value, json};

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("listing {dir:?}: {e}"))
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    entries
}

struct Case {
    id: String,
    expr: String,
    input: Option<Value>,
    bindings: Map<String, Value>,
    options: Options,
}

fn cases() -> Vec<Case> {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/jsonata-suite");
    let mut datasets = Map::new();
    for path in sorted_entries(&suite.join("datasets")) {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let text = fs::read_to_string(&path).unwrap();
        datasets.insert(name, serde_json::from_str(&text).unwrap());
    }
    let mut cases = Vec::new();
    for group in sorted_entries(&suite.join("groups")) {
        if !group.is_dir() {
            continue;
        }
        for file in sorted_entries(&group) {
            if file.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            // Files serde_json cannot load (lone surrogates) are left out, as by the conformance
            // runner.
            let Ok(spec) = serde_json::from_str::<Value>(&fs::read_to_string(&file).unwrap())
            else {
                continue;
            };
            let id = format!(
                "{}/{}",
                group.file_name().unwrap().to_string_lossy(),
                file.file_stem().unwrap().to_string_lossy()
            );
            let specs = match spec {
                Value::Array(items) => items
                    .into_iter()
                    .enumerate()
                    .map(|(i, item)| (format!("{id}#{i}"), item))
                    .collect(),
                item => vec![(id, item)],
            };
            for (id, spec) in specs {
                let expr = match (&spec["expr"], &spec["expr-file"]) {
                    (Value::String(e), _) => e.clone(),
                    (_, Value::String(f)) => fs::read_to_string(group.join(f)).unwrap(),
                    _ => continue,
                };
                let input = match (spec.get("data"), &spec["dataset"]) {
                    (Some(data), _) => Some(data.clone()),
                    (None, Value::String(name)) => Some(datasets[name].clone()),
                    _ => None,
                };
                let bindings = match &spec["bindings"] {
                    Value::Object(map) => map.clone(),
                    _ => Map::new(),
                };
                let mut options = Options::new().now(1_000_000).seed(1);
                options.timeout = Some(Duration::from_millis(
                    spec["timelimit"].as_u64().unwrap_or(1000),
                ));
                if let Some(depth) = spec["depth"].as_u64() {
                    options.max_depth = Some(depth as usize);
                }
                cases.push(Case {
                    id,
                    expr,
                    input,
                    bindings,
                    options,
                });
            }
        }
    }
    cases
}

fn bindings(values: &Map<String, Value>, reads: Option<&Reads>) -> Bindings {
    let mut bindings = Bindings::new();
    for (name, value) in values {
        match reads {
            None => bindings = bindings.var(name.clone(), value.clone()),
            Some(reads) if reads.every_binding() => {
                bindings = bindings.var(name.clone(), value.clone());
            }
            Some(reads) => {
                if let Some(read) = reads.binding(name) {
                    bindings = bindings.var(name.clone(), read.cut(value));
                }
            }
        }
    }
    bindings
}

/// The outcome of an evaluation as compared: the result, or the error code.
fn outcome(result: jlens_core::Result<Option<Value>>) -> Option<String> {
    match result {
        Ok(value) => Some(format!("{value:?}")),
        // A timeout depends on the machine, not on the input.
        Err(e) if e.code() == "D1012" => None,
        Err(e) => Some(e.code().to_owned()),
    }
}

#[test]
fn every_suite_case_gives_its_result_on_the_fields_it_reads() {
    let cases = cases();
    assert!(cases.len() > 1000, "{} cases", cases.len());
    let mut failures = Vec::new();
    let mut compared = 0;
    // Cases whose input the cut makes smaller: an analysis that read everything would pass too.
    let mut smaller = 0;
    for case in &cases {
        let Ok(expr) = Expression::compile(&case.expr) else {
            continue;
        };
        let reads = expr.reads();
        let whole = expr.evaluate_with(
            case.input.as_ref(),
            &bindings(&case.bindings, None),
            &case.options,
        );
        let cut_input = match (reads.input(), &case.input) {
            (Some(read), Some(input)) => Some(read.cut(input)),
            _ => None,
        };
        let cut = expr.evaluate_with(
            cut_input.as_ref(),
            &bindings(&case.bindings, Some(&reads)),
            &case.options,
        );
        if let (Some(whole), Some(cut)) = (outcome(whole), outcome(cut)) {
            compared += 1;
            if cut_input.is_some() && cut_input != case.input {
                smaller += 1;
            }
            if whole != cut {
                failures.push(format!(
                    "{}: {}\n  reads: {}\n  whole: {whole}\n  cut:   {cut}",
                    case.id,
                    case.expr,
                    serde_json::to_string(&reads).unwrap()
                ));
            }
        }
    }
    assert!(compared > 1000, "{compared} cases compared");
    assert!(smaller > 350, "{smaller} inputs made smaller");
    assert!(
        failures.is_empty(),
        "{} of {compared} cases differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// `Document::parse_cut` builds the document `Read::cut` gives, on every input of the suite.
#[test]
fn parsing_cut_by_the_reads_of_a_suite_case_gives_its_cut_input() {
    let mut compared = 0;
    for case in cases() {
        let (Ok(expr), Some(input)) = (Expression::compile(&case.expr), &case.input) else {
            continue;
        };
        let Some(read) = expr.reads().input().cloned() else {
            continue;
        };
        let text = serde_json::to_string(input).unwrap();
        let parsed = Document::parse_cut(&text, &read).unwrap().to_json();
        assert_eq!(
            parsed,
            Document::new(&read.cut(input)).to_json(),
            "{}: {}",
            case.id,
            case.expr
        );
        compared += 1;
    }
    assert!(compared > 700, "{compared} inputs compared");
}

/// Cases past the suite's that a cut once changed.
#[test]
fn cases_past_the_suite_give_their_result_on_the_fields_they_read() {
    let cases = [
        // `$reduce` starts from the first item when its initial value is undefined.
        (
            "$reduce(items, function($acc, $v) { $acc.a }, missing)",
            r#"{"items": [{"a": 1}, {"a": 2}]}"#,
        ),
        (
            "$reduce(items, function($a, $v) { {'k': $a.k + $v.k} }).k",
            r#"{"items": [{"k": 1}, {"k": 2}, {"k": 3}]}"#,
        ),
        // The predicate over an empty array never runs: `$x` keeps `a` (0.38 #23).
        (
            "($x := a; ($y := 1; ($z := [])[$x := b]; $x.secret))",
            r#"{"a": {"secret": 42}, "b": {"secret": 0}}"#,
        ),
    ];
    for (source, input) in cases {
        let expr = Expression::compile(source).unwrap();
        let input: Value = serde_json::from_str(input).unwrap();
        let whole = expr.evaluate(Some(&input), &Bindings::new()).unwrap();
        assert!(whole.is_some(), "{source}");
        let read = expr.reads().input().cloned().unwrap();
        let cut = Document::parse_cut(&input.to_string(), &read).unwrap();
        let cut = expr
            .evaluate_document(&cut, &Bindings::new(), &Options::default())
            .unwrap();
        assert_eq!(cut, whole, "{source}");
    }
}

/// The analysis of 0.38 #30: each expression gives its result on the input cut by its reads,
/// against the bindings they were analysed with.
#[test]
fn reads_follow_what_jsonata_js_reads_fourth_pass() {
    use jlens_core::HostFunction;
    // A host function that gives the field `secret` of its context, or of its first argument.
    let secret = |args: &[Option<Value>], call: &jlens_core::HostCall<'_>| {
        let from = args.first().cloned().flatten().or_else(|| call.input());
        Ok(from.and_then(|value| value.get("secret").cloned()))
    };
    let bindings = Bindings::new()
        .function("host", HostFunction::new(0, secret))
        .function(
            "marked",
            HostFunction::with_signature("<o-n+?:o>", secret)
                .unwrap()
                .without_input(),
        );
    let a_b = r#"{"a": {"secret": 1}, "b": {"secret": 2}}"#;
    let cases = [
        // A transform binds in the block that holds it, as jsonata-js does.
        (
            r#"($x := a; {} ~> |$|{"k": $exists($x := $$.b)}|; $x.secret)"#,
            a_b,
        ),
        (
            r#"($t := |$|{"k": $exists($count := function($v) { $v.secret })}|; {} ~> $t; $count(a))"#,
            a_b,
        ),
        // A built-in composed after a function reads the context of the call.
        ("($fn := $type ~> $lookup; $fn(1))", r#"{"number": 42}"#),
        (
            "($fn := function($x) { $x } ~> $lookup; a.$fn('secret'))",
            a_b,
        ),
        // The thunk of a tail call calls with the context of the lambda's call.
        (
            "($f := (1).(function() { $lookup('secret') }); b.$f())",
            a_b,
        ),
        ("($f := (1).(function() { $host() }); b.$f())", a_b),
        // A signature with a context parameter places the arguments of a higher-order call.
        (
            "$map(items, function($ctx, $v)<l-on:n>{ $v.secret })",
            r#"{"items": [{"secret": 42}]}"#,
        ),
        (
            "$count($filter(items, function($ctx, $v)<l-on:b>{ $v.secret = 42 }))",
            r#"{"items": [{"secret": 42}, {"secret": 1}]}"#,
        ),
        (
            "(function() { $map([10], function($ctx)<o-n:n>{ $ctx.secret }) })()",
            r#"{"secret": 42}"#,
        ),
        // A variable assigned for sure after a conditional assignment is sure from then only.
        (
            "($x := a; (false ? $x := b : 0; $f := function() { $x.secret }; $r := $f(); $x := {}; $r))",
            a_b,
        ),
        // A lambda with a predicate or a group is bound once they have run.
        (
            "($f := a; ($f := function() { $f.secret }[$r := $()]; $r))",
            a_b,
        ),
        (
            r#"($f := a; ($f := function() { $f.secret }{"k": $()}; $f.k))"#,
            a_b,
        ),
        // `n+?` repeats one or more times: the context goes to the first parameter.
        ("b.$marked(1, 2)", a_b),
    ];
    let mut failures = Vec::new();
    for (source, input) in cases {
        let expr = Expression::compile(source).unwrap();
        let input: Value = serde_json::from_str(input).unwrap();
        let whole = expr.evaluate(Some(&input), &bindings).unwrap();
        assert!(whole.is_some(), "{source}");
        let read = expr.reads_with(&bindings).input().cloned();
        let cut = match &read {
            Some(read) => Document::parse_cut(&input.to_string(), read).unwrap(),
            None => Document::undefined(),
        };
        let cut = expr
            .evaluate_document(&cut, &bindings, &Options::default())
            .unwrap();
        if cut != whole {
            failures.push(format!(
                "{source}: {whole:?} whole, {cut:?} cut by {read:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Checks that each expression gives its result on its input and bindings whole, and cut by its
/// reads: the source, the input, the bindings and the result, as JSON.
fn check_whole_and_cut(cases: &[(&str, &str, &str, &str)]) {
    let mut failures = Vec::new();
    for &(source, input, values, expected) in cases {
        let expr = Expression::compile(source).unwrap();
        let input: Value = serde_json::from_str(input).unwrap();
        let values: Map<String, Value> = serde_json::from_str(values).unwrap();
        let expected: Value = serde_json::from_str(expected).unwrap();
        let whole = expr
            .evaluate_with(Some(&input), &bindings(&values, None), &Options::default())
            .unwrap();
        assert_eq!(whole, Some(expected), "{source}");
        let reads = expr.reads();
        let cut = match reads.input() {
            Some(read) => Document::parse_cut(&input.to_string(), read).unwrap(),
            None => Document::undefined(),
        };
        let cut = expr
            .evaluate_document(&cut, &bindings(&values, Some(&reads)), &Options::default())
            .unwrap();
        if cut != whole {
            failures.push(format!(
                "{source}: {whole:?} whole, {cut:?} cut by {}",
                serde_json::to_string(&reads).unwrap()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The cases of the review of `ab70df7` (0.40 #25): each gives jsonata-js 2.3.3's result on its
/// input and bindings whole, and cut by its reads.
#[test]
fn what_reads_missed_in_the_review_of_ab70df7() {
    let cases = [
        // A step that gives tuples binds no focus, index or ancestor: its `@` is the context.
        (
            "(a.b)@$v.c.(%.%.x; $)",
            r#"{"a": {"b": {"c": "SECRET"}, "x": 1}}"#,
            "{}",
            r#""SECRET""#,
        ),
        (
            "(a.b)@$v.%.$v.secret",
            r#"{"a": {"b": 1}}"#,
            r#"{"v": {"secret": 99}}"#,
            "99",
        ),
        (
            "(a.b)#$i.%.$i.secret",
            r#"{"a": {"b": 1}}"#,
            r#"{"i": {"secret": 99}}"#,
            "99",
        ),
        // A variable assigned for one item is read by the next: a step, a built-in's name, a
        // predicate, `^()`.
        (
            r#"($x := {"secret": 0}; [1, 2].[$x.secret, $count($x := $$.a)])"#,
            r#"{"a": {"secret": 42}}"#,
            "{}",
            "[[0, 1], [42, 1]]",
        ),
        (
            r#"($x := {"secret": 0}; [1, 2].[$x.secret, $count($x := $y)])"#,
            "{}",
            r#"{"y": {"secret": 42}}"#,
            "[[0, 1], [42, 1]]",
        ),
        (
            "[1, 2].[$count($$.a), $exists($count := function($x) { $x.secret })]",
            r#"{"a": {"secret": 42}}"#,
            "{}",
            "[[1, true], [42, true]]",
        ),
        (
            r#"($x := {"secret": false}; [1, 2][$x.secret ? true : $count($x := $$.a) = 99])"#,
            r#"{"a": {"secret": true}}"#,
            "{}",
            "2",
        ),
        (
            r#"($x := {"secret": 0}; [1, 2]^($x.secret + $count($x := $$.a)))"#,
            r#"{"a": {"secret": -10}}"#,
            "{}",
            "[2, 1]",
        ),
        // A group evaluates all its keys before its values.
        (
            r#"($x := {"ok": false}; items{"k1": $x.ok, $count($x := $$.a) ? "k2" : "k3": 1})"#,
            r#"{"items": [1, 2], "a": {"ok": true}}"#,
            "{}",
            r#"{"k1": true, "k2": 1}"#,
        ),
        (
            r#"($x := {"ok": false}; {"k1": $x.ok, $count($x := $y) ? "k2" : "k3": 1})"#,
            "{}",
            r#"{"y": {"ok": true}}"#,
            r#"{"k1": true, "k2": 1}"#,
        ),
        // A partial application evaluates its arguments before its procedure.
        (
            r#"($x := {"ok": false}; (($x.ok ? function($v, $w) { $v } : function($v, $w) { 0 })(?, $count($x := a)))(1))"#,
            r#"{"a": {"ok": true}}"#,
            "{}",
            "1",
        ),
        // A local named as a built-in is not the built-in.
        (
            "(($sum.ok ? function($x, $w) { $x } : function($x, $w) { 0 })(?, $count($sum := a)))(1)",
            r#"{"a": {"ok": true}}"#,
            "{}",
            "1",
        ),
    ];
    check_whole_and_cut(&cases);
}

/// The variables a path's tuples carry (0.40 #51): each gives jsonata-js 2.3.3's result on its
/// input and bindings whole, and cut by its reads.
#[test]
fn reads_follow_the_frames_of_a_path_of_tuples() {
    let a = r#"{"a": {"secret": 42}, "items": [1]}"#;
    let a_b = r#"{"a": {"secret": 42}, "b": {"secret": 43}, "items": [1]}"#;
    let cases = [
        // A step that binds `#$i` or `@$i` runs before it does, for each item: one that assigns
        // too, once analysed again, took what it bound for bound before (the review of
        // `c1b1996`).
        (
            "($i := a; items.[(function() { $i.secret })(), $x := 1]#$i)",
            a,
            "{}",
            "[42, 1]",
        ),
        (
            "items.[(function() { $i.secret })(), $x := 1]#$i",
            r#"{"items": [1]}"#,
            r#"{"i": {"secret": 42}}"#,
            "[42, 1]",
        ),
        (
            "($i := a; items.[(function() { $i.secret })(), $x := 1]@$i.$i)",
            a,
            "{}",
            "[42, 1]",
        ),
        // The same function in a block, in another function, given a copy, a transform, a
        // predicate.
        (
            "($i := a; items.[($y := 1; (function() { $i.secret })()), $x := 1]#$i)",
            a,
            "{}",
            "[42, 1]",
        ),
        (
            "($i := a; items.[(function() { (function() { $i.secret })() })(), $x := 1]#$i)",
            a,
            "{}",
            "[42, 1]",
        ),
        (
            "($i := a; items.[($y := $i; (function() { $y.secret })()), $x := 1]#$i)",
            a,
            "{}",
            "[42, 1]",
        ),
        (
            "($i := a; items.[({} ~> |$|{'k': $i.secret}|).k, $x := 1]#$i)",
            a,
            "{}",
            "[42, 1]",
        ),
        (
            "($i := a; items[(function() { $i.secret = 42 })() and $exists($x := 1)]#$i)",
            a,
            "{}",
            "1",
        ),
        // A step before the first that binds one runs in the frame around the path: what it
        // assigns is seen after the path, by a function defined before it, and by the path.
        (
            "($x := a; items.[$x := $$.b].$#$i; $x.secret)",
            a_b,
            "{}",
            "43",
        ),
        (
            "($x := a; $r := items[$exists($x := $$.b)].$#$i; $x.secret)",
            a_b,
            "{}",
            "43",
        ),
        (
            "($x := a; $f := function() { $x.secret }; items.[$x := $$.b].$#$i.[$f()])",
            a_b,
            "{}",
            "[43]",
        ),
        (
            "($x := a; [3, 1]^($exists($x := $$.b) ? $ : 0)#$i; $x.secret)",
            a_b,
            "{}",
            "43",
        ),
        // An array constructor that starts a path runs there too, and binds nothing.
        ("($x := a; [$x := $$.b]#$i.[1]; $x.secret)", a_b, "{}", "43"),
        ("($i := a; [1, 2]#$i.[$i.secret])", a, "{}", "[[42], [42]]"),
        ("($i := a; [1, 2]@$i.[$i.secret])", a, "{}", "[42]"),
        // A stream of tuples that no path takes is a value, whose tuples hold what they carry.
        (
            "((items.a)[%.p = 1] ~> $map(function($e) { $e })).*",
            r#"{"items": [{"p": 1, "s": 2, "a": {"q": 5}}]}"#,
            "{}",
            r#"[{"q": 5}, {"p": 1, "s": 2, "a": {"q": 5}}]"#,
        ),
        (
            "($i := a; $t := function() { (foo.items@$i.b)[%.b = 3] }; $t()#$k.[$i.secret])",
            r#"{"a": {"secret": 42}, "foo": {"b": 3, "items": {"secret": 7}}}"#,
            "{}",
            "[7]",
        ),
    ];
    check_whole_and_cut(&cases);
}

/// A path that ends before the step that binds `@$i`, `#$i` or a `%` label gives no tuples: its
/// group, and the predicates and the group of a block around it, then run once in the frame
/// around it, where the name is what it was before (0.40 #74). Each gives jsonata-js 2.3.3's
/// result on its input and bindings whole, and cut by its reads.
#[test]
fn reads_follow_a_path_that_ends_before_its_labels() {
    let a_b = r#"{"a": {"s": 1}, "b": {"s": 2}}"#;
    let y = r#"{"y": {"s": 1}}"#;
    let cases = [
        // The review of `ba442a4`: a variable, a binding, an assignment in a group and in the
        // predicate of a block, and a label on what is no path.
        (
            r#"($i := cfg; orders.items#$i{"k": $i.name})"#,
            r#"{"cfg": {"name": "N"}, "orders": []}"#,
            "{}",
            r#"{"k": "N"}"#,
        ),
        (
            r#"orders.items@$i{"k": $i.name}"#,
            r#"{"orders": []}"#,
            r#"{"i": {"name": "B"}}"#,
            r#"{"k": "B"}"#,
        ),
        (
            r#"($y := a; missing.a#$x{"k": $exists($y := $$.b)}; $y.s)"#,
            a_b,
            "{}",
            "2",
        ),
        (
            r#"root.($y := a; (missing.a@$y.b)[$exists(%.k)]{"k": $y.s})"#,
            r#"{"root": {"a": {"s": 1}}}"#,
            "{}",
            r#"{"k": 1}"#,
        ),
        (
            r#"root.($y := a; (missing.a@$x.b)[$exists(%.k) or $exists($y := $$.b)]{"k": 1}; $y.s)"#,
            r#"{"root": {"a": {"s": 1}}, "b": {"s": 2}}"#,
            "{}",
            "2",
        ),
        ("($k := b; $@$x[$exists($k := a)]; $k.s)", a_b, "{}", "1"),
        // The key of a group, a function called in it and one called from it.
        (
            "($i := a; missing.b@$i{$string($i.s): 1})",
            a_b,
            "{}",
            r#"{"1": 1}"#,
        ),
        (
            r#"($i := a; missing.b@$i{"k": (function() { $i.s })()})"#,
            a_b,
            "{}",
            r#"{"k": 1}"#,
        ),
        (
            r#"($i := a; ($f := function() { $i.s }; missing.b@$i{"k": $f()}))"#,
            a_b,
            "{}",
            r#"{"k": 1}"#,
        ),
        // Groups in groups: what the inner one reads and assigns is of the frame around both.
        (
            r#"($i := a; missing.b@$i{"k": missing.b@$j{"k": $i.s}})"#,
            a_b,
            "{}",
            r#"{"k": {"k": 1}}"#,
        ),
        (
            r#"($y := a; missing.b@$i{"k": missing.b@$j{"k": $exists($y := $$.b)}}; $y.s)"#,
            a_b,
            "{}",
            "2",
        ),
        // An assignment that the next item reads.
        (
            r#"($y := {"s": 0}; [1, 2].[$y.s, missing.b#$i{"k": $exists($y := $$.a)}])"#,
            a_b,
            "{}",
            r#"[[0, {"k": true}], [1, {"k": true}]]"#,
        ),
        // The predicate of a block whose tuples the path that starts with it takes, and in a
        // step of a path that binds the name itself.
        (
            r#"($y := a; (missing.b@$y.c)[$exists(%.k) or $assert($y.s = 1, "no")].d; "ok")"#,
            a_b,
            "{}",
            r#""ok""#,
        ),
        (
            r#"((missing.b@$y.c)[$exists(%.k) or $assert($y.s = 1, "no")].d; "ok")"#,
            "{}",
            y,
            r#""ok""#,
        ),
        (
            r#"b@$y.((missing.c@$y.d)[$exists(%.k)]{"k": $y.s})"#,
            a_b,
            "{}",
            r#"{"k": 2}"#,
        ),
        // The first step binds the name: there are tuples, or nothing to group.
        (r#"($i := b; a@$i{"k": $i.s})"#, a_b, "{}", r#"{"k": 1}"#),
        (r#"($i := b; missing@$i{"k": $i.s})"#, a_b, "{}", "{}"),
    ];
    check_whole_and_cut(&cases);
}

/// A name read where the expression has not bound it is the built-in or the application's
/// variable, and what the expression binds wherever it may have (0.40 #78). Each gives
/// jsonata-js 2.3.3's result on its input and bindings whole, and cut by its reads.
#[test]
fn reads_follow_a_name_read_before_it_is_bound() {
    let items = r#"{"items": [{"p": 1, "q": 5}, {"p": 2, "q": 6}], "other": 1}"#;
    let a = r#"{"a": {"p": 7, "q": 8}, "other": 1}"#;
    let none = r#"{"orders": []}"#;
    let o = r#"{"o": {"id": 1}}"#;
    let cases = [
        // A variable named after the built-in that gives its value, and one of another scope.
        ("($count := $count(items); $count > 1)", items, "{}", "true"),
        (
            "($max := $max(items.p); items[p = $max].q)",
            items,
            "{}",
            "6",
        ),
        (
            r#"items.($string := $string(p); $string & "!")"#,
            items,
            "{}",
            r#"["1!", "2!"]"#,
        ),
        (
            "($reduce := $reduce([a, a], function($s, $v) { $s + $v.q }, 0); $reduce)",
            a,
            "{}",
            "16",
        ),
        (
            r#"($append := $append(a, {"p": 1}); $append.p)"#,
            a,
            "{}",
            "[7, 1]",
        ),
        (
            r#"($sort := $sort([a, {"p": 1, "q": 2}], function($l, $r) { $l.p > $r.p }); $sort.q)"#,
            a,
            "{}",
            "[2, 8]",
        ),
        (
            "($f := function($count) { $count * 2 }; $f($count(items)))",
            items,
            "{}",
            "4",
        ),
        (
            "($f := function($string) { $string.q }; $f(a) & $string(a.p))",
            a,
            "{}",
            r#""87""#,
        ),
        ("(($count := 5); $count(items))", items, "{}", "2"),
        ("(items@$i.[$count := 1]; $count(items))", items, "{}", "2"),
        // The built-in for the first item, and the variable for the next.
        (
            "[1, 2].$append($$.a ~> $count, $exists($count := function($v) { $v.q }))",
            a,
            "{}",
            "[1, true, 8, true]",
        ),
        (
            "[1, 2].$append($map($$.a, function($v) { $v.p }), $exists($map := function($v) { $v.q }))",
            a,
            "{}",
            "[7, true, 8, true]",
        ),
        (
            r#"[1, 2].$append($lookup($$.a, "p"), $exists($lookup := function($v, $k) { $v.q }))"#,
            a,
            "{}",
            "[7, true, 8, true]",
        ),
        (
            r#"[1, 2].$append($$.orders.items@$o{$string(sku): $o.id}, $exists($string := function($v) { "k" }))"#,
            none,
            o,
            r#"[{}, true, {"k": 1}, true]"#,
        ),
        // In a function called before the name is bound, and after.
        (
            "($f := function() { $count(a) }; $r := $f(); $count := function($v) { $v.p }; [$r, $f()])",
            a,
            "{}",
            "[1, 7]",
        ),
        (
            r#"($f := function() { $lookup(a, "p") }; $r := $f(); $lookup := function($v) { $v.q }; [$r, $f()])"#,
            a,
            "{}",
            "[7, 8]",
        ),
        // A variable of the name of the built-in that a key calls gives a key for no item.
        (
            r#"($string := function($v) { "k" }; orders.items@$o{$string(sku): $o.id})"#,
            none,
            o,
            r#"{"k": 1}"#,
        ),
        (
            r#"($f := function() { orders.items@$o{$string(sku): $o.id} }; $string := function($v) { "k" }; $f())"#,
            none,
            o,
            r#"{"k": 1}"#,
        ),
        // A built-in taken as a value is called with its context.
        (
            "($f := $string; $string := 1; a.$f())",
            r#"{"a": {"p": 7}}"#,
            "{}",
            r#""{\"p\":7}""#,
        ),
        // The application's variable, and a parameter of its name.
        ("($x := $x + 1; $x)", items, r#"{"x": 2}"#, "3"),
        ("($x := $x.p; $x)", items, r#"{"x": {"p": 3, "q": 4}}"#, "3"),
        (
            "($f := function($rate) { $rate * 2 }; $f(items[0].p) + $rate)",
            items,
            r#"{"rate": 5}"#,
            "7",
        ),
    ];
    check_whole_and_cut(&cases);
}

/// Whether the initial value of `$reduce` is there tells which items its function is called
/// for, though the function does not use its accumulator (0.40 #74): cut by its reads, each
/// expression fails where jsonata-js 2.3.3 does, and only there.
#[test]
fn the_initial_value_of_reduce_is_read() {
    let check = r#"function($v, $w) { $assert($w.q > 0, "bad quantity") }"#;
    let cases = [
        (format!(r#"($reduce(a, {check}, $start); "ok")"#), true),
        (format!(r#"(a ~> $reduce({check}, $start); "ok")"#), true),
        (format!(r#"($reduce(a, {check}, b.c); "ok")"#), true),
        // Nothing starts it: one item is the result, and the function is not called.
        (format!(r#"($reduce(a, {check}, $other); "ok")"#), false),
        (format!(r#"($reduce(a, {check}); "ok")"#), false),
    ];
    let input = serde_json::json!({"a": [{"q": -1}], "b": {"c": 0}});
    let mut values = Map::new();
    values.insert("start".to_owned(), Value::Bool(true));
    for (source, fails) in cases {
        let expr = Expression::compile(&source).unwrap();
        let reads = expr.reads();
        let cut = Document::parse_cut(&input.to_string(), reads.input().unwrap()).unwrap();
        let whole = bindings(&values, None);
        let read = bindings(&values, Some(&reads));
        for result in [
            expr.evaluate_with(Some(&input), &whole, &Options::default()),
            expr.evaluate_document(&cut, &read, &Options::default()),
        ] {
            match result {
                Ok(value) => assert!(!fails && value == Some("ok".into()), "{source}"),
                Err(e) => assert!(fails && e.code() == "D3141", "{source}: {e}"),
            }
        }
    }
}

/// A function that a transform stores in the object it updates is called from there by the delete, by
/// the update of an object that the pattern gives again, and by that of one which holds another: on a
/// value of the input, it reads what it takes of it (0.41.1 #1). Each gives jsonata-js 2.3.3's result
/// on its input and bindings whole, and cut by its reads.
#[test]
fn a_function_that_a_transform_stores_reads_its_context() {
    let input = r#"{"a": {"s": 1, "t": 2}, "b": {"s": 3}}"#;
    let object = r#""{\"s\":1,\"t\":2}""#;
    check_whole_and_cut(&[
        // The delete.
        (
            r#"$keys({"{\"s\":3}": 5, "z": 1} ~> |$|{"f": $string}, ($q := f; $$.b.$q())|)"#,
            input,
            "{}",
            r#"["z", "f"]"#,
        ),
        (
            r#"$keys({"1": 0, "3": 0} ~> |$|{"f": function($v)<x-:x> { $v }}, ($q := f; $string($$.b.$q().s))|)"#,
            input,
            "{}",
            r#"["1", "f"]"#,
        ),
        // The update of an object given again.
        (
            r#"({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($q := f; $$.a.$q())}|).r"#,
            input,
            "{}",
            object,
        ),
        (
            r#"({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($q := f; $x.$q())}|).r"#,
            "{}",
            r#"{"x": {"s": 9}}"#,
            r#""{\"s\":9}""#,
        ),
        // And of one that holds another.
        (
            r#"({"k": {}} ~> |[k, $]|{"f": $string, "r": $exists(k.f) ? ($q := k.f; $$.a.$q())}|).r"#,
            input,
            "{}",
            object,
        ),
        // Found again by a variable and by `$lookup`.
        (
            r#"({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($o := $; $$.a.($o.f)())}|).r"#,
            input,
            "{}",
            object,
        ),
        (
            r#"({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($q := $lookup($, "f"); $$.a.$q())}|).r"#,
            input,
            "{}",
            object,
        ),
        // One that hands its context on, and one composed with another that takes it.
        (
            r#"({} ~> |[$, $]|{"f": function() { $string() }, "r": $exists(f) ? ($q := f; $$.a.$q())}|).r"#,
            input,
            "{}",
            object,
        ),
        (
            r#"({} ~> |[$, $]|{"f": function() { "t" }, "r": $exists(f) ? ($q := f ~> $lookup; $$.a.$q())}|).r"#,
            input,
            "{}",
            "2",
        ),
    ]);
    // A variable given whole, which an evaluation of a document converts as far as it is read.
    let expr = Expression::compile(
        r#"({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($q := f; $x.$q())}|).r"#,
    )
    .unwrap();
    let result = expr.evaluate_document(
        &Document::undefined(),
        &Bindings::new().var("x", serde_json::json!({"s": 9})),
        &Options::default(),
    );
    assert_eq!(result.unwrap(), Some(r#"{"s":9}"#.into()));
}

/// `T1007` names a binding, which the reads keep (it gave `T1008` once bindings were cut).
#[test]
fn a_partial_application_of_no_function_names_its_binding_when_cut() {
    let expr = Expression::compile("foo(?)").unwrap();
    let mut values = Map::new();
    values.insert("foo".to_owned(), Value::Bool(true));
    let reads = expr.reads();
    let err = expr
        .evaluate_with(None, &bindings(&values, Some(&reads)), &Options::default())
        .unwrap_err();
    assert_eq!(err.code(), "T1007");
}

/// The error of a call looks up the name of the step it calls once the step is evaluated, which
/// may bind it (0.40 #78): each gives jsonata-js 2.3.3's code whole and cut by its reads.
#[test]
fn an_error_looks_up_a_name_that_the_step_it_calls_may_bind() {
    let flag = r#"{"foo": 1, "flag": {"a": 1}}"#;
    let zero = r#"{"foo": 1, "flag": 0}"#;
    for (source, input, values, code) in [
        ("foo[$count([$foo := $$.flag]) > 5]()", flag, "{}", "T1005"),
        ("foo[$count([$foo := $$.flag]) > 5]()", zero, "{}", "T1006"),
        // The expression's own hides the application's.
        (
            "foo[$count([$foo := $$.flag]) > 5]()",
            zero,
            r#"{"foo": 1}"#,
            "T1006",
        ),
        ("foo[$count([$foo := $$.flag]) > 5](?)", flag, "{}", "T1007"),
        ("foo[$count([$foo := $$.flag]) > 5](?)", zero, "{}", "T1008"),
        // A predicate runs once for no item.
        (
            "nope[$count([$nope := $$.flag]) > 5]()",
            flag,
            "{}",
            "T1005",
        ),
    ] {
        let expr = Expression::compile(source).unwrap();
        let input: Value = serde_json::from_str(input).unwrap();
        let values: Map<String, Value> = serde_json::from_str(values).unwrap();
        let options = Options::default();
        let whole = expr.evaluate_with(Some(&input), &bindings(&values, None), &options);
        assert_eq!(whole.unwrap_err().code(), code, "{source}");
        let reads = expr.reads();
        let cut = Document::parse_cut(&input.to_string(), reads.input().unwrap()).unwrap();
        let cut = expr.evaluate_document(&cut, &bindings(&values, Some(&reads)), &options);
        assert_eq!(cut.unwrap_err().code(), code, "{source} cut");
    }
}

/// A lambda passed as it is takes the input it was made in, which a call in tail position of
/// its body takes as its context (0.39 #10): each expression gives jsonata-js 2.3.1's result
/// on its input and bindings cut by its reads.
#[test]
fn a_callback_passed_as_it_is_keeps_its_context_when_cut() {
    let cases = [
        (
            r#"$map([1], function($e) { $map([2], function($f) { $string() }) })"#,
            r#"{"secret": 42}"#,
            r#"["{\"secret\":42}"]"#,
        ),
        (
            r#"($p := a.($map(?, function($v) { $string() })); b.$p([1]))"#,
            r#"{"a": {"secret": 42}, "b": {"other": 1}}"#,
            r#""{\"secret\":42}""#,
        ),
    ];
    for (source, input, expected) in cases {
        let expr = Expression::compile(source).unwrap();
        let input: Value = serde_json::from_str(input).unwrap();
        let expected: Value = serde_json::from_str(expected).unwrap();
        let read = expr.reads().input().cloned().unwrap();
        let cut = Document::parse_cut(&input.to_string(), &read).unwrap();
        let cut = expr
            .evaluate_document(&cut, &Bindings::new(), &Options::default())
            .unwrap();
        assert_eq!(cut, Some(expected.clone()), "{source} cut by {read:?}");
        let whole = expr.evaluate(Some(&input), &Bindings::new()).unwrap();
        assert_eq!(whole, Some(expected), "{source}");
    }
    // The bindings `evaluate_document_with` cuts by the reads.
    let expr = Expression::compile(
        r#"$x.$map([1], function($e) { $map([2], function($f) { $string() }) })"#,
    )
    .unwrap();
    let bindings = Bindings::new().var("x", serde_json::json!({"secret": 42}));
    let result = expr
        .evaluate_document_with(&Document::undefined(), &[], &bindings, &Options::default())
        .unwrap();
    assert_eq!(result, Some(serde_json::json!("{\"secret\":42}")));
}

/// `Expression::builtins` (0.40 #20): every suite case gives its result, or its error code,
/// when each built-in it does not name is taken by a host function that fails, so that no
/// evaluation calls a built-in the list leaves out. Cases that name `$eval` are left out: the
/// string it evaluates may name any built-in.
#[test]
fn every_suite_case_calls_only_the_builtins_it_names() {
    let cases = cases();
    let mut failures = Vec::new();
    let mut compared = 0;
    for case in &cases {
        let Ok(expr) = Expression::compile(&case.expr) else {
            continue;
        };
        let named = expr.builtins();
        assert!(named.is_sorted(), "{}: {named:?}", case.id);
        if named.contains(&"eval") {
            continue;
        }
        let plain = bindings(&case.bindings, None);
        let whole = expr.evaluate_with(case.input.as_ref(), &plain, &case.options);
        let mut refused = bindings(&case.bindings, None);
        for info in jlens_core::function_catalog() {
            // A transform copies with `$clone`, which it does not name.
            if !named.contains(&info.name)
                && info.name != "clone"
                && !case.bindings.contains_key(info.name)
            {
                let fails = HostFunction::new(1, |_, _| {
                    Err(Error::new("X0001").with("message", "a built-in not named"))
                });
                refused = refused.function(info.name, fails);
            }
        }
        let refused = expr.evaluate_with(case.input.as_ref(), &refused, &case.options);
        if let (Some(whole), Some(refused)) = (outcome(whole), outcome(refused)) {
            compared += 1;
            if whole != refused {
                failures.push(format!(
                    "{}: {}\n  builtins: {named:?}\n  whole:   {whole}\n  refused: {refused}",
                    case.id, case.expr
                ));
            }
        }
    }
    assert!(compared > 1000, "{compared} cases compared");
    assert!(
        failures.is_empty(),
        "{} of {compared} cases differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn the_builtins_an_expression_names() {
    let cases: [(&str, &[&str]); 12] = [
        ("$sum(a) + $count(a)", &["count", "sum"]),
        // Named, not called.
        ("$map(items, $string)", &["map", "string"]),
        // Through an alias, and on the right of `~>`.
        ("($f := $max; a ~> $f())", &["max"]),
        ("a ~> $uppercase", &["uppercase"]),
        // A partial application, a lambda's body, a predicate, a sort key, a group, a template.
        ("$substring(?, 1)", &["substring"]),
        ("function($x) { $abs($x) }", &["abs"]),
        (
            "items[$contains(name, 'a')]^($length(name)){name: $sum(price)}",
            &["contains", "length", "sum"],
        ),
        ("«total: {$sum(price)}»", &["sum"]),
        // A local of a built-in's name counts as the built-in.
        ("($sum := function($x) { $x }; $sum(1))", &["sum"]),
        // A step's name never calls a built-in; a transform's copy is not named.
        ("sum(a)", &[]),
        ("$ ~> | a | {'b': 1} |", &[]),
        ("$eval(s) & $ & $$ & $x", &["eval"]),
    ];
    for (source, expected) in cases {
        let expr = Expression::compile(source).unwrap();
        assert_eq!(expr.builtins(), expected, "{source}");
    }
}

/// What `$eval` evaluates names built-ins the list cannot give, which a binding of the same
/// name refuses all the same (the guide's advice, 0.40 #20): its error comes back as `D3121`,
/// as every error of the string's does.
#[test]
fn a_binding_refuses_a_builtin_inside_eval() {
    let expr = Expression::compile("$eval('$' & 'now()')").unwrap();
    assert_eq!(expr.builtins(), ["eval"]);
    let refused = Bindings::new().function(
        "now",
        HostFunction::new(0, |_, _| {
            Err(Error::new("X0001").with("message", "$now is not allowed"))
        }),
    );
    let error = expr.evaluate(None, &refused).unwrap_err();
    assert_eq!(error.code(), "D3121");
    let allowed = expr.evaluate(None, &Bindings::new()).unwrap();
    assert!(allowed.is_some_and(|now| now.is_string()));
}

/// A variable an evaluation works on and discards counts in its limits on every route: against a
/// document, which converts the variables the expression reads, `([$p]; 1)` took 4 steps of the
/// 199 it takes elsewhere, and built no array too long (0.41 #11).
#[test]
fn a_discarded_variable_counts_in_the_limits_on_every_route() {
    let bindings = Bindings::new().var("p", (0..100_000).collect::<Vec<_>>());
    let input = json!({"a": [1, 2]});
    let document = Document::new(&input);
    for (source, fewest) in [
        ("([$p]; 1)", 90),
        ("($q := [$p, $p]; 1)", 180),
        ("($append($p, $p); 1)", 90),
        ("($reverse($p); 1)", 90),
        ("(a.$p; 1)", 180),
        ("($map(a, function() { $p }); 1)", 5),
    ] {
        let expr = Expression::compile(source).unwrap();
        let level = AuditOptions::decisions();
        let steps = expr.evaluate_audited(Some(&input), &bindings, &Options::new(), &level);
        let steps = steps.1.header.steps;
        assert!(steps >= fewest, "{source}: {steps}");
        for (options, code) in [
            (Options::new().max_steps(steps), None),
            (Options::new().max_steps(steps - 1), Some("U1006")),
            (Options::new().max_array_length(1), Some("U1001")),
        ] {
            let elsewhere = expr.evaluate_with(Some(&input), &bindings, &options);
            let against = expr.evaluate_document(&document, &bindings, &options);
            for result in [elsewhere, against] {
                let found = result.as_ref().err().map(|e| e.code());
                assert_eq!(found, code, "{source}: {options:?}");
            }
        }
    }
}
