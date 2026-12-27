//! The C API of jlens (ADR 0021): the exports the Java package calls through Panama, kept free
//! of Java specifics so that other languages that call C could use them too.
//!
//! No Rust code dereferences a pointer it is given. Memory crosses the boundary in buffers
//! owned by Rust and known by handle ([`buffers`]): the host asks for a buffer of `n` bytes,
//! writes into it through the address Rust exposes, and passes the handle. A call back gets an
//! address too, of bytes that are Rust's and valid during the call: a key of the input
//! ([`source`]), the area of a host function's call ([`host`]).
//!
//! # Version
//!
//! The exports and what crosses in the buffers change from one version to the next with no
//! notice, so a host works with the library of its own version alone. It asks for
//! `jlens_version` before anything else, and refuses a library of another version, or an older
//! one, which lacks the export (0.41 #14).
//!
//! # Handles
//!
//! A handle is a `u64`, never 0, that names a live buffer or expression. It carries the
//! generation of its slot, so a handle that was freed stays unknown after its slot is reused:
//! using it, or freeing it twice, fails with `U2002` instead of reaching another object.
//! The tables of handles are global, since a virtual thread can move to another carrier thread
//! between two calls, and they are locked only to add or remove an entry, or to find one the
//! first time: each thread finds again the expression, document, options, bindings and scratch
//! buffer its evaluations use without the lock, in a cache of its own ([`handles`]), which
//! has every live one the thread found, however many (0.40 #45), and the buffers of an
//! evaluation's input as well (0.40 #48). The cache points to them and holds none: what is freed
//! goes at once, or when the evaluations that run with it return, whichever threads used it and
//! are idle since (0.40 #73). Only a thread's conversion of a document waits for that thread's
//! next call ([`documents`]).
//!
//! # Replies
//!
//! The exports that can fail return the handle of a new buffer, the reply, which the caller
//! reads and frees. Its first byte tells what follows:
//!
//! | Byte | Constant | What follows |
//! |---|---|---|
//! | 0 | [`REPLY_UNDEFINED`] | nothing: the result is undefined |
//! | 1 | [`REPLY_JSON`] | the result, as UTF-8 JSON text |
//! | 2 | [`REPLY_ERROR`] | the error envelope, as UTF-8 JSON text |
//! | 3 | [`REPLY_HANDLE`] | a handle, as 8 bytes little-endian |
//! | 4 | [`REPLY_VALUES`] | the result, as values ([`values`]) |
//!
//! The envelope is an object with the error's `code` and `message`, and, when the error has
//! them, `position`, `start`, `end` (the range of the expression's source), `token` and
//! `value`. Its offsets count UTF-16 code units, as `position` does in jsonata-js. The C API's
//! own failures use `U` codes: `U2001` for input that is not valid JSON (or not UTF-8),
//! `U2002` for an unknown or freed handle, `U2003` for an expression that is not UTF-8,
//! `U2004` for a panic, `U2005` for an argument that is not in its form (its `token` says
//! which: `options`, `read`, `reads`, `result`, `reader`, `functions`, `variables`, `values`,
//! `function`, `reply`, `audit`, `schema`, `sources`, `service`, `uses`, `renames`, `input`,
//! `flags` or `documents`), and `U1001` when a table of handles is full. A `U1001` with the token
//! `documents` is the refusal of the documents' memory limit ([`documents`]), before an
//! evaluation runs and once the threads have made what room they could: the host may make more,
//! as by freeing the documents it dropped, and call again. An unknown handle is reported
//! before anything wrong with what the other handles hold; those a buffer lists, once the list
//! is in its form. A reply handle of 0 means that no
//! buffer could be made for the reply. A reader that fails, or writes a level not in its form,
//! fails the evaluation with `U1004`.
//!
//! The evaluations also take a scratch buffer, which the host keeps from one evaluation to the
//! next, never using one on two threads at once. A reply that fits is written at its start, and
//! the export returns its length in the high 32 bits with the low 32 bits 0, which no handle
//! has: the host reads it with no further call, and frees nothing. A reply that does not fit, or
//! any reply when the scratch is 0 or unknown, comes in a buffer of its own, as above; so does
//! the reply of a panic (roadmap 0.26 #10). Such a reply takes the lock of the table of buffers
//! four times, made, asked its address and its length, and freed, where threads wait for one
//! another: a host whose replies are long keeps a scratch buffer as long as they are (0.40 #49).
//!
//! The scratch buffer may hold the evaluation's input too, which is read before the reply is
//! written: the JSON text ([`api::evaluate_into`], which takes the text's length), the levels
//! of the host's own values ([`source`]) or the list of the documents bound to variables
//! ([`api::evaluate_document_with`]). An evaluation whose input is there, or in another buffer
//! its thread found before, makes no buffer and takes the lock of no table; before, a buffer
//! made and freed for each input was four to six locks of the table of buffers an evaluation,
//! at which threads waited for one another (0.40 #48). A document is made from it too, with a
//! copy of the text there and no buffer ([`api::document_in`], 0.41 #14).
//!
//! # Objects
//!
//! Besides buffers, the host holds handles of expressions, options and documents, each freed
//! by its own export. Options are made once from JSON text, with the names of the WebAssembly
//! package's ([`api::options_new`]), and an evaluation takes their handle, or 0 for the
//! defaults. A document is JSON text parsed once, kept behind an `Arc` and converted once per
//! thread that evaluates against it ([`documents`]); it can be pruned to the fields that
//! [`api::reads`], [`api::union_reads`] or [`api::union_read`] give. An evaluation against a
//! document, or with no input, takes documents as variables too, by name, none of them copied
//! ([`api::evaluate_document_with`]).
//!
//! The host's own values can be the input too, read one level at a time as the evaluation
//! reaches them, through a function of the host that Rust calls back ([`source`]).
//!
//! Bindings hold variables and host functions, which Rust calls back too, and which can call
//! the functions they receive ([`host`]). A call's arguments and its reply cross in an area
//! of the call's own, at an address, not in buffers by handle, so that a call takes the lock
//! of no table (0.40 #47). An evaluation takes the bindings' handle, or 0 for none. An
//! error a host function failed with carries the number the host gave its exception, as
//! `hostException` in the envelope.
//!
//! An audited evaluation replies with its result, its error, its audit tree and the explanation
//! of it, all as values ([`audit`]).
//!
//! A schema, read from JSON Schema text, and a language service, made of a schema and the
//! variables and host functions declared to it, are objects by handle too. A service replies
//! with the diagnostics of an expression's text and with what a compiled expression uses of
//! its schemas, both as JSON; two of the latter answers are compared with no service
//! ([`schema`], ADR 0023). A host that uses neither pays their size in the library and nothing
//! else.
//!
//! # Panics
//!
//! A panic that unwinds out of an `extern "C"` function aborts the process, the JVM included.
//! Every export catches it ([`guarded`]): the exports that reply return a `U2004` error, the
//! others return 0. A panic is a bug in jlens.

