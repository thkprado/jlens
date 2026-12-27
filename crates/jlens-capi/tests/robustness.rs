//! Property tests over the exports: random sequences of calls, with handles that are live,
//! freed, freed twice or never made, and bytes that are not UTF-8 or not JSON. Every call
//! returns an error or a result, never a panic (which the exports would turn into `U2004`).

use jlens_capi::exports::*;
use jlens_capi::{REPLY_ERROR, REPLY_HANDLE, REPLY_JSON, REPLY_UNDEFINED, REPLY_VALUES, buffers};
use proptest::prelude::*;
use serde_json::Value;

mod host;
mod values;

/// Expressions, inputs, options and reads that are valid, nearly valid, or bytes of any kind.
fn bytes() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        prop::sample::select(vec![
            "a",
            "a.b",
            "$sum(items.price)",
            "items[0].name",
            "$count($)",
            "$string($)",
            "$random()",
            "$x.a",
            "$count($x.items) + $count(items)",
            "{\"a\": 1, \"items\": [{\"price\": 2, \"name\": \"x\"}]}",
            "[1, 2, 3]",
            "\"é😀\"",
            "{\"a\": ",
            "(",
            "$x(",
            "1e400",
            "{\"maxSteps\": 3}",
            "{\"timeout\": 1000, \"seed\": 7, \"now\": 0}",
            "{\"maxDepth\": 2, \"maxResultSize\": 4}",
            "{\"timeout\": -1}",
            "{\"maxSteps\": null}",
            "true",
            "{\"a\": true, \"items\": {\"price\": true}}",
            "{\"a\": {}}",
            "[{\"input\": true}]",
            "[{\"input\": {\"a\": true}}, {\"bindings\": {}}]",
            "[{\"input\": 1}]",
        ])
        .prop_map(|s| s.as_bytes().to_vec()),
        "[ -~]{0,24}".prop_map(String::into_bytes),
        prop::collection::vec(any::<u8>(), 0..24),
    ]
}

#[derive(Debug, Clone)]
enum Call {
    /// A buffer holding these bytes.
    Buffer(Vec<u8>),
    /// A zeroed buffer of this length, through `jlens_buffer_new`.
    Zeroed(u8),
    /// Compiles one of the buffers made (by index, modulo their number).
    Compile(usize),
    /// Makes options from one of the buffers.
    Options(usize),
    /// Makes a document from one of the buffers, pruned by another or not, taking the text's
    /// buffer (`jlens_document_take`) or copying it.
    Document(usize, Option<usize>, bool, u32),
    /// Evaluates one of the expressions against one of the buffers, or no input, with one of
    /// the options made, or none.
    Evaluate(usize, Option<usize>, Option<usize>),
    /// Evaluates one of the expressions against one of the documents.
    EvaluateDocument(usize, usize, Option<usize>),
    /// Evaluates one of the expressions against one of the documents, or no input, with
    /// documents as variables.
    EvaluateWith(usize, Option<usize>, Listed, Option<usize>),
    /// What one of the expressions reads.
    Reads(usize),
    /// The union of the reads in one of the buffers.
    UnionReads(usize),
    /// The union of the reads of one value in one of the buffers.
    UnionRead(usize),
    FreeBuffer(usize),
    FreeExpression(usize),
    FreeOptions(usize),
    FreeDocument(usize),
    /// A handle that was never made, passed where any handle goes.
    Stranger(u32, u32, u8),
}

