//! The allocator's count of native memory follows what the library holds (0.40 #21, 0.41 #5): a
//! test binary of its own, so that no other test's memory is counted with it.
//!
//! mimalloc 2 counted an arena whole when it reserved it where the system overcommits (Linux,
//! macOS), 1 GiB from the first allocation on, and a segment of 32 MiB at a time on Windows.
//! mimalloc 3.7 counts what it hands out, by regions of 64 KiB.

use jlens_capi::buffers;
use jlens_capi::exports::*;
use jlens_capi::{REPLY_HANDLE, REPLY_JSON};

const MIB: u64 = 1024 * 1024;

/// The bytes document `document` holds, as `jlens_document_memory` replies them.
fn memory(document: u64) -> u64 {
    let reply = buffers::take(jlens_document_memory(document)).expect("a reply");
    assert_eq!(reply[0], REPLY_JSON, "{reply:?}");
    std::str::from_utf8(&reply[1..]).unwrap().parse().unwrap()
}

#[test]
fn a_small_document_holds_little() {
    let mut text = String::from("[");
    for i in 0..1_000 {
        text.push_str(&format!(r#"{{"id": {i}, "name": "item {i}"}},"#));
    }
    text.push_str("{}]");
    let buffer = buffers::insert(text.into_bytes());
    let reply = buffers::take(jlens_document_new(buffer, 0, 0)).expect("a reply");
    assert_eq!(jlens_buffer_free(buffer), 1);
    assert_eq!(reply[0], REPLY_HANDLE, "{reply:?}");
    let document = u64::from_le_bytes(reply[1..].try_into().unwrap());
    let held = memory(document);
    let current = jlens_native_memory();
    assert!(current >= held, "{current} {held}");
    // Some 8 MiB: less than any step of mimalloc 2's.
    let peak = jlens_native_memory_peak();
    assert!(peak < 32 * MIB, "{} MiB", peak / MIB);
    assert!(current <= peak);
    assert_eq!(jlens_document_free(document), 1);
}
