//! Functions provided by the host through `Bindings::function`. The expected results are those
//! of jsonata-js 2.2.2 with the same functions passed in its bindings or registered with
//! `registerFunction`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use jlens_core::audit::{AuditOptions, OutcomeKind};
use jlens_core::input::{Sink, Source};
use jlens_core::output::Builder;
use jlens_core::{Bindings, Document, Error, Expression, HostFunction, Options};
use serde_json::{Value, json};

fn number(args: &[Option<Value>], i: usize) -> f64 {
    args.get(i)
        .and_then(Option::as_ref)
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

/// `$add(a, b)`, without a signature.
fn add() -> HostFunction {
    HostFunction::new(2, |args, _| {
        Ok(Some(json!(number(args, 0) + number(args, 1))))
    })
}

/// `$args(...)`: the arguments it receives, as an array (`null` for undefined).
fn args_of(arity: usize) -> HostFunction {
    HostFunction::new(arity, |args, _| {
        Ok(Some(Value::Array(
            args.iter()
                .map(|a| a.clone().unwrap_or(Value::Null))
                .collect(),
        )))
    })
}

fn eval_with(
    expr: &str,
    input: Option<Value>,
    bindings: &Bindings,
) -> Result<Option<Value>, Error> {
    Expression::compile(expr)
        .unwrap()
        .evaluate(input.as_ref(), bindings)
}

fn eval(expr: &str, input: Option<Value>, bindings: &Bindings) -> Option<Value> {
    eval_with(expr, input, bindings).unwrap_or_else(|e| panic!("{expr}: {e}"))
}

#[test]
fn calls_with_the_arguments_given() {
    let b = Bindings::new()
        .function("add", add())
        .function("args", args_of(1));
    assert_eq!(eval("$add(1, 2)", None, &b), Some(json!(3)));
    assert_eq!(
        eval("$add(price, 0.5)", Some(json!({"price": 2})), &b),
        Some(json!(2.5))
    );
    // Without a signature, arguments are passed as given, however many there are.
    assert_eq!(eval("$args()", None, &b), Some(json!([])));
    assert_eq!(
        eval("$args(1, 'a', missing)", Some(json!({})), &b),
        Some(json!([1, "a", null]))
    );
    // Arrays, objects and sequences arrive as JSON.
    assert_eq!(
        eval(
            "$args(items.n, {'k': items[0]})",
            Some(json!({"items": [{"n": 1}, {"n": 2}]})),
            &b
        ),
        Some(json!([[1, 2], {"k": {"n": 1}}]))
    );
}

#[test]
fn results_are_values_of_the_expression() {
    let b = Bindings::new()
        .function(
            "pair",
            HostFunction::new(0, |_, _| Ok(Some(json!([{"a": 1}, {"a": 2}])))),
        )
        .function("nothing", HostFunction::new(0, |_, _| Ok(None)));
    assert_eq!(eval("$pair().a", None, &b), Some(json!([1, 2])));
    assert_eq!(eval("$count($pair())", None, &b), Some(json!(2)));
    assert_eq!(eval("$nothing()", None, &b), None);
    assert_eq!(eval("$exists($nothing())", None, &b), Some(json!(false)));
}

#[test]
fn fallbacks_call_their_left_side_once() {
    // jsonata-js evaluates the left side of `?:` and `??` twice: once to test it, once for the
    // result. jlens keeps the value it tested.
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let b = Bindings::new().function(
        "next",
        HostFunction::new(0, move |_, _| {
            Ok(Some(json!(counter.fetch_add(1, Ordering::SeqCst) + 1)))
        }),
    );
    assert_eq!(eval("$next() ?: 0", None, &b), Some(json!(1)));
    assert_eq!(eval("$next() ?? 0", None, &b), Some(json!(2)));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn signatures_check_and_complete_the_arguments() {
    let tax = HostFunction::with_signature("<n-n?:n>", |args, _| {
        let rate = args[1].as_ref().and_then(Value::as_f64).unwrap_or(0.25);
        Ok(Some(json!(number(args, 0) * rate)))
    })
    .unwrap();
    assert_eq!(tax.arity(), 2);
    assert_eq!(tax.signature().unwrap().definition, "<n-n?:n>");
    let b = Bindings::new().function("tax", tax);
    assert_eq!(eval("$tax(100)", None, &b), Some(json!(25)));
    assert_eq!(eval("$tax(100, 0.5)", None, &b), Some(json!(50)));
    // The `-` modifier takes the context value.
    assert_eq!(
        eval("price.$tax()", Some(json!({"price": 8})), &b),
        Some(json!(2))
    );
    assert_eq!(eval("$tax()", Some(json!(21)), &b), Some(json!(5.25)));

    let err = eval_with("$tax('x')", None, &b).unwrap_err();
    assert_eq!(err.code(), "T0410");
    assert_eq!(err.position(), Some(5));
    assert_eq!(err.token().as_deref(), Some("tax"));

    // An array parameter wraps a single value.
    let b = Bindings::new().function(
        "first",
        HostFunction::with_signature("<a<n>:n>", |args, _| {
            Ok(args[0].as_ref().map(|a| a[0].clone()))
        })
        .unwrap(),
    );
    assert_eq!(eval("$first(7)", None, &b), Some(json!(7)));
    assert_eq!(
        eval_with("$first(['x'])", None, &b).unwrap_err().code(),
        "T0412"
    );
}

/// A `-` parameter takes the context value as `HostCall::input` gives it: an input array is
/// the array itself, not the wrapper that makes it one context value, which jsonata-js passes
/// (`[[1, 2]]`, compatibility.md).
#[test]
fn a_context_parameter_takes_an_input_array_unwrapped() {
    let b = Bindings::new()
        .function(
            "same",
            HostFunction::with_signature("<x-:x>", |args, _| Ok(args[0].clone())).unwrap(),
        )
        .function(
            "items",
            HostFunction::with_signature("<a-:x>", |args, _| Ok(args[0].clone())).unwrap(),
        );
    assert_eq!(
        eval("$same()", Some(json!([1, 2])), &b),
        Some(json!([1, 2]))
    );
    assert_eq!(
        eval("$items()", Some(json!([1, 2])), &b),
        Some(json!([1, 2]))
    );
    assert_eq!(eval("$same()", Some(json!([[1]])), &b), Some(json!([[1]])));
    assert_eq!(
        eval("a.$same()", Some(json!({"a": [1, 2]})), &b),
        Some(json!([1, 2]))
    );
}

/// An array parameter with `-` gets an array from the context, as from an argument: a single
/// value is wrapped and the items are checked against the subtype, where jsonata-js passes the
/// context as it is (compatibility.md).
#[test]
fn an_array_context_parameter_gets_an_array() {
    let first = |signature| {
        HostFunction::with_signature(signature, |args, _| {
            let items = args[0]
                .as_ref()
                .expect("an array, as the signature requires");
            Ok(Some(items.as_array().expect("an array")[0].clone()))
        })
        .unwrap()
    };
    let b = Bindings::new()
        .function("first", first("<a-:x>"))
        .function("firstn", first("<a<n>-:n>"));
    assert_eq!(eval("$first()", Some(json!(5)), &b), Some(json!(5)));
    assert_eq!(
        eval("a.$first()", Some(json!({"a": "x"})), &b),
        Some(json!("x"))
    );
    assert_eq!(eval("$first()", Some(json!([7, 8])), &b), Some(json!(7)));
    assert_eq!(eval("$firstn()", Some(json!(5)), &b), Some(json!(5)));
    assert_eq!(eval("$firstn()", Some(json!([7, 8])), &b), Some(json!(7)));
    for (source, input) in [
        ("$firstn()", json!("x")),
        ("$firstn()", json!([1, "x"])),
        ("a.$firstn()", json!({"a": {"b": 1}})),
    ] {
        let err = eval_with(source, Some(input), &b).unwrap_err();
        assert_eq!(err.code(), "T0412", "{source}");
    }
    // No context: the function gets undefined, as for an argument left out.
    let b = b.function(
        "given",
        HostFunction::with_signature("<a-:b>", |args, _| Ok(Some(json!(args[0].is_some()))))
            .unwrap(),
    );
    assert_eq!(eval("$given()", None, &b), Some(json!(false)));
}

/// A partial application checks a host function's signature, as a call does, so the function
/// gets what its signature promises; jsonata-js checks none (compatibility.md).
#[test]
fn a_partial_application_checks_the_signature() {
    let twice = HostFunction::with_signature("<fx:x>", |args, call| {
        let f = call
            .function(0)
            .expect("a function, as the signature requires");
        let once = f.call(&[args[1].clone()])?;
        f.call(&[once])
    })
    .unwrap();
    let first = HostFunction::with_signature("<a<n>:n>", |args, _| {
        Ok(args[0].as_ref().map(|a| a[0].clone()))
    })
    .unwrap();
    let tax = HostFunction::with_signature("<n-n?:n>", |args, _| {
        let rate = args[1].as_ref().and_then(Value::as_f64).unwrap_or(0.25);
        Ok(Some(json!(number(args, 0) * rate)))
    })
    .unwrap();
    let b = Bindings::new()
        .function("twice", twice)
        .function("first", first)
        .function("tax", tax);
    let err = eval_with("$twice(?, 2)(123)", None, &b).unwrap_err();
    assert_eq!(err.code(), "T0410");
    assert_eq!(
        eval("$twice(?, 2)(function($n) { $n * 3 })", None, &b),
        Some(json!(18))
    );
    // The signature completes the arguments too: a single value in an array.
    assert_eq!(eval("$first(?)(7)", None, &b), Some(json!(7)));
    assert_eq!(
        eval_with("$first(?)(['x'])", None, &b).unwrap_err().code(),
        "T0412"
    );
    // An argument left out is undefined, which an optional parameter takes.
    assert_eq!(eval("$tax(?)(100)", None, &b), Some(json!(25)));
    assert_eq!(eval("$tax(?, 0.5)(100)", None, &b), Some(json!(50)));
}

/// An argument stands in the place of its parameter: no context value takes it, so one of
/// another type fails, where the next parameter took it and the function got the first
/// undefined. An optional function can be left out, which failed (0.41 #12).
#[test]
fn a_partial_application_checks_each_place() {
    let cut = HostFunction::with_signature("<s-n?s?:a>", |args, _| Ok(Some(json!(args)))).unwrap();
    let pick = HostFunction::with_signature("<af?:b>", |_, call| {
        Ok(Some(json!(call.function(1).is_some())))
    })
    .unwrap();
    let b = Bindings::new().function("cut", cut).function("pick", pick);
    for (source, index) in [
        ("$cut(?, 1)(5)", 1),
        ("$cut(?, 'x')('a')", 2),
        ("$cut(?, ?, ?)('a', 'x')", 2),
        ("$cut(?, 1, 2)('a')", 3),
        ("$cut(?, 1, 'x', 4)('a')", 4),
        ("$pick(?, 1)([1])", 2),
        ("$pick(?, $missing)([1])", 2),
    ] {
        let err = eval_with(source, Some(json!("in")), &b).unwrap_err();
        assert_eq!(err.code(), "T0410", "{source}");
        assert_eq!(err.detail("index"), Some(&json!(index)), "{source}");
    }
    for (source, expected) in [
        ("$cut(?, 1)('a')", json!(["a", 1, null])),
        ("$cut(?, $missing, 'x')('a')", json!(["a", null, "x"])),
        ("$cut(?, ?, 'x')('a')", json!(["a", null, "x"])),
        ("$cut(?)()", json!([null, null, null])),
        ("$cut(?, ?, ?)(?, 1)('a')", json!(["a", 1, null])),
        ("$pick(?)([1])", json!(false)),
        ("$pick(?, ?)(?)([1])", json!(false)),
        ("$pick(?, $cut)([1])", json!(true)),
    ] {
        assert_eq!(
            eval(source, Some(json!("in")), &b),
            Some(expected),
            "{source}"
        );
    }
}

/// A partial application of a host function keeps the arguments past its arity, as a call
/// passes them: a `+` parameter takes several, and `$all(?, 2)(1)` gave the function `[1]`
/// (0.39 #42).
#[test]
fn a_partial_application_keeps_every_argument() {
    let all = HostFunction::with_signature("<n+:a>", |args, _| Ok(Some(json!(args)))).unwrap();
    let loose = HostFunction::new(1, |args, _| Ok(Some(json!(args))));
    let b = Bindings::new()
        .function("all", all)
        .function("loose", loose);
    for (source, expected) in [
        ("$all(?, 2)(1)", json!([1, 2])),
        ("$all(1, ?)(2)", json!([1, 2])),
        ("$all(1, ?, 3)(2)", json!([1, 2, 3])),
        ("$all(?, ?, 3)(1, 2)", json!([1, 2, 3])),
        ("$loose(?, 2)(1)", json!([1, 2])),
    ] {
        assert_eq!(eval(source, None, &b), Some(expected), "{source}");
    }
}

#[test]
fn invalid_signatures_are_rejected() {
    let err = HostFunction::with_signature("<n<s>:n>", |_, _| Ok(None)).unwrap_err();
    assert!(err.code().starts_with("S04"), "{err}");
}

#[test]
fn errors_point_at_the_call() {
    let fail = HostFunction::new(0, |_, _| {
        Err(Error::new("ACME01").with("message", "The rate service is down"))
    });
    let b = Bindings::new().function("rate", fail);
    let err = eval_with("1 + $rate()", None, &b).unwrap_err();
    assert_eq!(err.code(), "ACME01");
    assert_eq!(err.message(), "The rate service is down");
    assert_eq!(err.position(), Some(10));
    assert_eq!(err.token().as_deref(), Some("rate"));
    // With a code of the catalog, the message given stays the message: the template, filled
    // with the call's token, gave `The right side of the "sub" operator…` (0.38 #8).
    let inner = Expression::compile("1 + 'a'").unwrap();
    let message = inner
        .evaluate(None, &Bindings::new())
        .unwrap_err()
        .message();
    let sub = HostFunction::new(0, move |_, _| {
        Err(Error::new("T2002").with("message", message.clone()))
    });
    let err = eval_with("$sub()", None, &Bindings::new().function("sub", sub)).unwrap_err();
    assert_eq!(err.code(), "T2002");
    assert_eq!(
        err.message(),
        r#"The right side of the "+" operator must evaluate to a number"#
    );
}

#[test]
fn the_call_gives_the_context_value() {
    let input_of = HostFunction::new(0, |_, call| Ok(call.input()));
    let b = Bindings::new().function("input", input_of);
    assert_eq!(
        eval("$input()", Some(json!({"a": 1})), &b),
        Some(json!({"a": 1}))
    );
    assert_eq!(
        eval("a.$input()", Some(json!({"a": {"b": 2}})), &b),
        Some(json!({"b": 2}))
    );
    assert_eq!(
        eval("items.$input()", Some(json!({"items": [1, 2]})), &b),
        Some(json!([1, 2]))
    );
    // An input array is the context value as a whole.
    assert_eq!(
        eval("$input()", Some(json!([1, 2])), &b),
        Some(json!([1, 2]))
    );
    assert_eq!(eval("$input()", None, &b), None);
}

#[test]
fn the_context_value_is_converted_only_when_asked_for() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let b = Bindings::new().function(
        "tick",
        HostFunction::new(0, move |_, _| {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(Some(json!(1)))
        }),
    );
    assert_eq!(
        eval("$sum(items.$tick())", Some(json!({"items": [1, 2, 3]})), &b),
        Some(json!(3))
    );
    assert_eq!(calls.load(Ordering::Relaxed), 3);
}

#[test]
fn higher_order_functions_pass_as_many_arguments_as_the_arity() {
    let b = Bindings::new()
        .function("one", args_of(1))
        .function("two", args_of(2))
        .function("three", args_of(3));
    assert_eq!(
        eval("$map([5, 6], $one)", None, &b),
        Some(json!([[5], [6]]))
    );
    assert_eq!(
        eval("$map([5, 6], $two)", None, &b),
        Some(json!([[5, 0], [6, 1]]))
    );
    assert_eq!(
        eval("$map([5, 6], $three)", None, &b),
        Some(json!([[5, 0, [5, 6]], [6, 1, [5, 6]]]))
    );
    let positive = HostFunction::new(1, |args, _| Ok(Some(json!(number(args, 0) > 0.0))));
    let b = Bindings::new()
        .function("positive", positive)
        .function("add", add());
    assert_eq!(
        eval("$filter([-1, 2, 3], $positive)", None, &b),
        Some(json!([2, 3]))
    );
    assert_eq!(eval("$reduce([1, 2, 3], $add)", None, &b), Some(json!(6)));
    assert_eq!(
        eval("[1, 2, 3][$positive($ - 2)]", None, &b),
        Some(json!(3))
    );
}

#[test]
fn partial_application_and_chaining() {
    let b = Bindings::new()
        .function("args", args_of(3))
        .function("add", add());
    // `$f(?, 5)` has one parameter left: the others are bound, or undefined.
    assert_eq!(
        eval("($h := $args(?, 5); $h(1))", None, &b),
        Some(json!([1, 5, null]))
    );
    assert_eq!(
        eval("($h := $args(?, 5); $h(2, 3))", None, &b),
        Some(json!([2, 5, null]))
    );
    assert_eq!(eval("$add(?, 1)(41)", None, &b), Some(json!(42)));
    assert_eq!(
        eval("($h := $args(?, 5, ?); $h(?, 9)(1))", None, &b),
        Some(json!([1, 5, 9]))
    );
    let triple = HostFunction::new(1, |args, _| Ok(Some(json!(number(args, 0) * 3.0))));
    let b = b.function("triple", triple);
    assert_eq!(eval("$add(1, 1) ~> $triple", None, &b), Some(json!(6)));
    assert_eq!(
        eval("($c := $add(?, 1) ~> $triple; $c(1))", None, &b),
        Some(json!(6))
    );
}

#[test]
fn host_functions_are_function_values() {
    let b = Bindings::new().function("add", add());
    assert_eq!(eval("$type($add)", None, &b), Some(json!("function")));
    assert_eq!(eval("$string($add)", None, &b), Some(json!("")));
    assert_eq!(eval("$add = $add", None, &b), Some(json!(true)));
    assert_eq!(eval("($f := $add; $f(1, 2))", None, &b), Some(json!(3)));
    assert_eq!(eval("$eval('$add(1, 2)')", None, &b), Some(json!(3)));
    // A function as the result is undefined, and a function argument arrives as undefined.
    assert_eq!(eval("$add", None, &b), None);
    let b = b.function("args", args_of(1));
    assert_eq!(
        eval("$args($add, function($x) { $x })", None, &b),
        Some(json!([null, null]))
    );
}

#[test]
fn bindings_shadow_built_in_functions() {
    let b = Bindings::new().function("sum", HostFunction::new(1, |_, _| Ok(Some(json!("mine")))));
    assert_eq!(eval("$sum([1, 2])", None, &b), Some(json!("mine")));
    // An expression's own bindings shadow host functions.
    assert_eq!(
        eval("($sum := function($a) { 0 }; $sum([1]))", None, &b),
        Some(json!(0))
    );
    // The analysis takes `$sum` as the built-in: an application that cuts its input by it asks
    // first whether the bindings hide one (0.38 #8).
    let expr = Expression::compile("$sum(a)").unwrap();
    assert!(expr.hides_builtin(&b));
    assert!(expr.hides_builtin(&Bindings::new().var("sum", 1)));
    assert!(!expr.hides_builtin(&Bindings::new()));
    assert!(!expr.hides_builtin(&Bindings::new().function("count", add()).var("x", 1)));
    // `count()` looks up a variable `count`.
    assert!(
        Expression::compile("count()")
            .unwrap()
            .hides_builtin(&Bindings::new().var("count", 1))
    );
}

#[test]
fn host_functions_are_looked_up_when_no_frame_holds_the_name() {
    let sum = HostFunction::new(1, |_, _| Ok(Some(json!("mine"))));
    let b = Bindings::new().function("add", add()).function("sum", sum);
    // A host function takes the place of a built-in in a lambda too, and keeps its value: the
    // one a lambda finds is the one the expression finds.
    assert_eq!(
        eval("(function($x) { $sum($x) })([1])", None, &b),
        Some(json!("mine"))
    );
    assert_eq!(eval("$sum = $sum", None, &b), Some(json!(true)));
    assert_eq!(
        eval("(function() { $add })() = $add", None, &b),
        Some(json!(true))
    );
    // A function bound in a lambda, or by the expression, takes the place of a host function.
    assert_eq!(
        eval(
            "(function($add) { $add(2, 3) })(function($a, $b) { $a * $b })",
            None,
            &b
        ),
        Some(json!(6))
    );
    assert_eq!(
        eval("($add(1, 2); $add := 5; $add)", None, &b),
        Some(json!(5))
    );
    // A document variable takes the place of a host function of the same name.
    let doc = Document::new(&json!({}));
    let seven = Document::new(&json!(7));
    let result = Expression::compile("$add").unwrap().evaluate_document_with(
        &doc,
        &[("add", &seven)],
        &b,
        &Options::default(),
    );
    assert_eq!(result.unwrap(), Some(json!(7)));
    // A host function named without `$` is a forgotten `$`, as a built-in is.
    let err = eval_with("add(1, 2)", None, &b).unwrap_err();
    assert_eq!(err.code(), "T1005");
}

#[test]
fn a_name_holds_a_value_or_a_function() {
    let b = Bindings::new().var("f", 1).function("f", add());
    assert!(b.get("f").is_none());
    assert_eq!(eval("$f(1, 2)", None, &b), Some(json!(3)));
    let b = b.var("f", 1);
    assert!(b.get_function("f").is_none());
    assert_eq!(eval("$f", None, &b), Some(json!(1)));
    let b = Bindings::new()
        .var("x", 1)
        .function("add", add())
        .function("args", args_of(0));
    let names: Vec<&str> = b.functions().map(|(name, _)| name).collect();
    assert_eq!(names, ["add", "args"]);
    assert_eq!(b.iter().count(), 1);
}

#[test]
fn documents_and_audits_see_host_functions() {
    let b = Bindings::new().function("add", add());
    let doc = Document::new(&json!({"price": 2}));
    let expr = Expression::compile("$add(price, 1) > 2").unwrap();
    assert_eq!(
        expr.evaluate_document(&doc, &b, &Options::default())
            .unwrap(),
        Some(json!(true))
    );
    let input = json!({"price": 2});
    let (result, audit) = expr.evaluate_audited(
        Some(&input),
        &b,
        &Options::default(),
        &AuditOptions::decisions(),
    );
    assert_eq!(result.unwrap(), Some(json!(true)));
    let root = audit.root.unwrap();
    assert_eq!(root.outcome, OutcomeKind::True);
    assert_eq!(root.operands, Some([Some(json!(3)), Some(json!(2))]));
}

#[test]
fn bindings_with_functions_can_be_shared_between_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Bindings>();
    assert_send_sync::<HostFunction>();
    let b = Arc::new(Bindings::new().function("add", add()));
    let expr = Arc::new(Expression::compile("$add(1, 2)").unwrap());
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let (b, expr) = (b.clone(), expr.clone());
            std::thread::spawn(move || expr.evaluate(None, &b).unwrap())
        })
        .collect();
    for h in handles {
        assert_eq!(h.join().unwrap(), Some(json!(3)));
    }
}

