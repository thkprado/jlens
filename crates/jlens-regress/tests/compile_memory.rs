//! jlens-regress: the memory compiling a pattern takes, counted by this binary's allocator. One
//! test runs every pattern, so that nothing else allocates meanwhile.

use regress::Regex;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: each call goes to the system's allocator as it is; only the sizes are counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
        PEAK.fetch_max(live, Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const MIB: usize = 1 << 20;

/// Compiles `pattern` and returns the result, the bytes held at the peak, and those the compiled
/// pattern keeps.
fn compile(pattern: &str, flags: &str) -> (Result<Regex, regress::Error>, usize, usize) {
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    let compiled = Regex::with_flags(pattern, flags);
    (
        compiled,
        PEAK.load(Relaxed) - before,
        LIVE.load(Relaxed) - before,
    )
}

#[test]
fn compiling_holds_memory_in_proportion_to_the_pattern() {
    // The properties' intervals in one class: 741 for each `\p{C}`, merged as they come (47 MB
    // when they waited for the class's end).
    for (piece, flags) in [
        (r"\p{C}", "u"),
        (r"\P{C}", "u"),
        (r"\p{C}", "v"),
        (r"\W", "ui"),
    ] {
        let (re, peak, _) = compile(&format!("[{}]", piece.repeat(3_000)), flags);
        assert!(re.is_ok(), "[{piece}…]/{flags}");
        assert!(peak < MIB, "[{piece}…]/{flags}: {peak} bytes");
    }

    // The same class again and again is held once (24 MB when each had its own intervals).
    for (piece, flags) in [
        (r"\p{C}", "u"),
        (r"\P{L}", "v"),
        (r"[^\p{C}a]", "u"),
        (r"[\p{C}\q{ab}]", "v"),
        (r"\p{C}*", "u"),
    ] {
        let pattern = piece.repeat(3_000);
        let (re, peak, kept) = compile(&pattern, flags);
        assert!(re.is_ok(), "{piece}…/{flags}");
        assert!(peak < 2 * MIB, "{piece}…/{flags}: {peak} bytes");
        assert!(kept < MIB / 2, "{piece}…/{flags}: {kept} bytes kept");
    }

    // The names of 5,000 groups below 250 others share their paths (20 MB when each had one).
    let names: String = (0..5_000).map(|i| format!("(?<a{i}>)")).collect();
    let pattern = format!("{}{names}{}", "(?:".repeat(250), ")".repeat(250));
    let (re, peak, _) = compile(&pattern, "");
    assert!(re.is_ok());
    assert!(peak < 3 * MIB, "names: {peak} bytes");

    // Past the 65,535 groups allowed, the rest of the pattern is not read.
    let (at_limit, _, _) = compile(&"()".repeat(65_535), "");
    assert!(at_limit.is_ok());
    let (error, peak, _) = compile(&"()".repeat(65_536), "");
    assert_eq!(
        error.unwrap_err().text,
        "Capture group count limit exceeded"
    );
    assert!(peak < MIB / 4, "groups: {peak} bytes");

    // Different classes hold their own intervals, 5.8 KB each, twice until the end.
    let classes: String = (0..300)
        .map(|i| {
            let c = |first: u32| char::from_u32(first + i).unwrap();
            format!("[\\p{{C}}{}{}]", c(0x4e00), c(0x20000))
        })
        .collect();
    let (re, peak, kept) = compile(&classes, "u");
    assert!(re.is_ok());
    assert!(peak < 4 * MIB, "classes: {peak} bytes");
    assert!(kept < 2 * MIB, "classes: {kept} bytes kept");
}
