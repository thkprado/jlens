//! Property tests: no input, however malformed, makes the parser or the evaluator panic.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jlens_core::audit::AuditOptions;
use jlens_core::input::{Sink, Source, Sources};
use jlens_core::output::{Builder, Member};
use jlens_core::reads::{Read, Reads};
use jlens_core::{
    Bindings, CancelToken, Document, DocumentOptions, Error, Expression, HostFunction,
    MemoryBudget, Options, ParseError,
};
use proptest::prelude::*;
use serde_json::json;

/// Fragments of JSONata, so that random expressions are often nearly valid and reach deep into
/// the parser and the evaluator.
#[rustfmt::skip]
const TOKENS: &[&str] = &[
    "a", "b", "items", "price", "$", "$$", "$x", "$i", "1", "0", "-2.5", "1e3", "'s'", "\"t\"",
    "true", "null", ".", "[", "]", "(", ")", "{", "}", ":", ",", ";", "+", "-", "*", "/", "%",
    "=", "!=", "<", "<=", ">", "and", "or", "in", "?", "??", "?:", ":=", "~>", "&", "..", "**",
    "^(", ">price", "@$v", "#$j", "|", "function($v){", "λ($w){", "$sum(", "$map(", "$string(",
    "$substring(", "$match(", "$replace(", "$split(", "$formatNumber(", "$fromMillis(", "$keys(",
    "$merge(", "$sort(", "$reduce(", "$each(", "$eval(", "$echo(", "$checked(", "$fail(", "$echo(?, ", "$apply(", "/a+/", "/[/", "`a b`", "/* c */",
    "/** @label \"x\" */", "<s:s>", "%", "\\", "é", "𝄞", " ", "«", "»", "<<", ">>", "«t {",
    "} u»", r"\{", r"é", "\u{feff}",
];

/// Syntactically valid expressions, built from a small grammar, so that the evaluator is
/// exercised with every kind of node and with values of unexpected types. A quarter of them name
/// their variables after built-in functions, which such a name is until the expression binds it
/// (0.40 #78): `$x` too in half of those, which then have no variable of the application's.
fn valid() -> impl Strategy<Value = String> {
    let names = prop::collection::vec(prop::sample::select(BUILTINS), VARIABLES.len());
    let named = prop::option::weighted(0.25, (names, any::<bool>()));
    let source = prop_oneof![12 => grammar(), 1 => called_elsewhere()];
    (source, named).prop_map(|(source, named)| match named {
        Some((names, x)) => named_after_builtins(&source, &names, x),
        None => source,
    })
}

/// A function made in one context and called with another, `$f`, after ways that the analysis of the
/// reads may lose it on, and with it what it reads of the context of its call (0.41 #3). Each has
/// few parts: a function that goes out of sight hides that another was lost. In some, a transform
/// stores it in the object that it updates, where the call finds it (0.41.1 #1).
fn called_elsewhere() -> impl Strategy<Value = String> {
    // Those that read the context of their call or hand it on, and two that do not.
    let function = prop::sample::select(
        &[
            "$echo",
            "$echo",
            "$second",
            "$string",
            "$lookup",
            "function($v)<x-:x>{ $v }",
            "function($v)<x-x:x>{ $v }",
            "function($v, $w)<nx-:x>{ $w }",
            "function(){ $string() }",
            "function($v){ $echo($v) }",
            "function($v){ $second(1) }",
            "function($v){ $v }",
            "$echo(?)",
        ][..],
    );
    // Ways that give the function `F` back, and others that make one of it.
    let way = prop::sample::select(
        &[
            "{'k': F}.k",
            "{'k': F}.*",
            "[[F]].*",
            "[[1, F]].*[1]",
            "$append(F, [])[0]",
            "$spread([F])[0]",
            "$filter([F], $exists)[0]",
            "$single([F], $exists)",
            "$map([1], function(){ F })",
            "$reduce([1, 2], function($v, $w){ F })",
            "$reduce([F, 1], function($v, $w){ $v })",
            "(F).$id()",
            "$lookup({'k': F}, 'k')",
            "(function(){ F })()",
            "(function($v){ $v })(F)",
            "(F).(function($v)<x-:x>{ $v })()",
            "($$.a ? F : 1)",
            "(F)(?)",
            "function($v){ (F)($v) }",
            "(function($v, $w){ $v($w) })(F, ?)",
            "(function($v, $w){ $w($v) })(?, F)",
            "(function(){ 'r' } ~> F)",
            "(function(){ 'r' } ~> $lookup)",
            "(F ~> $echo)",
        ][..],
    );
    let place = prop::sample::select(&["$$.a", "$$.items", "$$.o.p", "$x"][..]);
    let call = prop::sample::select(
        &[
            "$f(1)",
            "$f(1)",
            "$f()",
            "$f('r')",
            "(1 ~> $f)",
            "$map([1], $f)",
            "$apply($f, 1)",
            "$f(?)(1)",
            "($map(?, $f)([1]))",
            "$reduce([1, 2, 3], function($v, $w){ $w = 3 ? $v(1) : $f })",
            // A last call that a built-in's callback makes has no context, and any other has one.
            "$reduce([1, 2, 3], function($v, $w){ [$w = 3 ? $v(1) : $f][0] })",
        ][..],
    );
    // Where the function `M` is until the call `C`. The keys that a delete takes away tell what the
    // call gave it.
    let kept = prop_oneof![
        5 => Just("$f := M; C"),
        1 => Just("{} ~> |[$, $]|{'g': M, 'r': $exists(g) ? ($f := g; C)}|"),
        1 => Just("{'k': {}} ~> |[k, $]|{'g': M, 'r': $exists(k.g) ? ($f := k.g; C)}|"),
        1 => Just("{} ~> |[$, $]|{'g': M, 'r': $exists(g) ? ($f := g ~> $echo; C)}|"),
        1 => Just(
            "{'b': 1, 'c': 1, 'd': 1, 'w': 1, '1': 1, '2': 1} \
             ~> |$|{'g': M}, ($f := g; $split($string(C), ''))|"
        ),
    ];
    let around =
        prop::sample::select(&["(D)", "items.(D)", "o.(D)", "$map([1], function(){ (D) })"][..]);
    let ways = prop::collection::vec(way, 0..3);
    let parts = (function, ways, place, call, kept, around);
    parts.prop_map(|(function, ways, place, call, kept, around)| {
        let made = (ways.iter()).fold(function.to_owned(), |made, way| way.replace('F', &made));
        let id = "$id := function($v)<x-:x>{ $v }; ";
        let id = if made.contains("$id") { id } else { "" };
        let kept = (kept.replace('M', &made)).replace('C', &format!("{place}.{call}"));
        around.replace('D', &format!("{id}{kept}"))
    })
}

/// The variables that [`grammar`] writes, `x` first, which is the one of [`bindings`].
const VARIABLES: &[&str] = &["x", "y", "f", "k", "e", "i", "o", "v", "w", "j"];

/// Built-in functions that [`grammar`] calls, those whose arguments the analysis of the reads
/// follows among them.
const BUILTINS: &[&str] = &[
    "count", "exists", "string", "map", "reduce", "append", "lookup", "single", "sort", "merge",
    "sum", "type",
];

/// An expression of [`grammar`] with each of its [`VARIABLES`] named as `names` says, `$x` only
/// when `x` is set.
fn named_after_builtins(source: &str, names: &[&str], x: bool) -> String {
    let mut out = String::with_capacity(source.len() * 2);
    let mut rest = source;
    while let Some(at) = rest.find('$') {
        let (before, name) = rest.split_at(at + 1);
        let end = name
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(name.len());
        let (name, after) = name.split_at(end);
        let new = (VARIABLES.iter().zip(names).skip(usize::from(!x)))
            .find_map(|(old, new)| (*old == name).then_some(*new));
        out.push_str(before);
        out.push_str(new.unwrap_or(name));
        rest = after;
    }
    out + rest
}

/// The expressions of [`valid`], before the names of built-ins.
fn grammar() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(
        &[
            "a",
            "b",
            "items",
            "price",
            "$",
            "$$",
            "$x",
            "1",
            "0",
            "-2.5",
            "'s'",
            "'p'",
            "true",
            "null",
            "[]",
            "{}",
            "items.price",
            "items[a = 'p']",
            "a.b",
            "o.p.r",
            "o.p.r.z",
            "$.o.p.q",
            "$$.o.p",
            "$x[1]",
            "s",
            "$now()",
            "$random()",
        ][..],
    )
    .prop_map(str::to_owned);
    leaf.prop_recursive(4, 48, 3, |inner| {
        let ops = prop::sample::select(
            &[
                "+", "-", "*", "/", "%", "=", "!=", "<", ">=", "and", "or", "in", "&", "..", "??",
                "?:",
            ][..],
        );
        let functions = prop::sample::select(
            &[
                "$string",
                "$number",
                "$sum",
                "$count",
                "$max",
                "$min",
                "$average",
                "$keys",
                "$reverse",
                "$sort",
                "$distinct",
                "$uppercase",
                "$length",
                "$boolean",
                "$not",
                "$exists",
                "$type",
                "$abs",
                "$floor",
                "$round",
                "$append",
                "$spread",
                "$each",
                "$merge",
                "$lookup",
                "$substring",
                "$split",
                "$join",
                "$contains",
                "$replace",
                "$formatNumber",
                "$formatBase",
                "$formatInteger",
                "$fromMillis",
                "$toMillis",
                "$zip",
                "$single",
                "$shuffle",
                "$echo",
                "$checked",
                "$fail",
                "$apply",
                "$clone",
            ][..],
        );
        prop_oneof![
            (inner.clone(), ops, inner.clone()).prop_map(|(l, op, r)| format!("({l} {op} {r})")),
            (inner.clone(), inner.clone()).prop_map(|(p, q)| format!("{p}[{q}]")),
            (inner.clone(), inner.clone()).prop_map(|(p, q)| format!("{p}.{q}")),
            (functions, prop::collection::vec(inner.clone(), 0..3))
                .prop_map(|(f, args)| format!("{f}({})", args.join(", "))),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(c, t, e)| format!("({c} ? {t} : {e})")),
            prop::collection::vec(inner.clone(), 0..3).prop_map(|v| format!("[{}]", v.join(", "))),
            (inner.clone(), inner.clone()).prop_map(|(k, v)| format!("{{{k}: {v}}}")),
            (inner.clone(), inner.clone()).prop_map(|(v, b)| format!("($y := {v}; {b})")),
            (inner.clone(), inner.clone())
                .prop_map(|(d, b)| format!("($f := function($y){{ {b} }}; $f({d}))")),
            (inner.clone(), inner.clone())
                .prop_map(|(d, b)| format!("$apply(function($y){{ {b} }}, {d})")),
            // Signatures, matched in polynomial time (0.38 #4).
            (
                prop::collection::vec(
                    (
                        prop::sample::select(
                            &["n", "s", "a", "a<n>", "a<>", "x", "j", "(sn)", "f"][..]
                        ),
                        prop::sample::select(&["", "?", "+", "-"][..]),
                    ),
                    0..5
                ),
                inner.clone(),
                prop::collection::vec(inner.clone(), 0..4),
            )
                .prop_map(|(params, b, args)| {
                    let signature: String = params.iter().map(|(t, m)| format!("{t}{m}")).collect();
                    format!("function($y)<{signature}>{{ {b} }}({})", args.join(", "))
                }),
            (inner.clone(), inner.clone()).prop_map(|(s, k)| format!("{s}^({k})")),
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(s, k, v)| format!("{s}{{{k}: {v}}}")),
            (inner.clone(), inner.clone())
                .prop_map(|(v, f)| format!("{v} ~> $map(function($e){{ {f} }})")),
            inner.clone().prop_map(|v| format!("items#$i[$i < 2].{v}")),
            (inner.clone(), inner.clone()).prop_map(|(v, p)| format!("($k := {v}; {p}[$k])")),
            inner
                .clone()
                .prop_map(|v| format!("items#$i[[$i, $x[0]]].{v}")),
            inner.clone().prop_map(|v| format!("items@$o.{v}")),
            // Tuples in parentheses filtered by `%`, whose `$x` is not the block's (0.39 #38).
            (inner.clone(), inner.clone()).prop_map(|(p, v)| format!("((items@$x.a)[%.{p}]; {v})")),
            // Template strings, nested and as a path step (0.37 #8).
            (inner.clone(), inner.clone())
                .prop_map(|(v, w)| format!(r"«a {{{v}}} \{{b\}} {{{w}}}»")),
            (inner.clone(), inner.clone())
                .prop_map(|(v, w)| format!(r"<<{{{v}}}<{{«{{{w}}}»}}\>>>")),
            inner
                .clone()
                .prop_map(|v| format!("items.«{{%.a}}-{{{v}}}»")),
            (inner.clone(), inner.clone())
                .prop_map(|(v, u)| format!("{v} ~> |items|{{'p': {u}}}|")),
            // Partial applications of a transform, a regex and a match's `next` (0.39 #18).
            (inner.clone(), inner.clone(), inner.clone()).prop_map(|(v, u, d)| {
                format!("[|a|{{'p': {u}}}|(?)({v}), /a|$/(?, {d})({v}), /a/({v}).next(?)({d})]")
            }),
            // Any location, which may reach outside the copy (`D1014`), under a `$clone` the
            // transform does not use (0.36 #18).
            (inner.clone(), inner.clone(), inner.clone())
                .prop_map(|(v, l, u)| format!("($clone := {u}; {v} ~> |{l}|{{'p': {u}}}|)")),
            // Assignments in the frame around a step, a predicate, `^()`, a group and a partial
            // application, which an item reads after the item before assigned: `$x.{f}` reads
            // a field of what `$x` held first, then of what the body assigns (0.40 #25).
            (inner.clone(), list(), field(), inner.clone()).prop_map(|(d, l, f, r)| {
                format!("($x := {d}; {l}.[$x.{f}, $exists($x := {r})])")
            }),
            (inner.clone(), list(), field(), inner.clone()).prop_map(|(d, l, f, r)| {
                format!("($x := {d}; {l}[$x.{f} or $exists($x := {r})])")
            }),
            (inner.clone(), list(), field(), inner.clone()).prop_map(|(d, l, f, r)| {
                format!("($x := {d}; {l}^($string($x.{f}) & $string($exists($x := {r}))))")
            }),
            (inner.clone(), list(), field(), inner.clone()).prop_map(|(d, l, f, r)| {
                format!("($x := {d}; {l}{{'k': $x.{f}, $string($exists($x := {r})): 1}})")
            }),
            (inner.clone(), field(), inner.clone()).prop_map(|(d, f, r)| {
                format!(
                    "($x := {d}; (($x.{f}) ? function($v, $w){{ $v }} : function($v, $w){{ 0 }})(?, $exists($x := {r}))(1))"
                )
            }),
            (list(), inner.clone(), field()).prop_map(|(l, q, f)| {
                format!("{l}.[$count({q}), $exists($count := function($e){{ $e.{f} }})]")
            }),
            // A function defined and called in a step that assigns and binds `$x` itself, as it
            // is and given a copy of the `$x` around it (0.40 #51).
            (inner.clone(), list(), field(), label(), inner.clone()).prop_map(
                |(d, l, f, b, r)| {
                    format!(
                        "($x := {d}; {l}.[(function(){{ $x.{f} }})(), $exists($y := {r})]{b}$x.{r})"
                    )
                }
            ),
            (list(), field(), label(), inner.clone()).prop_map(|(l, f, b, r)| {
                format!(
                    "{l}.[($k := $x; (function(){{ $k.{f} }})()), $exists($y := {r})]{b}$x.[{r}]"
                )
            }),
            (list(), field(), inner.clone()).prop_map(|(l, f, r)| {
                format!("{l}[(function(){{ $x.{f} }})() or $exists($y := {r})]#$x")
            }),
            // An assignment in a step, a predicate and a sort before the first step that binds
            // one, and in an array constructor that starts the path (0.40 #51).
            (inner.clone(), list(), field(), label(), inner.clone()).prop_map(
                |(d, l, f, b, r)| {
                    format!("($y := {d}; [{l}.[$exists($y := {r})].${b}$x.[$y.{f}], $y.{f}])")
                }
            ),
            (inner.clone(), list(), field(), inner.clone()).prop_map(|(d, l, f, r)| {
                format!("($y := {d}; [{l}[$exists($y := {r})].$#$x, $y.{f}])")
            }),
            (inner.clone(), list(), field(), inner.clone()).prop_map(|(d, l, f, r)| {
                format!("($y := {d}; [{l}^($string($exists($y := {r})))#$x.[$x, $y.{f}], $y.{f}])")
            }),
            (inner.clone(), field(), label(), inner.clone()).prop_map(|(d, f, b, r)| {
                format!("($y := {d}; [[$y := {r}]{b}$x.[$x.{f}, $y.{f}], $y.{f}])")
            }),
            // Tuples that no path takes, as they are and taken by a path of their value.
            (field(), inner.clone(), inner.clone()).prop_map(|(f, p, v)| {
                format!(
                    "($f := function(){{ (items@$x.({p}))[%.%.o] }}; [$f(), $f()#$k.[$x.{f}, {v}]])"
                )
            }),
            // A path that may end before the step that binds `$x` or `$y`: its group, and the
            // predicates of a block around it, then run once in the frame around it, where the
            // name is the binding or the block's variable, and what they assign is read after
            // (0.40 #74).
            (start(), label(), field())
                .prop_map(|(s, b, f)| format!("{s}.a{b}$x{{'k': $x.{f}, $string($x.{f}): 1}}")),
            (inner.clone(), start(), label(), field()).prop_map(|(d, s, b, f)| {
                format!("($y := {d}; {s}.a{b}$y{{'k': (function(){{ $y.{f} }})()}})")
            }),
            (
                inner.clone(),
                start(),
                label(),
                inner.clone(),
                field()
            )
                .prop_map(|(d, s, b, r, f)| {
                    format!("($y := {d}; {s}.a{b}$x{{'k': $exists($y := {r})}}; $y.{f})")
                }),
            (inner.clone(), start(), inner.clone(), field()).prop_map(|(d, s, p, f)| {
                format!("$.($y := {d}; ({s}.a@$y.b)[$exists(%.{f}) or {p}]{{'k': $y.{f}}})")
            }),
            (inner.clone(), start(), field(), inner.clone()).prop_map(|(d, s, f, r)| {
                format!(
                    "$.($y := {d}; ({s}.a@$x.b)[$exists(%.q) or $exists($y := {r})]{{'k': 1}}; $y.{f})"
                )
            }),
            (inner.clone(), start(), field()).prop_map(|(d, s, f)| {
                format!("($y := {d}; ({s}.a@$y.b)[$exists(%.q) or $assert($exists($y.{f}))].c)")
            }),
            (inner.clone(), label(), inner.clone(), field()).prop_map(|(d, b, r, f)| {
                format!("($y := {d}; ${b}$x[$exists($y := {r})]; $y.{f})")
            }),
            // An initial value of `$reduce` that its function does not use: of one item, it
            // tells whether the function is called (0.40 #74).
            (
                prop::sample::select(&["o", "s", "items"][..]),
                field(),
                prop_oneof![Just("$x".to_owned()), inner.clone()]
            )
                .prop_map(|(l, f, i)| {
                    format!(
                        "($reduce({l}, function($v, $w){{ $assert($exists($w.{f})) }}, {i}); 1)"
                    )
                }),
            // A function under the name of the built-in that gives a group no key for no item,
            // and a built-in taken as a value, then called with its context, under a name that
            // the expression binds after that (0.40 #78).
            (start(), label(), field(), field()).prop_map(|(s, b, k, f)| {
                format!("($string := function($v){{ 'k' }}; {s}.a{b}$x{{$string({k}): $x.{f}}})")
            }),
            (
                prop::sample::select(&["string", "keys", "spread", "uppercase"][..]),
                inner.clone()
            )
                .prop_map(|(n, v)| format!("($f := ${n}; ${n} := 1; {v}.$f())")),
            // `@` and `#` after a step that gives tuples, under `%` (0.40 #25).
            inner.clone().prop_map(|s| format!("(items.a)@$v.%.{s}")),
            inner.clone().prop_map(|s| format!("(o.p)#$x.%.[$x, {s}]")),
            inner.prop_map(|s| format!("(o.p)@$x.q.(%.%.{s}; $)")),
        ]
    })
}

/// A field name, or two, of [`input`] or of [`variable_x`].
fn field() -> impl Strategy<Value = String> {
    prop::sample::select(&["a", "b", "p", "q", "r", "s", "price", "p.r", "o.p", "a.b"][..])
        .prop_map(str::to_owned)
}

/// The start of a path, which gives nothing half of the time.
fn start() -> impl Strategy<Value = &'static str> {
    prop::sample::select(&["nope", "o.nope", "items", "$"][..])
}

/// What binds a variable to the items of a step, or to their positions.
fn label() -> impl Strategy<Value = &'static str> {
    prop::sample::select(&["@", "#"][..])
}

/// A value of several items, over which a step, a predicate or a group runs more than once.
fn list() -> impl Strategy<Value = String> {
    prop::sample::select(&["items", "[1, 2]", "a.b", "$x"][..]).prop_map(str::to_owned)
}

fn expression() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => valid(),
        3 => prop::collection::vec(prop::sample::select(TOKENS), 0..24).prop_map(|t| t.join("")),
        1 => prop::collection::vec(prop::sample::select(TOKENS), 0..24).prop_map(|t| t.join(" ")),
        1 => any::<String>(),
    ]
}

/// Host functions: one that returns its arguments, which a builder writes the same, two with a
/// signature, of which one takes the context after its argument, one that fails, one that calls its
/// first argument with the others.
fn bindings() -> Bindings {
    functions().var("x", variable_x())
}

fn variable_x() -> serde_json::Value {
    json!([1, "two", {"p": [{"q": 1, "r": 2}], "s": {}}, null])
}

/// The host functions of [`bindings`], without its variable.
fn functions() -> Bindings {
    Bindings::new()
        .function(
            "echo",
            HostFunction::new(2, |args, call| {
                assert_eq!(call.arguments(), args.len());
                for (index, arg) in args.iter().enumerate() {
                    // Written again, the arguments may be past a limit.
                    if let Ok(written) = call.argument_to(index, &mut Rebuilt) {
                        assert_eq!(&written, arg);
                    }
                }
                Ok(Some(json!({"args": args, "input": call.input()})))
            }),
        )
        .function(
            "checked",
            HostFunction::with_signature("<n-a<s>?f?:a>", |args, _| Ok(Some(json!(args))))
                .expect("valid signature"),
        )
        .function(
            "second",
            HostFunction::with_signature("<nx-:x>", |args, _| Ok(args.last().cloned().flatten()))
                .expect("valid signature"),
        )
        .function(
            "fail",
            HostFunction::new(0, |_, _| Err(Error::new("X0001").with("message", "fails"))),
        )
        .function(
            "apply",
            HostFunction::new(2, |args, call| match call.function(0) {
                Some(f) => f.call_to(args.get(1..).unwrap_or_default(), &mut Rebuilt),
                None => Ok(None),
            }),
        )
}

/// JSON read through the [`Source`] trait, one level at a time, and one field or item at a time
/// when `fields` is set. An object with a field named `fails` cannot be read, whole or one field,
/// nor an array holding the string `"fails"`, whole or that item.
/// With `members` set, the arrays and objects of a level are written as members of one
/// [`Members`].
#[derive(Clone, Copy)]
struct JsonSource<'j> {
    json: &'j serde_json::Value,
    /// Whether this is the input itself, the only value of its level.
    root: bool,
    fields: bool,
    members: bool,
}

/// The sources of the arrays and objects of a level, held together.
#[derive(Default)]
struct Members<'j>(std::cell::RefCell<Vec<JsonSource<'j>>>);

impl<'j> Sources<'j> for Members<'j> {
    fn read(&self, index: u32, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        let member = self.0.borrow()[index as usize];
        member.read(sink)
    }

    fn read_field(&self, index: u32, key: &str, sink: &mut Sink<'_, 'j>) -> Result<bool, String> {
        let member = self.0.borrow()[index as usize];
        member.read_field(key, sink)
    }

    fn length(&self, index: u32) -> Option<usize> {
        self.0.borrow()[index as usize].length()
    }

    fn read_item(&self, index: u32, item: usize, sink: &mut Sink<'_, 'j>) -> Result<bool, String> {
        let member = self.0.borrow()[index as usize];
        member.read_item(item, sink)
    }
}