/// `$apply($f, args...)`: calls its first argument with the others (ADR 0011).
fn apply() -> HostFunction {
    HostFunction::new(2, |args, call| match call.function(0) {
        Some(f) => f.call(args.get(1..).unwrap_or_default()),
        None => Err(Error::new("ACME02").with("message", "Not a function")),
    })
}

fn callback_bindings() -> Bindings {
    Bindings::new()
        .function("apply", apply())
        .function("add", add())
        .function(
            "arity",
            HostFunction::new(1, |_, call| Ok(call.function(0).map(|f| json!(f.arity())))),
        )
}

#[test]
fn host_functions_call_the_functions_they_receive() {
    let b = callback_bindings();
    let input = json!({"a": {"b": 5}, "items": [{"n": 1}, {"n": 2}]});
    for (expr, expected) in [
        ("$apply(function($x) { $x * 2 }, 21)", json!(42)),
        ("$apply($uppercase, 'a')", json!("A")),
        ("$apply($add, 1, 2)", json!(3)),
        ("$apply($substring(?, 1), 'abc')", json!("bc")),
        ("$apply($uppercase ~> $trim, ' a ')", json!("A")),
        // A closure keeps the variables and the context of its definition.
        ("($k := 10; $apply(function($x) { $x + $k }, 1))", json!(11)),
        ("a.$apply(function() { b })", json!(5)),
        // The context value of the call is null, as in jsonata-js.
        ("$apply($string)", json!("null")),
        // A sequence comes back as an array.
        ("$apply(function() { items.n })", json!([1, 2])),
        // A partial application of the host function.
        (
            "($p := $apply(function($x) { $x + 1 }, ?); $p(1))",
            json!(2),
        ),
    ] {
        assert_eq!(
            eval(expr, Some(input.clone()), &b),
            Some(expected),
            "{expr}"
        );
    }
    // A function result crosses as undefined.
    assert_eq!(eval("$apply(function() { $sum })", None, &b), None);
    // Arguments that are not functions give no handle, and a function passed to a callable
    // crosses as undefined.
    assert_eq!(
        eval_with("$apply($apply, $add, 1, 2)", None, &b)
            .unwrap_err()
            .code(),
        "ACME02"
    );
    assert_eq!(
        eval_with("$apply(1)", None, &b).unwrap_err().code(),
        "ACME02"
    );
}

