//! The limit of the documents' memory (0.40 #2): a test binary of its own, since the budget is
//! the process's, and one test, since its steps share it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use jlens_capi::buffers;
use jlens_capi::documents::cached;
use jlens_capi::exports::*;
use jlens_capi::{REPLY_ERROR, REPLY_HANDLE, REPLY_JSON};

/// A reply's handle or number, or its error's code. The documents' limit is told from the others
/// by its token (0.41 #14).
fn reply(reply: u64) -> Result<u64, String> {
    let bytes = buffers::take(reply).expect("a reply");
    match bytes[0] {
        REPLY_HANDLE => Ok(u64::from_le_bytes(bytes[1..9].try_into().unwrap())),
        REPLY_JSON => Ok(std::str::from_utf8(&bytes[1..]).unwrap().parse().unwrap()),
        REPLY_ERROR => {
            let error: serde_json::Value = serde_json::from_slice(&bytes[1..]).unwrap();
            assert_eq!(error["token"], "documents", "{error}");
            Err(error["code"].as_str().unwrap().to_owned())
        }
        _ => Ok(0),
    }
}

fn document(text: &str) -> Result<u64, String> {
    let buffer = buffers::insert(text.as_bytes().to_vec());
    let made = reply(jlens_document_new(buffer, 0, 0));
    assert_eq!(
        jlens_buffer_free(buffer),
        1,
        "the buffer stays the caller's"
    );
    made
}

/// Evaluates `source` against `document`, with document `x` as `$x` (0 for none).
fn evaluate(source: &str, document: u64, x: u64) -> Result<u64, String> {
    let source = buffers::insert(source.as_bytes().to_vec());
    let expression = reply(jlens_compile(source)).unwrap();
    jlens_buffer_free(source);
    let named = [
        &1u32.to_le_bytes()[..],
        &x.to_le_bytes(),
        &1u32.to_le_bytes(),
        b"x",
    ]
    .concat();
    let named = if x == 0 { 0 } else { buffers::insert(named) };
    let result = reply(jlens_evaluate_document_with(
        expression, document, named, 0, 0, 0, 0,
    ));
    jlens_buffer_free(named);
    jlens_expression_free(expression);
    result
}

/// Evaluates `$count(items)` against `document` on a thread of its own, which converts it and
/// drops its conversion when it ends: the error's code, if any.
fn on_another_thread(document: u64) -> Option<String> {
    std::thread::spawn(move || evaluate("$count(items)", document, 0).err())
        .join()
        .unwrap()
}

/// What `call` gives once the limit does not refuse it: a thread that waits for another to give
/// way does so for a moment, in which a loaded machine may not run the other.
fn once_there_is_room<T>(mut call: impl FnMut() -> Result<T, String>) -> T {
    for _ in 0..50 {
        match call() {
            Ok(given) => return given,
            Err(code) => assert_eq!(code, "U1001"),
        }
    }
    panic!("no room was made");
}

