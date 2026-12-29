//! Schemas and language services through the exports (ADR 0023), called as the host calls
//! them.

// An `extern` function is an `Fn` only since Rust 1.101, and jlens supports 1.88: the closures
// around the exports stay.
#![allow(clippy::redundant_closure)]

use jlens_capi::exports::*;
use jlens_capi::{REPLY_ERROR, REPLY_HANDLE, REPLY_JSON, buffers};
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
enum Reply {
    Json(Value),
    Error(Value),
    Handle(u64),
}

/// Reads and frees a reply.
fn reply(handle: u64) -> Reply {
    let bytes = buffers::take(handle).expect("a reply");
    let (status, rest) = bytes.split_first().expect("a status byte");
    match *status {
        REPLY_JSON => Reply::Json(serde_json::from_slice(rest).unwrap()),
        REPLY_ERROR => Reply::Error(serde_json::from_slice(rest).unwrap()),
        REPLY_HANDLE => Reply::Handle(u64::from_le_bytes(rest.try_into().unwrap())),
        status => panic!("unknown status {status}"),
    }
}

/// Calls `export` with a buffer holding `bytes`, and frees the buffer.
fn with_buffer(bytes: &[u8], export: impl FnOnce(u64) -> u64) -> Reply {
    let buffer = buffers::insert(bytes.to_vec());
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

/// The code and the token of an error reply.
fn error(reply: Reply) -> (String, Option<String>) {
    match reply {
        Reply::Error(error) => (
            error["code"].as_str().expect("a code").to_owned(),
            error["token"].as_str().map(str::to_owned),
        ),
        other => panic!("not an error: {other:?}"),
    }
}

fn schema(document: &Value) -> u64 {
    handle(with_buffer(document.to_string().as_bytes(), |buffer| {
        jlens_schema_new(buffer, 0)
    }))
}

fn service(schema: u64, declarations: Option<&Value>) -> Reply {
    match declarations {
        Some(declarations) => with_buffer(declarations.to_string().as_bytes(), |buffer| {
            jlens_service_new(schema, buffer)
        }),
        None => reply(jlens_service_new(schema, 0)),
    }
}

/// The diagnostics of `text`, each as its code and the UTF-16 offsets of its span.
fn diagnostics(service: u64, text: &str) -> Vec<(String, u64, u64)> {
    let Reply::Json(Value::Array(list)) = with_buffer(text.as_bytes(), |buffer| {
        jlens_service_diagnostics(service, buffer)
    }) else {
        panic!("{text}: not an array");
    };
    list.iter()
        .map(|d| {
            assert!(d["message"].is_string(), "{d}");
            assert!(matches!(d["severity"].as_str(), Some("error" | "warning")));
            assert_eq!(d.as_object().map(|d| d.len()), Some(4), "{d}");
            (
                d["code"].as_str().expect("a code").to_owned(),
                d["span"]["start"].as_u64().expect("a start"),
                d["span"]["end"].as_u64().expect("an end"),
            )
        })
        .collect()
}

fn order() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": {"type": "string", "enum": ["open", "closed"]},
            "total": {"type": "number"},
            "items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {"name": {"type": "string"}, "price": {"type": "number"}}
                }
            }
        }
    })
}

fn codes(found: &[(String, u64, u64)]) -> Vec<&str> {
    found.iter().map(|(code, ..)| code.as_str()).collect()
}

#[test]
fn a_schema_and_a_service_are_shared_by_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<jlens_schema::Schema>();
    shared::<jlens_schema::LanguageService>();

    let schema = schema(&order());
    let service = handle(service(schema, None));
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..50 {
                    assert_eq!(codes(&diagnostics(service, "items.nme")), ["W0201"]);
                    assert!(diagnostics(service, "$sum(items.price) > total").is_empty());
                }
            });
        }
    });
    assert_eq!(jlens_service_free(service), 1);
    assert_eq!(jlens_schema_free(schema), 1);
}

#[test]
fn diagnostics_are_those_of_the_schema() {
    let schema = schema(&order());
    let service = handle(service(schema, None));
    assert!(diagnostics(service, "items[price > 10].name").is_empty());
    assert_eq!(
        diagnostics(service, "items.nme"),
        [("W0201".to_owned(), 6, 9)]
    );
    assert_eq!(
        codes(&diagnostics(service, "status = \"shipped\"")),
        ["W0206"]
    );
    assert_eq!(codes(&diagnostics(service, "$nope(total)")), ["W0202"]);
    assert_eq!(codes(&diagnostics(service, "$sum()")), ["W0203"]);
    // A syntax error is a diagnostic, not a failure of the call.
    let syntax = diagnostics(service, "items[");
    assert!(
        syntax.iter().any(|(code, ..)| code.starts_with('S')),
        "{syntax:?}"
    );
    assert!(
        diagnostics(service, "")
            .iter()
            .all(|(code, ..)| !code.starts_with('U'))
    );
    assert_eq!(jlens_service_free(service), 1);
    assert_eq!(jlens_schema_free(schema), 1);
}

