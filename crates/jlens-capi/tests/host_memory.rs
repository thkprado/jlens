//! The native memory that a call of a host function takes beside its values (0.41 #15): a test
//! binary of its own, since the allocator's peak is the process's and no other test's may count
//! in it.
//!
//! An argument was made a `serde_json::Value`, 72 bytes for each number, then written, then
//! copied to the call's area: ten million numbers, 80 MB as they are, took 1.3 GB. And each error
//! of a function that a host function called was kept until the outermost host function returned,
//! caught or not.

use jlens_capi::exports::*;
use jlens_capi::{REPLY_ERROR, REPLY_HANDLE, REPLY_JSON, REPLY_UNDEFINED, buffers, host};

const MIB: u64 = 1024 * 1024;

/// The numbers of the large values: 16 bytes each in the evaluation, and 9 as written.
const NUMBERS: usize = 4_000_000;

/// The most that [`NUMBERS`] may raise the peak, in MiB, as an argument or a result: 34 as
/// written, in a vector that doubles, so 96 while its bytes move to their last place, and the
/// 64 of an arena, which the allocator's count takes whole where the system overcommits. They
/// raised it by 385, and by 92 now, on Windows.
const WRITTEN: u64 = 192;

/// The errors that `$catch` catches, each with a message of 200,000 bytes.
const CAUGHT: usize = 500;

const FUNCTIONS: &[u8] =
    br#"[{"name": "nothing"}, {"name": "drop", "arity": 1}, {"name": "catch", "arity": 1}]"#;

extern "C" fn function(_: u64, index: u32, frame: u64, _: usize, _: usize, _: usize) -> u64 {
    // The status of a call of the function it was given.
    let called = || {
        let replied = jlens_call(frame, 0, 0);
        assert_eq!(replied as u32, 0, "a length, not a handle");
        host::with_area(frame, |area| area[0]).expect("the call's area")
    };
    match index {
        // $nothing(...)
        0 => {}
        // $drop($f): $f(), its result dropped
        1 => assert_ne!(called(), REPLY_ERROR),
        // $catch($f): $f() many times, its errors caught
        _ => {
            for _ in 0..CAUGHT {
                assert_eq!(called(), REPLY_ERROR);
            }
        }
    }
    host::with_area(frame, |area| area[0] = REPLY_UNDEFINED).expect("the call's area");
    1
}

/// The bytes of an export's reply after its status, which is `status`.
fn reply(handle: u64, status: u8) -> Vec<u8> {
    let mut bytes = buffers::take(handle).expect("a reply");
    let text = String::from_utf8_lossy(&bytes);
    assert_eq!(bytes[0], status, "{}", &text[..text.len().min(300)]);
    bytes.remove(0);
    bytes
}

/// The handle that an export replied with.
fn made(handle: u64) -> u64 {
    u64::from_le_bytes(reply(handle, REPLY_HANDLE).try_into().unwrap())
}

#[test]
fn a_host_function_s_call_takes_little_beside_its_values() {
    let functions = buffers::insert(FUNCTIONS.to_vec());
    let bindings = made(jlens_bindings_new(functions, 0, Some(function), 0));
    assert_eq!(jlens_buffer_free(functions), 1);
    // Evaluates `source`, whose result is 1: the process's peak after it, in MiB.
    let peak = |source: &str| {
        let text = buffers::insert(source.as_bytes().to_vec());
        let expression = made(jlens_compile(text));
        assert_eq!(jlens_buffer_free(text), 1);
        let result = jlens_evaluate(expression, 0, 0, bindings, 0, 0, 0);
        assert_eq!(reply(result, REPLY_JSON), b"1", "{source}");
        assert_eq!(jlens_expression_free(expression), 1);
        jlens_native_memory_peak() / MIB
    };
    // The function alone, then 100 MB of messages, of which the last few are kept.
    let message = "$m := $pad('', 200000, 'x')";
    let idle = peak(&format!("({message}; $drop(function() {{ $m }}); 1)"));
    let caught = peak(&format!(
        "({message}; $catch(function() {{ $error($m) }}); 1)"
    )) - idle;
    assert!(caught <= 64, "{caught} MiB for the errors caught");
    // The values alone, then given to a host function, and then the result of one that it calls:
    // the peak only grows, so the bound holds for each.
    let numbers = format!("$n := [1..{NUMBERS}]");
    let values = peak(&format!("({numbers}; $count($n) > 0 ? 1)"));
    let argument = peak(&format!("({numbers}; $nothing($n); 1)")) - values;
    assert!(argument <= WRITTEN, "{argument} MiB for an argument");
    let result = peak(&format!("({numbers}; $drop(function() {{ $n }}); 1)")) - values;
    assert!(result <= WRITTEN, "{result} MiB for a result");
    assert_eq!(jlens_bindings_free(bindings), 1);
}
