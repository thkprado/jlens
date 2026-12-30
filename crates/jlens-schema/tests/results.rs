//! What the typing says of a result holds: random expressions over documents that follow a schema
//! give a value of one of the types it names, and one where it says there always is one. The
//! generators of `robustness.rs` join tokens, which seldom makes an expression that evaluates;
//! this one joins expressions, so that a function reads what a path, an array constructor or
//! another function gives (0.40 #59).
//!
//! The warnings hold too, wherever the walk goes (0.40 #60): an argument it says a signature
//! refuses never has a type the signature takes, in a filter, a callback, a group-by or a step
//! that numbers its items; and a variable it says nothing binds is not bound when it is read.
//! Nor is one that the reads of the expression leave to the application alone (0.40 #76), of
//! which the service always warns; and what the answer of `uses` does not tell of two schemas
//! changes nothing for the expression (0.41 #17).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use jlens_core::ast::{BinaryOp, Node, NodeId, NodeKind, Span};
use jlens_core::audit::{Outcome, Tracer};
use jlens_core::{Bindings, Diagnostic, Expression, HostFunction, Options};
use jlens_schema::{FunctionDecl, JsonType, LanguageService, ResultCheck, ResultType, Schema};
use proptest::prelude::*;
use serde_json::{Value, json};

/// Arrays that may be empty (`items`, `meta.sizes`, `rows` and its items, `tags`), one that may
/// not (`full`), fields that may be missing (`note`, `tags`), an object whose one field is an
/// array of arrays (`grid`), one of any field (`prices`) and one whose fields a pattern tells of
/// (`by`), and a tuple (`spot`).
fn described() -> Value {
    json!({
        "type": "object",
        "required": ["id", "name", "items", "meta", "full", "rows", "grid", "prices", "by", "spot"],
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
            },
            "grid": {
                "type": "object",
                "required": ["cells"],
                "properties": {"cells": {"type": "array", "items": {
                    "type": "array", "items": {"type": "number"}
                }}}
            },
            "prices": {"type": "object", "additionalProperties": {"type": "number"}},
            "by": {
                "type": "object",
                "patternProperties": {"^x-": {"type": "string"}},
                "additionalProperties": {"type": "number"}
            },
            "spot": {
                "type": "array", "prefixItems": [{"type": "integer"}, {"type": "string"}],
                "items": false, "minItems": 2
            }
        }
    })
}

/// The schema [`described`], or that of its field `root` alone where it is not empty.
fn schema(root: &str) -> Schema {
    schema_of(&described(), root)
}

fn schema_of(schema: &Value, root: &str) -> Schema {
    Schema::from_json_schema(schema["properties"].get(root).unwrap_or(schema)).unwrap()
}

/// What an edit of the schema [`described`] writes at a place, and `null` where it takes out
/// what is there: each thing that the typing reads of a value, changed. None changes whether the
/// items of an array are arrays, or may be empty ones: a path goes over the items of both, which
/// an answer does not tell where the expression reads nothing of them (`spot.%.id`).
fn edits() -> Vec<(&'static str, Value)> {
    vec![
        ("/title", json!("the schema as it is")),
        // Fields that the schema names, and whether they are there.
        ("/properties/id", json!({"type": "string"})),
        ("/properties/name/type", json!(["string", "null"])),
        ("/properties/name/enum", json!(["n", "x"])),
        (
            "/properties/items/items/properties/price",
            json!({"type": "string"}),
        ),
        ("/properties/items/items/properties/tags", Value::Null),
        ("/properties/items/items/required", json!(["price", "tags"])),
        ("/required", json!(["id", "items"])),
        // Those it does not name.
        ("/additionalProperties", json!(true)),
        (
            "/properties/prices/additionalProperties",
            json!({"type": "string"}),
        ),
        (
            "/properties/prices/additionalProperties",
            json!({"type": "array", "items": {"type": "number"}}),
        ),
        ("/properties/prices/additionalProperties", json!(true)),
        ("/properties/prices/additionalProperties", json!(false)),
        (
            "/properties/meta/additionalProperties",
            json!({"type": "string"}),
        ),
        (
            "/properties/meta/patternProperties",
            json!({"^k": {"type": "string"}}),
        ),
        (
            "/properties/by/additionalProperties",
            json!({"type": "string"}),
        ),
        (
            "/properties/by/patternProperties",
            json!({"^x-": {"type": "number"}}),
        ),
        (
            "/properties/by/patternProperties",
            json!({"^y-": {"type": "string"}}),
        ),
        // The items of an array: whether there is one, and those of a tuple.
        ("/properties/items/minItems", json!(1)),
        ("/properties/rows/minItems", json!(1)),
        ("/properties/full/minItems", Value::Null),
        (
            "/properties/full/items",
            json!({"type": ["number", "null"]}),
        ),
        (
            "/properties/spot/prefixItems",
            json!([{"type": "string"}, {"type": "integer"}]),
        ),
        (
            "/properties/spot/prefixItems",
            json!([{"type": "integer"}, {"type": "boolean"}]),
        ),
        (
            "/properties/spot",
            json!({"type": "array", "items": {"type": ["integer", "string"]}, "minItems": 2}),
        ),
        ("/properties/spot/minItems", Value::Null),
    ]
}

