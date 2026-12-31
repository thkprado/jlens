//! Bindings and host functions, called as the host calls them (0.25 #7). The host's function
//! is a Rust `extern "C"` function here, which reads and writes its call's area through
//! `host::with_area`, as it cannot use an address without `unsafe` (0.40 #47).

use std::cell::Cell;

use jlens_capi::exports::*;
use jlens_capi::values::{ARRAY, Encoder, UNDEFINED};
use jlens_capi::{
    REPLY_ERROR, REPLY_HANDLE, REPLY_JSON, REPLY_UNDEFINED, REPLY_VALUES, buffers, host,
};
use serde_json::{Value, json};

mod values;

/// The functions of [`bindings`], by index; `function` runs them.
const FUNCTIONS: &str = r#"[
    {"name": "add", "arity": 2},
    {"name": "apply", "signature": "<fx?:x>"},
    {"name": "fail"},
    {"name": "pass", "arity": 1},
    {"name": "keep", "arity": 1},
    {"name": "args"},
    {"name": "nest", "arity": 1},
    {"name": "reach"},
    {"name": "long", "arity": 1},
    {"name": "lie", "arity": 1},
    {"name": "probe", "arity": 1},
    {"name": "hold", "arity": 1},
    {"name": "release"}
]"#;

/// The context the bindings are made with, which `function` checks.
const CONTEXT: u64 = 7;

thread_local! {
    /// The frame `$keep` was called in.
    static KEPT: Cell<u64> = const { Cell::new(0) };
    /// The bindings `$nest` evaluates with, the frame it was called in, the failure `$reach`
    /// got from its function, and the code of the error its evaluation failed with.
    static NESTED: Cell<(u64, u64, u64)> = const { Cell::new((0, 0, 0)) };
    static INNER: std::cell::RefCell<Value> = const { std::cell::RefCell::new(Value::Null) };
    /// The failure of the first function that failed in `$hold`, since the last `$release`.
    static HELD: Cell<Option<u64>> = const { Cell::new(None) };
}

extern "C" fn function(
    context: u64,
    index: u32,
    frame: u64,
    area: usize,
    room: usize,
    arguments: usize,
) -> u64 {
    assert_eq!(context, CONTEXT);
    assert!(
        area != 0 && arguments <= room,
        "the arguments are in the area"
    );
    let args = host::with_area(frame, |area| {
        assert_eq!(area.len(), room);
        values::decode(&area[..arguments])
    })
    .expect("the call's area");
    let args = args.as_array().expect("an array").clone();
    let reply = match index {
        // $add($a, $b)
        0 => values(&json!(
            args[0].as_f64().unwrap() + args[1].as_f64().unwrap()
        )),
        // $apply($f, $x): $f($x), or $f() without $x
        1 => apply(frame, args.get(1)),
        // $fail(): an exception, kept by the host as number 3
        2 => error(json!({"code": "Boom", "message": "The rate service is down", "exception": 3})),
        // $pass($f): $f(), its error let through
        3 => apply(frame, None),
        // $keep($f): $f(), its frame kept to call after it returned
        4 => {
            KEPT.set(frame);
            apply(frame, None)
        }
        // $args(...): the arguments as they came, markers included
        5 => values(&Value::Array(args)),
        // $nest($f): evaluates `$reach()`, which calls $f, and lets the failure through
        6 => {
            let (bindings, _, _) = NESTED.get();
            NESTED.set((bindings, frame, 0));
            let inner = failed("'é' & $reach()", bindings);
            INNER.set(inner["code"].clone());
            error(json!({"code": inner["code"], "failure": NESTED.get().2}))
        }
        // $reach(): calls the function of $nest, and lets its failure through
        7 => {
            let (bindings, outer, _) = NESTED.get();
            let reply = called(outer, jlens_call(outer, 0, 0));
            let envelope: Value = serde_json::from_slice(&reply[1..]).unwrap();
            let failure = envelope["failure"].as_u64().unwrap();
            NESTED.set((bindings, outer, failure));
            error(json!({"code": "Inner", "failure": failure}))
        }
        // $long($n): a text of $n characters
        8 => values(&json!("x".repeat(args[0].as_f64().unwrap() as usize))),
        // $lie($n): says its reply has $n bytes, and writes none
        9 => return args[0].as_f64().unwrap() as u64,
        // $hold($f): $f(), its error caught, the first one's failure kept
        11 => {
            let reply = called(frame, jlens_call(frame, 0, 0));
            let envelope: Value = serde_json::from_slice(&reply[1..]).unwrap();
            HELD.set(HELD.get().or(envelope["failure"].as_u64()));
            vec![REPLY_UNDEFINED]
        }
        // $release(): fails with the failure held, or as the exception that has its number
        12 => error(json!({
            "failure": HELD.take(),
            "code": "Held",
            "message": "one held",
            "exception": 5
        })),
        // $probe($f): what the exports answer that are given what they should not be
        _ => {
            // An area of a call that is not there, and one that cannot be made.
            let no_frame = jlens_area(frame ^ (1 << 40), 16);
            let no_room = jlens_area(frame, usize::MAX);
            // Arguments said longer than the area that holds them.
            let past = called(frame, jlens_call(frame, 0, room as u64 + 1));
            let past: Value = serde_json::from_slice(&past[1..]).unwrap();
            values(&json!([no_frame, no_room, past["code"], past["token"]]))
        }
    };
    write(frame, &reply)
}