thread_local! {
    /// The levels read whole, and the fields and items read alone, by the sources of this thread.
    static READS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

impl<'j> JsonSource<'j> {
    fn root(json: &'j serde_json::Value, fields: bool) -> Self {
        JsonSource {
            json,
            root: true,
            fields,
            members: false,
        }
    }

    /// The input, read one field at a time, its arrays and objects written as members.
    fn members(json: &'j serde_json::Value) -> Self {
        JsonSource {
            members: true,
            ..JsonSource::root(json, true)
        }
    }

    fn write(
        &self,
        sink: &mut Sink<'_, 'j>,
        json: &'j serde_json::Value,
        members: &Rc<Members<'j>>,
    ) {
        let level = JsonSource {
            json,
            root: false,
            ..*self
        };
        let index = members.0.borrow().len() as u32;
        match json {
            serde_json::Value::Null => sink.null(),
            serde_json::Value::Bool(b) => sink.bool(*b),
            serde_json::Value::Number(n) => sink.number(n.as_f64().unwrap_or(f64::NAN)),
            serde_json::Value::String(s) => sink.string(s),
            serde_json::Value::Array(_) if self.members => {
                members.0.borrow_mut().push(level);
                sink.array_of(members, index);
            }
            serde_json::Value::Object(_) if self.members => {
                members.0.borrow_mut().push(level);
                sink.object_of(members, index);
            }
            serde_json::Value::Array(_) => sink.array(level),
            serde_json::Value::Object(_) => sink.object(level),
        }
    }
}

impl<'j> Source<'j> for JsonSource<'j> {
    fn read(&self, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        READS.with(|reads| reads.set((reads.get().0 + 1, reads.get().1)));
        let members = Rc::default();
        if self.root {
            self.write(sink, self.json, &members);
            return Ok(());
        }
        match self.json {
            serde_json::Value::Array(items) => {
                for item in items {
                    if item == "fails" {
                        return Err("bad item".into());
                    }
                    self.write(sink, item, &members);
                }
            }
            serde_json::Value::Object(fields) => {
                if fields.contains_key("fails") {
                    // Half a level, then a failure: the level is left empty.
                    sink.key("half");
                    sink.null();
                    return Err("bad field".into());
                }
                for (key, value) in fields {
                    sink.key(key);
                    self.write(sink, value, &members);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn read_field(&self, key: &str, sink: &mut Sink<'_, 'j>) -> Result<bool, String> {
        let serde_json::Value::Object(fields) = self.json else {
            return Ok(false);
        };
        if !self.fields || self.root {
            return Ok(false);
        }
        READS.with(|reads| reads.set((reads.get().0, reads.get().1 + 1)));
        if fields.contains_key("fails") {
            return Err("bad field".into());
        }
        if let Some(value) = fields.get(key) {
            self.write(sink, value, &Rc::default());
        }
        Ok(true)
    }

    fn length(&self) -> Option<usize> {
        match self.json {
            serde_json::Value::Array(items) if self.fields && !self.root => Some(items.len()),
            _ => None,
        }
    }

    fn read_item(&self, index: usize, sink: &mut Sink<'_, 'j>) -> Result<bool, String> {
        let serde_json::Value::Array(items) = self.json else {
            return Ok(false);
        };
        if !self.fields || self.root {
            return Ok(false);
        }
        READS.with(|reads| reads.set((reads.get().0, reads.get().1 + 1)));
        if items[index] == "fails" {
            return Err("bad item".into());
        }
        self.write(sink, &items[index], &Rc::default());
        Ok(true)
    }
}

/// Whether `got` is `want`, or `want` with its error's `value` or `value2` left out: an
/// error's detail is left out where it does not fit within the limits, or would read a level of
/// the input the evaluation has not read (0.40 #28).
fn agrees(
    got: &Result<Option<serde_json::Value>, Error>,
    want: &Result<Option<serde_json::Value>, Error>,
) -> bool {
    if format!("{got:?}") == format!("{want:?}") {
        return true;
    }
    let (Err(g), Err(w)) = (got, want) else {
        return false;
    };
    let strip = |e: &Error| {
        let mut json = serde_json::to_value(e).unwrap();
        for key in ["value", "value2", "message"] {
            json.as_object_mut().unwrap().remove(key);
        }
        json
    };
    ["value", "value2"]
        .iter()
        .all(|key| g.detail(key).is_none() || g.detail(key) == w.detail(key))
        && strip(g) == strip(w)
}

/// Whether `converted`, from variables converted as far as the expression reads them, is
/// `whole`, or the same `T0411` whose `value`, the context a built-in could not take, shows of
/// a variable only what was converted (ADR 0016).
fn agrees_but_for_a_context(
    converted: &Result<Option<serde_json::Value>, Error>,
    whole: &Result<Option<serde_json::Value>, Error>,
) -> bool {
    if format!("{converted:?}") == format!("{whole:?}") {
        return true;
    }
    let (Err(c), Err(w)) = (converted, whole) else {
        return false;
    };
    let rest = |e: &Error| {
        let mut json = serde_json::to_value(e).unwrap();
        json.as_object_mut().unwrap().remove("value");
        json
    };
    c.code() == "T0411"
        && rest(c) == rest(w)
        && matches!((c.detail("value"), w.detail("value")), (Some(c), Some(w)) if is_cut(c, w))
}

/// Whether `cut` is `whole` with fields of its objects left out.
fn is_cut(cut: &serde_json::Value, whole: &serde_json::Value) -> bool {
    match (cut, whole) {
        (serde_json::Value::Object(cut), serde_json::Value::Object(whole)) => cut
            .iter()
            .all(|(name, value)| whole.get(name).is_some_and(|whole| is_cut(value, whole))),
        (serde_json::Value::Array(cut), serde_json::Value::Array(whole)) => {
            cut.len() == whole.len() && cut.iter().zip(whole).all(|(cut, whole)| is_cut(cut, whole))
        }
        _ => cut == whole,
    }
}

fn input() -> serde_json::Value {
    json!({
        "a": {"b": [1, 2, {"b": "x"}]},
        "items": [{"price": 2, "a": "p"}, {"price": 3.5, "a": null}, {"price": "4"}],
        "s": "hello 𝄞",
        "o": {"p": {"q": [1], "r": "deep"}}
    })
}

/// The text that [`stretched`] writes for `p`.
fn long_text() -> String {
    "p".repeat(40_000)
}

/// An expression of [`valid`] with its literal `'p'` long.
fn stretched(source: &str) -> String {
    source.replace("'p'", &format!("'{}'", long_text()))
}

/// [`input`] with its `"p"` long.
fn stretched_input() -> serde_json::Value {
    let mut input = input();
    input["items"][0]["a"] = json!(long_text());
    input
}

/// [`variable_x`] followed by numbers, so that it gives a predicate thousands of positions, and
/// is no array of numbers alone.
fn stretched_x() -> serde_json::Value {
    let mut x = variable_x();
    let numbers = (0..1_100).map(|n| json!(n % 5));
    x.as_array_mut().unwrap().extend(numbers);
    x
}

thread_local! {
    /// The conversions this thread keeps, which [`shed`] drops to make room.
    static KEPT: RefCell<Vec<Document>> = const { RefCell::new(Vec::new()) };
}

/// Drops the first of [`KEPT`] until they give back `bytes`, as a thread does for a budget that
/// makes room.
fn shed(bytes: usize) -> bool {
    let mut given = 0;
    let dropped: Vec<Document> = KEPT.with_borrow_mut(|kept| {
        let enough = kept.iter().position(|document| {
            given += document.charged().unwrap();
            given >= bytes
        });
        let dropped = enough.map_or(kept.len(), |last| last + 1);
        kept.drain(..dropped).collect()
    });
    !dropped.is_empty()
}

/// A result as a step limit promises it: whole, but for the position of `U1006`, which may
/// differ with a tracer (ADR 0018).
fn limited_outcome(result: &Result<Option<serde_json::Value>, Error>) -> String {
    match result {
        Err(e) if e.code() == "U1006" => format!("U1006 {:?}", e.value()),
        result => format!("{result:?}"),
    }
}

/// Evaluates `source` with and without a tracer under a step limit, `limit` or the one `beside`
/// the audit's count: the results are the same, and are those without a limit when the audit
/// counts no more steps than it, `U1006` otherwise.
///
/// An evaluation that ran for as long as its timeout is not compared, whatever it gives: a
/// timeout that comes as an error's detail of thousands of items is written leaves the detail
/// out, and the error keeps its code.
fn agrees_within_steps(
    source: &str,
    input: &serde_json::Value,
    bindings: &Bindings,
    limit: u64,
    beside: Option<i64>,
) -> Result<(), TestCaseError> {
    let Ok(expr) = Expression::compile(source) else {
        return Ok(());
    };
    let timeout = Duration::from_millis(50);
    let options = Options::new()
        .timeout(timeout)
        .max_depth(300)
        .now(0)
        .seed(1);
    let audit_options = AuditOptions::decisions();
    let late = Cell::new(false);
    let plain = |options: &Options| {
        let started = Instant::now();
        let result = expr.evaluate_with(Some(input), bindings, options);
        late.set(late.get() || started.elapsed() >= timeout);
        result
    };
    let audited = |options: &Options| {
        let started = Instant::now();
        let result = expr.evaluate_audited(Some(input), bindings, options, &audit_options);
        late.set(late.get() || started.elapsed() >= timeout);
        result
    };
    let free = plain(&options);
    let (_, audit) = audited(&options);
    let limit = beside.map_or(limit, |n| audit.header.steps.saturating_add_signed(n));
    let limited = options.max_steps(limit);
    let (plain, (audited, _)) = (plain(&limited), audited(&limited));
    // An audit that timed out counts the steps it took until then.
    if !late.get() {
        prop_assert_eq!(limited_outcome(&plain), limited_outcome(&audited));
        if limit >= audit.header.steps {
            prop_assert_eq!(format!("{plain:?}"), format!("{free:?}"));
        } else {
            // An error keeps its code when the steps run out as its detail is written.
            let code = |r: Result<_, Error>| r.err().map(|e| e.code().to_owned());
            let (plain, free) = (code(plain), code(free));
            prop_assert!(
                plain.as_deref() == Some("U1006") || plain.is_some() && plain == free,
                "{:?} under {} steps of {}",
                plain,
                limit,
                audit.header.steps
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn parsing_never_panics(source in expression()) {
        let ast = jlens_core::parse_recover(&source);
        // Every diagnostic lies within the source.
        for d in &ast.diagnostics {
            prop_assert!(d.span.start <= d.span.end && d.span.end <= source.len(), "{d:?}");
        }
        let _ = jlens_core::parse(&source);
    }

    #[test]
    fn evaluation_never_panics(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300);
            let bindings = bindings();
            let input = input();
            let _ = expr.evaluate_with(Some(&input), &bindings, &options);
            let _ = expr.evaluate_with(None, &bindings, &options);
            let _ = expr.evaluate_document(&Document::new(&input), &bindings, &options);
            let _ = expr.evaluate_audited(
                Some(&input),
                &bindings,
                &options,
                &jlens_core::audit::AuditOptions::full(),
            );
        }
    }

    /// `Expression::builtins` (0.40 #20) lists every built-in an evaluation may call: each one
    /// it leaves out, taken by a host function that fails, changes no outcome. An expression
    /// that names `$eval` may call any.
    #[test]
    fn an_evaluation_calls_only_the_builtins_named(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let named = expr.builtins();
            prop_assert!(named.is_sorted() && named.windows(2).all(|w| w[0] != w[1]), "{named:?}");
            if !named.contains(&"eval") {
                let options = Options::new()
                    .timeout(Duration::from_millis(50))
                    .max_depth(300)
                    .now(0)
                    .seed(1);
                let mut refused = bindings();
                for info in jlens_core::function_catalog() {
                    // A transform copies with `$clone`, which it does not name.
                    if !named.contains(&info.name) && info.name != "clone" {
                        let fails = HostFunction::new(1, |_, _| {
                            Err(Error::new("X0002").with("message", "a built-in not named"))
                        });
                        refused = refused.function(info.name, fails);
                    }
                }
                let input = input();
                let whole = outcome(expr.evaluate_with(Some(&input), &bindings(), &options));
                let cut = outcome(expr.evaluate_with(Some(&input), &refused, &options));
                if let (Some(whole), Some(cut)) = (whole, cut) {
                    prop_assert_eq!(whole, cut, "{} names {:?}", source, named);
                }
            }
        }
    }

    #[test]
    fn cancelled_token_stops_every_evaluation(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let token = CancelToken::new();
            token.cancel();
            let options = Options::new().cancel_token(token);
            let bindings = bindings();
            let input = input();
            let code = |r: Result<Option<serde_json::Value>, Error>| {
                r.err().map(|e| e.code().to_string())
            };
            let expected = Some("U1003".to_string());
            prop_assert_eq!(code(expr.evaluate_with(Some(&input), &bindings, &options)), expected.clone());
            prop_assert_eq!(
                code(expr.evaluate_document(&Document::new(&input), &bindings, &options)),
                expected.clone()
            );
            let (result, _) = expr.evaluate_audited(
                None,
                &bindings,
                &options,
                &jlens_core::audit::AuditOptions::full(),
            );
            prop_assert_eq!(code(result), expected);
        }
    }

    #[test]
    fn fixed_clock_and_seed_are_reproducible(now in any::<i64>(), seed in any::<u64>()) {
        let expr = Expression::compile(
            "[$now(), $millis(), $now('[FNn] [D1o] [MNn] [Y]', '-0500'), \
              $toMillis('12:00', '[H]:[m]'), $random(), $shuffle([1..20])]",
        )
        .unwrap();
        let options = Options::new().now(now).seed(seed);
        let run = || format!("{:?}", expr.evaluate_with(None, &Bindings::new(), &options));
        prop_assert_eq!(run(), run());
    }

    #[test]
    fn size_caps_fail_with_u1001_or_change_nothing(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let capped = options
                .clone()
                .max_string_length(8)
                .max_array_length(4)
                .max_result_size(16)
                .max_backtrack_stack(8);
            let bindings = bindings();
            let input = input();
            let free = expr.evaluate_with(Some(&input), &bindings, &options);
            let tight = expr.evaluate_with(Some(&input), &bindings, &capped);
            let timed_out = |r: &Result<Option<serde_json::Value>, Error>| {
                r.as_ref().is_err_and(|e| e.code() == "D1012")
            };
            if !timed_out(&free) && !timed_out(&tight) {
                match &tight {
                    Err(e) if e.code() == "U1001" => {}
                    _ => prop_assert!(agrees(&tight, &free), "{tight:?} != {free:?}"),
                }
            }
        }
    }

    /// `evaluate` reads its input and bindings lazily, `evaluate_document` converts them first
    /// (ADR 0010): the results are the same, but for what the `value` of a `T0411` shows of a
    /// variable (ADR 0016).
    #[test]
    fn lazy_input_agrees_with_a_document(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let mut input = input();
            input["n"] = json!([2.0, -0.0, 1e300, 18446744073709551615u64, {"o": [[]], "e": {}}]);
            let bindings = bindings().var("o", input.clone());
            let lazy = expr.evaluate_with(Some(&input), &bindings, &options);
            let document = expr.evaluate_document(&Document::new(&input), &bindings, &options);
            let source = expr.evaluate_source(&JsonSource::root(&input, false), &bindings, &options);
            let fields = expr.evaluate_source(&JsonSource::root(&input, true), &bindings, &options);
            let members = expr.evaluate_source(&JsonSource::members(&input), &bindings, &options);
            let timed_out = |r: &Result<Option<serde_json::Value>, Error>| {
                r.as_ref().is_err_and(|e| e.code() == "D1012")
            };
            if !timed_out(&lazy) && !timed_out(&document) {
                prop_assert!(
                    agrees_but_for_a_context(&document, &lazy),
                    "{document:?} != {lazy:?}"
                );
            }
            if !timed_out(&source) && !timed_out(&lazy) {
                prop_assert!(agrees(&source, &lazy), "{source:?} != {lazy:?}");
            }
            if !timed_out(&fields) && !timed_out(&lazy) {
                prop_assert!(agrees(&fields, &lazy), "{fields:?} != {lazy:?}");
            }
            if !timed_out(&members) && !timed_out(&lazy) {
                prop_assert!(agrees(&members, &lazy), "{members:?} != {lazy:?}");
            }
        }
    }

    /// An evaluation of the input parsed cut by the expression's reads, and of its bindings cut
    /// by them, gives the result of the whole ones (0.40 #25).
    #[test]
    fn an_evaluation_cut_by_its_reads_gives_its_result(source in valid()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let input = input();
            let bindings = bindings();
            let whole = outcome(expr.evaluate_with(Some(&input), &bindings, &options));
            let reads = expr.reads_with(&bindings);
            let document = match reads.input() {
                Some(read) => Document::parse_cut(&input.to_string(), read).unwrap(),
                None => Document::undefined(),
            };
            let cut_bindings = match reads.binding("x") {
                _ if reads.every_binding() => bindings.clone(),
                Some(read) => functions().var("x", read.cut(&variable_x())),
                None => functions(),
            };
            let cut = outcome(expr.evaluate_document(&document, &cut_bindings, &options));
            if let (Some(whole), Some(cut)) = (whole, cut) {
                prop_assert_eq!(
                    whole,
                    cut,
                    "{} reads {}",
                    source,
                    serde_json::to_string(&reads).unwrap()
                );
            }
        }
    }

    /// A variable bound to a document, or to a part of one, gives the results of the same value
    /// bound in `Bindings`, and leaves the documents as they were.
    #[test]
    fn variables_bound_to_documents_agree_with_bindings(
        source in expression(),
        pointer in prop::sample::select(&["", "/a", "/a/b", "/a/b/2", "/items/1", "/s", "/o/p"][..]),
    ) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let input = input();
            let doc = Document::new(&input);
            let part = doc.pointer(pointer).unwrap();
            let x = Document::new(&variable_x());
            let held = doc.memory_size() + part.memory_size();
            let bindings = functions()
                .var("x", variable_x())
                .var("o", input.pointer(pointer).unwrap().clone());
            let converted = expr.evaluate_document(&doc, &bindings, &options);
            let bound = expr.evaluate_document_with(
                &doc,
                &[("x", &x), ("o", &part)],
                &functions().var("o", 0),
                &options,
            );
            if outcome(converted.clone()).is_some() && outcome(bound.clone()).is_some() {
                prop_assert!(
                    agrees_but_for_a_context(&converted, &bound),
                    "{converted:?} != {bound:?}"
                );
            }
            prop_assert_eq!(doc.to_json(), Document::new(&input).to_json());
            prop_assert_eq!(x.to_json(), Document::new(&variable_x()).to_json());
            prop_assert_eq!(doc.memory_size() + part.memory_size(), held);
        }
    }

    /// A conversion counted against a budget (0.40 #2), parsed or converted from JSON, whole or
    /// cut, either fits its limit, counting what the document holds and giving it back when
    /// dropped, or is refused with `U1001`, holding nothing.
    #[test]
    fn a_conversion_fits_its_budget_or_holds_nothing(
        // An array of up to 40 values, so that it grows past its first room.
        json in prop_oneof![
            json_value(),
            prop::collection::vec(json_value(), 0..40).prop_map(serde_json::Value::Array),
        ],
        share in 0.0f64..1.2,
        cut in any::<bool>(),
    ) {
        let text = serde_json::to_string(&json).unwrap();
        let read: Read = serde_json::from_str(r#"{"a": {"b": true}, "items": true, "s": true}"#)
            .unwrap();
        let read = cut.then_some(&read);
        let unlimited = Arc::new(MemoryBudget::new(usize::MAX));
        let whole = Document::parse_within(&text, read, &unlimited).unwrap();
        let size = whole.memory_size();
        prop_assert_eq!(whole.charged(), Some(size));
        drop(whole);
        prop_assert_eq!(unlimited.held(), 0);

        let limit = (size as f64 * share) as usize;
        let budget = Arc::new(MemoryBudget::new(limit));
        match Document::parse_within(&text, read, &budget) {
            Ok(document) => {
                prop_assert!(size <= limit);
                prop_assert_eq!(budget.held(), size);
                drop(document);
            }
            Err(ParseError::Limit(error)) => {
                prop_assert!(size > limit);
                prop_assert_eq!(error.code(), "U1001");
            }
            Err(ParseError::Json(error)) => prop_assert!(false, "{error}"),
        }
        prop_assert_eq!(budget.held(), 0);

        let converted = Document::new(&json).memory_size();
        match Document::new_within(&json, &budget) {
            Ok(document) => {
                prop_assert!(converted <= limit);
                prop_assert_eq!(document.charged(), Some(converted));
            }
            Err(error) => {
                prop_assert!(converted > limit);
                prop_assert_eq!(error.code(), "U1001");
            }
        }
        prop_assert_eq!(budget.held(), 0);
    }

    /// A budget that makes room (0.41 #14) refuses only the conversions that pass its limit alone,
    /// when the thread can drop all that it keeps, and counts what it keeps and nothing else.
    #[test]
    fn a_budget_that_makes_room_refuses_only_what_passes_its_limit(
        documents in prop::collection::vec(prop::collection::vec(json_value(), 0..40), 1..8),
        share in 0.3f64..2.5,
        cut in any::<bool>(),
    ) {
        let read: Read = serde_json::from_str(r#"{"a": {"b": true}, "items": true, "s": true}"#)
            .unwrap();
        let read = cut.then_some(&read);
        // The text of each, and what its conversions hold: parsed, and converted from JSON.
        let documents: Vec<_> = documents
            .into_iter()
            .map(|items| {
                let json = serde_json::Value::Array(items);
                let text = serde_json::to_string(&json).unwrap();
                let parsed = match read {
                    Some(read) => Document::parse_cut(&text, read),
                    None => Document::parse(&text),
                };
                let sizes = (parsed.unwrap().memory_size(), Document::new(&json).memory_size());
                (json, text, sizes)
            })
            .collect();
        let largest = documents.iter().map(|(_, _, (a, b))| a.max(b)).max().unwrap();
        let limit = (*largest as f64 * share) as usize;
        KEPT.with_borrow_mut(Vec::clear);
        let budget = Arc::new(MemoryBudget::shedding(limit, shed));
        for (json, text, (parsed, converted)) in &documents {
            let made = Document::parse_within(text, read, &budget).ok();
            prop_assert_eq!(made.is_some(), *parsed <= limit);
            KEPT.with_borrow_mut(|kept| kept.extend(made));
            let made = Document::new_within(json, &budget).ok();
            prop_assert_eq!(made.is_some(), *converted <= limit);
            KEPT.with_borrow_mut(|kept| kept.extend(made));
            let kept: usize = KEPT.with_borrow(|kept| {
                kept.iter().map(|document| document.charged().unwrap()).sum()
            });
            prop_assert_eq!(budget.held(), kept);
            prop_assert!(kept <= limit);
        }
        KEPT.with_borrow_mut(Vec::clear);
        prop_assert_eq!(budget.held(), 0);
    }

    /// JSON text is read as `serde_json` reads it, a key that repeats too, and fails as it does
    /// where a character of it is another (0.41 #16).
    #[test]
    fn text_is_read_as_serde_json_reads_it(
        written in written(),
        at in any::<prop::sample::Index>(),
        other in prop::sample::select(
            &["", "[", "]", "{", "}", ",", ":", "\"", "\\", "1", " "][..],
        ),
        whole in any::<bool>(),
    ) {
        let mut text = written.text(false);
        if !whole {
            let characters: Vec<(usize, char)> = text.char_indices().collect();
            let (start, character) = characters[at.index(characters.len())];
            text.replace_range(start..start + character.len_utf8(), other);
        }
        let expected: serde_json::Result<serde_json::Value> = serde_json::from_str(&text);
        let read = jlens_core::parse_json(&text).map_err(|e| e.to_string());
        prop_assert_eq!(read, expected.map_err(|e| e.to_string()));
    }

    /// A document read without its `null` members (0.40 #42) is the one read from the text
    /// without them, whole or cut, in what it holds, in the order of its fields and in what it
    /// counts against a budget, which refuses it as it would that text.
    #[test]
    fn a_document_read_without_null_fields_is_the_text_without_them(
        written in written(),
        read in prop::option::of(read()),
        share in 0.0f64..1.2,
    ) {
        let text = written.text(false);
        let without = written.text(true);
        let options = match &read {
            Some(read) => DocumentOptions::new().cut(read),
            None => DocumentOptions::new(),
        };
        let dropping = options.drop_null_fields(true);
        let expected = Document::parse_with(&without, &options).unwrap();
        let document = Document::parse_with(&text, &dropping).unwrap();
        // As text, which tells the order of the fields too.
        let json = serde_json::to_string(&expected.to_json()).unwrap();
        prop_assert_eq!(&serde_json::to_string(&document.to_json()).unwrap(), &json, "{}", text);
        prop_assert_eq!(document.memory_size(), expected.memory_size(), "{}", text);
        // Read again, it is the same: nothing is left to drop.
        let again = Document::parse_with(&json, &dropping).unwrap();
        prop_assert_eq!(&serde_json::to_string(&again.to_json()).unwrap(), &json, "{}", text);

        let unlimited = Arc::new(MemoryBudget::new(usize::MAX));
        let expected = Document::parse_with(&without, &options.within(&unlimited)).unwrap();
        let counted = Document::parse_with(&text, &dropping.within(&unlimited)).unwrap();
        prop_assert_eq!(&serde_json::to_string(&counted.to_json()).unwrap(), &json, "{}", text);
        let size = counted.charged().unwrap();
        prop_assert_eq!(Some(size), expected.charged(), "{}", text);
        drop((counted, expected));
        prop_assert_eq!(unlimited.held(), 0);

        let limit = (size as f64 * share) as usize;
        let budget = Arc::new(MemoryBudget::new(limit));
        match Document::parse_with(&text, &dropping.within(&budget)) {
            Ok(document) => {
                prop_assert!(size <= limit);
                prop_assert_eq!(budget.held(), size);
                drop(document);
            }
            Err(ParseError::Limit(error)) => {
                prop_assert!(size > limit);
                prop_assert_eq!(error.code(), "U1001");
            }
            Err(ParseError::Json(error)) => prop_assert!(false, "{error}"),
        }
        prop_assert_eq!(budget.held(), 0);
    }

    /// A result written with a [`Builder`] (ADR 0017) is the one `evaluate` returns, and fails
    /// the same way, within a size limit or not.
    #[test]
    fn a_builder_writes_what_evaluate_returns(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let input = input();
            let bindings = bindings();
            let document = Document::new(&input);
            let timed_out = |r: &Result<Option<serde_json::Value>, Error>| {
                r.as_ref().is_err_and(|e| e.code() == "D1012")
            };
            for options in [options.clone(), options.max_result_size(16)] {
                let json = expr.evaluate_document(&document, &bindings, &options);
                let built = expr.evaluate_document_to(&document, &bindings, &options, |out| {
                    out.write(&mut Rebuilt)
                });
                if !timed_out(&json) && !timed_out(&built) {
                    prop_assert_eq!(format!("{built:?}"), format!("{json:?}"));
                }
                let shape = expr.evaluate_document_to(&document, &bindings, &options, |out| {
                    Ok(out.is_array_or_object())
                });
                if let (Ok(json), Ok(structured)) = (&json, shape) {
                    let expected = json.as_ref().is_some_and(|v| v.is_array() || v.is_object());
                    prop_assert_eq!(structured, expected);
                }
                let source = JsonSource::root(&input, true);
                let json = expr.evaluate_source(&source, &bindings, &options);
                let built = expr.evaluate_source_to(&source, &bindings, &options, |out| {
                    out.write(&mut Rebuilt)
                });
                if !timed_out(&json) && !timed_out(&built) {
                    prop_assert_eq!(format!("{built:?}"), format!("{json:?}"));
                }
                // A builder that returns the input's arrays and objects whole, as the host's
                // own: what the input holds is what the evaluation would write.
                let tree = Tree::new(&input);
                let json = expr.evaluate_source(&TreeRoot(tree.clone()), &bindings, &options);
                let whole = expr.evaluate_source_to(&TreeRoot(tree.clone()), &bindings, &options, |out| {
                    out.write(&mut Whole(&tree))
                });
                // Only the size limit differs: an input returned whole is not built.
                let too_large = json.as_ref().is_err_and(|e| e.code() == "U1001");
                if !timed_out(&json) && !timed_out(&whole) && !too_large {
                    prop_assert_eq!(format!("{whole:?}"), format!("{json:?}"));
                }
            }
        }
    }

    /// Evaluation takes fast paths only without a tracer; an audit takes the general path
    /// everywhere: the results are the same.
    #[test]
    fn fast_paths_agree_with_an_audit(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let bindings = bindings();
            let input = input();
            let plain = expr.evaluate_with(Some(&input), &bindings, &options);
            let (audited, tree) = expr.evaluate_audited(
                Some(&input),
                &bindings,
                &options,
                &jlens_core::audit::AuditOptions::full(),
            );
            let timed_out = |r: &Result<Option<serde_json::Value>, Error>| {
                r.as_ref().is_err_and(|e| e.code() == "D1012")
            };
            if !timed_out(&plain) && !timed_out(&audited) {
                prop_assert_eq!(format!("{plain:?}"), format!("{audited:?}"));
            }
            // Read back from its JSON, an audit is what it was (0.41 #18).
            let text = serde_json::to_string(&tree).unwrap();
            let read = jlens_core::audit::AuditTree::from_json(&text).unwrap();
            prop_assert_eq!(serde_json::to_string(&read).unwrap(), text);
            let shown = |tree| jlens_core::audit::explain(tree).to_string();
            prop_assert_eq!(shown(&read), shown(&tree));
        }
    }

    /// Any step limit gives the result, or `U1006` when the audit counts more steps (ADR
    /// 0018), with a tracer or without: a limit of its own, or one beside the audit's count.
    #[test]
    fn step_limits_give_the_result_or_u1006(
        source in expression(),
        limit in 0u64..200,
        beside in prop::option::of(-3i64..3),
    ) {
        agrees_within_steps(&source, &input(), &bindings(), limit, beside)?;
    }

    /// `Offsets` never panics on any offset, agrees with counting UTF-16 units, and maps an
    /// offset inside a character, or past the end, to the start of the character, or the end.
    #[test]
    fn offsets_agree_with_utf16_counts(text in "[a\u{e9}\u{20ac}\u{1d11e}]{0,12}", n in 0usize..60) {
        let offsets = jlens_core::Offsets::new(&text);
        let mut byte = n.min(text.len());
        while !text.is_char_boundary(byte) {
            byte -= 1;
        }
        let unit = text[..byte].encode_utf16().count();
        prop_assert_eq!(offsets.to_utf16(n), unit);
        prop_assert_eq!(offsets.to_byte(unit), byte);
        let mut start = text.len();
        let mut units = 0;
        for (b, c) in text.char_indices() {
            units += c.len_utf16();
            if units > n {
                start = b;
                break;
            }
        }
        prop_assert_eq!(offsets.to_byte(n), start);
    }
}

/// Paths of field names take a fast path that falls back on the general one where an array is
/// met; an audit takes the general path. The results and errors are the same, at any depth.
#[test]
fn field_paths_agree_with_an_audit() {
    let input = json!({
        "o": {"p": {"q": [1, [2]], "r": "deep", "s": {"t": null}}},
        "l": [{"m": {"n": 1}}, {"m": [2, 3]}]
    });
    let bindings = Bindings::new()
        .var("v", input.clone())
        .var("w", json!([{"a": 1}]));
    let sources = [
        "o.p.r",
        "o.p.q",
        "o.p.s.t",
        "o.x.y",
        "o.p.r.z",
        "$.o.p",
        "$$.o.p.q",
        "$v.o.p.r",
        "$w.a",
        "$u.a",
        "l.m.n",
        "l.m",
        "$string.a",
        "o.p.q[]",
        "o.p.r[]",
        "$.o.p.q[0]",
    ];
    for source in sources {
        let expr = Expression::compile(source).unwrap();
        for depth in [1, 2, 3, 4, 100] {
            let options = Options::new().max_depth(depth);
            let plain = expr.evaluate_with(Some(&input), &bindings, &options);
            let (audited, _) = expr.evaluate_audited(
                Some(&input),
                &bindings,
                &options,
                &jlens_core::audit::AuditOptions::full(),
            );
            assert_eq!(
                format!("{plain:?}"),
                format!("{audited:?}"),
                "{source} at depth {depth}"
            );
        }
    }
}

/// An aggregate of a field of each item, and a count of the items a string literal compared
/// lets pass, take a fast path that falls back on the general one where the values, the
/// function or a limit differ; an audit takes the general path. The results and errors are the
/// same, at any depth, step limit and array length limit.
#[test]
fn aggregates_agree_with_an_audit() {
    let input = json!({
        "items": [{"p": 1, "c": "x"}, {"p": 2.5, "c": "y"}, {"c": 3}, {"p": -0.0, "c": "x"}],
        "one": {"items": [{"p": 4, "c": "x"}], "n": {"p": 5}},
        "mixed": [{"p": 1}, {"p": "2"}, {"p": [3, 4]}, {"p": null}, 5, [{"p": 6}]],
        "nested": [{"p": [1, 2]}, {"p": []}, {"p": [[3]]}],
        "huge": [{"p": 1e308}, {"p": 1e308}, {"p": -1e308}],
        "seq": {"items": [{"c": ["x", "y"]}, {"c": "x"}, [{"c": "x"}], 7, {"c": {"d": 1}}]},
        "empty": [],
        "zero": [{"p": -0.0}]
    });
    let bindings = Bindings::new()
        .var("v", input.clone())
        .var("w", json!([{"p": 1}, {"p": 2}]))
        .var("o", json!({"p": 3, "c": "x"}));
    let fields = [
        "items.p",
        "items.c",
        "one.items.p",
        "one.n.p",
        "mixed.p",
        "nested.p",
        "huge.p",
        "empty.p",
        "zero.p",
        "nothing.p",
        "$v.items.p",
        "$w.p",
        "$o.p",
        "$u.p",
        "$.items.p",
        "$$.items.p",
        "p",
        "items.p[]",
        "items[0].p",
        "$v.huge.p",
    ];
    let mut sources: Vec<String> = Vec::new();
    for f in ["sum", "count", "max", "min", "average"] {
        for path in fields {
            sources.push(format!("${f}({path})"));
        }
    }
    sources.extend(
        [
            "$count(items[c = 'x'])",
            "$count(items[c != 'x'])",
            "$count(items['x' = c])",
            "$count(items['x' = 'x'])",
            "$count(items[c = 'x'][p = 1])",
            "$count(items[c = 'x'].p)",
            "$count(one.items[c = 'x'])",
            "$count(one.n[p = 'x'])",
            "$count(one.n[p != 'x'])",
            "$count(one.missing[c != 'x'])",
            "$count(seq.items[c = 'x'])",
            "$count(seq.items[c != 'x'])",
            "$count($o[c = 'x'])",
            "$count($w[p != 'x'])",
            "$count(items[c = 'x'][])",
            "$count(items#$i[c = 'x'])",
            "$sum(items[c = 'x'])",
            "($sum := function($a){ 42 }; $sum(items.p))",
            "($count := $sum; $count(items.p))",
            "$count(items.p) ~> $string()",
            "items.p ~> $sum()",
            "$sum(items.p, 1)",
            "[1, 2].$sum(items.p)",
            "$sum([{'p': 1}, {'p': 2}].p)",
            "($a := [{'p': 1}, {'p': 2}]; $sum($a.p))",
            "($a := {'q': [{'p': 1}, {'p': 2}]}; $sum($a.q.p))",
        ]
        .map(str::to_owned),
    );
    for source in &sources {
        let expr = Expression::compile(source).unwrap();
        let mut runs = vec![Options::new(), Options::new().max_array_length(1)];
        runs.extend([1, 2, 3, 4, 5, 6].map(|d| Options::new().max_depth(d)));
        runs.extend((0..25).map(|s| Options::new().max_steps(s)));
        for options in runs {
            let plain = expr.evaluate_with(Some(&input), &bindings, &options);
            let (audited, _) = expr.evaluate_audited(
                Some(&input),
                &bindings,
                &options,
                &jlens_core::audit::AuditOptions::full(),
            );
            assert_eq!(
                format!("{plain:?}"),
                format!("{audited:?}"),
                "{source} with {options:?}"
            );
        }
    }
}

/// A predicate of literals and variables is evaluated once without a tracer, and once per item
/// in an audit; in a tuple stream, one that reads a variable is evaluated once per item. The
/// results and errors are the same.
#[test]
fn constant_predicates_agree_with_an_audit() {
    let input = json!({
        "items": [{"n": [1, 2]}, {"n": 3}, [4, 5], "six", {"n": [7]}],
        "one": {"n": 1}
    });
    let bindings = Bindings::new()
        .var("x", json!([1, [2, 3], 4]))
        .var("n", json!(1))
        .var("ns", json!([3, -1, 0]))
        .var("s", json!("x"))
        .var("t", json!(true))
        .var("o", json!({"n": 1}));
    let sources = [
        "items[[0..2]]",
        "items[[2, 0, 0, -1]]",
        "items[[1.5, -0.5, -0, 7, -9]]",
        "items[[]]",
        "items[[1, 'a']]",
        "items[true]",
        "items[false]",
        "items['x']",
        "items['']",
        "items[null]",
        "items[1 + 1]",
        "items[-1]",
        "items[2 > 1]",
        "items[1 = 1 and 2 = 3]",
        "items[1 + 'a']",
        "items[-(1 + 1)]",
        "items[('x'; [0, 1])]",
        "missing[1 + 'a']",
        "one[[0, 0]]",
        "one[[1]]",
        "items.n[[0..1]]",
        "items.n[[1]][]",
        "items[[0, 1]]#$i.{'i': $i}",
        "items#$i[[3, 4]].{'i': $i}",
        "items@$o[[1]].$o",
        "items[[0..4]][[1, 3]][-1]",
        "[1, 2, 3][[0, 2]]",
        "[][1 + 'a']",
        "$x[[0, 1]]",
        "$x[[1..9]]",
        "$string(items[[0]])",
        "items[$n]",
        "items[$ns]",
        "items[[$n, $n + 1]]",
        "items[-$n]",
        "items[$s]",
        "items[$t]",
        "items[$o]",
        "items[$x]",
        "items[$missing]",
        "items[$string]",
        "items[$n + 'a']",
        "[][$n + 'a']",
        "items[($n; $ns)]",
        "items[$]",
        "items[$ = 'six']",
        "items[$$]",
        "items[$$.one.n]",
        "one[$n - 1]",
        "($j := 2; items[$j])",
        "$map([0, 4, 9], function($j) { items[$j] })",
        "items.n[$n]",
        "items#$i[$i]",
        "items#$i[[$i, 0]].{'i': $i}",
        "items#$i[$n].{'i': $i}",
        "items#$i[$i = $n].{'i': $i}",
        "items[[0, 1]]#$i[$i].{'i': $i}",
        "items@$v[$v = 'six'].$v",
        "items@$v[$n].$v",
        "items@$v[[0, 1]].$v",
    ];
    for source in sources {
        let expr = Expression::compile(source).unwrap();
        let plain = expr.evaluate_with(Some(&input), &bindings, &Options::new());
        let (audited, _) = expr.evaluate_audited(
            Some(&input),
            &bindings,
            &Options::new(),
            &jlens_core::audit::AuditOptions::full(),
        );
        assert_eq!(format!("{plain:?}"), format!("{audited:?}"), "{source}");
    }
}

/// An object constructor over a single item builds no groups. Its keys are still evaluated
/// before its values, two pairs with the same key fail with D1009 and a key that is not a string
/// with T1003, as when grouping, with or without an audit.
#[test]
fn object_constructors_over_one_item_keep_the_grouping_order() {
    let input = json!({
        "a": "x",
        "n": 2,
        "o": {"k": "a"},
        "items": [{"k": "p", "v": 1}, {"k": "q"}, {"k": "p", "v": 3}]
    });
    let results = [
        ("{'b': 1, 'a': n}", json!({"b": 1, "a": 2})),
        ("{'a': missing, 'b': 1}", json!({"b": 1})),
        ("{missing: 1, 'b': 2}", json!({"b": 2})),
        ("{a: n, 'y': 1}", json!({"x": 2, "y": 1})),
        ("{'a': missing}", json!({})),
        ("[]{'a': 1}", json!({"a": 1})),
        ("[o]{k: $}", json!({"a": {"k": "a"}})),
        ("o{k: 1}", json!({"a": 1})),
        ("items.{k: v}", json!([{"p": 1}, {}, {"p": 3}])),
        ("items{k: v}", json!({"p": [1, 3]})),
        ("items.{'k': k, 'v': v}.k", json!(["p", "q", "p"])),
    ];
    let errors = [
        ("{'a': 1, 'a': 2}", "D1009"),
        ("{'x': 1, a: 2}", "D1009"),
        ("{'a': missing, 'a': 1}", "D1009"),
        ("{'a': 1, 'b': 2, 'c': 3, 'b': 4}", "D1009"),
        ("{n: 1}", "T1003"),
        ("{'a': $error('v'), n: 1}", "T1003"),
        ("{'a': $error('v'), 'a': 1}", "D1009"),
        ("{'a': 1, 'b': $error('v')}", "D3137"),
        ("items.{'q': 1, k: 2}", "D1009"),
    ];
    let options = Options::new();
    let audit = jlens_core::audit::AuditOptions::full();
    let run = |source: &str| {
        let expr = Expression::compile(source).unwrap();
        let plain = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
        let (audited, _) = expr.evaluate_audited(Some(&input), &Bindings::new(), &options, &audit);
        assert_eq!(format!("{plain:?}"), format!("{audited:?}"), "{source}");
        plain
    };
    for (source, expected) in results {
        let result = run(source).unwrap().unwrap();
        assert_eq!(result.to_string(), expected.to_string(), "{source}");
    }
    for (source, code) in errors {
        assert_eq!(run(source).unwrap_err().code(), code, "{source}");
    }
}

/// `$formatNumber` keeps the pictures it parsed during an evaluation: one is reused only with
/// the same options, and more pictures than it keeps still format right.
#[test]
fn format_number_reuses_a_picture_only_with_its_options() {
    let widths: Vec<usize> = (1..=10).chain(1..=10).chain((1..=10).rev()).collect();
    let padded: Vec<String> = widths.iter().map(|&n| format!("{:0>n$}", 7)).collect();
    let cases = [
        (
            "[1, 3].$formatNumber($ / 4, '0%', $ = 3 ? {'percent': 'p'} : {})",
            json!(["25%", "1%"]),
        ),
        (
            "[-1, -2, -3].$formatNumber($, '0', $ = -2 ? {'minus-sign': '~'} : {})",
            json!(["-1", "~2", "-3"]),
        ),
        (
            "[1..10, 1..10, [1..10]^(>$)].$formatNumber(7, $pad('', $, '0'))",
            json!(padded),
        ),
    ];
    for (source, expected) in cases {
        let result = Expression::compile(source)
            .unwrap()
            .evaluate(None, &Bindings::new())
            .unwrap();
        assert_eq!(result, Some(expected), "{source}");
    }
}