/// The schema [`described`] with one of the [`edits`].
fn edited(edit: &(&str, Value)) -> Value {
    let (place, value) = edit;
    let (object, keyword) = place.rsplit_once('/').unwrap();
    let mut schema = described();
    let object = schema.pointer_mut(object).unwrap().as_object_mut().unwrap();
    match value {
        Value::Null => object.remove(keyword),
        value => object.insert(keyword.to_owned(), value.clone()),
    };
    schema
}

/// Documents that follow [`schema`]: arrays with no item, one and two, and the optional fields
/// there and missing.
fn documents() -> [Value; 5] {
    [
        json!({
            "id": 1, "name": "n", "items": [], "meta": {"sizes": []}, "full": [1], "rows": [],
            "grid": {"cells": []}, "prices": {}, "by": {}, "spot": [1, "s"]
        }),
        json!({
            "id": 2, "name": "n", "note": "x", "items": [{"price": 2.5, "tags": ["t"]}],
            "meta": {"sizes": [4]}, "full": [3], "rows": [[]],
            "grid": {"cells": [[]]}, "prices": {"usd": 1.5}, "by": {"z": 1.5}, "spot": [0, ""]
        }),
        json!({
            "id": 0, "name": "", "note": "", "items": [{"price": 2, "tags": []}, {"price": 3}],
            "meta": {"sizes": [4, 1]}, "full": [1, 2], "rows": [[1], [2, 3]],
            "grid": {"cells": [[1], [2.5, 3]]}, "prices": {"usd": 1, "eur": 2},
            "by": {"x-a": "s", "z": 2, "y-b": 3}, "spot": [2, "t"]
        }),
        json!({
            "id": 1, "name": "n", "items": [{"price": 0, "tags": []}],
            "meta": {"sizes": [0]}, "full": [0], "rows": [[7]],
            "grid": {"cells": [[7]]}, "prices": {"usd": 0}, "by": {"x-a": "s"}, "spot": [1, "s"]
        }),
        json!({
            "id": 1, "name": "n", "items": [{"price": 1}, {"price": 1, "tags": ["a", "b"]}],
            "meta": {"sizes": []}, "full": [5, 5, 5], "rows": [[], []],
            "grid": {"cells": [[], []]}, "prices": {}, "by": {"x-a": "s", "x-b": "s"}, "spot": [3, "u"]
        }),
    ]
}

/// The field of the documents that an expression is evaluated against, instead of each document:
/// an array, whose items a path of field names runs over where any other first step runs once.
const ROOTS: &[&str] = &[
    "", "", "", "", "items", "rows", "full", "grid", "meta", "prices", "by", "spot",
];

fn service(root: &str) -> LanguageService {
    service_of(schema(root))
}

fn service_of(schema: Schema) -> LanguageService {
    let service = LanguageService::new(Some(schema))
        .with_function(FunctionDecl::new("label", "").signature("<x:s>"))
        .with_function(FunctionDecl::new("any", ""));
    PROBES
        .iter()
        .fold(service, |service, (name, signature, _)| {
            service.with_function(FunctionDecl::new(*name, "").signature(*signature))
        })
}

/// Functions that give their first argument back, each with its signature and what tells an
/// argument that the signature takes, the first or the only other. Any other fails, undefined
/// among them.
type Probe = (&'static str, &'static str, fn(&Value) -> bool);
const PROBES: [Probe; 6] = [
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
    ("pair", "<nn?:n>", Value::is_number),
];

/// The [`PROBES`], bound without their signatures: each takes what its signature does.
fn probes(bindings: Bindings) -> Bindings {
    PROBES.iter().fold(bindings, |bindings, (name, _, takes)| {
        let arity = if *name == "pair" { 2 } else { 1 };
        let probe = HostFunction::new(arity, move |args, _| {
            let given = args.iter().all(|a| a.as_ref().is_some_and(takes));
            match args.first() {
                Some(Some(value)) if given => Ok(Some(value.clone())),
                _ => Err(jlens_core::Error::new("D3141")),
            }
        });
        bindings.function(*name, probe)
    })
}