/// Writes `bytes` at the start of the area of call `frame`, made larger first when they do not
/// fit, and returns their length.
fn write(frame: u64, bytes: &[u8]) -> u64 {
    let room = host::with_area(frame, |area| area.len()).expect("the call's area");
    if room < bytes.len() {
        assert_ne!(jlens_area(frame, bytes.len()), 0);
    }
    host::with_area(frame, |area| area[..bytes.len()].copy_from_slice(bytes))
        .expect("the call's area");
    bytes.len() as u64
}

/// The reply of a `jlens_call` of call `frame`, which returned `replied`: at the start of the
/// call's area, or in a buffer of its own.
fn called(frame: u64, replied: u64) -> Vec<u8> {
    match replied as u32 {
        0 => host::with_area(frame, |area| area[..(replied >> 32) as usize].to_vec())
            .expect("the call's area"),
        _ => buffers::take(replied).expect("a reply"),
    }
}

/// Calls argument 0 of call `frame`, with `argument` when it is given, and replies with what
/// the call replied, or with the failure it gave.
fn apply(frame: u64, argument: Option<&Value>) -> Vec<u8> {
    let mut encoder = Encoder::new(vec![ARRAY]);
    match argument {
        Some(Value::Object(marker)) if marker.contains_key("undefined") => {
            encoder.count(1);
            encoder.out.push(UNDEFINED);
        }
        Some(value) => {
            encoder.count(1);
            encoder.json(value);
        }
        None => encoder.count(0),
    }
    let arguments = write(frame, &encoder.out);
    let reply = called(frame, jlens_call(frame, 0, arguments));
    match reply[0] {
        REPLY_ERROR => {
            let envelope: Value = serde_json::from_slice(&reply[1..]).unwrap();
            error(json!({"failure": envelope["failure"]}))
        }
        _ => reply,
    }
}

fn values(value: &Value) -> Vec<u8> {
    let mut encoder = Encoder::new(vec![REPLY_VALUES]);
    encoder.json(value);
    encoder.out
}

fn error(envelope: Value) -> Vec<u8> {
    let mut reply = vec![REPLY_ERROR];
    reply.extend_from_slice(envelope.to_string().as_bytes());
    reply
}

#[derive(Debug, PartialEq)]
enum Reply {
    Undefined,
    Json(Value),
    Error(Value),
    Handle(u64),
}

fn reply(handle: u64) -> Reply {
    let bytes = buffers::take(handle).expect("a reply");
    match bytes[0] {
        REPLY_UNDEFINED => Reply::Undefined,
        REPLY_JSON => Reply::Json(serde_json::from_slice(&bytes[1..]).unwrap()),
        REPLY_ERROR => Reply::Error(serde_json::from_slice(&bytes[1..]).unwrap()),
        REPLY_HANDLE => Reply::Handle(u64::from_le_bytes(bytes[1..].try_into().unwrap())),
        status => panic!("unexpected status {status}"),
    }
}

fn buffer(bytes: &[u8]) -> u64 {
    buffers::insert(bytes.to_vec())
}