#[test]
fn spans_count_utf16_code_units() {
    let schema = schema(&order());
    let service = handle(service(schema, None));
    // "é" is two bytes and one unit, "😀" four bytes and two units.
    assert_eq!(
        diagnostics(service, "\"é😀\" & items.nme"),
        [("W0201".to_owned(), 14, 17)]
    );
    assert_eq!(jlens_service_free(service), 1);
    assert_eq!(jlens_schema_free(schema), 1);
}

#[test]
fn a_service_outlives_the_schemas_it_was_made_from() {
    let document = schema(&order());
    let customer = schema(&json!({
        "type": "object",
        "properties": {"name": {"type": "string"}}
    }));
    let declarations = json!({"variables": {"customer": customer, "$limit": null}});
    let service = handle(service(document, Some(&declarations)));
    assert_eq!(jlens_schema_free(document), 1);
    assert_eq!(jlens_schema_free(customer), 1);
    assert_eq!(jlens_schema_free(customer), 0, "freed once");
    assert_eq!(codes(&diagnostics(service, "items.nme")), ["W0201"]);
    assert_eq!(codes(&diagnostics(service, "$customer.nme")), ["W0201"]);
    assert!(diagnostics(service, "$customer.name & $limit").is_empty());
    // With variables declared, another is not known.
    assert_eq!(codes(&diagnostics(service, "$other")), ["W0204"]);
    assert_eq!(jlens_service_free(service), 1);
    assert_eq!(jlens_service_free(service), 0, "freed once");
    assert_eq!(
        error(with_buffer(b"a", |buffer| jlens_service_diagnostics(
            service, buffer
        ))),
        ("U2002".to_owned(), Some("service".to_owned()))
    );
}

#[test]
fn a_declared_name_loses_one_dollar_at_most() {
    let customer = schema(&json!({
        "type": "object",
        "properties": {"name": {"type": "string"}}
    }));
    // `$$x` is the variable `$x`, written `$$x` in the expression: not `x`.
    let declarations = json!({
        "variables": {"x": customer, "$$x": null},
        "functions": [{"name": "$$f", "signature": "<n:n>"}]
    });
    let service = handle(service(0, Some(&declarations)));
    assert_eq!(jlens_schema_free(customer), 1);
    assert_eq!(codes(&diagnostics(service, "$x.nme")), ["W0201"]);
    assert!(diagnostics(service, "$$x.anything & $$f(1)").is_empty());
    assert_eq!(codes(&diagnostics(service, "$f(1)")), ["W0202"]);
    assert_eq!(codes(&diagnostics(service, "$$f(\"a\")")), ["W0205"]);
    assert_eq!(jlens_service_free(service), 1);
}

#[test]
fn declared_functions_are_known_with_their_signatures() {
    let declarations = json!({"functions": [
        {"name": "$discount", "signature": "<n:n>", "params": ["total"], "summary": "The discount."},
        {"name": "tax"}
    ]});
    let service = handle(service(0, Some(&declarations)));
    assert!(diagnostics(service, "$discount(1) + $tax(2, 3)").is_empty());
    assert_eq!(codes(&diagnostics(service, "$discount()")), ["W0203"]);
    assert_eq!(codes(&diagnostics(service, "$discount(\"a\")")), ["W0205"]);
    assert_eq!(codes(&diagnostics(service, "$rebate(1)")), ["W0202"]);
    // No schema: no field is unknown.
    assert!(diagnostics(service, "anything.at.all").is_empty());
    assert_eq!(jlens_service_free(service), 1);
}

#[test]
fn a_declared_functions_call_has_the_type_its_signature_declares() {
    let declarations = json!({
        "functions": [{"name": "valid", "signature": "<jj:b>"}, {"name": "tax"}],
        "resultType": "boolean"
    });
    let service = handle(service(0, Some(&declarations)));
    // As declared, never undefined; unknown without a result type.
    assert!(diagnostics(service, "$not($valid(code, ['1']))").is_empty());
    assert_eq!(
        result_type(service, "$valid(code, ['1'])"),
        json!({"types": ["boolean"], "undefined": null, "sequence": null, "check": "always"})
    );
    assert_eq!(result_type(service, "$tax(1)")["check"], "unknown");
    assert_eq!(jlens_service_free(service), 1);
}