/// Host functions that keep what [`service`] declares of them.
fn bindings() -> Bindings {
    probes(Bindings::new())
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
            Some(Value::Null) => {
                // A number that is none (`0 / 0`, `$parseInteger('n', '#0')`) is written so.
                let kind = kind.evaluate_with(Some(document), &bindings, &options);
                if matches!(kind, Ok(Some(Value::String(k))) if k != "null") {
                    continue;
                }
                &[JsonType::Null]
            }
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
        // What a comparison with each type tells of the value (0.41 #17).
        for expected in EVERY_TYPE {
            let given = actual.contains(expected);
            let check = typed.check(&[*expected]);
            if check
                == if given {
                    ResultCheck::Never
                } else {
                    ResultCheck::Always
                }
            {
                return Some(format!("document {i}: {value:?}, {check:?} a {expected:?}"));
            }
        }
    }
    None
}

const EVERY_TYPE: &[JsonType] = &[
    JsonType::Null,
    JsonType::Boolean,
    JsonType::Integer,
    JsonType::Number,
    JsonType::String,
    JsonType::Array,
    JsonType::Object,
];

/// A value to start from: `$a` is bound where a `$a :=` is around it, `$v` and `$i` in a callback
/// and after a step that numbers its items.
#[rustfmt::skip]
const LEAVES: &[&str] = &[
    "$v", "$i", "$i", "[]", "[1..3]", "[0..id]", "[2..1]", "[1..note]",
    "id", "name", "note", "items", "full", "rows", "meta", "meta.sizes", "items.price", "items.tags",
    "price", "tags", "sizes", "$", "$$", "$a", "$a", "1", "0", "'s'", "''", "[]", "[1, 2]", "[[]]", "null", "true",
    "$uppercase", "$count", "$label", "/s/", "function($x){$x}", "$substring(?, 0, 1)",
    // What `*` reads, a parent, and numbers whole and not (0.41 #17).
    "*", "*", "**", "grid", "cells", "prices", "prices.usd", "by", "by.`x-a`", "by.z", "spot", "spot[0]", "spot[1]", "%", "%.id", "%.full",
    "1.5", "0.5", "'12'", "$millis()",
    // Names, where a path starts with them, and texts.
    "'items'", "'full'", "'spot'", "'price'",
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
    // The arrays of a path with a parent operator, the fields `$sift` keeps, and sums of whole
    // numbers and others (0.41 #17).
    ".%", ".%", ".%.full", ".%.rows", ".%.items", ".%.tags", ".%.cells", ".%.[full]", ".%.(rows)", ".%.%.rows",
    ".%.$sort(full)", ".%[0]", ".%.rows[0]", ".%.rows[0][0]", ".%{'k': $arr($)}", ".full", ".rows", ".grid", ".cells", ".id", ".name",
    ".**", " / 2", " * 2", " % 2", " - 1", " + 0.5", " > 1", " > 's'", " = 's'", " & ''",
    " ~> |$|{'k': 1}|", " ~> |items|{'k': $num(price)}|", " ~> |meta|{'k': $arr(sizes)}, ['sizes']|",
    " ~> |$|{'price': 's'}, $str(price)|", " ~> |[$, $]|{'price': 's', 'k': $num(price)}|", " ~> $round(?, 1)", " ~> $pair(?, 1)",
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
    // Numbers, objects some of whose fields are kept, functions applied in part, and transforms
    // that nothing here applies (0.41 #17).
    ("$floor(", ")"), ("$ceil(", ")"), ("$round(", ")"), ("$round(", ", 1)"), ("$round(2.55, ", ")"), ("$abs(", ")"),
    ("$sqrt(", ")"), ("$power(", ", 2)"), ("$length(", ")"), ("$number(", ")"), ("$parseInteger(", ", '#0')"), ("$toMillis(", ")"),
    ("$sift(", ", function($v, $k){$k != 'id'})"), ("($sift(", ", function($v, $k){$k = 'id'}) ?? $$)"),
    ("($sift($$, function($v, $k){$k != 'full'}) ?? ", ")"), ("($sift(meta, function($v, $k){$k = 'j'}) ?? meta).(", ")"),
    ("$pair(", ", ?)(1)"), ("$pair(?, ", ")(1)"), ("$map(full, $pair(?, ", "))"), ("1 ~> $pair(", ", ?)"), ("$pair(1, ", ")"),
    ("$round(", ", ?)(1)"), ("$round(?, ", ")(1.5)"), ("$substring(?, ", ")('abc')"), ("$join(", ", ?)('-')"), ("$append(?, ", ")(1)"),
    ("$map(", ", |$|{'k': $num(price)}|)"), ("($t := |$|{'k': $num(price)}|; ", " ~> $t)"),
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
    // Arithmetic, and transforms (0.41 #17).
    ("", " + ", ""), ("", " * ", ""), ("", " / ", ""), ("", " > ", ""), ("", " = ", ""), ("", ".%.(", ")"),
    ("(", " ~> |", "|{'j': 1, 'k': j}|)"), ("(", " ~> |$|{'k': ", "}|)"), ("(", " ~> |items|{'k': ", "}|)"), ("(", " ~> |$|{'price': 's'}, ", "|)"),
    // A function of the expression's by the name of a built-in, which gives its callback all.
    ("($map := function($a, $f){$f($a, 's')}; $map(", ", function($v, $i){", "}))"),
    // What the key of an order-by assigns.
    ("", "^($string([$a := ", "])).($a)"),
];

