//! The native memory that idle threads keep of what others freed (0.40 #73): a test binary of its
//! own, since the allocator's peak is the process's and no other test's may count in it.
//!
//! A thread finds again, in a cache of its own, the expressions, bindings and options it used.
//! The cache held them, freed or not, until the thread's next call: each thread of a pool that
//! went idle held all it had used, which the application had closed since. `api.rs` looks at one
//! object of each kind; this test looks at the memory.

// An `extern` function is an `Fn` only since Rust 1.101, and jlens supports 1.88: the closures
// around the exports stay.
#![allow(clippy::redundant_closure)]

use std::sync::mpsc;

use jlens_capi::exports::*;
use jlens_capi::values::{OBJECT, STRING};
use jlens_capi::{REPLY_HANDLE, REPLY_JSON, buffers};

const MIB: u64 = 1024 * 1024;

/// The threads of the pool, each idle once it has used its bindings.
const THREADS: usize = 8;

/// The bindings that each thread uses, of 2 MiB each.
const BINDINGS: usize = 16;

/// The most that the peak may grow from the first idle thread to the last. Each thread keeping
/// its own made it grow by 260 MiB; now it grows by 38 on Windows, the room that the allocator
/// keeps for each thread, and by none elsewhere, where the allocator counts whole arenas of 64.
const BOUND: u64 = 128 * MIB;

/// The reply of an export, freed: its bytes after the status, which is `status`.
fn reply(handle: u64, status: u8) -> Vec<u8> {
    let mut bytes = buffers::take(handle).expect("a reply");
    assert_eq!(
        bytes.remove(0),
        status,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    bytes
}

/// Calls `export`, which replies with a handle, with a buffer that holds `bytes`.
fn made(bytes: Vec<u8>, export: impl FnOnce(u64) -> u64) -> u64 {
    let buffer = buffers::insert(bytes);
    let handle = reply(export(buffer), REPLY_HANDLE);
    assert_eq!(jlens_buffer_free(buffer), 1);
    u64::from_le_bytes(handle.try_into().unwrap())
}

/// Bindings with a variable `$t`, a text of 2 MiB.
fn bindings() -> u64 {
    let text = vec![b'x'; 2 * MIB as usize];
    // One field: its value, then its key, the first one, written out.
    let mut variables = vec![OBJECT];
    variables.extend(1u32.to_le_bytes());
    variables.push(STRING);
    variables.extend((text.len() as u32).to_le_bytes());
    variables.extend(text);
    variables.extend(0u32.to_le_bytes());
    variables.extend(1u32.to_le_bytes());
    variables.push(b't');
    made(variables, |variables| {
        jlens_bindings_new(0, variables, None, 0)
    })
}

#[test]
fn the_idle_threads_of_a_pool_hold_nothing_that_others_freed() {
    let expression = made(b"$exists($t)".to_vec(), |source| jlens_compile(source));
    let peaks: Vec<u64> = std::thread::scope(|scope| {
        // The pool first, and channels that allocate no more: a block made between the bindings
        // and kept would keep the allocator from giving back the 32 MiB around it.
        let pool: Vec<_> = (0..THREADS)
            .map(|_| {
                let (work, works) = mpsc::sync_channel::<u64>(1);
                let (used, uses) = mpsc::sync_channel::<Vec<u8>>(1);
                scope.spawn(move || {
                    for bindings in works {
                        let result = jlens_evaluate(expression, 0, 0, bindings, 0, 0, 0);
                        used.send(reply(result, REPLY_JSON)).unwrap();
                    }
                });
                (work, uses)
            })
            .collect();
        // Each thread in turn uses bindings of its own, and then waits for more work, which does
        // not come, until the pool ends.
        pool.iter()
            .map(|(work, uses)| {
                let used: Vec<u64> = (0..BINDINGS).map(|_| bindings()).collect();
                for &bindings in &used {
                    work.send(bindings).unwrap();
                    assert_eq!(uses.recv().unwrap(), b"true");
                }
                for bindings in used {
                    assert_eq!(jlens_bindings_free(bindings), 1);
                }
                jlens_native_memory_peak()
            })
            .collect()
    });
    assert_eq!(jlens_expression_free(expression), 1);
    let mib: Vec<u64> = peaks.iter().map(|peak| peak / MIB).collect();
    assert!(peaks[THREADS - 1] - peaks[0] <= BOUND, "MiB: {mib:?}");
}
