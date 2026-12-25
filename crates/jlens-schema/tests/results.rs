//! What the typing says of a result holds: random expressions over documents that follow a schema
//! give a value of one of the types it names, and one where it says there always is one. The
//! generators of `robustness.rs` join tokens, which seldom makes an expression that evaluates;
//! this one joins expressions, so that a function reads what a path, an array constructor or
//! another function gives (0.40 #59).
//!
//! The warnings hold too, wherever the walk goes (0.40 #60): an argument it says a signature
//! refuses never has a type the signature takes, in a filter, a callback, a group-by or a step
//! that numbers its items; and a variable it says nothing binds is not bound when it is read.
//! Nor is one that the reads of the expression leave to the application alone (0.40 #76).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jlens_core::{Bindings, Expression, HostFunction, Options};
use jlens_schema::{FunctionDecl, JsonType, LanguageService, ResultType, Schema};
use proptest::prelude::*;
use serde_json::{Value, json};

/// Arrays that may be empty (`items`, `meta.sizes`, `rows` and its items, `tags`), one that may
/// not (`full`), and fields that may be missing (`note`, `tags`). That of the field `root` alone
/// where it is not empty.
fn schema(root: &str) -> Schema {
    let schema = json!({
        "type": "object",
        "required": ["id", "name", "items", "meta", "full", "rows"],
        "properties": {
            "id": {"type": "integer"},
            "name": {"type": "string"},
            "note": {"type": "string"},
            "items": {"type": "array", "items": {
                "type": "object",
                "required": ["price"],
                "properties": {
                    "price": {"type": "number"},
                    "tags": {"type": "array", "items": {"type": "string"}}
                }
            }},
            "full": {"type": "array", "minItems": 1, "items": {"type": "number"}},
            "rows": {"type": "array", "items": {"type": "array", "items": {"type": "number"}}},
            "meta": {
                "type": "object",
                "required": ["sizes"],
                "properties": {"sizes": {"type": "array", "items": {"type": "number"}}}
            }
        }
    });
    Schema::from_json_schema(schema["properties"].get(root).unwrap_or(&schema)).unwrap()
}

/// Documents that follow [`schema`]: arrays with no item, one and two, and the optional fields
/// there and missing.
fn documents() -> [Value; 5] {
    [
        json!({"id": 1, "name": "n", "items": [], "meta": {"sizes": []}, "full": [1], "rows": []}),
        json!({
            "id": 2, "name": "n", "note": "x", "items": [{"price": 2.5, "tags": ["t"]}],
            "meta": {"sizes": [4]}, "full": [3], "rows": [[]]
        }),
        json!({
            "id": 0, "name": "", "note": "", "items": [{"price": 2, "tags": []}, {"price": 3}],
            "meta": {"sizes": [4, 1]}, "full": [1, 2], "rows": [[1], [2, 3]]
        }),
        json!({
            "id": 1, "name": "n", "items": [{"price": 0, "tags": []}],
            "meta": {"sizes": [0]}, "full": [0], "rows": [[7]]
        }),
        json!({
            "id": 1, "name": "n", "items": [{"price": 1}, {"price": 1, "tags": ["a", "b"]}],
            "meta": {"sizes": []}, "full": [5, 5, 5], "rows": [[], []]
        }),
    ]
}

/// The field of the documents that an expression is evaluated against, instead of each document:
/// an array, whose items a path of field names runs over where any other first step runs once.
const ROOTS: &[&str] = &["", "", "", "items", "rows", "full"];

fn service(root: &str) -> LanguageService {
    let service = LanguageService::new(Some(schema(root)))
        .with_function(FunctionDecl::new("label", "").signature("<x:s>"))
        .with_function(FunctionDecl::new("any", ""));
    PROBES
        .iter()
        .fold(service, |service, (name, signature, _)| {
            service.with_function(FunctionDecl::new(*name, "").signature(*signature))
        })
}