use std::any::Any;
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

// Evaluation allocates for most of its work, and Windows' system allocator made the spike's
// large cases up to 2.7 times slower than on Linux (ADR 0021). `local_dynamic_tls`, since the
// library is loaded at run time, as the Python package's is (ADR 0014, amendment). mimalloc 2
// on every target (`Cargo.toml`).
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// The crate's other exception, for the one call that reads mimalloc's counters (0.40 #1).
#[allow(unsafe_code)]
pub mod allocator;
pub mod api;
pub mod audit;
pub mod buffers;
pub mod documents;
// The crate's first exception to `unsafe_code = "deny"`, for `#[unsafe(no_mangle)]` (ADR 0021).
#[allow(unsafe_code)]
pub mod exports;
pub mod handles;
pub mod host;
mod options;
mod owned;
pub mod schema;
pub mod source;
pub mod values;

/// The first byte of a reply whose result is undefined.
pub const REPLY_UNDEFINED: u8 = 0;
/// The first byte of a reply holding the result as JSON text.
pub const REPLY_JSON: u8 = 1;
/// The first byte of a reply holding an error envelope.
pub const REPLY_ERROR: u8 = 2;
/// The first byte of a reply holding a handle.
pub const REPLY_HANDLE: u8 = 3;
/// The first byte of a reply holding the result as values ([`values`]).
pub const REPLY_VALUES: u8 = 4;

/// The library's version, as `jlens_version` gives it: the major number from bit 32 up, the
/// minor one in the 16 bits below, the patch in the last 16.
pub const VERSION: u64 = number(env!("CARGO_PKG_VERSION_MAJOR")) << 32
    | number(env!("CARGO_PKG_VERSION_MINOR")) << 16
    | number(env!("CARGO_PKG_VERSION_PATCH"));

// The form has no place for a pre-release's name.
const _: () = assert!(env!("CARGO_PKG_VERSION_PRE").is_empty());

/// The number that the decimal digits of `text` write.
const fn number(text: &str) -> u64 {
    let digits = text.as_bytes();
    let mut number = 0;
    let mut i = 0;
    while i < digits.len() {
        number = number * 10 + (digits[i] - b'0') as u64;
        i += 1;
    }
    number
}