#[test]
fn unread_input_is_returned_as_converted() {
    let input = json!({"n": [2.0, -0.0, 1e300, 18446744073709551615u64], "o": {"a": [1.5]}});
    let document = Document::new(&input);
    for source in ["n", "o", "$", "$$.o", "[o]", "{'x': n}"] {
        let expr = Expression::compile(source).unwrap();
        let options = Options::default();
        assert_eq!(
            expr.evaluate_with(Some(&input), &Bindings::new(), &options)
                .unwrap(),
            expr.evaluate_document(&document, &Bindings::new(), &options)
                .unwrap(),
            "{source}"
        );
    }
    // A result larger than the size limit fails before it is copied.
    let options = Options::new().max_result_size(10);
    let expr = Expression::compile("o").unwrap();
    let error = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
    assert_eq!(error.unwrap_err().code(), "U1001");
}

#[test]
fn a_level_that_cannot_be_read_fails_the_evaluation() {
    let input = json!({
        "ok": {"a": 1},
        "bad": {"fails": true, "a": 2},
        "list": [{"bad": {"fails": true}}]
    });
    let called = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = called.clone();
    let bindings = Bindings::new().function(
        "f",
        HostFunction::new(1, move |args, _| {
            seen.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(args[0].clone())
        }),
    );
    // Levels read whole, then one field at a time, then as members: a field that cannot be read
    // fails the same way.
    for (fields, members) in [(false, false), (true, false), (true, true)] {
        let evaluate = |source: &str| {
            let expr = Expression::compile(source).unwrap();
            let input = JsonSource {
                members,
                ..JsonSource::root(&input, fields)
            };
            expr.evaluate_source(&input, &bindings, &Options::default())
        };
        // The levels an expression does not reach are never read.
        assert_eq!(evaluate("ok.a").unwrap(), Some(json!(1)));
        assert_eq!(evaluate("$exists(bad)").unwrap(), Some(json!(true)));
        // Reading the bad level fails with U1004, carrying the source's message, whatever the
        // expression does with the empty level.
        for source in [
            "bad.a",
            "bad",
            "$count($keys(bad))",
            "list.bad.x",
            "$string($)",
            "**.a",
        ] {
            let error = evaluate(source).unwrap_err();
            assert_eq!(error.code(), "U1004", "{source}");
            assert!(error.message().contains("bad field"), "{source}");
        }
        // A host function is not called with a level that could not be read.
        assert_eq!(evaluate("$f(bad)").unwrap_err().code(), "U1004");
        // An error's value is left out where it would read a level the evaluation has not: the
        // level's failure replaced the error with U1004 (0.40 #28). A level read is written.
        let error = evaluate("-$").unwrap_err();
        assert_eq!((error.code(), error.value()), ("D1002", None));
        let error = evaluate("($count($keys(ok)); -ok)").unwrap_err();
        assert_eq!(error.value(), Some(&json!({"a": 1})));
        assert!(!called.load(std::sync::atomic::Ordering::SeqCst));
    }
    // Nothing written: the input is undefined.
    let expr = Expression::compile("$type($)").unwrap();
    let null = serde_json::Value::Null;
    let nothing = JsonSource {
        json: &null,
        root: false,
        fields: false,
        members: false,
    };
    let result = expr.evaluate_source(&nothing, &Bindings::new(), &Options::default());
    assert_eq!(result.unwrap(), None);
}

/// 0.39 #24: a binding writes a key with a lone surrogate as U+FFFD when it reads its object
/// whole, but its lookup of one field by a key with U+FFFD misses it (the key it holds is the
/// surrogate). Such a key reads the level whole, so that a field reads as it does after the
/// object was read whole; other keys are still looked up alone.
#[test]
fn a_key_with_a_replacement_character_reads_the_level_whole() {
    struct Root;
    struct Object;
    impl<'a> Source<'a> for Root {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            sink.object(Object);
            Ok(())
        }
    }
    impl<'a> Source<'a> for Object {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            // Two keys that both became U+FFFD: the last one is the field's value.
            for (key, value) in [("\u{FFFD}", 1.0), ("\u{FFFD}", 2.0), ("a", 3.0)] {
                sink.key(key);
                sink.number(value);
            }
            Ok(())
        }
        fn read_field(&self, key: &str, sink: &mut Sink<'_, 'a>) -> Result<bool, String> {
            assert!(!key.contains('\u{FFFD}'), "asked for {key:?} alone");
            if key == "a" {
                sink.number(3.0);
            }
            Ok(true)
        }
    }
    for (source, expected) in [
        ("`\u{FFFD}`", json!(2)),
        ("a", json!(3)),
        ("[a, `\u{FFFD}`, a]", json!([3, 2, 3])),
        ("[`x\u{FFFD}`, $keys($)]", json!(["\u{FFFD}", "a"])),
        ("[`\u{FFFD}`, $keys($)[0]]", json!([2, "\u{FFFD}"])),
    ] {
        let expr = Expression::compile(source).unwrap();
        let result = expr.evaluate_source(&Root, &Bindings::new(), &Options::default());
        assert_eq!(result.unwrap(), Some(expected), "{source}");
    }
}

/// A level read whole as JSON text at a depth counts its arrays from there: it holds arrays up to
/// 1,000 levels deep in the input, and no deeper (0.39 #45).
#[test]
fn a_level_read_as_json_text_counts_from_its_depth() {
    #[derive(Clone, Copy)]
    struct Root(usize, usize);
    impl<'a> Source<'a> for Root {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            struct Level(Root);
            impl<'a> Source<'a> for Level {
                fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
                    // An array said to be `depth` levels deep, holding `inner` more arrays, the
                    // deepest holding 1.
                    let Root(depth, inner) = self.0;
                    let text = format!("[{}1{}]", "[".repeat(inner), "]".repeat(inner));
                    sink.json_members_at(&text, depth)
                }
            }
            sink.array(Level(*self));
            Ok(())
        }
    }
    let expr = Expression::compile("$count($)").unwrap();
    for (depth, inner, fits) in [
        (1, 999, true),
        (1, 1000, false),
        (501, 499, true),
        (501, 500, false),
    ] {
        let result =
            expr.evaluate_source(&Root(depth, inner), &Bindings::new(), &Options::default());
        match fits {
            true => assert_eq!(result.unwrap(), Some(json!(1)), "{depth} + {inner}"),
            false => assert_eq!(result.unwrap_err().code(), "U1004", "{depth} + {inner}"),
        }
    }
}