/// What an evaluation gives of the nodes that `warnings`, each a code and where it points, are
/// about.
struct Watch<'d> {
    warnings: &'d [(String, Span)],
    /// The last value of each node.
    last: HashMap<NodeId, Given>,
    /// A warning that a value contradicts.
    wrong: Option<String>,
}

/// What a node gave.
#[derive(Clone, Copy, PartialEq)]
enum Given {
    Nothing,
    /// An array with no items, which passes any signature: a call that would refuse the items it
    /// may have is warned about.
    Empty,
    Value,
}

impl Tracer for Watch<'_> {
    fn exit(&mut self, node: &Node, outcome: Outcome<'_>) {
        let value = match outcome {
            Outcome::Value(value) => Some(value),
            Outcome::Error(_) => None,
        };
        let given = match value {
            Some(v) if v.type_name() == "array" && v.to_json() == Some(json!([])) => Given::Empty,
            // A number that is none, `0 / 0`, which a host function is given as `null`.
            Some(v) if v.type_name() == "number" && v.to_json() == Some(Value::Null) => {
                Given::Nothing
            }
            Some(v) if !v.is_undefined() => Given::Value,
            _ => Given::Nothing,
        };
        self.last.insert(node.id, given);
        let Some(value) = value else { return };
        // A literal compared with is not always evaluated.
        let last = |n: &Node| {
            let literal = matches!(n.kind, NodeKind::String { .. });
            let unread = if literal {
                Given::Value
            } else {
                Given::Nothing
            };
            self.last.get(&n.id).copied().unwrap_or(unread)
        };
        let there = |n: &Node| last(n) != Given::Nothing;
        // An argument that the call, or a call of what its partial application gives, took.
        let taken = |procedure: &Node, args: &[Node], span: Span| {
            let given =
                |args: &[Node]| (args.iter()).any(|a| a.span == span && last(a) == Given::Value);
            given(args) || matches!(&procedure.kind, NodeKind::Partial { args, .. } if given(args))
        };
        let wrong = self.warnings.iter().find(|(code, span)| {
            match (code.as_str(), &node.kind) {
                // A field that is never there. A name may end before its node does (`a[0]`), whose
                // group makes an object of nothing, and whose `[]` before a filter an array of it
                // (`a[][true]`): the documents have no `null`.
                ("W0201", NodeKind::Name { .. }) => {
                    let name = node.span.start == span.start && node.pos == span.end;
                    let there = given != Given::Nothing && value.to_json() != Some(json!([null]));
                    name && node.attrs().group.is_none() && there
                }
                // What a call, an operator or a negation never takes: it fails.
                ("W0205", NodeKind::Function { procedure, args }) => taken(procedure, args, *span),
                ("W0205", NodeKind::Apply { lhs, rhs }) => {
                    given != Given::Nothing && taken(rhs, std::slice::from_ref(&**lhs), *span)
                }
                ("W0207" | "W0209", NodeKind::Binary { lhs, rhs, .. }) => [lhs, rhs]
                    .iter()
                    .any(|side| side.span == *span && there(side)),
                ("W0208", NodeKind::Binary { lhs, rhs, .. }) => {
                    node.span == *span && there(lhs) && there(rhs)
                }
                ("W0211", NodeKind::Negate { expr }) => expr.span == *span && there(expr),
                // Two values that are never equal.
                ("W0206" | "W0210", NodeKind::Binary { op, lhs, rhs }) => {
                    let equal = match op {
                        BinaryOp::Eq => value.as_bool() == Some(true),
                        BinaryOp::Ne => value.as_bool() == Some(false),
                        _ => false,
                    };
                    rhs.span == *span && there(lhs) && equal
                }
                _ => false,
            }
        });
        if let (Some((code, span)), None) = (wrong, &self.wrong) {
            self.wrong = Some(format!("{code} at {}..{}", span.start, span.end));
        }
    }
}