#[test]
fn a_service_of_nothing_still_checks_the_syntax_and_the_functions() {
    let service = handle(service(0, None));
    assert!(diagnostics(service, "$sum(a.b)").is_empty());
    assert_eq!(codes(&diagnostics(service, "$nope()")), ["W0202"]);
    assert_eq!(jlens_service_free(service), 1);
}

#[test]
fn failures_use_the_codes_of_the_c_api() {
    let code = |reply| error(reply).0;

    // A schema.
    assert_eq!(
        code(with_buffer(b"{\"type\": ", |buffer| jlens_schema_new(
            buffer, 0
        ))),
        "U2001"
    );
    assert_eq!(
        code(with_buffer(&[0xff, 0xfe], |buffer| jlens_schema_new(
            buffer, 0
        ))),
        "U2001"
    );
    let refused = with_buffer(b"[1]", |buffer| jlens_schema_new(buffer, 0));
    assert_eq!(
        error(refused),
        ("U2005".to_owned(), Some("schema".to_owned()))
    );
    // A `$ref` that leads nowhere leaves its place unknown: the schema loads.
    let unresolved = schema(&json!({"$ref": "https://example.com/other.json"}));
    assert_eq!(jlens_schema_free(unresolved), 1);
    assert_eq!(error(reply(jlens_schema_new(0, 0))).0, "U2002");
    assert_eq!(jlens_schema_free(0), 0);

    // A service.
    let schema = schema(&order());
    assert_eq!(
        error(reply(jlens_service_new(schema ^ (1 << 40), 0))),
        ("U2002".to_owned(), Some("schema".to_owned()))
    );
    assert_eq!(
        error(reply(jlens_service_new(schema, schema ^ (1 << 40)))),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
    let new = |text: &[u8]| with_buffer(text, |buffer| jlens_service_new(schema, buffer));
    assert_eq!(code(new(b"{\"variables\": ")), "U2001");
    for declarations in [
        &b"[]"[..],
        b"{\"variable\": {}}",
        b"{\"variables\": []}",
        b"{\"variables\": {\"x\": \"1\"}}",
        b"{\"variables\": {\"x\": -1}}",
        b"{\"variables\": {\"x\": 1.5}}",
        b"{\"functions\": {}}",
        b"{\"functions\": [{\"name\": \"f\", \"arity\": 1}]}",
        b"{\"functions\": [{\"name\": 1}]}",
        b"{\"resultType\": \"text\"}",
        b"{\"resultType\": []}",
        b"{\"resultType\": [\"boolean\", 1]}",
        b"{\"resultTypes\": \"boolean\"}",
        b"{\"contextPath\": 1}",
        b"{\"contextPath\": \"items..price\"}",
        // Their names in 0.34.
        b"{\"result\": \"boolean\"}",
        b"{\"context\": \"items[]\"}",
    ] {
        assert_eq!(
            error(new(declarations)),
            ("U2005".to_owned(), Some("service".to_owned())),
            "{}",
            String::from_utf8_lossy(declarations)
        );
    }
    let stranger = json!({"variables": {"x": schema ^ (1 << 40)}});
    assert_eq!(
        error(service(schema, Some(&stranger))),
        ("U2002".to_owned(), Some("schema".to_owned()))
    );
    // Members that are null declare nothing.
    let nothing =
        json!({"variables": null, "functions": null, "resultType": null, "contextPath": null});
    let service = handle(service(schema, Some(&nothing)));

    // Diagnostics.
    assert_eq!(
        error(reply(jlens_service_diagnostics(service, 0))),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
    assert_eq!(
        code(with_buffer(&[b'a', 0xff], |buffer| {
            jlens_service_diagnostics(service, buffer)
        })),
        "U2003"
    );

    // The result's type.
    assert_eq!(
        error(reply(jlens_service_result_type(service, 0))),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
    assert_eq!(
        error(reply(jlens_service_result_type(service ^ (1 << 40), 0))),
        ("U2002".to_owned(), Some("service".to_owned()))
    );
    assert_eq!(
        code(with_buffer(&[b'a', 0xff], |buffer| {
            jlens_service_result_type(service, buffer)
        })),
        "U2003"
    );
    assert_eq!(jlens_service_free(service), 1);
    assert_eq!(jlens_schema_free(schema), 1);
}

fn compile(text: &str) -> u64 {
    handle(with_buffer(text.as_bytes(), |buffer| jlens_compile(buffer)))
}

fn json(reply: Reply) -> Value {
    match reply {
        Reply::Json(value) => value,
        other => panic!("not JSON: {other:?}"),
    }
}

fn changes(old: &Value, new: &Value) -> Reply {
    let old = buffers::insert(old.to_string().into_bytes());
    let result = with_buffer(new.to_string().as_bytes(), |new| {
        jlens_uses_changes(old, new)
    });
    assert_eq!(jlens_buffer_free(old), 1);
    result
}

/// The cases every package answers with the same JSON (roadmap 0.33 #7).
#[test]
fn uses_and_changes_are_those_of_the_shared_cases() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/uses/cases.json"
    );
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let make = |schema_of: &str, variables: &str| {
        let input = schema(&fixture[schema_of]);
        let mut schemas = vec![input];
        let mut declared = serde_json::Map::new();
        for (name, document) in fixture[variables].as_object().unwrap() {
            let value = if document.is_null() {
                Value::Null
            } else {
                schemas.push(schema(document));
                json!(schemas[schemas.len() - 1])
            };
            declared.insert(name.clone(), value);
        }
        let declarations = json!({"variables": declared, "functions": fixture["functions"]});
        let service = handle(service(input, Some(&declarations)));
        for schema in schemas {
            assert_eq!(jlens_schema_free(schema), 1);
        }
        service
    };
    let old = make("schema", "variables");
    let new = make("newSchema", "newVariables");
    for case in fixture["cases"].as_array().unwrap() {
        let text = case["expression"].as_str().unwrap();
        let expression = compile(text);
        let uses = json(reply(jlens_service_uses(old, expression)));
        assert_eq!(uses, case["uses"], "{text}");
        let after = json(reply(jlens_service_uses(new, expression)));
        assert_eq!(json(changes(&uses, &after)), case["changes"], "{text}");
        assert_eq!(json(changes(&uses, &uses)), json!({}), "{text}");
        assert_eq!(jlens_expression_free(expression), 1);
    }
    assert_eq!(jlens_service_free(old), 1);
    assert_eq!(jlens_service_free(new), 1);
}

/// The fields every package lists with the same JSON (roadmap 0.37 #9).
#[test]
fn fields_are_those_of_the_shared_case() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/fields/cases.json"
    );
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let input = schema(&fixture["schema"]);
    let listing = handle(service(input, None));
    assert_eq!(jlens_schema_free(input), 1);
    assert_eq!(
        json(reply(jlens_service_fields(listing))),
        fixture["fields"]
    );
    assert_eq!(jlens_service_free(listing), 1);
    assert_eq!(
        error(reply(jlens_service_fields(listing))),
        ("U2002".to_owned(), Some("service".to_owned()))
    );
    let alone = handle(service(0, None));
    assert_eq!(json(reply(jlens_service_fields(alone))), json!([]));
    assert_eq!(jlens_service_free(alone), 1);
}