/// Functions that give their argument back, each with its signature and what tells an argument
/// that the signature takes. Any other fails, undefined among them.
type Probe = (&'static str, &'static str, fn(&Value) -> bool);
const PROBES: [Probe; 5] = [
    ("num", "<n:n>", Value::is_number),
    ("str", "<s:s>", Value::is_string),
    ("obj", "<o:o>", Value::is_object),
    ("nums", "<a<n>:a>", |v| match v {
        // An empty array passes any signature, and is warned about for the items it may have.
        Value::Array(items) => !items.is_empty() && items.iter().all(Value::is_number),
        v => v.is_number(),
    }),
    // An array alone would take any value, as an array of it.
    ("arr", "<(al):a>", |v| v.is_array() || v.is_null()),
];

/// The [`PROBES`], bound without their signatures, each counting in `taken` the arguments that
/// its signature takes.
fn probes(bindings: Bindings, taken: &Arc<[AtomicUsize; 5]>) -> Bindings {
    (PROBES.iter().enumerate()).fold(bindings, |bindings, (i, (name, _, takes))| {
        let taken = taken.clone();
        let probe = HostFunction::new(1, move |args, _| match args.first() {
            Some(Some(value)) if takes(value) => {
                taken[i].fetch_add(1, Ordering::Relaxed);
                Ok(Some(value.clone()))
            }
            _ => Err(jlens_core::Error::new("D3141")),
        });
        bindings.function(*name, probe)
    })
}

/// Host functions that keep what [`service`] declares of them.
fn bindings() -> Bindings {
    probes(Bindings::new(), &Arc::default())
        .function(
            "label",
            HostFunction::new(1, |_, _| Ok(Some(json!("label")))),
        )
        .function(
            "any",
            HostFunction::new(1, |args, _| Ok(args.first().cloned().flatten())),
        )
}

/// What the typing says of `text` that its value for the field `root` of a document contradicts,
/// or `None`.
fn contradiction(text: &str, root: &str) -> Option<String> {
    let typed: ResultType = service(root).result_type(text);
    let types = typed.types.as_ref()?;
    let expr = Expression::compile(text).ok()?;
    // A function converts to no value: only `$type` tells it from undefined.
    let kind = Expression::compile(&format!("$type(({text}))")).ok()?;
    let options = Options::default().max_steps(20_000);
    let bindings = bindings();
    for (i, document) in documents().iter().enumerate() {
        let document = document.get(root).unwrap_or(document);
        let Ok(value) = expr.evaluate_with(Some(document), &bindings, &options) else {
            continue;
        };
        let actual: &[JsonType] = match &value {
            None => {
                let kind = kind.evaluate_with(Some(document), &bindings, &options);
                if matches!(kind, Ok(Some(Value::String(k))) if k == "function") {
                    return Some(format!("document {i}: a function, typed {typed:?}"));
                }
                if typed.undefined.is_none() {
                    return Some(format!("document {i}: undefined, typed {typed:?}"));
                }
                continue;
            }
            Some(Value::Null) => &[JsonType::Null],
            Some(Value::Bool(_)) => &[JsonType::Boolean],
            Some(Value::Number(n)) if n.as_f64().is_some_and(|f| f.fract() == 0.0) => {
                &[JsonType::Integer, JsonType::Number]
            }
            Some(Value::Number(_)) => &[JsonType::Number],
            Some(Value::String(_)) => &[JsonType::String],
            Some(Value::Array(_)) => &[JsonType::Array],
            Some(Value::Object(_)) => &[JsonType::Object],
        };
        // A filter that is always true keeps the absent field of each item, in jsonata-js too:
        // `a[true] ?? 1`, over two items without one, is a sequence of two values that are not
        // there, and not 1.
        if value.is_none() && text.contains("[[0..1]]") && text.contains("??") {
            continue;
        }
        // A filter that gives the same position twice takes one value twice (`'a'[[0, 0]]`),
        // which the typing leaves out where the test is not known: it takes a filter of one
        // value to keep it or not.
        let twice = |items: &[Value]| {
            typed.undefined.is_some() && items.len() > 1 && items.iter().all(|v| *v == items[0])
        };
        if matches!(&value, Some(Value::Array(items)) if twice(items)) {
            continue;
        }
        if !actual.iter().any(|t| types.contains(t)) {
            return Some(format!("document {i}: {value:?}, typed {typed:?}"));
        }
    }
    None
}