/// A warning on `text` that its evaluation over the documents contradicts: a field that is there,
/// an argument or an operand that was taken, two values that are equal.
fn false_warning(text: &str, root: &str) -> Option<String> {
    let warnings: Vec<(String, Span)> = (service(root).diagnostics(text).into_iter())
        .map(|d| (d.code, d.span))
        .collect();
    if warnings.is_empty() {
        return None;
    }
    let expr = Expression::compile(text).ok()?;
    let bindings = bindings();
    let options = Options::default().max_steps(20_000);
    for (i, document) in documents().iter().enumerate() {
        let document = document.get(root).unwrap_or(document);
        let mut watch = Watch {
            warnings: &warnings,
            last: HashMap::new(),
            wrong: None,
        };
        let _ = expr.evaluate_traced(Some(document), &bindings, &options, &mut watch);
        if let Some(wrong) = watch.wrong {
            return Some(format!("document {i}: {wrong}, which is not so"));
        }
    }
    None
}

/// What `text` is told over the schemas with the `old` and the `new` one of the [`edits`], which
/// differs though the answer of `uses` is the same: a warning, but for the name that one of a
/// field they do not have suggests, or the type of the result.
fn untold(text: &str, root: &str, old: usize, new: usize) -> Option<String> {
    let expr = Expression::compile(text).ok()?;
    let edits = edits();
    let service = |edit: usize| service_of(schema_of(&edited(&edits[edit]), root));
    let (old, new) = (service(old), service(new));
    let uses = old.uses_of(&expr);
    if uses != new.uses_of(&expr) {
        return None;
    }
    let (before, after) = (told(&old, text), told(&new, text));
    let uses = serde_json::to_string(&uses).unwrap();
    (before != after).then(|| format!("both use {uses}\n  {before:?}\n  {after:?}"))
}