#[test]
fn callables_have_the_arity_of_their_function() {
    let b = callback_bindings();
    for (expr, expected) in [
        ("$arity(function($x, $y) { $x })", json!(2)),
        ("$arity($substring)", json!(3)),
        ("$arity($substring(?, 1))", json!(1)),
        ("$arity($add)", json!(2)),
        ("$arity(1)", Value::Null),
    ] {
        let result = eval(expr, None, &b).unwrap_or(Value::Null);
        assert_eq!(result, expected, "{expr}");
    }
}

#[test]
fn arguments_are_indexed_after_the_signature_check() {
    // The `-` modifier puts the context value first.
    let b = Bindings::new().function(
        "next",
        HostFunction::with_signature("<n-f:n>", |args, call| {
            call.function(1).unwrap().call(&args[..1])
        })
        .unwrap(),
    );
    assert_eq!(
        eval(
            "n.$next(function($x) { $x + 1 })",
            Some(json!({"n": 5})),
            &b
        ),
        Some(json!(6))
    );
}

#[test]
fn errors_of_a_callable_reach_the_host_function_with_their_codes() {
    let b = callback_bindings().function(
        "code",
        HostFunction::new(1, |_, call| match call.function(0).unwrap().call(&[]) {
            Ok(_) => Ok(None),
            Err(e) => Ok(Some(json!(e.code()))),
        }),
    );
    assert_eq!(
        eval("$code(function() { 'a' + 1 })", None, &b),
        Some(json!("T2001"))
    );
    assert_eq!(
        eval("$code(function() { $error('boom') })", None, &b),
        Some(json!("D3137"))
    );
    // Returned, the error ends the evaluation, with its own position.
    let err = eval_with("$apply(function() { 'a' + 1 })", None, &b).unwrap_err();
    let alone = eval_with("'a' + 1", None, &b).unwrap_err();
    assert_eq!(err.code(), "T2001");
    assert_eq!(err.position(), alone.position().map(|p| p + 20));
}

