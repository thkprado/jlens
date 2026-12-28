//! The native memory the library holds: what mimalloc, its allocator, has committed from the
//! operating system, now and at most since the library was loaded (0.40 #1).
//!
//! It is read in the text that mimalloc writes of its statistics, which its crate gives by a
//! safe function (0.41 #5): some 60 µs, for a count that a host asks for now and then and an
//! evaluation never does. `mi_process_info`, a call to C, would take one, but on Windows and
//! macOS it gives the operating system's count of the whole process, the host's memory included.
//!
//! mimalloc counts the memory it commits by an atomic addition when it takes memory from the
//! operating system or gives it back, not at each allocation, so it costs the evaluation
//! nothing. Memory that mimalloc keeps for its next allocations, freed by jlens but not yet
//! returned, still counts. Where the system commits memory as it is first written (Linux,
//! macOS), mimalloc counts what it has handed out, by regions of 64 KiB, of which the kernel may
//! have backed a part. It raises the peak after it adds to the count, so a read while another
//! thread commits memory may find the peak behind: the peak given is never below the count read
//! with it.

use serde::Deserialize;

/// Has mimalloc ask Linux for no large pages, unless `MIMALLOC_ALLOW_THP=1` in the process's
/// environment asks for them (0.41 #5). To be called before the library allocates, as mimalloc
/// asks for them where it maps an arena, by this option.
///
/// mimalloc 3.7 asks for all its arenas, and where the system gives large pages to those who ask
/// (`madvise`, Ubuntu's setting), a thread that writes a part of 2 MiB then holds them whole: 200
/// threads that each made documents of 20 KB held 600 MB, and hold 135 without them. mimalloc 2,
/// which asked past a thread's first segments alone, held 170. They make the first conversion of
/// a text of some MB a tenth to a third shorter, which an application of such texts and few
/// threads may prefer. Set here, and not by `MIMALLOC_ALLOW_THP=0` or the feature `no_thp`, which
/// take them from the whole process, the host's memory included (`PR_SET_THP_DISABLE`), and not
/// by a define of mimalloc's build, which a build from elsewhere would not have.
pub(crate) fn ask_for_no_large_pages() {
    use mimalloc::sys::mi_option_allow_thp;
    // 2 is mimalloc's default: 0 and 1 are the application's.
    if cfg!(target_os = "linux") && mimalloc::option_get(mi_option_allow_thp) == 2 {
        mimalloc::option_set(mi_option_allow_thp, 0);
    }
}

/// What is read of mimalloc's statistics.
#[derive(Deserialize)]
struct Stats {
    committed: Count,
}

/// A quantity's count in mimalloc's statistics.
#[derive(Deserialize)]
struct Count {
    current: i64,
    peak: i64,
}

/// The native memory the library's allocator holds, in bytes: committed now, and at most. Both
/// are 0 when mimalloc has no memory left for its statistics' text.
pub fn native_memory() -> (usize, usize) {
    mimalloc::stats_json().map_or((0, 0), |text| committed(&text))
}

/// The count of committed memory in the text of mimalloc's statistics, and its peak: 0 where the
/// text has none. While mimalloc reserves a region, its count is below zero for a moment.
fn committed(text: &str) -> (usize, usize) {
    let Ok(Stats { committed }) = serde_json::from_str(text) else {
        return (0, 0);
    };
    let bytes = |count: i64| usize::try_from(count).unwrap_or(0);
    let current = bytes(committed.current);
    (current, bytes(committed.peak).max(current))
}

/// The native memory the library's allocator holds now, in bytes.
pub fn current() -> u64 {
    native_memory().0 as u64
}

/// The most native memory the library's allocator has held, in bytes.
pub fn peak() -> u64 {
    native_memory().1 as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text of the mimalloc that is built has the count, which holds what is allocated.
    #[test]
    fn mimallocs_text_has_the_count() {
        let held = std::hint::black_box(vec![1u8; 1 << 20]);
        let (current, peak) = native_memory();
        assert!(current >= held.len(), "{current}");
        assert!(peak >= current, "{peak} {current}");
        // The test binary's own memory, far less than the process's commit.
        assert!(current < 256 << 20, "{current}");
    }

    #[test]
    fn a_text_without_the_count_reads_none() {
        let text =
            |committed: &str| format!(r#"{{"pages": {{"current": 7}}{committed}, "reset": 0}}"#);
        let read = |count: &str| committed(&text(&format!(r#", "committed": {count}"#)));
        assert_eq!(read(r#"{"total": 5, "peak": 4, "current": 3}"#), (3, 4));
        assert_eq!(read(r#"{"total": 5, "peak": 3, "current": 4}"#), (4, 4));
        assert_eq!(read(r#"{"total": 5, "peak": 4, "current": -3}"#), (0, 4));
        assert_eq!(read("4"), (0, 0));
        assert_eq!(committed(&text("")), (0, 0));
        assert_eq!(committed(""), (0, 0));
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
