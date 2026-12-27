//! The exports, called as the host calls them. The host writes buffers through their address;
//! these tests fill them with `buffers::insert`, which needs no pointer.

// An `extern` function is an `Fn` only since Rust 1.101, and jlens supports 1.88: the closures
// around the exports stay.
#![allow(clippy::redundant_closure)]

use jlens_capi::documents::DROP_NULL_FIELDS;
use jlens_capi::exports::*;
use jlens_capi::source::{
    ARRAY_WITH, DECLINED, FIELD, FIELDS, INPUT, ITEM, LENGTH, OBJECT_SOME, OBJECT_WITH, READ,
    VALUES,
};
use jlens_capi::values::{ARRAY, OBJECT, UNDEFINED};
use jlens_capi::{REPLY_ERROR, REPLY_HANDLE, REPLY_JSON, REPLY_UNDEFINED, REPLY_VALUES, buffers};
use serde_json::{Value, json};

mod host;
mod values;

#[derive(Debug, PartialEq)]
enum Reply {
    Undefined,
    Json(String),
    Error(Value),
    Handle(u64),
    Values(Vec<u8>),
}

/// Reads and frees a reply.
fn reply(handle: u64) -> Reply {
    let bytes = buffers::take(handle).expect("a reply");
    let (status, rest) = bytes.split_first().expect("a status byte");
    match *status {
        REPLY_UNDEFINED if rest.is_empty() => Reply::Undefined,
        REPLY_JSON => Reply::Json(String::from_utf8(rest.to_vec()).unwrap()),
        REPLY_ERROR => Reply::Error(serde_json::from_slice(rest).unwrap()),
        REPLY_HANDLE => Reply::Handle(u64::from_le_bytes(rest.try_into().unwrap())),
        REPLY_VALUES => Reply::Values(rest.to_vec()),
        status => panic!("unknown status {status}"),
    }
}

fn buffer(text: &str) -> u64 {
    buffers::insert(text.as_bytes().to_vec())
}

fn compile(source: &str) -> u64 {
    let text = buffer(source);
    let compiled = reply(jlens_compile(text));
    assert_eq!(jlens_buffer_free(text), 1);
    match compiled {
        Reply::Handle(handle) => handle,
        other => panic!("{source}: {other:?}"),
    }
}

fn evaluate(expression: u64, input: Option<&str>) -> Reply {
    evaluate_with(expression, input, 0)
}

fn evaluate_with(expression: u64, input: Option<&str>, options: u64) -> Reply {
    let input = input.map_or(0, buffer);
    let result = reply(jlens_evaluate(
        expression,
        input,
        jlens_buffer_len(input),
        0,
        options,
        0,
        0,
    ));
    if input != 0 {
        assert_eq!(jlens_buffer_free(input), 1);
    }
    result
}

/// Calls `export` with a buffer holding `text`, and frees the buffer.
fn with_buffer(text: &str, export: impl FnOnce(u64) -> u64) -> Reply {
    let buffer = buffer(text);
    let result = reply(export(buffer));
    assert_eq!(jlens_buffer_free(buffer), 1);
    result
}

fn handle(reply: Reply) -> u64 {
    match reply {
        Reply::Handle(handle) => handle,
        other => panic!("not a handle: {other:?}"),
    }
}

fn options(json: &str) -> u64 {
    handle(with_buffer(json, |b| jlens_options_new(b)))
}

fn document(text: &str, read: Option<&str>) -> u64 {
    let read = read.map_or(0, buffer);
    let made = with_buffer(text, |text| jlens_document_new(text, read, 0));
    if read != 0 {
        assert_eq!(jlens_buffer_free(read), 1);
    }
    handle(made)
}

fn on_document(expression: u64, document: u64, options: u64) -> Reply {
    reply(jlens_evaluate_document(
        expression, document, 0, options, 0, 0,
    ))
}

