//! The native memory an evaluation takes with every limit on, and a compilation, which has none
//! (0.41 #11): a test binary of its own, as `eval_memory.rs` is, since the allocator's peak is
//! the process's and no other test's may count in it.
//!
//! The steps bound what an evaluation holds as they bound its time, but where it copies what no
//! step counts. A call of a function of 33,000 parameters took room for each of them, whatever it
//! was given, and so did each partial application: 4,000 steps held 2.6 GB. And each level of
//! nested lists of `%` held a copy of the ancestors the ones inside it look for.

use std::time::Duration;

use jlens_capi::exports::jlens_native_memory_peak;
use jlens_core::{Bindings, CancelToken, Expression, Options};
use proptest::prelude::*;
use serde_json::{Map, Value, json};

const MIB: u64 = 1024 * 1024;

/// The most the process may hold. Of every item below in every loop, what takes the most within
/// [`STEPS`] is `$spread`, some 140 MB; and a compilation takes 85 for a text of [`TEXT`] bytes.
const BOUND: u64 = 256 * MIB;

const STEPS: u64 = 4_000;

const TEXT: std::ops::Range<usize> = 200_000..400_000;

/// What runs an item over and over and holds what it gives: in an array, in objects inside one
/// another, in the scope of functions, or in the calls of a recursion. `PARAMS` are a function's
/// parameters, `ITEM` an item.
const LOOPS: &[&str] = &[
    "$map([1..990], function($i){ ITEM })",
    "[1..990].($i := $; ITEM)",
    "$reduce([1..990], function($held, $i){ [$held, ITEM] }, 0)",
    "$reduce([1..990], function($held, $i){ {'before': $held, 'now': ITEM} }, 0)",
    "$reduce([1..990], function($held, $i){ function(){ [$held, ITEM] } }, 0)",
    "($r := function($i, PARAMS){ $i = 0 ? 0 : [ITEM, $r($i - 1)] }; $r(5000))",
    "($r := function($i, PARAMS){ $i = 0 ? 0 : ($v := ITEM; [$r($i - 1), $v]) }; $r(5000))",
    "($r := function($i, PARAMS){ $i = 0 ? 0 : 1 + $r($i - 1, ITEM) }; $r(5000))",
    "($r := function($i, PARAMS){ ($v := ITEM; $r($i - 1, $v)) }; $r(5000))",
];

/// The calls of `$f`, a function of `PARAMS`: `MARKS` are as many `?`, and `ONES` as many `1`.
const CALLS: &[&str] = &[
    "$f",
    "$f(1)",
    "$f(1, 2)",
    "$f(ONES)",
    "$f(?)",
    "$f(?, 1)",
    "$f(?)(?)",
    "$f(?)(1)",
    "$f(MARKS)",
    "$f ~> $f",
    "function(PARAMS){ $i }",
    "(function(PARAMS){ $i })(1)",
    "$map($a, $f)",
    "$map($a, $f(?, 1))",
    "$reduce($a, $f(?, ?))",
    "$sort($a, $f)",
    "$a.$f($)",
    "$eval('$f(?)')",
    "$eval('$f(1)')",
];