/// A value to start from: `$a` is bound where a `$a :=` is around it, `$v` and `$i` in a callback
/// and after a step that numbers its items.
#[rustfmt::skip]
const LEAVES: &[&str] = &[
    "$v", "$i", "$i", "[]", "[1..3]", "[0..id]", "[2..1]", "[1..note]",
    "id", "name", "note", "items", "full", "rows", "meta", "meta.sizes", "items.price", "items.tags",
    "price", "tags", "sizes", "$", "$$", "$a", "$a", "1", "0", "'s'", "''", "[]", "[1, 2]", "[[]]", "null", "true",
    "$uppercase", "$count", "$label", "/s/", "function($x){$x}", "$substring(?, 0, 1)",
];

/// What follows an expression, with or without parentheses around it.
#[rustfmt::skip]
const SUFFIXES: &[&str] = &[
    "[]", "[]", "[]", "[0]", "[1]", "[-1]", "[true]", "[false]", "[price > 1]", "[$ > 1]", ".$", ".price", ".tags",
    ".sizes", ".$$.id", ".$$.items", ".[$]", ".($)", ".($; $)", ".*", ".$count($)", "^($)", "{'k': $}", "{'k': $}.k", " + 1", " = 1",
    " ~> $count", " ~> $exists", " ~> $label", " ~> $any", " ~> $keys", " ~> $max", " ~> $sort", " ~> $string",
    " ~> $count()", " ~> $sort()", " ~> $sort()[0]", " ~> $sort()[]", " ~> $count{'k': $}",
    "#$i[$i = 0]", "#$i.$i", "@$v.$v", "[[0..1]]", "[[]]",
    "{'k': $arr($)}", "{'k': $num($)}", "#$i{'k': $arr($i)}", "@$v{'k': $arr($v)}", "^($).($arr($))",
];

/// Functions of one argument, and what closes the call.
#[rustfmt::skip]
const CALLS: &[(&str, &str)] = &[
    ("$count(", ")"), ("$exists(", ")"), ("$max(", ")"), ("$min(", ")"), ("$average(", ")"), ("$sum(", ")"),
    ("$sort(", ")"), ("$reverse(", ")"), ("$distinct(", ")"), ("$shuffle(", ")"), ("$single(", ")"),
    ("$clone(", ")"), ("$keys(", ")"), ("$type(", ")"), ("$string(", ")"), ("$boolean(", ")"), ("$not(", ")"),
    ("$any(", ")"), ("$label(", ")"), ("$merge(", ")"), ("$spread(", ")"), ("$lookup(", ", 'k')"),
    ("$map(", ", function($v){$v})"), ("$map(", ", $string)"), ("$filter(", ", function($v){$v})"),
    ("$reduce(", ", function($p, $v){$v})"), ("$each(", ", function($v){$v})"), ("$sift(", ", function($v){$v})"),
    ("$num(", ")"), ("$num(", ")"), ("$str(", ")"), ("$str(", ")"), ("$obj(", ")"), ("$nums(", ")"), ("$arr(", ")"), ("$arr(", ")"),
    ("[", "]"), ("[", ", note]"), ("[[", "]]"), ("{'k': ", "}"), ("{'k': ", "}.k"), ("(", ")"), ("-", ""),
];