#[test]
fn uses_and_changes_fail_with_the_codes_of_the_c_api() {
    let service = handle(service(0, None));
    let expression = compile("a.b");
    assert_eq!(
        json(reply(jlens_service_uses(service, expression))),
        json!({
            "input": {
                "$": {"unknown": true},
                "a": {"unknown": true},
                "a.b": {"unknown": true, "whole": true}
            },
            "bindings": {}
        })
    );
    assert_eq!(
        error(reply(jlens_service_uses(service ^ (1 << 40), expression))),
        ("U2002".to_owned(), Some("service".to_owned()))
    );
    assert_eq!(
        error(reply(jlens_service_uses(service, expression ^ (1 << 40)))),
        ("U2002".to_owned(), Some("expression".to_owned()))
    );
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(jlens_service_free(service), 1);

    let none = json!({"bindings": {}});
    assert_eq!(json(changes(&none, &json!({}))), json!({}));
    for (text, code, token) in [
        (&b"{\"bindings\": "[..], "U2001", None),
        (&[0xff, 0xfe][..], "U2001", None),
        (b"[]", "U2005", Some("uses")),
        (b"{\"inputs\": {}}", "U2005", Some("uses")),
        (b"{\"input\": {\"a\": []}}", "U2005", Some("uses")),
        (
            b"{\"bindings\": {\"x\": {\"a\": []}}}",
            "U2005",
            Some("uses"),
        ),
        (
            b"{\"input\": {\"a\": {\"types\": [\"text\"]}}}",
            "U2005",
            Some("uses"),
        ),
    ] {
        let other = buffers::insert(none.to_string().into_bytes());
        for first in [true, false] {
            let failed = with_buffer(text, |buffer| match first {
                true => jlens_uses_changes(buffer, other),
                false => jlens_uses_changes(other, buffer),
            });
            assert_eq!(
                error(failed),
                (code.to_owned(), token.map(str::to_owned)),
                "{}",
                String::from_utf8_lossy(text)
            );
        }
        assert_eq!(jlens_buffer_free(other), 1);
    }
    assert_eq!(
        error(reply(jlens_uses_changes(0, 0))),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
}

/// A schema made with its own URI and other documents, each in a buffer that is freed after.
fn schema_with(document: &Value, uri: Option<&str>, documents: &Value) -> Reply {
    let mut buffers_of = serde_json::Map::new();
    for (uri, document) in documents.as_object().unwrap() {
        let buffer = buffers::insert(document.to_string().into_bytes());
        buffers_of.insert(uri.clone(), json!(buffer));
    }
    let mut sources = json!({"documents": buffers_of});
    if let Some(uri) = uri {
        sources["uri"] = uri.into();
    }
    let text = buffers::insert(document.to_string().into_bytes());
    let made = with_buffer(sources.to_string().as_bytes(), |sources| {
        jlens_schema_new(text, sources)
    });
    assert_eq!(jlens_buffer_free(text), 1);
    for buffer in buffers_of.values() {
        assert_eq!(jlens_buffer_free(buffer.as_u64().unwrap()), 1);
    }
    made
}

/// The schema of two documents that every package loads (roadmap 0.33 #10).
#[test]
fn a_schema_takes_its_documents_and_reports_what_it_did_not_follow() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/uses/cases.json"
    );
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let fixture = &fixture["references"];
    let with = handle(schema_with(&fixture["schema"], None, &fixture["documents"]));
    let alone = schema(&fixture["schema"]);
    assert_eq!(json(reply(jlens_schema_report(with))), fixture["report"]);
    assert_eq!(
        json(reply(jlens_schema_report(alone))),
        fixture["reportAlone"]
    );
    let service_with = handle(service(with, None));
    let service_alone = handle(service(alone, None));
    for case in fixture["cases"].as_array().unwrap() {
        let text = case["expression"].as_str().unwrap();
        let expression = compile(text);
        let uses = json(reply(jlens_service_uses(service_with, expression)));
        assert_eq!(uses, case["uses"], "{text}");
        let before = json(reply(jlens_service_uses(service_alone, expression)));
        assert_eq!(json(changes(&before, &uses)), case["changes"], "{text}");
        assert_eq!(jlens_expression_free(expression), 1);
    }
    for service in [service_with, service_alone] {
        assert_eq!(jlens_service_free(service), 1);
    }

    // A schema that reads everything reports nothing, and its own URI is where its `$ref`s
    // start from.
    let whole = schema(&order());
    assert_eq!(json(reply(jlens_schema_report(whole))), json!({}));
    let located = handle(schema_with(
        &json!({"$ref": "common.json#/$defs/person"}),
        Some("https://example.com/schemas/order.json"),
        &fixture["documents"],
    ));
    let report = json(reply(jlens_schema_report(located)));
    assert_eq!(
        report["unresolved"][0]["place"],
        "https://example.com/schemas/common.json#/$defs/person/properties/address"
    );
    assert_eq!(report["unresolved"].as_array().map(Vec::len), Some(1));
    for schema in [with, alone, whole, located] {
        assert_eq!(jlens_schema_free(schema), 1);
    }
    assert_eq!(
        error(reply(jlens_schema_report(with))),
        ("U2002".to_owned(), Some("schema".to_owned()))
    );
}