/// Whether comparing `a` with `b`, as `Value::deep_eq` does, reaches a level that fails: an object
/// with the field `fails`.
fn comparing_fails(a: &serde_json::Value, b: &serde_json::Value) -> Result<bool, ()> {
    use serde_json::Value::{Array, Object};
    let fails = |json: &serde_json::Map<_, _>| json.contains_key("fails");
    match (a, b) {
        (Array(a), Array(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (x, y) in a.iter().zip(b) {
                if !comparing_fails(x, y)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Object(a), Object(b)) => {
            if fails(a) || fails(b) {
                return Err(());
            }
            if a.len() != b.len() {
                return Ok(false);
            }
            for (key, x) in a {
                match b.get(key) {
                    Some(y) if comparing_fails(x, y)? => {}
                    _ => return Ok(false),
                }
            }
            Ok(true)
        }
        _ => Ok(a == b),
    }
}

proptest! {
    /// A level that cannot be read fails `$distinct` when comparing items one by one reaches it,
    /// and only then, however many items there are: the table of hashes reads more of them, but
    /// a level it cannot read goes back to comparing.
    #[test]
    fn distinct_fails_on_a_level_where_comparing_reaches_it(
        items in prop::collection::vec((0..4096u32, 0..3u8, 0..24u8), 0..48),
        ids in prop_oneof![Just(24u32), Just(256), Just(4096)],
        fields in any::<bool>(),
        shape in 0..3u8,
    ) {
        let bad = json!({"fails": true});
        let list: Vec<_> = items
            .iter()
            .map(|&(id, tail, first)| {
                // Mostly distinct and the `id` first, so that comparing stops before `tail`.
                let id = id % ids;
                // An object that the first fields read when they follow into it.
                let head = match first {
                    23 => json!({"id": id, "fails": true}),
                    _ => json!({"id": id}),
                };
                let tail = match tail {
                    0 => json!({"a": 1}),
                    1 => bad.clone(),
                    _ => json!([bad]),
                };
                // Or, by `shape`, below a field all share, so that comparing reads the level
                // below it, which the first fields then follow into.
                match (first, shape) {
                    (0, _) => json!({"tail": tail, "id": id}),
                    (1, _) => json!({"kind": 0, "list": tail}),
                    // Lists of two lengths: comparing one with the other reads neither `head`.
                    (_, 1) if first % 2 == 0 => json!({"kind": 0, "list": [head]}),
                    (_, 1) => json!({"kind": 0, "list": [head, tail]}),
                    (_, 2) if first % 2 == 0 => json!([0, head]),
                    (_, 2) => json!([0, head, tail]),
                    _ => json!({"id": id, "tail": tail}),
                }
            })
            .collect();
        let mut kept: Vec<&serde_json::Value> = Vec::new();
        let mut expected = Ok(());
        'items: for item in &list {
            let mut seen = false;
            for earlier in &kept {
                match comparing_fails(item, earlier) {
                    Ok(same) => seen = same,
                    Err(()) => {
                        expected = Err(());
                        break 'items;
                    }
                }
                if seen {
                    break;
                }
            }
            if !seen {
                kept.push(item);
            }
        }
        let input = json!({ "list": list });
        let expr = Expression::compile("$count($distinct(list))").unwrap();
        for input in [JsonSource::root(&input, fields), JsonSource::members(&input)] {
            let result = expr.evaluate_source(&input, &Bindings::new(), &Options::default());
            match expected {
                Ok(()) => prop_assert_eq!(result.unwrap(), Some(json!(kept.len()))),
                Err(()) => {
                    let error = result.unwrap_err();
                    prop_assert_eq!(error.code(), "U1004");
                }
            }
        }
    }
}

/// The same input, past the items compared one by one: `bad` differs in `id` before it is reached,
/// and fails only when two items share an `id`.
#[test]
fn distinct_fails_only_where_comparing_reaches_a_level() {
    for (ids, code) in [(32, None), (31, Some("U1004"))] {
        let list: Vec<_> = (0..32)
            .map(|i| json!({"id": i % ids, "bad": {"fails": true}}))
            .collect();
        let input = json!({ "list": list });
        let expr = Expression::compile("$count($distinct(list))").unwrap();
        let source = JsonSource::root(&input, false);
        let result = expr.evaluate_source(&source, &Bindings::new(), &Options::default());
        match code {
            None => assert_eq!(result.unwrap(), Some(json!(32))),
            Some(code) => assert_eq!(result.unwrap_err().code(), code),
        }
    }
    // Below a field all share: the 16th item kept is the first list of two, and no comparison has
    // read its `head`; the next lists of two reach it.
    let item = |i: usize| match i {
        0..15 => json!({"kind": 0, "list": [{"id": i}]}),
        15 => json!({"kind": 0, "list": [{"id": i, "fails": true}, 0]}),
        _ => json!({"kind": 0, "list": [{"id": i}, 0]}),
    };
    let input = json!({"list": (0..32).map(item).collect::<Vec<_>>()});
    let expr = Expression::compile("$count($distinct(list))").unwrap();
    for fields in [false, true] {
        let source = JsonSource::root(&input, fields);
        let result = expr.evaluate_source(&source, &Bindings::new(), &Options::default());
        assert_eq!(result.unwrap_err().code(), "U1004");
    }
    // Returning the items reads them.
    let input = json!({"list": (0..32).map(|i| json!({"id": i, "bad": {"fails": true}})).collect::<Vec<_>>()});
    let expr = Expression::compile("$distinct(list)").unwrap();
    let source = JsonSource::root(&input, false);
    let result = expr.evaluate_source(&source, &Bindings::new(), &Options::default());
    assert_eq!(result.unwrap_err().code(), "U1004");
}

/// A path step reads one field of an object not read yet, when the source can; the object keeps
/// it, and reads its level once when it is needed whole (ADR 0010, amendment).
#[test]
fn a_path_step_reads_one_field() {
    let input = json!({"o": {"a": 1, "b": {"c": 2}, "d": [3]}});
    let reads = |source: &str, fields: bool| {
        READS.with(|reads| reads.set((0, 0)));
        let expr = Expression::compile(source).unwrap();
        let input = JsonSource::root(&input, fields);
        let result = expr.evaluate_source(&input, &Bindings::new(), &Options::default());
        let (levels, fields) = READS.with(|reads| reads.get());
        (result.unwrap(), levels, fields)
    };
    // The input itself is one read; each step reads one field.
    assert_eq!(reads("o.b.c", true), (Some(json!(2)), 1, 3));
    // A source that reads no fields alone reads each level whole.
    assert_eq!(reads("o.b.c", false), (Some(json!(2)), 4, 0));
    // An array or object read alone is kept, and so is it when its object is read whole later;
    // a scalar is read again: `o` is read alone and whole once, `a` twice alone.
    assert_eq!(
        reads("[o.a, o.a, $count($keys(o)), o.a, o.b.c, $keys(o)]", true),
        (Some(json!([1, 1, 3, 1, 2, "a", "b", "d"])), 2, 4)
    );
    // A missing field is looked up each time.
    assert_eq!(reads("[o.x, o.x, o.a]", true), (Some(json!([1])), 1, 4));
    // An object some fields of which were read is returned whole, in its order: `o`, `b` and
    // `d` are read whole.
    assert_eq!(
        reads("o.b.c and o.a ? o : null", true),
        (Some(input["o"].clone()), 4, 4)
    );
}

/// An index into an array not read yet reads the items it picks, when the source tells the
/// array's length and reads one item; the array keeps the arrays and objects among them, and
/// reads its level once when it is needed whole (ADR 0010, amendment).
#[test]
fn an_index_reads_one_item() {
    let input = json!({
        "a": [{"b": 1}, [2, 3], 4, {"c": {"d": 5}}],
        "bad": [1, "fails", {"e": 6}],
        "long": (1..=20).collect::<Vec<_>>(),
        "longer": (0..200).map(|i| json!({"i": i})).collect::<Vec<_>>()
    });
    let reads = |source: &str, fields: bool, members: bool| {
        READS.with(|reads| reads.set((0, 0)));
        let expr = Expression::compile(source).unwrap();
        let input = JsonSource {
            members,
            ..JsonSource::root(&input, fields)
        };
        let result = expr.evaluate_source(&input, &Bindings::new(), &Options::default());
        let (levels, alone) = READS.with(|reads| reads.get());
        (result.map_err(|e| e.code().to_string()), levels, alone)
    };
    for members in [false, true] {
        let reads = |source: &str| reads(source, true, members);
        // The input is one read; `a`, its item and `b` are each read alone.
        assert_eq!(reads("a[0].b"), (Ok(Some(json!(1))), 1, 3));
        assert_eq!(reads("a[-1].c.d"), (Ok(Some(json!(5))), 1, 4));
        assert_eq!(reads("a[2.5]"), (Ok(Some(json!(4))), 1, 2));
        // An item that is an array is returned whole: its level is read for the result.
        assert_eq!(reads("a[1]"), (Ok(Some(json!([2, 3]))), 2, 2));
        // An index out of range reads only the length.
        assert_eq!(reads("a[4]"), (Ok(None), 1, 1));
        assert_eq!(reads("a[-5]"), (Ok(None), 1, 1));
        assert_eq!(reads("$count(a)"), (Ok(Some(json!(4))), 1, 1));
        // A predicate that gives the same indexes for each item reads them alone too.
        assert_eq!(
            reads("a[[3, 0, 3]].*"),
            (Ok(Some(json!([1, {"d": 5}, {"d": 5}]))), 4, 3)
        );
        // So does an index held in a variable.
        assert_eq!(reads("($i := -1; a[$i].c.d)"), (Ok(Some(json!(5))), 1, 4));
        assert_eq!(
            reads("$map([0, 3], function($i) { a[$i].* })"),
            (Ok(Some(json!([1, {"d": 5}]))), 4, 3)
        );
        // `$` is the item tested, and a variable of `#` is bound for each: the level is read whole.
        assert_eq!(reads("a[$ = 4]"), (Ok(Some(json!(4))), 2, 1));
        assert_eq!(reads("a#$i[$i = 2]"), (Ok(Some(json!(4))), 2, 1));
        // Up to 16 items are read alone, or one in ten of a long array, and more with their level;
        // the predicate reads no item.
        let picked = |n: i32| Ok(Some(json!((1..=n).collect::<Vec<_>>())));
        assert_eq!(reads("long[[0..15]]"), (picked(16), 1, 17));
        assert_eq!(reads("long[[0..16]]"), (picked(17), 2, 1));
        // `i` is a scalar, read each time. Items kept are not picked again, and past what is
        // kept, here 20, the level is read.
        let is = |n: i32| Ok(Some(json!((0..n).collect::<Vec<_>>())));
        assert_eq!(reads("longer[[0..19]].i"), (is(20), 1, 1 + 20 + 20));
        assert_eq!(reads("longer[[0..20]].i"), (is(21), 2, 1 + 21));
        assert_eq!(
            reads("[longer[[0..19]].i, longer[[0..19]].i][19]"),
            (Ok(Some(json!(19))), 1, 1 + 20 + 2 * 20)
        );
        assert_eq!(
            reads("[longer[[0..15]].i, longer[[10..30]].i][-1]"),
            (Ok(Some(json!(30))), 2, 1 + 16 + 16 + 21)
        );
        // An index does not know that more will follow: past 16 kept, it reads the level.
        assert_eq!(
            reads("$map([0..16], function($i) { longer[$i].i })[-1]"),
            (Ok(Some(json!(16))), 2, 1 + 16 + 16 + 1)
        );
        // An item read alone is kept, and so is it when the array is read whole later: `a[0]`,
        // `a[3]` and `c` are read alone once, `b` three times, and the array whole once.
        assert_eq!(
            reads("[a[0].b, a[0].b, $count(a), a[0].b, a[3].c.d, a]"),
            (
                Ok(Some(
                    json!([1, 1, 4, 1, 5, {"b": 1}, [2, 3], 4, {"c": {"d": 5}}])
                )),
                6,
                8
            )
        );
        // An item that cannot be read fails with U1004 when it is read, alone or whole.
        assert_eq!(reads("bad[0]"), (Ok(Some(json!(1))), 1, 2));
        assert_eq!(reads("bad[2].e"), (Ok(Some(json!(6))), 1, 3));
        assert_eq!(reads("bad[1]").0, Err("U1004".into()));
        assert_eq!(reads("bad[-2] = 1").0, Err("U1004".into()));
        assert_eq!(reads("bad[$ = 1]").0, Err("U1004".into()));
        assert_eq!(
            reads("bad[0] = 1 and $count(bad.e) = 1").0,
            Err("U1004".into())
        );
    }
    // A source that reads its levels whole only reads them whole.
    assert_eq!(reads("a[0].b", false, false), (Ok(Some(json!(1))), 4, 0));
    assert_eq!(reads("bad[0]", false, false).0, Err("U1004".into()));
    // Lazy JSON reads its items alone too, with an audit or without, and agrees with a document.
    let input = json!({
        "a": [{"b": 1}, [2, 3], 4, {"c": {"d": 5}}],
        "long": (0..200).map(|i| json!({"i": i})).collect::<Vec<_>>()
    });
    let options = Options::default();
    let audit = jlens_core::audit::AuditOptions::full();
    for source in [
        "a[0].b",
        "a[-1].c.d",
        "a[1]",
        "a[4]",
        "a[[3, 0, 3]].*",
        "[a[0].b, a[0].b, $count(a), a[3].c.d, a]",
        "a[0] ~> |b|{'x': 1}|",
        "$map([0..3], function($i) { a[$i] })",
        "($i := [3, 0]; a[$i])",
        "a#$i[$i = 1]",
        "long[[0..19]].i",
        "long[[0..20]].i",
        "[long[[5..24]], long[[0..30]], $count(long), long[7], long]",
        "long[[0..19]] ~> |$|{'x': 1}|",
    ] {
        let expr = Expression::compile(source).unwrap();
        let document = expr.evaluate_document(&Document::new(&input), &Bindings::new(), &options);
        let lazy = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
        let (audited, _) = expr.evaluate_audited(Some(&input), &Bindings::new(), &options, &audit);
        assert_eq!(lazy.unwrap(), *document.as_ref().unwrap(), "{source}");
        assert_eq!(audited.unwrap(), document.unwrap(), "{source}");
    }
}

/// Patterns that backtrack exponentially on a run of a's that ends in a character they cannot
/// match, as in ADR 0009.
fn catastrophic_regex() -> impl Strategy<Value = String> {
    let body = prop::sample::select(&["a+", "a|a", "aa|a", "a|aa", "a?a", "(a+)+", "a+a+"][..]);
    let outer = prop::sample::select(&["+", "*"][..]);
    let flags = prop::sample::select(&["", "i", "m", "u", "v", "iv"][..]);
    let call = prop::sample::select(
        &[
            "$contains($s, R)",
            "$match($s, R)",
            "$replace($s, R, 'x')",
            "$split($s, R)",
            "R($s)",
        ][..],
    );
    (body, outer, flags, call, 30usize..45).prop_map(|(body, outer, flags, call, n)| {
        let regex = format!("/^({body}){outer}$/{flags}");
        format!(
            "($s := '{}!'; {})",
            "a".repeat(n),
            call.replace('R', &regex)
        )
    })
}

#[test]
fn catastrophic_regexes_stop_within_the_timeout() {
    // Each case runs until its timeout, so the number of cases is fixed. The `proptest!` macro
    // would let `PROPTEST_CASES` raise it, and 100,000 cases would wait more than half an hour
    // to repeat the few thousand patterns the strategy can generate.
    let config = ProptestConfig {
        cases: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let result =
        proptest::test_runner::TestRunner::new(config).run(&catastrophic_regex(), |source| {
            let expr = Expression::compile(&source).unwrap();
            let options = Options::new().timeout(Duration::from_millis(20));
            let started = Instant::now();
            let result = expr.evaluate_with(None, &Bindings::new(), &options);
            let code = result.err().map(|e| e.code().to_string());
            prop_assert_eq!(code.as_deref(), Some("D1012"), "{}", source);
            prop_assert!(
                started.elapsed() < Duration::from_secs(2),
                "{:?}",
                started.elapsed()
            );
            Ok(())
        });
    if let Err(e) = result {
        panic!("{e}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// A regular expression whose compilation takes steps gives the same result, or the same
    /// error at the same step, to the evaluation that compiles it and to the next, with and
    /// without a tracer, wherever the budget ends; and none of them keeps what a limit stopped
    /// (0.40 #64).
    #[test]
    fn compiling_a_regex_stops_at_the_same_step_each_time(
        pieces in prop::collection::vec(
            (
                prop::sample::select(&[
                    "a", "é", ".", "k|", r"\d", r"\W", "[a-z]", "[^k]", "(b)", "(?:a.)", r"\p{L}",
                    r"\P{Lu}", r"[\p{C}x]", r"[^\p{L}\d]", "(?=a)", "(?<=[k])", "x{3}", r"[\w]*",
                    r"[\p{L}--a]", r"\p{Emoji_Keycap_Sequence}", "+", "[b-a]", r"\p{X}", r"\1",
                ][..]),
                prop::sample::select(&[1usize, 2, 30, 400][..]),
            ),
            1..6,
        ),
        flags in prop::sample::select(&["", "i", "u", "iu", "v", "iv"][..]),
        source in prop::sample::select(&[
            "$contains('ak', RE)", "$match('ak é', RE)", "RE('ak')", "[1..3].$contains('ak', RE)",
            "$eval($text)",
        ][..]),
        at in prop::sample::select(&[0u64, 1, 25, 50, 75, 99, 100][..]),
    ) {
        // Matching takes time in the cube of the loops, and no limit stops the first evaluations:
        // 800 of them took 13 s in each (0.41 #12).
        let most = |piece: &str| if piece.ends_with('*') { 30 } else { usize::MAX };
        let pieces = pieces.iter().map(|&(piece, times)| piece.repeat(times.min(most(piece))));
        let pattern: String = pieces.collect();
        let literal = format!("/{pattern}/{flags}");
        let bindings = Bindings::new().var("text", json!(format!("$contains('ak', {literal})")));
        let source = source.replace("RE", &literal);
        let compile = || Expression::compile(&source).unwrap();
        let audit_options = AuditOptions::decisions();
        let audited = |expr: &Expression, options: &Options| {
            expr.evaluate_audited(None, &bindings, options, &audit_options)
        };
        let expr = compile();
        let free = expr.evaluate_with(None, &bindings, &Options::new());
        let (whole, audit) = audited(&compile(), &Options::new());
        prop_assert_eq!(format!("{free:?}"), format!("{whole:?}"));
        let steps = audit.header.steps;
        let (_, again) = audited(&expr, &Options::new());
        prop_assert_eq!(again.header.steps, steps);

        // A budget that ends as the pattern compiles, more often than not.
        let budget = steps * at / 100;
        let limited = Options::new().max_steps(budget);
        let first = compile();
        let outcomes = [
            first.evaluate_with(None, &bindings, &limited),
            first.evaluate_with(None, &bindings, &limited),
            expr.evaluate_with(None, &bindings, &limited),
            audited(&compile(), &limited).0,
            audited(&expr, &limited).0,
        ]
        .map(|outcome| limited_outcome(&outcome));
        prop_assert_eq!(&outcomes, &[(); 5].map(|()| outcomes[0].clone()));
        let after = first.evaluate_with(None, &bindings, &Options::new());
        prop_assert_eq!(format!("{after:?}"), format!("{free:?}"));
    }
}

/// Inputs that made the fuzz targets (`fuzz/`) panic, with what they give now: a result, or an
/// error code.
/// Inputs on which the fuzz targets that parse overflowed their 1 MB stack.
#[test]
fn fuzz_parse_crashes_stay_fixed() {
    let sources = [
        // Recovery wrapped every unclosed level in an error node that cloned the levels inside.
        "(".repeat(600),
        "[".repeat(600),
        format!("{}1;", "$f(".repeat(600)),
        // Chains of operators built trees deeper than the nesting limit.
        format!("1{}", "+1".repeat(10_000)),
    ];
    // A lambda whose body is a long chain of conditions, processed with little stack left:
    // marking its tail calls recursed without growing the stack.
    let valid = [format!(
        "{}function(){{ {}1 }}{}",
        "(".repeat(175),
        "1 ? 1 : ".repeat(405),
        ")".repeat(175)
    )];
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            for source in &sources {
                let ast = jlens_core::parse_recover(source);
                assert!(ast.has_errors(), "{}", &source[..20]);
                let _ = jlens_core::parse(source);
            }
            for source in &valid {
                assert!(jlens_core::parse(source).is_ok(), "{}", &source[..20]);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A number that is not finite, written as the input by a source that does not follow JSON.
struct Infinite(f64);

impl<'a> Source<'a> for Infinite {
    fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        sink.number(self.0);
        Ok(())
    }
}

#[test]
fn infinite_input_ends() {
    let cases: &[(f64, &str, Result<serde_json::Value, &str>)] = &[
        // Letters and words for infinity looped forever.
        (f64::INFINITY, "$formatInteger($, 'w')", Ok(json!(""))),
        (f64::INFINITY, "$formatInteger($, 'a')", Ok(json!(""))),
        // An exponent picture scaled an infinite mantissa forever. Infinity is written as the
        // `infinity` property between the prefix and the suffix (XPath F&O 3.1 §4.7.5).
        (
            f64::INFINITY,
            "$formatNumber($, '0e0')",
            Ok(json!("Infinity")),
        ),
        (
            f64::NEG_INFINITY,
            "$formatNumber($, '0.0e0')",
            Ok(json!("-Infinity")),
        ),
        (f64::INFINITY, "$ + 1", Err("D1001")),
    ];
    for (input, source, expected) in cases {
        let result = Expression::compile(source).unwrap().evaluate_source(
            &Infinite(*input),
            &Bindings::new(),
            &Options::new(),
        );
        let got = match &result {
            Ok(v) => Ok(v.clone().unwrap_or(serde_json::Value::Null)),
            Err(e) => Err(e.code()),
        };
        assert_eq!(&got, expected, "{source}");
    }
}

#[test]
fn nested_fallbacks_stay_linear() {
    // `?:` and `??` used to copy their left side into a condition, doubling the tree at each
    // level: 22 levels made 29 million nodes.
    for op in ["?:", "??"] {
        let source = format!("{}a{}", "(".repeat(200), format!(" {op} 1)").repeat(200));
        let compiled = Expression::compile(&source).unwrap();
        let mut nodes = 0;
        compiled.ast().root.walk(&mut |_| nodes += 1);
        assert!(nodes < 1_000, "{op}: {nodes} nodes");
        let result = compiled.evaluate(Some(&json!({"a": 2})), &Bindings::new());
        assert_eq!(result.unwrap(), Some(json!(2)));
    }
}

/// Pieces of date/time and integer pictures: markers of every kind, widths (also negative ones
/// and ones past the limit of 100), separators and literals.
const PICTURE_PARTS: &[&str] = &[
    "[Y]", "[Y0001]", "[Y,2]", "[Y,1--2]", "[YI]", "[Yw]", "[M01]", "[MNn]", "[MN,3-3]", "[MI]",
    "[D1o]", "[Dw]", "[d001]", "[FNn]", "[F1]", "[H01]", "[h#1]", "[m01]", "[s01]", "[f001]",
    "[f1]", "[f#]", "[f,2-2]", "[P]", "[PN]", "[Z]", "[Z01]", "[Z0101]", "[Z01x01]", "[z]", "[Zt]",
    "[X0001]", "[W01]", "[Y,101]", "[Y١]", "-", ":", " ", ".", "x", "T", "[[", "]]", "[", "]", "#",
    "0", ",", "i", "w", "a", "١",
];

/// Pieces of timestamps and numbers that those pictures read.
const TIMESTAMP_PARTS: &[&str] = &[
    "1", "12", "2018", "0101", "-", "+", "+05:30", "-0330", ":", " ", ".", "x", "T", "GMT", "one",
    "twenty", " and ", "thousand", "MMX", "xi", "April", "APRIL", "Mon", "pm", "AM", "1st", "th",
    "١٢", "1.234", "[", "]",
];

fn pieces(parts: &'static [&'static str], max: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(parts), 0..max).prop_map(|p| p.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// A picture of any shape, against any timestamp, gives a value or a coded error, and
    /// `$toMillis` ends without a timeout, as it matches in time linear in the timestamp's length
    /// times the picture's parts (jsonata-js#869).
    #[test]
    fn date_pictures_end_with_a_value_or_an_error(
        picture in pieces(PICTURE_PARTS, 12),
        timestamp in pieces(TIMESTAMP_PARTS, 12),
        repeat in 1usize..300,
    ) {
        let bindings = Bindings::new()
            .var("p", json!(picture))
            .var("t", json!(timestamp))
            .var("long", json!(timestamp.repeat(repeat)))
            .var("lp", json!(picture.repeat(repeat)));
        let options = Options::new().timeout(Duration::from_secs(10));
        for source in [
            "$toMillis($t, $p)",
            "$toMillis($long, $p)",
            "$toMillis($long, $lp)",
            "$fromMillis(1544450400000, $p)",
            "$fromMillis(1544450400000, $p, '-0330')",
            "$parseInteger($t, $p)",
            "$formatInteger(12345678, $p)",
        ] {
            let result = Expression::compile(source)
                .unwrap()
                .evaluate_with(None, &bindings, &options);
            if let Err(e) = result {
                prop_assert!(e.code() != "U1003" && e.code() != "D1012", "{source}: {e} ({picture:?}, {timestamp:?})");
            }
        }
    }
}

/// Pieces of `$formatNumber`'s pictures, and strings for its options: some share a character
/// with the digits or with each other.
const NUMBER_PARTS: &[&str] = &[
    "0", "0", "00", "#", "#", "#,##0", "0,", "#,", "0,00,0", ".", ".0", ".0,0", "e0", "e", ";",
    "%", "‰", "x", "é", "-", "(", "1", "0", "\u{FFFD}",
];
const OPTION_PARTS: &[&str] = &[
    "0", "0", ".", ",", "#", "%", "x", "é", "ab", "\u{D7FF}", "\u{7FB}",
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    /// A picture gives under a size limit the text it gives without one, or `U1001` when the
    /// text is longer than the limit: what is checked before the text is written is no more
    /// than what is written (0.40 #54). One that fails without a limit fails with its own code,
    /// or with `U1001` for the parts before.
    #[test]
    fn a_picture_fails_a_limit_only_when_its_text_passes_it(
        date in pieces(PICTURE_PARTS, 8),
        number in pieces(NUMBER_PARTS, 8),
        options in prop::collection::vec(
            (
                prop::sample::select(&[
                    "decimal-separator", "grouping-separator", "exponent-separator", "zero-digit",
                    "digit", "minus-sign", "infinity", "percent",
                ][..]),
                pieces(OPTION_PARTS, 3),
            ),
            0..3,
        ),
        value in prop_oneof![
            Just(0.0), Just(1e308), Just(-1e308), Just(5e-324), -1e7..1e7, -2.0..2.0,
        ],
        limit in 0usize..30,
    ) {
        let options: serde_json::Map<_, _> =
            options.into_iter().map(|(k, v)| (k.to_owned(), json!(v))).collect();
        let bindings = Bindings::new()
            .var("d", json!(date))
            .var("n", json!(number))
            .var("o", json!(options))
            .var("v", json!(value));
        for source in [
            "$formatNumber($v, $n, $o)",
            "$formatInteger($v, $d)",
            "$formatInteger($v, $n)",
            "$fromMillis(1544450400120, $d)",
            "$fromMillis(1544450400000, $d, '-0330')",
        ] {
            let expr = Expression::compile(source).unwrap();
            let under = |options: &Options| {
                let result = expr.evaluate_with(None, &bindings, options);
                result.map_err(|e| e.code().to_owned())
            };
            let whole = under(&Options::new());
            let limited = under(&Options::new().max_string_length(limit));
            let passes = match &whole {
                Ok(text) => text.as_ref().and_then(|t| t.as_str()).unwrap().len() > limit,
                Err(_) => limited.as_ref().is_err_and(|code| code == "U1001"),
            };
            let want = if passes { Err("U1001".to_owned()) } else { whole };
            prop_assert_eq!(limited, want, "{} {:?} {:?}", source, date, number);
        }
    }

    /// `$clone(?)` of a text is the value the text writes, within a limit on the items of an
    /// array when none of its arrays has more, and in an audit as outside one (0.40 #54).
    #[test]
    fn a_text_cloned_is_the_value_it_writes(value in json_value(), limit in 1usize..5) {
        fn longest(value: &serde_json::Value) -> usize {
            match value {
                serde_json::Value::Array(items) => {
                    items.iter().map(longest).max().unwrap_or(0).max(items.len())
                }
                serde_json::Value::Object(fields) => {
                    fields.values().map(longest).max().unwrap_or(0)
                }
                _ => 0,
            }
        }
        let expr = Expression::compile("{'v': $clone(?)($)}").unwrap();
        let text = json!(value.to_string());
        let bindings = Bindings::new();
        let options = Options::new().max_array_length(limit);
        let plain = expr.evaluate_with(Some(&text), &bindings, &options);
        let (audited, _) =
            expr.evaluate_audited(Some(&text), &bindings, &options, &AuditOptions::full());
        for result in [plain, audited] {
            match result {
                Ok(got) => {
                    prop_assert!(longest(&value) <= limit);
                    let want = js_text(&json!({"v": value}));
                    prop_assert_eq!(js_text(&got.unwrap()), want);
                }
                Err(e) => {
                    prop_assert_eq!(e.code(), "U1001");
                    prop_assert!(longest(&value) > limit);
                }
            }
        }
    }
}

/// The text of a value, its numbers as JavaScript writes them: `1.0` and `1` are one.
fn js_text(value: &serde_json::Value) -> String {
    jlens_core::format_json(value, false)
}

#[test]
fn fuzz_crashes_stay_fixed() {
    let cases: &[(&str, Result<serde_json::Value, &str>)] = &[
        // A picture marker that starts with a comma: an unknown component.
        ("$fromMillis(0, '[,2]')", Err("D3132")),
        ("$fromMillis(0, '[,DWwo]')", Err("D3132")),
        ("$fromMillis(0, '[,,]')", Err("D3132")),
        ("$toMillis('1', '[,]')", Err("D3133")),
        // Characters outside the picture's digit family are left as they are, for `parseInt` to
        // read or stop at, as jsonata-js does since 2.3.0, pull request #869 (2.2.2 throws a
        // `RangeError`): a full-width minus is no sign, and ASCII digits are read.
        ("$parseInteger('１２ [1]３４０', 'map###０')", Ok(json!(12))),
        ("$parseInteger('－１２x', '０')", Ok(json!(null))),
        ("$parseInteger('12', '##０')", Ok(json!(12))),
        // A name presentation for fractional seconds.
        (
            "$fromMillis(1533038400000, 'Week: [w]xNo[ f n]')",
            Err("D3133"),
        ),
        // Rounding a huge number to many decimals overflowed.
        (
            "$formatNumber(1e300, '##4.11111111111111111101')",
            Ok(json!(format!("1{}.{}", "0".repeat(300), "0".repeat(20)))),
        ),
        ("$round(1e300, 20)", Ok(json!(1e300))),
        // Width modifiers above 100 (D3142, as in jsonata-js 2.3.0, pull request #869).
        ("$fromMillis(0, '[Y,5555555555555555555553]')", Err("D3142")),
        (
            "$fromMillis(0, '[D0,66666666666666666666666666661]')",
            Err("D3142"),
        ),
        ("$fromMillis(0, '[Y01,99999999999999999999]')", Err("D3142")),
        ("$fromMillis(0, '[Y,3-4]')", Ok(json!("1970"))),
        // A year with dozens of digits overflowed the calendar arithmetic.
        (
            "$toMillis('444444444444444444440008-10-21', '[Y0000]-[M01]-[D01]')",
            Ok(json!(null)),
        ),
        (
            "$toMillis('275760-09-13', '[Y0001]-[M01]-[D01]')",
            Ok(json!(8_640_000_000_000_000_u64)),
        ),
        (
            "$toMillis('275760-09-14', '[Y0001]-[M01]-[D01]')",
            Ok(json!(null)),
        ),
        // A long width with a separator took quadratic time; it is now above the limit.
        ("$length($fromMillis(0, '[DU0,1020449:]'))", Err("D3142")),
        (
            "$toMillis('197001', '[Y,99999999999999999999][M01]')",
            Err("D3142"),
        ),
        // A width that is no positive number matches nothing, where NaN leaked.
        (
            "$exists($toMillis('201801', '[Y,1--2][M01]'))",
            Ok(json!(false)),
        ),
        // A date beyond JavaScript's range (±8.64e15 ms after the offset) fails. Its fields used
        // to be NaN in part, and words for them recursed forever.
        ("$fromMillis(1e17, '[dw]|[dI]|[d]')", Err("D1001")),
        ("$fromMillis(1e17, '[Y0001]')", Err("D1001")),
        ("$fromMillis(-1e300)", Err("D1001")),
        ("$fromMillis(0, '[dwo]', '10010200101041')", Err("D1001")),
        ("$fromMillis(8.64e15 + 1)", Err("D1001")),
        ("$fromMillis(8.64e15, '[Y]', '+0100')", Err("D1001")),
        ("$fromMillis(8.64e15, '[Y]', '-0100')", Ok(json!("275760"))),
        // So does NaN, which `$toMillis` gives for a date that does not exist. It used to be
        // written as the epoch.
        ("$toMillis('2024-13-01')", Ok(json!(null))),
        // A day without a month, which the pattern takes and `Date.parse` refuses. It was read
        // as a day of January.
        ("$toMillis('2020-25')", Ok(json!(null))),
        ("$toMillis('2020-25T10:00:00Z')", Ok(json!(null))),
        ("$fromMillis($toMillis('2024-13-01'))", Err("D1001")),
        (
            "$fromMillis($toMillis('2024-13-01'), '[H01]', '+0100')",
            Err("D1001"),
        ),
        ("$fromMillis(0 / 0, '[Y]')", Err("D1001")),
        ("$fromMillis(0 / 0, '[Y]', 'two')", Err("D3150")),
        // Within the range every component is exact, also where the day of the year or the week
        // counts from a date beyond it (jsonata-js: "-271821 NaN NaN NaN").
        (
            "$fromMillis(-8.64e15, '[Y] [d] [W] [X] [w] [x]')",
            Ok(json!("-271821 110 16 -271821 4 4")),
        ),
        (
            "$fromMillis(8.64e15, '[Y] [d] [W] [X]')",
            Ok(json!("275760 257 37 275760")),
        ),
        // A timezone that is not a number fails (jsonata-js writes every component as "NaN"); one
        // that starts with a number is read as far as its digits go, as JavaScript's parseInt.
        ("$fromMillis(0, undefined, 'two')", Err("D3150")),
        ("$fromMillis(0, '[Y] [H]:[m] [Z]', '')", Err("D3150")),
        ("$fromMillis(0, '[Y] [H]:[m] [Z]', '+')", Err("D3150")),
        ("$now('[Y]', 'abc')", Err("D3150")),
        (
            "$fromMillis(0, '[H]:[m] [Z]', ' +0530x')",
            Ok(json!("5:30 +05:30")),
        ),
        // A date that the offset moves beyond the range is not a date (jsonata-js returns it).
        (
            "$toMillis('275760-09-13T00:00-0100', '[Y]-[M]-[D]T[H]:[m][Z0000]')",
            Ok(json!(null)),
        ),
        // A number that overflows fails where it overflows, so no expression gives infinity to
        // a function; `infinite_input_ends` passes it from a source.
        ("$formatInteger(1e308 * 10, 'w')", Err("D1001")),
        ("$formatNumber(-1 / 0, '0e0')", Err("D1001")),
        ("$sum([1e308, 1e308])", Err("D1001")),
        ("$average([1e308, 1e308])", Ok(json!(1e308))),
        ("$round(1.7e308, -308)", Err("D1001")),
    ];
    for (source, expected) in cases {
        let result = Expression::compile(source).unwrap().evaluate_with(
            None,
            &Bindings::new(),
            &Options::new(),
        );
        let got = match &result {
            Ok(v) => Ok(v.clone().unwrap_or(serde_json::Value::Null)),
            Err(e) => Err(e.code()),
        };
        assert_eq!(&got, expected, "{source}");
    }
}

/// Builds `serde_json` values, as `evaluate` returns them, counting the values it builds.
struct Rebuilt;

thread_local! {
    static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Rebuilt {
    fn built<T>(value: T) -> T {
        BUILT.with(|built| built.set(built.get() + 1));
        value
    }
}

impl Builder for Rebuilt {
    type Value = serde_json::Value;
    type Array = Vec<serde_json::Value>;
    type Object = serde_json::Map<String, serde_json::Value>;

    fn null(&mut self) -> serde_json::Value {
        Rebuilt::built(serde_json::Value::Null)
    }
    fn bool(&mut self, value: bool) -> serde_json::Value {
        Rebuilt::built(value.into())
    }
    fn number(&mut self, value: f64) -> serde_json::Value {
        assert!(value.is_finite());
        Rebuilt::built(if value.fract() == 0.0 && value.abs() < 2f64.powi(53) {
            (value as i64).into()
        } else {
            value.into()
        })
    }
    fn string(&mut self, value: &str) -> serde_json::Value {
        Rebuilt::built(value.into())
    }
    fn array(&mut self, len: usize) -> Vec<serde_json::Value> {
        Vec::with_capacity(len)
    }
    fn push(&mut self, array: &mut Vec<serde_json::Value>, item: serde_json::Value) {
        array.push(item);
    }
    fn end_array(&mut self, array: Vec<serde_json::Value>) -> serde_json::Value {
        Rebuilt::built(array.into())
    }
    fn object(&mut self, len: usize) -> serde_json::Map<String, serde_json::Value> {
        serde_json::Map::with_capacity(len)
    }
    fn insert(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        value: serde_json::Value,
    ) {
        assert!(object.insert(key.into(), value).is_none(), "{key} twice");
    }
    fn end_object(
        &mut self,
        object: serde_json::Map<String, serde_json::Value>,
    ) -> serde_json::Value {
        Rebuilt::built(object.into())
    }
}

/// JSON read one level at a time, every array and object a member of the one `Tree` of the
/// evaluation, known by its index, as the Java package reads its objects.
struct Tree<'j> {
    nodes: std::cell::RefCell<Vec<&'j serde_json::Value>>,
    this: std::rc::Weak<Tree<'j>>,
}

/// The input of a [`Tree`]: its root, the only value of its level.
struct TreeRoot<'j>(Rc<Tree<'j>>);

impl<'j> Tree<'j> {
    fn new(root: &'j serde_json::Value) -> Rc<Tree<'j>> {
        Rc::new_cyclic(|this| Tree {
            nodes: std::cell::RefCell::new(vec![root]),
            this: this.clone(),
        })
    }

    fn write(&self, sink: &mut Sink<'_, 'j>, json: &'j serde_json::Value) {
        let this = self.this.upgrade().expect("a live tree");
        let member = |sink: &mut Sink<'_, 'j>, array: bool| {
            let mut nodes = self.nodes.borrow_mut();
            nodes.push(json);
            let index = nodes.len() as u32 - 1;
            match array {
                true => sink.array_of(&this, index),
                false => sink.object_of(&this, index),
            }
        };
        match json {
            serde_json::Value::Null => sink.null(),
            serde_json::Value::Bool(b) => sink.bool(*b),
            serde_json::Value::Number(n) => sink.number(n.as_f64().unwrap_or(f64::NAN)),
            serde_json::Value::String(s) => sink.string(s),
            serde_json::Value::Array(_) => member(sink, true),
            serde_json::Value::Object(_) => member(sink, false),
        }
    }
}

impl<'j> Source<'j> for TreeRoot<'j> {
    fn read(&self, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        let root = self.0.nodes.borrow()[0];
        self.0.write(sink, root);
        Ok(())
    }
}

impl<'j> Sources<'j> for Tree<'j> {
    fn read(&self, index: u32, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        let node = self.nodes.borrow()[index as usize];
        match node {
            serde_json::Value::Array(items) => items.iter().for_each(|item| self.write(sink, item)),
            serde_json::Value::Object(fields) => fields.iter().for_each(|(key, value)| {
                sink.key(key);
                self.write(sink, value);
            }),
            _ => {}
        }
        Ok(())
    }

    fn read_field(&self, index: u32, key: &str, sink: &mut Sink<'_, 'j>) -> Result<bool, String> {
        let node = self.nodes.borrow()[index as usize];
        if let Some(value) = node.get(key) {
            self.write(sink, value);
        }
        Ok(true)
    }

    fn length(&self, index: u32) -> Option<usize> {
        self.nodes.borrow()[index as usize].as_array().map(Vec::len)
    }

    fn read_item(&self, index: u32, item: usize, sink: &mut Sink<'_, 'j>) -> Result<bool, String> {
        let node = self.nodes.borrow()[index as usize];
        if let Some(value) = node.get(item) {
            self.write(sink, value);
        }
        Ok(true)
    }
}

/// Builds as [`Rebuilt`] does, but for the arrays and objects of its [`Tree`] left unchanged,
/// which it returns whole, as the Java package returns its input's own objects.
struct Whole<'t, 'j>(&'t Rc<Tree<'j>>);

impl Builder for Whole<'_, '_> {
    type Value = serde_json::Value;
    type Array = Vec<serde_json::Value>;
    type Object = serde_json::Map<String, serde_json::Value>;

    fn null(&mut self) -> serde_json::Value {
        Rebuilt.null()
    }
    fn bool(&mut self, value: bool) -> serde_json::Value {
        Rebuilt.bool(value)
    }
    fn number(&mut self, value: f64) -> serde_json::Value {
        Rebuilt.number(value)
    }
    fn string(&mut self, value: &str) -> serde_json::Value {
        Rebuilt.string(value)
    }
    fn array(&mut self, len: usize) -> Vec<serde_json::Value> {
        Rebuilt.array(len)
    }
    fn push(&mut self, array: &mut Vec<serde_json::Value>, item: serde_json::Value) {
        Rebuilt.push(array, item);
    }
    fn end_array(&mut self, array: Vec<serde_json::Value>) -> serde_json::Value {
        Rebuilt.end_array(array)
    }
    fn object(&mut self, len: usize) -> serde_json::Map<String, serde_json::Value> {
        Rebuilt.object(len)
    }
    fn insert(
        &mut self,
        object: &mut serde_json::Map<String, serde_json::Value>,
        key: &str,
        value: serde_json::Value,
    ) {
        Rebuilt.insert(object, key, value);
    }
    fn end_object(
        &mut self,
        object: serde_json::Map<String, serde_json::Value>,
    ) -> serde_json::Value {
        Rebuilt.end_object(object)
    }
    fn input(&mut self, member: Member) -> Option<serde_json::Value> {
        let nodes = self.0.nodes.borrow();
        member
            .of(self.0)
            .then(|| nodes[member.index() as usize].clone())
    }
}

/// A builder that returns its input's arrays and objects whole is given each one the
/// evaluation leaves unchanged, read or not, and none it built; it skips the size limit, since
/// nothing is built (ADR 0021, 0.25 #6).
#[test]
fn a_builder_returns_the_input_whole() {
    let input = input();
    let write = |source: &str, options: &Options| {
        let expr = Expression::compile(source).unwrap();
        let tree = Tree::new(&input);
        BUILT.with(|built| built.set(0));
        let result =
            expr.evaluate_source_to(&TreeRoot(tree.clone()), &Bindings::new(), options, |out| {
                out.write(&mut Whole(&tree))
            });
        (result.unwrap(), BUILT.with(|built| built.get()))
    };
    let small = Options::new().max_result_size(10);
    assert_eq!(write("$", &small), (Some(input.clone()), 0));
    assert_eq!(write("o.p", &small), (Some(input["o"]["p"].clone()), 0));
    assert_eq!(write("items[0]", &small).1, 0);
    // An array of the input's objects is built, its objects are not.
    assert_eq!(
        write("items[$type(price) = 'number']", &Options::new()).1,
        1
    );
    // A sequence of one is unwrapped: the object itself.
    assert_eq!(
        write("items[a = 'p']", &small),
        (Some(input["items"][0].clone()), 0)
    );
    // A copy is built.
    let (result, built) = write("o ~> |p|{'r': 1}|", &Options::new());
    assert_eq!(result, Some(json!({"p": {"q": [1], "r": 1}})));
    assert!(built > 1, "{built}");
}

/// A builder stops at the size and nesting limits of a result, writing reads what the evaluation
/// left unread, and the closure that writes is called only on success (ADR 0017).
#[test]
fn a_builder_stops_at_the_limits() {
    let write = |source: &str, options: &Options| {
        BUILT.with(|built| built.set(0));
        let expr = Expression::compile(source).unwrap();
        let document = Document::new(&json!({"a": [1, 2, 3]}));
        let result = expr.evaluate_document_to(&document, &Bindings::new(), options, |out| {
            out.write(&mut Rebuilt)
        });
        (result, BUILT.with(|built| built.get()))
    };
    let small = Options::new().max_result_size(10);
    assert_eq!(write("a", &small), (Ok(Some(json!([1, 2, 3]))), 4));
    // Writing stops at the limit: a few values of the thousand.
    let (result, built) = write("[1..1000]", &small);
    assert_eq!(result.unwrap_err().code(), "U1001");
    assert!(built < 10, "{built}");
    let build = "$build := function($n, $acc) { $n = 0 ? $acc : $build($n - 1, {'a': $acc}) }";
    let (result, built) = write(&format!("({build}; $build(1000, 1))"), &Options::new());
    assert_eq!((result.is_ok(), built), (true, 1001));
    let (result, _) = write(&format!("({build}; $build(1001, 1))"), &Options::new());
    assert_eq!(result.unwrap_err().code(), "U1001");
    // Undefined.
    assert_eq!(write("b", &Options::new()), (Ok(None), 0));

    // Deep input read from a source.
    let expr = Expression::compile("$").unwrap();
    let deep = Nested(100_000);
    let result = expr.evaluate_source_to(&deep, &Bindings::new(), &Options::new(), |out| {
        out.write(&mut Rebuilt)
    });
    assert_eq!(result.unwrap_err().code(), "U1001");

    // A level read only when the result is written, and that fails.
    let input = json!({"bad": {"fails": true}, "ok": 1});
    let mut called = false;
    let expr = Expression::compile("bad").unwrap();
    let source = JsonSource::root(&input, false);
    let result = expr.evaluate_source_to(&source, &Bindings::new(), &Options::new(), |out| {
        called = true;
        out.write(&mut Rebuilt)
    });
    assert_eq!(result.unwrap_err().code(), "U1004");
    assert!(called);
    // An evaluation that fails does not call the closure.
    let mut called = false;
    let expr = Expression::compile("$error('no')").unwrap();
    let result = expr.evaluate_source_to(&source, &Bindings::new(), &Options::new(), |out| {
        called = true;
        out.write(&mut Rebuilt)
    });
    assert_eq!(result.unwrap_err().code(), "D3137");
    assert!(!called);
    // What the closure returns is returned.
    let expr = Expression::compile("ok").unwrap();
    let result = expr.evaluate_source_to(&source, &Bindings::new(), &Options::new(), |_| Ok(7));
    assert_eq!(result.unwrap(), 7);
}

/// Arrays nested `.0` levels deep around a number, read one level at a time.
struct Nested(usize);

impl<'a> Source<'a> for Nested {
    fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        match self.0 {
            0 => sink.number(1.0),
            n => sink.array(Nested(n - 1)),
        }
        Ok(())
    }
}

/// Values nested 100,000 levels deep (5,000 where that is enough), read from a source or built
/// by a tail-recursive function, give a result or fail with `U1001` beyond the nesting limit:
/// nothing overflows the stack, dropping them included.
#[test]
fn deep_values_fail_cleanly() {
    let run = || {
        let bindings = Bindings::new()
            .function("arg", HostFunction::new(1, |args, _| Ok(args[0].clone())))
            .function("input", HostFunction::new(0, |_, call| Ok(call.input())));
        let from_source = [
            ("$", Err("U1001")),
            ("$[0]", Err("U1001")),
            ("$string($)", Err("U1001")),
            ("$clone($)", Err("U1001")),
            ("[$, $] ~> $distinct", Err("U1001")),
            (
                "$count($distinct($map([1..40], function($i){ [$i, $] })))",
                Ok(json!(40)),
            ),
            ("$arg($)", Err("U1001")),
            ("$.$input()", Err("U1001")),
            ("$count(**)", Err("U1001")),
            ("$count($)", Ok(json!(1))),
            ("$ = $", Ok(json!(true))),
            ("$boolean($)", Ok(json!(true))),
            ("$count($keys($))", Ok(json!(0))),
            ("$spread($)", Ok(json!([1]))),
            ("*", Ok(json!([1]))),
            // Undefined.
            ("$.a", Ok(json!(null))),
        ];
        let deep = Nested(100_000);
        for (source, expected) in from_source {
            let expr = Expression::compile(source).unwrap();
            let result = expr.evaluate_source(&deep, &bindings, &Options::new());
            let got = result.map(|v| v.unwrap_or_default());
            match expected {
                Ok(value) => assert_eq!(got.unwrap(), value, "{source}"),
                Err(code) => assert_eq!(got.unwrap_err().code(), code, "{source}"),
            }
        }
        let build = "$build := function($n, $acc) { $n = 0 ? $acc : $build($n - 1, {'a': $acc}) }";
        let built = [
            ("$build(100000, 1)", Err("U1001")),
            ("$string($build(5000, 1))", Err("U1001")),
            ("$clone($build(5000, 1))", Err("U1001")),
            ("$build(5000, 1) = $build(5000, 1)", Err("U1001")),
            ("$count([$build(100000, 1)])", Ok(json!(1))),
            ("$count($build(5000, 1).**)", Err("U1001")),
            // Up to the limit, the value is whole.
            ("$build(1000, 1) = $build(1000, 1)", Ok(json!(true))),
            ("$build(1001, 1) = $build(1001, 1)", Err("U1001")),
            ("$length($string($build(1000, 1)))", Ok(json!(1000 * 6 + 1))),
            // Until 0.26, a copy deeper than 128 levels failed with D3141.
            (
                "$string($clone($build(1000, 1))) = $string($build(1000, 1))",
                Ok(json!(true)),
            ),
            ("($build(1000, 1) ~> |$|{'b': 2}|).b", Ok(json!(2))),
        ];
        for (source, expected) in built {
            let source = format!("({build}; {source})");
            let expr = Expression::compile(&source).unwrap();
            let result = expr.evaluate(None, &Bindings::new());
            match expected {
                Ok(value) => assert_eq!(result.unwrap(), Some(value), "{source}"),
                Err(code) => assert_eq!(result.unwrap_err().code(), code, "{source}"),
            }
        }
        // An audit keeps the values it captures within the limit, whatever depth it asks for.
        let expr = Expression::compile(&format!("({build}; $build(1100, 1))")).unwrap();
        let mut audit = jlens_core::audit::AuditOptions::default();
        audit.limits.max_depth = usize::MAX;
        let (result, tree) = expr.evaluate_audited(None, &Bindings::new(), &Options::new(), &audit);
        assert_eq!(result.unwrap_err().code(), "U1001");
        drop(tree);
        // Up to the limit, a source's value is returned whole.
        let expr = Expression::compile("$").unwrap();
        let options = Options::new();
        let result = expr.evaluate_source(&Nested(1_000), &Bindings::new(), &options);
        assert!(result.unwrap().is_some());
        let result = expr.evaluate_source(&Nested(1_001), &Bindings::new(), &options);
        assert_eq!(result.unwrap_err().code(), "U1001");
    };
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// JSON text is read up to the nesting limit, 1,000 levels, not `serde_json`'s 128, and fails
/// beyond it with no stack overflow, 100,000 levels deep included; `parse_cut` checks the fields
/// it skips as syntax alone, at any depth (0.36 #23).
#[test]
fn deep_json_text_is_read_to_the_nesting_limit() {
    let run = || {
        let nested = |n: usize, inner: &str| format!("{}{inner}{}", "[".repeat(n), "]".repeat(n));
        let objects = |n: usize| format!("{}1{}", r#"{"a":"#.repeat(n), "}".repeat(n));
        let read = Expression::compile("b")
            .unwrap()
            .reads()
            .input()
            .unwrap()
            .clone();
        let string = Expression::compile("$string($)").unwrap();
        let options = Options::new();
        // The object around a field `b` takes one level.
        let wrap = |name: &str, text: &str| format!(r#"{{"{name}":{text}}}"#);
        for (text, inner) in [
            (nested(1_000, "1"), nested(999, "1")),
            (objects(1_000), objects(999)),
        ] {
            let doc = Document::parse(&text).unwrap();
            let result = string.evaluate_document(&doc, &Bindings::new(), &options);
            assert_eq!(result.unwrap(), Some(json!(text)));
            let cut = Document::parse_cut(&wrap("b", &inner), &read).unwrap();
            let result = string.evaluate_document(&cut, &Bindings::new(), &options);
            assert_eq!(result.unwrap(), Some(json!(wrap("b", &inner))));
        }
        for (text, inner) in [
            (nested(1_001, "1"), nested(1_000, "1")),
            (objects(1_001), objects(1_000)),
            (nested(100_000, ""), nested(100_000, "")),
        ] {
            assert!(Document::parse(&text).is_err());
            assert!(Document::parse_cut(&wrap("b", &inner), &read).is_err());
            let skipped = Document::parse_cut(&format!(r#"{{"a":{text},"b":2}}"#), &read).unwrap();
            assert_eq!(skipped.to_json(), json!({"b": 2}));
        }
        assert!(Document::parse(&"[".repeat(100_000)).is_err());
    };
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// The outcome of an evaluation as the analysis of reads promises it: the result, or the error
/// code. `None` for a timeout, which depends on the machine.
fn outcome(result: Result<Option<serde_json::Value>, Error>) -> Option<String> {
    match result {
        Ok(value) => Some(format!("{value:?}")),
        Err(e) if e.code() == "D1012" => None,
        Err(e) => Some(e.code().to_owned()),
    }
}

/// [`outcome`], with the error's text, which shows the value it is about.
fn outcome_with_detail(result: Result<Option<serde_json::Value>, Error>) -> Option<String> {
    match result {
        Ok(value) => Some(format!("{value:?}")),
        Err(e) if e.code() == "D1012" => None,
        Err(e) => Some(format!("{}: {e}", e.code())),
    }
}

/// A `T0411` shows the context a built-in could not take, whose kind alone the analysis reads:
/// against a document, a variable of the bindings shows there only what was converted of it. The
/// rest of the error is the same (CI's run of `variables_bound_to_documents_agree_with_bindings`
/// on 2026-12-22, one in a million of its cases).
#[test]
fn a_context_that_does_not_match_shows_what_was_converted() {
    let doc = Document::new(&input());
    let x = Document::new(&variable_x());
    let options = Options::new();
    for (source, converted_value) in [
        ("$x[2].$uppercase()", json!({})),
        ("$x[2].$substring(0, 5)", json!({})),
        ("$x[2].[s.z, $uppercase()]", json!({"s": {}})),
        (
            "(o.p)#$x.%.[$x, a]{$uppercase(): 1}",
            json!([1, "two", {}, null]),
        ),
    ] {
        let expr = Expression::compile(source).unwrap();
        let converted = expr.evaluate_document(&doc, &bindings(), &options);
        let bound = expr.evaluate_document_with(&doc, &[("x", &x)], &functions(), &options);
        assert!(
            agrees_but_for_a_context(&converted, &bound),
            "{converted:?} != {bound:?}"
        );
        let (converted, bound) = (converted.unwrap_err(), bound.unwrap_err());
        assert_eq!(converted.code(), "T0411", "{source}");
        assert_eq!(converted.message(), bound.message(), "{source}");
        assert_eq!(
            converted.detail("value"),
            Some(&converted_value),
            "{source}"
        );
        assert_ne!(bound.detail("value"), Some(&converted_value), "{source}");
    }
}

/// `bindings` with every host function marked as not reading its context.
fn without_input(bindings: Bindings) -> Bindings {
    let mut marked = Bindings::new();
    for (name, value) in bindings.iter() {
        marked = marked.var(name, value.clone());
    }
    for (name, function) in bindings.functions() {
        marked = marked.function(name, function.clone().without_input());
    }
    marked
}

/// [`bindings`] cut by `reads`: the host functions, and the variable if it is read.
fn cut_bindings(reads: &Reads) -> Bindings {
    let x = variable_x();
    let x = if reads.every_binding() {
        Some(x)
    } else {
        reads.binding("x").map(|read| read.cut(&x))
    };
    match x {
        Some(x) => functions().var("x", x),
        None => functions(),
    }
}

/// `value` with other values wherever `read` does not look, `None` nowhere: other scalars, an item
/// more in an array, and in an object the fields that it lacks of those the expressions name.
fn changed_elsewhere(read: Option<&Read>, value: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    let fields = match read {
        Some(Read::Whole) => return value.clone(),
        Some(Read::Fields(fields)) => Some(fields),
        None => None,
    };
    match value {
        Value::Object(object) => {
            let field = |name: &str| fields.and_then(|fields| fields.get(name));
            let mut other: serde_json::Map<String, Value> = object
                .iter()
                .map(|(name, value)| (name.clone(), changed_elsewhere(field(name), value)))
                .collect();
            for name in ["a", "b", "items", "o", "p", "price", "q", "s"] {
                if !object.contains_key(name) && field(name).is_none() {
                    other.insert(name.to_owned(), json!([{"a": "more", "b": 7}, 7]));
                }
            }
            Value::Object(other)
        }
        Value::Array(items) => {
            let more = fields.is_none().then(|| json!("more"));
            let items = items.iter().map(|item| changed_elsewhere(read, item));
            items.chain(more).collect()
        }
        // Of a scalar, the scalar.
        _ if fields.is_some() => value.clone(),
        Value::Null => json!("none"),
        Value::Bool(value) => json!(!value),
        Value::Number(value) => json!(value.as_f64().unwrap() + 1000.5),
        Value::String(value) => json!(format!("{value}~")),
    }
}

/// [`bindings`] with other values in the variable wherever `reads` does not look.
fn bindings_changed_elsewhere(reads: &Reads) -> Bindings {
    let whole = reads.every_binding().then_some(&Read::Whole);
    let read = whole.or_else(|| reads.binding("x"));
    functions().var("x", changed_elsewhere(read, &variable_x()))
}

/// Whether `expr` gives the same outcome on the input and bindings cut by `reads`, and with other
/// values in what they leave out: an application may take one that did not change for a result
/// that did not.
fn agrees_when_cut(expr: &Expression, reads: &Reads) -> Result<(), TestCaseError> {
    agrees_when_cut_with(expr, reads, false)
}

/// [`agrees_when_cut`], with the host functions marked as not reading their context when
/// `marked` is set.
fn agrees_when_cut_with(
    expr: &Expression,
    reads: &Reads,
    marked: bool,
) -> Result<(), TestCaseError> {
    let mark = |bindings: Bindings| {
        if marked {
            without_input(bindings)
        } else {
            bindings
        }
    };
    let options = Options::new()
        .timeout(Duration::from_millis(50))
        .max_depth(300)
        .now(0)
        .seed(1);
    let input = input();
    let whole = expr.evaluate_with(Some(&input), &mark(bindings()), &options);
    let Some(whole) = outcome(whole) else {
        return Ok(());
    };
    let cut = reads.input().map(|read| read.cut(&input));
    let changed = changed_elsewhere(reads.input(), &input);
    for (how, input, bindings) in [
        ("cut", cut.as_ref(), cut_bindings(reads)),
        ("changed", Some(&changed), bindings_changed_elsewhere(reads)),
    ] {
        let given = expr.evaluate_with(input, &mark(bindings), &options);
        if let Some(given) = outcome(given) {
            prop_assert_eq!(
                &whole,
                &given,
                "{} reads {}, {}",
                expr.source(),
                serde_json::to_string(reads).unwrap(),
                how
            );
        }
    }
    Ok(())
}

fn read() -> impl Strategy<Value = Read> {
    let leaf = prop_oneof![Just(Read::Whole), Just(Read::Fields(BTreeMap::new()))];
    leaf.prop_recursive(4, 24, 3, |inner| {
        prop::collection::btree_map(
            prop::sample::select(&["a", "b", "items", "price"][..]).prop_map(String::from),
            inner,
            0..3,
        )
        .prop_map(Read::Fields)
    })
}

/// Any [`Reads`], from its JSON form.
fn reads() -> impl Strategy<Value = Reads> {
    let name = || prop::sample::select(&["x", "y", "z"][..]);
    let bindings = prop::collection::btree_map(name(), read(), 0..4);
    let locals = prop::collection::vec(name(), 0..3);
    (read(), bindings, locals, any::<bool>()).prop_map(|(input, bindings, locals, every)| {
        let json = json!({
            "input": input, "bindings": bindings, "locals": locals, "everyBinding": every
        });
        serde_json::from_value(json).unwrap()
    })
}

/// JSON values over the field names of [`read`], and one it never lists.
fn json_value() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(json!(null)),
        any::<bool>().prop_map(|b| json!(b)),
        (-1000i32..1000).prop_map(|n| json!(n)),
        (-1e6f64..1e6).prop_map(|n| json!(n)),
        "[a-z\"\\\\𝄞]{0,4}".prop_map(|s| json!(s)),
    ];
    leaf.prop_recursive(4, 32, 4, |inner| {
        let name = prop::sample::select(&["a", "b", "items", "price", "x"][..]);
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(serde_json::Value::Array),
            prop::collection::vec((name, inner), 0..4).prop_map(|fields| {
                serde_json::Value::Object(
                    fields
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), value))
                        .collect(),
                )
            }),
        ]
    })
}

/// JSON as a text writes it, which a `serde_json::Value` cannot hold whole: an object may
/// repeat a key.
#[derive(Clone, Debug)]
enum Written {
    Leaf(serde_json::Value),
    Array(Vec<Written>),
    Object(Vec<(&'static str, Written)>),
}

impl Written {
    /// The text, with the object members whose value is `null` or, with `drop`, without them.
    fn text(&self, drop: bool) -> String {
        match self {
            Written::Leaf(value) => value.to_string(),
            Written::Array(items) => {
                let items: Vec<String> = items.iter().map(|item| item.text(drop)).collect();
                format!("[{}]", items.join(","))
            }
            Written::Object(members) => {
                let members: Vec<String> = members
                    .iter()
                    .filter(|(_, value)| {
                        !(drop && matches!(value, Written::Leaf(v) if v.is_null()))
                    })
                    .map(|(key, value)| format!("{}:{}", json!(key), value.text(drop)))
                    .collect();
                format!("{{{}}}", members.join(","))
            }
        }
    }
}

/// JSON texts of many `null`s over the field names of [`read`], one it never lists and one
/// written with an escape, in objects of up to twelve members (past eight, an object keeps an
/// index), which repeat their keys.
fn written() -> impl Strategy<Value = Written> {
    let leaf = prop_oneof![
        4 => Just(json!(null)),
        1 => any::<bool>().prop_map(|b| json!(b)),
        2 => (-1000i32..1000).prop_map(|n| json!(n)),
        2 => "[a-z\"\\\\𝄞]{0,12}".prop_map(|s| json!(s)),
    ]
    .prop_map(Written::Leaf);
    leaf.prop_recursive(4, 48, 12, |inner| {
        let name = prop::sample::select(
            &[
                "a", "b", "items", "price", "x", "k\n", "c", "d", "e", "f", "g", "h",
            ][..],
        );
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Written::Array),
            prop::collection::vec((name, inner), 0..12).prop_map(Written::Object),
        ]
    })
}

/// Expressions the property tests below found reading more than their reads.
#[test]
fn found_reads_keep_what_an_evaluation_needs() {
    // An order-by in a tuple stream, before a group-by whose `$` showed the tuples (CI run
    // 40123411245).
    for source in ["items@$o.{}^(1){'s'[$]: $}", "items@$o.{}^(1){'s': $o}"] {
        let expr = Expression::compile(source).unwrap();
        agrees_when_cut(&expr, &expr.reads()).unwrap();
    }
    // Found with `PROPTEST_CASES=100000`: `$merge` fails on an item that is not an object, so
    // its argument is read even when its result is not used.
    let expr = Expression::compile("($y := $merge($x); a)").unwrap();
    agrees_when_cut(&expr, &expr.reads()).unwrap();
    // And read whole, as its `T0412` gives the argument as its `value`: against a document the
    // bindings were cut to `{}` there (the property tests, 0.31 #8).
    let expr = Expression::compile("a[($y := $merge($x); 1)]").unwrap();
    let input = input();
    let options = Options::new();
    let lazy = expr.evaluate_with(Some(&input), &bindings(), &options);
    let document = expr.evaluate_document(&Document::new(&input), &bindings(), &options);
    assert_eq!(lazy.as_ref().unwrap_err().code(), "T0412");
    assert_eq!(format!("{document:?}"), format!("{lazy:?}"));
    // So does `T0410` for an argument past the parameters of `$shuffle`, `$reverse` or
    // `$append`, whose values the analysis followed as a result (0.32 #16's property tests).
    for source in [
        "($y := $shuffle(a, $x); 1)",
        "($y := $reverse(a, $x); 1)",
        "($y := $append(a, a, $x); 1)",
    ] {
        let expr = Expression::compile(source).unwrap();
        let lazy = expr.evaluate_with(Some(&input), &bindings(), &options);
        let document = expr.evaluate_document(&Document::new(&input), &bindings(), &options);
        assert_eq!(lazy.as_ref().unwrap_err().code(), "T0410", "{source}");
        assert_eq!(format!("{document:?}"), format!("{lazy:?}"), "{source}");
    }
    // And a predicate evaluated once, whose steps overflowed across a read of the clock.
    let expr = Expression::compile("items@$o.$x.($k := $; $x.$$.o.p[$k])").unwrap();
    agrees_when_cut_with(&expr, &expr.reads_with(&without_input(bindings())), true).unwrap();
    // A focus binds a tuple for each item of its step, so the step's value is needed even
    // when only the context goes on.
    let expr = Expression::compile("$x@$v#$j").unwrap();
    agrees_when_cut(&expr, &expr.reads()).unwrap();
    // A call in tail position with a group-by: jsonata-js 2.3.0 dropped the group-by, which made
    // the analysis leave it out (0.24 #7); since #8 jlens applies it, and the call is not a tail
    // call.
    let expr =
        Expression::compile("($f := function($y){ $zip(items){1: 1} }; $f(items@$o.'s'))").unwrap();
    agrees_when_cut(&expr, &expr.reads()).unwrap();
    // A variable assigned in the branch not taken names the binding (the differential tests,
    // seed 1793604490788770300).
    for source in [
        "($f := function($y){ nothing ? $x := 1 : $x }; $f(0))",
        "(nothing ? $x := 1 : 0; $x)",
        "(a ? 1 : $x := 2; $x)",
        "(a ?: $x := 2; $x)",
        "(a ?? 1; nothing ?? 2; a and nothing ? $x := 1 : 0; $x[0])",
        // The right side reads the binding the assignment hides (the property below, 0.32 #4).
        "$x := $x",
    ] {
        let expr = Expression::compile(source).unwrap();
        agrees_when_cut(&expr, &expr.reads()).unwrap();
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// Items picked out of a long array give what they give read whole, in order, by value, and
    /// whatever the array read alone before them. Each input and expression runs lazily, through
    /// a source and against a document.
    #[test]
    fn picked_items_are_the_items(
        len in 170..400usize,
        first in prop::collection::vec(-420..420i32, 1..50),
        second in prop::collection::vec(-420..420i32, 1..50),
        index in -420..420i32,
        shape in 0..3usize,
    ) {
        let array = |len| -> Vec<serde_json::Value> {
            (0..len).map(|i| match (shape, i % 3) {
                (0, _) => json!(i),
                (1, _) => json!({"i": i}),
                (_, 0) => json!([i, [i]]),
                (_, 1) => json!({"i": [i]}),
                _ => json!(i),
            }).collect()
        };
        let input = json!({"a": array(len)});
        let list = |indexes: &[i32]| {
            indexes.iter().map(i32::to_string).collect::<Vec<_>>().join(", ")
        };
        let (first, second) = (list(&first), list(&second));
        for source in [
            format!("a[[{first}]]"),
            format!("a[[{first}]].i"),
            format!("[a[{index}], a[[{first}]], a[[{second}]]]"),
            format!("($x := a[[{first}]]; [$x, $count(a), a[[{second}]], $x, a])"),
            format!("[$map([{first}], function($i) {{ a[$i] }}), a[[{second}]]]"),
        ] {
            let expr = Expression::compile(&source).unwrap();
            let bindings = Bindings::new();
            let options = Options::default();
            let code = |e: jlens_core::Error| e.code().to_string();
            let document = expr
                .evaluate_document(&Document::new(&input), &bindings, &options)
                .map_err(code);
            let lazy = expr.evaluate_with(Some(&input), &bindings, &options).map_err(code);
            prop_assert_eq!(&lazy, &document, "{}", source);
            for reader in [JsonSource::root(&input, true), JsonSource::members(&input)] {
                let read = expr.evaluate_source(&reader, &bindings, &options).map_err(code);
                prop_assert_eq!(&read, &document, "{}", source);
            }
        }
    }

    /// ADR 0016: an expression gives the same result, or error code, on its input and
    /// bindings cut by its reads. The analysis never panics, however deep the expression.
    #[test]
    fn reads_keep_what_an_evaluation_needs(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            agrees_when_cut(&expr, &expr.reads())?;
        }
    }

    /// The same, with host functions that do not read the context of their call, given to
    /// the analysis.
    #[test]
    fn reads_with_marked_functions_keep_what_an_evaluation_needs(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let reads = expr.reads_with(&without_input(bindings()));
            agrees_when_cut_with(&expr, &reads, true)?;
        }
    }

    /// The same, of a function called where the context is another than the one it was made in, by
    /// the reads that know the host functions too, marked or not (0.41 #3).
    #[test]
    fn reads_follow_the_functions_that_a_call_may_reach(source in called_elsewhere()) {
        let expr = Expression::compile(&source).unwrap();
        agrees_when_cut(&expr, &expr.reads())?;
        agrees_when_cut(&expr, &expr.reads_with(&bindings()))?;
        agrees_when_cut_with(&expr, &expr.reads_with(&without_input(bindings())), true)?;
    }

    /// Under limits too: what an evaluation counts of a value whose fields it does not read, as
    /// the items of one it copies and leaves, is counted of the value the reads list (0.41 #11).
    #[test]
    fn reads_keep_what_the_limits_count(
        source in prop_oneof![
            expression(),
            // Its value left, as is that of each part of it that a function takes and leaves.
            valid().prop_map(|source| format!("({source}; 1)")),
            valid().prop_map(|source| format!("([1, 2].({source}); 1)")),
            valid().prop_map(|source| format!("($map([1, 2], function() {{ {source} }}); 1)")),
        ],
        length in 0usize..5,
        steps in 0u64..200,
    ) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new().max_depth(300).now(0).seed(1).max_steps(100_000);
            let reads = expr.reads();
            let whole = |options: &Options| {
                outcome(expr.evaluate_with(Some(&input()), &bindings(), options))
            };
            let cut = |options: &Options| {
                let input = reads.input().map(|read| read.cut(&input()));
                outcome(expr.evaluate_with(input.as_ref(), &cut_bindings(&reads), options))
            };
            for options in [options.clone().max_array_length(length), options.max_steps(steps)] {
                prop_assert_eq!(
                    whole(&options),
                    cut(&options),
                    "{} reads {} under {:?}",
                    source,
                    serde_json::to_string(&reads).unwrap(),
                    options
                );
            }
        }
    }

    /// Against a document, a variable is converted as far as the expression reads it, which
    /// gives what `evaluate_with` gives, also with bindings that hide built-ins.
    #[test]
    fn variables_against_a_document_give_what_they_give_elsewhere(source in expression()) {
        if let Ok(expr) = Expression::compile(&source) {
            let options = Options::new()
                .timeout(Duration::from_millis(50))
                .max_depth(300)
                .now(0)
                .seed(1);
            let input = input();
            let hiding = bindings().var("string", variable_x()).var("count", true);
            for bindings in [bindings(), hiding] {
                let elsewhere = expr.evaluate_with(Some(&input), &bindings, &options);
                let document = Document::new(&input);
                let against = expr.evaluate_document(&document, &bindings, &options);
                if let (Some(elsewhere), Some(against)) =
                    (outcome_with_detail(elsewhere), outcome_with_detail(against))
                {
                    prop_assert_eq!(elsewhere, against, "{}", expr.source());
                }
            }
        }
    }

    /// An input cut by the union of several expressions' reads gives each its result.
    #[test]
    fn a_union_of_reads_serves_each_expression(a in valid(), b in valid()) {
        if let (Ok(a), Ok(b)) = (Expression::compile(&a), Expression::compile(&b)) {
            let union = a.reads().union(&b.reads());
            agrees_when_cut(&a, &union)?;
            agrees_when_cut(&b, &union)?;
        }
    }

    #[test]
    fn union_of_reads_is_a_join(a in read(), b in read(), c in read()) {
        prop_assert_eq!(a.union(&b), b.union(&a));
        prop_assert_eq!(a.union(&b).union(&c), a.union(&b.union(&c)));
        prop_assert_eq!(a.union(&a), a.clone());
        prop_assert_eq!(Read::Whole.union(&a), Read::Whole);
        // The union keeps what each needs.
        let value = input();
        prop_assert_eq!(a.cut(&a.union(&b).cut(&value)), a.cut(&value));
    }

    /// So is that of whole reads, whose locals are those of each that reads the name.
    #[test]
    fn union_of_whole_reads_is_a_join(a in reads(), b in reads(), c in reads()) {
        let union = a.union(&b);
        prop_assert_eq!(&union, &b.union(&a));
        prop_assert_eq!(union.union(&c), a.union(&b.union(&c)));
        prop_assert_eq!(&union.union(&a), &union);
        let same = a.union(&a);
        prop_assert_eq!(same.locals(), a.locals());
        for name in ["x", "y", "z"] {
            let given = |reads: &Reads| {
                reads.binding(name).map(|_| reads.locals().contains(name))
            };
            let all: Vec<bool> = [&a, &b].into_iter().filter_map(given).collect();
            let local = !all.is_empty() && !all.contains(&false);
            prop_assert_eq!(given(&union), (!all.is_empty()).then_some(local));
        }
        let text = serde_json::to_string(&union).unwrap();
        prop_assert_eq!(serde_json::from_str::<Reads>(&text).unwrap(), union);
    }

    /// Parsing JSON text cut by a `Read` gives the value the `Read` cuts.
    #[test]
    fn parsing_cut_by_a_read_cuts_the_value(read in read(), value in json_value()) {
        let text = serde_json::to_string(&value).unwrap();
        let parsed = Document::parse_cut(&text, &read).unwrap();
        prop_assert_eq!(parsed.to_json(), Document::new(&read.cut(&value)).to_json());
    }

    /// Serializing a value straight into a document gives the document converted from it.
    #[test]
    fn serializing_into_a_document_converts_the_value(value in json_value()) {
        let serialized = Document::from_serialize(&value).unwrap();
        prop_assert_eq!(serialized.to_json(), Document::new(&value).to_json());
    }

    /// A JSON Pointer names the part of a document that it names in the `serde_json::Value`.
    #[test]
    fn pointers_agree_with_serde_json(
        value in json_value(),
        tokens in prop::collection::vec(
            prop::sample::select(&["a", "items", "x", "0", "1", "3", "01", "+1", "-1", "", "~0", "~1"][..]),
            0..4,
        ),
        slash in any::<bool>(),
    ) {
        let pointer = match slash {
            true => tokens.iter().map(|t| format!("/{t}")).collect::<String>(),
            false => tokens.join("/"),
        };
        let part = Document::new(&value).pointer(&pointer).map(|d| d.to_json());
        let expected = value.pointer(&pointer).map(|v| Document::new(v).to_json());
        prop_assert_eq!(part, expected, "{}", pointer);
    }

    /// Parsing any text cut by a `Read` never panics, and accepts only JSON.
    #[test]
    fn parsing_any_text_cut_by_a_read_never_panics(read in read(), text in "[\\[\\]{}\":,a-z0-9 ]{0,24}") {
        if Document::parse_cut(&text, &read).is_ok() {
            prop_assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok(), "{}", text);
        }
    }
}