#[test]
fn a_recursion_through_a_host_function_ends_with_d1011() {
    let b = callback_bindings();
    let expr = "($f := function($n) { $apply($f, $n + 1) }; $f(0))";
    assert_eq!(eval_with(expr, None, &b).unwrap_err().code(), "D1011");
    let options = Options::new().max_depth(100);
    let err = Expression::compile(expr)
        .unwrap()
        .evaluate_with(None, &b, &options)
        .unwrap_err();
    assert_eq!(err.code(), "D1011");
}

#[test]
fn callables_check_the_timeout_and_the_cancellation() {
    // `$forever($f)` calls `$f` until it fails.
    let forever = HostFunction::new(1, |_, call| {
        let f = call.function(0).unwrap();
        loop {
            f.call(&[])?;
        }
    });
    let b = Bindings::new().function("forever", forever);
    let expr = Expression::compile("$forever(function() { 1 })").unwrap();
    let options = Options::new().timeout(Duration::from_millis(20));
    let err = expr.evaluate_with(None, &b, &options).unwrap_err();
    assert_eq!(err.code(), "D1012");

    let token = jlens_core::CancelToken::new();
    let cancel = token.clone();
    let b = Bindings::new().function(
        "cancel",
        HostFunction::new(1, move |_, call| {
            cancel.cancel();
            call.function(0).unwrap().call(&[])
        }),
    );
    let expr = Expression::compile("$cancel(function() { 1 })").unwrap();
    let options = Options::new().cancel_token(token);
    let err = expr.evaluate_with(None, &b, &options).unwrap_err();
    assert_eq!(err.code(), "U1003");
}

