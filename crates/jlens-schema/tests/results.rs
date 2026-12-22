//! What the typing says of a result holds: random expressions over documents that follow a schema
//! give a value of one of the types it names, and one where it says there always is one. The
//! generators of `robustness.rs` join tokens, which seldom makes an expression that evaluates;
//! this one joins expressions, so that a function reads what a path, an array constructor or
//! another function gives (0.40 #59).

use jlens_core::{Bindings, Expression, Options};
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
    LanguageService::new(Some(schema(root)))
        .with_function(FunctionDecl::new("label", "").signature("<x:s>"))
        .with_function(FunctionDecl::new("any", ""))
}

/// Host functions that keep what [`service`] declares of them.
fn bindings() -> Bindings {
    Bindings::new()
        .function(
            "label",
            jlens_core::HostFunction::new(1, |_, _| Ok(Some(json!("label")))),
        )
        .function(
            "any",
            jlens_core::HostFunction::new(1, |args, _| Ok(args.first().cloned().flatten())),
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
        if !actual.iter().any(|t| types.contains(t)) {
            return Some(format!("document {i}: {value:?}, typed {typed:?}"));
        }
    }
    None
}

/// A value to start from: `$a` is bound where a `$a :=` is around it.
#[rustfmt::skip]
const LEAVES: &[&str] = &[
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
    ("[", "]"), ("[", ", note]"), ("[[", "]]"), ("{'k': ", "}"), ("{'k': ", "}.k"), ("(", ")"), ("-", ""),
];

/// What joins two expressions.
#[rustfmt::skip]
const JOINS: &[(&str, &str, &str)] = &[
    ("$append(", ", ", ")"), ("[", ", ", "]"), ("(", "; ", ")"), ("($a := ", "; ", ")"), ("($a := ", "; ", ")"),
    ("(", " ?? ", ")"), ("(", " ?: ", ")"), ("(id > 1 ? ", " : ", ")"), ("", ".(", ")"), ("", ".[", "]"), ("$zip(", ", ", ")"),
];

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
}

/// The cases of roadmap 0.40 #59, each with its types and the operand that may make it undefined,
/// checked against its values too.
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
