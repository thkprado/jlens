//! The native memory the library holds: what mimalloc, its allocator, has committed from the
//! operating system, now and at most since the library was loaded (0.40 #1).
//!
//! The crate's second exception to `unsafe_code = "deny"` (ADR 0021, amended by 0.40 #1 and
//! #23): one call to a C function of mimalloc's on each platform. Outside Windows it is
//! `mi_process_info`, which takes eight optional pointers and writes a number through each that
//! is not null; only the two counters of committed memory are asked for. On Windows, where
//! `mi_process_info` gives the operating system's commit of the whole process instead, the
//! host's memory included (found by 0.40 #21), it is `mi_stats_get` (0.40 #23), declared here,
//! which copies mimalloc's statistics into a structure whose size and version the caller sets,
//! and refuses, writing nothing, when they are not the ones it was built with.
//! `tests/no_unsafe.rs` checks that nothing else here is `unsafe`.
//!
//! mimalloc keeps the count of committed memory whether or not it is built with statistics
//! (`MI_STAT`), one atomic addition when it commits or decommits memory from the operating
//! system, not at each allocation, so it costs the evaluation nothing. Memory that mimalloc
//! keeps for its next allocations, freed by jlens but not yet returned, still counts. It is the
//! memory mimalloc made writable, which the kernel may not have backed yet. It raises the peak
//! after it adds to the count, so a read while another thread commits memory may find the peak
//! behind: the peak given is never below the count read with it.
//!
//! Every target builds mimalloc 2 (0.40 #39). On Windows it commits a segment of 32 MiB whole
//! (a later thread's first as it fills), so the count starts at 32 MiB and grows in such steps;
//! and it takes a segment freed while partly committed out of the count at once, though it
//! decommits it only at a later purge, so the count may read below what the process still has
//! committed for the library (measured: 64 MiB counted with 190 MiB committed, after threads
//! that converted a document ended). With segments committed as their pages are used
//! (`eager_commit` 0) the count drifts above the process's, so that default is not changed.

/// The native memory the library's allocator holds, in bytes: committed now, and at most.
#[cfg(not(windows))]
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
    (current, peak.max(current))
}

/// mimalloc 2's `mi_stats_t` (`mimalloc-stats.h`, `MI_STAT_VERSION` 4), which every target
/// builds (0.40 #39): its header, the counts before `committed`, `committed`, and the rest as
/// words.
#[cfg(windows)]
#[repr(C)]
#[allow(dead_code, reason = "laid out as mimalloc's; only `committed` is read")]
struct Stats {
    size: usize,
    version: usize,
    pages: Count,
    reserved: Count,
    committed: Count,
    rest: [i64; Stats::REST],
}

/// One of mimalloc's `mi_stat_count_t`.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
#[allow(dead_code, reason = "laid out as mimalloc's; `total` is not read")]
struct Count {
    total: i64,
    peak: i64,
    current: i64,
}

#[cfg(windows)]
impl Stats {
    /// The version of the structure, which mimalloc checks with its size.
    const VERSION: usize = 4;
    /// The structure's words after `committed`: 13 counts and 20 counters, 4 + 4 reserved,
    /// and 74 + 74 counts by size, less the three counts declared.
    const REST: usize = (13 * 3 + 20 + 4 * 3 + 4 + (74 + 74) * 3) - 3 * 3;
}

#[cfg(windows)]
unsafe extern "C" {
    /// mimalloc's statistics of the process, copied into `stats`;
    /// false, with nothing written, when its size or version is not mimalloc's.
    fn mi_stats_get(stats: *mut Stats) -> bool;
}

/// The native memory the library's allocator holds, in bytes: committed now, and at most.
#[cfg(windows)]
pub fn native_memory() -> (usize, usize) {
    let mut stats = Stats {
        size: size_of::<Stats>(),
        version: Stats::VERSION,
        pages: Count::default(),
        reserved: Count::default(),
        committed: Count::default(),
        rest: [0; Stats::REST],
    };
    // SAFETY: the pointer is to a structure laid out as mimalloc's `mi_stats_t`, which lives
    // through the call; mimalloc writes it only when its size and version match, and does not
    // keep the pointer.
    let read = unsafe { mi_stats_get(&mut stats) };
    if !read {
        return (0, 0);
    }
    let bytes = |count: i64| usize::try_from(count).unwrap_or(0);
    let current = bytes(stats.committed.current);
    (current, bytes(stats.committed.peak).max(current))
}

/// The native memory the library's allocator holds now, in bytes.
pub fn current() -> u64 {
    native_memory().0 as u64
}

/// The most native memory the library's allocator has held, in bytes.
pub fn peak() -> u64 {
    native_memory().1 as u64
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The structure has the size of mimalloc's, which `mi_stats_get` checks.
    #[test]
    fn stats_have_mimallocs_size() {
        assert_eq!(size_of::<Stats>(), 4_168);
        assert_eq!(std::mem::offset_of!(Stats, committed), 64);
    }

    /// mimalloc takes the structure: when it refuses one, it writes nothing and the count is 0.
    #[test]
    fn mimalloc_takes_the_stats() {
        let _held = vec![1u8; 1 << 20];
        let (current, peak) = native_memory();
        assert!(current >= 1 << 20, "{current}");
        assert!(peak >= current, "{peak} {current}");
        // The test binary's own memory, far less than the process's commit.
        assert!(current < 256 << 20, "{current}");
    }

    /// Read while other threads commit memory, the peak is never below the count.
    #[test]
    fn the_peak_is_at_least_the_count() {
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    // More at each turn, so that the peak keeps rising.
                    for blocks in 1..=24 {
                        drop(vec![vec![1u8; 1 << 20]; blocks]);
                    }
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                });
            }
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let (current, peak) = native_memory();
                assert!(peak >= current, "{peak} {current}");
            }
        });
    }
}