/// The recursive schema that every package answers the same about (roadmap 0.33 #12).
#[test]
fn uses_of_a_recursive_schema_are_those_of_the_shared_cases() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/uses/cases.json"
    );
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let fixture = &fixture["recursive"];
    let make = |version: &str| {
        let schema = schema(&fixture[version]);
        let service = handle(service(schema, None));
        assert_eq!(jlens_schema_free(schema), 1);
        service
    };
    let (old, new) = (make("schema"), make("newSchema"));
    let cases = fixture["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let text = case["expression"].as_str().unwrap();
        let expression = compile(text);
        let uses = json(reply(jlens_service_uses(old, expression)));
        assert_eq!(uses, case["uses"], "{text}");
        let after = json(reply(jlens_service_uses(new, expression)));
        assert_eq!(json(changes(&uses, &after)), case["changes"], "{text}");
        assert_eq!(jlens_expression_free(expression), 1);
    }
    for service in [old, new] {
        assert_eq!(jlens_service_free(service), 1);
    }
}

#[test]
fn sources_fail_with_the_codes_of_the_c_api() {
    let text = buffers::insert(b"{}".to_vec());
    let new = |sources: &[u8]| with_buffer(sources, |sources| jlens_schema_new(text, sources));
    assert_eq!(error(new(b"{\"uri\": ")).0, "U2001");
    let freed = buffers::insert(Vec::new());
    assert_eq!(jlens_buffer_free(freed), 1);
    let not_json = buffers::insert(b"{\"type\"".to_vec());
    for sources in [
        json!([]),
        json!({"url": "a"}),
        json!({"uri": 1}),
        json!({"documents": []}),
        json!({"documents": {"a.json": {"type": "string"}}}),
        json!({"documents": {"a.json": "1"}}),
        json!({"documents": {"a.json": -1}}),
    ] {
        assert_eq!(
            error(new(sources.to_string().as_bytes())),
            ("U2005".to_owned(), Some("sources".to_owned())),
            "{sources}"
        );
    }
    assert_eq!(
        error(new(json!({"documents": {"a.json": freed}})
            .to_string()
            .as_bytes())),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
    assert_eq!(
        error(new(json!({"documents": {"a.json": not_json}})
            .to_string()
            .as_bytes()))
        .0,
        "U2001"
    );
    assert_eq!(
        error(reply(jlens_schema_new(text, freed))),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
    // A document's unknown handle is told before what the schema and the others hold (0.40 #63).
    for (first, second) in [(not_json, freed), (freed, not_json)] {
        let sources = json!({"documents": {"a.json": first, "b.json": second}}).to_string();
        for text in [text, not_json] {
            let failed = with_buffer(sources.as_bytes(), |sources| {
                jlens_schema_new(text, sources)
            });
            assert_eq!(
                error(failed),
                ("U2002".to_owned(), Some("buffer".to_owned()))
            );
        }
    }
    // Members that are null give nothing, and a document may be any JSON.
    let nothing = handle(new(b"{\"uri\": null, \"documents\": null}"));
    assert_eq!(jlens_schema_free(nothing), 1);
    let any = handle(new(json!({"documents": {"a.json": text}})
        .to_string()
        .as_bytes()));
    assert_eq!(jlens_schema_free(any), 1);
    assert_eq!(jlens_buffer_free(not_json), 1);
    assert_eq!(jlens_buffer_free(text), 1);
}

/// What the typing knows of the result of `text`.
fn result_type(service: u64, text: &str) -> Value {
    json(with_buffer(text.as_bytes(), |buffer| {
        jlens_service_result_type(service, buffer)
    }))
}

#[test]
fn the_result_type_and_the_context_are_those_of_the_shared_workspace() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/workspace/");
    let read = |path: &str| std::fs::read_to_string(format!("{dir}{path}")).unwrap();
    let schema = schema(&serde_json::from_str(&read("order.schema.json")).unwrap());
    // As `jlens.json` declares them for `conditions/` and `lines/`.
    let conditions = handle(service(schema, Some(&json!({"resultType": "boolean"}))));
    let lines = handle(service(
        schema,
        Some(&json!({"resultType": ["number"], "contextPath": "items[]"})),
    ));
    let codes_of = |service, path: &str| {
        let found = diagnostics(service, &read(path));
        codes(&found)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert!(codes_of(conditions, "conditions/large.jsonata").is_empty());
    assert_eq!(codes_of(conditions, "conditions/vip.jsonata"), ["W0214"]);
    assert!(codes_of(lines, "lines/subtotal.jsonata").is_empty());
    assert_eq!(codes_of(lines, "lines/label.jsonata"), ["W0212"]);
    assert_eq!(
        result_type(conditions, &read("conditions/vip.jsonata")),
        json!({
            "types": ["boolean"],
            "undefined": {"start": 10, "end": 18},
            "sequence": null,
            "check": "maybe"
        })
    );
    assert_eq!(
        result_type(lines, "unitPrice * quantity")["check"],
        "always"
    );
    // The spans count UTF-16 code units: "é" is one, "😀" two.
    let strings = handle(service(schema, Some(&json!({"resultType": "string"}))));
    assert_eq!(
        result_type(strings, "/* é😀 */ customer.name")["undefined"],
        json!({"start": 10, "end": 18})
    );
    assert_eq!(
        result_type(strings, "/* é */ items.code")["sequence"],
        json!({"start": 8, "end": 13})
    );
    // With no type expected, nothing is checked; with a syntax error, nothing is known.
    let plain = handle(service(schema, None));
    assert_eq!(
        result_type(plain, "customer"),
        json!({"types": ["object"], "undefined": {"start": 0, "end": 8}, "sequence": null})
    );
    assert_eq!(
        result_type(conditions, "a +"),
        json!({"types": null, "undefined": null, "sequence": null, "check": "unknown"})
    );
    for service in [conditions, lines, strings, plain] {
        assert_eq!(jlens_service_free(service), 1);
    }
    assert_eq!(jlens_schema_free(schema), 1);
}

/// Expressions with fields renamed, as every package gives them (roadmap 0.37 #13).
#[test]
fn renames_are_those_of_the_shared_cases() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/rename/cases.json"
    );
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let declarations = json!({"functions": [{"name": "describe"}]});
    let renaming = handle(service(0, Some(&declarations)));
    for case in fixture["cases"].as_array().unwrap() {
        let text = case["expression"].as_str().unwrap();
        let expression = compile(text);
        let table = case["renames"].to_string();
        let renamed = json(with_buffer(table.as_bytes(), |renames| {
            jlens_service_rename(renaming, expression, renames)
        }));
        assert_eq!(renamed, case["renamed"], "{text}");
        assert_eq!(jlens_expression_free(expression), 1);
    }
    assert_eq!(jlens_service_free(renaming), 1);
}