#[test]
fn reads_of_deep_expressions_stay_within_the_stack() {
    let deep = format!("{}a{}", "(".repeat(990), ")".repeat(990));
    let reads = Expression::compile(&deep).unwrap().reads();
    assert_eq!(
        serde_json::to_value(&reads).unwrap()["input"],
        json!({"a": true})
    );
    let long = vec!["a"; 900].join(".");
    let reads = Expression::compile(&long).unwrap().reads();
    assert!(serde_json::to_string(&reads).is_ok());
    let wide = format!("[{}]", vec!["a.b"; 10_000].join(", "));
    assert!(Expression::compile(&wide).is_ok_and(|e| e.reads().input().is_some()));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// `$keys` of an array gives each key once, in the order of the objects, nested arrays
    /// included, also past the keys it compares one by one, against a document and lazily.
    #[test]
    fn keys_of_objects_come_once_in_order(
        items in prop::collection::vec(
            prop_oneof![
                prop::collection::vec(0..48u8, 0..6).prop_map(|keys| json!(keys
                    .iter()
                    .map(|k| (format!("k{k}"), json!(k)))
                    .collect::<serde_json::Map<_, _>>())),
                prop::collection::vec(0..48u8, 0..4).prop_map(|keys| json!([keys
                    .iter()
                    .map(|k| (format!("k{k}"), json!(k)))
                    .collect::<serde_json::Map<_, _>>()])),
                Just(json!(1)),
            ],
            0..40,
        ),
    ) {
        let mut expected: Vec<String> = Vec::new();
        let mut add = |object: &serde_json::Value| {
            for key in object.as_object().into_iter().flat_map(|o| o.keys()) {
                if !expected.contains(key) {
                    expected.push(key.clone());
                }
            }
        };
        for item in &items {
            match item {
                serde_json::Value::Array(nested) => nested.iter().for_each(&mut add),
                item => add(item),
            }
        }
        let input = json!({ "list": items });
        let expr = Expression::compile("[$keys(list)]").unwrap();
        let lazily = expr.evaluate(Some(&input), &Bindings::new()).unwrap();
        prop_assert_eq!(&lazily, &Some(json!(expected)));
        let document = Document::new(&input);
        let result = expr.evaluate_document(&document, &Bindings::new(), &Options::default());
        prop_assert_eq!(result.unwrap(), lazily);
    }
}

/// The calls of a function with a regex literal, which runs its searches itself, and with the
/// same regex behind a function, which goes through match objects and their `next()`.
fn regex_calls(
    function: &str,
    re: &str,
    flags: &str,
    replacement: &str,
    limit: Option<u8>,
) -> [String; 2] {
    let limit = limit.map_or(String::new(), |l| format!(", {l}"));
    [
        format!("/{re}/{flags}"),
        format!("function($s){{ /{re}/{flags}($s) }}"),
    ]
    .map(|matcher| match function {
        "replace" => format!("$replace($t, {matcher}, {replacement:?}{limit})"),
        "contains" => format!("$contains($t, {matcher})"),
        f => format!("${f}($t, {matcher}{limit})"),
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    /// `$match`, `$split`, `$replace` and `$contains` give the same results and errors with a
    /// regex literal as through match objects: empty matches (`D1004`), limits, groups that
    /// take no part, and `$` in a replacement past nine groups, on texts with surrogate pairs,
    /// with the flags `u` and `v` too, and patterns that only some flags take (`S0302`), under
    /// a backtrack stack limit too (`U1001`).
    #[test]
    fn regex_literals_match_as_match_objects_do(
        text in prop::collection::vec(
            prop::sample::select(&["a", "b", "c", "😀", "é", " "][..]),
            0..14,
        ),
        function in prop::sample::select(&["match", "split", "replace", "contains"][..]),
        re in prop::sample::select(&[
            "a", "😀", "(a)|(b)", "a(😀)?", "x*", "b*", "a|", "[^a]+", ".",
            "(a)(b)?(c)?(d)?(e)?(f)?(g)?(h)?(i)?(j)?(k)?", r"\p{L}+", r"[\p{L}--a]",
            r"\p{RGI_Emoji}", r"\P{L}", "(a|b|😀)+",
        ][..]),
        flags in prop::sample::select(&["", "i", "u", "v", "iv", "uv", "uu"][..]),
        replacement in prop::sample::select(&[
            "", "[$0]", "$1", "$2$1", "$$", "$", "$10", "$12x", "😀$0é", "$x",
        ][..]),
        limit in prop::option::of(0..5u8),
        stack in prop::option::of(0..40usize),
    ) {
        let bindings = Bindings::new().var("t", json!(text.concat()));
        let options = match stack {
            Some(entries) => Options::new().max_backtrack_stack(entries),
            None => Options::new(),
        };
        let [literal, objects] = regex_calls(function, re, flags, replacement, limit).map(|source| {
            Expression::compile(&source)
                .unwrap()
                .evaluate_with(None, &bindings, &options)
        });
        let (literal, objects) = (outcome(literal), outcome(objects));
        // A regex that does not compile fails where it is evaluated: as an argument at once,
        // behind a function when it is called, which a limit of 0 never does.
        if literal.as_deref() != Some("S0302") || limit != Some(0) {
            prop_assert_eq!(literal, objects);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// A string grown by `&` in a loop, on either side, around itself, and read as it grows or
    /// only at the end, is the text that a copy at each step gives, lazily and against a
    /// document, with and without a limit on its length.
    #[test]
    fn strings_joined_in_a_loop_are_their_copies(
        steps in prop::collection::vec(
            (
                prop::sample::select(&["", "a", "é", "😀", "abcdefgh", "ü😀x"][..]),
                0..80usize,
                0..3u8,
                any::<bool>(),
            ),
            0..60,
        ),
        limit in prop::option::of(100..4000usize),
    ) {
        let mut model = String::new();
        let mut pieces = Vec::new();
        for (piece, times, side, read) in steps {
            let text = piece.repeat(times);
            // Around itself doubles the text, so only while it is short.
            let side = if side == 2 && model.len() > 2_000 { 0 } else { side };
            model = match side {
                0 => format!("{model}{text}"),
                1 => format!("{text}{model}"),
                _ => format!("{model}{text}{model}"),
            };
            pieces.push(json!({ "text": text, "side": side, "read": read }));
        }
        let expr = Expression::compile(
            "$reduce(pieces, function($a, $p){ (
                $s := $p.side = 0 ? $a & $p.text : $p.side = 1 ? $p.text & $a : $a & $p.text & $a;
                $p.read ? ($length($s); $s) : $s
            ) }, '')",
        )
        .unwrap();
        let input = json!({ "pieces": pieces });
        let mut options = Options::new();
        if let Some(limit) = limit {
            options = options.max_string_length(limit);
        }
        let lazily = outcome(expr.evaluate_with(Some(&input), &Bindings::new(), &options));
        let document = Document::new(&input);
        let against = expr.evaluate_document(&document, &Bindings::new(), &options);
        let expected = if limit.is_some_and(|limit| model.len() > limit) {
            Some("U1001".to_owned())
        } else {
            outcome(Ok(Some(json!(model))))
        };
        prop_assert_eq!(&lazily, &expected);
        prop_assert_eq!(outcome(against), expected);
    }
}

/// A regex literal's searches inside `$match`, `$split`, `$replace` and `$contains` stop on a
/// timeout, a cancellation token and a step limit, as the matcher called back did.
#[test]
fn regex_literals_stop_on_the_limits() {
    let calls = |re: &str| {
        ["match", "split", "replace", "contains"]
            .map(|function| regex_calls(function, re, "", "o", None)[0].clone())
    };
    let catastrophic = Bindings::new().var("t", json!(format!("{}!", "a".repeat(40))));
    let long = Bindings::new().var("t", json!("a😀".repeat(10_000)));
    for source in calls("^(a+)+$") {
        let expr = Expression::compile(&source).unwrap();
        let options = Options::new().timeout(Duration::from_millis(20));
        let result = expr.evaluate_with(None, &catastrophic, &options);
        assert_eq!(result.unwrap_err().code(), "D1012", "{source}");
        let token = CancelToken::new();
        token.cancel();
        let options = Options::new().cancel_token(token);
        let result = expr.evaluate_with(None, &catastrophic, &options);
        assert_eq!(result.unwrap_err().code(), "U1003", "{source}");
    }
    // `$contains` stops at the first match, so it searches too little for a step limit.
    for source in &calls("a")[..3] {
        let expr = Expression::compile(source).unwrap();
        let options = Options::new().max_steps(1_000);
        let result = expr.evaluate_with(None, &long, &options);
        assert_eq!(result.unwrap_err().code(), "U1006", "{source}");
        assert!(expr.evaluate_with(None, &long, &Options::new()).is_ok());
    }
}

/// Values that hold the same arrays many times over are walked within the limits: `$a` takes
/// forty levels of memory and 2^42 visits to walk whole, which ran past every limit (0.38 #5).
/// A comparison of two such values reads each pair they share once, and `$distinct` keeps many
/// `NaN` without comparing them.
#[test]
fn shared_values_are_walked_within_the_limits() {
    let mut shared = String::from("($a := [[], []]; $b := [[], []]; ");
    for _ in 0..40 {
        shared.push_str("$a := [[$a], [$a]]; $b := [[$b], [$b]]; ");
    }
    let walks = [
        "$boolean($a)",
        "$not($a)",
        "$a ? 1 : 2",
        "$keys($a)",
        "$lookup($a, 'x')",
        "$a.x",
        "$spread($a)",
        "{'x': $a}.*",
        "$a.**",
        "$string($a)",
        "$a & ''",
        "$clone($a)",
    ];
    let steps = Options::new().max_steps(1_000);
    let control = Expression::compile(&format!("{shared}1)")).unwrap();
    assert!(
        control
            .evaluate_with(None, &Bindings::new(), &steps)
            .is_ok()
    );
    for walk in walks {
        let source = format!("{shared}{walk})");
        let expr = Expression::compile(&source).unwrap();
        let options = Options::new().timeout(Duration::from_millis(20));
        let result = expr.evaluate_with(None, &Bindings::new(), &options);
        assert_eq!(result.unwrap_err().code(), "D1012", "{walk}");
        let token = CancelToken::new();
        let cancel = {
            let token = token.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                token.cancel();
            })
        };
        let options = Options::new().cancel_token(token);
        let result = expr.evaluate_with(None, &Bindings::new(), &options);
        cancel.join().unwrap();
        assert_eq!(result.unwrap_err().code(), "U1003", "{walk}");
        let result = expr.evaluate_with(None, &Bindings::new(), &steps);
        assert_eq!(result.unwrap_err().code(), "U1006", "{walk}");
    }
    let options = Options::new().timeout(Duration::from_secs(1));
    for (compare, expected) in [
        ("$a = $b", json!(true)),
        ("$a != $b", json!(false)),
        ("$count($distinct([$a, $b]))", json!(1)),
        ("$count($distinct([$a, [[$b], [[[$b]]]], $b]))", json!(2)),
    ] {
        let expr = Expression::compile(&format!("{shared}{compare})")).unwrap();
        let result = expr.evaluate_with(None, &Bindings::new(), &options);
        assert_eq!(result.unwrap(), Some(expected), "{compare}");
    }
    let nan = Expression::compile("$count($distinct([1..100000].(0/0)))").unwrap();
    let started = Instant::now();
    let result = nan.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap(), Some(json!(100_000)));
    assert!(started.elapsed() < Duration::from_secs(1));
    // Objects that hold `NaN` share a hash and equal none: compared each with all, polled.
    let objects = Expression::compile("$distinct([1..20000].{'a': 0/0})").unwrap();
    let options = Options::new().timeout(Duration::from_millis(200));
    let result = objects.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap_err().code(), "D1012");
}

/// A disjunction of many terms compiles and runs: its alternations were a chain as deep as its
/// terms in `regress`, which overflowed the stack at a few thousand.
#[test]
fn a_long_disjunction_compiles() {
    let terms: Vec<String> = (0..50_000).map(|i| format!("k{i}")).collect();
    let source = format!("$match('k49999', /{}/).match", terms.join("|"));
    let result = Expression::compile(&source)
        .unwrap()
        .evaluate(None, &Bindings::new());
    assert_eq!(result.unwrap(), Some(json!("k4")));
}