#[test]
fn documents_count_against_one_limit_for_the_process() {
    let items: Vec<String> = (0..2_000)
        .map(|i| format!(r#"{{"id": {i}, "name": "item {i}"}}"#))
        .collect();
    let text = format!(r#"{{"items": [{}]}}"#, items.join(","));

    // No limit: the documents are counted all the same.
    assert_eq!(jlens_documents_held(), 0);
    let first = document(&text).unwrap();
    let one = jlens_documents_held();
    assert_eq!(
        one,
        reply(jlens_document_memory(first)).unwrap(),
        "its text and one conversion"
    );
    let conversion = one - text.len() as u64;

    // Room for the first document and a conversion on another thread.
    assert_eq!(jlens_documents_limit(one + conversion + 100), 1);
    assert_eq!(on_another_thread(first), None);
    assert_eq!(
        jlens_documents_held(),
        one,
        "the thread's conversion given back as it ended"
    );

    // Not for a second document with the first one's conversion, which this thread drops for
    // that of the second, and converts again when it evaluates against the first (0.41 #14).
    let length = text.len() as u64;
    assert_eq!(jlens_documents_limit(one + conversion), 1);
    let second = document(&text).unwrap();
    assert_eq!((cached(), jlens_documents_held()), (1, one + length));
    for document in [first, second, first] {
        assert_eq!(evaluate("$count(items)", document, 0), Ok(2_000));
        assert_eq!((cached(), jlens_documents_held()), (1, one + length));
    }
    // An evaluation keeps the conversions it uses: there must be room for both.
    let both = "$count(items) + $count($x.items)";
    assert_eq!(evaluate(both, first, second), Err("U1001".to_owned()));
    assert_eq!((cached(), jlens_documents_held()), (1, one + length));
    assert_eq!(jlens_documents_limit(2 * one), 1);
    assert_eq!(evaluate(both, first, second), Ok(4_000));
    assert_eq!((cached(), jlens_documents_held()), (2, 2 * one));
    // The one used the longest ago goes first: the second's, once the first is used again.
    assert_eq!(evaluate("$count(items)", first, 0), Ok(2_000));
    assert_eq!(jlens_documents_limit(2 * one + length), 1);
    let third = document(&text).unwrap();
    assert_eq!((cached(), jlens_documents_held()), (2, 2 * one + length));
    assert_eq!(jlens_document_free(second), 1);
    assert_eq!((cached(), jlens_documents_held()), (2, 2 * one));
    assert_eq!(jlens_document_free(third), 1);
    assert_eq!((cached(), jlens_documents_held()), (1, one));

    // Another thread keeps conversions that it does not use, and gives one back at a call.
    let (told, kept) = mpsc::channel();
    let stop = AtomicBool::new(false);
    assert_eq!(jlens_documents_limit(2 * one + conversion), 1);
    std::thread::scope(|scope| {
        let caller = scope.spawn(|| {
            let own = document(&text).unwrap();
            assert_eq!(evaluate("$count(items)", first, 0), Ok(2_000));
            told.send(cached()).unwrap();
            // Until told, or long enough for the other thread to have failed.
            let started = Instant::now();
            while !stop.load(Ordering::Relaxed) && started.elapsed().as_secs() < 60 {
                jlens_version();
            }
            (cached(), own)
        });
        assert_eq!(kept.recv(), Ok(2));
        // All the room is taken: this thread's conversion makes some, the other's the rest.
        let more = once_there_is_room(|| document(&text));
        assert_eq!(evaluate("$count(items)", more, 0), Ok(2_000));
        let both = once_there_is_room(|| evaluate(both, first, more));
        assert_eq!(both, 4_000);
        stop.store(true, Ordering::Relaxed);
        let (left, own) = caller.join().unwrap();
        assert!(left < 2, "{left}");
        assert_eq!(jlens_document_free(more), 1);
        assert_eq!(jlens_document_free(own), 1);
    });
    assert_eq!((cached(), jlens_documents_held()), (1, one));

    // A document that no room is enough for is refused, or, taken, freed; the thread dropped
    // what it keeps for it, and converts the first document again when it evaluates against it.
    assert_eq!(jlens_documents_limit(one + 100), 1);
    let buffer = buffers::insert(text.clone().into_bytes());
    assert_eq!(
        reply(jlens_document_take(buffer, 0, 0)),
        Err("U1001".to_owned())
    );
    assert_eq!(
        jlens_buffer_free(buffer),
        0,
        "the call freed the buffer it took"
    );
    assert_eq!((cached(), jlens_documents_held()), (0, length));
    assert_eq!(evaluate("$count(items)", first, 0), Ok(2_000));
    assert_eq!(jlens_documents_held(), one);
    // Another thread's conversion of the first document is refused, as this one, which makes no
    // call, keeps its own; the evaluation fails.
    assert_eq!(on_another_thread(first), Some("U1001".to_owned()));
    // So is the conversion of a thread that asks what the document holds, which converts it as
    // an evaluation would: the error, not 0, which read as a document freed (0.40 #31).
    let asked = std::thread::spawn(move || reply(jlens_document_memory(first)));
    assert_eq!(asked.join().unwrap(), Err("U1001".to_owned()));
    // They left nothing behind, and this thread, which drops its own when it calls soon enough
    // for them, converts it again.
    assert_eq!(evaluate("$count(items)", first, 0), Ok(2_000));
    assert_eq!((cached(), jlens_documents_held()), (1, one));

    // A lower limit keeps what is held; freeing the document gives it all back.
    assert_eq!(jlens_documents_limit(1), 1);
    assert_eq!(reply(jlens_document_memory(first)), Ok(one));
    assert_eq!(jlens_document_free(first), 1);
    assert_eq!(jlens_documents_held(), 0);
    assert_eq!(document("[]"), Err("U1001".to_owned()));

    // 0 removes the limit.
    assert_eq!(jlens_documents_limit(0), 1);
    let second = document(&text).unwrap();
    assert_eq!(jlens_documents_held(), one);
    assert_eq!(jlens_document_free(second), 1);
    assert_eq!(jlens_documents_held(), 0);

    // A document the host's garbage collector found is freed as any other, and counted; one the
    // host freed itself is not, as the collector finds what the host freed too.
    assert_eq!(jlens_document_dropped(second), 0);
    assert_eq!(jlens_documents_dropped(), 0);
    let third = document(&text).unwrap();
    assert_eq!(jlens_document_dropped(third), 1);
    assert_eq!(jlens_documents_held(), 0);
    assert_eq!(jlens_documents_dropped(), 1);
    assert_eq!(jlens_document_dropped(third), 0);
    assert_eq!(jlens_document_dropped(0), 0);
    assert_eq!(jlens_documents_dropped(), 1);
}