/// The library's version ([`VERSION`]).
pub fn version() -> u64 {
    VERSION
}

/// Runs `f`, and `fallback` with the panic's payload if `f` panics, so that no panic unwinds
/// into the caller of an export. First, this thread drops its conversions of the documents
/// freed since its last call; and as it begins and as it ends, some of the others when a thread
/// waits for room under the documents' memory limit ([`documents`]).
pub fn guarded<R>(fallback: impl FnOnce(Box<dyn Any + Send>) -> R, f: impl FnOnce() -> R) -> R {
    // Unwind safety: what a panic can leave half-done is the evaluation's own state, which is
    // dropped; the tables take their locks back from a poisoned mutex, and are never left in
    // the middle of an update.
    catch_unwind(AssertUnwindSafe(|| {
        note_own_stack();
        documents::sweep_if_freed();
        api::sweep_if_freed();
        documents::give_way();
        let result = f();
        documents::give_way();
        result
    }))
    .unwrap_or_else(fallback)
}

/// The fallback of the exports that do not reply: 0.
pub fn zero<R: Default>(_payload: Box<dyn Any + Send>) -> R {
    R::default()
}

/// Stack bytes a call back into the host needs left below it. The JVM needs its guard zones and
/// its shadow zone below the caller's frame, sized in 4 KiB units rounded up to the page size:
/// about 96 KiB with 4 KiB pages, 128 KiB with the 16 KiB pages of macOS on ARM, more than the
/// 128 KiB [`jlens_core::stack::grow`] keeps once the frames up to the call are counted. Then the
/// host's own code runs there (ADR 0021, the JAR of 0.25 #12).
pub(crate) const HOST_ROOM: usize = 256 * 1024;

thread_local! {
    /// This thread's own stack, as the exports found it: the address it ends at, and the
    /// highest address an export was called from. 0 and 0 before the first export.
    static OWN_STACK: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

/// Notes where this thread's own stack ends, from an export: the host calls in on that stack,
/// as [`upcall`] never runs it anywhere else.
#[inline]
fn note_own_stack() {
    let here = position();
    let (_, top) = OWN_STACK.get();
    if here > top {
        let end = jlens_core::stack::remaining().map_or(usize::MAX, |left| here - left);
        OWN_STACK.set((end, here));
    }
}

/// Calls the host back through `f`, when the caller runs on the thread's own stack with
/// [`HOST_ROOM`] left below it; `None`, without calling it, otherwise.
///
/// The host's code must run on the stack the host knows of. When an evaluation goes deep enough
/// for [`jlens_core::stack::grow`] to move it onto a segment of its own, or the thread's stack is
/// small, it ran the host on a segment too, below or above the bounds the JVM registered for the
/// thread: where the JVM calls into Java (linking the first call of a host function, loading a
/// class) it threw `StackOverflowError`, which the upcall cannot throw and the JVM ended with, and
/// a Java recursion ran into the segment's guard page, a fatal error (Linux, Windows; 0.40 #38).
pub(crate) fn upcall<R>(f: impl FnOnce() -> R) -> Option<R> {
    let (end, top) = OWN_STACK.get();
    let here = position();
    if here > top || here < end.saturating_add(HOST_ROOM) {
        return None;
    }
    #[cfg(windows)]
    commit_below();
    Some(f())
}

/// Stack bytes [`commit_below`] commits.
#[cfg(windows)]
const COMMITTED: usize = 64 * 1024;

/// Commits [`COMMITTED`] bytes of the stack below the caller, page by page. Windows commits a
/// thread's stack as it is touched in order, through a guard page below the part committed; a
/// write further down is an access violation. Entering Java, the JVM writes once to the last page
/// of its shadow zone, 32 KiB below the stack pointer, assuming its own frames committed that far
/// ahead; the library's frames between the last Java frame and the call back commit only as deep
/// as they went, so a call back made less than 32 KiB above that depth ended the JVM, on a thread
/// that had not been that deep before (0.40 #38). The frame of an array is probed one page at a
/// time, which commits it; left uninitialized, it costs no write.
#[cfg(windows)]
#[inline(never)]
fn commit_below() {
    let pages = std::mem::MaybeUninit::<[u8; COMMITTED]>::uninit();
    std::hint::black_box(&pages);
}

/// The message of a call back that [`upcall`] refused, for `what` (such as "to read the input").
pub(crate) fn no_room(what: &str) -> String {
    format!(
        "less than {} KiB of the thread's stack is left {what}: evaluate on a thread with a \
         larger stack, or nest less deeply",
        HOST_ROOM / 1024
    )
}

/// The address of a local, about the stack pointer.
#[inline(always)]
fn position() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}