/// Makes bindings: a reply with their handle, or the error.
fn make(functions: Option<&str>, variables: Option<&Value>) -> Reply {
    let functions = functions.map_or(0, |text| buffer(text.as_bytes()));
    let variables = variables.map_or(0, |value| {
        let mut encoder = Encoder::new(Vec::new());
        encoder.json(value);
        buffers::insert(encoder.out)
    });
    let made = reply(jlens_bindings_new(
        functions,
        variables,
        Some(function),
        CONTEXT,
    ));
    for buffer in [functions, variables] {
        if buffer != 0 {
            assert_eq!(jlens_buffer_free(buffer), 1);
        }
    }
    made
}

fn bindings() -> u64 {
    match make(
        Some(FUNCTIONS),
        Some(&json!({"rate": 0.5, "add": "replaced"})),
    ) {
        Reply::Handle(handle) => handle,
        other => panic!("not bindings: {other:?}"),
    }
}

fn evaluate(source: &str, bindings: u64, options: u64) -> Reply {
    let text = buffer(source.as_bytes());
    let expression = match reply(jlens_compile(text)) {
        Reply::Handle(handle) => handle,
        other => panic!("{source}: {other:?}"),
    };
    assert_eq!(jlens_buffer_free(text), 1);
    let result = reply(jlens_evaluate(expression, 0, 0, bindings, options, 0, 0));
    assert_eq!(jlens_expression_free(expression), 1);
    result
}

fn ok(source: &str, bindings: u64) -> Value {
    match evaluate(source, bindings, 0) {
        Reply::Json(value) => value,
        other => panic!("{source}: {other:?}"),
    }
}

fn failed(source: &str, bindings: u64) -> Value {
    match evaluate(source, bindings, 0) {
        Reply::Error(error) => error,
        other => panic!("{source}: {other:?}"),
    }
}

