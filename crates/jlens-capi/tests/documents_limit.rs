//! The limit of the documents' memory (0.40 #2): a test binary of its own, since the budget is
//! the process's, and one test, since its steps share it.

use jlens_capi::buffers;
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

/// Evaluates `$count(items)` against `document` on a thread of its own, which converts it and
/// drops its conversion when it ends: the error's code, if any.
fn on_another_thread(document: u64) -> Option<String> {
    std::thread::spawn(move || {
        let source = buffers::insert(b"$count(items)".to_vec());
        let expression = reply(jlens_compile(source)).unwrap();
        jlens_buffer_free(source);
        let result = reply(jlens_evaluate_document(expression, document, 0, 0, 0, 0));
        jlens_expression_free(expression);
        result.err()
    })
    .join()
    .unwrap()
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

    // Room for the first document and a conversion on another thread, not for a second document.
    assert_eq!(jlens_documents_limit(one + conversion + 100), 1);
    assert_eq!(document(&text), Err("U1001".to_owned()));
    assert_eq!(
        jlens_documents_held(),
        one,
        "a refused document holds nothing"
    );
    assert_eq!(on_another_thread(first), None);
    assert_eq!(
        jlens_documents_held(),
        one,
        "the thread's conversion given back as it ended"
    );

    // A document's text alone passes the limit: refused before it is copied, or, taken, freed.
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
    // Another thread's conversion of the first document is refused, and the evaluation fails.
    assert_eq!(on_another_thread(first), Some("U1001".to_owned()));
    assert_eq!(jlens_documents_held(), one);
    // So is the conversion of a thread that asks what the document holds, which converts it as
    // an evaluation would: the error, not 0, which read as a document freed (0.40 #31).
    let asked = std::thread::spawn(move || reply(jlens_document_memory(first)));
    assert_eq!(asked.join().unwrap(), Err("U1001".to_owned()));
    assert_eq!(jlens_documents_held(), one);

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
