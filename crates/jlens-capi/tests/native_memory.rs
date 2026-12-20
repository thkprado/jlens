//! The allocator's count of native memory follows what the library holds (0.40 #21): a test
//! binary of its own, so that no other test's memory is counted with it.
//!
//! Where the system overcommits (Linux, macOS), mimalloc commits each arena whole when it
//! reserves it, so with its arenas of 1 GiB the count read 1 GiB from the first allocation on;
//! the workspace's `.cargo/config.toml` builds it with arenas of 64 MiB there. On Windows,
//! where mimalloc 2 commits a segment of 32 MiB at a time (0.40 #39), its count is read by
//! `mi_stats_get` (0.40 #23), since `mi_process_info` gives the operating system's commit of
//! the whole process there.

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
fn a_small_document_holds_far_less_than_an_arena() {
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
    // mimalloc's own arena was 1 GiB; jlens's is 64 MiB.
    assert!(current < 256 * MIB, "{} MiB", current / MIB);
    assert!(jlens_native_memory_peak() < 256 * MIB);
    assert_eq!(jlens_document_free(document), 1);
}