/// Everything else that makes a value, of a string, an array, an object, a tree and a value
/// nested deep: `$s`, `$a`, `$o`, `$t` and `$d`.
const ITEMS: &[&str] = &[
    "$a",
    "[$a]",
    "$append($a, $i)",
    "$reverse($a)",
    "$sort($a)",
    "$distinct($a)",
    "$zip($a, $a)",
    "$a.[$]",
    "$a.{'k': $}",
    "$a[$ >= 0]",
    "$a^(>$)",
    "$a#$j.[$j]",
    "$a@$v.{'v': $v}",
    "$map($a, $string)",
    "$map($a, function($v){ function(){ $v } })",
    "$filter($a, function($v){ true })",
    "$reduce($a, $append)",
    "[1..900]",
    "$a{$string($): $}",
    "$s & $i",
    "$split($s, '')",
    "$split($s, /(a|b)/)",
    "$pad('', 9000)",
    "$replace($s, /(a)/, '$1$1')",
    "$match($s, /(a)(b)?/)",
    "$contains($s, /^(?:(a)|(b))*?c/)",
    "$uppercase($s)",
    "$string($a)",
    "$string($t, true)",
    "$base64encode($s)",
    "$encodeUrl($s)",
    "$formatNumber($i, $pad('', 9000, '0'))",
    "$fromMillis($i, $pad('', 9000, '[Y]'))",
    "`«$i»`",
    "{'k': $a}",
    "$merge([$o, {'z': $i}])",
    "$merge($o)",
    "$spread($o)",
    "$keys($o)",
    "$each($o, function($v, $k){ [$k, $v] })",
    "$sift($o, function(){ true })",
    "$o ~> |$|{'z': 1}|",
    "$t ~> |**|{'z': 1}|",
    "$o.*",
    "$d.**",
    "$t.c.%",
    "$t.c.v.%.%.c",
    "$t.c@$c.$c",
    "$t.c^(>v)",
    "$t.c{$string(v): $}",
    "$string($d)",
    "$eval($string($a))",
    "$eval($string($o))",
    "$eval($pad('function(){[', 9000, '$a[0],') & '1]}')",
    "$eval('/(?:a{1,1000}){1,1000}/')",
];

/// What grows with each turn of itself.
const CHAINS: &[&str] = &[
    "$reduce([1..990], function($g, $i){ $g(MARKS) }, $f)",
    "$reduce([1..990], function($g, $i){ $f($g, ?) }, $f)",
    "$reduce([1..990], function($g, $i){ $g ~> $string }, $f)",
    "$reduce([1..990], function($g, $i){ function($z){ $g($z) } }, $f)(1)",
    "$reduce([1..990], function($g, $i){ $append($g, $g) }, 1)",
    "$reduce([1..990], function($g, $i){ $g & $g }, 'a')",
    "$string($reduce([1..990], function($g, $i){ [$g, $g] }, 'a'))",
    "$reduce([1..20], function($g, $i){ {'a': $g, 'b': $g} }, 'a') ~> |**|{}|",
    "$reduce([1..990], function($g, $i){ $merge([$g, {$string($i): $g}]) }, {})",
    "$reduce([1..990], function($g, $i){ $g ~> |$|{'a': $g}| }, $o)",
    "($e := '($n := $n - 1; $n = 0 ? 0 : [$eval($e)])'; $n := 900; $eval($e))",
    "($e := '(function($n, $x){ $n = 0 ? 0 : [$eval($e)($n - 1)] })'; $eval($e)(900))",
];

/// What nests, before and after what is inside it.
const LEVELS: &[(&str, &str)] = &[
    ("[", "]"),
    ("(", ")"),
    ("{'a':", "}"),
    ("function(){", "}"),
    ("$f(", ")"),
    ("a[", "]"),
    ("a^(", ")"),
    ("|a|", "|"),
    ("«{", "}»"),
    ("a.[", "]"),
    ("a.(", ")"),
    ("a@$b.[", "]"),
    ("a.b.[%,", "]"),
];

/// What a list holds in turn.
const LISTED: &[&str] = &[
    "1,",
    "a,",
    "%,",
    "%.%,",
    "(%;%),",
    "{'k':%},",
    "a.%,",
    "a[%],",
    "a^(%),",
    "λ(){%},",
    "a@$b.%,",
    "x.y.z.[%.%.%],",
    "$f(?),",
    "[],",
    "/a/,",
];

#[derive(Debug, Clone)]
enum Subject {
    /// An expression evaluated, the functions in it of `params` parameters.
    Evaluated { source: String, params: usize },
    /// The text of `bytes` or so of a list of `items`, inside `levels` of a kind.
    Compiled {
        level: (&'static str, &'static str),
        levels: usize,
        items: Vec<&'static str>,
        bytes: usize,
    },
}

