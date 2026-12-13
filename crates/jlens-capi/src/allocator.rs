//! The native memory the library holds: what mimalloc, its allocator, has committed from the
//! operating system, now and at most since the library was loaded (0.40 #1).
//!
//! The crate's second exception to `unsafe_code = "deny"` (ADR 0021, amended by 0.40 #1): the
//! one call to `mi_process_info`, a C function, which takes eight optional pointers and writes
//! a number through each that is not null. Only the two counters of committed memory are asked
//! for; `tests/no_unsafe.rs` checks that nothing else here is `unsafe`.
//!
//! mimalloc keeps these counters whether or not it is built with statistics (`MI_STAT`), one
//! atomic addition when it commits or decommits memory from the operating system, not at each
//! allocation, so they cost the evaluation nothing. Memory that mimalloc keeps for its next
//! allocations, freed by jlens but not yet returned, still counts. On Windows `mi_process_info`
//! gives the operating system's commit of the whole process instead, the host's memory included
//! (found by 0.40 #21); elsewhere it is mimalloc's count of the memory it made writable, which
//! the kernel may not have backed yet.

/// The native memory the library's allocator holds, in bytes: committed now, and at most.
pub fn native_memory() -> (usize, usize) {
    let (mut current, mut peak) = (0usize, 0usize);
    let null = std::ptr::null_mut();
    // SAFETY: every pointer is null or points to a `usize` that lives through the call, as the
    // function's contract asks; it does not keep them.
    unsafe {
        libmimalloc_sys::mi_process_info(
            null,
            null,
            null,
            null,
            null,
            &mut current,
            &mut peak,
            null,
        )
    };
    (current, peak)
}

/// The native memory the library's allocator holds now, in bytes.
pub fn current() -> u64 {
    native_memory().0 as u64
}

/// The most native memory the library's allocator has held, in bytes.
pub fn peak() -> u64 {
    native_memory().1 as u64
}