#[test]
fn renames_fail_with_the_codes_of_the_c_api() {
    let renaming = handle(service(0, None));
    let expression = compile("a.b");
    let rename = |table: &str| {
        with_buffer(table.as_bytes(), |renames| {
            jlens_service_rename(renaming, expression, renames)
        })
    };
    let renames = |message: &str| (message.to_owned(), Some("renames".to_owned()));
    assert_eq!(error(rename("{")).0, "U2001");
    assert_eq!(error(rename("[]")), renames("U2005"));
    assert_eq!(error(rename(r#"{"a.b": 1}"#)), renames("U2005"));
    assert_eq!(error(rename(r#"{"a.b": "c.b"}"#)), renames("U2005"));
    assert_eq!(json(rename(r#"{"a.b": "a.c"}"#))["text"], json!("a.c"));
    // Not the expression's handle: a buffer of another test may have the same.
    assert_eq!(
        error(reply(jlens_service_rename(renaming, expression, u64::MAX))),
        ("U2002".to_owned(), Some("buffer".to_owned()))
    );
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(
        error(with_buffer(b"{}", |renames| jlens_service_rename(
            renaming, expression, renames
        ))),
        ("U2002".to_owned(), Some("expression".to_owned()))
    );
    assert_eq!(jlens_service_free(renaming), 1);
}

/// The levels of the values a schema keeps that a test on a thread of `kib` takes: 64, the most
/// it keeps. The derived clone of a type that holds one takes 31 KiB of the stack for them in a
/// release build, and 160 in a debug one.
fn kept_levels(kib: usize) -> usize {
    match cfg!(debug_assertions) && kib < 256 {
        true => 16,
        false => 64,
    }
}

/// A schema written from samples nests two levels of JSON text for each level of their fields:
/// one of 63 nested objects was refused as nested too deep, and so was a document a `$ref`
/// leads to (0.41 #16).
#[test]
fn a_schema_as_deep_as_its_samples_is_read() {
    let sample = (0..80).fold(json!("x"), |inside, _| json!({ "a": inside }));
    let deep = jlens_schema::Schema::infer(&[sample]).to_json_schema();
    let last = "a.".repeat(62);
    let checked = |schema: u64, value: &str| {
        let service = handle(service(schema, None));
        assert!(diagnostics(service, &format!("{value}{last}a")).is_empty());
        let wrong = diagnostics(service, &format!("{value}{last}b"));
        assert_eq!(codes(&wrong), ["W0201"]);
        assert_eq!(jlens_service_free(service), 1);
        assert_eq!(jlens_schema_free(schema), 1);
    };
    checked(schema(&deep), "");
    let order = json!({"properties": {"deep": {"$ref": "deep.json"}}});
    let loaded = schema_with(&order, None, &json!({"deep.json": deep}));
    checked(handle(loaded), "deep.");
}

/// JSON text as deep as `serde_json` reads it, 127 levels, where each member of what the C API
/// reads as JSON text takes something else, and in the values a schema keeps, on the threads of
/// a host with small stacks: what is refused was dropped by recursion, and the text itself was
/// read by one that a debug build of 128 KiB had no room for (0.40 #57). The text of a schema
/// nests up to 1,000.
#[test]
fn deep_text_is_read_and_refused_on_a_small_stack() {
    fn run(kept: usize) {
        let text = |levels: usize, open: &str, close: &str| {
            format!("{}1{}", open.repeat(levels), close.repeat(levels))
        };
        for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
            let deep = |levels: usize| text(levels, open, close);
            let refused = |reply: Reply| {
                let (code, _) = error(reply);
                assert!(["U2001", "U2005"].contains(&code.as_str()), "{code}");
            };
            let empty = schema(&json!({}));
            let expression = handle(with_buffer(b"$", |buffer| jlens_compile(buffer)));
            let nothing = handle(service(0, None));
            for member in ["level", "limits", "other"] {
                let options = format!("{{\"{member}\": {}}}", deep(126));
                refused(with_buffer(options.as_bytes(), |audit| {
                    jlens_evaluate_audited(expression, 0, 0, 0, audit)
                }));
                let options = format!("{{\"limits\": {{\"maxItems\": {}}}}}", deep(125));
                refused(with_buffer(options.as_bytes(), |audit| {
                    jlens_evaluate_audited(expression, 0, 0, 0, audit)
                }));
            }
            for member in [
                "variables",
                "functions",
                "resultType",
                "contextPath",
                "other",
            ] {
                let given = format!("{{\"{member}\": {}}}", deep(126));
                refused(with_buffer(given.as_bytes(), |buffer| {
                    jlens_service_new(empty, buffer)
                }));
                let given = format!("{{\"variables\": {{\"v\": {}}}}}", deep(125));
                refused(with_buffer(given.as_bytes(), |buffer| {
                    jlens_service_new(empty, buffer)
                }));
            }
            for member in ["uri", "documents", "other"] {
                let given = format!("{{\"{member}\": {}}}", deep(126));
                refused(with_buffer(given.as_bytes(), |sources| {
                    let text = buffers::insert(b"{}".to_vec());
                    let reply = jlens_schema_new(text, sources);
                    assert_eq!(jlens_buffer_free(text), 1);
                    reply
                }));
            }
            // A new path that is not a string, and answers that are not in their form.
            let table = format!("{{\"a\": {}}}", deep(126));
            refused(with_buffer(table.as_bytes(), |table| {
                jlens_service_rename(nothing, expression, table)
            }));
            let answer = format!("{{\"input\": {{\"a\": {{\"enum\": [{}]}}}}}}", deep(120));
            refused(with_buffer(answer.as_bytes(), |old| {
                jlens_uses_changes(old, old)
            }));
            // The values a schema keeps nest at most 64 levels (`jlens-schema`'s `kept`), and the
            // text of a schema up to 1,000, in a keyword that is not read.
            for keyword in ["const", "x-acme"] {
                let document = format!("{{\"{keyword}\": {}}}", deep(999));
                refused(with_buffer(document.as_bytes(), |buffer| {
                    jlens_schema_new(buffer, 0)
                }));
                let document = format!("{{\"{keyword}\": {}}}", deep(kept));
                let kept = handle(with_buffer(document.as_bytes(), |buffer| {
                    jlens_schema_new(buffer, 0)
                }));
                let service = handle(service(kept, None));
                // Not read here, by the recursion of a debug build.
                let fields = buffers::take(jlens_service_fields(service)).unwrap();
                assert_eq!(fields[0], REPLY_JSON);
                assert_eq!(jlens_service_free(service), 1);
                assert_eq!(jlens_schema_free(kept), 1);
            }
            let document = format!("{{\"default\": {}}}", deep(999));
            let kept = with_buffer(document.as_bytes(), |buffer| jlens_schema_new(buffer, 0));
            assert_eq!(jlens_schema_free(handle(kept)), 1);
            for refused in [format!("{{\"default\": {}}}", deep(1_000)), document + "]"] {
                let reply = with_buffer(refused.as_bytes(), |buffer| jlens_schema_new(buffer, 0));
                assert_eq!(error(reply).0, "U2001");
            }
            assert_eq!(jlens_service_free(nothing), 1);
            assert_eq!(jlens_schema_free(empty), 1);
            assert_eq!(jlens_expression_free(expression), 1);
        }
    }
    for kib in [128, 256] {
        std::thread::Builder::new()
            .stack_size(kib << 10)
            .spawn(move || run(kept_levels(kib)))
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("failed on a stack of {kib} KiB"));
    }
}