/// What joins two expressions.
#[rustfmt::skip]
const JOINS: &[(&str, &str, &str)] = &[
    ("$append(", ", ", ")"), ("[", ", ", "]"), ("(", "; ", ")"), ("($a := ", "; ", ")"), ("($a := ", "; ", ")"),
    ("(", " ?? ", ")"), ("(", " ?: ", ")"), ("(id > 1 ? ", " : ", ")"), ("", ".(", ")"), ("", ".[", "]"), ("$zip(", ", ", ")"),
    ("", "{'k': ", "}"), ("", "{'k': ", "}"), ("", "{$string($): ", "}"), ("", "#$i{'k': ", "}"), ("", "@$v{'k': ", "}"),
    ("", "#$i.(", ")"), ("", "#$i[", "]"), ("", "@$v.(", ")"), ("", "[", "]"), ("", ".{'k': ", "}"), ("", "^(", ")"),
    ("$map(", ", function($v, $i){", "})"), ("$filter(", ", function($v, $i){", "})"),
    ("($a := ", "; id > 1 ? $a := ", "; $a)"), ("($a := ", "; full[$a := ", "]; $a)"),
];

/// A warning on `text` that its evaluation over the documents contradicts: a `W0205` for the
/// argument of one of the [`PROBES`] that was given one its signature takes. Each is checked where
/// the text calls it once, as the calls are not told apart.
fn false_warning(text: &str, root: &str) -> Option<String> {
    let refused: Vec<(usize, String)> = (service(root).diagnostics(text).into_iter())
        .filter(|d| d.code == "W0205")
        .filter_map(|d| {
            // The argument starts where the probe's does, and is the probe's: that of `$max` in
            // `$num(note ~> $max)` starts there too.
            let called = |name: &str| {
                text[..d.span.start]
                    .trim_end()
                    .ends_with(&format!("${name}("))
                    && d.message.contains(&format!("of ${name} "))
            };
            let probe = PROBES.iter().position(|(name, ..)| called(name))?;
            let calls = text.matches(&format!("${}(", PROBES[probe].0)).count();
            (calls == 1).then_some((probe, d.message))
        })
        .collect();
    if refused.is_empty() {
        return None;
    }
    let expr = Expression::compile(text).ok()?;
    let taken = Arc::default();
    let bindings = probes(bindings(), &taken);
    let options = Options::default().max_steps(20_000);
    for (i, document) in documents().iter().enumerate() {
        let document = document.get(root).unwrap_or(document);
        // A failure after the call says nothing of the call.
        let _ = expr.evaluate_with(Some(document), &bindings, &options);
        for (probe, message) in &refused {
            if taken[*probe].load(Ordering::Relaxed) > 0 {
                return Some(format!("document {i}: {message}, which it took"));
            }
        }
    }
    None
}