fn subject() -> impl Strategy<Value = Subject> {
    let item = prop_oneof![
        3 => prop::sample::select(CALLS),
        4 => prop::sample::select(ITEMS),
    ];
    // One item, two held or the second of two, once in each turn or in many.
    let body = (item.clone(), item, 0..6usize).prop_map(|(a, b, how)| match how {
        0 => format!("[{a}, {b}]"),
        1 => format!("($u := {a}; {b})"),
        2 => format!("$map([1..990], function($i){{ {a} }})"),
        _ => a.to_owned(),
    });
    let evaluated = prop_oneof![
        8 => (prop::sample::select(LOOPS), body).prop_map(|(turn, body)| turn.replace("ITEM", &body)),
        1 => prop::sample::select(CHAINS).prop_map(str::to_owned),
    ];
    let evaluated = (evaluated, prop::sample::select(vec![2usize, 33_000]))
        .prop_map(|(source, params)| Subject::Evaluated { source, params });
    let compiled = (
        prop::sample::select(LEVELS),
        prop::sample::select(vec![1usize, 60, 450]),
        prop::collection::vec(prop::sample::select(LISTED), 1..3),
        TEXT,
    )
        .prop_map(|(level, levels, items, bytes)| Subject::Compiled {
            level,
            levels,
            items,
            bytes,
        });
    prop_oneof![5 => evaluated, 1 => compiled]
}

fn values() -> Bindings {
    let object: Map<String, Value> = (0..900).map(|i| (format!("k{i}"), json!(i))).collect();
    let rows: Vec<Value> = (0..450).map(|i| json!({"v": i.to_string()})).collect();
    let deep = (0..400).fold(json!(1), |inner, _| json!([inner, {"a": 1}]));
    Bindings::new()
        .var("s", "ab".repeat(4_500))
        .var("a", (0..900).collect::<Vec<_>>())
        .var("o", Value::Object(object))
        .var("t", json!({"c": rows}))
        .var("d", deep)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn evaluations_take_memory_within_the_limits(subject in subject(), timed in any::<bool>()) {
        let bindings = values();
        let source = match &subject {
            Subject::Evaluated { source, params } => {
                let named: Vec<String> = (0..*params).map(|i| format!("$p{i}")).collect();
                format!("($f := function(PARAMS){{ $p0 }}; {source})")
                    .replace("PARAMS", &named.join(","))
                    .replace("MARKS", &vec!["?"; *params].join(","))
                    .replace("ONES", &vec!["1"; *params].join(","))
            }
            Subject::Compiled { level: (open, close), levels, items, bytes } => {
                let turn = items.concat();
                let list = turn.repeat(bytes / turn.len());
                let (open, close) = (open.repeat(*levels), close.repeat(*levels));
                format!("x.y.{open}[{list}1]{close}")
            }
        };
        let mut options = Options::new()
            .max_steps(STEPS)
            .max_depth(10_000)
            .max_array_length(1_000)
            .max_string_length(10_000)
            .max_result_size(1_000)
            .max_backtrack_stack(100_000)
            .cancel_token(CancelToken::new());
        if timed {
            options = options.timeout(Duration::from_millis(100));
        }

        let before = jlens_native_memory_peak();
        let expr = Expression::compile(&source);
        let code = match (&subject, &expr) {
            (Subject::Compiled { .. }, _) => None,
            (_, Ok(expr)) => {
                let result = expr.evaluate_with(None, &bindings, &options);
                result.err().map(|e| e.code().to_owned())
            }
            (_, Err(e)) => panic!("{}: {subject:?}", e.code()),
        };
        let peak = jlens_native_memory_peak();
        // Only a case that raises the peak past the bound is to blame, and shrinks.
        prop_assert!(
            peak <= BOUND.max(before),
            "{} MiB, from {}, and {code:?}",
            peak / MIB,
            before / MIB,
        );
    }
}