/// The warnings on `text`, each with its code, its place and, but for that of a field the schema
/// does not have, its message; and the type of the result. Those inside a part that is never
/// evaluated (`W0216`), which the expression does not use, are left out.
fn told(service: &LanguageService, text: &str) -> (Vec<(String, Span, String)>, ResultType) {
    let warnings = service.diagnostics(text);
    let unused: Vec<Span> = (warnings.iter().filter(|d| d.code == "W0216"))
        .map(|d| d.span)
        .collect();
    let used = |d: &Diagnostic| {
        !(unused.iter()).any(|s| *s != d.span && s.start <= d.span.start && d.span.end <= s.end)
    };
    let warnings = (warnings.into_iter().filter(used)).map(|d| {
        let message = if d.code == "W0201" {
            String::new()
        } else {
            d.message
        };
        (d.code, d.span, message)
    });
    (warnings.collect(), service.result_type(text))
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
    fn a_warning_holds(text in expression(), root in prop::sample::select(ROOTS)) {
        let found = false_warning(&text, root);
        prop_assert!(found.is_none(), "{text}, over `{root}`\n  {}", found.unwrap());
    }

    /// What the answer of `uses` does not tell changes nothing for the expression.
    #[test]
    fn two_schemas_of_one_answer_say_the_same(
        text in expression(),
        root in prop::sample::select(ROOTS),
        old in 0..edits().len(),
        new in 0..edits().len(),
    ) {
        let found = untold(&text, root, old, new);
        prop_assert!(
            found.is_none(),
            "{text}, over `{root}`, {:?} and {:?}\n  {}", edits()[old], edits()[new], found.unwrap()
        );
    }

    #[test]
    fn a_variable_not_declared_is_not_bound(
        (text, rooted) in program(),
        hole in any::<prop::sample::Index>(),
    ) {
        let found = false_unknown(&text, rooted, hole);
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
        (
            "($f := function(){note#$i{'k': $arr($i)}}; $i := full; $f())",
            "",
            false,
        ),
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

/// The forms that the review of 0.41 found typed as they do not evaluate, or warned about where
/// nothing is wrong (roadmap 0.41 #17): each with its types, what may make it undefined, and what
/// is warned about.
#[test]
fn each_form_of_the_review_is_typed_as_it_evaluates() {
    use JsonType::{Array, Integer, Number, Object, String};
    /// The expression, the field its context is, the types, the cause of undefined, the warnings.
    #[rustfmt::skip]
    type Row<'a> = (&'a str, &'a str, Option<&'a [JsonType]>, Option<&'a str>, &'a [&'a str]);
    #[rustfmt::skip]
    let cases: &[Row] = &[
        // The arrays of a path with a parent operator give their items, one alone where there is
        // one.
        ("id.%.full", "", Some(&[Number, Array]), None, &[]),
        ("id.%.items", "", Some(&[Array, Object]), Some("items"), &[]),
        ("id.%.(full)", "", Some(&[Number, Array]), None, &[]),
        ("id.%.$sort(full)", "", Some(&[Number, Array]), None, &[]),
        ("id.%.[full]", "", Some(&[Array]), None, &[]),
        ("id.%.full[]", "", Some(&[Array]), None, &[]),
        ("(id.%).full", "", Some(&[Array]), None, &[]),
        ("id.%.($num(full))", "", Some(&[Number]), None, &["W0205 full"]),
        ("(id.%.full).($num($))", "", Some(&[Number, Array]), None, &[]),
        ("price.%", "items", Some(&[Array, Object]), Some("price"), &[]),
        ("(id.%.rows[0][]).($arr($))", "", None, Some("rows[0][]"), &[]),
        // A path that starts with a call runs over the items of an array that is its context: one
        // that may be, for all that is told, gives one value or several.
        ("(note ?? $$) ~> |$arr($count(id).($))|{'k': 1}|", "", None, None, &["W0205 $count(id).($)"]),
        ("$any(full) ~> |$arr($count(id).($))|{'k': 1}|", "", None, None, &[]),
        // What follows `@$v` is evaluated against the item that the step before it was: one of an
        // array, but the document whole.
        ("(price@$v.(*)[$ > 1]).$", "items", None, Some("price"), &[]),
        ("price@$v.(*)[$ > 1]", "items", None, Some("price"), &["W0207 $"]),
        ("(price@$v[price > 1]).$", "items", None, Some("price@$v[price > 1]"), &[]),
        ("price@$v[price > 1]", "items", None, Some("price@$v[price > 1]"), &["W0215 price"]),
        ("(price@$v.($arr($))).$", "items", None, Some("price"), &["W0205 $"]),
        ("price@$v.($arr($))", "items", None, Some("price"), &[]),
        ("[rows].([1]@$v.($arr($)))", "", None, None, &["W0205 $"]),
        // A sort gives each item as it is, an empty array too.
        ("$append(1, rows)^(0).$$.id", "", Some(&[Integer, Array]), None, &[]),
        // And the arrays that the step before built, one for each item.
        ("(price.[$]^($))[0].($arr($))", "items", None, Some("price"), &[]),
        // `**` too: what an array holds, whose items are not told.
        ("[['a'], meta.sizes].**", "", None, Some("**"), &[]),
        // The keys of an order-by are not evaluated for one item: what one assigns may not be.
        ("full^($b := $).($b)", "", None, None, &[]),
        ("($b := 's'; full^($b := $).($b))", "", None, None, &[]),
        // `$sift` keeps some of the fields.
        ("($sift(meta, function($v, $k){$k = 'j'}) ?? meta).sizes", "", Some(&[Array]), Some("sizes"), &[]),
        ("$sift($$, function($v){$v}).name", "", Some(&[String]), Some("$sift($$, function($v){$v})"), &[]),
        // `*` gives what the arrays it reads hold, at every level, and not the arrays.
        ("$sum(*)", "grid", Some(&[Number]), None, &[]),
        ("$sum(grid.*)", "", Some(&[Number]), None, &[]),
        ("$max(*)", "grid", Some(&[Number]), Some("$max(*)"), &[]),
        ("*[0]", "grid", Some(&[Number]), Some("[0]"), &[]),
        ("*", "grid", Some(&[Array]), None, &[]),
        ("prices.*", "", Some(&[Number, Array]), Some("*"), &[]),
        ("[*].id", "", Some(&[Integer, Array]), None, &[]),
        // A name written as a text that starts a path has filters and a group-by of its own, as
        // `*` has: what follows them reads what they keep, and the object built.
        ("'items'{'k': price}.k", "", None, None, &[]),
        ("'items'[prise > 1]{'k': nope}.k", "", None, None, &["W0201 prise", "W0201 nope"]),
        ("'spot'[0].$", "", Some(&[Integer, String]), Some("[0]"), &[]),
        ("'price'{'k': $arr($)}.k", "items", None, None, &[]),
        // A transform reads what it is applied to, whatever the context.
        ("meta ~> |$|{'k': $sum(sizes)}|", "", None, None, &[]),
        ("$ ~> |meta|{'k': $sum(sizes)}|", "", None, None, &[]),
        ("$ ~> |meta|{'k': $sum(sises)}|", "", None, None, &["W0201 sises"]),
        ("$ ~> |mota|{'k': 1}|", "", None, None, &["W0201 mota"]),
        ("(meta ~> |$|{'k': 1}|).k", "", None, None, &[]),
        ("meta ~> |$|{'k': 1}| ~> |$|{'j': k}|", "", None, None, &[]),
        ("note ~> |$|{}|", "", None, Some("note"), &[]),
        ("$map(items, |$|{'k': price}|)", "", None, Some("$map(items, |$|{'k': price}|)"), &[]),
        ("$map(items, |$|{'k': prise}|)", "", None, Some("$map(items, |$|{'k': prise}|)"), &["W0201 prise"]),
        ("($t := |$|{'k': price}|; $map(items, $t))", "", None, Some("$map(items, $t)"), &[]),
        // A number that has no fraction, and one that may have.
        ("1 + id", "", Some(&[Integer]), None, &[]),
        ("id * -2 % 5 - 1e3", "", Some(&[Integer]), None, &[]),
        ("id / 2", "", Some(&[Number]), None, &[]),
        ("id + 0.5", "", Some(&[Number]), None, &[]),
        ("$round(1.55)", "", Some(&[Integer]), None, &[]),
        ("$round(1.55, 1)", "", Some(&[Number]), None, &[]),
        ("$floor(1.55) + $ceil(1.55) + $count(full)", "", Some(&[Integer]), None, &[]),
        ("$sum(full)", "", Some(&[Number]), None, &[]),
        ("$sum([id, 2])", "", Some(&[Integer]), None, &[]),
        ("$average([1, 2])", "", Some(&[Number]), None, &[]),
        ("$number('1')", "", Some(&[Number]), None, &[]),
        ("$power(2, 3)", "", Some(&[Number]), None, &[]),
        ("[1..3][0]", "", Some(&[Integer]), Some("[0]"), &[]),
        ("spot[0]", "", Some(&[Integer]), Some("[0]"), &[]),
        ("spot[1]", "", Some(&[String]), Some("[1]"), &[]),
    ];
    for (text, root, types, undefined, warned) in cases {
        let service = service(root);
        let typed = service.result_type(text);
        assert_eq!(typed.types.as_deref(), *types, "{text}");
        let cause = typed.undefined.map(|s| &text[s.start..s.end]);
        assert_eq!(cause, *undefined, "{text}");
        let codes: Vec<std::string::String> = (service.diagnostics(text).into_iter())
            .map(|d| format!("{} {}", d.code, &text[d.span.start..d.span.end]))
            .collect();
        assert_eq!(codes, *warned, "{text}");
        assert_eq!(contradiction(text, root), None, "{text}");
        assert_eq!(false_warning(text, root), None, "{text}");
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
    "items@$a^($string([S])).[S]", "items^($string([S]))#$a.[S, S]", "[S, S]@$a.[S]", "[S, S].[S, S]#$a.(S)",
    "[S, S]^($string([S]))#$a.[S]", "items^($string([S]), $string([S]))#$a[S].[S]", "items#$a^($string([S]), $string([S]))[S].[S]", "full[S]", "full.[S, S]", "full.(S; S)", "full^(S)",
    "full{'k': S}", "full{$string(S): S}", "(full)[S]", "($)[S]",
    "items@$a.[S]", "items#$a.(S; S)", "items@$a[S]", "items#$a{'k': S}", "items@$a.price.[S]", "[items@$a.price, S]",
    "(items#$a.price).{'k': S, 'p': %.price}", "(items#$a.price){'k': S}", "(S; items@$a.price).{'k': S, 'p': %.price}",
    "($t := |$|{'z': S}|; S; meta ~> $t)", "(meta ~> |$|{'z': S}|)", "(id ~> $string()[S])",
    // Functions that a built-in calls at once, or in a call to come.
    "$sort(full, function($a, $b){(S; S)})", "$reduce(full, function($a, $b){(S; S)})", "$each(meta, function($a){(S; S)})",
    "(full ~> $map(function($a){(S; S)}))", "($f := $map(?, function(){(S; S)}); S; $f(full))", "($f := $map(full, ?); S; $f(function($a){(S; S)}))",
    "($f := $string ~> function($a){(S; S)}; S; $f(1))", "($f := $map(full, function(){function(){(S; S)}}); S; [$f][0]())",
    // Functions that a built-in keeps, or one of the expression's by the name of one that calls it.
    "($f := $append(0, function(){(S; S)}); S; $f[1]())", "($map := function($v, $g){$g}; $f := $map(0, function(){(S; S)}); S; $f())",
    // An assignment that the next item, or what follows the transform, reads (0.40 #76).
    "full.[S, $a := 1]", "full[[S, $a := 1]]", "full{$string($): [S, $a := 1]}", "full.[S, meta ~> |$|{'z': $a := 1}|]",
    "($t := |$|{'z': S}|; meta ~> $t; S)", "[meta ~> |$|{'z': $a := 1}|, S]", "(meta ~> |$[$a := 1]|{'z': S}|; S)",
];

/// The fields that the [`PARTS`] read.
const PART_FIELDS: &[&str] = &["full", "items", "meta", "note", "id"];

/// An expression that assigns `$a` in some places, with a [`HOLE`] in others. Its fields are the
/// document's, `$$.full`, so that a part runs inside another too, or, where the second is false,
/// the context's, which only the outermost has.
fn program() -> impl Strategy<Value = (String, bool)> {
    let part = prop::sample::select(PARTS);
    let parts = prop::collection::vec(part, 1..14);
    (parts, any::<bool>()).prop_map(|(parts, rooted)| {
        let mut text = "(S; S; S)".to_owned();
        for part in parts {
            text = text.replacen('S', part, 1);
        }
        if rooted {
            for field in PART_FIELDS {
                text = text.replace(field, &format!("$$.{field}"));
            }
        }
        (text.replace('S', HOLE), rooted)
    })
}

/// What is said of `$a`, read at one of the holes of `text`, that its evaluation over the
/// documents contradicts; the other holes are numbers. A `W0204` says that nothing binds it there,
/// and so do the reads of the expression where they give `a` as a binding and not as one of its
/// locals. `rooted` is that of the [`program`].
fn false_unknown(text: &str, rooted: bool, hole: prop::sample::Index) -> Option<String> {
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
    // carry. Nor do they tell that a path gives no item, as that of a field that the context of a
    // part inside another does not have: what it assigns for an item, none after it finds.
    let told = |text: &str| {
        let untold = ["|", "'j'", "function"];
        rooted && !untold.iter().any(|part| text.contains(part))
    };
    if warned && local && told(&text) {
        return Some(format!(
            "{text}\n  a local, which the service says nothing binds"
        ));
    }
    // The reads take a name for the application's where the tuples of a block that assigns another
    // carry it out of the block, and where a transform assigns it in a group-by over tuples, which
    // runs in the frame around the path where the step before them gives nothing (0.41 #3).
    let unsure =
        text.contains("items@$a.price).{") || (text.contains("items#$a{") && text.contains('|'));
    if foreign && !warned && !unsure {
        return Some(format!(
            "{text}\n  a name of the application's, of which the service says nothing"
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
        ("$uppercase ~> $count()", Some(vec![Integer]), None),
        ("[$uppercase] ~> $count", Some(vec![Integer]), None),
        ("name ~> $uppercase ~> $length", Some(vec![Integer]), None),
        (
            "$map(full, function($v){$v}) ~> $count",
            Some(vec![Integer]),
            None,
        ),
        ("$map(full, $string) ~> $count", Some(vec![Integer]), None),
        ("$match(name, /n/) ~> $count", Some(vec![Integer]), None),
        ("$any(id) ~> $exists", Some(vec![Boolean]), None),
        ("{'a': id} ~> $count", Some(vec![Integer]), None),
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
        ("$max([1, 2])", Some(vec![Integer]), None),
        ("$min([id])", Some(vec![Integer]), None),
        ("$average($sort(full))", Some(vec![Number]), None),
        ("$max($append(full, meta.sizes))", Some(vec![Number]), None),
        ("$max([])", Some(vec![Integer]), Some("$max([])")),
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
        (
            "$max([note].$)",
            Some(vec![Integer]),
            Some("$max([note].$)"),
        ),
        // One row alone that a filter kept is the value, which gives its items.
        ("(rows[true])[0]", Some(vec![Number, Array]), Some("[true]")),
        ("$distinct(full[])", Some(vec![Number, Array]), None),
        ("full[0]", Some(vec![Number]), Some("[0]")),
        // `[]` and a range are arrays, and a position is a number (0.40 #60).
        ("[]", Some(vec![Array]), None),
        ("$append([], full)", Some(vec![Array]), None),
        ("$max([1..3])", Some(vec![Integer]), None),
        ("$max([1..id])", Some(vec![Integer]), Some("$max([1..id])")),
        ("$sum([1..id].($ * 2))", Some(vec![Integer]), None),
        ("$count(full#$i[$i > 0])", Some(vec![Integer]), None),
        // What a filter kept of an array constructor is one item of the one around it.
        (
            "[[1, id][$ > 0]][0]",
            Some(vec![Integer, Array]),
            Some("[0]"),
        ),
        // A sort gives the rows as they are, but for one alone.
        ("(rows^(id))[0]", Some(vec![Number, Array]), Some("rows")),
        // The empty array of a constructor that starts a path is one item to a path over it.
        (
            "$sort([note].$).$count($)",
            Some(vec![Integer, Array]),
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