fn expression() -> impl Strategy<Value = String> {
    let leaf = prop::sample::select(LEAVES).prop_map(str::to_owned);
    leaf.prop_recursive(5, 24, 2, |inner| {
        prop_oneof![
            4 => (inner.clone(), prop::sample::select(SUFFIXES), any::<bool>()).prop_map(
                |(e, suffix, alone)| if alone { format!("{e}{suffix}") } else { format!("({e}){suffix}") }
            ),
            3 => (inner.clone(), prop::sample::select(CALLS))
                .prop_map(|(e, (before, after))| format!("{before}{e}{after}")),
            2 => (inner.clone(), prop::sample::select(JOINS), inner)
                .prop_map(|(a, (before, between, after), b)| format!("{before}{a}{between}{b}{after}")),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    #[test]
    fn a_result_is_what_its_type_says(text in expression(), root in prop::sample::select(ROOTS)) {
        let found = contradiction(&text, root);
        prop_assert!(found.is_none(), "{text}, over `{root}`\n  {}", found.unwrap());
    }

    #[test]
    fn an_argument_refused_is_never_taken(text in expression(), root in prop::sample::select(ROOTS)) {
        let found = false_warning(&text, root);
        prop_assert!(found.is_none(), "{text}, over `{root}`\n  {}", found.unwrap());
    }

    #[test]
    fn a_variable_not_declared_is_not_bound(text in program(), hole in any::<prop::sample::Index>()) {
        let found = false_unknown(&text, hole);
        prop_assert!(found.is_none(), "{}", found.unwrap());
    }
}

/// Arguments that the signatures of the [`PROBES`] take, which the typing refused before
/// (0.40 #60): no warning, and one where the type is known not to be taken.
#[test]
fn each_argument_is_refused_as_it_is_given() {
    for (text, root, refused) in [
        ("full{'k': $arr($)}", "", false),
        ("full#$i{'k': $arr($i)}", "", false),
        ("full@$v{'k': $arr($v)}", "", false),
        ("name[[0, 0]]{'k': $arr($)}", "", false),
        ("full{'k': $num($)}", "", false),
        ("full{'k': $str($)}", "", true),
        ("id{'k': $arr($)}", "", true),
        ("rows^(id).($arr($))", "", false),
        ("$sort([note].$).($arr($))", "", false),
        ("((id.[$]).($)).($arr($))", "", false),
        ("id.[$]@$v.($arr($v))", "", false),
        ("full#$i.[$, 1].($arr($))", "", false),
        ("rows#$i[0].($arr($))", "", false),
        ("(rows)[true]#$i[1]{'k': $arr($)}", "", false),
        ("($i := full; note#$i{'k': $arr($i)})", "", false),
        ("($i := full; id#$j{'k': $arr($j)})", "", true),
        ("((id.[$]).($))^($).($arr($))", "", false),
        ("[1, ($arr($)).$].($)", "", true),
        ("[1, ($arr($)).$].($)", "full", false),
        ("$uppercase@$v.(($){'k': $arr($)})", "full", false),
        ("(1)@$v.(($).($arr($)))", "full", true),
        ("$zip(full, full).((1)#$i{'k': $arr($i)})", "", false),
        ("full#$i.($arr($i))", "", true),
        ("[1..3].($str($))", "", true),
        ("$str([])", "", true),
        ("$nums([])", "", false),
    ] {
        let codes: Vec<_> = (service(root).diagnostics(text).into_iter())
            .map(|d| d.code)
            .collect();
        assert_eq!(
            codes,
            vec!["W0205"; usize::from(refused)],
            "{text} over `{root}`"
        );
        assert_eq!(false_warning(text, root), None, "{text} over `{root}`");
    }
}

/// Where a [`program`] may read `$a`.
const HOLE: &str = "HOLE";

/// What a program is made of: what assigns `$a`, or binds it, where it runs once, several times,
/// not at all or later; each part around `S`, another program.
#[rustfmt::skip]
const PARTS: &[&str] = &[
    HOLE, HOLE, HOLE, "$a := 1", "$a := 1", "$b := HOLE", "(S; S)", "(S; S)", "(S; S; S)", "(S)", "[S, S]", "{'k': S, 'j': S}",
    "(id > 1 ? S : S)", "(id > 1 and S)", "(note ?? S)", "(note ?: S)", "$string(S)", "$append(S, S)",
    "(function($a){(S; S)})(1)", "(function($b){(S; S)})(1)", "$map(full, function($a){(S; S)})", "$map(full, function(){[S, S]})",
    "($f := function(){(S; S)}; S; $f())", "($f := function(){[S, HOLE]}; $a := 2; $f())", "($g := $uppercase; $f := $g; S)",
    "full[S]", "full.[S, S]", "full.(S; S)", "full^(S)", "full{'k': S}", "full{$string(S): S}", "(full)[S]", "($)[S]",
    "items@$a.[S]", "items#$a.(S; S)", "items@$a[S]", "items#$a{'k': S}", "items@$a.price.[S]", "[items@$a.price, S]",
    "(items#$a.price).{'k': S, 'p': %.price}", "(items#$a.price){'k': S}", "(S; items@$a.price).{'k': S, 'p': %.price}",
    "($t := |$|{'z': S}|; S; meta ~> $t)", "(meta ~> |$|{'z': S}|)", "(id ~> $string()[S])",
    // An assignment that the next item, or what follows the transform, reads (0.40 #76).
    "full.[S, $a := 1]", "full[[S, $a := 1]]", "full{$string($): [S, $a := 1]}", "full.[S, meta ~> |$|{'z': $a := 1}|]",
    "($t := |$|{'z': S}|; meta ~> $t; S)", "[meta ~> |$|{'z': $a := 1}|, S]", "(meta ~> |$[$a := 1]|{'z': S}|; S)",
];

/// An expression that assigns `$a` in some places, with a [`HOLE`] in others.
fn program() -> impl Strategy<Value = String> {
    let part = prop::sample::select(PARTS);
    (prop::collection::vec(part, 1..14)).prop_map(|parts| {
        let mut text = "(S; S; S)".to_owned();
        for part in parts {
            text = text.replacen('S', part, 1);
        }
        text.replace('S', HOLE)
    })
}

/// What is said of `$a`, read at one of the holes of `text`, that its evaluation over the
/// documents contradicts; the other holes are numbers. A `W0204` says that nothing binds it there,
/// and so do the reads of the expression where they give `a` as a binding and not as one of its
/// locals.
fn false_unknown(text: &str, hole: prop::sample::Index) -> Option<String> {
    let holes: Vec<usize> = text.match_indices(HOLE).map(|(i, _)| i).collect();
    if holes.is_empty() {
        return None;
    }
    let at = holes[hole.index(holes.len())];
    let probe = "$probe($exists($a))";
    let text = format!(
        "{}{probe}{}",
        text[..at].replace(HOLE, "0"),
        text[at + HOLE.len()..].replace(HOLE, "0")
    );
    let service = service("")
        .with_variable("declared", None)
        .with_function(FunctionDecl::new("probe", ""));
    let warned = (service.diagnostics(&text).into_iter())
        .any(|d| d.code == "W0204" && &text[d.span.start..d.span.end] == "$a");
    let expr = Expression::compile(&text).ok()?;
    let reads = expr.reads();
    let local = reads.locals().contains("a");
    let foreign = reads.binding("a").is_some() && !local;
    // The reads take a name for a local where they do not tell: any that a transform may assign,
    // one that the value of a later pair assigns, and in a function, one that the tuples after it
    // carry.
    let told = |text: &str| {
        !["|", "'j'", "function"]
            .iter()
            .any(|part| text.contains(part))
    };
    if warned && local && told(&text) {
        return Some(format!(
            "{text}\n  a local, which the service says nothing binds"
        ));
    }
    if !warned && !foreign {
        return None;
    }
    let bound = Arc::new(AtomicUsize::new(0));
    let seen = bound.clone();
    let probe = HostFunction::new(1, move |args, _| {
        if args[0] == Some(json!(true)) {
            seen.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Some(json!(1)))
    });
    let bindings = bindings().function("probe", probe);
    let options = Options::default().max_steps(20_000);
    for (i, document) in documents().iter().enumerate() {
        let _ = expr.evaluate_with(Some(document), &bindings, &options);
        if bound.load(Ordering::Relaxed) > 0 {
            let by = if warned { "the service" } else { "`reads`" };
            return Some(format!(
                "{text}\n  document {i}: `$a` has a value, though {by} says nothing binds it"
            ));
        }
    }
    None
}

/// The cases of roadmap 0.40 #59 and #60, each with its types and the operand that may make it
/// undefined, checked against its values too.
#[test]
fn each_case_is_typed_as_it_evaluates() {
    use JsonType::{Array, Boolean, Integer, Number, String};
    let service = service("");
    for (text, types, undefined) in [
        // `~>` between two functions composes them: the result is a function, of no JSON type.
        ("$uppercase ~> $count", None, None),
        ("$uppercase ~> $label", None, None),
        ("function($x){$x} ~> $count", None, None),
        ("$substring(?, 0, 1) ~> $count", None, None),
        ("/s/ ~> $exists", None, None),
        ("($f := $uppercase; $f ~> $count)", None, None),
        ("(id > 1 ? $uppercase : 'a') ~> $count", None, None),
        ("[$uppercase][0] ~> $count", None, None),
        ("$map(full, function($v){$uppercase}) ~> $count", None, None),
        ("(/s/ ?? id)", None, None),
        // A call on the right takes a function as its argument, and a value that is no function
        // and gives none is applied.
        ("$uppercase ~> $count()", Some(vec![Number]), None),
        ("[$uppercase] ~> $count", Some(vec![Number]), None),
        ("name ~> $uppercase ~> $length", Some(vec![Number]), None),
        (
            "$map(full, function($v){$v}) ~> $count",
            Some(vec![Number]),
            None,
        ),
        ("$map(full, $string) ~> $count", Some(vec![Number]), None),
        ("$match(name, /n/) ~> $count", Some(vec![Number]), None),
        ("$any(id) ~> $exists", Some(vec![Boolean]), None),
        ("{'a': id} ~> $count", Some(vec![Number]), None),
        // The filters after a call that `~>` applies are never evaluated.
        ("[3, 1] ~> $sort()[0]", Some(vec![Array]), None),
        // `[]` keeps an empty array that the steps before did not run over.
        ("items[]", Some(vec![Array]), None),
        (
            "($a := items[]; $sum($a.price))",
            Some(vec![Number]),
            Some("$a"),
        ),
        (
            "$max(meta.sizes[])",
            Some(vec![Number]),
            Some("$max(meta.sizes[])"),
        ),
        (
            "($a := (rows)[0][] ?? []; $max($a))",
            Some(vec![Number]),
            Some("$max($a)"),
        ),
        ("$max(full[])", Some(vec![Number]), None),
        ("id^($)[]", Some(vec![Array]), None),
        // An array known to have items has a greatest one.
        ("$max([1, 2])", Some(vec![Number]), None),
        ("$min([id])", Some(vec![Number]), None),
        ("$average($sort(full))", Some(vec![Number]), None),
        ("$max($append(full, meta.sizes))", Some(vec![Number]), None),
        ("$max([])", Some(vec![Number]), Some("$max([])")),
        (
            "$max(items.price ?? [])",
            Some(vec![Number]),
            Some("$max(items.price ?? [])"),
        ),
        // An array constructor inside a path gives one array for each item.
        ("(rows.[$])[0]", Some(vec![Number, Array]), Some("rows")),
        ("full.[$, id]", Some(vec![Array]), None),
        ("[[1]]", Some(vec![Array]), None),
        // The array constructor that starts a path ends it where it is empty.
        ("$max([note].$)", Some(vec![Number]), Some("$max([note].$)")),
        // One row alone that a filter kept is the value, which gives its items.
        ("(rows[true])[0]", Some(vec![Number, Array]), Some("[true]")),
        ("$distinct(full[])", Some(vec![Number, Array]), None),
        ("full[0]", Some(vec![Number]), Some("[0]")),
        // `[]` and a range are arrays, and a position is a number (0.40 #60).
        ("[]", Some(vec![Array]), None),
        ("$append([], full)", Some(vec![Array]), None),
        ("$max([1..3])", Some(vec![Number]), None),
        ("$max([1..id])", Some(vec![Number]), Some("$max([1..id])")),
        ("$sum([1..id].($ * 2))", Some(vec![Number]), None),
        ("$count(full#$i[$i > 0])", Some(vec![Number]), None),
        // What a filter kept of an array constructor is one item of the one around it.
        (
            "[[1, id][$ > 0]][0]",
            Some(vec![Integer, Number, Array]),
            Some("[0]"),
        ),
        // A sort gives the rows as they are, but for one alone.
        ("(rows^(id))[0]", Some(vec![Number, Array]), Some("rows")),
        // The empty array of a constructor that starts a path is one item to a path over it.
        (
            "$sort([note].$).$count($)",
            Some(vec![Number, Array]),
            Some("$sort([note].$)"),
        ),
        // Positions may take one value twice.
        ("name[[0, 0]]", Some(vec![String, Array]), Some("[[0, 0]]")),
        ("(id)[[0..1]]", Some(vec![Integer, Array]), Some("[[0..1]]")),
        ("id", Some(vec![Integer]), None),
        ("name", Some(vec![String]), None),
    ] {
        let typed = service.result_type(text);
        assert_eq!(typed.types, types, "{text}");
        let cause = typed.undefined.map(|s| &text[s.start..s.end]);
        assert_eq!(cause, undefined, "{text}");
        assert_eq!(contradiction(text, ""), None, "{text}");
    }
}