/// A host function takes any time and spends a few steps, of the 256 between two reads of the
/// clock: under a timeout of 100 ms, `$map` called one of 20 ms 248 times, and an evaluation whose
/// calls were its last steps, or were made back by the host, passed any (0.41 #11).
#[test]
fn a_timeout_stops_at_the_host_call_that_passes_it() {
    const TIMEOUT: Duration = Duration::from_millis(10);
    let run = |source: &str| {
        let calls = Arc::new(AtomicUsize::new(0));
        let slow = |fail: bool| {
            let calls = calls.clone();
            HostFunction::new(1, move |args, _| {
                calls.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(2 * TIMEOUT);
                match fail {
                    true => Err(Error::new("D3137")),
                    false => Ok(args[0].clone()),
                }
            })
        };
        // Calls `$f` until it fails, with a pause after each.
        let paced = HostFunction::new(1, |_, call| {
            let f = call.function(0).unwrap();
            for _ in 0..20 {
                f.call(&[])?;
                std::thread::sleep(2 * TIMEOUT);
            }
            Ok(Some(json!("passed")))
        });
        let b = Bindings::new()
            .function("slow", slow(false))
            .function("fail", slow(true))
            .function("paced", paced)
            .function(
                "count",
                HostFunction::new(0, {
                    let calls = calls.clone();
                    move |_, _| Ok(Some(json!(calls.fetch_add(1, Ordering::Relaxed))))
                }),
            );
        let options = Options::new().timeout(TIMEOUT);
        let result = Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &b, &options);
        let code = result.map_err(|e| e.code().to_owned());
        (code, calls.load(Ordering::Relaxed))
    };
    let late = Err("D1012".to_owned());
    for source in [
        "$map([1..20], $slow)",
        "$slow(?)($slow(1))",
        "[1..20].$slow($)",
        "$slow($slow($slow(1)))",
        "$slow(1)",
        "($f := function($n) { $n = 0 ? 0 : ($slow($n); $f($n - 1)) }; $f(20))",
    ] {
        assert_eq!(run(source), (late.clone(), 1), "{source}");
    }
    let (result, calls) = run("$paced(function() { $count() })");
    assert_eq!(result, late);
    assert!(calls <= 1, "called back {calls} times");
    // The error of a function that fails is its own.
    assert_eq!(run("$fail(1)"), (Err("D3137".to_owned()), 1));
}

