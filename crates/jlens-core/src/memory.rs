//! The linear memory of a WebAssembly module, grown ahead of its allocator (0.41 #13).
//!
//! The standard library's allocator asks the engine for the pages it lacks and no more: 64 KiB at a
//! time, for the small blocks that values are made of. Once a module's memory is past 64 MiB, V8
//! collects the application's whole heap at each `memory.grow`, whatever it asks for: the first
//! `evaluateJson` of 30 MB took 29 s, some 3,400 of them, and the next one 0.6 s.
//!
//! So what makes values calls [`grow_ahead`] now and then. An allocator that grew the memory ahead
//! by itself would be `unsafe` code, which jlens has none of.

/// Grows the memory ahead of the allocator, when it has grown since the last call: by a quarter, at
/// least 1 MiB and at most 128, which the allocator then gives without asking the engine. For
/// what may allocate many small blocks to call every few of them; it costs a comparison when the
/// memory has not grown, and nothing on native targets, where it does nothing.
#[inline]
pub fn grow_ahead() {
    #[cfg(target_arch = "wasm32")]
    if wasm::pages() != wasm::SEEN.get() {
        wasm::grow();
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::cell::Cell;

    const PAGE: usize = 64 * 1024;

    /// The pages a 32-bit address space holds.
    const MOST: usize = 1 << 16;

    thread_local! {
        /// The pages the memory had at the last look, none before the first.
        pub(super) static SEEN: Cell<usize> = const { Cell::new(0) };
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
        let more = (pages / 4).clamp(16, 2048).min((MOST - pages) / 2);
        let mut block = Vec::<u8>::new();
        let _ = block.try_reserve_exact(more * PAGE);
        // For the allocation not to be optimized away, as one that nothing uses may be.
        std::hint::black_box(&block);
        drop(block);
        SEEN.set(self::pages());
    }
}