fn json(reply: Reply) -> Value {
    match reply {
        Reply::Json(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("not JSON: {other:?}"),
    }
}

/// The bytes document `document` holds, as `jlens_document_memory` replies them.
fn memory(document: u64) -> usize {
    json(reply(jlens_document_memory(document)))
        .as_u64()
        .expect("a number") as usize
}

fn code(reply: &Reply) -> &str {
    match reply {
        Reply::Error(error) => error["code"].as_str().unwrap(),
        other => panic!("not an error: {other:?}"),
    }
}

#[test]
fn buffers_are_zeroed_and_freed_once() {
    let handle = jlens_buffer_new(16);
    assert_ne!(handle, 0);
    assert_ne!(jlens_buffer_address(handle), 0);
    assert_eq!(jlens_buffer_len(handle), 16);
    assert_eq!(
        buffers::with(handle, |bytes| bytes.clone()),
        Some(vec![0; 16])
    );
    assert_eq!(jlens_buffer_free(handle), 1);
    assert_eq!(jlens_buffer_free(handle), 0);
    assert_eq!(jlens_buffer_address(handle), 0);
    assert_eq!(jlens_buffer_len(handle), 0);
    assert_ne!(jlens_buffer_new(0), 0, "an empty buffer is a buffer");
    assert_eq!(jlens_buffer_new(usize::MAX), 0, "too large to allocate");
}

#[test]
fn evaluates_json_text() {
    let expression = compile("$sum(items.price)");
    assert_eq!(
        evaluate(
            expression,
            Some(r#"{"items": [{"price": 2}, {"price": 3.5}]}"#)
        ),
        Reply::Json("5.5".into())
    );
    assert_eq!(evaluate(expression, Some("{}")), Reply::Undefined);
    assert_eq!(evaluate(expression, None), Reply::Undefined);
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(jlens_expression_free(expression), 0);
}

#[test]
fn an_undefined_result_has_no_text_and_null_is_null() {
    let expression = compile("missing");
    assert_eq!(evaluate(expression, Some(r#"{"a": 1}"#)), Reply::Undefined);
    let expression = compile("null");
    assert_eq!(evaluate(expression, None), Reply::Json("null".into()));
}

#[test]
fn the_input_is_parsed_for_the_fields_read_only() {
    // The skipped field is never converted; the result is the same as a full parse.
    let expression = compile("a.b");
    let input = r#"{"a": {"b": [1, "é"], "c": {"deep": [[[]]]}}, "z": 1e400}"#;
    assert_eq!(
        evaluate(expression, Some(input)),
        Reply::Json(r#"[1,"é"]"#.into())
    );
}

#[test]
fn compile_errors_carry_the_envelope_in_utf16() {
    let source = buffer("\"😀\" + ");
    let compiled = reply(jlens_compile(source));
    jlens_buffer_free(source);
    let Reply::Error(error) = compiled else {
        panic!("{compiled:?}")
    };
    assert_eq!(error["code"], "S0207");
    assert!(error["message"].is_string());
    // The emoji counts two UTF-16 code units, as in Java's strings and jsonata-js.
    assert_eq!(error["position"], json!(7));
}

#[test]
fn evaluation_errors_carry_the_span_token_and_value() {
    let expression = compile("\"é\" & $x()");
    let error = evaluate(expression, None);
    assert_eq!(code(&error), "T1006");
    let Reply::Error(error) = error else {
        unreachable!()
    };
    assert_eq!((&error["start"], &error["end"]), (&json!(6), &json!(10)));
    assert_eq!(error["token"], "x");

    let expression = compile("$number(a)");
    let Reply::Error(error) = evaluate(expression, Some(r#"{"a": "one"}"#)) else {
        panic!()
    };
    assert_eq!(error["code"], "D3030");
    assert_eq!(error["value"], "one");
}

#[test]
fn input_that_is_not_json_or_not_utf8_fails_with_u2001() {
    let expression = compile("a");
    assert_eq!(code(&evaluate(expression, Some("{\"a\": "))), "U2001");
    let bytes = buffers::insert(b"{\"a\": \"\xff\"}".to_vec());
    assert_eq!(
        code(&reply(jlens_evaluate(
            expression,
            bytes,
            jlens_buffer_len(bytes),
            0,
            0,
            0,
            0
        ))),
        "U2001"
    );
    jlens_buffer_free(bytes);
}

#[test]
fn an_expression_that_is_not_utf8_fails_with_u2003() {
    let source = buffers::insert(b"a\xc3".to_vec());
    assert_eq!(code(&reply(jlens_compile(source))), "U2003");
    jlens_buffer_free(source);
}

#[test]
fn unknown_and_freed_handles_fail_with_u2002() {
    let expression = compile("1");
    jlens_expression_free(expression);
    let error = evaluate(expression, None);
    assert_eq!(code(&error), "U2002");
    let Reply::Error(error) = error else {
        unreachable!()
    };
    assert_eq!(error["token"], "expression");
    assert_eq!(error["value"], json!(expression));

    let expression = compile("1");
    let input = buffer("{}");
    jlens_buffer_free(input);
    assert_eq!(
        code(&reply(jlens_evaluate(
            expression,
            input,
            jlens_buffer_len(input),
            0,
            0,
            0,
            0
        ))),
        "U2002"
    );
    assert_eq!(code(&reply(jlens_compile(input))), "U2002");
    assert_eq!(
        code(&reply(jlens_evaluate(u64::MAX, 0, 0, 0, 0, 0, 0))),
        "U2002"
    );
    assert_eq!(code(&reply(jlens_compile(0))), "U2002");
}

/// The Java package compares it with its own (roadmap 0.41 #14).
#[test]
fn the_version_is_the_crates() {
    let version = jlens_version();
    assert_eq!(
        format!(
            "{}.{}.{}",
            version >> 32,
            version >> 16 & 0xffff,
            version & 0xffff
        ),
        env!("CARGO_PKG_VERSION")
    );
}

#[test]
fn a_panic_becomes_u2004_or_zero() {
    let caught = jlens_capi::guarded(jlens_capi::api::panicked, || panic!("on purpose"));
    let Reply::Error(error) = reply(caught) else {
        panic!()
    };
    assert_eq!(error["code"], "U2004");
    assert!(error["message"].as_str().unwrap().contains("on purpose"));
    let zero: usize = jlens_capi::guarded(jlens_capi::zero, || panic!("on purpose"));
    assert_eq!(zero, 0);
}

#[test]
fn deep_expressions_stop_with_an_error() {
    let source = format!("{}1{}", "[".repeat(5_000), "]".repeat(5_000));
    let compiled = reply(jlens_compile(buffer(&source)));
    assert!(matches!(compiled, Reply::Error(_)), "{compiled:?}");
}

#[test]
fn threads_share_expressions_and_tables() {
    let expression = compile("$count(items[price > 1])");
    let threads: Vec<_> = (0..8)
        .map(|thread| {
            std::thread::spawn(move || {
                for i in 0..200u32 {
                    let items: Vec<_> = (0..i % 7).map(|p| json!({ "price": p })).collect();
                    let expected = (i % 7).saturating_sub(2);
                    let input = json!({ "items": items }).to_string();
                    assert_eq!(
                        evaluate(expression, Some(&input)),
                        Reply::Json(expected.to_string()),
                        "thread {thread}, case {i}"
                    );
                    // Each thread compiles and frees its own too, reusing entries of the
                    // tables while the others use theirs.
                    let own = compile(&format!("{i} + {thread}"));
                    assert_eq!(evaluate(own, None), Reply::Json((i + thread).to_string()));
                    assert_eq!(jlens_expression_free(own), 1);
                    assert_eq!(code(&evaluate(own, None)), "U2002");
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn an_expression_freed_during_an_evaluation_finishes_it() {
    // The evaluation holds its own reference; the free only removes the handle.
    let expression = compile("$count([1..2000000])");
    let running = std::thread::spawn(move || evaluate(expression, None));
    jlens_expression_free(expression);
    let result = running.join().unwrap();
    assert!(
        result == Reply::Json("2000000".into()) || code(&result) == "U2002",
        "{result:?}"
    );
}

#[test]
fn each_limit_stops_the_evaluation_with_its_code() {
    let cases = [
        (
            "$sum($map([1..300000], function($x) { $x }))",
            r#"{"timeout": 1}"#,
            "D1012",
        ),
        (
            "($f := function($n) { $n = 0 ? 0 : 1 + $f($n - 1) }; $f(100))",
            r#"{"maxDepth": 10}"#,
            "D1011",
        ),
        (
            "$sum($map([1..100], function($x) { $x }))",
            r#"{"maxSteps": 10}"#,
            "U1006",
        ),
        (
            "$join([1..100].$string(), \"\")",
            r#"{"maxStringLength": 10}"#,
            "U1001",
        ),
        ("[1..100]", r#"{"maxArrayLength": 10}"#, "U1001"),
        ("[1..100]", r#"{"maxResultSize": 10}"#, "U1001"),
        (
            "$contains($pad(\"\", 2000, \"ab\"), /^(a|b)*$/)",
            r#"{"maxBacktrackStack": 1000}"#,
            "U1001",
        ),
    ];
    for (source, given, expected) in cases {
        let expression = compile(source);
        let options = options(given);
        assert!(
            !matches!(evaluate(expression, None), Reply::Error(_)),
            "{source} without {given}"
        );
        let error = evaluate_with(expression, None, options);
        assert_eq!(code(&error), expected, "{source} with {given}");
        let document = document("{}", None);
        let error = on_document(expression, document, options);
        assert_eq!(code(&error), expected, "{source} on a document");
        jlens_document_free(document);
        assert_eq!(jlens_options_free(options), 1);
        assert_eq!(jlens_options_free(options), 0);
        jlens_expression_free(expression);
    }
    // A backtrack stack limit above what the match takes lets it through.
    let expression = compile("$contains($pad(\"\", 2000, \"ab\"), /^(a|b)*$/)");
    let high = options(r#"{"maxBacktrackStack": 100000}"#);
    assert!(!matches!(
        evaluate_with(expression, None, high),
        Reply::Error(_)
    ));
    jlens_options_free(high);
    jlens_expression_free(expression);
    let limited = options(r#"{"maxSteps": 10}"#);
    let Reply::Error(error) = evaluate_with(
        compile("$sum($map([1..100], function($x) { $x }))"),
        None,
        limited,
    ) else {
        panic!()
    };
    assert_eq!(error["value"], json!(10));
}

#[test]
fn the_clock_and_the_seed_are_options() {
    let fixed = options(r#"{"now": 1000, "seed": 42}"#);
    let now = compile("[$millis(), $now()]");
    assert_eq!(
        json(evaluate_with(now, None, fixed)),
        json!([1000, "1970-01-01T00:00:01.000Z"])
    );
    let random = compile("[$random(), $shuffle([1..20])]");
    let first = json(evaluate_with(random, None, fixed));
    assert_eq!(json(evaluate_with(random, None, fixed)), first);
    let document = document("[]", None);
    assert_eq!(json(on_document(random, document, fixed)), first);
    let latest = options(r#"{"now": 8640000000000000}"#);
    assert_eq!(
        json(evaluate_with(now, None, latest)),
        json!([8_640_000_000_000_000_i64, "5760-09-13T00:00:00.000Z"])
    );
    let other = options(r#"{"seed": 43, "timeout": null}"#);
    assert_ne!(json(evaluate_with(random, None, other)), first);
    jlens_document_free(document);
}

#[test]
fn options_not_in_their_form_fail_with_u2005() {
    for given in [
        r#"{"maxdepth": 10}"#,
        r#"{"timeout": -1}"#,
        r#"{"maxSteps": -1}"#,
        r#"{"seed": 1.5}"#,
        r#"{"now": "2026-10-25"}"#,
        // Within 8.64e15 ms of 1970, as a JavaScript date and in the other packages (0.38 #33:
        // an audit's timestamp was "").
        r#"{"now": 8640000000000001}"#,
        r#"{"now": -8640000000000001}"#,
        "[]",
        // The members in their order, taken for an object's (0.40 #63).
        "[null, null, null, null, null, null, null, null, 7]",
        "{",
    ] {
        let error = with_buffer(given, |b| jlens_options_new(b));
        assert_eq!(code(&error), "U2005", "{given}");
        let Reply::Error(error) = error else {
            unreachable!()
        };
        assert_eq!(error["token"], "options");
    }
    let bytes = buffers::insert(b"{\"seed\": \xff}".to_vec());
    assert_eq!(code(&reply(jlens_options_new(bytes))), "U2005");
    jlens_buffer_free(bytes);
    assert_eq!(code(&reply(jlens_options_new(0))), "U2002");
    // Freed options are unknown, not the defaults.
    let freed = options("{}");
    jlens_options_free(freed);
    let Reply::Error(error) = evaluate_with(compile("1"), None, freed) else {
        panic!()
    };
    assert_eq!(
        (&error["code"], &error["token"]),
        (&json!("U2002"), &json!("options"))
    );
}

/// What an argument of an export names.
#[derive(Clone, Copy, PartialEq)]
enum Named {
    /// A buffer, which holds bytes in no form an export takes.
    Garbage,
    Expression,
    Bindings,
    Options,
    Document,
    Schema,
    Service,
}

/// An export of more than one handle, called with those of its arguments.
type Export = (&'static str, &'static [Named], fn(&[u64]) -> u64);

/// Every export of more than one handle.
const EXPORTS: &[Export] = {
    use Named::*;
    &[
        ("reads", &[Expression, Bindings], |h| {
            jlens_reads(h[0], h[1])
        }),
        ("document_new", &[Garbage, Garbage], |h| {
            jlens_document_new(h[0], h[1], 8)
        }),
        ("document_take", &[Garbage, Garbage], |h| {
            jlens_document_take(h[0], h[1], 8)
        }),
        ("bindings_new", &[Garbage, Garbage], |h| {
            jlens_bindings_new(h[0], h[1], None, 0)
        }),
        ("evaluate", &[Expression, Garbage, Bindings, Options], |h| {
            jlens_evaluate(h[0], h[1], 2, h[2], h[3], 0, 0)
        }),
        (
            "evaluate_document",
            &[Expression, Document, Bindings, Options],
            |h| jlens_evaluate_document(h[0], h[1], h[2], h[3], 0, 0),
        ),
        (
            "evaluate_document_with",
            &[Expression, Document, Garbage, Bindings, Options],
            |h| jlens_evaluate_document_with(h[0], h[1], h[2], h[3], h[4], 0, 0),
        ),
        (
            "evaluate_source",
            &[Expression, Garbage, Bindings, Options],
            |h| jlens_evaluate_source(h[0], h[1], None, 0, h[2], h[3], 0, 0),
        ),
        (
            "evaluate_audited",
            &[Expression, Garbage, Bindings, Options, Garbage],
            |h| jlens_evaluate_audited(h[0], h[1], h[2], h[3], h[4]),
        ),
        ("schema_new", &[Garbage, Garbage], |h| {
            jlens_schema_new(h[0], h[1])
        }),
        ("service_new", &[Schema, Garbage], |h| {
            jlens_service_new(h[0], h[1])
        }),
        ("service_diagnostics", &[Service, Garbage], |h| {
            jlens_service_diagnostics(h[0], h[1])
        }),
        ("service_result_type", &[Service, Garbage], |h| {
            jlens_service_result_type(h[0], h[1])
        }),
        ("service_uses", &[Service, Expression], |h| {
            jlens_service_uses(h[0], h[1])
        }),
        ("service_rename", &[Service, Expression, Garbage], |h| {
            jlens_service_rename(h[0], h[1], h[2])
        }),
        ("uses_changes", &[Garbage, Garbage], |h| {
            jlens_uses_changes(h[0], h[1])
        }),
    ]
};

#[test]
fn an_unknown_handle_is_told_before_what_the_others_hold() {
    let expression = compile("a");
    let bindings = handle(reply(jlens_bindings_new(0, 0, None, 0)));
    let options = options("{}");
    let document = document("{}", None);
    let schema = handle(with_buffer("{}", |text| jlens_schema_new(text, 0)));
    let service = handle(reply(jlens_service_new(schema, 0)));
    let garbage = || buffers::insert(b"\xff{".to_vec());
    for &(name, arguments, export) in EXPORTS {
        let call = |unknown: Option<usize>| {
            let handles: Vec<u64> = arguments
                .iter()
                .enumerate()
                .map(|(i, named)| match named {
                    _ if unknown == Some(i) => u64::MAX,
                    Named::Garbage => garbage(),
                    Named::Expression => expression,
                    Named::Bindings => bindings,
                    Named::Options => options,
                    Named::Document => document,
                    Named::Schema => schema,
                    Named::Service => service,
                })
                .collect();
            let replied = reply(export(&handles));
            for (handle, named) in handles.iter().zip(arguments) {
                if *named == Named::Garbage {
                    // `document_take` has freed its first.
                    jlens_buffer_free(*handle);
                }
            }
            replied
        };
        for i in 0..arguments.len() {
            assert_eq!(code(&call(Some(i))), "U2002", "{name}, argument {i}");
        }
        // What the garbage is told as, when every handle is known.
        if arguments.contains(&Named::Garbage) {
            assert_ne!(code(&call(None)), "U2002", "{name}");
        }
    }
    assert_eq!(jlens_service_free(service), 1);
    assert_eq!(jlens_schema_free(schema), 1);
    assert_eq!(jlens_document_free(document), 1);
    assert_eq!(jlens_options_free(options), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn documents_are_evaluated_and_freed_once() {
    let text = r#"{"items":[{"price":2},{"price":3.5}]}"#;
    let document = document(text, None);
    let sum = compile("$sum(items.price)");
    assert_eq!(on_document(sum, document, 0), Reply::Json("5.5".into()));
    assert_eq!(
        on_document(compile("$"), document, 0),
        Reply::Json(text.into())
    );
    assert_eq!(
        on_document(compile("missing"), document, 0),
        Reply::Undefined
    );
    assert_eq!(jlens_document_free(document), 1);
    assert_eq!(jlens_document_free(document), 0);
    let Reply::Error(error) = on_document(sum, document, 0) else {
        panic!()
    };
    assert_eq!(
        (&error["code"], &error["token"]),
        (&json!("U2002"), &json!("document"))
    );
}

/// The list of the documents an evaluation binds to variables, as the `documents` module
/// describes it.
fn listed(documents: &[(&str, u64)]) -> Vec<u8> {
    let mut list = (documents.len() as u32).to_le_bytes().to_vec();
    for (name, handle) in documents {
        list.extend_from_slice(&handle.to_le_bytes());
        list.extend_from_slice(&(name.len() as u32).to_le_bytes());
        list.extend_from_slice(name.as_bytes());
    }
    list
}

/// Evaluates against `document` (0 for no input) with the documents of `list` as variables.
fn with_list(expression: u64, document: u64, list: Vec<u8>, result: u32) -> Reply {
    let list = buffers::insert(list);
    let replied = reply(jlens_evaluate_document_with(
        expression, document, list, 0, 0, result, 0,
    ));
    assert_eq!(jlens_buffer_free(list), 1);
    replied
}

fn with_documents(expression: u64, document: u64, documents: &[(&str, u64)]) -> Reply {
    with_list(expression, document, listed(documents), 0)
}

#[test]
fn documents_are_variables_of_an_evaluation() {
    let before = document(r#"{"total": 10, "lines": [1, 2]}"#, None);
    let after = document(r#"{"total": 12, "lines": [1, 2, 3]}"#, None);
    let grew = compile("total - $before.total");
    assert_eq!(
        with_documents(grew, after, &[("before", before)]),
        Reply::Json("2".into())
    );
    // One document as the input and as a variable, and under two names.
    let twice = [("before", after), ("é😀", after)];
    assert_eq!(with_documents(grew, after, &twice), Reply::Json("0".into()));
    // With no input, the expression runs on its variables alone.
    let both = compile("[$count($a.lines), $count($b.lines), $]");
    assert_eq!(
        with_documents(both, 0, &[("a", before), ("b", after)]),
        Reply::Json("[2,3]".into())
    );
    // A later document takes the place of an earlier one of the same name.
    let named = compile("$x.total");
    assert_eq!(
        with_documents(named, 0, &[("x", before), ("x", after)]),
        Reply::Json("12".into())
    );
    // A variable that is not bound is undefined; no list, or an empty one, binds none.
    assert_eq!(with_documents(named, after, &[]), Reply::Undefined);
    let none = jlens_evaluate_document_with(named, after, 0, 0, 0, 0, 0);
    assert_eq!(reply(none), Reply::Undefined);
    let total = compile("total");
    let none = jlens_evaluate_document_with(total, after, 0, 0, 0, 0, 0);
    assert_eq!(reply(none), Reply::Json("12".into()));
    // As values, within the options.
    let Reply::Values(bytes) = with_list(both, 0, listed(&[("a", before), ("b", after)]), 1) else {
        panic!("not values")
    };
    assert_eq!(values::decode(&bytes), json!([2, 3]));
    let list = buffers::insert(listed(&[("a", before), ("b", after)]));
    let few = options(r#"{"maxSteps": 2}"#);
    let stopped = reply(jlens_evaluate_document_with(both, 0, list, 0, few, 0, 0));
    assert_eq!(code(&stopped), "U1006");
    assert_eq!(jlens_buffer_free(list), 1);

    // This thread converted each document once, and drops both once they are freed.
    assert_eq!(jlens_capi::documents::cached(), 2);
    assert_eq!(jlens_document_free(before), 1);
    let Reply::Error(error) = with_documents(named, after, &[("x", before)]) else {
        panic!("a freed document")
    };
    assert_eq!(
        (&error["code"], &error["token"]),
        (&json!("U2002"), &json!("document"))
    );
    assert_eq!(jlens_document_free(after), 1);
    assert_eq!(jlens_buffer_len(0), 0);
    assert_eq!(jlens_capi::documents::cached(), 0);
    for expression in [grew, both, named, total] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
    assert_eq!(jlens_options_free(few), 1);
}

#[test]
fn the_list_of_documents_may_be_the_scratch_buffer() {
    let table = document(r#"{"rates": {"BR": 0.5}}"#, None);
    let order = document(r#"{"country": "BR", "price": 8}"#, None);
    let expression = compile("price * $lookup($table.rates, country)");
    let list = listed(&[("table", table)]);
    let scratch = jlens_buffer_new(64);
    let evaluate = || {
        buffers::with(scratch, |bytes| bytes[..list.len()].copy_from_slice(&list)).unwrap();
        jlens_evaluate_document_with(expression, order, scratch, 0, 0, 0, scratch)
    };
    // The reply is written over the list, which was read first; twice, as the host does.
    for _ in 0..2 {
        let replied = evaluate();
        assert_eq!(replied as u32, 0, "a length, not a handle");
        let reply = buffers::with(scratch, |bytes| bytes[..(replied >> 32) as usize].to_vec());
        assert_eq!(reply.unwrap(), [&[REPLY_JSON][..], b"4"].concat());
    }
    assert_eq!(jlens_buffer_free(scratch), 1);
    assert_eq!(jlens_document_free(table), 1);
    assert_eq!(jlens_document_free(order), 1);
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn a_list_of_documents_not_in_its_form_fails_with_u2005() {
    let doc = document("{}", None);
    let expression = compile("$x");
    let whole = listed(&[("x", doc), ("y", doc)]);
    let mut not_utf8 = listed(&[("x", doc)]);
    *not_utf8.last_mut().unwrap() = 0xff;
    let mut lists = vec![
        Vec::new(),
        vec![1, 0, 0],
        // More documents than the list holds, as many as a count can say.
        1u32.to_le_bytes().to_vec(),
        u32::MAX.to_le_bytes().to_vec(),
        [&3u32.to_le_bytes()[..], &whole[4..]].concat(),
        not_utf8,
    ];
    // Cut anywhere before its end.
    lists.extend((4..whole.len()).map(|end| whole[..end].to_vec()));
    for list in lists {
        let Reply::Error(error) = with_list(expression, doc, list.clone(), 0) else {
            panic!("{list:?}")
        };
        assert_eq!(
            (&error["code"], &error["token"]),
            (&json!("U2005"), &json!("documents")),
            "{list:?}"
        );
    }
    // The bytes after the last document are not read.
    let longer = [&whole[..], &[0xff, 1, 2]].concat();
    assert_eq!(
        with_list(expression, doc, longer, 0),
        Reply::Json("{}".into())
    );

    // An unknown handle is told before the list's form, and a document of the list after it.
    let unknown = |replied: Reply, kind: &str| {
        let Reply::Error(error) = replied else {
            panic!("not an error")
        };
        assert_eq!(
            (&error["code"], &error["token"]),
            (&json!("U2002"), &json!(kind))
        );
    };
    let freed = buffer("");
    assert_eq!(jlens_buffer_free(freed), 1);
    unknown(
        reply(jlens_evaluate_document_with(
            expression, doc, freed, 0, 0, 0, 0,
        )),
        "buffer",
    );
    unknown(with_list(expression, freed, vec![1, 0, 0], 0), "document");
    unknown(with_list(freed, doc, vec![1, 0, 0], 0), "expression");
    unknown(with_documents(expression, doc, &[("x", freed)]), "document");
    unknown(with_documents(expression, doc, &[("x", 0)]), "document");
    unknown(
        with_documents(expression, 0, &[("x", doc), ("y", freed)]),
        "document",
    );
    let Reply::Error(error) = reply(jlens_evaluate_document_with(expression, doc, 0, 0, 0, 2, 0))
    else {
        panic!("no result format 2")
    };
    assert_eq!(error["code"], "U2005");
    assert_eq!(jlens_document_free(doc), 1);
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn threads_share_the_documents_of_variables() {
    let table = document(r#"{"rates": [1, 2, 3]}"#, None);
    let order = document(r#"{"index": 2}"#, None);
    let expression = compile("$table.rates[$$.index]");
    let workers: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(move || {
                for _ in 0..100 {
                    assert_eq!(
                        with_documents(expression, order, &[("table", table)]),
                        Reply::Json("3".into())
                    );
                }
                jlens_capi::documents::cached()
            })
        })
        .collect();
    for worker in workers {
        assert_eq!(worker.join().unwrap(), 2, "each thread converts each once");
    }
    assert_eq!(jlens_document_free(table), 1);
    assert_eq!(jlens_document_free(order), 1);
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn a_document_holds_its_text_and_a_conversion_per_thread() {
    let text = r#"{"items": [{"price": 2, "name": "pen"}, {"price": 3, "name": "book"}]}"#;
    let whole = document(text, None);
    let held = memory(whole);
    let conversion = held - text.len();
    assert!(conversion > text.len(), "{held}");
    let cut = document(text, Some(r#"{"items": {"price": true}}"#));
    let cut_held = memory(cut);
    assert!(cut_held - text.len() < conversion, "{cut_held} {held}");
    // Another thread that evaluates it keeps a conversion while it lives.
    let expression = compile("$sum(items.price)");
    let (evaluated, finish) = (
        std::sync::mpsc::channel::<()>(),
        std::sync::mpsc::channel::<()>(),
    );
    let (done, wait) = (evaluated.0, finish.1);
    let other = std::thread::spawn(move || {
        assert_eq!(on_document(expression, whole, 0), Reply::Json("5".into()));
        done.send(()).unwrap();
        wait.recv().unwrap();
    });
    evaluated.1.recv().unwrap();
    assert_eq!(memory(whole), held + conversion);
    finish.0.send(()).unwrap();
    other.join().unwrap();
    assert_eq!(memory(whole), held);
    // A thread that asks converts it, as an evaluation would.
    let asked = std::thread::spawn(move || memory(whole));
    assert_eq!(asked.join().unwrap(), held + conversion);
    assert_eq!(jlens_document_free(whole), 1);
    assert_eq!(code(&reply(jlens_document_memory(whole))), "U2002");
    assert_eq!(jlens_document_free(cut), 1);
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn the_allocators_memory_holds_a_live_document() {
    let mut text = String::from("[");
    for i in 0..20_000 {
        text.push_str(&format!(r#"{{"id": {i}, "name": "item {i}"}},"#));
    }
    text.push_str("{}]");
    let made = document(&text, None);
    let held = memory(made) as u64;
    let current = jlens_native_memory();
    assert!(current >= held, "{current} {held}");
    assert!(jlens_native_memory_peak() >= current);
    assert_eq!(jlens_document_free(made), 1);
}

#[test]
fn a_document_that_is_not_json_or_not_utf8_fails_with_u2001() {
    let error = with_buffer("{\"a\": ", |text| jlens_document_new(text, 0, 0));
    assert_eq!(code(&error), "U2001");
    let bytes = buffers::insert(b"\"\xff\"".to_vec());
    assert_eq!(code(&reply(jlens_document_new(bytes, 0, 0))), "U2001");
    jlens_buffer_free(bytes);
    assert_eq!(code(&reply(jlens_document_new(0, 0, 0))), "U2002");
}

#[test]
fn a_document_taken_from_a_buffer_frees_it_whatever_it_replies() {
    let text = buffer(r#"{"a": {"b": 1, "x": 2}}"#);
    let read = buffer(r#"{"a": {"b": true}}"#);
    let document = handle(reply(jlens_document_take(text, read, 0)));
    assert_eq!(jlens_buffer_free(text), 0, "the document took the buffer");
    assert_eq!(jlens_buffer_free(read), 1, "the read stays the caller's");
    assert_eq!(
        on_document(compile("a"), document, 0),
        Reply::Json(r#"{"b":1}"#.into())
    );
    assert_eq!(jlens_document_free(document), 1);

    let not_json = buffer("{\"a\": ");
    assert_eq!(code(&reply(jlens_document_take(not_json, 0, 0))), "U2001");
    assert_eq!(jlens_buffer_free(not_json), 0);
    let not_utf8 = buffers::insert(b"\"\xff\"".to_vec());
    assert_eq!(code(&reply(jlens_document_take(not_utf8, 0, 0))), "U2001");
    assert_eq!(jlens_buffer_free(not_utf8), 0);
    let (text, freed) = (buffer("{}"), buffer("true"));
    jlens_buffer_free(freed);
    assert_eq!(code(&reply(jlens_document_take(text, freed, 0))), "U2002");
    assert_eq!(jlens_buffer_free(text), 0);
    assert_eq!(code(&reply(jlens_document_take(freed, 0, 0))), "U2002");
}

/// A document made with the flag reads, on every thread, as its text without the object
/// members whose value is `null` (0.40 #42), whole or cut; its text is held as given.
#[test]
fn a_document_drops_its_null_fields_on_every_thread() {
    let text = r#"{"a": null, "b": {"c": null, "d": [null, {"e": null, "f": 1}]}, "g": null, "a": 2, "a": null}"#;
    let make = |read: Option<&str>, flags: u32| {
        let read = read.map_or(0, buffer);
        let made = handle(with_buffer(text, |text| {
            jlens_document_new(text, read, flags)
        }));
        if read != 0 {
            assert_eq!(jlens_buffer_free(read), 1);
        }
        made
    };
    let (kept, dropped) = (make(None, 0), make(None, DROP_NULL_FIELDS));
    let cut = make(
        Some(r#"{"a": true, "b": {"c": true, "d": {"e": true}}}"#),
        DROP_NULL_FIELDS,
    );
    let taken = handle(reply(jlens_document_take(
        buffer(text),
        0,
        DROP_NULL_FIELDS,
    )));
    let whole = compile("$");
    let cases = [
        (
            kept,
            r#"{"a":null,"b":{"c":null,"d":[null,{"e":null,"f":1}]},"g":null}"#,
        ),
        (dropped, r#"{"b":{"d":[null,{"f":1}]},"a":2}"#),
        (taken, r#"{"b":{"d":[null,{"f":1}]},"a":2}"#),
        (cut, r#"{"b":{"d":[null,{}]},"a":2}"#),
    ];
    for (document, expected) in cases {
        assert_eq!(
            on_document(whole, document, 0),
            Reply::Json(expected.into())
        );
    }
    // Each thread converts the text, and drops them as it does.
    std::thread::spawn(move || {
        for (document, expected) in cases {
            assert_eq!(
                on_document(whole, document, 0),
                Reply::Json(expected.into())
            );
        }
    })
    .join()
    .unwrap();
    // What JSONata tells apart: a comparison with `null` fails, one with nothing gives nothing.
    let (compares, exists) = (compile("g > 1"), compile("[$exists(g), $keys($)]"));
    assert_eq!(code(&on_document(compares, kept, 0)), "T2010");
    assert_eq!(on_document(compares, dropped, 0), Reply::Undefined);
    assert_eq!(
        on_document(exists, kept, 0),
        Reply::Json(r#"[true,"a","b","g"]"#.into())
    );
    assert_eq!(
        on_document(exists, dropped, 0),
        Reply::Json(r#"[false,"b","a"]"#.into())
    );
    // The text counts as given; the conversion, without what it dropped.
    assert!(memory(dropped) < memory(kept));
    assert_eq!(memory(dropped), memory(taken));
    for document in [kept, dropped, cut, taken] {
        assert_eq!(jlens_document_free(document), 1);
    }
    for expression in [whole, compares, exists] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// A text and a read in the scratch buffer, copied out of it before the reply is written there
/// (0.41 #14): each document that the Java package made took a buffer, with four locks of the
/// table of buffers, at which threads waited for one another.
#[test]
fn a_document_is_made_from_the_scratch_buffer() {
    use jlens_capi::handles::locks;
    let text = r#"{"a": {"b": 1, "x": null}, "c": [1, null]}"#;
    let whole = compile("$");
    let scratch = jlens_buffer_new(256);
    let make = |text: &[u8], read: &str, flags| {
        fill(scratch, &[text, read.as_bytes()].concat());
        let made = jlens_document_in(scratch, text.len(), read.len(), flags);
        reply(buffers::insert(in_scratch(scratch, made)))
    };
    let cases = [
        ("", 0, r#"{"a":{"b":1,"x":null},"c":[1,null]}"#),
        ("", DROP_NULL_FIELDS, r#"{"a":{"b":1},"c":[1,null]}"#),
        (r#"{"a": true}"#, 0, r#"{"a":{"b":1,"x":null}}"#),
        (r#"{"a": true}"#, DROP_NULL_FIELDS, r#"{"a":{"b":1}}"#),
    ];
    for (read, flags, expected) in cases {
        let made = handle(make(text.as_bytes(), read, flags));
        // The text is the document's own: another thread converts it from there.
        fill(scratch, &[b' '; 256]);
        let there = std::thread::spawn(move || on_document(whole, made, 0));
        assert_eq!(there.join().unwrap(), Reply::Json(expected.into()));
        assert_eq!(on_document(whole, made, 0), Reply::Json(expected.into()));
        // It holds what one made of buffers does.
        let read = (!read.is_empty()).then_some(read);
        if flags == 0 {
            let same = document(text, read);
            assert_eq!(memory(made), memory(same));
            assert_eq!(jlens_document_free(same), 1);
        }
        assert_eq!(jlens_document_free(made), 1);
    }
    for (text, read, flags, expected) in [
        (&b"{\"a\": "[..], "", 0, "U2001"),
        (b"\"\xff\"", "", 0, "U2001"),
        (b"{}", "[false]", 0, "U2005"),
        (b"{}", "", 2, "U2005"),
    ] {
        assert_eq!(code(&make(text, read, flags)), expected);
    }
    // More bytes than the buffer has.
    for (text, read) in [
        (257, 0),
        (0, 257),
        (200, 57),
        (usize::MAX, 1),
        (1, usize::MAX),
    ] {
        let refused = in_scratch(scratch, jlens_document_in(scratch, text, read, 0));
        let Reply::Error(error) = reply(buffers::insert(refused)) else {
            panic!("{text} and {read} bytes of 256")
        };
        assert_eq!(
            (&error["code"], &error["token"]),
            (&json!("U2005"), &json!("input"))
        );
    }
    // A reply that does not fit comes in a buffer of its own, as an evaluation's does.
    let small = buffer("[]");
    let made = handle(reply(jlens_document_in(small, 2, 0, 0)));
    assert_eq!(on_document(whole, made, 0), Reply::Json("[]".into()));
    assert_eq!(jlens_document_free(made), 1);
    assert_eq!(jlens_buffer_free(small), 1);
    // The table of documents alone is locked, once to add it and once to remove it.
    fill(scratch, text.as_bytes());
    let before = locks();
    let made = jlens_document_in(scratch, text.len(), 0, 0);
    assert_eq!(locks() - before, 1);
    let made = handle(reply(buffers::insert(in_scratch(scratch, made))));
    let before = locks();
    assert_eq!(jlens_document_free(made), 1);
    assert_eq!(locks() - before, 1);

    assert_eq!(jlens_buffer_free(scratch), 1);
    for freed in [scratch, 0] {
        assert_eq!(code(&reply(jlens_document_in(freed, 0, 0, 2))), "U2002");
    }
    assert_eq!(jlens_expression_free(whole), 1);
}

#[test]
fn a_document_flag_there_is_not_is_refused() {
    for flags in [2, 3, 1 << 31, u32::MAX] {
        let error = with_buffer("{}", |text| jlens_document_new(text, 0, flags));
        assert_eq!(code(&error), "U2005", "{flags}");
        // A buffer taken is freed, whatever the call replies.
        let text = buffer("{}");
        assert_eq!(code(&reply(jlens_document_take(text, 0, flags))), "U2005");
        assert_eq!(jlens_buffer_free(text), 0);
    }
    // An unknown buffer first, as for every handle.
    assert_eq!(code(&reply(jlens_document_new(0, 0, 2))), "U2002");
}

#[test]
fn reads_are_json_and_their_union_prunes_a_document() {
    let (a, c) = (compile("a.b"), compile("$sum(c)"));
    let reads_a = json(reply(jlens_reads(a, 0)));
    assert_eq!(
        reads_a,
        json!({"input": {"a": {"b": true}}, "bindings": {}})
    );
    let reads_c = json(reply(jlens_reads(c, 0)));
    let all = json!([reads_a, reads_c]).to_string();
    let union = json(with_buffer(&all, |b| jlens_union_reads(b)));
    assert_eq!(union["input"], json!({"a": {"b": true}, "c": true}));
    let none = json(with_buffer("[]", |b| jlens_union_reads(b)));
    assert_eq!(none, json!({"bindings": {}}));

    // One value read as the input of one expression and as a variable of another.
    let reads_v = json(reply(jlens_reads(compile("$v.c[0] + $count($v.a)"), 0)));
    let reads = json!([reads_a["input"], reads_v["bindings"]["v"]]).to_string();
    let read = json(with_buffer(&reads, |b| jlens_union_read(b)));
    assert_eq!(read, json!({"a": {"b": true}, "c": true}));
    let whole = json(with_buffer(r#"[{"a": true}, true]"#, |b| {
        jlens_union_read(b)
    }));
    assert_eq!(whole, json!(true));
    let none = json(with_buffer("[]", |b| jlens_union_read(b)));
    assert_eq!(none, json!({}));
    let invalid = with_buffer(r#"[false]"#, |b| jlens_union_read(b));
    assert_eq!(code(&invalid), "U2005");

    let input = r#"{"a": {"b": 1, "x": 2}, "c": [1, 2], "d": 3}"#;
    let pruned = document(input, Some(&union["input"].to_string()));
    assert_eq!(on_document(a, pruned, 0), Reply::Json("1".into()));
    assert_eq!(on_document(c, pruned, 0), Reply::Json("3".into()));
    // What the read leaves out is not in the document, as with Python's `read=`.
    assert_eq!(on_document(compile("d"), pruned, 0), Reply::Undefined);
    assert_eq!(on_document(compile("a.x"), pruned, 0), Reply::Undefined);
    let whole = document(input, None);
    assert_eq!(on_document(compile("d"), whole, 0), Reply::Json("3".into()));
    // An expression that does not read its input reads no field of it.
    let constant = json(reply(jlens_reads(compile("1 + 1"), 0)));
    assert_eq!(constant, json!({"bindings": {}}));
    jlens_document_free(pruned);
    jlens_document_free(whole);
    assert_eq!(code(&reply(jlens_reads(u64::MAX, 0))), "U2002");
}

/// A host that refuses an expression for the names it does not have tells a label, which the
/// expression binds, from a variable that only a host gives (0.40 #76).
#[test]
fn reads_tell_the_names_the_expression_binds() {
    let unknown = |reads: &Value| -> Vec<String> {
        let locals = reads["locals"].as_array().cloned().unwrap_or_default();
        let names = reads["bindings"].as_object().unwrap().keys();
        (names.filter(|name| *name != "rate" && !locals.contains(&json!(name))))
            .cloned()
            .collect()
    };
    let by_order = json(reply(jlens_reads(
        compile("orders.items@$o{$o.id: $sum($o.price) * $rate}"),
        0,
    )));
    assert_eq!(by_order["locals"], json!(["o"]));
    assert_eq!(unknown(&by_order), [""; 0]);
    let outside = json(reply(jlens_reads(
        compile("(orders.items@$o.sku; $o.id)"),
        0,
    )));
    assert_eq!(unknown(&outside), ["o"]);
    // A name is local to several expressions where it is to each that reads it.
    let union = |all: &[&Value]| {
        json(with_buffer(&json!(all).to_string(), |b| {
            jlens_union_reads(b)
        }))
    };
    assert_eq!(unknown(&union(&[&by_order, &by_order])), [""; 0]);
    assert_eq!(unknown(&union(&[&by_order, &outside])), ["o"]);
}

#[test]
fn builtins_are_a_json_array_of_names() {
    let expression = compile("($f := $max; $map(items, $string) ~> $f())");
    assert_eq!(
        json(reply(jlens_builtins(expression))),
        json!(["map", "max", "string"])
    );
    assert_eq!(json(reply(jlens_builtins(compile("sum(a)")))), json!([]));
    assert_eq!(code(&reply(jlens_builtins(u64::MAX))), "U2002");
    jlens_expression_free(expression);
    assert_eq!(code(&reply(jlens_builtins(expression))), "U2002");
}

#[test]
fn reads_not_in_their_form_fail_with_u2005() {
    for given in ["{}", "[{\"input\": 1}]", "[{\"inputs\": true}]", "["] {
        let Reply::Error(error) = with_buffer(given, |b| jlens_union_reads(b)) else {
            panic!("{given}")
        };
        assert_eq!(
            (&error["code"], &error["token"]),
            (&json!("U2005"), &json!("reads")),
            "{given}"
        );
    }
    for given in ["false", "1", "{\"a\": 1}", "[", "\"a\""] {
        let read = buffer(given);
        let error = with_buffer("{}", |text| jlens_document_new(text, read, 0));
        jlens_buffer_free(read);
        let Reply::Error(error) = error else {
            panic!("{given}")
        };
        assert_eq!(
            (&error["code"], &error["token"]),
            (&json!("U2005"), &json!("read")),
            "{given}"
        );
    }
    let freed = buffer("true");
    jlens_buffer_free(freed);
    let error = with_buffer("{}", |text| jlens_document_new(text, freed, 0));
    assert_eq!(code(&error), "U2002");
}

#[test]
fn threads_share_a_document_each_with_its_own_conversion() {
    let items: Vec<_> = (0..100).map(|p| json!({ "price": p })).collect();
    let document = document(&json!({ "items": items }).to_string(), None);
    let expression = compile("$count(items[price > 49])");
    let limited = options(r#"{"maxSteps": 5}"#);
    let threads: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(move || {
                assert_eq!(jlens_capi::documents::cached(), 0);
                for _ in 0..100 {
                    let result = on_document(expression, document, 0);
                    assert_eq!(result, Reply::Json("50".into()));
                    assert_eq!(code(&on_document(expression, document, limited)), "U1006");
                }
                // One conversion per thread, kept between evaluations.
                assert_eq!(jlens_capi::documents::cached(), 1);
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(jlens_capi::documents::cached(), 1, "made on this thread");
    assert_eq!(jlens_document_free(document), 1);
    assert_eq!(jlens_capi::documents::cached(), 0, "dropped by the free");
}

#[test]
fn a_thread_drops_the_conversions_of_freed_documents() {
    let first = document("[1]", None);
    let expression = compile("$sum($)");
    let (made, made_rx) = std::sync::mpsc::channel();
    let (freed, freed_rx) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        assert_eq!(on_document(expression, first, 0), Reply::Json("1".into()));
        made.send(jlens_capi::documents::cached()).unwrap();
        freed_rx.recv().unwrap();
        // The next document this thread makes drops the conversion of the one freed meanwhile.
        let second = document("[2]", None);
        assert_eq!(jlens_capi::documents::cached(), 1);
        assert_eq!(on_document(expression, second, 0), Reply::Json("2".into()));
        jlens_document_free(second);
        jlens_capi::documents::cached()
    });
    assert_eq!(made_rx.recv().unwrap(), 1);
    jlens_document_free(first);
    freed.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), 0);
}

#[test]
fn a_thread_drops_a_freed_documents_conversion_at_its_next_call_of_any_export() {
    let document = document(r#"{"a": 1}"#, None);
    let expression = compile("a");
    let (made, made_rx) = std::sync::mpsc::channel();
    let (freed, freed_rx) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        assert_eq!(
            on_document(expression, document, 0),
            Reply::Json("1".into())
        );
        made.send(jlens_capi::documents::cached()).unwrap();
        freed_rx.recv().unwrap();
        let kept = jlens_capi::documents::cached();
        // A buffer has nothing to do with documents; the call sweeps all the same.
        jlens_buffer_free(jlens_buffer_new(1));
        (kept, jlens_capi::documents::cached())
    });
    assert_eq!(made_rx.recv().unwrap(), 1);
    assert_eq!(jlens_document_free(document), 1);
    freed.send(()).unwrap();
    assert_eq!(
        worker.join().unwrap(),
        (1, 0),
        "kept until the call, dropped by it"
    );
}

#[test]
fn an_idle_thread_that_found_a_document_keeps_no_other_thread_from_sweeping_it() {
    // An idle thread of a pool found the document last; the others drop their conversions all
    // the same once it is freed (roadmap 0.37 #4).
    let document = document(r#"{"a": 1}"#, None);
    let expression = compile("a");
    assert_eq!(jlens_capi::documents::cached(), 1, "made on this thread");
    let (found, found_rx) = std::sync::mpsc::channel();
    let (done, done_rx) = std::sync::mpsc::channel::<()>();
    let idle = std::thread::spawn(move || {
        assert_eq!(
            on_document(expression, document, 0),
            Reply::Json("1".into())
        );
        found.send(()).unwrap();
        done_rx.recv().unwrap();
    });
    found_rx.recv().unwrap();
    assert_eq!(jlens_document_free(document), 1);
    assert_eq!(jlens_capi::documents::cached(), 0, "dropped by the free");
    let other = std::thread::spawn(move || {
        assert_eq!(code(&on_document(expression, document, 0)), "U2002");
        jlens_capi::documents::cached()
    });
    assert_eq!(other.join().unwrap(), 0);
    done.send(()).unwrap();
    idle.join().unwrap();
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn a_thread_drops_the_freed_expressions_bindings_and_options_it_found_at_its_next_call() {
    // As the documents' conversions are dropped (0.37 #4): an idle thread of a pool keeps none
    // of what was freed past its next call of any export (0.38 #7).
    let expression = compile("1");
    let bindings = handle(with_buffer("[]", |functions| {
        jlens_bindings_new(functions, 0, None, 0)
    }));
    let options = options(r#"{"maxDepth": 10}"#);
    let (found, found_rx) = std::sync::mpsc::channel();
    let (freed, freed_rx) = std::sync::mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        let result = reply(jlens_evaluate(expression, 0, 0, bindings, options, 0, 0));
        assert_eq!(result, Reply::Json("1".into()));
        found.send(jlens_capi::api::found()).unwrap();
        freed_rx.recv().unwrap();
        let kept = jlens_capi::api::found();
        jlens_buffer_free(jlens_buffer_new(1));
        (kept, jlens_capi::api::found())
    });
    assert_eq!(found_rx.recv().unwrap(), [1, 1, 1]);
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
    assert_eq!(jlens_options_free(options), 1);
    freed.send(()).unwrap();
    assert_eq!(
        worker.join().unwrap(),
        ([1, 1, 1], [0, 0, 0]),
        "kept until the call, dropped by it"
    );
}

#[test]
fn the_thread_that_frees_an_expression_bindings_or_options_drops_them_at_once() {
    // As freeing a document does (0.38 #25): the sweep before each free left the object that
    // free removed, the options last of all, until the thread's next call.
    let worker = std::thread::spawn(|| {
        let expression = compile("1");
        let bindings = handle(with_buffer("[]", |functions| {
            jlens_bindings_new(functions, 0, None, 0)
        }));
        let options = options(r#"{"maxDepth": 10}"#);
        let result = reply(jlens_evaluate(expression, 0, 0, bindings, options, 0, 0));
        assert_eq!(result, Reply::Json("1".into()));
        let found = jlens_capi::api::found();
        assert_eq!(jlens_expression_free(expression), 1);
        assert_eq!(jlens_bindings_free(bindings), 1);
        assert_eq!(jlens_options_free(options), 1);
        (found, jlens_capi::api::found())
    });
    assert_eq!(worker.join().unwrap(), ([1, 1, 1], [0, 0, 0]));
}

#[test]
fn a_thread_finds_again_every_expression_it_uses_without_a_lock() {
    // A thread kept the last 8 it found: rules evaluated in turn took the expressions' lock at
    // each evaluation and wrote each one's shared count (0.40 #45).
    const RULES: usize = 2_000;
    const WORKERS: usize = 4;
    let expressions: Vec<u64> = (0..RULES).map(|n| compile(&format!("n + {n}"))).collect();
    let doc = document(r#"{"n": 1}"#, None);
    let bindings = handle(with_buffer("[]", |functions| {
        jlens_bindings_new(functions, 0, None, 0)
    }));
    let options = options(r#"{"maxDepth": 10}"#);
    let freed = std::sync::Barrier::new(WORKERS + 1);
    let (live, gone) = expressions.split_at(RULES / 2);
    // Every rule in turn, from the scratch buffer: the locks taken, and the replies' texts.
    let pass = |rules: &[u64], scratch: u64| {
        let before = jlens_capi::handles::locks();
        let replies: Vec<String> = rules
            .iter()
            .map(|&rule| {
                let replied = jlens_evaluate_document(rule, doc, bindings, options, 0, scratch);
                assert_eq!(replied as u32, 0, "a length, not a handle");
                buffers::with_cached(scratch, |bytes| {
                    String::from_utf8(bytes[1..(replied >> 32) as usize].to_vec()).unwrap()
                })
                .unwrap()
            })
            .collect();
        (jlens_capi::handles::locks() - before, replies)
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..WORKERS)
            .map(|_| {
                scope.spawn(|| {
                    let scratch = jlens_buffer_new(256);
                    let (first, replies) = pass(&expressions, scratch);
                    assert!(first >= RULES as u64, "{first} locks to find them");
                    assert_eq!(replies[0], "1");
                    assert_eq!(replies[RULES - 1], RULES.to_string());
                    let (again, replies_again) = pass(&expressions, scratch);
                    assert_eq!(again, 0, "found again without a lock");
                    assert_eq!(replies_again, replies);
                    assert_eq!(jlens_capi::api::found(), [RULES, 1, 1]);
                    freed.wait();
                    freed.wait();
                    // The freed ones are dropped at the thread's next call, whatever it is.
                    assert_eq!(jlens_capi::api::found()[0], RULES);
                    assert_eq!(jlens_buffer_len(scratch), 256);
                    assert_eq!(jlens_capi::api::found()[0], RULES / 2);
                    let (after, replies_after) = pass(live, scratch);
                    assert_eq!(after, 0, "the live ones stay found");
                    assert_eq!(replies_after, replies[..RULES / 2]);
                    let unknown = reply(jlens_evaluate_document(gone[0], doc, 0, 0, 0, 0));
                    assert_eq!(code(&unknown), "U2002");
                    assert_eq!(jlens_buffer_free(scratch), 1);
                })
            })
            .collect();
        freed.wait();
        for &expression in gone {
            assert_eq!(jlens_expression_free(expression), 1);
        }
        freed.wait();
        for worker in workers {
            worker.join().unwrap();
        }
    });
    for &expression in live {
        assert_eq!(jlens_expression_free(expression), 1);
    }
    assert_eq!(jlens_bindings_free(bindings), 1);
    assert_eq!(jlens_options_free(options), 1);
    assert_eq!(jlens_document_free(doc), 1);
}

/// Evaluates with the result as values: the decoded value, `None` when undefined.
fn values_of(expression: u64, input: Option<&str>, options: u64) -> Option<Value> {
    let input = input.map_or(0, buffer);
    let replied = reply(jlens_evaluate(
        expression,
        input,
        jlens_buffer_len(input),
        0,
        options,
        1,
        0,
    ));
    if input != 0 {
        assert_eq!(jlens_buffer_free(input), 1);
    }
    match replied {
        Reply::Values(bytes) => Some(values::decode(&bytes)),
        Reply::Undefined => None,
        other => panic!("not values: {other:?}"),
    }
}

#[test]
fn values_hold_each_kind_of_value() {
    let expression = compile(
        r#"{"null": null, "false": false, "true": true, "int": 5, "neg": -3, "frac": 1.5,
            "big": 1e20, "huge": 1e300, "edge": 9007199254740993, "s": "é😀",
            "list": [1, "a", null, $u], "empty": [], "object": {}, "undefined": $u,
            "rows": [{"k": 1, "j": [true]}, {"k": 2}]}"#,
    );
    let got = values_of(expression, None, 0).unwrap();
    assert_eq!(
        got,
        json!({"null": null, "false": false, "true": true, "int": 5, "neg": -3, "frac": 1.5,
               "big": 1e20, "huge": 1e300, "edge": 9_007_199_254_740_992_i64, "s": "é😀",
               "list": [1, "a", null], "empty": [], "object": {},
               "rows": [{"k": 1, "j": [true]}, {"k": 2}]})
    );
    // Integral numbers in the range of an `i64` are integers, the others floats.
    assert!(got["int"].is_i64() && got["neg"].is_i64() && got["edge"].is_i64());
    assert!(got["frac"].is_f64() && got["big"].is_f64() && got["huge"].is_f64());
    // The fields come in their order, the undefined one left out.
    let keys: Vec<&str> = got
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys[..3], ["null", "false", "true"]);
    assert!(!keys.contains(&"undefined"));
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn values_write_each_key_once() {
    use jlens_capi::values::{ARRAY, INTEGER, OBJECT, STRING};
    let expression = compile(r#"[{"a": 1}, {"a": "b"}]"#);
    let bytes = match reply(jlens_evaluate(expression, 0, 0, 0, 0, 1, 0)) {
        Reply::Values(bytes) => bytes,
        other => panic!("not values: {other:?}"),
    };
    let mut expected = vec![ARRAY, 2, 0, 0, 0];
    // The first object: its value, then its key, new (index 0, then its text).
    expected.extend([OBJECT, 1, 0, 0, 0, INTEGER]);
    expected.extend(1i64.to_le_bytes());
    expected.extend([0, 0, 0, 0, 1, 0, 0, 0, b'a']);
    // The second: the same key, by its index alone.
    expected.extend([OBJECT, 1, 0, 0, 0, STRING, 1, 0, 0, 0, b'b', 0, 0, 0, 0]);
    assert_eq!(bytes, expected);
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn a_reply_that_fits_is_written_into_the_scratch_buffer() {
    let expression = compile("items.name");
    let doc = document(r#"{"items": [{"name": "x"}, {"name": "y"}]}"#, None);
    let evaluate = |scratch| jlens_evaluate_document(expression, doc, 0, 0, 0, scratch);
    let whole = buffers::take(evaluate(0)).unwrap();
    let start = |scratch, replied: u64| {
        assert_eq!(replied as u32, 0, "a length, not a handle");
        buffers::with(scratch, |bytes| bytes[..(replied >> 32) as usize].to_vec()).unwrap()
    };

    let scratch = jlens_buffer_new(256);
    assert_eq!(start(scratch, evaluate(scratch)), whole);
    let exact = jlens_buffer_new(whole.len());
    assert_eq!(start(exact, evaluate(exact)), whole);
    // From text, as values, and an error.
    let input = buffer(r#"{"items": [{"name": "z"}]}"#);
    let values = start(
        scratch,
        jlens_evaluate(expression, input, jlens_buffer_len(input), 0, 0, 1, scratch),
    );
    assert_eq!(values[0], REPLY_VALUES);
    let failing = compile("$x()");
    let error = start(scratch, jlens_evaluate(failing, 0, 0, 0, 0, 1, scratch));
    assert_eq!(error[0], REPLY_ERROR);

    // Too small, or unknown: a buffer of its own.
    let small = jlens_buffer_new(whole.len() - 1);
    let replied = evaluate(small);
    assert_ne!(replied as u32, 0, "a handle");
    assert_eq!(buffers::take(replied).unwrap(), whole);
    for buffer in [small, exact, scratch, input] {
        assert_eq!(jlens_buffer_free(buffer), 1);
    }
    assert_eq!(buffers::take(evaluate(scratch)).unwrap(), whole);
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(jlens_expression_free(failing), 1);
}

#[test]
fn values_come_from_text_documents_and_no_input_within_the_limits() {
    let expression = compile("items.name");
    let text = r#"{"items": [{"name": "x"}, {"name": "y"}]}"#;
    assert_eq!(
        values_of(expression, Some(text), 0),
        Some(json!(["x", "y"]))
    );
    assert_eq!(values_of(expression, Some("{}"), 0), None);
    let doc = document(text, None);
    match reply(jlens_evaluate_document(expression, doc, 0, 0, 1, 0)) {
        Reply::Values(bytes) => assert_eq!(values::decode(&bytes), json!(["x", "y"])),
        other => panic!("not values: {other:?}"),
    }
    let small = options(r#"{"maxResultSize": 4}"#);
    assert_eq!(
        code(&reply(jlens_evaluate_document(
            expression, doc, 0, small, 1, 0
        ))),
        "U1001"
    );
    // A format that is neither 0 nor 1.
    assert_eq!(
        code(&reply(jlens_evaluate_document(expression, doc, 0, 0, 2, 0))),
        "U2005"
    );
    assert_eq!(
        code(&reply(jlens_evaluate(expression, 0, 0, 0, 0, 7, 0))),
        "U2005"
    );
    let failing = compile("$x()");
    assert_eq!(
        code(&reply(jlens_evaluate(failing, 0, 0, 0, 0, 1, 0))),
        "T1006"
    );
    assert_eq!(jlens_options_free(small), 1);
    assert_eq!(jlens_document_free(doc), 1);
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(jlens_expression_free(failing), 1);
}

/// Evaluates `expression` against `input` as the host's own values, read in mode `context`
/// ([`host`]): the reply, the reader's calls and the host's nodes.
fn on_host(
    expression: u64,
    input: &Value,
    context: u64,
    result: u32,
) -> (Reply, Vec<(u32, u32)>, Vec<Value>) {
    let level = host::Host::start_in(input, context);
    let replied = reply(jlens_evaluate_source(
        expression,
        level,
        Some(host::READER),
        context,
        0,
        0,
        result,
        0,
    ));
    host::Host::finish();
    assert_eq!(jlens_buffer_free(level), 1);
    host::HOST.with_borrow_mut(|host| {
        (
            replied,
            std::mem::take(&mut host.calls),
            std::mem::take(&mut host.nodes),
        )
    })
}

/// The host's values give what their JSON text gives, as JSON text or values, whether the
/// reader reads one field or item alone or declines to.
#[test]
fn the_hosts_values_give_what_their_json_text_gives() {
    let input = json!({
        "items": [
            {"name": "pen", "price": 1.5, "tags": ["a", "b"]},
            {"name": "ink", "price": 4, "tags": []},
            {"name": "é𝄞", "price": -0.25, "stock": {"qty": 3}}
        ],
        "total": 9007199254740993u64,
        "none": null,
        "yes": true
    });
    let text = input.to_string();
    for source in [
        "$",
        "items[0].name",
        "items[-1].stock.qty",
        "($i := 1; items[$i].name)",
        "$sum(items.price)",
        "items[price > 1].name",
        "$count(items)",
        "total",
        "[none, yes]",
        "items.tags",
        "$keys($)",
        "items ~> |$|{'name': 'x'}|",
        "$string(items[0])",
        "nothing",
    ] {
        let expression = compile(source);
        let expected = evaluate(expression, Some(&text));
        for context in [host::PLAIN, host::WHOLE, host::WITH, host::SOME] {
            let (json, _, _) = on_host(expression, &input, context, 0);
            assert_eq!(json, expected, "{source} as JSON text");
            let (values, _, nodes) = on_host(expression, &input, context, 1);
            match (values, &expected) {
                (Reply::Values(bytes), Reply::Json(text)) => assert_eq!(
                    values::as_f64(values::decode_with(&bytes, &nodes)),
                    values::as_f64(serde_json::from_str(text).unwrap()),
                    "{source} as values"
                ),
                (got, expected) => assert_eq!(&got, expected, "{source} as values"),
            }
        }
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// A path and an index read one field and one item at a time, not the levels they pass
/// through; a reader that declines has them read whole.
#[test]
fn one_field_or_item_is_read_alone() {
    let input = json!({"items": [{"name": "pen", "qty": 1}, {"name": "ink", "qty": 2}]});
    for source in ["items[0].name", "($i := 0; items[$i].name)"] {
        let expression = compile(source);
        let (reply, calls, _) = on_host(expression, &input, host::PLAIN, 1);
        assert!(matches!(reply, Reply::Values(_)), "{source}: {reply:?}");
        let ops: Vec<u32> = calls.iter().map(|&(op, _)| op).collect();
        assert!(!ops.contains(&READ), "{source}: {calls:?}");
        assert!(
            ops.contains(&LENGTH) && ops.contains(&ITEM),
            "{source}: {calls:?}"
        );
        let (_, calls, _) = on_host(expression, &input, host::WHOLE, 1);
        assert!(
            calls.iter().any(|&(op, _)| op == READ),
            "{source}: {calls:?}"
        );
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// A small array or object written with its contents is read without calling the reader
/// again: its fields, its length, its items, and itself whole.
#[test]
fn a_node_written_with_its_contents_is_read_without_calls() {
    let input = json!({"items": [{"name": "pen", "qty": 1}, {"name": "ink", "qty": 2}]});
    for (source, expected) in [
        ("$sum(items.qty)", json!(3)),
        ("items[1].name", json!("ink")),
        ("$count(items[0].*)", json!(2)),
        ("$string(items[0])", json!(r#"{"name":"pen","qty":1}"#)),
    ] {
        let expression = compile(source);
        let (reply, calls, nodes) = on_host(expression, &input, host::WITH, 1);
        match reply {
            Reply::Values(bytes) => assert_eq!(values::decode_with(&bytes, &nodes), expected),
            other => panic!("{source}: {other:?}"),
        }
        // The input, an object of one field, is written with it; only `items` is read, and its
        // items never.
        assert!(
            calls.contains(&(READ, 1))
                && calls
                    .iter()
                    .all(|&call| call == (READ, 1) || call == (LENGTH, 1)),
            "{source}: {calls:?}"
        );
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// An object written with some of its fields answers those, and a field it lacks, without
/// calling the reader; any other field, and the object whole, are read from the reader.
#[test]
fn an_object_written_with_some_fields_reads_the_others_from_the_reader() {
    // In mode SOME, the input is written with `a` and `ccc`, and `absent` as lacking. The keys'
    // lengths differ, so that the host tells them apart.
    let input = json!({"a": 1, "bb": 2, "ccc": 3});
    for (source, expected, called) in [
        ("a + ccc", json!(4), vec![]),
        ("absent", Value::Null, vec![]),
        ("bb", json!(2), vec![(FIELD, 0)]),
        ("$keys($)", json!(["a", "bb", "ccc"]), vec![(READ, 0)]),
    ] {
        let expression = compile(source);
        let (reply, calls, nodes) = on_host(expression, &input, host::SOME, 1);
        match reply {
            Reply::Values(bytes) => assert_eq!(values::decode_with(&bytes, &nodes), expected),
            Reply::Undefined => assert_eq!(expected, Value::Null, "{source}"),
            other => panic!("{source}: {other:?}"),
        }
        assert_eq!(calls, called, "{source}");
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// An array or object of the input that the result holds unchanged comes back as its number,
/// so that the host returns its own; a value built is written in full.
#[test]
fn a_result_that_is_the_input_is_its_number() {
    let input = json!({"items": [{"name": "pen"}, {"name": "ink"}], "o": {"p": [1]}});
    let numbers = |source: &str| {
        let expression = compile(source);
        let (reply, _, nodes) = on_host(expression, &input, host::PLAIN, 1);
        assert_eq!(jlens_expression_free(expression), 1);
        match reply {
            Reply::Values(bytes) => (bytes, nodes),
            other => panic!("{source}: {other:?}"),
        }
    };
    let (bytes, nodes) = numbers("$");
    assert_eq!(bytes, [INPUT, 0, 0, 0, 0]);
    assert_eq!(nodes[0], input);
    let (bytes, nodes) = numbers("o.p");
    assert_eq!(bytes[0], INPUT);
    assert_eq!(values::decode_with(&bytes, &nodes), json!([1]));
    // An array built of the input's objects: the array in full, each object by its number.
    let (bytes, nodes) = numbers("items[name != 'x']");
    assert_eq!(bytes[0], ARRAY);
    assert_eq!(bytes.iter().filter(|&&b| b == INPUT).count(), 2);
    assert_eq!(values::decode_with(&bytes, &nodes), input["items"]);
    // A copy is built.
    let (bytes, _) = numbers("o ~> |$|{'q': 1}|");
    assert!(!bytes.contains(&INPUT));
    // As JSON text, the input is written in full.
    let expression = compile("$");
    let (reply, _, _) = on_host(expression, &input, host::PLAIN, 0);
    assert_eq!(json(reply), input);
    assert_eq!(jlens_expression_free(expression), 1);
}

/// A reader that fails, or returns a level not in its form, stops the evaluation with `U1004`;
/// input nested too deep for the result fails with `U1001`; no reader is `U2005` and an unknown
/// input buffer `U2002`.
#[test]
fn the_reader_fails_cleanly() {
    let input = json!({"a": {"b": 1}});
    let expression = compile("a.b");
    for garbage in [
        host::failed("no such thing"),
        vec![],
        vec![9, 0, 0, 0, 0, 1, 0, 0, 0, 99, 0, 0, 0, 0],
        vec![1, 0, 0, 0, DECLINED],
        vec![200, 0, 0, 0, 0],
        // An object written with its contents inside the contents of another.
        vec![
            28,
            0,
            0,
            0,
            VALUES,
            1,
            0,
            0,
            0,
            OBJECT_WITH,
            5,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            b'b',
            OBJECT_WITH,
            6,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
        // A field lacking among all the fields of an object.
        vec![
            20,
            0,
            0,
            0,
            VALUES,
            1,
            0,
            0,
            0,
            OBJECT_WITH,
            5,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            1,
            0,
            0,
            0,
            b'b',
            UNDEFINED,
        ],
        // Some fields of an object, cut short.
        vec![
            14,
            0,
            0,
            0,
            VALUES,
            1,
            0,
            0,
            0,
            OBJECT_SOME,
            5,
            0,
            0,
            0,
            2,
            0,
            0,
            0,
        ],
        // Contents cut short.
        vec![
            14, 0, 0, 0, VALUES, 1, 0, 0, 0, ARRAY_WITH, 5, 0, 0, 0, 3, 0, 0, 0,
        ],
        // A node numbered past any the host wrote: not held, so no table of its size.
        vec![
            14, 0, 0, 0, VALUES, 1, 0, 0, 0, ARRAY_WITH, 255, 255, 255, 255, 3, 0, 0, 0,
        ],
    ] {
        host::HOST.with_borrow_mut(|host| host.garbage = garbage.clone());
        let (reply, _, _) = on_host(expression, &input, host::GARBAGE, 0);
        assert_eq!(code(&reply), "U1004", "{garbage:?}: {reply:?}");
    }
    host::HOST.with_borrow_mut(|host| host.garbage = host::failed("no such thing"));
    let (reply, _, _) = on_host(expression, &input, host::GARBAGE, 1);
    match reply {
        Reply::Error(error) => {
            let message = error["message"].as_str().unwrap();
            assert!(message.ends_with("no such thing"), "{message}");
        }
        other => panic!("{other:?}"),
    }
    // The test's host clones a level's values recursively, inside the core's recursion: a stack
    // of its own for it.
    let (stringify, whole) = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(|| {
            let mut deep = json!(1);
            for _ in 0..2000 {
                deep = Value::Array(vec![deep]);
            }
            let stringify = compile("$string($)");
            let (reply, _, _) = on_host(stringify, &deep, host::PLAIN, 0);
            assert_eq!(code(&reply), "U1001", "{reply:?}");
            let whole = compile("$");
            let (reply, _, _) = on_host(whole, &deep, host::PLAIN, 0);
            assert_eq!(code(&reply), "U1001", "{reply:?}");
            // As values, the input is returned whole, never built.
            let (reply, _, _) = on_host(whole, &deep, host::PLAIN, 1);
            assert_eq!(reply, Reply::Values(vec![INPUT, 0, 0, 0, 0]));
            // Reading an array nested more than 1,000 levels deep fails (0.26 #9).
            let count = compile("$count($.**)");
            let (reply, _, _) = on_host(count, &deep, host::PLAIN, 0);
            assert_eq!(code(&reply), "U1004", "{reply:?}");
            assert_eq!(jlens_expression_free(count), 1);
            (stringify, whole)
        })
        .unwrap()
        .join()
        .unwrap();
    let level = host::Host::start(&input);
    let no_reader = crate::reply(jlens_evaluate_source(
        expression, level, None, 0, 0, 0, 0, 0,
    ));
    assert_eq!(code(&no_reader), "U2005");
    assert_eq!(jlens_buffer_free(level), 1);
    let unknown = crate::reply(jlens_evaluate_source(
        expression,
        level,
        Some(host::READER),
        0,
        0,
        0,
        0,
        0,
    ));
    assert_eq!(code(&unknown), "U2002");
    for expression in [expression, stringify, whole] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// A level that holds its own node, an array or object inside itself, never makes an
/// evaluation run for ever: the node is one level deeper at each read, and one nested more
/// than 1,000 levels deep is not read (0.26 #9). Each expression of the property tests ends.
#[test]
fn a_node_inside_itself_stops_the_evaluation() {
    let input = json!({"a": [{"b": 1}]});
    let levels = [
        // Every call answers node 0, the input, as an array holding node 0 ...
        vec![10, 0, 0, 0, VALUES, 1, 0, 0, 0, ARRAY, 0, 0, 0, 0],
        // ... as an object, the value of every field ...
        vec![10, 0, 0, 0, VALUES, 1, 0, 0, 0, OBJECT, 0, 0, 0, 0],
        // ... as fields holding node 0 ...
        vec![
            25, 0, 0, 0, FIELDS, 2, 0, 0, 0, 1, 0, 0, 0, b'a', OBJECT, 0, 0, 0, 0, 1, 0, 0, 0,
            b'b', ARRAY, 0, 0, 0, 0,
        ],
        // ... or as an array written with its items, node 0 again, read without calling the
        // reader.
        vec![
            19, 0, 0, 0, VALUES, 1, 0, 0, 0, ARRAY_WITH, 0, 0, 0, 0, 1, 0, 0, 0, ARRAY, 0, 0, 0, 0,
        ],
    ];
    let expressions = [
        "$",
        "a",
        "a.b",
        "*",
        "**",
        "$.*[0]",
        "a[0]",
        "a[-1].b",
        "($i := 1; a[$i])",
        "$count(a)",
        "$string($)",
        "$keys($)",
        "[$]",
        "{'v': a}",
        "$ ~> | $ | {'x': 1} |",
        "a[b = 1]",
        "$sort(a)",
    ];
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            host::Host::know(&["a", "b", "x", "v"]);
            let mut outcomes = Vec::new();
            for (n, level) in levels.iter().enumerate() {
                for text in expressions {
                    let expression = compile(text);
                    for result in 0..2 {
                        host::HOST.with_borrow_mut(|host| host.garbage = level.clone());
                        let (reply, _, _) = on_host(expression, &input, host::GARBAGE, result);
                        let outcome = match reply {
                            Reply::Error(error) => error["code"].as_str().unwrap().to_owned(),
                            _ => "a result".to_owned(),
                        };
                        outcomes.push((n, text, result, outcome));
                    }
                    assert_eq!(jlens_expression_free(expression), 1);
                }
            }
            done.send(outcomes).unwrap();
        })
        .unwrap();
    let outcomes = ended
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("every evaluation ends");
    for (level, text, result, outcome) in outcomes {
        match outcome.as_str() {
            // An array inside itself, flattened for ever before 0.26 #9.
            _ if text == "a.b" && (level == 0 || level == 3) => {
                assert_eq!(outcome, "U1004", "level {level}")
            }
            "a result" | "U1001" | "U1004" => {}
            _ => panic!("level {level}, {text}, result {result}: {outcome}"),
        }
    }
}

/// The reply an evaluation wrote at the start of `scratch`.
fn in_scratch(scratch: u64, replied: u64) -> Vec<u8> {
    assert_eq!(replied as u32, 0, "a length, not a handle");
    buffers::with_cached(scratch, |bytes| bytes[..(replied >> 32) as usize].to_vec()).unwrap()
}

/// Writes `bytes` at the start of buffer `buffer`, as a host does at its address.
fn fill(buffer: u64, bytes: &[u8]) {
    buffers::with_cached(buffer, |all| all[..bytes.len()].copy_from_slice(bytes)).unwrap()
}

#[test]
fn an_evaluation_whose_input_is_in_a_buffer_its_thread_keeps_takes_no_lock() {
    // The Java package made a buffer for each evaluation's input and freed it: four locks of
    // the table of buffers an evaluation of JSON text, six of its own values once the reader
    // was called back, at which threads waited for one another (0.40 #48).
    use jlens_capi::handles::locks;
    let text = r#"{"unit": "1", "items": [{"code": "12", "n": 1}, {"code": "34", "n": 2}]}"#;
    let input: Value = serde_json::from_str(text).unwrap();
    let expression = compile("items[n > 1].code");
    let expected = match evaluate(expression, Some(text)) {
        Reply::Json(json) => json,
        other => panic!("{other:?}"),
    };
    assert_eq!(expected, r#""34""#);
    let reply_of = |scratch, replied| {
        let reply = in_scratch(scratch, replied);
        assert_eq!(reply[0], REPLY_JSON);
        String::from_utf8(reply[1..].to_vec()).unwrap()
    };
    let workers: Vec<_> = (0..4)
        .map(|_| {
            let (input, expected) = (input.clone(), expected.clone());
            std::thread::spawn(move || {
                host::Host::know(&["items", "code", "n"]);
                // The text and the reply in one buffer, which is longer than the text.
                let scratch = jlens_buffer_new(256);
                let on_text = || {
                    fill(scratch, text.as_bytes());
                    let before = locks();
                    let replied = jlens_evaluate(expression, scratch, text.len(), 0, 0, 0, scratch);
                    (locks() - before, reply_of(scratch, replied))
                };
                on_text();
                assert_eq!(on_text(), (0, expected.clone()));
                // The text in a buffer of its own that the thread keeps.
                let kept = jlens_buffer_new(text.len() + 7);
                let apart = || {
                    fill(kept, text.as_bytes());
                    let before = locks();
                    let replied = jlens_evaluate(expression, kept, text.len(), 0, 0, 0, scratch);
                    (locks() - before, reply_of(scratch, replied))
                };
                apart();
                assert_eq!(apart(), (0, expected.clone()));
                // The host's values: the input's level, the levels the reader returns and the
                // reply in one buffer.
                for context in [host::PLAIN, host::WHOLE, host::WITH, host::SOME] {
                    let on_values = || {
                        let level = host::Host::start_into(&input, context, scratch);
                        assert_eq!(level, scratch, "the input's level fits");
                        let before = locks();
                        let replied = jlens_evaluate_source(
                            expression,
                            level,
                            Some(host::READER),
                            context,
                            0,
                            0,
                            0,
                            scratch,
                        );
                        let taken = locks() - before;
                        host::Host::finish();
                        let (own, calls) =
                            host::HOST.with_borrow(|host| (host.own_locks, host.calls.len()));
                        assert_eq!(own, 0, "the host's writing takes none either");
                        (taken, calls > 0, reply_of(scratch, replied))
                    };
                    on_values();
                    assert_eq!(on_values(), (0, true, expected.clone()), "{context}");
                }
                assert_eq!(buffers::found(), 2, "the two buffers, and no other");
                // A level that does not fit goes in a buffer of its own, found by its handle.
                let small = jlens_buffer_new(48);
                let level = host::Host::start_into(&input, host::PLAIN, small);
                assert_eq!(level, small);
                let replied = jlens_evaluate_source(
                    expression,
                    level,
                    Some(host::READER),
                    host::PLAIN,
                    0,
                    0,
                    0,
                    scratch,
                );
                host::Host::finish();
                assert_eq!(reply_of(scratch, replied), expected);
                for buffer in [small, kept, scratch] {
                    assert_eq!(jlens_buffer_free(buffer), 1);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    assert_eq!(jlens_expression_free(expression), 1);
}

#[test]
fn a_reply_longer_than_its_scratch_buffer_takes_the_buffers_lock_four_times() {
    // A reply that does not fit the scratch buffer comes in a buffer of its own, which the host
    // reads and frees: the buffer made, its address and its length asked, and freed, four locks
    // of the table every thread shares, whatever the input. With a scratch buffer as long as the
    // reply the same evaluation takes none, so the Java package's grows to its replies (0.40 #49).
    use jlens_capi::handles::locks;
    /// A kind of input: its name, what the host writes first, and the evaluation.
    type Kind<'a> = (&'a str, &'a dyn Fn(), &'a dyn Fn() -> u64);
    let text = r#"{"unit": "1", "items": [{"code": "12", "n": 1}]}"#;
    let input: Value = serde_json::from_str(text).unwrap();
    let expression = compile("$pad(items[0].code, 600, 'x')");
    let constant = compile("$pad('12', 600, 'x')");
    let doc = document(text, None);
    let expected = format!("\"12{}\"", "x".repeat(598));
    // The reply as the Java package reads it: from the scratch buffer, or from its own buffer,
    // whose address and length it asks before it frees it.
    let read = |scratch: u64, replied: u64| {
        let reply = match replied as u32 {
            0 => in_scratch(scratch, replied),
            _ => {
                assert_ne!(jlens_buffer_address(replied), 0);
                assert_eq!(jlens_buffer_len(replied), expected.len() + 1);
                buffers::take(replied).unwrap()
            }
        };
        assert_eq!(reply[0], REPLY_JSON);
        String::from_utf8(reply[1..].to_vec()).unwrap()
    };
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                host::Host::know(&["unit", "items", "code", "n"]);
                for (size, taken) in [(256, 4), (1024, 0)] {
                    let scratch = jlens_buffer_new(size);
                    // What the host writes before each evaluation, outside the count.
                    let write_text = || fill(scratch, text.as_bytes());
                    let write_level = || {
                        let level = host::Host::start_into(&input, host::PLAIN, scratch);
                        assert_eq!(level, scratch, "the input's level fits");
                    };
                    let on_text =
                        || jlens_evaluate(expression, scratch, text.len(), 0, 0, 0, scratch);
                    let on_values = || {
                        jlens_evaluate_source(
                            expression,
                            scratch,
                            Some(host::READER),
                            host::PLAIN,
                            0,
                            0,
                            0,
                            scratch,
                        )
                    };
                    let on_document = || jlens_evaluate_document(expression, doc, 0, 0, 0, scratch);
                    let on_nothing = || jlens_evaluate(constant, 0, 0, 0, 0, 0, scratch);
                    let kinds: [Kind; 4] = [
                        ("JSON text", &write_text, &on_text),
                        ("the host's values", &write_level, &on_values),
                        ("a document", &|| (), &on_document),
                        ("no input", &|| (), &on_nothing),
                    ];
                    for (kind, write, evaluate) in kinds {
                        let counted = || {
                            write();
                            let before = locks();
                            let reply = read(scratch, evaluate());
                            let taken = locks() - before;
                            host::Host::finish();
                            (taken, reply)
                        };
                        counted();
                        assert_eq!(
                            counted(),
                            (taken, expected.clone()),
                            "{kind}, a scratch buffer of {size} bytes"
                        );
                    }
                    assert_eq!(jlens_buffer_free(scratch), 1);
                }
            });
        }
    });
    assert_eq!(jlens_document_free(doc), 1);
    for expression in [expression, constant] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
}

#[test]
fn json_text_is_the_first_bytes_of_its_buffer() {
    let expression = compile("a");
    let buffer = buffer(r#"{"a": 1}xx"#);
    let on = |len| reply(jlens_evaluate(expression, buffer, len, 0, 0, 0, 0));
    assert_eq!(on(8), Reply::Json("1".into()));
    // The whole buffer, and less than the text: not JSON.
    assert_eq!(code(&on(10)), "U2001");
    assert_eq!(code(&on(7)), "U2001");
    assert_eq!(code(&on(0)), "U2001");
    // More than the buffer holds.
    for len in [11, usize::MAX] {
        let past = on(len);
        assert_eq!(code(&past), "U2005");
        let Reply::Error(error) = past else {
            unreachable!()
        };
        assert_eq!(error["token"], "input");
    }
    // No input has no length to read.
    let constant = compile("1");
    assert_eq!(
        reply(jlens_evaluate(constant, 0, usize::MAX, 0, 0, 0, 0)),
        Reply::Json("1".into())
    );
    // The text and the reply in one buffer: the text is read before the reply is written.
    let echo = compile("$");
    let text = r#"{"a":[1,2,3]}"#;
    let scratch = jlens_buffer_new(64);
    fill(scratch, text.as_bytes());
    let replied = jlens_evaluate(echo, scratch, text.len(), 0, 0, 0, scratch);
    assert_eq!(in_scratch(scratch, replied)[1..], *text.as_bytes());
    for buffer in [buffer, scratch] {
        assert_eq!(jlens_buffer_free(buffer), 1);
    }
    for expression in [expression, constant, echo] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
}