#[test]
fn the_result_of_a_callable_is_limited_in_size() {
    let b = callback_bindings();
    let expr = Expression::compile("$apply(function() { [1..100] })").unwrap();
    let options = Options::new().max_result_size(64);
    let err = expr.evaluate_with(None, &b, &options).unwrap_err();
    assert_eq!(err.code(), "U1001");
}

/// Writes a value as compact JSON text, as an application writes its own form of it.
struct Text;

impl Builder for Text {
    type Value = String;
    type Array = Vec<String>;
    type Object = Vec<String>;

    fn null(&mut self) -> String {
        "null".into()
    }
    fn bool(&mut self, value: bool) -> String {
        value.to_string()
    }
    fn number(&mut self, value: f64) -> String {
        value.to_string()
    }
    fn string(&mut self, value: &str) -> String {
        format!("{value:?}")
    }
    fn array(&mut self, len: usize) -> Vec<String> {
        Vec::with_capacity(len)
    }
    fn push(&mut self, array: &mut Vec<String>, item: String) {
        array.push(item);
    }
    fn end_array(&mut self, array: Vec<String>) -> String {
        format!("[{}]", array.join(","))
    }
    fn object(&mut self, len: usize) -> Vec<String> {
        Vec::with_capacity(len)
    }
    fn insert(&mut self, object: &mut Vec<String>, key: &str, value: String) {
        object.push(format!("{key:?}:{value}"));
    }
    fn end_object(&mut self, object: Vec<String>) -> String {
        format!("{{{}}}", object.join(","))
    }
}