#[test]
fn bindings_hold_variables_and_host_functions() {
    let bindings = bindings();
    assert_eq!(ok("$add(1, $rate)", bindings), json!(1.5));
    // The function was bound after the variable of the same name, and replaced it.
    assert_eq!(ok("$type($add)", bindings), json!("function"));
    // The arity decides what `$map` passes: the index, to a function of two parameters.
    assert_eq!(ok("$map([1, 2], $add)", bindings), json!([1, 3]));
    assert_eq!(ok("$add(?, 1)(41)", bindings), json!(42));
    assert_eq!(
        ok(
            "$args(1, 'a', missing, {'k': [1]}, function($x, $y) { 0 }, $sum)",
            bindings
        ),
        json!([1, "a", {"undefined": true}, {"k": [1]}, {"function": 2}, {"function": 1}])
    );
    assert_eq!(evaluate("$args()[0]", bindings, 0), Reply::Undefined);
    let variables_only = match make(None, Some(&json!({"x": {"y": [1, 2]}}))) {
        Reply::Handle(handle) => handle,
        other => panic!("{other:?}"),
    };
    assert_eq!(ok("$x.y", variables_only), json!([1, 2]));
    assert_eq!(jlens_bindings_free(variables_only), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
    assert_eq!(jlens_bindings_free(bindings), 0);
    let freed = failed("$rate", bindings);
    assert_eq!(
        (&freed["code"], &freed["token"]),
        (&json!("U2002"), &json!("bindings"))
    );
}

/// A document bound to a variable takes the place of a variable or a host function of the
/// same name, for that evaluation: the bindings stay as they are (roadmap 0.35 #7).
#[test]
fn a_document_takes_the_place_of_a_binding_of_its_name() {
    let bindings = bindings();
    let text = buffer(br#"{"x": 3}"#);
    let document = match reply(jlens_document_new(text, 0, 0)) {
        Reply::Handle(handle) => handle,
        other => panic!("{other:?}"),
    };
    assert_eq!(jlens_buffer_free(text), 1);
    let with = |source: &str, names: &[&str]| {
        let mut list = (names.len() as u32).to_le_bytes().to_vec();
        for name in names {
            list.extend_from_slice(&document.to_le_bytes());
            list.extend_from_slice(&(name.len() as u32).to_le_bytes());
            list.extend_from_slice(name.as_bytes());
        }
        let list = buffer(&list);
        let text = buffer(source.as_bytes());
        let expression = match reply(jlens_compile(text)) {
            Reply::Handle(handle) => handle,
            other => panic!("{source}: {other:?}"),
        };
        let result = reply(jlens_evaluate_document_with(
            expression, 0, list, bindings, 0, 0, 0,
        ));
        for buffer in [list, text] {
            assert_eq!(jlens_buffer_free(buffer), 1);
        }
        assert_eq!(jlens_expression_free(expression), 1);
        result
    };
    // Beside the bindings, whose host functions run as in any evaluation.
    assert_eq!(
        with("$add($doc.x, $rate)", &["doc"]),
        Reply::Json(json!(3.5))
    );
    // In place of a variable, and of a host function.
    assert_eq!(with("$add($rate.x, 1)", &["rate"]), Reply::Json(json!(4)));
    assert_eq!(with("$add.x + $rate", &["add"]), Reply::Json(json!(3.5)));
    let Reply::Error(error) = with("$add(1, 2)", &["add"]) else {
        panic!("a document is not a function")
    };
    assert_eq!(error["code"], "T1006");
    // The bindings are as they were.
    assert_eq!(with("$add($rate, 1)", &[]), Reply::Json(json!(1.5)));
    assert_eq!(ok("$add($rate, 1)", bindings), json!(1.5));
    assert_eq!(jlens_document_free(document), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
}

/// A host function receives its arguments and nothing else, so with the bindings a call to
/// one reads them alone (roadmap 0.33 #11).
#[test]
fn reads_with_bindings_take_a_host_function_as_reading_its_arguments() {
    let bindings = bindings();
    let text = buffer(b"$add(price, $rate) + $unknown(1).x");
    let unknown = buffer(b"$unknown(1)");
    let compile = |text: u64| match reply(jlens_compile(text)) {
        Reply::Handle(handle) => handle,
        other => panic!("{other:?}"),
    };
    let (expression, other) = (compile(text), compile(unknown));
    for buffer in [text, unknown] {
        assert_eq!(jlens_buffer_free(buffer), 1);
    }
    let reads = |expression: u64, bindings: u64| match reply(jlens_reads(expression, bindings)) {
        Reply::Json(value) => value,
        other => panic!("{other:?}"),
    };
    let narrow = buffer(b"$add(price, 1)");
    let added = compile(narrow);
    assert_eq!(jlens_buffer_free(narrow), 1);
    assert_eq!(reads(added, 0)["input"], json!(true));
    assert_eq!(reads(added, bindings)["input"], json!({"price": true}));
    // A function the bindings do not hold still reads its context.
    assert_eq!(reads(expression, bindings)["input"], json!(true));
    assert_eq!(reads(other, bindings), reads(other, 0));
    let freed = reply(jlens_reads(added, bindings ^ (1 << 40)));
    let Reply::Error(error) = freed else {
        panic!("{freed:?}")
    };
    assert_eq!(
        (&error["code"], &error["token"]),
        (&json!("U2002"), &json!("bindings"))
    );
    for expression in [expression, other, added] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
    assert_eq!(jlens_bindings_free(bindings), 1);
}

/// An evaluation of JSON text with host functions parses the fields their arguments read
/// (roadmap 0.33 #12): a number too large for a float is not JSON where it is read, and passes
/// where it is skipped.
#[test]
fn json_text_is_cut_by_what_the_bindings_host_functions_read() {
    let bindings = bindings();
    let variables_only = match make(None, Some(&json!({"rate": 2}))) {
        Reply::Handle(handle) => handle,
        other => panic!("{other:?}"),
    };
    let input = buffer(br#"{"price": 2, "items": [{"n": 1, "big": 1e999}], "big": 1e999}"#);
    let run = |source: &str, bindings: u64| {
        let text = buffer(source.as_bytes());
        let Reply::Handle(expression) = reply(jlens_compile(text)) else {
            panic!("{source}")
        };
        assert_eq!(jlens_buffer_free(text), 1);
        // Twice: the second evaluation finds the reads the first worked out.
        let replies = [0, 1].map(|_| {
            reply(jlens_evaluate(
                expression,
                input,
                jlens_buffer_len(input),
                bindings,
                0,
                0,
                0,
            ))
        });
        assert_eq!(replies[0], replies[1], "{source}");
        assert_eq!(jlens_expression_free(expression), 1);
        let [first, _] = replies;
        first
    };
    let not_json = |reply: Reply| match reply {
        Reply::Error(error) => assert_eq!(error["code"], json!("U2001"), "{error}"),
        other => panic!("{other:?}"),
    };
    assert_eq!(run("$add(price, 1)", bindings), Reply::Json(json!(3)));
    assert_eq!(
        run("$sum(items.$add(n, 1))", bindings),
        Reply::Json(json!(2))
    );
    assert_eq!(
        run("$args(price, items.n)", bindings),
        Reply::Json(json!([2, 1]))
    );
    // An argument that reads the field, and a function that receives the context value.
    not_json(run("$add(big, 1)", bindings));
    not_json(run("$args($)", bindings));
    // A function the bindings do not hold reads its context whole, as do bindings without
    // host functions and no bindings.
    not_json(run("$unknown(price)", bindings));
    not_json(run("$add(price, 1)", variables_only));
    not_json(run("$add(price, 1)", 0));
    assert_eq!(run("price * $rate", variables_only), Reply::Json(json!(4)));
    // Any other name is a value, wherever the expression puts it (0.41 #3).
    let put = "($by := {'id': function($n) { $n }, 'rate': $rate}; ($by.id)(price))";
    for bindings in [0, variables_only, bindings] {
        assert_eq!(run(put, bindings), Reply::Json(json!(2)));
    }

    // An expression keeps its reads by the functions of the bindings, not by the bindings:
    // others with the same functions find them, and others with other functions do not.
    let source = buffer(b"$add(price, 1) + $count($args(items.n))");
    let Reply::Handle(expression) = reply(jlens_compile(source)) else {
        panic!("compiles")
    };
    assert_eq!(jlens_buffer_free(source), 1);
    let with = |functions: &str| match make(Some(functions), None) {
        Reply::Handle(handle) => handle,
        other => panic!("{other:?}"),
    };
    let same = with(FUNCTIONS);
    // Without `$args`.
    let fewer = with(&FUNCTIONS.replace(r#"{"name": "args"},"#, ""));
    // More sets of functions than an expression keeps reads for.
    let others: Vec<u64> = (0..6)
        .map(|n| {
            let list = FUNCTIONS.trim_end().strip_suffix(']').unwrap();
            with(&format!(r#"{list}, {{"name": "f{n}"}}]"#))
        })
        .collect();
    let evaluate = |bindings: u64| {
        reply(jlens_evaluate(
            expression,
            input,
            jlens_buffer_len(input),
            bindings,
            0,
            0,
            0,
        ))
    };
    for _ in 0..2 {
        not_json(evaluate(fewer));
        for &known in others.iter().chain([&bindings, &same]) {
            assert_eq!(evaluate(known), Reply::Json(json!(4)));
        }
    }
    assert_eq!(jlens_expression_free(expression), 1);
    for handle in others.into_iter().chain([same, fewer]) {
        assert_eq!(jlens_bindings_free(handle), 1);
    }
    for handle in [bindings, variables_only] {
        assert_eq!(jlens_bindings_free(handle), 1);
    }
    assert_eq!(jlens_buffer_free(input), 1);
}

/// A host function named after a built-in shadows it, which the analysis does not follow: the
/// JSON text is then parsed whole (0.38 #8; `$count(a)` gave undefined).
#[test]
fn json_text_is_not_cut_by_a_built_in_a_host_function_hides() {
    // `$count` is the sixth function, `$args`.
    let functions = r#"[{"name": "f0"}, {"name": "f1"}, {"name": "f2"}, {"name": "f3"},
        {"name": "f4"}, {"name": "count"}]"#;
    let Reply::Handle(bindings) = make(Some(functions), None) else {
        panic!("bindings")
    };
    let input = buffer(br#"{"a": {"b": 42}}"#);
    let text = buffer(b"$count(a).b");
    let Reply::Handle(expression) = reply(jlens_compile(text)) else {
        panic!("compiles")
    };
    for _ in 0..2 {
        let result = reply(jlens_evaluate(
            expression,
            input,
            jlens_buffer_len(input),
            bindings,
            0,
            0,
            0,
        ));
        assert_eq!(result, Reply::Json(json!(42)));
    }
    assert_eq!(jlens_expression_free(expression), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
    for buffer in [input, text] {
        assert_eq!(jlens_buffer_free(buffer), 1);
    }
}

#[test]
fn host_functions_call_the_functions_they_receive() {
    let bindings = bindings();
    assert_eq!(
        ok("$apply(function($x) { $x * 2 }, 21)", bindings),
        json!(42)
    );
    assert_eq!(ok("$apply($uppercase, 'a')", bindings), json!("A"));
    assert_eq!(ok("$apply($substring(?, 1), 'abc')", bindings), json!("bc"));
    assert_eq!(
        ok("($n := 5; $apply(function() { $n + 1 }))", bindings),
        json!(6)
    );
    // Called with no argument, a function gets the context `null`.
    assert_eq!(ok("$pass($string)", bindings), json!("null"));
    assert_eq!(ok("$apply($add(?, 1), 2)", bindings), json!(3));
    // Undefined goes through as undefined.
    assert_eq!(
        ok("$apply(function($x) { $exists($x) }, missing)", bindings),
        json!(false)
    );
    // The signature is checked, as for a built-in function.
    let typed = failed("$apply(1)", bindings);
    assert_eq!(
        (&typed["code"], &typed["token"]),
        (&json!("T0410"), &json!("apply"))
    );
    // A recursion through a host function ends with D1011.
    let shallow = {
        let text = buffer(br#"{"maxDepth": 50}"#);
        let made = reply(jlens_options_new(text));
        assert_eq!(jlens_buffer_free(text), 1);
        match made {
            Reply::Handle(handle) => handle,
            other => panic!("{other:?}"),
        }
    };
    let deep = evaluate(
        "($f := function($n) { $apply($f, $n + 1) }; $f(0))",
        bindings,
        shallow,
    );
    assert!(matches!(deep, Reply::Error(e) if e["code"] == "D1011"));
    assert_eq!(jlens_options_free(shallow), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
}

/// A call of a host function, and a call of a function it received, take no lock of a table of
/// handles: before, the arguments and the reply were buffers by handle, seven locks of their
/// table a call, which every thread shares (0.40 #47).
#[test]
fn a_host_function_s_call_takes_no_lock_that_threads_share() {
    let bindings = bindings();
    let scratch = jlens_buffer_new(256);
    let compile = |source: &str| {
        let text = buffer(source.as_bytes());
        let Reply::Handle(expression) = reply(jlens_compile(text)) else {
            panic!("{source}")
        };
        assert_eq!(jlens_buffer_free(text), 1);
        expression
    };
    let calls = compile("$sum([1..50].$add($, 1))");
    let through = compile("$sum([1..50].$apply(function($x) { $add($x, 1) }, $))");
    // Past what the area holds at first, both ways, and past what a thread keeps of it.
    let large = compile("$length($apply($long, 100000)) + $length($args($long(5000))[0])");
    let run = |expression: u64| {
        let before = jlens_capi::handles::locks();
        let replied = jlens_evaluate(expression, 0, 0, bindings, 0, 0, scratch);
        assert_eq!(replied as u32, 0, "a length, not a handle");
        let text = buffers::with_cached(scratch, |bytes| {
            String::from_utf8(bytes[1..(replied >> 32) as usize].to_vec()).unwrap()
        });
        (jlens_capi::handles::locks() - before, text.unwrap())
    };
    for (expression, result) in [(calls, "1325"), (through, "1325"), (large, "105000")] {
        assert_eq!(
            run(expression).1,
            result,
            "found, with the locks that takes"
        );
        assert_eq!(run(expression), (0, result.to_owned()));
    }
    for expression in [calls, through, large] {
        assert_eq!(jlens_expression_free(expression), 1);
    }
    assert_eq!(jlens_buffer_free(scratch), 1);
    assert_eq!(jlens_bindings_free(bindings), 1);
}

#[test]
fn a_reply_or_arguments_past_the_call_s_area_fail_cleanly() {
    let bindings = bindings();
    // A length past the area, of any size, and none.
    for said in ["5000", "1e15", "18446744073709551615"] {
        let error = failed(&format!("$lie({said})"), bindings);
        assert_eq!(
            (&error["code"], &error["token"]),
            (&json!("U2005"), &json!("reply")),
            "{said}"
        );
    }
    let none = failed("$lie(0)", bindings);
    assert_eq!(
        (&none["code"], &none["token"]),
        (&json!("U2005"), &json!("reply"))
    );
    // Within the area, the bytes there are read as the reply: the arguments, here, an array.
    let stale = failed("$lie(3)", bindings);
    assert_eq!(stale["code"], json!("U2005"));
    assert_eq!(
        ok("$probe(function() { 1 })", bindings),
        json!([0, 0, "U2005", "values"])
    );
    // The calls after it find their areas as before.
    assert_eq!(ok("$add(1, 2)", bindings), json!(3));
    assert_eq!(jlens_bindings_free(bindings), 1);
}

#[test]
fn errors_of_host_functions_keep_their_exception_and_position() {
    let bindings = bindings();
    let error = failed("1 + $fail()", bindings);
    assert_eq!(
        (&error["code"], &error["message"], &error["hostException"]),
        (
            &json!("Boom"),
            &json!("The rate service is down"),
            &json!(3)
        )
    );
    assert_eq!(
        (&error["position"], &error["token"]),
        (&json!(10), &json!("fail"))
    );
    // An error of a function a host function called, let through, is that error, with its
    // position inside the lambda.
    let through = failed("$pass(function() { 1 + 'a' })", bindings);
    assert_eq!(
        (&through["code"], &through["position"]),
        (&json!("T2002"), &json!(22))
    );
    assert_eq!(through.get("hostException"), None);
    let nested = failed("$pass(function() { $fail() })", bindings);
    assert_eq!(
        (&nested["code"], &nested["hostException"]),
        (&json!("Boom"), &json!(3))
    );
    assert_eq!(nested["position"], json!(24));
    // `$eval` wraps it, as any error.
    assert_eq!(failed("$eval('$fail()')", bindings)["code"], json!("D3121"));
    assert_eq!(jlens_bindings_free(bindings), 1);
}

/// A failure that a host function caught and a later one lets through, after its call returned
/// and among others, is its error, with its place; the last eight are kept, and one before them
/// is an exception of the host function's own (0.41 #15). The number of the exception that the
/// host keeps comes back with either.
#[test]
fn a_failure_held_for_later_is_one_of_the_last() {
    let bindings = bindings();
    let hold = "$hold(function() { $error('first') })";
    let others = |n: usize| "$hold(function() { $error('other') }); ".repeat(n);
    let source = |n: usize| format!("({hold}; {}$release())", others(n));
    for (between, code, message) in [(0, "D3137", "first"), (7, "D3137", "first")] {
        let error = failed(&source(between), bindings);
        assert_eq!(
            (&error["code"], &error["message"]),
            (&json!(code), &json!(message))
        );
        // After `$error(`, where it was raised.
        assert_eq!(error["position"], json!(26), "{between}");
        assert_eq!(error["token"], json!("error"));
        assert_eq!(error["hostException"], json!(5));
    }
    let error = failed(&source(8), bindings);
    assert_eq!(
        (&error["code"], &error["message"]),
        (&json!("Held"), &json!("one held"))
    );
    assert_eq!(error["token"], json!("release"));
    assert_eq!(error["hostException"], json!(5));
    // A later evaluation has none of them.
    assert_eq!(ok(&format!("({hold}; 1)"), bindings), json!(1));
    assert_eq!(failed("$release()", bindings)["code"], json!("Held"));
    assert_eq!(jlens_bindings_free(bindings), 1);
}

#[test]
fn a_failure_is_taken_only_by_the_evaluation_it_belongs_to() {
    // Roadmap 0.39 #26: a nested evaluation took the outer one's failure, and converted its
    // byte offsets in its own source.
    let bindings = bindings();
    NESTED.set((bindings, 0, 0));
    let direct = failed("'€€' & $pass(function() { 1 + 'a' })", bindings);
    let nested = failed("'€€' & $nest(function() { 1 + 'a' })", bindings);
    assert_eq!(
        INNER.take(),
        json!("Inner"),
        "the nested evaluation's own error"
    );
    assert_eq!(direct["code"], json!("T2002"));
    for key in ["code", "position", "start", "end"] {
        assert_eq!(nested[key], direct[key], "{key}");
    }
    assert_eq!(jlens_bindings_free(bindings), 1);
}

#[test]
fn a_function_called_after_its_host_function_returned_fails_with_u1005() {
    let bindings = bindings();
    assert_eq!(ok("$keep(function() { 1 })", bindings), json!(1));
    let kept = KEPT.get();
    assert_ne!(kept, 0);
    let late = reply(jlens_call(kept, 0, 0));
    assert!(matches!(late, Reply::Error(e) if e["code"] == "U1005"));
    // From another thread, the frame is not there either.
    let other = std::thread::spawn(move || buffers::take(jlens_call(kept, 0, 0)).unwrap());
    assert_eq!(other.join().unwrap()[0], REPLY_ERROR);
    assert_eq!(jlens_bindings_free(bindings), 1);
}

#[test]
fn bindings_not_in_their_form_fail_cleanly() {
    let code = |made: Reply| match made {
        Reply::Error(error) => (error["code"].clone(), error["token"].clone()),
        other => panic!("{other:?}"),
    };
    let bad_signature = make(Some(r#"[{"name": "f", "signature": "<n<s>:n>"}]"#), None);
    assert!(code(bad_signature).0.as_str().unwrap().starts_with("S04"));
    let not_json = make(Some("[{"), None);
    assert_eq!(code(not_json), (json!("U2005"), json!("functions")));
    let unknown_field = make(Some(r#"[{"name": "f", "arty": 1}]"#), None);
    assert_eq!(code(unknown_field), (json!("U2005"), json!("functions")));
    // The members in their order, taken for an object's (0.40 #63).
    let array = make(Some(r#"[["f", 1, null]]"#), None);
    assert_eq!(code(array), (json!("U2005"), json!("functions")));
    let not_an_object = make(None, Some(&json!([1])));
    assert_eq!(code(not_an_object), (json!("U2005"), json!("variables")));
    let garbage = buffer(&[OBJECT_TAG, 9]);
    let cut = reply(jlens_bindings_new(0, garbage, None, 0));
    assert_eq!(code(cut), (json!("U2005"), json!("values")));
    assert_eq!(jlens_buffer_free(garbage), 1);
    let functions = buffer(br#"[{"name": "f"}]"#);
    let no_function = reply(jlens_bindings_new(functions, 0, None, 0));
    assert_eq!(code(no_function), (json!("U2005"), json!("functions")));
    assert_eq!(jlens_buffer_free(functions), 1);
    let unknown = reply(jlens_bindings_new(u64::MAX, 0, Some(function), 0));
    assert_eq!(code(unknown), (json!("U2002"), json!("buffer")));
    // A variable nested too deep to keep; the object around the variables is no level of theirs,
    // so one of 1,000 levels is kept, as an input of 1,000 levels is (0.39 #47).
    for (levels, kept) in [(1_000, true), (1_001, false)] {
        let mut object = vec![OBJECT_TAG, 1, 0, 0, 0];
        for _ in 0..levels {
            object.extend_from_slice(&[ARRAY, 1, 0, 0, 0]);
        }
        object.push(0);
        object.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0, 0, b'x']);
        let variables = buffer(&object);
        match (reply(jlens_bindings_new(0, variables, None, 0)), kept) {
            (Reply::Handle(bindings), true) => assert_eq!(jlens_bindings_free(bindings), 1),
            (made, false) => assert_eq!(code(made).0, json!("U1001"), "{levels} levels"),
            (made, true) => panic!("{levels} levels: {made:?}"),
        }
        assert_eq!(jlens_buffer_free(variables), 1);
    }
}

const OBJECT_TAG: u8 = jlens_capi::values::OBJECT;

#[test]
fn bindings_serve_every_thread() {
    let bindings = bindings();
    let threads: Vec<_> = (0..4)
        .map(|n| std::thread::spawn(move || ok(&format!("$apply($add(?, {n}), 1)"), bindings)))
        .collect();
    let results: Vec<Value> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(results, [json!(1), json!(2), json!(3), json!(4)]);
    assert_eq!(jlens_bindings_free(bindings), 1);
}
