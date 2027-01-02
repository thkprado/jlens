//! The linear memory of a WebAssembly module, grown ahead of its allocator (0.41 #13).
//!
//! The standard library's allocator asks the engine for the pages it lacks and no more: 64 KiB at a
//! time, for the small blocks that values are made of. Once a module's memory is past 64 MiB, V8
//! collects the application's whole heap at each `memory.grow`, whatever it asks for: the first
//! `evaluateJson` of 30 MB took 29 s, some 3,400 of them, and the next one 0.6 s.
//!
//! So what makes values calls [`grow_ahead`] now and then. An allocator that grew the memory ahead
//! by itself would be `unsafe` code, which jlens has none of.
//!
//! That collection is also what frees the objects that an application lets go of without `free()`, its
//! documents, expressions and language services: each is a few bytes to V8, which has no other reason
//! to collect them soon. With the memory a quarter larger before each collection, 48,000 messages of
//! 65 KB, each read into a document, left it at 2.1 GB, where growing by 64 KiB had left it at 0.15
//! (0.41.1 #2). So what frees such an object says how much it held (`let_go`). Once a quarter of the
//! memory was let go of since it last grew, the collections find as much room as growing by a quarter
//! gives, and it grows by 1 MiB. So it is in Node.js 20 to 24 and in Safari; Node.js 26, Edge and Firefox
//! collect once the memory has about doubled, however it grows.

/// Grows the memory ahead of the allocator, when it has grown since the last call: by a quarter, at
/// least 1 MiB and at most 128, which the allocator then gives without asking the engine. In jlens's
/// own package, by 1 MiB while the application lets go of as much without `free()`, and from there by
/// twice as much each time. For what may allocate many small blocks to call every few of them; it
/// costs a comparison when the memory has not grown, and nothing on native targets, where it does
/// nothing.
#[inline]
pub fn grow_ahead() {
    #[cfg(target_arch = "wasm32")]
    if wasm::pages() != wasm::SEEN.get() {
        wasm::grow();
    }
}

/// Says that an object of the application's is about to be freed, by its `free()` or by the engine's
/// collector, and about how many bytes it holds, for [`grow_ahead`]; not what a call makes and frees
/// itself. `size` may take a walk: it is asked only while it may change how the memory grows next.
///
/// For the WebAssembly package, whose objects these are.
#[doc(hidden)]
#[inline]
pub fn let_go(size: impl FnOnce() -> usize) {
    #[cfg(target_arch = "wasm32")]
    {
        let left = wasm::LEFT.get();
        if left > 0 {
            wasm::LEFT.set(left.saturating_sub(size()));
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = size;
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::Cell;

    const PAGE: usize = 64 * 1024;

    /// The pages a 32-bit address space holds.
    const MOST: usize = 1 << 16;

    /// The fewest pages it grows by: of 1, 4 and 16, these took the fewest collections for as much
    /// memory in the end, for documents of 65 KB of text let go of, each of which takes half of them.
    const LEAST: usize = 16;

    thread_local! {
        /// The pages the memory had at the last look, none before the first.
        pub(super) static SEEN: Cell<usize> = const { Cell::new(0) };
        /// The pages it last grew by.
        static STEP: Cell<usize> = const { Cell::new(MOST) };
        /// The bytes still to be let go of for it to grow by the fewest.
        pub(super) static LEFT: Cell<usize> = const { Cell::new(LEAST * PAGE) };
    }

    #[inline(always)]
    pub(super) fn pages() -> usize {
        core::arch::wasm32::memory_size::<0>()
    }

    /// Allocates a block of the pages to grow by, and frees it: the allocator, which gives no
    /// page back, merges it with the free room at the end of the memory. A block it cannot have
    /// changes nothing.
    #[cold]
    #[inline(never)]
    pub(super) fn grow() {
        let pages = pages();
        if SEEN.replace(pages) == 0 {
            // The module's own, which holds an application's rules without growing.
            return;
        }
        let quarter = (pages / 4).clamp(LEAST, 2048);
        let step = match LEFT.replace(quarter * PAGE) {
            0 => LEAST,
            _ => (2 * STEP.get()).min(quarter),
        };
        STEP.set(step);
        let more = step.min((MOST - pages) / 2);
        let mut block = Vec::<u8>::new();
        let _ = block.try_reserve_exact(more * PAGE);
        // For the allocation not to be optimized away, as one that nothing uses may be.
        std::hint::black_box(&block);
        drop(block);
        SEEN.set(self::pages());
    }
}