/// `$text(...)`: its arguments written as text, with nothing between, a space after each
/// (0.41 #15).
fn text_of(call: &jlens_core::HostCall<'_>) -> Result<Option<Value>, Error> {
    let mut text = String::new();
    for index in 0..call.arguments() {
        match (call.function(index), call.argument_to(index, &mut Text)?) {
            (Some(f), None) => text += &format!("function/{} ", f.arity()),
            (Some(_), Some(value)) => panic!("a function written as {value}"),
            (None, value) => text += &format!("{} ", value.as_deref().unwrap_or("undefined")),
        }
    }
    assert_eq!(call.argument_to(call.arguments(), &mut Text), Ok(None));
    Ok(Some(json!(text)))
}

#[test]
fn a_function_writes_its_arguments_itself() {
    let b = Bindings::new()
        .function("text", HostFunction::from_call(1, text_of))
        .function(
            "signed",
            HostFunction::from_call_with_signature("<n-a<s>?f?:s>", text_of).unwrap(),
        )
        // $call($f, ...): the result of `$f`, written too.
        .function(
            "call",
            HostFunction::new(2, |args, call| {
                let f = call.function(0).unwrap();
                let written = f.call_to(&args[1..], &mut Text)?;
                Ok(Some(json!(written.as_deref().unwrap_or("undefined"))))
            }),
        );
    let input = json!({"o": {"b": 1, "a": [null, "x", 2.5]}, "n": 5});
    for (expr, expected) in [
        ("$text()", ""),
        (
            "$text(o, missing, true)",
            r#"{"b":1,"a":[null,"x",2.5]} undefined true "#,
        ),
        // A value built, with what JSON does not have, and an array of the input.
        (
            "$text({'f': $sum, 'u': missing, 'k': 1}, [$sum], o.a)",
            r#"{"k":1} [null] [null,"x",2.5] "#,
        ),
        // The function a call back takes, by its arity.
        ("$text($substring)", "function/3 "),
        // The signature checks the arguments and completes them.
        ("$signed(1)", "1 undefined undefined "),
        ("n.$signed()", "5 undefined undefined "),
        (
            "$signed(1, 'x', function() { 1 })",
            r#"1 ["x"] function/0 "#,
        ),
        // The results of functions called back.
        ("$call(function() { o })", r#"{"b":1,"a":[null,"x",2.5]}"#),
        ("$call(function($x) { $x * 2 }, 4)", "8"),
        ("$call(function() { missing })", "undefined"),
        ("$call(function() { $sum })", "undefined"),
    ] {
        assert_eq!(
            eval(expr, Some(input.clone()), &b),
            Some(json!(expected)),
            "{expr}"
        );
    }
    assert_eq!(
        eval_with("$signed(true)", None, &b).unwrap_err().code(),
        "T0412"
    );
    let bad = HostFunction::from_call_with_signature("<n<s>:n>", |_| Ok(None));
    assert_eq!(bad.unwrap_err().code(), "S0401");
    let err = eval_with("$call(function() { 'a' + 1 })", None, &b).unwrap_err();
    assert_eq!((err.code(), err.position()), ("T2001", Some(24)));
}

/// The arguments a function writes share the limit on their size, as those given as JSON do,
/// and stop where the evaluation would; a level of the input that cannot be read ends it when
/// the function asked for it, whatever it returns.
#[test]
fn arguments_a_function_writes_stop_at_the_limits() {
    let written = HostFunction::from_call(2, |call| {
        let sizes = (0..call.arguments()).map(|i| match call.argument_to(i, &mut Text) {
            Ok(text) => json!(text.map_or(0, |text| text.len())),
            Err(e) => json!(e.code()),
        });
        Ok(Some(sizes.collect()))
    });
    let b = Bindings::new().function("written", written);
    let run = |source: &str, options: Options| {
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &b, &options)
            .map_err(|e| e.code().to_owned())
    };
    let small = || Options::new().max_result_size(40);
    let list = "[1..15]";
    assert_eq!(
        run(&format!("$written({list}, 1)"), small()),
        Ok(Some(json!([37, 1])))
    );
    // The second list is past what the first left, and the function goes on without it.
    assert_eq!(
        run(&format!("$written({list}, {list}, 1)"), small()),
        Ok(Some(json!([37, "U1001", 1])))
    );
    let nested = "($n := function($v, $i) { $i = 0 ? $v : $n([[$v]], $i - 1) }; \
                  $written($n(1, 1001)))";
    assert_eq!(run(nested, Options::new()), Ok(Some(json!(["U1001"]))));
    // Each item is a visit, 1,024 of them a step: the evaluation is past its own after.
    let steps = run(
        "$written([1..900000], [1..900000])",
        Options::new().max_steps(1_100),
    );
    assert_eq!(steps, Err("U1006".to_owned()));

    /// `{"ok": 1, "gone": <a level that cannot be read>}`.
    struct Input;
    struct Fields;
    struct Gone;
    impl<'a> Source<'a> for Input {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            sink.object(Fields);
            Ok(())
        }
    }
    impl<'a> Source<'a> for Fields {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            sink.key("ok");
            sink.number(1.0);
            sink.key("gone");
            sink.array(Gone);
            Ok(())
        }
    }
    impl<'a> Source<'a> for Gone {
        fn read(&self, _: &mut Sink<'_, 'a>) -> Result<(), String> {
            Err("gone".into())
        }
    }
    // The first argument alone is read.
    let first = HostFunction::from_call(2, |call| {
        Ok(call.argument_to(0, &mut Text)?.map(|text| json!(text)))
    });
    let b = b.function("first", first);
    let run = |source: &str| {
        Expression::compile(source)
            .unwrap()
            .evaluate_source(&Input, &b, &Options::new())
            .map_err(|e| e.code().to_owned())
    };
    assert_eq!(run("$first(ok, gone)"), Ok(Some(json!("1"))));
    assert_eq!(run("$first(gone, ok)"), Err("U1004".to_owned()));
    assert_eq!(run("$written(ok, gone)"), Err("U1004".to_owned()));
}