/// Closures and partial applications chained by a tail-recursive function, 100,000 deep, and the
/// audit of a recursion as deep as the evaluation allows, are dropped and serialized with no
/// stack overflow (0.38 #14): the drop of a function and of a frame count in the depth of the
/// drops, as those of arrays and objects do, and an audit tree nests at most `MAX_TREE_DEPTH`
/// levels.
#[test]
fn deep_chains_of_functions_and_audits_drop_cleanly() {
    let run = || {
        let closures = "$f := function($n, $g) { $n = 0 ? $g : $f($n - 1, function() { $g() }) }";
        let partials = "$p := function($n, $acc) { $n = 0 ? $acc : $p($n - 1, $pad(?, $acc)) }";
        // A partial transform holds the frame of the call that made it, which binds the one
        // before (0.39 #39).
        let transforms = "$t := function($n, $acc) { $n = 0 ? $acc : $t($n - 1, |$|{}|(?)) }";
        // One of a function keeps its arguments and the function, whose frame binds the one
        // before, as does the frame of a call whose body binds a name with no block around it
        // (0.41 #11).
        let applied = "$q := function($n, $acc) { \
             $n = 0 ? $acc : $q($n - 1, function($x, $y) { 1 }(?, $acc)) }; \
             $u := function($n, $acc) { $n = 0 ? $acc : $u($n - 1, function($x) { 1 }(?)) }; \
             $b := function($n, $acc) { \
             $n = 0 ? $acc : $b($n - 1, [$k := function() { $acc }, $k][0]) }";
        let cases = [
            // The chain is the result, dropped by the caller.
            ("$f(100000, function() { 1 })", None),
            ("$p(100000, 'a')", None),
            ("$t(100000, 1)", None),
            ("$count([$t(100000, 1)])", Some(json!(1))),
            ("$q(100000, 1)", None),
            ("$u(100000, 1)", None),
            ("$b(100000, 1)", None),
            (
                "$count([$q(100000, 1), $u(100000, 1), $b(100000, 1)])",
                Some(json!(3)),
            ),
            // The chain is dropped by the evaluation.
            ("$count([$f(100000, function() { 1 })])", Some(json!(1))),
            ("$count([$p(100000, 'a')])", Some(json!(1))),
            ("$f(1000, function() { 1 })()", Some(json!(1))),
            (
                "($c := $f(100000, function() { 1 }); [$c, $c, {'c': $c}] ~> $count)",
                Some(json!(3)),
            ),
        ];
        for (source, expected) in cases {
            let source = format!("({closures}; {partials}; {transforms}; {applied}; {source})");
            let expr = Expression::compile(&source).unwrap();
            let result = expr.evaluate(None, &Bindings::new()).unwrap();
            if let Some(expected) = expected {
                assert_eq!(result, Some(expected), "{source}");
            }
        }
        // A recursion that is not a tail call records a node for each level, and more in a full
        // audit, which reaches `max_nodes` sooner.
        for (audit, calls) in [
            (AuditOptions::decisions(), 10_000),
            (AuditOptions::full(), 1_000),
        ] {
            let source = format!("($f := function($n) {{ $n ? $f($n - 1) + 1 : 0 }}; $f({calls}))");
            let expr = Expression::compile(&source).unwrap();
            let (result, tree) =
                expr.evaluate_audited(None, &Bindings::new(), &Options::new(), &audit);
            assert_eq!(result.unwrap(), Some(json!(calls)));
            assert!(tree.truncated);
            let mut deepest = 0;
            let mut nodes = vec![(tree.root.as_ref().unwrap(), 1)];
            while let Some((node, depth)) = nodes.pop() {
                deepest = deepest.max(depth);
                nodes.extend(node.children.iter().map(|c| (c, depth + 1)));
            }
            assert_eq!(
                deepest,
                jlens_core::audit::MAX_TREE_DEPTH,
                "{:?}",
                audit.level
            );
            let text = serde_json::to_string(&tree).unwrap();
            let value = serde_json::to_value(&tree).unwrap();
            assert_eq!(value.to_string(), text);
            drop((
                tree.clone(),
                format!("{tree:?}"),
                jlens_core::audit::explain(&tree),
            ));
        }
    };
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// Arrays, objects, partial applications and frames that hold the same value twice, nested
/// 100,000 deep by tail recursion, drop with no stack overflow (0.38 #23): such a level frees
/// what it holds by its second reference, and its drop counted no depth when no value was held
/// by it alone.
#[test]
fn values_held_twice_drop_within_the_stack() {
    let run = || {
        // Each level is built from `$a` and `$b`, the level before it twice.
        let cases = [
            "{'x': $a, 'y': $b}",
            "$map([1, 2], function() { $a })",
            "$substring(?, $a, $b)",
            // A call's frame holds the level before twice.
            "function() { $a }",
        ];
        for next in cases {
            let source = format!(
                "($o := function($n, $a, $b) {{ $n = 0 ? $a : $t($n - 1, {next}) }}; \
                 $t := function($n, $l) {{ $o($n, $l, $l) }}; \
                 $exists($t(100000, {{'z': 1}})))"
            );
            let expr = Expression::compile(&source).unwrap();
            let result = expr.evaluate(None, &Bindings::new());
            assert_eq!(result.unwrap(), Some(json!(true)), "{next}");
        }
    };
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// An error that carries a value 990 levels deep is cloned, compared and dropped, and the
/// values an audit captures that deep but does not keep are dropped and written, on a thread of
/// 128 KiB (0.39 #39): `serde_json` does each by recursion, a few frames per level. The log
/// overflowed 512 KiB in a debug build under macOS and Linux (0.40 #57).
#[test]
fn deep_details_drop_on_a_small_stack() {
    use jlens_core::audit::{AuditLevel, CaptureLimits, JsonlTracer, drop_tree, explain};

    fn deep() -> serde_json::Value {
        // `json!([value])` would copy `value` by serializing it, by recursion.
        let mut value = json!(1);
        for _ in 0..990 {
            value = serde_json::Value::Array(vec![value]);
        }
        value
    }
    fn depth(mut value: &serde_json::Value) -> usize {
        let mut depth = 0;
        while let Some(first) = value.as_array().and_then(|items| items.first()) {
            value = first;
            depth += 1;
        }
        depth
    }
    /// A writer that fails every write, as a full disk would.
    struct Full;
    impl std::io::Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("full"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let run = || {
        let input = deep();
        let limits = CaptureLimits {
            max_depth: 1_000,
            ..CaptureLimits::default()
        };
        // `T2001` carries the left operand.
        let error = Expression::compile("$ - 1")
            .unwrap()
            .evaluate(Some(&input), &Bindings::new())
            .unwrap_err();
        assert_eq!(error.code(), "T2001");
        assert_eq!(error.value().map(depth), Some(990));
        let copy = error.clone();
        assert_eq!(copy, error);
        drop((copy, error));

        // The item the filter rejects is written by `explain`; the comparison inside the
        // predicate is not recorded, and its operands, the item among them, are dropped.
        let audit = jlens_core::audit::AuditOptions {
            level: AuditLevel::Decisions,
            limits,
        };
        let input_array = serde_json::Value::Array(vec![input]);
        let (result, tree) = Expression::compile("$[$ = 0]").unwrap().evaluate_audited(
            Some(&input_array),
            &Bindings::new(),
            &Options::new(),
            &audit,
        );
        assert_eq!(result.unwrap(), None);
        let lines = explain(&tree).lines;
        assert!(
            lines
                .iter()
                .any(|line| line.text.contains("rejected: [[[["))
        );
        drop_tree(tree);

        // A tracer whose writer failed drops the lines it no longer writes.
        let mut log = JsonlTracer::new(Full, limits);
        let result = Expression::compile("$")
            .unwrap()
            .evaluate_traced(
                Some(&input_array),
                &Bindings::new(),
                &Options::new(),
                &mut log,
            )
            .unwrap();
        assert!(log.error().is_some());
        jlens_core::drop_json(result.unwrap());
        jlens_core::drop_json(input_array);
    };
    on_small_stacks(run);
}

/// Runs `run` on threads of 128 and 256 KiB. On the first, `grow` moves an evaluation to a
/// segment of its own, of megabytes, which hides a recursion of the tracers and of the drops
/// inside it; on the second it stays on the thread's stack (0.40 #57).
fn on_small_stacks(run: impl Fn() + Clone + Send + 'static) {
    for kib in [128, 256] {
        std::thread::Builder::new()
            .stack_size(kib << 10)
            .spawn(run.clone())
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("failed on a stack of {kib} KiB"));
    }
}

/// A value `levels` deep: arrays, or objects of one field. `json!([value])` would copy `value`
/// by serializing it, by recursion.
fn nested(levels: usize, object: bool) -> serde_json::Value {
    let mut value = json!(1);
    for _ in 0..levels {
        value = match object {
            true => [("a".to_owned(), value)].into_iter().collect(),
            false => serde_json::Value::Array(vec![value]),
        };
    }
    value
}

/// A log of an evaluation keeps the values as deep as the limits say, whether it writes them or
/// its writer failed: `json!` copied the outcome of each node by recursion (0.40 #57).
#[test]
fn deep_values_are_logged_on_a_small_stack() {
    use jlens_core::audit::{CaptureLimits, JsonlTracer};
    fn run() {
        let limits = CaptureLimits {
            max_depth: 1_000,
            ..CaptureLimits::default()
        };
        for object in [false, true] {
            let input = nested(990, object);
            let mut log = JsonlTracer::new(Vec::new(), limits);
            let result = Expression::compile("($v := $; $v)")
                .unwrap()
                .evaluate_traced(Some(&input), &Bindings::new(), &Options::new(), &mut log)
                .unwrap();
            result.into_iter().for_each(jlens_core::drop_json);
            jlens_core::drop_json(input);
            let log = String::from_utf8(log.into_inner()).unwrap();
            let last = log.lines().last().unwrap();
            let opening = if object { r#"{"a":"# } else { "[" };
            assert!(last.starts_with(r#"{"event":"end","outcome":{"value":"#));
            assert!(last.matches(opening).count() >= 990, "{object}");
        }
    }
    on_small_stacks(run);
}

/// An error whose message, or whose token, writes a detail 990 levels deep: `D1002` writes the
/// operand of a unary minus (0.40 #57).
#[test]
fn deep_details_are_written_on_a_small_stack() {
    fn run() {
        for object in [false, true] {
            let input = nested(990, object);
            let error = Expression::compile("-$")
                .unwrap()
                .evaluate(Some(&input), &Bindings::new())
                .unwrap_err();
            assert_eq!(error.code(), "D1002");
            assert!(error.message().len() > 990);
            assert!(error.to_string().len() > 990);
            assert!(serde_json::to_string(&error).unwrap().len() > 990);
            // A detail replaced, or a variable given twice, drops the value before.
            let error = error.with("token", nested(990, object)).with("value", 1);
            assert!(error.token().is_some_and(|token| token.len() > 990));
            let twice = || ("v".to_owned(), nested(990, object));
            assert!(
                [twice(), twice()]
                    .into_iter()
                    .collect::<Bindings>()
                    .get("v")
                    .is_some()
            );
            jlens_core::drop_json(input);
        }
    }
    on_small_stacks(run);
}

/// The values an audit captured, 990 levels deep, in its header, its nodes and its filters are
/// cloned, and dropped with a collector that did not finish (0.40 #57).
#[test]
fn deep_audits_clone_and_drop_on_a_small_stack() {
    use jlens_core::audit::{
        AuditCollector, AuditLevel, AuditOptions, CaptureLimits, Tracer, drop_tree,
    };
    fn run() {
        let options = AuditOptions {
            level: AuditLevel::Full,
            limits: CaptureLimits {
                max_depth: 1_000,
                ..CaptureLimits::default()
            },
        };
        for object in [false, true] {
            let input = serde_json::Value::Array(vec![nested(989, object)]);
            let expr = Expression::compile("($[$ = 0]; $ = 1 ? 1 : $)").unwrap();
            let (result, tree) =
                expr.evaluate_audited(Some(&input), &Bindings::new(), &Options::new(), &options);
            result.unwrap().into_iter().for_each(jlens_core::drop_json);
            let copy = tree.clone();
            assert!(copy.header.result.is_some());
            drop_tree(tree);
            drop_tree(copy);
            // A tracer of its own, which forwards to a collector it never finishes.
            struct Unfinished(AuditCollector);
            impl Tracer for Unfinished {
                fn begin(&mut self, info: &jlens_core::audit::EvalInfo) {
                    self.0.begin(info);
                }
                fn enter(
                    &mut self,
                    node: &jlens_core::ast::Node,
                    input: jlens_core::audit::ValueRef<'_>,
                ) {
                    self.0.enter(node, input);
                }
            }
            let mut log = Unfinished(AuditCollector::new(options, None));
            expr.evaluate_traced(Some(&input), &Bindings::new(), &Options::new(), &mut log)
                .unwrap()
                .into_iter()
                .for_each(jlens_core::drop_json);
            drop(log);
            jlens_core::drop_json(input);
        }
    }
    on_small_stacks(run);
}

/// The parts of a deep value that a `Read` takes whole are copied without a recursion of
/// `serde_json`'s (0.40 #57).
#[test]
fn deep_values_are_cut_on_a_small_stack() {
    fn run() {
        for object in [false, true] {
            let value = nested(990, object);
            let cut = jlens_core::reads::Read::Whole.cut(&value);
            assert_eq!(jlens_core::format_json(&cut, false).len(), {
                jlens_core::format_json(&value, false).len()
            });
            jlens_core::drop_json(cut);
            jlens_core::drop_json(value);
        }
    }
    on_small_stacks(run);
}

/// A variable's value, and the arguments and results that cross a host function's boundary,
/// nest up to 1,000 levels: the bindings clone and drop them, and the evaluation drops what
/// it gives a host function and what it takes back, without recursion (0.39 #40).
#[test]
fn bindings_and_host_values_drop_on_a_small_stack() {
    fn deep() -> serde_json::Value {
        let mut value = json!(1);
        for _ in 0..990 {
            value = serde_json::Value::Array(vec![value]);
        }
        value
    }
    fn depth(mut value: &serde_json::Value) -> usize {
        let mut depth = 0;
        while let Some(first) = value.as_array().and_then(|items| items.first()) {
            value = first;
            depth += 1;
        }
        depth
    }

    let run = || {
        // Cloned, replaced by a value and by a function, and dropped.
        let bindings = Bindings::new().var("x", deep()).var("y", deep());
        let copy = bindings.clone();
        assert_eq!(copy.get("x").map(depth), Some(990));
        let replaced = copy
            .var("x", 1)
            .function("y", HostFunction::new(0, |_, _| Ok(None)));
        assert_eq!(replaced.get("y"), None);
        drop(replaced);

        // A host function given a deep argument, returning a deep result, and calling a lambda
        // with a deep argument for a deep result.
        let echo = HostFunction::new(2, |args, call| {
            assert_eq!(args[0].as_ref().map(depth), Some(990));
            let lambda = call.function(1).expect("a function");
            let given = [Some(deep())];
            let back = lambda.call(&given)?.expect("a result");
            assert_eq!(depth(&back), 990);
            given.into_iter().flatten().for_each(jlens_core::drop_json);
            jlens_core::drop_json(back);
            Ok(Some(deep()))
        });
        let bindings = bindings.function("echo", echo);
        let result = Expression::compile("$count($echo($x, function($v) { $v }))")
            .unwrap()
            .evaluate(None, &bindings)
            .unwrap();
        assert_eq!(result, Some(json!(1)));
        drop(bindings);
    };
    on_small_stacks(run);
}

/// JSON text is read 1,000 levels deep, past the 127 of `serde_json`, which the JSON Schema of a
/// sample of 63 nested objects passes (0.41 #16); and what was read before an error, or a value
/// whose key comes again, is dropped without recursion.
#[test]
fn deep_text_is_read_on_a_small_stack() {
    use jlens_core::{drop_json, parse_json, parse_json_within};
    let run = || {
        for (open, close) in [("[", "]"), (r#"{"a":"#, "}"), (r#"[{"a":"#, "}]")] {
            // The levels that one of them adds.
            let each = open.matches(['[', '{']).count();
            let (open, close) = (open.repeat(1_000 / each), close.repeat(1_000 / each));
            let deep = format!("{open}1{close}");
            let value = parse_json(&deep).unwrap();
            assert_eq!(jlens_core::format_json(&value, false), deep);
            drop_json(value);
            assert!(parse_json(&format!("[{deep}]")).is_err());
            drop_json(parse_json_within(&format!("[{deep}]"), 1_001).unwrap());
            // Stopped at the last level, after the first item, and after the whole value.
            assert!(parse_json(&format!("{open}x")).is_err());
            assert!(parse_json(&format!("{deep} 1")).is_err());
            let inside =
                &deep[open.len() / (1_000 / each)..deep.len() - close.len() / (1_000 / each)];
            assert!(parse_json(&format!("[{inside},x]")).is_err());
            assert!(parse_json(&format!(r#"{{"a":{inside},"b":x}}"#)).is_err());
            let last = parse_json(&format!(r#"{{"a":{inside},"a":2}}"#)).unwrap();
            assert_eq!(last, json!({"a": 2}));
        }
        assert!(parse_json(&"[".repeat(100_000)).is_err());
    };
    on_small_stacks(run);
}

/// A document nests up to 1,000 levels, and so does a value an evaluation builds: their drops
/// recurse a hundred levels, which overflowed a thread of 256 KiB in debug builds under Linux
/// (about 2.5 KB a level), unless the stack left was short; past a few levels, they look at the
/// stack left too (0.39 #40).
#[test]
fn deep_documents_drop_on_a_small_stack() {
    let run = || {
        let arrays = format!("{}1{}", "[".repeat(990), "]".repeat(990));
        let objects = format!("{}1{}", r#"{"a":"#.repeat(990), "}".repeat(990));
        let mixed = format!("{}1{}", r#"[{"a":"#.repeat(495), "}]".repeat(495));
        for text in [&arrays, &objects, &mixed] {
            let document = Document::parse(text).unwrap();
            // Its levels, read through `parse_cut`, as the Python package reads them.
            let cut = Document::parse_cut(text, &Read::Whole).unwrap();
            let result = Expression::compile("$count([$])")
                .unwrap()
                .evaluate_document(&document, &Bindings::new(), &Options::new())
                .unwrap();
            assert_eq!(result, Some(json!(1)));
            drop((document, cut));
        }
        // An object built by the evaluation, 990 levels deep, dropped in it (an array
        // constructor would flatten `$v`, 0.40 #32).
        let result = Expression::compile(
            "($wrap := function($v, $n) { $n = 0 ? $v : $wrap({'a': $v}, $n - 1) }; \
             $count([$wrap(1, 990)]))",
        )
        .unwrap()
        .evaluate(None, &Bindings::new())
        .unwrap();
        assert_eq!(result, Some(json!(1)));
    };
    on_small_stacks(run);
}

/// Expressions as deep as the parser allows compile, and their syntax trees clone and drop, on a
/// small stack: the drops and clones of a tree's nodes, raw and processed, were the compiler's,
/// by recursion, which held about 500 levels (0.40 #9, found by `cargo xtask stack-check`).
#[test]
fn deep_syntax_trees_compile_clone_and_drop_on_a_small_stack() {
    let sources = [
        format!("{}1{}", "[".repeat(999), "]".repeat(999)),
        format!("{}1{}", "(".repeat(999), ")".repeat(999)),
        // A call counts two levels: the call and its arguments.
        format!("{}1{}", "$f(".repeat(499), ")".repeat(499)),
        format!("{}1{}", "{'a': ".repeat(999), "}".repeat(999)),
        format!("a{}", ".b".repeat(998)),
    ];
    for source in sources {
        let compiled = Expression::compile(&source).unwrap();
        on_small_stacks(move || {
            let again = Expression::compile(&source).unwrap();
            let json = serde_json::to_string(compiled.ast()).unwrap();
            drop((compiled.ast().clone(), json, again));
        });
    }
}

/// An audit tree as deep as it nests (`MAX_TREE_DEPTH`) clones on a small stack, and drops there
/// through `drop_tree` (0.40 #9): its derived clone recursed, as its drop does.
#[test]
fn deep_audit_trees_clone_on_a_small_stack() {
    let source = "($f := function($n) { $n ? $f($n - 1) + 1 : 0 }; $f(1000))";
    let expr = Expression::compile(source).unwrap();
    let (result, tree) = expr.evaluate_audited(
        None,
        &Bindings::new(),
        &Options::new(),
        &AuditOptions::full(),
    );
    assert_eq!(result.unwrap(), Some(json!(1000)));
    assert!(tree.truncated);
    let tree = std::sync::Arc::new(tree);
    let shared = tree.clone();
    on_small_stacks(move || jlens_core::audit::drop_tree((*shared).clone()));
    jlens_core::audit::drop_tree(std::sync::Arc::into_inner(tree).unwrap());
}

/// `Debug` writes what holds a tree or a value as deep as it nests on a small stack, in both of its
/// forms. The derived ones went down it by recursion, and the indented one (`{:#?}`, as `dbg!` writes
/// it) wrote each text through as many adapters as there were levels around it: over 10 s for an
/// expression of 2 KB (0.41 #21).
#[test]
fn deep_types_are_shown_on_a_small_stack() {
    use jlens_core::audit::{AuditLevel, CaptureLimits, drop_tree};
    /// The indented form is read at a quarter of the levels: it grows with their square, and the
    /// derived one overflowed there too.
    const INDENTED: usize = 250;
    /// What `Debug` writes has a `level` for each of the levels.
    fn shown(what: &dyn std::fmt::Debug, level: &str, levels: usize) {
        let text = match levels <= INDENTED {
            true => format!("{what:#?}"),
            false => format!("{what:?}"),
        };
        let told = text.matches(level).count();
        assert!(told >= levels, "{told} levels of {levels}: {text:.200}");
    }
    fn run() {
        for part in [1, 4] {
            for (open, inner, close, levels, node) in [
                ("[", "1", "]", 999, "items"),
                ("(", "1", ")", 999, "exprs"),
                // A call and a filter count two levels.
                ("$f(", "1", ")", 499, "args"),
                ("a[", "a", "]", 499, "stages"),
                ("{'a': ", "1", "}", 999, "pairs"),
                // An error found where the tree is deepest.
                ("[", "+", "]", 999, "items"),
            ] {
                let levels = levels / part;
                let source = format!("{}{inner}{}", open.repeat(levels), close.repeat(levels));
                let ast = jlens_core::parse_recover(&source);
                shown(&ast.root, node, levels);
                shown(&ast, node, levels);
                if let Ok(compiled) = Expression::compile(&source) {
                    assert_eq!(format!("{compiled:?}"), format!("Expression({source:?})"));
                }
            }

            let levels = 990 / part;
            for object in [false, true] {
                let level = if object { "{" } else { "[" };
                let input = nested(levels, object);
                let error = Expression::compile("$ - 1")
                    .unwrap()
                    .evaluate(Some(&input), &Bindings::new())
                    .unwrap_err();
                assert_eq!(error.code(), "T2001");
                shown(&error, level, levels);
                shown(&Document::new(&input), level, levels);
                shown(
                    &Bindings::new().var("x", nested(levels, object)),
                    level,
                    levels,
                );
                // The values that an audit captured, in its header, its nodes and its filters.
                let options = AuditOptions {
                    level: AuditLevel::Full,
                    limits: CaptureLimits {
                        max_depth: 1_000,
                        ..CaptureLimits::default()
                    },
                };
                let input = serde_json::Value::Array(vec![input]);
                let (result, tree) = Expression::compile("($[$ = 0]; $ = 1 ? 1 : $)")
                    .unwrap()
                    .evaluate_audited(Some(&input), &Bindings::new(), &Options::new(), &options);
                result.unwrap().into_iter().for_each(jlens_core::drop_json);
                shown(&tree.header, level, levels);
                shown(&tree, level, levels);
                drop_tree(tree);
                jlens_core::drop_json(input);
            }

            // An audit's nodes, which nest at most 250 levels (`MAX_TREE_DEPTH`).
            let source = "($f := function($n) { $n ? $f($n - 1) + 1 : 0 }; $f(1000))";
            let (_, tree) = Expression::compile(source).unwrap().evaluate_audited(
                None,
                &Bindings::new(),
                &Options::new(),
                &AuditOptions::full(),
            );
            let text = match part {
                1 => format!("{tree:?}"),
                _ => format!("{tree:#?}"),
            };
            assert!(text.matches("\"children\"").count() >= 249);
            drop_tree(tree);
        }
    }
    on_small_stacks(run);
}

/// The reads of an expression as deep as they nest are written as JSON and read back on a small
/// stack: both went down them on the thread's own (0.41 #21). They are compared and dropped on the
/// test's, as a debug build takes more than 128 KiB for it.
#[test]
fn deep_reads_are_written_and_read_on_a_small_stack() {
    use jlens_core::reads::MAX_DEPTH;
    let source = vec!["a"; MAX_DEPTH].join(".");
    let reads = Expression::compile(&source).unwrap().reads();
    for kib in [128, 256] {
        let given = reads.clone();
        let run = move || {
            let text = serde_json::to_string(&given).unwrap();
            let json = serde_json::to_value(&given).unwrap();
            let read: Reads = serde_json::from_str(&text).unwrap();
            (
                text,
                jlens_core::deserialize_json::<Reads>(json),
                read,
                given,
            )
        };
        let thread = std::thread::Builder::new().stack_size(kib << 10);
        let (text, of_json, of_text, _given) = thread.spawn(run).unwrap().join().unwrap();
        assert_eq!(text.matches("\"a\"").count(), MAX_DEPTH);
        assert!(of_text == reads && of_json.unwrap() == reads);
    }
}

/// An audit whose tree and values are as deep as they nest is read back from its JSON on a small
/// stack, and so is refused one that is no audit where it is deep (0.41 #18).
#[test]
fn deep_audits_are_read_back_on_a_small_stack() {
    use jlens_core::audit::{AuditLevel, AuditTree, CaptureLimits, MAX_TREE_DEPTH, drop_tree};
    let options = AuditOptions {
        level: AuditLevel::Full,
        limits: CaptureLimits {
            max_depth: 1_000,
            max_captured: 1 << 20,
            ..CaptureLimits::default()
        },
    };
    let mut texts = Vec::new();
    for object in [false, true] {
        let source = "($f := function($n) { $n ? $f($n - 1) + 1 : $count($$[$ = 0]) }; $f(200))";
        let input = serde_json::Value::Array(vec![nested(989, object)]);
        let expr = Expression::compile(source).unwrap();
        let (result, tree) =
            expr.evaluate_audited(Some(&input), &Bindings::new(), &Options::new(), &options);
        assert_eq!(result.unwrap(), Some(json!(200)));
        assert!(tree.truncated);
        texts.push(serde_json::to_string(&tree).unwrap());
        drop_tree(tree);
        jlens_core::drop_json(input);
    }
    // One that holds the sample of its last node's filter is as deep as an audit is.
    let node = |inside: &str| {
        format!(
            r#"{{"node":1,"kind":"block","span":{{"start":0,"end":1}},"source":"","outcome":"value"{inside}}}"#
        )
    };
    let header = r#""header":{"engine":"","expressionHash":"","inputHash":"","timestamp":"","durationMs":0.0,"steps":0,"level":"full""#;
    let value = format!("{}1{}", "[".repeat(1_000), "]".repeat(1_000));
    let filter = format!(
        r#","filters":[{{"node":1,"source":"","tested":1,"passed":0,"rejected":[{value}]}}]"#
    );
    let deepest = |levels: usize| {
        let around = node(r#","children":["#);
        let around = around.trim_end_matches('}');
        let tree = format!(
            "{}{}{}",
            around.repeat(levels),
            node(&filter),
            "]}".repeat(levels)
        );
        format!(r#"{{{header},"result":{value}}},"root":{tree},"nodeCount":1,"truncated":true}}"#)
    };
    texts.push(deepest(MAX_TREE_DEPTH - 1));
    // Refused: a level more, a value a level deeper, and what is deep in the place of each field.
    let mut refused = vec![deepest(MAX_TREE_DEPTH), deepest(100_000)];
    let deep = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    for levels in [1_100, 100_000] {
        let deep = deep(levels);
        let member = |name: &str| format!(r#","{name}":{deep}"#);
        for name in [
            "op",
            "operands",
            "undefinedOperands",
            "filters",
            "children",
            "error",
        ] {
            let (header, root) = (format!("{header}}}"), node(&member(name)));
            refused.push(format!(
                r#"{{{header},"root":{root},"nodeCount":1,"truncated":true}}"#
            ));
        }
        refused.push(format!(
            r#"{{{header}{}}},"nodeCount":1,"truncated":true}}"#,
            member("error")
        ));
        refused.push(format!(
            r#"{{{header}}},"root":{deep},"nodeCount":1,"truncated":true}}"#
        ));
        refused.push(format!(
            r#"{{{header}}},"nodeCount":{deep},"truncated":true}}"#
        ));
        refused.push(deep);
    }
    on_small_stacks(move || {
        for text in &texts {
            let read = AuditTree::from_json(text).unwrap();
            assert_eq!(&serde_json::to_string(&read).unwrap(), text);
            drop_tree(read);
        }
        for text in &refused {
            assert!(AuditTree::from_json(text).is_err(), "{:.300}", text);
        }
    });
}

/// An array of a hundred items whose level fails to read.
struct Broken;

/// The input of [`Broken`]: its array.
struct BrokenRoot(Rc<Broken>);

impl<'j> Sources<'j> for Broken {
    fn read(&self, _: u32, _: &mut Sink<'_, 'j>) -> Result<(), String> {
        Err("the level is gone".into())
    }

    fn length(&self, _: u32) -> Option<usize> {
        Some(100)
    }
}

impl<'j> Source<'j> for BrokenRoot {
    fn read(&self, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        sink.array_of(&self.0, 0);
        Ok(())
    }
}

/// An input array of two items: an array nested 985 levels deep, and [`Broken`]'s array, so
/// that what converts it to JSON has written the first when the second fails to read.
struct DeepThenBroken(Rc<Broken>);

/// The level of [`DeepThenBroken`]'s array.
struct DeepThenBrokenItems(Rc<Broken>);

impl<'j> Source<'j> for DeepThenBroken {
    fn read(&self, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        sink.array(DeepThenBrokenItems(self.0.clone()));
        Ok(())
    }
}

impl<'j> Source<'j> for DeepThenBrokenItems {
    fn read(&self, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        sink.json_members(&format!("[{}1{}]", "[".repeat(985), "]".repeat(985)))?;
        sink.array_of(&self.0, 0);
        Ok(())
    }
}

/// Items picked from a level that fails to read give its error, not a panic: past sixteen, too
/// many for its length to read alone, they read the level, which left no items (0.38 #14).
/// `$zip` counted the items its input told and then indexed past those it read (0.38 #23).
#[test]
fn items_picked_from_a_failed_level_give_its_error() {
    let input = BrokenRoot(Rc::new(Broken));
    for source in [
        "$[[0..19]]",
        "$[0]",
        "$count($[[0..50]])",
        "$zip($, [1, 2])",
    ] {
        let expr = Expression::compile(source).unwrap();
        let result = expr.evaluate_source(&input, &Bindings::new(), &Options::new());
        assert_eq!(result.unwrap_err().code(), "U1004", "{source}");
    }
}

/// A host function asking for a context whose level fails to read gets `None`, not the JSON
/// read before the failure (`[]` here), and the call fails with the level's error.
#[test]
fn a_host_function_gets_no_context_from_a_failed_level() {
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = seen.clone();
    let bindings = Bindings::new().function(
        "input",
        HostFunction::new(0, move |_, call| {
            let input = call.input();
            record.lock().unwrap().push(input.clone());
            Ok(input.or(Some(json!("none"))))
        }),
    );
    let input = BrokenRoot(Rc::new(Broken));
    let expr = Expression::compile("$input()").unwrap();
    let result = expr.evaluate_source(&input, &bindings, &Options::new());
    assert_eq!(result.unwrap_err().code(), "U1004");
    assert_eq!(*seen.lock().unwrap(), vec![None]);
}

/// Builds how deep a value nests, which drops without recursion.
struct Levels;

impl Builder for Levels {
    type Value = usize;
    type Array = usize;
    type Object = usize;

    fn null(&mut self) -> usize {
        0
    }
    fn bool(&mut self, _: bool) -> usize {
        0
    }
    fn number(&mut self, _: f64) -> usize {
        0
    }
    fn string(&mut self, _: &str) -> usize {
        0
    }
    fn array(&mut self, _: usize) -> usize {
        1
    }
    fn push(&mut self, array: &mut usize, item: usize) {
        *array = (*array).max(item + 1);
    }
    fn end_array(&mut self, array: usize) -> usize {
        array
    }
    fn object(&mut self, _: usize) -> usize {
        1
    }
    fn insert(&mut self, object: &mut usize, _: &str, value: usize) {
        *object = (*object).max(value + 1);
    }
    fn end_object(&mut self, object: usize) -> usize {
        object
    }
}

/// Runs `f` with about `left` bytes of the stack left, on a segment of 1 MiB when the thread's
/// stack has less.
fn with_stack_left<R>(left: usize, f: &mut dyn FnMut() -> R) -> R {
    fn down<R>(left: usize, f: &mut dyn FnMut() -> R) -> R {
        let frame = std::hint::black_box([0u8; 1024]);
        let result = match jlens_core::stack::remaining() {
            Some(remaining) if remaining > left + 4096 => down(left, f),
            _ => f(),
        };
        std::hint::black_box(&frame);
        result
    }
    jlens_core::stack::with_headroom(1 << 20, || down(left, f)).unwrap()
}

/// A value 990 levels deep on the ways out of an error, on a thread of 128 KiB (0.40 #32):
/// an error that carries it serializes, and the JSON a host function's context or a function
/// it calls back converted before a level failed to read, or before it grew past the size
/// limit, is dropped; `serde_json` does each by recursion. The host functions first take the
/// stack down to what they are told is left (in KiB), as the C API calls one on a thread's own
/// stack once 256 KiB are left: the evaluation of a small thread runs on a segment `grow` made,
/// which held the drops. A value written within the limit is dropped where its level is, which
/// `grow` keeps 128 KiB above at most 16 levels up.
#[test]
fn deep_values_on_the_ways_out_of_an_error_on_a_small_stack() {
    // An object: an array constructor flattens an array that an expression gives.
    let wrap = "$wrap := function($v, $n) { $n = 0 ? $v : $wrap({'a': $v}, $n - 1) }";
    let run = move || {
        let mut deep = json!(1);
        for _ in 0..990 {
            deep = serde_json::Value::Array(vec![deep]);
        }
        let error = Expression::compile("$ - 1")
            .unwrap()
            .evaluate(Some(&deep), &Bindings::new())
            .unwrap_err();
        let text = serde_json::to_string(&error).unwrap();
        jlens_core::drop_json(deep);
        assert!(text.starts_with(r#"{"code":"T2001","position":3,"#));
        let end = r#"]]]],"token":"-","message":"The left side of the \"-\" operator must evaluate to a number"}"#;
        assert!(text.ends_with(end));
        assert_eq!(text.matches('[').count(), 990);
        drop(error);

        let kib = |arg: &Option<serde_json::Value>| {
            arg.as_ref().and_then(serde_json::Value::as_u64).unwrap() as usize * 1024
        };
        let bindings = Bindings::new()
            .function(
                "input",
                HostFunction::new(1, move |args, call| {
                    Ok(with_stack_left(kib(&args[0]), &mut || call.input()))
                }),
            )
            .function(
                "call",
                HostFunction::new(2, move |args, call| {
                    let f = call.function(0).expect("a function");
                    with_stack_left(kib(&args[1]), &mut || f.call(&[]))
                }),
            )
            .function(
                "pass",
                HostFunction::new(2, move |args, call| {
                    let f = call.function(0).expect("a function");
                    let mut deep = json!(1);
                    for _ in 0..990 {
                        deep = serde_json::Value::Array(vec![deep]);
                    }
                    let passed = [Some(deep)];
                    let result = with_stack_left(kib(&args[1]), &mut || f.call(&passed));
                    passed.into_iter().flatten().for_each(jlens_core::drop_json);
                    result
                }),
            )
            // The two that write as they go: an argument, and the result of a call back.
            .function(
                "argument",
                HostFunction::from_call(2, move |call| {
                    let left = kib(&call.argument_to(1, &mut Rebuilt)?);
                    let levels = with_stack_left(left, &mut || call.argument_to(0, &mut Levels))?;
                    Ok(levels.map(|levels| json!(levels)))
                }),
            )
            .function(
                "result",
                HostFunction::new(2, move |args, call| {
                    let f = call.function(0).expect("a function");
                    let written = &mut || f.call_to(&[], &mut Levels);
                    let levels = with_stack_left(kib(&args[1]), written)?;
                    Ok(levels.map(|levels| json!(levels)))
                }),
            );
        let input = DeepThenBroken(Rc::new(Broken));
        for (source, options, code) in [
            // The input `[deep, the broken array]`, as a context and as a lambda's result.
            ("$input(48)".to_owned(), Options::new(), "U1004"),
            ("$argument($, 24)".to_owned(), Options::new(), "U1004"),
            (
                "($b := $; $result(function() { $b }, 24))".to_owned(),
                Options::new(),
                "U1004",
            ),
            (
                "($b := $; $call(function() { $b }, 48))".to_owned(),
                Options::new(),
                "U1004",
            ),
            // A lambda's result whose second item, or field, is past the limit, the first
            // written.
            (
                format!(
                    "({wrap}; $call(function() {{ {{'d': $wrap(1, 985), 's': $pad('', 9000, 'x')}} }}, 136))"
                ),
                Options::new().max_result_size(7_000),
                "U1001",
            ),
            (
                format!(
                    "({wrap}; $call(function() {{ [$wrap(1, 985), $pad('', 9000, 'x')] }}, 136))"
                ),
                Options::new().max_result_size(7_000),
                "U1001",
            ),
        ] {
            let expr = Expression::compile(&source).unwrap();
            let result = expr.evaluate_source(&input, &bindings, &options);
            assert_eq!(result.unwrap_err().code(), code, "{source}");
        }
        // The conversions of a call back, with less left than the 16 levels between two looks at
        // the stack take: its argument, and the context above, overflowed it (0.40 #41).
        let expr = Expression::compile("$pass(function($v) { $count($v) }, 24)").unwrap();
        let result = expr.evaluate_source(&input, &bindings, &Options::new());
        assert_eq!(result.unwrap(), Some(json!(1)));
        for source in [
            "$argument($wrap(1, 985), 24)",
            "$result(function() { $wrap(1, 985) }, 24)",
        ] {
            let expr = Expression::compile(&format!("({wrap}; {source})")).unwrap();
            let result = expr.evaluate(None, &bindings);
            assert_eq!(result.unwrap(), Some(json!(985)), "{source}");
        }
    };
    on_small_stacks(run);
}

/// A function called back recurses as deep as the evaluation may, whatever stack the host
/// function calls it on (0.40 #52). The evaluator compares addresses with the floor of the
/// segment it runs on; a call back made with little of the stack left runs on a new segment, and
/// a host function may have moved to one of its own, while the floor stayed the one of the stack
/// the evaluation had left: on a segment above it no node looked for room again, and 12,000
/// levels ended the process. The floor of the stack the host function was called on comes back
/// however the call back ends: with its result, an error or a panic the host function catches.
#[test]
fn a_function_called_back_recurses_on_any_stack() {
    let kib = |arg: &Option<serde_json::Value>| {
        arg.as_ref().and_then(serde_json::Value::as_u64).unwrap() as usize * 1024
    };
    let run = move || {
        let bindings = Bindings::new()
            // `$call($f, $left)`: what `$f` gives, called with `$left` KiB of the stack left.
            .function(
                "call",
                HostFunction::new(2, move |args, call| {
                    let f = call.function(0).expect("a function");
                    with_stack_left(kib(&args[1]), &mut || f.call(&[]))
                }),
            )
            // `$caught($f, $left)`: how that call ended, whatever it was.
            .function(
                "caught",
                HostFunction::new(2, move |args, call| {
                    let f = call.function(0).expect("a function");
                    let ended = with_stack_left(kib(&args[1]), &mut || {
                        let call = std::panic::AssertUnwindSafe(|| f.call(&[]));
                        std::panic::catch_unwind(call)
                    });
                    Ok(Some(match ended {
                        Ok(Ok(_)) => json!("result"),
                        Ok(Err(e)) => json!(e.code()),
                        Err(_) => json!("panic"),
                    }))
                }),
            )
            // Without the message of a panic nobody expected.
            .function(
                "panic",
                HostFunction::new(0, |_, _| std::panic::resume_unwind(Box::new("expected"))),
            );
        let deep = "$deep := function($n, $end) { $n = 0 ? $end() : 1 + $deep($n - 1, $end) }; \
                    $zero := function() { 0 }";
        // With 512 KiB left the call back runs on the host function's stack, with 32 on a new
        // segment.
        for left in [32, 512] {
            for (source, expected) in [
                (
                    format!("$call(function() {{ $deep(12000, $zero) }}, {left})"),
                    json!(12_000),
                ),
                // The evaluation goes on recursing on the stack it had, after each ending.
                (
                    format!(
                        "[$caught($zero, {left}), $deep(12000, $zero), \
                         $caught(function() {{ $deep(100, function() {{ $error('no') }}) }}, {left}), \
                         $deep(12000, $zero), \
                         $caught(function() {{ $deep(100, $panic) }}, {left}), \
                         $deep(12000, $zero)]"
                    ),
                    json!(["result", 12_000, "D3137", 12_000, "panic", 12_000]),
                ),
                // A call back at the bottom of another's recursion, which goes on after it.
                (
                    format!(
                        "$call(function() {{ \
                             $deep(3000, function() {{ \
                                 $call(function() {{ $deep(4000, $zero) }}, {left}) \
                             }}) + $deep(6000, $zero) \
                         }}, {left})"
                    ),
                    json!(13_000),
                ),
            ] {
                let expr = Expression::compile(&format!("({deep}; {source})")).unwrap();
                let result = expr.evaluate(None, &bindings);
                assert_eq!(result.unwrap(), Some(expected), "{source}");
            }
        }
    };
    // The segments of the first two threads are on one side of their stacks, above on Windows and
    // below under Linux, whose systems give the lowest and the highest room that fits. Those of
    // the third are on the other, in the room of a thread as large, made before it and ended (at
    // 48 MiB, glibc keeps no stack for the next thread). A floor not taken fails above the
    // stack, and one not put back below it.
    let thread = |stack: usize| std::thread::Builder::new().stack_size(stack);
    for (stack, room_left) in [(256 << 10, false), (8 << 20, false), (48 << 20, true)] {
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let before = room_left.then(|| thread(stack).spawn(move || ended.recv()).unwrap());
        let step = Arc::new(std::sync::Barrier::new(2));
        let evaluation = thread(stack)
            .spawn({
                let step = Arc::clone(&step);
                move || {
                    step.wait();
                    step.wait();
                    run();
                }
            })
            .unwrap();
        // The thread has what it needs to run before the room is given back.
        step.wait();
        drop(end);
        if let Some(before) = before {
            before.join().unwrap().unwrap_err();
        }
        step.wait();
        evaluation.join().unwrap();
    }
}

/// A host function that calls a function back and catches its error can go on calling: the
/// error gave back no depth, so a false `D1011` came at the 197th call under `max_depth(200)`
/// (0.38 #23). So does a panic it catches (0.40 #52).
#[test]
fn a_caught_error_gives_its_depth_back() {
    let bindings = Bindings::new()
        .function(
            "try",
            HostFunction::new(1, |_, call| match call.function(0) {
                Some(f) => {
                    let call = std::panic::AssertUnwindSafe(|| f.call(&[]));
                    Ok(Some(match std::panic::catch_unwind(call) {
                        Ok(Ok(_)) => json!("result"),
                        Ok(Err(e)) => json!(e.code()),
                        Err(_) => json!("panic"),
                    }))
                }
                None => Ok(None),
            }),
        )
        .function(
            "panic",
            HostFunction::new(0, |_, _| std::panic::resume_unwind(Box::new("expected"))),
        );
    for (fails, ending) in [("$undefined()", "T1006"), ("$panic()", "panic")] {
        let source = format!("[1..1000].$try(function() {{ 1 + {fails} }}){{$: $count($)}}");
        let expr = Expression::compile(&source).unwrap();
        let options = Options::new().max_depth(200);
        let result = expr.evaluate_with(None, &bindings, &options);
        assert_eq!(result.unwrap(), Some(json!({ending: 1000})), "{fails}");
    }
}

/// The fields a result leaves out, functions and undefined, count against the limits as its
/// JSON is written: an object of a thousand functions held 2^16 times wrote 2^16 bytes in
/// 390 ms under a timeout of 10 ms (0.38 #23). A step stands for `Visits::PER_STEP` of them,
/// 64,000 here.
#[test]
fn fields_left_out_of_a_result_count_against_the_limits() {
    let build = "$o := $merge([1..1000].{$string($): function() { 1 }}); \
                 $d := function($x, $n) { $n = 0 ? $x : $d([$x, $x], $n - 1) }";
    let options = Options::new().max_steps(50_000);
    let count = Expression::compile(&format!("({build}; $count($d($o, 16)))")).unwrap();
    let result = count.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap(), Some(json!(65_536)));
    let written = Expression::compile(&format!("({build}; $d($o, 16))")).unwrap();
    let result = written
        .evaluate_with(None, &Bindings::new(), &options)
        .map(|_| ());
    assert_eq!(result.unwrap_err().code(), "U1006");
    // A host function's arguments, and the result of a function it calls back.
    let bindings = functions();
    for call in ["$echo($d($o, 16))", "$apply(function() { $d($o, 16) })"] {
        let expr = Expression::compile(&format!("({build}; {call})")).unwrap();
        let result = expr.evaluate_with(None, &bindings, &options);
        assert_eq!(result.unwrap_err().code(), "U1006", "{call}");
    }
}

/// `$zip` counts the tuples it builds against the limits: fifty arguments of 50,000 items ran
/// 78 ms under a timeout of 5 ms (0.38 #23).
#[test]
fn zip_counts_its_tuples_against_the_limits() {
    let args = vec!["$a"; 50].join(", ");
    let source = format!("($a := [1..50000]; $count($zip({args})))");
    let expr = Expression::compile(&source).unwrap();
    // A step stands for `Visits::PER_STEP` items of the tuples, 2,441 here.
    let options = Options::new().max_steps(2_000);
    let result = expr.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap_err().code(), "U1006");
    let options = Options::new().timeout(Duration::from_millis(1));
    let result = expr.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap_err().code(), "D1012");
    let options = Options::new().max_steps(10_000_000);
    let result = expr.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap(), Some(json!(50_000)));
}

/// The code of the error `source` gives under `options`, or `None` when it succeeds.
fn code_under(
    source: &str,
    input: Option<&serde_json::Value>,
    options: &Options,
) -> Option<String> {
    let expr = Expression::compile(source).unwrap();
    let result = expr.evaluate_with(input, &Bindings::new(), options);
    result.err().map(|e| e.code().to_owned())
}

/// Work that ran past the step limit, uncounted, now counts against it (0.38 #31). Each case
/// succeeded under the limit it fails under here, most of them in tens or hundreds of
/// milliseconds, and succeeds under the larger one.
#[test]
fn the_core_counts_its_work_fourth_pass() {
    let numbers = json!((0..200_000).collect::<Vec<u32>>());
    let optional = "n?".repeat(50_000);
    let args = vec!["1"; 300].join(", ");
    // A signature's table of 50,000 parameters by 301 arguments ran 2.8 s under 500 steps.
    let signature = format!("function($a)<{optional}>{{$a}}({args}, 'x')");
    let cases: Vec<(String, Option<&serde_json::Value>, u64, Option<&str>)> = vec![
        (signature, None, 500, Some("T0410")),
        // The items of an `a<n>` argument, each a visit.
        ("$sum($)".into(), Some(&numbers), 100, None),
        // The items and fields a result writes: an array held 2^18 times, 2^20 items.
        (
            "($d := function($x, $n) { $n = 0 ? $x : $d([$x, $x], $n - 1) }; $d([1, 1], 18))"
                .into(),
            None,
            500,
            None,
        ),
        // A replacement's `$`s: 200,000 `$1` with no group wrote nothing for 2.3 s.
        (
            "$length($replace($pad('', 50, 'a'), /a/, $pad('', 200000, '$1')))".into(),
            None,
            100,
            None,
        ),
        // Distinct items, and the parts of a split by a string.
        ("$count($distinct($))".into(), Some(&numbers), 100, None),
        (
            "$count($split($pad('', 500000, 'a'), ''))".into(),
            None,
            100,
            None,
        ),
        // The numbers a predicate gives, the items `in` compares and those of a range.
        (
            "($nums := [100000..200000]; $count([1..100][($; $nums)]))".into(),
            None,
            500,
            None,
        ),
        (
            "($a := $; [1..50].(-1 in $a))[0]".into(),
            Some(&numbers),
            1_000,
            None,
        ),
        ("$count([1..200000])".into(), None, 100, None),
        // What a transform's update stores is walked for each match.
        (
            "($big := [1..200000]; $count([1..20].({}) ~> |$|{'x': $big}|))".into(),
            None,
            500,
            None,
        ),
    ];
    let mut wrong = Vec::new();
    for (source, input, steps, otherwise) in &cases {
        let under = code_under(source, *input, &Options::new().max_steps(*steps));
        let over = code_under(source, *input, &Options::new().max_steps(100 * steps));
        if under.as_deref() != Some("U1006") || over.as_deref() != *otherwise {
            wrong.push(format!("{source:.80}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// An order-by allocates the keys of a term as far as the comparisons reach, past 4,096: twenty
/// tied terms over a million items took 511 MB under 1,100 steps, as the first comparison reached
/// every term, where the range's array now dominates (0.38 #31). The range takes 977 of them.
#[test]
fn an_order_by_allocates_its_keys_within_the_steps() {
    let terms = vec!["1"; 20].join(", ");
    let source = format!("[1..1000000]^({terms})");
    let options = Options::new().max_steps(1_100);
    assert_eq!(
        code_under(&source, None, &options).as_deref(),
        Some("U1006")
    );
    // Ties go to the next terms, whose keys are kept as they are reached.
    let source =
        "[{'a': 1, 'b': 3}, {'a': 0, 'b': 9}, {'a': 1, 'b': 2}, {'a': 1, 'b': 1}]^(a, b).b";
    let expr = Expression::compile(source).unwrap();
    assert_eq!(
        expr.evaluate(None, &Bindings::new()).unwrap(),
        Some(json!([9, 1, 2, 3]))
    );
}

/// A constant predicate counts the items its positions select, as one evaluated for each item
/// does: `[1][$z]` with twenty zeros gave twenty items under a limit of ten, and `U1001` in an
/// audit (0.38 #31).
#[test]
fn a_constant_filter_checks_the_array_length() {
    let input = json!({"z": vec![0; 20]});
    let options = Options::new().max_array_length(10);
    let expr = Expression::compile("($z := z; [1][$z])").unwrap();
    let plain = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
    assert_eq!(plain.unwrap_err().code(), "U1001");
    let (audited, _) = expr.evaluate_audited(
        Some(&input),
        &Bindings::new(),
        &options,
        &AuditOptions::full(),
    );
    assert_eq!(audited.unwrap_err().code(), "U1001");
    let options = Options::new().max_array_length(20);
    let plain = expr.evaluate_with(Some(&input), &Bindings::new(), &options);
    assert_eq!(plain.unwrap(), Some(json!(vec![1; 20])));
}

/// A partial application of a host function holds a place for each of its parameters, within
/// `max_array_length`: an arity of `usize::MAX`, which the Wasm package read from a function's
/// `length` of `Infinity`, overflowed the capacity of a vector (0.38 #33).
#[test]
fn a_partial_application_checks_the_array_length() {
    let expr = Expression::compile("$f(?)(5)").unwrap();
    let options = Options::new().max_array_length(10);
    for (arity, expected) in [(usize::MAX, Err("U1001")), (11, Err("U1001")), (10, Ok(5))] {
        let bindings =
            Bindings::new().function("f", HostFunction::new(arity, |args, _| Ok(args[0].clone())));
        let result = expr.evaluate_with(None, &bindings, &options);
        let result = result.map(|v| v.unwrap()).map_err(|e| e.code().to_owned());
        assert_eq!(
            result,
            expected.map(|n| json!(n)).map_err(str::to_owned),
            "{arity}"
        );
    }
}

/// The list of a match's groups is an array the evaluation builds: twelve groups came out under a
/// limit of five (0.40 #70). A function that builds none, as it searches with a literal, checks
/// none.
#[test]
fn the_groups_of_a_match_check_the_array_length() {
    let re = format!("/{}a/", "()".repeat(12));
    let code = |source: &str, most: usize| {
        let options = Options::new().max_array_length(most);
        Expression::compile(source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), &options)
            .map_err(|e| e.code().to_owned())
            .err()
    };
    for source in [
        format!("$match('ba', {re})"),
        format!("{re}('ba')"),
        format!("$match('ba', function($s){{ {re}($s) }})"),
        format!("$replace('ba', {re}, function($m){{ $m.match }})"),
    ] {
        assert_eq!(code(&source, 11).as_deref(), Some("U1001"), "{source}");
        assert_eq!(code(&source, 12), None, "{source}");
    }
    for source in [
        format!("$contains('ba', {re})"),
        format!("$replace('ba', {re}, '$12')"),
        format!("$split('ba', {re})"),
    ] {
        assert_eq!(code(&source, 11), None, "{source}");
    }
}

/// Built-ins check the size limits before they allocate their results, which were checked once
/// built (0.38 #31).
#[test]
fn built_ins_check_the_size_limits_before_they_allocate() {
    let items = json!((0..100_000).collect::<Vec<u32>>());
    let fields: serde_json::Map<String, serde_json::Value> =
        (0..1_000).map(|i| (i.to_string(), json!(i))).collect();
    let object = json!(fields);
    let control = json!("\u{1}".repeat(400));
    let accented = json!("\u{e9}".repeat(800));
    let iota = json!("\u{390}".repeat(250));
    let nested = json!([[[[[[[[[[1]]]]]]]]]]);
    let ten = Options::new().max_array_length(10);
    let strings = |n| Options::new().max_string_length(n);
    let cases: Vec<(&str, &serde_json::Value, Options)> = vec![
        ("$zip($, $)", &items, ten.clone()),
        ("$append($, $)", &items, ten.clone()),
        ("$reverse($)", &items, ten.clone()),
        ("$shuffle($)", &items, ten.clone()),
        ("$keys($)", &object, ten.clone()),
        ("$spread($)", &object, ten.clone()),
        ("$keys([$, {'x': 1}])", &object, ten.clone()),
        // The tuples of `$zip` are counted before the steps they take.
        ("$zip($, $)", &items, ten.clone().max_steps(100)),
        // Strings that grow: escapes, indents, percent-encoding, Base64 and another case.
        ("$string([$])", &control, strings(1_000)),
        ("$string({$: 1})", &control, strings(1_000)),
        ("$string($, true)", &nested, strings(40)),
        ("$encodeUrlComponent($)", &control, strings(1_000)),
        ("$encodeUrl($)", &control, strings(1_000)),
        ("$base64encode($)", &accented, strings(1_000)),
        ("$base64decode($base64encode($))", &accented, strings(1_100)),
        ("$uppercase($)", &iota, strings(1_000)),
    ];
    let mut wrong = Vec::new();
    for (source, input, options) in &cases {
        let code = code_under(source, Some(input), options);
        if code.as_deref() != Some("U1001") {
            wrong.push(format!("{source}: {code:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    // A string whose case takes fewer bytes, as the Kelvin sign's lower case, fits.
    let kelvin = json!("\u{212a}".repeat(500));
    assert_eq!(
        code_under("$lowercase($)", Some(&kelvin), &strings(1_000)),
        None
    );
    assert_eq!(
        code_under("$lowercase($)", Some(&iota), &strings(1_000)),
        None
    );
}

/// A transform that deletes several fields removes them in one pass, keeping the others in their
/// order: a shift for each took the fields times the keys (0.38 #31).
#[test]
fn a_transform_deletes_its_fields_in_one_pass() {
    let source = "$merge([1..6000].{$string($): $}) ~> |$|{}, [1..5999].$string()|";
    let expr = Expression::compile(source).unwrap();
    let options = Options::new().max_steps(100_000);
    let result = expr.evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap(), Some(json!({"6000": 6000})));
    let expr =
        Expression::compile("{'a': 1, 'b': 2, 'c': 3, 'd': 4} ~> |$|{}, ['c', 'a', 'x', 'c']|")
            .unwrap();
    let result = expr.evaluate(None, &Bindings::new()).unwrap().unwrap();
    assert_eq!(serde_json::to_string(&result).unwrap(), r#"{"b":2,"d":4}"#);
}

/// The filters of the nodes an audit drops past its limit go to their parent, one for each
/// predicate: the root of `[1..12000].([1][false])` gathered 9,501 of one predicate beside a
/// truncated tree (0.38 #31). The items they tested are all counted.
#[test]
fn an_audit_gathers_one_filter_per_predicate_past_its_limit() {
    let expr = Expression::compile("[1..12000].([1][false])").unwrap();
    let (result, audit) = expr.evaluate_audited(
        None,
        &Bindings::new(),
        &Options::new(),
        &AuditOptions::full(),
    );
    assert_eq!(result.unwrap(), None);
    assert!(audit.truncated);
    fn tested(node: &jlens_core::audit::AuditNode) -> usize {
        node.filters.iter().map(|f| f.tested).sum::<usize>()
            + node.children.iter().map(tested).sum::<usize>()
    }
    let root = audit.root.unwrap();
    assert_eq!(root.filters.len(), 1);
    assert_eq!(tested(&root), 12_000);
}

/// An array of objects read from a source, one of which fails to read.
struct Items {
    me: std::rc::Weak<Items>,
    len: u32,
    broken: u32,
}

/// The input of [`Items`]: `{"items": [...]}`, its level 0.
struct ItemsRoot(Rc<Items>);

impl<'j> Sources<'j> for Items {
    fn read(&self, index: u32, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        let me = self.me.upgrade().unwrap();
        match index {
            0 => {
                sink.key("items");
                sink.array_of(&me, 1);
                Ok(())
            }
            1 => {
                for i in 0..self.len {
                    sink.object_of(&me, i + 2);
                }
                Ok(())
            }
            i if i == self.broken + 2 => Err("the level is gone".into()),
            _ => {
                sink.key("p");
                sink.number(1.0);
                sink.key("c");
                sink.string("x");
                Ok(())
            }
        }
    }

    fn length(&self, index: u32) -> Option<usize> {
        Some(match index {
            0 => 1,
            1 => self.len as usize,
            _ => 2,
        })
    }
}

impl<'j> Source<'j> for ItemsRoot {
    fn read(&self, sink: &mut Sink<'_, 'j>) -> Result<(), String> {
        sink.object_of(&self.0, 0);
        Ok(())
    }
}

/// An aggregate's fast path reads no item past the steps left: it read every item before it
/// counted them, so that a level past them that failed to read gave `U1004` where the general
/// path gives `U1006` (0.38 #31).
#[test]
fn an_aggregate_reads_no_item_past_the_steps() {
    let input = ItemsRoot(Rc::new_cyclic(|me| Items {
        me: me.clone(),
        len: 5_000,
        broken: 3_000,
    }));
    for source in [
        "$sum(items.p)",
        "$count(items.p)",
        "$count(items[c = 'x'])",
        "items.p",
    ] {
        let expr = Expression::compile(source).unwrap();
        let options = Options::new().max_steps(100);
        let result = expr.evaluate_source(&input, &Bindings::new(), &options);
        assert_eq!(result.unwrap_err().code(), "U1006", "{source}");
        let result = expr.evaluate_source(&input, &Bindings::new(), &Options::new());
        assert_eq!(result.unwrap_err().code(), "U1004", "{source}");
    }
}

/// Bulk work that ran past the limits, uncounted, now counts against them (0.39 #14): copies of
/// arrays, tuples, a group-by's items, the values of `*`, the keys of one object and the bytes
/// that reading a rope of `&` copies. Each case succeeded under the limit it fails under here,
/// and succeeds under the larger one.
#[test]
fn the_core_counts_its_work_fifth_pass() {
    let numbers = json!((0..200_000).collect::<Vec<u32>>());
    let fields: serde_json::Map<String, serde_json::Value> =
        (0..200_000).map(|i| (format!("k{i}"), json!(i))).collect();
    let object = serde_json::Value::Object(fields);
    // A rope of 4 MiB, each comparison reading two of them.
    let ropes = "($d := function($s, $n) { $n = 0 ? $s : $d($s & $s, $n - 1) }; \
                 $h := $d('a', 22); $count([$h & '1', $h & '2'].($ = ($h & 'x'))))";
    let cases: Vec<(&str, Option<&serde_json::Value>, u64)> = vec![
        // The items an array constructor copies, and those a step flattens.
        ("($a := $; $count([$a, $a, $a, $a]))", Some(&numbers), 100),
        ("($a := $; $count([1..4].$a))", Some(&numbers), 100),
        // The tuples a step makes, and the items of a group-by with no pairs.
        ("($a := $; $count([1]@$y.$a))", Some(&numbers), 100),
        ("($a := $; $a{})", Some(&numbers), 100),
        // The values of `*`, and the keys of one object read again and again.
        ("$count($.*)", Some(&object), 100),
        ("$sum([1..10].$count($keys($$)))", Some(&object), 100),
        (ropes, None, 400),
    ];
    let mut wrong = Vec::new();
    for (source, input, steps) in &cases {
        let under = code_under(source, *input, &Options::new().max_steps(*steps));
        let over = code_under(source, *input, &Options::new().max_steps(100 * steps));
        if under.as_deref() != Some("U1006") || over.is_some() {
            wrong.push(format!("{source:.80}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// `$sort` checks the size limit before it copies the items, and `$map` allocates no more room
/// than the steps and the size limit allow (0.39 #14).
#[test]
fn sort_and_map_check_their_size_before_they_copy() {
    let numbers = json!((0..200_000).collect::<Vec<u32>>());
    let options = Options::new().max_steps(5).max_array_length(10);
    let code = code_under("$sort($)", Some(&numbers), &options);
    assert_eq!(code.as_deref(), Some("U1001"));
    let code = code_under("$map($, function($x) { $x })", Some(&numbers), &options);
    assert_eq!(code.as_deref(), Some("U1006"));
}

/// Text read or copied past the limits, uncounted, now counts against them (0.39 #41): the
/// strings `$join` copies, those `$sort` compares and `$distinct` hashes, the joined strings of
/// a result made as it is written, and the text `$eval` parses. Each case succeeded under the
/// limit it fails under here, and succeeds under the larger one.
#[test]
fn the_core_counts_its_work_sixth_pass() {
    // `$h` is a rope of 1 MiB, or of 4 MiB in `$H`, made by templates as `&` makes it.
    let ropes = "$d := function($s, $n) { $n = 0 ? $s : $d(«{$s}{$s}», $n - 1) }; \
                 $h := $d('a', 20); $H := $d('a', 22)";
    let with = |tail: &str| format!("({ropes}; {tail})");
    let cases: Vec<(String, u64)> = vec![
        (with("$count([$join([1..20].($h & $string($)))])"), 400),
        (with("$count($sort([1..30].($h & $string($))))"), 400),
        (with("$count($distinct([1..30].($h & $string($))))"), 400),
        (with("[$H & '1', $H & '2', $H & '3', $H & '4']"), 400),
        ("$eval('/*' & $pad('', 50000) & '*/ 1')".to_owned(), 40),
    ];
    let mut wrong = Vec::new();
    for (source, steps) in &cases {
        let under = code_under(source, None, &Options::new().max_steps(*steps));
        let over = code_under(source, None, &Options::new().max_steps(100 * steps));
        if under.as_deref() != Some("U1006") || over.is_some() {
            wrong.push(format!("{source:.120}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Bulk work of the transform and the built-ins that ran past the limits, uncounted, now counts
/// against them (0.39 #42): the fields a transform merges and those one removal shifts, the
/// copies of `$reverse`, `$shuffle` and `$append`, `$sum` and its kin through a partial
/// application, `$parseInteger`'s words, `$pad`'s padding and a long signature. Each case
/// succeeded under the limit it fails under here, and succeeds under the larger one.
#[test]
fn the_core_counts_its_work_seventh_pass() {
    let numbers = json!((0..100_000).collect::<Vec<u32>>());
    let wide = |n: usize| {
        let fields: serde_json::Map<String, serde_json::Value> =
            (0..n).map(|i| (format!("k{i}"), json!(1))).collect();
        serde_json::Value::Object(fields)
    };
    let merged = json!({"big": wide(20_000)});
    let removed = wide(50_000);
    let params = "n?".repeat(10_000);
    let signature = format!("($f := function() <{params}> {{ 1 }}; $count([1..100].$f()))");
    let cases: Vec<(&str, Option<&serde_json::Value>, u64)> = vec![
        (
            "($count([1..50].{'a': 1} ~> | $ | $$.big |))",
            Some(&merged),
            500,
        ),
        (
            "($i := 0; $ ~> | ($c := $; [1..40].$c) | {}, ('k' & ($i := $i + 1)) |; 1)",
            Some(&removed),
            600,
        ),
        ("$sum([1..20].$count($reverse($$)))", Some(&numbers), 300),
        ("$sum([1..20].$count($shuffle($$)))", Some(&numbers), 300),
        ("$sum([1..20].$count($append($$, $$)))", Some(&numbers), 300),
        ("($s := $sum(?); $sum([1..20].$s($$)))", Some(&numbers), 300),
        ("($m := $max(?); $sum([1..20].$m($$)))", Some(&numbers), 300),
        (
            "($a := $average(?); $sum([1..20].$a($$)))",
            Some(&numbers),
            300,
        ),
        (
            "($s := $pad('', 100000, ' '); $count([1..20].$parseInteger($s, 'w')))",
            None,
            150,
        ),
        ("$count([1..10].$pad('', 400000, 'a'))", None, 100),
        (&signature, None, 500),
    ];
    let mut wrong = Vec::new();
    for (source, input, steps) in &cases {
        let under = code_under(source, *input, &Options::new().max_steps(*steps));
        let over = code_under(source, *input, &Options::new().max_steps(100 * steps));
        if under.as_deref() != Some("U1006") || over.is_some() {
            wrong.push(format!("{source:.80}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

thread_local! {
    /// The items a [`Numbers`] source was asked for alone.
    static ITEMS_ASKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The input: an array of a thousand numbers, which answers an item asked alone by reading
/// itself whole.
struct NumbersInput;
struct Numbers;

impl<'a> Source<'a> for NumbersInput {
    fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        sink.array(Numbers);
        Ok(())
    }
}

impl<'a> Source<'a> for Numbers {
    fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        (0..1_000).for_each(|i| sink.number(f64::from(i)));
        Ok(())
    }

    fn length(&self) -> Option<usize> {
        Some(1_000)
    }

    fn read_item(&self, _: usize, _: &mut Sink<'_, 'a>) -> Result<bool, String> {
        ITEMS_ASKED.with(|asked| asked.set(asked.get() + 1));
        Ok(false)
    }
}

/// An array whose source answered an item by reading it whole takes the other items it picks
/// from what it read: each was asked of the source again (0.39 #42).
#[test]
fn picked_items_come_from_a_level_read_whole() {
    ITEMS_ASKED.with(|asked| asked.set(0));
    let expr = Expression::compile("$[[0..19]]").unwrap();
    let result = expr.evaluate_source(&NumbersInput, &Bindings::new(), &Options::new());
    assert_eq!(result.unwrap(), Some(json!((0..20).collect::<Vec<u32>>())));
    assert_eq!(ITEMS_ASKED.with(std::cell::Cell::get), 1);
}

/// `$join` checks the length before it reads a joined string, and a template string joins a
/// long value as `&` does, without a copy: with strings of 32 MiB, `$join` made 2.5 GiB of text
/// before it failed with `U1001`, and the templates copied as much within 2,000 steps (0.39 #41).
#[test]
fn join_and_templates_read_nothing_they_need_not() {
    let doubled = "$d := function($s, $n) { $n = 0 ? $s : $d(«{$s}{$s}», $n - 1) }; \
                   $h := $d('a', 25)";
    let options = Options::new().max_steps(2000);
    let started = Instant::now();
    let source = format!("({doubled}; $join([1..80].($h & $string($))))");
    assert_eq!(
        code_under(&source, None, &options).as_deref(),
        Some("U1001")
    );
    let source = format!("({doubled}; $count([1..20].«{{$h}}{{$h}}{{$h}}{{$h}}»))");
    let result =
        Expression::compile(&source)
            .unwrap()
            .evaluate_with(None, &Bindings::new(), &options);
    assert_eq!(result.unwrap(), Some(json!(20)));
    assert!(started.elapsed() < Duration::from_secs(1));
}

/// A template string joining long values gives the text `&` gives, and the short parts around
/// them in order.
#[test]
fn templates_join_long_values_in_order() {
    let source = "($a := $pad('', 300, 'a'); $b := $pad('', 500, 'b'); \
                  [«x{$a}y{$b}{$a}z», «{$a}», «{$a}{1}», «{'w'}{$b}»] = \
                  ['x' & $a & 'y' & $b & $a & 'z', $a, $a & '1', 'w' & $b])";
    let result = Expression::compile(source)
        .unwrap()
        .evaluate(None, &Bindings::new());
    assert_eq!(result.unwrap(), Some(json!(true)));
}

/// An evaluation that a host function runs counts its own reads of joined strings, which the
/// evaluation calling the function counted again at its next step: a false `U1006` (0.39 #41).
#[test]
fn a_nested_evaluation_keeps_its_reads() {
    let nested = HostFunction::new(0, |_, _| {
        let inner = Expression::compile("($x := $pad('a', 2000000) & 'b'; $length($x))").unwrap();
        inner.evaluate(None, &Bindings::new())
    });
    let bindings = Bindings::new().function("nested", nested);
    let outer =
        Expression::compile("($s := $pad('a', 300) & 'b'; $nested(); $nested(); 1)").unwrap();
    let result = outer.evaluate_with(None, &bindings, &Options::new().max_steps(100));
    assert_eq!(result.unwrap(), Some(json!(1)));
}

/// Under a size limit of `usize::MAX`, a string of `isize::MAX` bytes made of shared halves fits,
/// and `&` or a template string adding to it fails with `U1001` before any text is made: the
/// limit stops at `isize::MAX`, and the lengths are added with a check (0.39 #15).
#[test]
fn joined_lengths_stop_at_isize_max() {
    let options = Options::new().max_string_length(usize::MAX);
    let all = "$f := function($s, $n) { $n = 0 ? $s : $f($s & $s & 'a', $n - 1) };                $t := $f('a', 62)";
    for (tail, expected) in [
        ("'fits'", None),
        ("$t & 'a'", Some("U1001")),
        ("'a' & $t", Some("U1001")),
        ("«a{$t}»", Some("U1001")),
    ] {
        let source = format!("({all}; {tail})");
        let code = code_under(&source, None, &options);
        assert_eq!(code.as_deref(), expected, "{tail}");
    }
}

/// An order-by's tied terms take slots for the items their comparisons reach, counted as
/// visits: thousands of tied terms took 96 KB each at the first comparison, and a tie between the
/// last items reaches each term at the end. Here 400 terms reach 4,000 items: 20,845 steps
/// before, 22,408 with their slots (0.39 #15).
#[test]
fn tied_terms_of_an_order_by_count_their_slots() {
    let terms = ", 0".repeat(400);
    let source = format!("$count([1..4000]^($ < 3999 ? $ : 0{terms}))");
    let code = code_under(&source, None, &Options::new().max_steps(21_000));
    assert_eq!(code.as_deref(), Some("U1006"));
    let code = code_under(&source, None, &Options::new().max_steps(23_000));
    assert_eq!(code, None);
}

/// `parse_cut` gives an object room for the fields it reads, not for each field of the `Read`:
/// 1,000 fields over 100,000 empty objects reserved gigabytes (0.39 #15).
#[test]
fn a_cut_object_takes_room_for_what_it_reads() {
    let fields = (0..1_000).map(|i| (format!("f{i}"), Read::Whole)).collect();
    let read = Read::Fields(fields);
    let text = format!("[{}{{}}]", "{},".repeat(99_999));
    let doc = Document::parse_cut(&text, &read).unwrap();
    let count = Expression::compile("$count($)").unwrap();
    let result = count.evaluate_document(&doc, &Bindings::new(), &Options::new());
    assert_eq!(result.unwrap(), Some(json!(100_000)));
}

/// Comparing, ordering, hashing and writing long strings, and reading them in the text
/// functions, count their bytes where those paths meet (0.40 #29): `s1 = s2`, `s1 < s2`, `in`,
/// `^()`, `$string` and `$replace` over strings of megabytes passed under 50 steps. Each case
/// succeeded under the limit it fails under here, and succeeds under the larger one.
#[test]
fn the_core_counts_its_work_eighth_pass() {
    let long = |c: char| c.to_string().repeat(1 << 20);
    let input = json!({
        "s1": long('a'),
        "s2": long('a'),
        "keyed": {long('k'): 1},
        "list": (0..32).map(|i| format!("{}{i:02}", "p".repeat(1 << 16))).collect::<Vec<_>>(),
    });
    let cases = [
        "s1 = s2",
        "s1 < s2",
        "s1 in [1..10].($$.s2)",
        "$string([s1, s1, s1, s1, s1]) ? true : false",
        "$string(keyed) ? true : false",
        "$count(list^($))",
        "$count($sort(list))",
        "$replace(s1, 'zzz', '') ? true : false",
        "$contains(s1, /z/)",
        "($r := /z/; $r(s1, 99999999))",
        "$count($distinct([s1, s2]))",
    ];
    let mut wrong = Vec::new();
    for source in cases {
        let under = code_under(source, Some(&input), &Options::new().max_steps(20));
        let over = code_under(source, Some(&input), &Options::new().max_steps(2_000));
        if under.as_deref() != Some("U1006") || over.is_some() {
            wrong.push(format!("{source:.80}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Work that ran past the step limit, uncounted, now counts against it (0.40 #55): the bytes of
/// a group's keys and of the keys of the objects built, the text a function given to `$replace` or `$split` makes
/// them read again from offsets before the last, the length of the text it says it matched, and
/// the text each `next()` of a match searches. As above.
#[test]
fn the_core_counts_its_work_ninth_pass() {
    let keyed: serde_json::Map<String, serde_json::Value> = (0..12)
        .map(|i| (format!("{}{i:02}", "k".repeat(200_000)), json!(i)))
        .collect();
    let input = json!({"s": format!("a{}z", "\u{e9}".repeat(200_000)), "o": keyed});
    let long = "$s := $pad('', 200000, '\u{1f600}'); $k := $pad('', 1000000, 'a')";
    let matcher = |fields: &str| format!("$m := function() {{ {{{fields}, 'next': $m}} }}");
    let replaced = |fields: &str| {
        let m = matcher(fields);
        format!("({long}; {m}; $length($replace($s, function($_) {{ $m() }}, '', 200)) > 0)")
    };
    let cases = [
        format!("({long}; $count($keys([1..400]{{$k: 1}})))"),
        format!("({long}; $count([1..200].{{'k': 1, $k: 2}}))"),
        "($o := o; $count($keys($merge([1..20].$o))))".to_owned(),
        "($o := o; $count([1..20].($sift($o, function($v) { true }))))".to_owned(),
        "($o := o; $count([1..20].({'a': 1} ~> |$|$o|)))".to_owned(),
        "($k := $keys(o); $count([1..20].({'a': 1} ~> |$|{}, $k|)))".to_owned(),
        replaced("'start': 100001, 'end': 0, 'match': 'aaa'"),
        replaced("'start': 400000, 'end': 0, 'match': $k"),
        format!(
            "({long}; {}; $count($split($s, function($_) {{ $m() }}, 200)))",
            matcher("'start': 100000, 'end': 0")
        ),
        "($m := /a|z/(s); $count([1..200].($m.next().start)))".to_owned(),
    ];
    let mut wrong = Vec::new();
    for source in &cases {
        let under = code_under(source, Some(&input), &Options::new().max_steps(3_000));
        let over = code_under(source, Some(&input), &Options::new().max_steps(300_000));
        if under.as_deref() != Some("U1006") || over.is_some() {
            wrong.push(format!("{source:.160}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A transform counts its matches before it indexes them, and a group-by checks the size of
/// each group as it fills it (0.40 #29): 200,000 matches were copied and indexed under 10
/// steps, and 5,000 items copied into each of 200 groups under a size limit of 10.
#[test]
fn transforms_and_groups_stop_before_they_copy() {
    let big: Vec<serde_json::Value> = (0..200_000).map(|_| json!({})).collect();
    let input = json!({"small": {"a": 1}, "big": big});
    let source = "small ~> | $$.big | {} |";
    let under = code_under(source, Some(&input), &Options::new().max_steps(10));
    assert_eq!(under.as_deref(), Some("U1006"));
    let over = code_under(source, Some(&input), &Options::new());
    assert_eq!(over.as_deref(), Some("D1014"));

    let items = json!({"items": (0..5_000).collect::<Vec<u32>>()});
    let keys: Vec<String> = (0..200).map(|i| format!("'k{i}': 1")).collect();
    let source = format!("items{{{}}}", keys.join(", "));
    // Eleven items reach the limit well within these steps; all of them would not.
    let options = Options::new().max_array_length(10).max_steps(20_000);
    assert_eq!(
        code_under(&source, Some(&items), &options).as_deref(),
        Some("U1001")
    );
    // A group of arrays counts their items, as the join does.
    let nested = json!({"items": [[1, 2], [3, 4], [5, 6]]});
    let limited = Options::new().max_array_length(5);
    let code = |s: &str| code_under(s, Some(&nested), &limited);
    assert_eq!(code("items{'k': $count($)}").as_deref(), Some("U1001"));
    let fits = Options::new().max_array_length(6);
    assert_eq!(
        code_under("items{'k': $count($)}", Some(&nested), &fits),
        None
    );
}

/// A function's result is checked for the size limit only when the call made it: an array
/// of the input, which a path reads past the limit, passes through `$lookup` and `$eval` too,
/// and is not read whole to be counted (0.40 #29).
#[test]
fn only_arrays_a_call_makes_are_checked_for_size() {
    let input = json!({"items": (1..=20).collect::<Vec<u32>>()});
    let options = Options::new().max_array_length(10);
    let result = |source: &str| {
        let expr = Expression::compile(source).unwrap();
        expr.evaluate_with(Some(&input), &Bindings::new(), &options)
            .map_err(|e| e.code().to_owned())
    };
    assert_eq!(result("items[0]"), Ok(Some(json!(1))));
    assert_eq!(result("$lookup($, 'items')[0]"), Ok(Some(json!(1))));
    assert_eq!(result("$eval('items')[0]"), Ok(Some(json!(1))));
    assert_eq!(result("$reverse(items)[0]"), Err("U1001".to_owned()));
    let doc = Document::new(&input);
    let expr = Expression::compile("$lookup($, 'items')[0]").unwrap();
    let from_doc = expr.evaluate_document(&doc, &Bindings::new(), &options);
    assert_eq!(
        from_doc.map_err(|e| e.code().to_owned()),
        Ok(Some(json!(1)))
    );
}

/// The text `$eval` parses counts what the parser and the processor make of it, a node or a
/// parameter 16 visits each time, and each entry of the lists of ancestors that the levels
/// around a `%` pass on (0.40 #71): it counted its bytes alone, and the rest ran past the
/// limits. Each case succeeded under the limit it fails under here, and succeeds under the
/// larger one.
#[test]
fn the_trees_of_eval_count_against_the_limits() {
    let list = |item: &str, n: usize| format!("[{}{item}]", format!("{item},").repeat(n - 1));
    let body = |text: &str| format!("function(){{{text}}}");
    let params = |n: usize| "$a,".repeat(n);
    let cases = [
        // A node for each two bytes.
        (body(&list("1", 50_000)), 400),
        (body(&list("a", 50_000)), 400),
        (body(&format!("{{{}'z':1}}", "'k':1,".repeat(20_000))), 400),
        (body(&format!("«{}»", "{1}".repeat(20_000))), 300),
        // The parameters of a lambda, of a partial application and of a signature.
        (format!("function({}$b){{1}}", params(40_000)), 400),
        (body(&format!("$f({}1)", "?,".repeat(50_000))), 400),
        (format!("function($a)<{}>{{1}}", "n".repeat(50_000)), 400),
        // Two hundred levels, each with the list of the ancestors the innermost seeks.
        (
            body(&format!(
                "a.{}{}{}",
                "[".repeat(200),
                list("%", 2_000),
                "]".repeat(200)
            )),
            200,
        ),
    ];
    let expr = Expression::compile("$type($eval($text))").unwrap();
    let mut wrong = Vec::new();
    // What nothing closes is read to the end before it is an error, which counts too.
    for open in ["/*", "'", "`", "/"] {
        let source = format!("$eval(\"{open}\" & $pad('', 100000, 'a'))");
        let under = code_under(&source, None, &Options::new().max_steps(60));
        let over = code_under(&source, None, &Options::new().max_steps(6_000));
        if under.as_deref() != Some("U1006") || over.as_deref() != Some("D3120") {
            wrong.push(format!("{source}: {under:?}, {over:?}"));
        }
    }
    for (text, steps) in &cases {
        let bindings = Bindings::new().var("text", json!(text));
        let outcome = |steps: u64| {
            let options = Options::new().max_steps(steps);
            let result = expr.evaluate_with(None, &bindings, &options);
            result.map_err(|e| e.code().to_owned())
        };
        let (under, over) = (outcome(*steps), outcome(100 * steps));
        if under != Err("U1006".to_owned()) || over != Ok(Some(json!("function"))) {
            wrong.push(format!("{text:.80}: {under:?}, {over:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A string literal of a tree `$eval` evaluates is compared with the one kept for its id at
/// each use, its bytes counted: 1,000 uses of a literal of 10 MB compared 10 GB within 7,000
/// steps (0.40 #29).
#[test]
fn literals_of_eval_count_their_comparisons() {
    let source = |len: usize| {
        format!(
            "$eval(\"($f := function($n){{ $n = 0 ? 0 : ('\" & $pad('', {len}, 'a') & \"' ? \
             $f($n - 1) : 0) }}; $f(200))\")"
        )
    };
    let options = Options::new().max_steps(10_000);
    assert_eq!(code_under(&source(10), None, &options), None);
    assert_eq!(
        code_under(&source(1 << 20), None, &options).as_deref(),
        Some("U1006")
    );
}

proptest! {
    // The default count of cases, which `PROPTEST_CASES` raises.

    /// An aggregate's fast path counts the steps the general path, which an audit takes, counts
    /// (ADR 0018), over arrays long enough for its walks to poll: it was two to eight steps
    /// short past 1,021 values (0.40 #29).
    #[test]
    fn aggregates_count_the_steps_of_an_audit(
        source in prop::sample::select(vec![
            "$sum(items.p)",
            "$max(items.p)",
            "$min(items.p)",
            "$average(items.p)",
            "$count(items.p)",
            "$sum($.items.p)",
            "($v := items; $sum($v.p))",
            "$count(items[c = 'x'])",
            "$count(items[c != 'x'])",
            "($r := [1..300]; $sum(items.p) + $count(items[c = 'x']))",
        ]),
        len in 0usize..3_200,
        every in 1usize..4,
        offset in -3i64..4,
    ) {
        let items: Vec<serde_json::Value> = (0..len)
            .map(|i| match i % every {
                0 => json!({"p": i, "c": "x"}),
                _ => json!({"c": "y"}),
            })
            .collect();
        let input = json!({"items": items});
        let expr = Expression::compile(source).unwrap();
        let audit_options = AuditOptions::decisions();
        let (_, audit) =
            expr.evaluate_audited(Some(&input), &Bindings::new(), &Options::new(), &audit_options);
        let limit = audit.header.steps.saturating_add_signed(offset);
        let limited = Options::new().max_steps(limit);
        let plain = expr.evaluate_with(Some(&input), &Bindings::new(), &limited);
        let (audited, _) =
            expr.evaluate_audited(Some(&input), &Bindings::new(), &limited, &audit_options);
        prop_assert_eq!(format!("{plain:?}"), format!("{audited:?}"));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    /// Lists of more items than a step counts visits take the same steps without a tracer and
    /// audited, at either level: what a tracer reads of them as it records them, of an input
    /// read as the expression reaches it, changes no count (0.40 #14).
    #[test]
    fn long_lists_take_the_same_steps_when_audited(
        form in prop::sample::select(vec![
            "({} ~> |$|{'k': LIST}|).k = 1",
            "$count([one, one] ~> |$|{'k': LIST, 'j': 1}|)",
            "($k := LIST; {} ~> |$|{'k': $k}|)",
            "($k := LIST; ($ ~> |one|{'k': $k, 'f': function(){$k}}|).one.a)",
            "$count(LIST ~> |$|{'k': one}|)",
            "$count(LIST ~> |$[n < 2]|{'k': $v.deep}, 's'|)",
            "$sum((LIST).n)",
            "$count((LIST).l)",
            "$length($string(LIST))",
            "($k := LIST; $count($k) = $count(LIST))",
            "one.{'k': $count(LIST)}",
            "$exists((LIST)[0])",
            "$count((LIST)[one])",
            "$count($clone(LIST))",
            "$count($append(LIST, 1))",
        ]),
        list in prop::sample::select(vec![
            "big", "$v.big", "$w", "deep.list", "$v.deep.list", "deep", "$v", "nested", "$",
            "big.n", "$v.deep.o.list", "[big]", "[$w, 1]", "big[n > 3]", "big[[0..1400]]",
            "$w[true]", "deep.*", "nested[0]", "nested[1].n", "$$.big", "$append(big, $w)",
            "$map(big, function($e){$e})", "$filter(big, function($e){$e.n > 2})", "big^(>n)",
            "big@$b.$b", "big#$i", "$reverse(big)", "$distinct(big.n)",
            "$each(deep, function($e){$e})",
            "{'k': big}", "$merge([deep, one])", "$spread(deep)", "$lookup(deep, 'list')",
        ]),
        len in prop::sample::select(vec![3usize, 1_022, 1_023, 1_024, 1_100]),
    ) {
        let items = |n: usize| -> serde_json::Value {
            (0..n).map(|i| json!({"n": i, "s": "s", "l": [i, {"m": i}]})).collect()
        };
        let numbers: Vec<usize> = (0..len).collect();
        let input = json!({
            "big": items(len),
            "deep": {"list": items(len), "o": {"list": numbers}},
            "one": {"a": 1},
            "nested": [items(len / 2), items(len / 2), []],
        });
        let bindings = Bindings::new().var("v", input.clone()).var("w", items(len));
        let source = form.replace("LIST", list);
        let expr = Expression::compile(&source).unwrap();
        let options = Options::new();
        let audited = |level: &AuditOptions| {
            expr.evaluate_audited(Some(&input), &bindings, &options, level).1.header.steps
        };
        let steps = audited(&AuditOptions::decisions());
        prop_assert_eq!(audited(&AuditOptions::full()), steps, "{}, level `full`", source);
        let code = |limit: Option<u64>| {
            let options = limit.map_or(options.clone(), |n| options.clone().max_steps(n));
            let result = expr.evaluate_with(Some(&input), &bindings, &options);
            result.err().map(|e| e.code().to_owned())
        };
        let free = code(None);
        prop_assert_eq!(&code(Some(steps)), &free, "{} within its {} steps", source, steps);
        // An error keeps its code when the steps run out as its detail is written.
        let fewer = code(Some(steps - 1));
        prop_assert!(
            fewer.as_deref() == Some("U1006") || fewer.is_some() && fewer == free,
            "{} within {} steps of {}: {:?}",
            source,
            steps - 1,
            steps,
            fewer
        );
    }
}

proptest! {
    // The default count of cases too: these take milliseconds each.

    /// [`step_limits_give_the_result_or_u1006`] with texts of 40,000 bytes, as literals, keys and
    /// values, and positions by the thousand among other values: what reads them takes steps of
    /// its own, which the paths taken only without a tracer left out (0.40 #55).
    #[test]
    fn step_limits_count_long_texts_and_many_positions(
        source in valid(),
        limit in 0u64..2_000,
        beside in prop::option::of(-3i64..3),
    ) {
        let bindings = functions().var("x", stretched_x());
        agrees_within_steps(&stretched(&source), &stretched_input(), &bindings, limit, beside)?;
    }

    /// A text `$eval` parses, long enough for its parse to take steps of its own, stops at any of
    /// them, or gives its result, or its syntax error, at the same step with and without a tracer
    /// (0.40 #71).
    #[test]
    fn step_limits_count_the_parse_of_eval(
        source in expression(),
        times in 1usize..60,
        form in prop::sample::select(vec![
            "$type($eval($text))", "$eval($text)()", "[1..3].$type($eval($$.text))", "$eval($text)",
        ]),
        limit in 0u64..200,
        beside in prop::option::of(-3i64..3),
    ) {
        let text = format!("function(){{[{}]}}", vec![source; times].join(","));
        let mut input = input();
        input["text"] = json!(text);
        let bindings = bindings().var("text", json!(text));
        agrees_within_steps(form, &input, &bindings, limit, beside)?;
    }

    /// The arguments a partial application keeps and leaves out, and the frames and parameters
    /// that looking a variable up passes, are counted alike with and without a tracer: the fast
    /// paths that look one up, and look it up again where they give way, take none of the long
    /// lookups (0.41 #11).
    #[test]
    fn step_limits_count_long_lookups_and_many_arguments(
        params in prop::sample::select(vec![0usize, 1, 9, 62, 63, 64, 300, 1_100]),
        given in prop::sample::select(vec![0usize, 1, 8, 9, 1_100]),
        nested in prop::sample::select(vec![0usize, 1, 60, 61, 62, 63, 64, 65, 120]),
        read in prop::sample::select(vec![
            "$x", "$p0", "$last", "$none", "$sum([$x, 1])", "$sum(x)", "$count(x[$])", "$v.a.b",
            "$$.a", "$$.a.b", "$$.items[c = $last]", "$$.items^(c & $last)", "$count($$.items)",
            "$max($$.a.b)", "$count($$.items[c = 'x'])", "($y := $; $x & $y & $last)",
            "(($q := $; $q + $p0) + $n)", "$map([1..2], function($e) { $e & $last })",
            "($ ~> |$|{'b': $x}|)", "[$own := $x, $own, $last, $p0]", "$$.a.b.(%.b & $last)",
            "$eval('$sum([$n, $last])')", "function() { % }()", "$f2(?, 2)($)",
        ]),
        form in prop::sample::select(vec![
            "$f(ARGS)", "$f(HOLES)(ARGS)", "$f(HOLES, ?)", "$map([1..4], $f(HOLES))",
            "$f(HOLES)(HOLES)(ARGS)", "($p0 := 7; $f())", "$reduce([1..5], $f(?, ?))",
        ]),
        // In the frame of the call, whose variables are found by their places, or in one below.
        body in prop::sample::select(vec!["[1..30].(READ)", "($own := 0; [1..30].(READ))"]),
        limit in 0u64..400,
        beside in prop::option::of(-3i64..4),
    ) {
        let names: String = (0..params).map(|i| format!("$p{i}, ")).collect();
        let body = body.replace("READ", read);
        let form = form
            .replace("ARGS", &vec!["1"; given.max(1)].join(", "))
            .replace("HOLES", &vec!["?"; given.max(1)].join(", "));
        let inner = format!(
            "($f2 := function($a, {names}$b) {{ $a }}; \
              $f := function({names}$last) {{ {body} }}; {form})"
        );
        // Each function is made in the frame of the call of the one before, and the last text is
        // evaluated in that of the last: as a tail call it would be in the first one's.
        let outer = "function($n) { $n > 0 ? $eval($outer)($n - 1) : {'r': $eval($inner)} }";
        let mut input = input();
        input["items"] = json!([{"c": "x"}, {"c": "y"}, {"c": "x"}]);
        let bindings = bindings().var("outer", json!(outer)).var("inner", json!(inner));
        let source = format!("$eval($outer)({nested})");
        agrees_within_steps(&source, &input, &bindings, limit, beside)?;
    }

    /// The paths taken only without a tracer count the bytes and the positions the general path,
    /// which an audit takes, counts (ADR 0018): `=` with a literal and the count of a filter by
    /// it, a group's literal key, and a predicate evaluated once for all the items, whatever its
    /// value holds and whatever evaluating it reads (0.40 #55).
    #[test]
    fn fast_paths_count_the_steps_of_an_audit(
        source in prop::sample::select(vec![
            "items.(c = LIT)",
            "items.(LIT != c)",
            "$count(items[c = LIT])",
            "$count(items[LIT = c])",
            "$count(items[c != LIT])",
            "($n := $count([1..300]); $count(items[c = LIT]) + $count(items[c = 'x']))",
            "$count($keys(items{LIT: $count($)}))",
            "$count($keys(items{c: $count($)}))",
            "$count($keys(items{c: 1, LIT & '1': 2}))",
            "$count(items.{LIT: 1, 'k': c})",
            "$count(items.{c: 1, c & 'k': 2})",
            "$count(items[$numbers])",
            "$count(items[$mixed])",
            "$count(items[[$mixed]])",
            "$count(items[[$numbers, $mixed[0]]])",
            "$count(items[[0..40]])",
            "$count(items[[0..40, 'z']])",
            "$count(items[[LIT, 1]])",
            "$count(items[LIT])",
            "$count(items[$long = LIT])",
            "$count(items[$long & $long = LIT])",
            "($rope := $long & $long; $count(items[$rope = LIT]))",
            "($rope := $long & $long; $count(items[[$rope = LIT, $rope & LIT = $rope, 0]]))",
            "$count(items[LIT in $texts])",
            "$count(items[($long; LIT = $long)])",
            "$count(items#$i[[0..40, 'z']].$i)",
            "$count(items#$i[$i = 1 and LIT = $long].$i)",
            "$count(items[c = LIT][$mixed])",
        ]),
        len in 0usize..400,
        long in prop::sample::select(vec![1usize, 15, 16, 47, 300, 1_023, 1_024, 5_000]),
        other in prop::sample::select(vec![0usize, 1]),
        positions in prop::sample::select(vec![1usize, 2, 40, 1_100]),
        beside in -3i64..4,
    ) {
        let text = "a".repeat(long);
        let items: Vec<serde_json::Value> = (0..len)
            .map(|i| match i % 4 {
                0 => json!({"c": text}),
                1 => json!({"c": format!("{}b", "a".repeat(long - 1 + other))}),
                2 => json!({"c": i.to_string()}),
                _ => json!({"c": text, "p": i}),
            })
            .collect();
        let numbers: Vec<serde_json::Value> = (0..positions).map(|p| json!(p)).collect();
        let mixed: Vec<serde_json::Value> =
            numbers.iter().cloned().chain([json!(["z"]), json!(null)]).collect();
        let input = json!({"items": items});
        let bindings = Bindings::new()
            .var("numbers", numbers)
            .var("mixed", mixed)
            .var("long", text.as_str())
            .var("texts", vec![json!("b".repeat(long)), json!(text), json!(1)]);
        let source = source.replace("LIT", &format!("'{text}'"));
        let expr = Expression::compile(&source).unwrap();
        let audit_options = AuditOptions::decisions();
        let (_, audit) =
            expr.evaluate_audited(Some(&input), &bindings, &Options::new(), &audit_options);
        for options in [Options::new(), Options::new().timeout(Duration::from_secs(60))] {
            let limit = audit.header.steps.saturating_add_signed(beside);
            let limited = options.max_steps(limit);
            let plain = expr.evaluate_with(Some(&input), &bindings, &limited);
            let (audited, _) =
                expr.evaluate_audited(Some(&input), &bindings, &limited, &audit_options);
            prop_assert_eq!(limited_outcome(&plain), limited_outcome(&audited));
            let stopped = plain.is_err_and(|e| e.code() == "U1006");
            prop_assert_eq!(stopped, limit < audit.header.steps, "{} steps", audit.header.steps);
        }
    }
}

/// A source that reads a long level in parts looks at the evaluation's limits between them, and
/// the evaluation stops with their errors, not with that of a level that could not be read
/// (0.40 #53).
#[test]
fn a_long_level_read_in_parts_stops_at_the_limits() {
    use jlens_core::CancelToken;

    /// An input of `parts` parts of 1,000 items, each of which cancels the token or takes a
    /// millisecond; counts the parts read.
    struct Long<'c> {
        parts: usize,
        cancelled_at: Option<(usize, CancelToken)>,
        read: &'c Cell<usize>,
    }
    impl<'a: 'c, 'c> Source<'a> for &'a Long<'c> {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            for part in 0..self.parts {
                sink.check_limits()?;
                sink.reserve((self.parts - part) * 1_000);
                (0..1_000).for_each(|_| sink.number(1.0));
                self.read.set(self.read.get() + 1);
                match &self.cancelled_at {
                    Some((at, token)) if *at == part => token.cancel(),
                    Some(_) => {}
                    None => std::thread::sleep(Duration::from_millis(1)),
                }
            }
            Ok(())
        }
    }
    struct Root<'a>(&'a Long<'a>);
    impl<'a> Source<'a> for Root<'a> {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            sink.array(self.0);
            Ok(())
        }
    }
    let sum = |parts, cancelled_at: Option<usize>, options: Options| {
        let read = Cell::new(0);
        let token = CancelToken::new();
        let options = match cancelled_at {
            Some(_) => options.cancel_token(token.clone()),
            None => options,
        };
        let input = Long {
            parts,
            cancelled_at: cancelled_at.map(|at| (at, token)),
            read: &read,
        };
        let expr = Expression::compile("$sum($)").unwrap();
        let result = expr.evaluate_source(&Root(&input), &Bindings::new(), &options);
        (result.map_err(|e| e.code().to_owned()), read.get())
    };
    let timeout = |ms| Options::default().timeout(Duration::from_millis(ms));
    let all = Ok(Some(serde_json::json!(200_000)));
    assert_eq!(sum(200, None, Options::default()), (all.clone(), 200));
    assert_eq!(sum(200, None, timeout(600_000)), (all, 200));
    let (result, read) = sum(100_000, None, timeout(20));
    assert_eq!(result, Err("D1012".into()));
    assert!(read < 100, "{read} parts read");
    assert_eq!(
        sum(200, Some(4), Options::default()),
        (Err("U1003".into()), 5)
    );
}

/// A source is told how long the evaluation has until its timeout, for a read that may take long to
/// stop by then: nothing without one, nor while the input itself is read, before the evaluation
/// starts its clock (0.41.1 #2).
#[test]
fn a_source_is_told_the_time_left() {
    /// An array that takes 5 ms to read, and what was told as the input was read, and then before and
    /// after those.
    struct Slow<'c>(&'c RefCell<Vec<Option<Duration>>>);
    impl<'a: 'c, 'c> Source<'a> for &'a Slow<'c> {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            self.0.borrow_mut().push(sink.time_left());
            std::thread::sleep(Duration::from_millis(5));
            sink.number(1.0);
            self.0.borrow_mut().push(sink.time_left());
            Ok(())
        }
    }
    struct Root<'a>(&'a Slow<'a>);
    impl<'a> Source<'a> for Root<'a> {
        fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
            self.0.0.borrow_mut().push(sink.time_left());
            sink.array(self.0);
            Ok(())
        }
    }
    let evaluate = |options: Options| {
        let told = RefCell::new(Vec::new());
        let input = Slow(&told);
        let expr = Expression::compile("$sum($)").unwrap();
        let result = expr.evaluate_source(&Root(&input), &Bindings::new(), &options);
        (result.map_err(|e| e.code().to_owned()), told.take())
    };
    let one = Ok(Some(serde_json::json!(1)));
    assert_eq!(evaluate(Options::default()), (one.clone(), vec![None; 3]));

    let timeout = Duration::from_secs(600);
    let (result, told) = evaluate(Options::default().timeout(timeout));
    assert_eq!(result, one);
    let [None, Some(before), Some(after)] = told[..] else {
        panic!("{told:?}");
    };
    assert!(after < before && before <= timeout, "{told:?}");

    let (result, told) = evaluate(Options::default().timeout(Duration::from_millis(1)));
    assert_eq!(result, Err("D1012".into()));
    assert_eq!(told.last(), Some(&Some(Duration::ZERO)), "{told:?}");
}

/// The limits are looked at after the reads of a source, which take as long as the host does, and
/// one that has failed the evaluation is the last: one step reads a level of each item of a list,
/// 2,000 of them under a timeout that the first passed, and an evaluation that read fewer than
/// 256 times gave its result (0.41 #11).
#[test]
fn the_read_that_passes_a_limit_is_the_last() {
    /// What a read does: takes 5 ms, cancels the token, or fails.
    #[derive(Clone, Copy)]
    enum Does {
        Sleeps,
        Cancels,
        Fails,
    }
    struct Slow<'c> {
        json: &'c serde_json::Value,
        whole: bool,
        does: Does,
        token: &'c CancelToken,
        /// The reads left before the one that does it, and those made.
        before: &'c Cell<usize>,
        reads: &'c Cell<usize>,
    }
    impl<'c> Slow<'c> {
        fn at(&self, json: &'c serde_json::Value) -> Self {
            Slow { json, ..*self }
        }
        fn read_one(&self) -> Result<(), String> {
            self.reads.set(self.reads.get() + 1);
            if let Some(left) = self.before.get().checked_sub(1) {
                self.before.set(left);
                return Ok(());
            }
            match self.does {
                Does::Sleeps => std::thread::sleep(Duration::from_millis(5)),
                Does::Cancels => self.token.cancel(),
                Does::Fails => return Err("no".to_owned()),
            }
            Ok(())
        }
        fn write(&self, json: &'c serde_json::Value, sink: &mut Sink<'_, 'c>) {
            match json {
                serde_json::Value::Array(_) => sink.array(self.at(json)),
                serde_json::Value::Object(_) => sink.object(self.at(json)),
                other => sink.number(other.as_f64().unwrap()),
            }
        }
    }
    impl<'c> Source<'c> for Slow<'c> {
        fn read(&self, sink: &mut Sink<'_, 'c>) -> Result<(), String> {
            self.read_one()?;
            match self.json {
                serde_json::Value::Array(items) => items.iter().for_each(|v| self.write(v, sink)),
                serde_json::Value::Object(fields) => fields.iter().for_each(|(k, v)| {
                    sink.key(k);
                    self.write(v, sink);
                }),
                _ => unreachable!(),
            }
            Ok(())
        }
        fn read_field(&self, key: &str, sink: &mut Sink<'_, 'c>) -> Result<bool, String> {
            if self.whole {
                return Ok(false);
            }
            self.read_one()?;
            if let Some(v) = self.json.get(key) {
                self.write(v, sink);
            }
            Ok(true)
        }
        fn length(&self) -> Option<usize> {
            if self.whole {
                return None;
            }
            // It has no error to give.
            if !matches!(self.does, Does::Fails) {
                self.read_one().unwrap();
            }
            self.json.as_array().map(Vec::len)
        }
        fn read_item(&self, index: usize, sink: &mut Sink<'_, 'c>) -> Result<bool, String> {
            if self.whole {
                return Ok(false);
            }
            self.read_one()?;
            self.write(&self.json[index], sink);
            Ok(true)
        }
    }
    struct Root<'c>(Slow<'c>);
    impl<'c> Source<'c> for Root<'c> {
        fn read(&self, sink: &mut Sink<'_, 'c>) -> Result<(), String> {
            sink.object(self.0.at(self.0.json));
            Ok(())
        }
    }
    let rows: Vec<_> = (0..2_000)
        .map(|i| json!({"n": i, "in": {"k": [i]}}))
        .collect();
    let input = json!({"rows": rows, "one": {"a": {"b": {"c": [1, 2, 3]}}}});
    let run = |source: &str, whole: bool, does: Does, before: usize| {
        let (token, reads) = (CancelToken::new(), Cell::new(0));
        let left = Cell::new(before);
        let root = Root(Slow {
            json: &input,
            whole,
            does,
            token: &token,
            before: &left,
            reads: &reads,
        });
        let options = match does {
            Does::Sleeps => Options::new().timeout(Duration::from_millis(3)),
            _ => Options::new().cancel_token(token.clone()),
        };
        let result =
            Expression::compile(source)
                .unwrap()
                .evaluate_source(&root, &Bindings::new(), &options);
        (result.map_err(|e| e.code().to_owned()), reads.get())
    };
    for source in [
        "rows.in.k",
        "$sum(rows.n)",
        "$count(rows[n > 3])",
        "rows.in.(k; 1)",
        "$map(rows, function($r) { $r.n })",
        "rows^(n).n",
        "$distinct(rows)",
        "$",
        "rows[1990].in",
        "$string($)",
        "one.a.b.c",
        "one.a.b.c[0]",
        "one.a.b.c[-1]",
        "$count(one.a.b.c)",
        "one",
        "one ~> |a|{'d': b}|",
    ] {
        for whole in [false, true] {
            for (does, code, before) in [
                (Does::Sleeps, "D1012", &[0, 2, 300][..]),
                (Does::Cancels, "U1003", &[0, 1, 2, 10, 300, 1_500]),
                (Does::Fails, "U1004", &[0, 1, 2, 10, 300, 1_500]),
            ] {
                for &before in before {
                    let (result, reads) = run(source, whole, does, before);
                    if reads <= before {
                        // The evaluation makes no more, or a busy machine took the time.
                        assert!(
                            result.is_ok() || result == Err("D1012".to_owned()),
                            "{source}: {result:?} after {reads}"
                        );
                        continue;
                    }
                    let case = format!("{source}, whole: {whole}, {code} after {before}");
                    assert_eq!(result, Err(code.to_owned()), "{case}");
                    let more = match does {
                        // Quick reads go together, the clock looked at after the last.
                        Does::Sleeps if before > 0 => 15,
                        // A level that fails where another way to the answer may not need it
                        // is asked for again by that way.
                        Does::Fails if source.starts_with("$distinct") => 2,
                        _ => 0,
                    };
                    assert!(
                        (1..=1 + more).contains(&(reads - before)),
                        "{case}: {reads}"
                    );
                }
            }
        }
    }
}