/// The documents an evaluation binds to variables.
#[derive(Debug, Clone)]
enum Listed {
    /// No list.
    None,
    /// One of the buffers as the list, whatever it holds.
    Buffer(usize),
    /// A list in its form, of some of the documents made, by name.
    Documents(Vec<(&'static str, usize)>),
}

fn listed() -> impl Strategy<Value = Listed> {
    let name = prop::sample::select(vec!["x", "a", "items", "sum", "", "é😀"]);
    prop_oneof![
        1 => Just(Listed::None),
        1 => any::<usize>().prop_map(Listed::Buffer),
        3 => prop::collection::vec((name, any::<usize>()), 0..4).prop_map(Listed::Documents),
    ]
}

fn call() -> impl Strategy<Value = Call> {
    prop_oneof![
        3 => bytes().prop_map(Call::Buffer),
        1 => any::<u8>().prop_map(Call::Zeroed),
        3 => any::<usize>().prop_map(Call::Compile),
        2 => any::<usize>().prop_map(Call::Options),
        // The flags: none, `null` members dropped, and one there is not (`U2005`).
        2 => (any::<usize>(), any::<Option<usize>>(), any::<bool>(), 0u32..3)
            .prop_map(|(t, r, take, flags)| Call::Document(t, r, take, flags)),
        4 => (any::<usize>(), any::<Option<usize>>(), any::<Option<usize>>())
            .prop_map(|(e, i, o)| Call::Evaluate(e, i, o)),
        3 => (any::<usize>(), any::<usize>(), any::<Option<usize>>())
            .prop_map(|(e, d, o)| Call::EvaluateDocument(e, d, o)),
        3 => (any::<usize>(), any::<Option<usize>>(), listed(), any::<Option<usize>>())
            .prop_map(|(e, d, l, o)| Call::EvaluateWith(e, d, l, o)),
        1 => any::<usize>().prop_map(Call::Reads),
        1 => any::<usize>().prop_map(Call::UnionReads),
        1 => any::<usize>().prop_map(Call::UnionRead),
        2 => any::<usize>().prop_map(Call::FreeBuffer),
        2 => any::<usize>().prop_map(Call::FreeExpression),
        1 => any::<usize>().prop_map(Call::FreeOptions),
        1 => any::<usize>().prop_map(Call::FreeDocument),
        1 => (any::<u32>(), any::<u32>(), any::<u8>()).prop_map(|(g, i, w)| Call::Stranger(g, i, w)),
    ]
}

/// A handle made by the test, and whether it is still live.
struct Made {
    handle: u64,
    live: bool,
}

fn pick(made: &[Made], index: usize) -> Option<&Made> {
    (!made.is_empty()).then(|| &made[index % made.len()])
}

/// The handle of `index` among `made`, if any, and whether it is live; 0 and live for none.
fn optional(made: &[Made], index: Option<usize>) -> (u64, bool) {
    index
        .and_then(|i| pick(made, i))
        .map_or((0, true), |m| (m.handle, m.live))
}

/// Frees the handle of `index` among `made` with `free`, which returns 1 only for a live one.
fn free(
    made: &mut [Made],
    index: usize,
    free: extern "C" fn(u64) -> u32,
) -> Result<(), TestCaseError> {
    let len = made.len().max(1);
    if let Some(made) = made.get_mut(index % len) {
        prop_assert_eq!(free(made.handle), u32::from(made.live));
        made.live = false;
    }
    Ok(())
}

/// What a reply holds: an error's code, a handle, or neither.
#[derive(Debug, PartialEq)]
enum Replied {
    Value,
    Handle(u64),
    Error(String),
}

/// Reads and frees a reply, checking its form.
fn reply(handle: u64) -> Result<Replied, TestCaseError> {
    prop_assert_ne!(handle, 0, "a reply is always made");
    replied(&buffers::take(handle).expect("the reply is live"))
}

/// What the bytes of a reply hold, checking their form.
fn replied(bytes: &[u8]) -> Result<Replied, TestCaseError> {
    let (status, rest) = bytes.split_first().expect("a status byte");
    match *status {
        REPLY_UNDEFINED => prop_assert!(rest.is_empty()),
        REPLY_JSON => {
            serde_json::from_slice::<Value>(rest).expect("JSON text");
        }
        REPLY_VALUES => {
            values::decode(rest);
        }
        REPLY_HANDLE => {
            let handle = u64::from_le_bytes(rest.try_into().expect("8 bytes"));
            prop_assert_ne!(handle, 0);
            return Ok(Replied::Handle(handle));
        }
        REPLY_ERROR => {
            let error: Value = serde_json::from_slice(rest).expect("an envelope");
            let code = error["code"].as_str().expect("a code").to_owned();
            prop_assert!(error["message"].is_string());
            prop_assert_ne!(&code, "U2004", "a panic: {}", error);
            return Ok(Replied::Error(code));
        }
        status => prop_assert!(false, "unknown status {}", status),
    }
    Ok(Replied::Value)
}

fn unknown() -> Replied {
    Replied::Error("U2002".to_owned())
}

/// A handle no table has made: its generation is beyond any this test reaches.
fn stranger(generation: u32, index: u32) -> u64 {
    (u64::from(generation | 0x8000_0000) << 32) | u64::from(index)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn calls_in_any_order_fail_cleanly(calls in prop::collection::vec(call(), 1..40)) {
        let mut buffers_made: Vec<Made> = Vec::new();
        let mut expressions: Vec<Made> = Vec::new();
        let mut options: Vec<Made> = Vec::new();
        let mut documents: Vec<Made> = Vec::new();
        for call in calls {
            match call {
                Call::Buffer(bytes) => {
                    let handle = buffers::insert(bytes);
                    prop_assert_ne!(handle, 0);
                    buffers_made.push(Made { handle, live: true });
                }
                Call::Zeroed(len) => {
                    let handle = jlens_buffer_new(len.into());
                    prop_assert_ne!(handle, 0);
                    prop_assert_eq!(jlens_buffer_len(handle), usize::from(len));
                    prop_assert_ne!(jlens_buffer_address(handle), 0);
                    buffers_made.push(Made { handle, live: true });
                }
                Call::Compile(index) => {
                    let Some(source) = pick(&buffers_made, index) else { continue };
                    let (handle, live) = (source.handle, source.live);
                    let utf8 = buffers::with(handle, |b| std::str::from_utf8(b).is_ok());
                    match (reply(jlens_compile(handle))?, live, utf8) {
                        (replied, false, _) => prop_assert_eq!(replied, unknown()),
                        (replied, true, Some(false)) => {
                            prop_assert_eq!(replied, Replied::Error("U2003".to_owned()));
                        }
                        (Replied::Handle(handle), ..) => {
                            expressions.push(Made { handle, live: true });
                        }
                        (Replied::Error(code), ..) => prop_assert!(code.starts_with('S')),
                        (Replied::Value, ..) => prop_assert!(false, "a value from compile"),
                    }
                }
                Call::Options(index) => {
                    let Some(source) = pick(&buffers_made, index) else { continue };
                    match (reply(jlens_options_new(source.handle))?, source.live) {
                        (replied, false) => prop_assert_eq!(replied, unknown()),
                        (Replied::Handle(handle), true) => options.push(Made { handle, live: true }),
                        (replied, true) => {
                            prop_assert_eq!(replied, Replied::Error("U2005".to_owned()));
                        }
                    }
                }
                Call::Document(index, read, take, flags) => {
                    let Some(&Made { handle: text, live }) = pick(&buffers_made, index) else { continue };
                    let (read, read_live) = optional(&buffers_made, read);
                    let made = if take { jlens_document_take(text, read, flags) } else { jlens_document_new(text, read, flags) };
                    // Taken, the text's buffer is freed whatever the call replies, before the
                    // read is found: the same buffer as both is unknown as the read.
                    let found = live && read_live && !(take && read == text);
                    if take && live {
                        let len = buffers_made.len();
                        buffers_made[index % len].live = false;
                        prop_assert_eq!(jlens_buffer_len(text), 0);
                    }
                    match (reply(made)?, found) {
                        (replied, false) => prop_assert_eq!(replied, unknown()),
                        (Replied::Handle(handle), true) => documents.push(Made { handle, live: true }),
                        (Replied::Error(code), true) => {
                            prop_assert!(code == "U2001" || code == "U2005", "{}", code);
                        }
                        (Replied::Value, true) => prop_assert!(false, "a value from a document"),
                    }
                }
                Call::Evaluate(expression, input, given) => {
                    let Some(expression) = pick(&expressions, expression) else { continue };
                    let (input, input_live) = optional(&buffers_made, input);
                    let (given, given_live) = optional(&options, given);
                    let replied = reply(jlens_evaluate(expression.handle, input, jlens_buffer_len(input), 0, given, 0, 0))?;
                    if !expression.live || !input_live || !given_live {
                        prop_assert_eq!(replied, unknown());
                    }
                }
                Call::EvaluateDocument(expression, document, given) => {
                    let Some(expression) = pick(&expressions, expression) else { continue };
                    let Some(document) = pick(&documents, document) else { continue };
                    let (given, given_live) = optional(&options, given);
                    let replied =
                        reply(jlens_evaluate_document(expression.handle, document.handle, 0, given, 0, 0))?;
                    if !expression.live || !document.live || !given_live {
                        prop_assert_eq!(replied, unknown());
                    } else {
                        prop_assert!(!matches!(replied, Replied::Handle(_)));
                    }
                }
                Call::EvaluateWith(expression, document, listed, given) => {
                    let Some(expression) = pick(&expressions, expression) else { continue };
                    let (document, document_live) = optional(&documents, document);
                    let (given, given_live) = optional(&options, given);
                    // The list, whether its handles are all live, and whether it is in its form.
                    let (list, mut live, formed, made) = match listed {
                        Listed::None => (0, true, true, false),
                        Listed::Buffer(index) => {
                            let Some(buffer) = pick(&buffers_made, index) else { continue };
                            (buffer.handle, buffer.live, false, false)
                        }
                        Listed::Documents(named) if documents.is_empty() && !named.is_empty() => continue,
                        Listed::Documents(named) => {
                            let mut list = (named.len() as u32).to_le_bytes().to_vec();
                            let mut live = true;
                            for (name, index) in named {
                                let Some(document) = pick(&documents, index) else { continue };
                                live &= document.live;
                                list.extend_from_slice(&document.handle.to_le_bytes());
                                list.extend_from_slice(&(name.len() as u32).to_le_bytes());
                                list.extend_from_slice(name.as_bytes());
                            }
                            (buffers::insert(list), live, true, true)
                        }
                    };
                    live &= expression.live && document_live && given_live;
                    let replied = reply(jlens_evaluate_document_with(
                        expression.handle, document, list, 0, given, 0, 0,
                    ))?;
                    if made {
                        prop_assert_eq!(jlens_buffer_free(list), 1);
                    }
                    match (live, formed) {
                        (false, _) => prop_assert_eq!(replied, unknown()),
                        (true, true) => {
                            prop_assert!(!matches!(replied, Replied::Handle(_)));
                            prop_assert_ne!(replied, Replied::Error("U2005".to_owned()));
                        }
                        (true, false) => prop_assert!(!matches!(replied, Replied::Handle(_))),
                    }
                }
                Call::Reads(index) => {
                    let Some(expression) = pick(&expressions, index) else { continue };
                    let replied = reply(jlens_reads(expression.handle, 0))?;
                    let builtins = reply(jlens_builtins(expression.handle))?;
                    match expression.live {
                        true => {
                            prop_assert_eq!(replied, Replied::Value);
                            prop_assert_eq!(builtins, Replied::Value);
                        }
                        false => {
                            prop_assert_eq!(replied, unknown());
                            prop_assert_eq!(builtins, unknown());
                        }
                    }
                }
                Call::UnionReads(index) => {
                    let Some(reads) = pick(&buffers_made, index) else { continue };
                    match (reply(jlens_union_reads(reads.handle))?, reads.live) {
                        (replied, false) => prop_assert_eq!(replied, unknown()),
                        (Replied::Value, true) => {}
                        (replied, true) => {
                            prop_assert_eq!(replied, Replied::Error("U2005".to_owned()));
                        }
                    }
                }
                Call::UnionRead(index) => {
                    let Some(reads) = pick(&buffers_made, index) else { continue };
                    match (reply(jlens_union_read(reads.handle))?, reads.live) {
                        (replied, false) => prop_assert_eq!(replied, unknown()),
                        (Replied::Value, true) => {}
                        (replied, true) => {
                            prop_assert_eq!(replied, Replied::Error("U2005".to_owned()));
                        }
                    }
                }
                Call::FreeBuffer(index) => {
                    free(&mut buffers_made, index, jlens_buffer_free)?;
                    if let Some(made) = pick(&buffers_made, index) {
                        prop_assert_eq!(jlens_buffer_len(made.handle), 0);
                    }
                }
                Call::FreeExpression(index) => free(&mut expressions, index, jlens_expression_free)?,
                Call::FreeOptions(index) => free(&mut options, index, jlens_options_free)?,
                Call::FreeDocument(index) => free(&mut documents, index, jlens_document_free)?,
                Call::Stranger(generation, index, which) => {
                    let handle = stranger(generation, index);
                    let some = pick(&buffers_made, index as usize).map_or(0, |m| m.handle);
                    let expression = pick(&expressions, index as usize).map(|m| m.handle);
                    let document = pick(&documents, index as usize).map(|m| m.handle);
                    match which % 16 {
                        0 => prop_assert_eq!(jlens_buffer_free(handle), 0),
                        1 => prop_assert_eq!(jlens_buffer_address(handle), 0),
                        2 => prop_assert_eq!(jlens_buffer_len(handle), 0),
                        3 => prop_assert_eq!(jlens_expression_free(handle), 0),
                        4 => prop_assert_eq!(jlens_options_free(handle), 0),
                        5 => prop_assert_eq!(jlens_document_free(handle), 0),
                        6 => prop_assert_eq!(reply(jlens_compile(handle))?, unknown()),
                        7 => prop_assert_eq!(reply(jlens_evaluate(handle, some, jlens_buffer_len(some), 0, 0, 0, 0))?, unknown()),
                        8 => prop_assert_eq!(reply(jlens_options_new(handle))?, unknown()),
                        9 => prop_assert_eq!(reply(jlens_document_new(handle, 0, 0))?, unknown()),
                        10 => prop_assert_eq!(reply(jlens_document_new(some, handle, 0))?, unknown()),
                        11 => {
                            prop_assert_eq!(reply(jlens_reads(handle, 0))?, unknown());
                            prop_assert_eq!(reply(jlens_builtins(handle))?, unknown());
                        }
                        12 => prop_assert_eq!(reply(jlens_union_reads(handle))?, unknown()),
                        13 => {
                            let Some(document) = document else { continue };
                            let replied = reply(jlens_evaluate_document(handle, document, 0, 0, 0, 0))?;
                            prop_assert_eq!(replied, unknown());
                        }
                        14 => {
                            let Some(expression) = expression else { continue };
                            prop_assert_eq!(reply(jlens_evaluate(expression, handle, jlens_buffer_len(handle), 0, 0, 0, 0))?, unknown());
                            let replied = reply(jlens_evaluate_document(expression, handle, 0, 0, 0, 0))?;
                            prop_assert_eq!(replied, unknown());
                            let replied = reply(jlens_evaluate_document_with(expression, handle, 0, 0, 0, 0, 0))?;
                            prop_assert_eq!(replied, unknown());
                            let replied = reply(jlens_evaluate_document_with(expression, 0, handle, 0, 0, 0, 0))?;
                            prop_assert_eq!(replied, unknown());
                            let replied = reply(jlens_evaluate_document_with(expression, 0, 0, 0, handle, 1, 0))?;
                            prop_assert_eq!(replied, unknown());
                        }
                        _ => {
                            let Some(expression) = expression else { continue };
                            prop_assert_eq!(reply(jlens_evaluate(expression, 0, 0, 0, handle, 0, 0))?, unknown());
                        }
                    }
                }
            }
        }
        for made in buffers_made.iter().filter(|m| m.live) {
            prop_assert_eq!(jlens_buffer_free(made.handle), 1);
        }
        for made in expressions.iter().filter(|m| m.live) {
            prop_assert_eq!(jlens_expression_free(made.handle), 1);
        }
        for made in options.iter().filter(|m| m.live) {
            prop_assert_eq!(jlens_options_free(made.handle), 1);
        }
        for made in documents.iter().filter(|m| m.live) {
            prop_assert_eq!(jlens_document_free(made.handle), 1);
        }
        prop_assert_eq!(jlens_capi::documents::cached(), 0, "every conversion dropped");
    }

    /// A document made from the scratch buffer (0.41 #14) is the one made from buffers of its
    /// text and its read, or fails as that does; more bytes than the buffer has always fail.
    #[test]
    fn a_document_from_the_scratch_buffer_is_the_one_from_buffers(
        text in bytes(),
        read in bytes(),
        flags in 0u32..3,
        room in 0usize..64,
        past in 1usize..64,
    ) {
        let whole = {
            let source = buffers::insert(b"$".to_vec());
            let Replied::Handle(whole) = reply(jlens_compile(source))? else { unreachable!() };
            jlens_buffer_free(source);
            whole
        };
        let written = |document: u64| {
            let bytes = buffers::take(jlens_evaluate_document(whole, document, 0, 0, 0, 0));
            let memory = buffers::take(jlens_document_memory(document));
            (bytes.unwrap(), memory.unwrap(), jlens_document_free(document))
        };
        let from = buffers::insert(text.clone());
        let read_from = if read.is_empty() { 0 } else { buffers::insert(read.clone()) };
        let expected = reply(jlens_document_new(from, read_from, flags))?;

        let mut bytes = [&text[..], &read[..]].concat();
        bytes.resize(bytes.len() + room, b' ');
        let len = bytes.len();
        let scratch = buffers::insert(bytes);
        let make = |text_len: usize, read_len: usize| {
            let made = jlens_document_in(scratch, text_len, read_len, flags);
            match made as u32 {
                0 => {
                    let written = |bytes: &mut Vec<u8>| bytes[..(made >> 32) as usize].to_vec();
                    replied(&buffers::with(scratch, written).unwrap())
                }
                _ => reply(made),
            }
        };
        match (make(text.len(), read.len())?, expected) {
            (Replied::Handle(made), Replied::Handle(expected)) => {
                prop_assert_eq!(written(made), written(expected));
            }
            (made, expected) => prop_assert_eq!(made, expected),
        }
        for (text, read) in [(len + past, 0), (0, len + past), (len, past), (usize::MAX, past)] {
            prop_assert_eq!(make(text, read)?, Replied::Error("U2005".to_owned()));
        }
        for buffer in [from, scratch] {
            prop_assert_eq!(jlens_buffer_free(buffer), 1);
        }
        prop_assert_eq!(jlens_buffer_free(read_from), u32::from(read_from != 0));
        prop_assert_eq!(reply(jlens_document_in(scratch, 0, 0, flags))?, unknown());
        prop_assert_eq!(jlens_expression_free(whole), 1);
    }

    #[test]
    fn handles_of_one_kind_passed_as_another_fail_cleanly(source in bytes(), input in bytes()) {
        // A handle of one kind may name a live object of another kind, made by another test:
        // the tables are separate. Whatever it names, the call does not panic.
        let source = buffers::insert(source);
        let input = buffers::insert(input);
        reply(jlens_evaluate(source, input, jlens_buffer_len(input), 0, input, 0, 0))?;
        reply(jlens_evaluate(source, input, jlens_buffer_len(input), 0, 0, 1, 0))?;
        reply(jlens_evaluate(source, input, jlens_buffer_len(input), 0, 0, u32::MAX, 0))?;
        reply(jlens_evaluate(input, 0, 0, 0, source, 0, 0))?;
        reply(jlens_evaluate_document(source, input, 0, 0, 0, 0))?;
        reply(jlens_evaluate_document_with(source, input, input, input, input, 0, input))?;
        reply(jlens_evaluate_audited(source, input, 0, 0, input))?;
        reply(jlens_reads(source, 0))?;
        reply(jlens_reads(source, input))?;
        reply(jlens_builtins(source))?;
        if let Replied::Handle(options) = reply(jlens_options_new(input))? {
            reply(jlens_evaluate(source, input, jlens_buffer_len(input), 0, options, 0, 0))?;
            reply(jlens_document_new(options, options, 0))?;
            prop_assert_eq!(jlens_options_free(options), 1);
        }
        if let Replied::Handle(document) = reply(jlens_document_new(input, 0, 0))? {
            reply(jlens_evaluate(document, document, jlens_buffer_len(document), 0, document, 0, 0))?;
            reply(jlens_union_reads(document))?;
            prop_assert_eq!(jlens_document_free(document), 1);
        }
        if let Replied::Handle(expression) = reply(jlens_compile(source))? {
            reply(jlens_compile(expression))?;
            reply(jlens_evaluate(expression, expression, jlens_buffer_len(expression), 0, expression, 0, 0))?;
            reply(jlens_evaluate(expression, 0, 0, 0, 0, 1, 0))?;
            reply(jlens_evaluate_document(expression, expression, 0, expression, 0, 0))?;
            reply(jlens_evaluate_document_with(expression, 0, input, 0, 0, 0, input))?;
            reply(jlens_evaluate_document_with(expression, 0, source, 0, 0, 1, 0))?;
            reply(jlens_evaluate_document_with(expression, expression, expression, 0, 0, 0, 0))?;
            reply(jlens_evaluate_audited(expression, input, 0, 0, source))?;
            reply(jlens_evaluate_audited(expression, 0, 0, 0, input))?;
            reply(jlens_evaluate_audited(expression, expression, expression, expression, expression))?;
            prop_assert_eq!(jlens_expression_free(expression), 1);
        }
        prop_assert_eq!(jlens_buffer_free(source), 1);
        prop_assert_eq!(jlens_buffer_free(input), 1);
    }

    #[test]
    fn values_and_json_text_give_the_same_result(input in json(), expression in prop::sample::select(vec![
        "$", "$.*", "**", "$string($)", "$keys($)", "[$]", "{'v': $}", "$ ~> | $ | {'x': 1} |",
    ])) {
        let text = input.to_string();
        let expression = {
            let source = buffers::insert(expression.as_bytes().to_vec());
            let Replied::Handle(handle) = reply(jlens_compile(source))? else {
                return Err(TestCaseError::fail("compiles"));
            };
            prop_assert_eq!(jlens_buffer_free(source), 1);
            handle
        };
        let buffer = buffers::insert(text.into_bytes());
        let as_json = buffers::take(jlens_evaluate(expression, buffer, jlens_buffer_len(buffer), 0, 0, 0, 0)).unwrap();
        let as_values = buffers::take(jlens_evaluate(expression, buffer, jlens_buffer_len(buffer), 0, 0, 1, 0)).unwrap();
        match (as_json[0], as_values[0]) {
            (REPLY_JSON, REPLY_VALUES) => {
                let json: Value = serde_json::from_slice(&as_json[1..]).unwrap();
                prop_assert_eq!(values::as_f64(values::decode(&as_values[1..])), values::as_f64(json));
            }
            (json, values) => prop_assert_eq!(json, values, "the same kind of reply"),
        }
        prop_assert_eq!(jlens_buffer_free(buffer), 1);
        prop_assert_eq!(jlens_expression_free(expression), 1);
    }

    /// An audited evaluation, at any level and with any capture limits, gives the result an
    /// evaluation gives, or its error.
    #[test]
    fn an_audit_gives_the_result_of_the_evaluation(
        input in json(),
        expression in prop::sample::select(EXPRESSIONS),
        level in prop::sample::select(vec!["off", "decisions", "full"]),
        max_items in 0..4usize,
        max_nodes in 0..8usize,
    ) {
        let expression = compiled(expression);
        let text = buffers::insert(input.to_string().into_bytes());
        let values = {
            let mut encoder = jlens_capi::values::Encoder::new(Vec::new());
            encoder.json(&input);
            buffers::insert(encoder.out)
        };
        let audit = format!(r#"{{"level":"{level}","limits":{{"maxItems":{max_items},"maxNodes":{max_nodes}}}}}"#);
        let audit = buffers::insert(audit.into_bytes());
        let evaluated = buffers::take(jlens_evaluate(expression, text, jlens_buffer_len(text), 0, 0, 0, 0)).unwrap();
        let audited = buffers::take(jlens_evaluate_audited(expression, values, 0, 0, audit)).unwrap();
        prop_assert_eq!(audited[0], REPLY_VALUES);
        let audited = values::decode(&audited[1..]);
        prop_assert!(audited["audit"]["header"].is_object());
        match evaluated[0] {
            REPLY_JSON => {
                let json: Value = serde_json::from_slice(&evaluated[1..]).unwrap();
                prop_assert_eq!(values::as_f64(audited["result"].clone()), values::as_f64(json));
            }
            REPLY_UNDEFINED => prop_assert!(audited.get("result").is_none()),
            _ => {
                let error: Value = serde_json::from_slice(&evaluated[1..]).unwrap();
                let envelope: Value = serde_json::from_str(audited["error"].as_str().unwrap()).unwrap();
                prop_assert_eq!(&envelope["code"], &error["code"]);
            }
        }
        for buffer in [text, values, audit] {
            prop_assert_eq!(jlens_buffer_free(buffer), 1);
        }
        prop_assert_eq!(jlens_expression_free(expression), 1);
    }
}

/// JSON values of every kind: numbers integral or not, small and large, strings beyond ASCII,
/// keys repeated across objects, nested arrays and objects.
fn json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        prop::sample::select(vec![
            0.5,
            -0.0,
            1e20,
            1e21,
            2f64.powi(63) - 1024.0,
            2f64.powi(63),
            -2f64.powi(63)
        ])
        .prop_map(Value::from),
        r"[a-c]{0,3}|\PC{0,4}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::vec((r"[a-d]|\PC{1,3}", inner), 0..6)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

/// Evaluates `expression` against `input` as the host's own values, read in mode `context`:
/// the reply's bytes, and the host's nodes.
fn on_host(expression: u64, input: &Value, context: u64, result: u32) -> (Vec<u8>, Vec<Value>) {
    let level = host::Host::start_in(input, context);
    let reply = jlens_evaluate_source(
        expression,
        level,
        Some(host::READER),
        context,
        0,
        0,
        result,
        0,
    );
    host::Host::finish();
    assert_eq!(jlens_buffer_free(level), 1);
    let nodes = host::HOST.with_borrow_mut(|host| std::mem::take(&mut host.nodes));
    (buffers::take(reply).expect("a reply"), nodes)
}

/// As [`on_host`], with the levels that fit, the input's first, and the reply in one buffer
/// of `size` bytes, as the Java package keeps its evaluation's scratch buffer.
fn on_host_kept(
    expression: u64,
    input: &Value,
    context: u64,
    result: u32,
    size: usize,
) -> (Vec<u8>, Vec<Value>) {
    let scratch = jlens_buffer_new(size);
    let level = host::Host::start_into(input, context, scratch);
    let replied = jlens_evaluate_source(
        expression,
        level,
        Some(host::READER),
        context,
        0,
        0,
        result,
        scratch,
    );
    host::Host::finish();
    if level != scratch {
        assert_eq!(jlens_buffer_free(level), 1);
    }
    let reply = kept_reply(scratch, replied);
    assert_eq!(jlens_buffer_free(scratch), 1);
    let nodes = host::HOST.with_borrow_mut(|host| std::mem::take(&mut host.nodes));
    (reply, nodes)
}

/// The reply of an evaluation given `scratch`: at its start, or in a buffer of its own.
fn kept_reply(scratch: u64, replied: u64) -> Vec<u8> {
    match replied as u32 {
        0 => buffers::with(scratch, |bytes| bytes[..(replied >> 32) as usize].to_vec())
            .expect("the scratch"),
        _ => buffers::take(replied).expect("a reply"),
    }
}

fn compiled(source: &str) -> u64 {
    let buffer = buffers::insert(source.as_bytes().to_vec());
    let reply = buffers::take(jlens_compile(buffer)).unwrap();
    assert_eq!(jlens_buffer_free(buffer), 1);
    assert_eq!(reply[0], REPLY_HANDLE, "{source}");
    u64::from_le_bytes(reply[1..].try_into().unwrap())
}

/// The expressions of the tests over the host's values, and the keys they name, which the
/// test's reader must know to find a field ([`host`]).
const EXPRESSIONS: &[&str] = &[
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

proptest! {
    /// The host's values give what their JSON text gives, as JSON text or as values, whether
    /// the reader reads one field or item alone or not, and whether each level and the reply
    /// have a buffer of their own or share one, of any size, that the text may be in too.
    #[test]
    fn the_hosts_values_give_what_their_json_text_gives(
        input in json(),
        expression in prop::sample::select(EXPRESSIONS),
        size in 0usize..200,
    ) {
        host::Host::know(&["a", "b", "x", "v"]);
        let expression = compiled(expression);
        let text = buffers::insert(input.to_string().into_bytes());
        let as_text = buffers::take(jlens_evaluate(expression, text, jlens_buffer_len(text), 0, 0, 0, 0)).unwrap();
        prop_assert_eq!(jlens_buffer_free(text), 1);
        // The text at the start of a longer buffer, which the reply is written into.
        let text = input.to_string().into_bytes();
        let mut longer = text.clone();
        longer.resize(text.len() + size, b'x');
        let shared = buffers::insert(longer);
        let replied = jlens_evaluate(expression, shared, text.len(), 0, 0, 0, shared);
        prop_assert_eq!(&kept_reply(shared, replied), &as_text);
        prop_assert_eq!(jlens_buffer_free(shared), 1);
        for context in [host::PLAIN, host::WHOLE, host::WITH, host::SOME] {
            let (as_json, _) = on_host(expression, &input, context, 0);
            prop_assert_eq!(&as_json, &as_text);
            let (kept, _) = on_host_kept(expression, &input, context, 0, size);
            prop_assert_eq!(&kept, &as_text);
            let (kept, _) = on_host_kept(expression, &input, context, 1, size);
            let (apart, _) = on_host(expression, &input, context, 1);
            prop_assert_eq!(&kept, &apart);
            let (as_values, nodes) = on_host(expression, &input, context, 1);
            match (as_text[0], as_values[0]) {
                (REPLY_JSON, REPLY_VALUES) => {
                    let json: Value = serde_json::from_slice(&as_text[1..]).unwrap();
                    let values = values::decode_with(&as_values[1..], &nodes);
                    prop_assert_eq!(values::as_f64(values), values::as_f64(json));
                }
                (text, values) => prop_assert_eq!(text, values, "the same kind of reply"),
            }
        }
        prop_assert_eq!(jlens_expression_free(expression), 1);
    }

    /// A reader that returns any bytes, levels nearly in their form included, makes the
    /// evaluation fail with `U1004` or give a result, never panic.
    #[test]
    fn a_reader_returning_any_bytes_fails_cleanly(
        garbage in prop_oneof![
            bytes(),
            (any::<u8>(), any::<u32>(), bytes()).prop_map(|(kind, count, rest)| {
                let mut level = Vec::new();
                level.extend_from_slice(&((5 + rest.len()) as u32).to_le_bytes());
                level.push(kind % 5);
                level.extend_from_slice(&(count % 4).to_le_bytes());
                level.extend(rest);
                level
            }),
        ],
        expression in prop::sample::select(EXPRESSIONS),
        result in 0u32..2,
    ) {
        host::HOST.with_borrow_mut(|host| host.garbage = garbage);
        let expression = compiled(expression);
        let input = serde_json::json!({"a": [{"b": 1}, {"b": [2]}]});
        let (reply, nodes) = on_host(expression, &input, host::GARBAGE, result);
        match reply[0] {
            REPLY_ERROR => {
                let error: Value = serde_json::from_slice(&reply[1..]).expect("an envelope");
                prop_assert_ne!(&error["code"], "U2004", "a panic: {}", error);
            }
            REPLY_VALUES => {
                values::decode_with(&reply[1..], &nodes);
            }
            REPLY_JSON => {
                serde_json::from_slice::<Value>(&reply[1..]).expect("JSON text");
            }
            status => prop_assert_eq!(status, REPLY_UNDEFINED),
        }
        prop_assert_eq!(jlens_expression_free(expression), 1);
    }
}

thread_local! {
    /// What the host function of the tests below replies with, and calls with: any bytes.
    static GARBAGE: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The replies of its calls of the functions it was given, checked once it returned.
    static CALLED: std::cell::RefCell<Vec<u64>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// A host function: function 0 replies with [`GARBAGE`]; function 1 calls its argument 0, in its own frame and
/// in one that is not, with [`GARBAGE`] as the arguments, and with arguments of a length it
/// read there, then replies undefined; function 2 replies with a length it read there, and
/// writes nothing. It cannot assert: a panic in an `extern "C"` function aborts.
extern "C" fn replying(
    _context: u64,
    index: u32,
    frame: u64,
    _area: usize,
    _room: usize,
    _arguments: usize,
) -> u64 {
    let bytes = GARBAGE.with_borrow(Clone::clone);
    let said = bytes.iter().fold(0u64, |n, &b| (n << 8) | u64::from(b));
    match index {
        0 => return write(frame, &bytes),
        2 => return said,
        _ => {}
    }
    let calls = [
        (frame, 0, None),
        (frame ^ 1, 0, None),
        (frame, bytes.len() as u32 % 3, None),
        (frame, 0, Some(said)),
    ];
    for (of, index, said) in calls {
        // Written again each time: a call's reply is written over its arguments.
        let arguments = write(frame, &bytes);
        let called = jlens_call(of, index, said.unwrap_or(arguments));
        // A reply in the area, in a buffer of its own for `CALLED`.
        let called = match called as u32 {
            0 => jlens_capi::host::with_area(of, |area| {
                let reply = area.get(..(called >> 32) as usize).unwrap_or_default();
                buffers::insert(reply.to_vec())
            })
            .unwrap_or(0),
            _ => called,
        };
        CALLED.with_borrow_mut(|called_| called_.push(called));
    }
    write(frame, &[REPLY_UNDEFINED])
}

/// Writes `bytes` at the start of the area of call `frame`, made larger first when they do not
/// fit, and returns their length: 0 when there is no such area.
fn write(frame: u64, bytes: &[u8]) -> u64 {
    jlens_area(frame, bytes.len());
    jlens_capi::host::with_area(frame, |area| match area.get_mut(..bytes.len()) {
        Some(start) => {
            start.copy_from_slice(bytes);
            bytes.len() as u64
        }
        None => 0,
    })
    .unwrap_or(0)
}

/// A host function that replies with its arguments, as an array.
extern "C" fn echoing(
    _context: u64,
    _index: u32,
    frame: u64,
    _area: usize,
    _room: usize,
    arguments: usize,
) -> u64 {
    let mut reply = vec![REPLY_VALUES];
    jlens_capi::host::with_area(frame, |area| reply.extend_from_slice(&area[..arguments]));
    write(frame, &reply)
}

proptest! {
    /// A host function that replies with any bytes, replies nearly in their form included, or
    /// calls the functions it receives with any bytes, makes the evaluation fail with an error
    /// or give a result, never panic.
    #[test]
    fn host_functions_replying_any_bytes_fail_cleanly(
        garbage in prop_oneof![
            bytes(),
            (0u8..5, bytes()).prop_map(|(status, rest)| {
                let mut reply = vec![status];
                reply.extend(rest);
                reply
            }),
            (any::<u8>(), any::<u32>(), bytes()).prop_map(|(tag, count, rest)| {
                let mut values = vec![REPLY_VALUES, tag % 11];
                values.extend_from_slice(&(count % 4).to_le_bytes());
                values.extend(rest);
                values
            }),
        ],
        result in 0u32..2,
    ) {
        GARBAGE.with_borrow_mut(|bytes| *bytes = garbage);
        let functions = buffers::insert(
            br#"[{"name": "f"}, {"name": "g", "arity": 1}, {"name": "h"}]"#.to_vec(),
        );
        let Replied::Handle(bindings) = reply(jlens_bindings_new(functions, 0, Some(replying), 0))?
        else {
            return Err(TestCaseError::fail("no bindings"));
        };
        prop_assert_eq!(jlens_buffer_free(functions), 1);
        let sources = [
            "$f()", "$f(1, 'a')", "[$f(), $f()]", "$g(function($x) { $x })", "$g($f)", "$h()",
            "$g($h)", "[$h(1), $f()]",
        ];
        for source in sources {
            let expression = compiled(source);
            reply(jlens_evaluate(expression, 0, 0, bindings, 0, result, 0))?;
            for called in CALLED.with_borrow_mut(std::mem::take) {
                reply(called)?;
            }
            prop_assert_eq!(jlens_expression_free(expression), 1);
        }
        prop_assert_eq!(jlens_bindings_free(bindings), 1);
    }

    /// With host functions, JSON text is parsed for what the expression reads given them
    /// (roadmap 0.33 #12), and gives what the document parsed whole gives.
    #[test]
    fn json_text_cut_for_host_functions_gives_what_the_whole_document_gives(
        input in json(),
        source in prop::sample::select(vec![
            "$h()", "$h(a)", "$h($)", "$h(a, b.c)", "$h(a)[0].b", "$h(a[0]).b", "*.$h(a)",
            "**.$h(b)", "a.$h(b, $)", "$map($.*, $h)", "$map(a, function($v) { $h($v.b) })",
            "[$h(1), a]", "{'k': $h(a.b)}", "a[$h(b)[0] = 1]", "$h(a).$h(b)", "$h($h(a), d)",
            "$unknown(a)", "$h(a) & $string($)", "a ~> $h()", "($f := $h; $f(c))",
            "$h(?, 1)(a.b)", "$h(function() { c })[0]()",
        ]),
    ) {
        let functions = buffers::insert(br#"[{"name": "h", "arity": 1}]"#.to_vec());
        let Replied::Handle(bindings) = reply(jlens_bindings_new(functions, 0, Some(echoing), 0))?
        else {
            return Err(TestCaseError::fail("no bindings"));
        };
        prop_assert_eq!(jlens_buffer_free(functions), 1);
        let expression = compiled(source);
        let text = buffers::insert(input.to_string().into_bytes());
        let Replied::Handle(document) = reply(jlens_document_new(text, 0, 0))? else {
            return Err(TestCaseError::fail("no document"));
        };
        for _ in 0..2 {
            let cut = buffers::take(jlens_evaluate(expression, text, jlens_buffer_len(text), bindings, 0, 0, 0)).unwrap();
            let whole =
                buffers::take(jlens_evaluate_document(expression, document, bindings, 0, 0, 0)).unwrap();
            prop_assert_eq!(cut[0], whole[0], "the same kind of reply");
            if cut[0] == REPLY_JSON {
                let cut: Value = serde_json::from_slice(&cut[1..]).unwrap();
                let whole: Value = serde_json::from_slice(&whole[1..]).unwrap();
                prop_assert_eq!(cut, whole);
            } else if cut[0] != REPLY_UNDEFINED {
                let cut: Value = serde_json::from_slice(&cut[1..]).unwrap();
                let whole: Value = serde_json::from_slice(&whole[1..]).unwrap();
                prop_assert_eq!(&cut["code"], &whole["code"]);
            }
        }
        prop_assert_eq!(jlens_document_free(document), 1);
        prop_assert_eq!(jlens_buffer_free(text), 1);
        prop_assert_eq!(jlens_expression_free(expression), 1);
        prop_assert_eq!(jlens_bindings_free(bindings), 1);
    }

    /// Bindings of any bytes are made or fail with an error, never a panic.
    #[test]
    fn bindings_of_any_bytes_fail_cleanly(functions in bytes(), variables in bytes()) {
        let (functions, variables) = (buffers::insert(functions), buffers::insert(variables));
        for (f, v) in [(functions, 0), (0, variables), (functions, variables)] {
            if let Replied::Handle(bindings) = reply(jlens_bindings_new(f, v, Some(replying), 0))? {
                prop_assert_eq!(jlens_bindings_free(bindings), 1);
            }
        }
        prop_assert_eq!(jlens_buffer_free(functions), 1);
        prop_assert_eq!(jlens_buffer_free(variables), 1);
        // And a call with no host function running.
        reply(jlens_call(1, 0, 0))?;
    }
}

/// Texts for schemas, declarations and expressions, nearly in their form included.
fn schema_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        prop::sample::select(vec![
            "{\"type\": \"object\", \"properties\": {\"a\": {\"type\": \"string\", \"enum\": [\"x\"]}, \"items\": {\"type\": \"array\", \"items\": {\"$ref\": \"#/$defs/item\"}}}, \"$defs\": {\"item\": {\"type\": \"object\", \"properties\": {\"price\": {\"type\": \"number\"}}}}}",
            "{\"$ref\": \"#\"}",
            "{\"$ref\": \"other.json\"}",
            "{\"properties\": {\"a\": {\"$ref\": \"#/properties/a\"}}}",
            "{\"anyOf\": [{\"type\": \"string\"}, {\"type\": [\"null\", 1]}], \"enum\": 1, \"required\": {}}",
            "true",
            "{\"variables\": {\"x\": null, \"$y\": 1, \"z\": 4294967297}}",
            "{\"variables\": {\"x\": 18446744073709551615}, \"functions\": null}",
            "{\"functions\": [{\"name\": \"$f\", \"signature\": \"<n-:n\", \"params\": [\"a\"]}, {\"name\": \"\"}]}",
            "{\"functions\": [[\"f\"]], \"variables\": {}}",
            "{\"result\": \"boolean\", \"context\": \"items[]\"}",
            "{\"result\": [\"number\", \"string\"], \"context\": \"a[].[\"}",
            "{\"result\": [], \"context\": 1}",
            "a.nope = \"y\" and $f(1, items.price) ~> $g()",
            "items[price > $x.a].`a` & \"é😀\" & $y",
            "$f(",
            "{\"input\": {\"$\": {\"types\": [\"object\"]}, \"a\": {\"enum\": [1, [2]], \"required\": true}}, \"bindings\": {}}",
            "{\"bindings\": {\"x\": {\"$\": {\"unknown\": true, \"whole\": true}}}, \"everyBinding\": true}",
        ])
        .prop_map(|s| s.as_bytes().to_vec()),
        bytes(),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    /// Schemas, services, diagnostics, result types, uses and changes of any bytes, with handles of any kind in each place,
    /// are made or fail with an error, never a panic, and every handle made is freed once.
    #[test]
    fn schemas_and_services_of_any_bytes_fail_cleanly(
        texts in prop::collection::vec(schema_bytes(), 1..5),
        picks in prop::collection::vec(any::<usize>(), 8),
    ) {
        let buffers: Vec<u64> = texts.into_iter().map(buffers::insert).collect();
        let buffer = |pick: usize| buffers[picks[pick] % buffers.len()];
        let mut schemas = Vec::new();
        for &text in &buffers {
            if let Replied::Handle(schema) = reply(jlens_schema_new(text, 0))? {
                schemas.push(schema);
            }
            // The same text with sources of any bytes, and with other texts as its documents,
            // by handles of buffers and of any number.
            if let Replied::Handle(schema) = reply(jlens_schema_new(text, buffer(0)))? {
                schemas.push(schema);
            }
            let sources = format!(
                "{{\"uri\": \"s/main.json\", \"documents\": {{\"s/other.json\": {}, \"b\": {}}}}}",
                buffer(1),
                if picks[2] % 2 == 0 { buffer(3) } else { picks[4] as u64 },
            );
            let sources = buffers::insert(sources.into_bytes());
            if let Replied::Handle(schema) = reply(jlens_schema_new(text, sources))? {
                schemas.push(schema);
            }
            prop_assert_eq!(jlens_buffer_free(sources), 1);
        }
        for &schema in &schemas {
            prop_assert_eq!(reply(jlens_schema_report(schema))?, Replied::Value);
        }
        reply(jlens_schema_report(buffer(5)))?;
        // Handles of other kinds, and of the right kind, in each place.
        let schema = schemas.first().copied().unwrap_or(buffer(0));
        let mut services = Vec::new();
        for (schema, declarations) in [
            (0, 0),
            (schema, 0),
            (0, buffer(1)),
            (schema, buffer(2)),
            (buffer(3), schema),
            (schema, schema),
        ] {
            if let Replied::Handle(service) = reply(jlens_service_new(schema, declarations))? {
                services.push(service);
            }
        }
        prop_assert!(services.len() >= 2 || schemas.is_empty(), "no declarations never fail");
        // A service does not need the schemas it was made from.
        for &schema in &schemas {
            prop_assert_eq!(jlens_schema_free(schema), 1);
            prop_assert_eq!(jlens_schema_free(schema), 0);
            prop_assert_eq!(reply(jlens_service_new(schema, 0))?, unknown());
            prop_assert_eq!(reply(jlens_schema_report(schema))?, unknown());
        }
        for &service in &services {
            for &text in &buffers {
                // Diagnostics and the result's type, or the error of a text that is not UTF-8.
                let replied = reply(jlens_service_diagnostics(service, text))?;
                prop_assert!(
                    replied == Replied::Value || replied == Replied::Error("U2003".to_owned()),
                    "{:?}",
                    replied
                );
                prop_assert_eq!(reply(jlens_service_result_type(service, text))?, replied);
            }
            // What an expression uses, when a text compiles, and its changes against any text.
            for &text in &buffers {
                if let Replied::Handle(expression) = reply(jlens_compile(text))? {
                    prop_assert_eq!(reply(jlens_service_uses(service, expression))?, Replied::Value);
                    // A rename by any text: a reply, or the error of a table that is not one.
                    for &renames in &buffers {
                        reply(jlens_service_rename(service, expression, renames))?;
                    }
                    prop_assert_eq!(jlens_expression_free(expression), 1);
                    prop_assert_eq!(reply(jlens_service_uses(service, expression))?, unknown());
                }
                reply(jlens_service_uses(service, text))?;
                reply(jlens_uses_changes(text, buffer(7)))?;
            }
            prop_assert_eq!(reply(jlens_service_fields(service))?, Replied::Value);
            reply(jlens_service_fields(buffer(4)))?;
            reply(jlens_uses_changes(service, service))?;
            reply(jlens_service_diagnostics(service, service))?;
            reply(jlens_service_diagnostics(buffer(4), buffer(5)))?;
            reply(jlens_service_result_type(service, service))?;
            reply(jlens_schema_new(service, 0))?;
            prop_assert_eq!(jlens_service_free(service), 1);
            prop_assert_eq!(jlens_service_free(service), 0);
            prop_assert_eq!(reply(jlens_service_diagnostics(service, buffer(6)))?, unknown());
            prop_assert_eq!(reply(jlens_service_result_type(service, buffer(6)))?, unknown());
        }
        for buffer in buffers {
            prop_assert_eq!(jlens_buffer_free(buffer), 1);
        }
    }
}
