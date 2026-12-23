//! Stack headroom checks, so that deep recursion fails with `D1011` instead of overflowing the
//! stack.
//!
//! On native targets the evaluator grows the stack on demand ([`stacker`]). WebAssembly has a
//! fixed stack, and an overflow there traps and leaves the module instance unusable, so the
//! recursive parts of jlens stop while some headroom is left.
//!
//! Crates that walk syntax trees recursively (such as `jlens-schema`) use the same helpers.

/// Stack bytes that must remain free when entering a recursive step.
#[cfg(target_arch = "wasm32")]
const RED_ZONE: usize = 128 * 1024;

/// Whether the stack is close to exhaustion. Only meaningful on WebAssembly; native targets
/// grow the stack instead and always return `false`. There, it also looks at the stack of the
/// engine that runs the module, once its host has told how (`watch_engine`).
#[inline]
pub fn exhausted() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        // rustc links wasm32 modules with `--stack-first`: the stack occupies the start of
        // linear memory and grows down towards address 0, so the address of a local is the
        // space left.
        let position = position();
        position < engine::looked() && engine::short(position)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

#[cfg(target_arch = "wasm32")]
pub use engine::{Entry, watch_engine};

/// The stack of the engine that runs the module (0.40 #53). A WebAssembly function has a frame on
/// it besides what it keeps in linear memory, no instruction tells how much of it is left, and
/// past its end the engine throws an exception through the module: no destructor runs, what was
/// borrowed stays borrowed, and the stack pointer in linear memory stays where it was. V8's is
/// about 1 MiB, which JavaScript's own frames share.
///
/// So the host is asked whether there is room ([`watch_engine`]), which costs microseconds:
/// only once the stack in linear memory, which grows with the engine's, is past where it was
/// last found to have room, and [`STEP`] bytes on from there.
#[cfg(target_arch = "wasm32")]
mod engine {
    use std::cell::Cell;

    use super::RED_ZONE;

    /// The stack in linear memory a call from the host may take before the engine's is looked
    /// at.
    const UNWATCHED: usize = 256 * 1024;

    /// The stack in linear memory between two looks at the engine's.
    const STEP: usize = 32 * 1024;

    /// The calls from the host, each within the one before, among which the engine's stack is
    /// looked at only as [`UNWATCHED`] says. The frames of the host's functions between them take
    /// none of the stack in linear memory, so past them one call in [`LOOK_EVERY`] looks.
    const FREE_ENTRIES: usize = 8;
    const LOOK_EVERY: usize = 4;

    type Room = fn(usize) -> bool;

    thread_local! {
        static ROOM: Cell<Option<Room>> = const { Cell::new(None) };
        /// The address the stack may reach before the engine's is looked at again.
        static LOOKED: Cell<usize> = const { Cell::new(RED_ZONE) };
        /// The calls from the host in progress.
        static ENTRIES: Cell<usize> = const { Cell::new(0) };
    }

    /// Has `room` tell, from now on, whether the engine's stack has room for what takes the
    /// bytes it is given of the stack in linear memory, and for what does not look.
    pub fn watch_engine(room: Room) {
        if ROOM.replace(Some(room)).is_none() {
            LOOKED.set(unwatched());
        }
    }

    /// Where a call from the host, with none before it, first looks at the engine's stack.
    fn unwatched() -> usize {
        super::position().saturating_sub(UNWATCHED).max(RED_ZONE)
    }

    #[inline(always)]
    pub(super) fn looked() -> usize {
        LOOKED.get()
    }

    /// Whether either stack is close to exhaustion at `position`, below [`looked`].
    #[cold]
    #[inline(never)]
    pub(super) fn short(position: usize) -> bool {
        if position < RED_ZONE || !has_room(STEP) {
            return true;
        }
        LOOKED.set(position.saturating_sub(STEP).max(RED_ZONE));
        false
    }

    /// Whether the engine's stack has room for code that takes `headroom` bytes of the stack in
    /// linear memory and does not look, called at `position`.
    pub(super) fn has_headroom(position: usize, headroom: usize) -> bool {
        position.saturating_sub(headroom) >= looked() || has_room(headroom)
    }

    /// What the host tells; `true` when nothing asks it.
    fn has_room(bytes: usize) -> bool {
        ROOM.get().is_none_or(|room| room(bytes))
    }

    /// A call from the host: an evaluation, or a call back from a function of the host. It ends
    /// when dropped.
    pub struct Entry {
        looked: usize,
    }

    impl Entry {
        /// Enters the module; `None` when the stack is close to exhaustion.
        pub fn new() -> Option<Entry> {
            let entries = ENTRIES.get();
            let entry = Entry {
                looked: LOOKED.get(),
            };
            ENTRIES.set(entries + 1);
            if entries == 0 && ROOM.get().is_some() {
                LOOKED.set(unwatched());
            } else if entries >= FREE_ENTRIES && entries.is_multiple_of(LOOK_EVERY) {
                LOOKED.set(usize::MAX);
            }
            (!super::exhausted()).then_some(entry)
        }
    }

    impl Drop for Entry {
        fn drop(&mut self) {
            LOOKED.set(self.looked);
            ENTRIES.set(ENTRIES.get().saturating_sub(1));
        }
    }
}

/// Runs `f`, first growing the stack if little of it is left (native targets only).
#[inline]
pub fn grow<R>(f: impl FnOnce() -> R) -> R {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    musl::map_main_stack();
    #[cfg(not(target_arch = "wasm32"))]
    {
        // As `stacker::maybe_grow`, with the new segment out of line: inlined, it puts the slot
        // of the result it carries back in the frame of every recursive function that calls
        // `grow`, which a deep recursion pays at each level (0.40 #40).
        match stacker::remaining_stack() {
            Some(left) if left >= NATIVE_RED_ZONE => f(),
            _ => on_new_segment(f),
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        f()
    }
}

/// Runs `f` on a new segment of the stack, for [`grow`].
#[cfg(not(target_arch = "wasm32"))]
#[cold]
#[inline(never)]
fn on_new_segment<R>(f: impl FnOnce() -> R) -> R {
    stacker::grow(4 * 1024 * 1024, f)
}

/// Stack bytes [`grow`] keeps free on native targets.
#[cfg(not(target_arch = "wasm32"))]
const NATIVE_RED_ZONE: usize = 128 * 1024;

/// Runs `f`, which needs `headroom` bytes of stack, such as [`regex_compile_headroom`] or
/// [`regex_match_headroom`] gives: natively on a new segment of the stack when less is left,
/// and on WebAssembly only when that much is left above the headroom [`exhausted`] keeps,
/// `None` otherwise. For code that recurses without a guard of its own, as `jlens-regress`
/// does: [`grow`] keeps 128 KiB, and a regular expression may need several times more.
#[inline]
pub fn with_headroom<R>(headroom: usize, f: impl FnOnce() -> R) -> Option<R> {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    musl::map_main_stack();
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(stacker::maybe_grow(
            headroom,
            headroom.saturating_add(NATIVE_RED_ZONE),
            f,
        ))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let position = position();
        let room = position >= RED_ZONE.saturating_add(headroom)
            && engine::has_headroom(position, headroom);
        room.then(f)
    }
}

/// What the recursions of `jlens-regress` take of the stack for each level, measured (0.40 #26)
/// with room to spare for other targets. An unoptimized build's frames are many times larger:
/// matching nests a frame of about 34 KiB for each lookaround.
#[cfg(not(debug_assertions))]
mod regex_frames {
    pub const COMPILE: usize = 64 * 1024;
    pub const COMPILE_LEVEL: usize = 4 * 1024;
    pub const COMPILE_MOST: usize = 1536 * 1024;
    pub const MATCH: usize = 32 * 1024;
    pub const MATCH_LEVEL: usize = 2 * 1024;
}
#[cfg(debug_assertions)]
mod regex_frames {
    pub const COMPILE: usize = 128 * 1024;
    pub const COMPILE_LEVEL: usize = 20 * 1024;
    pub const COMPILE_MOST: usize = 6 * 1024 * 1024;
    pub const MATCH: usize = 128 * 1024;
    pub const MATCH_LEVEL: usize = 48 * 1024;
}

/// The most levels `jlens-regress`'s parser nests (its `MAX_NESTING_DEPTH`).
const REGEX_NESTING: usize = 256;

/// The stack bytes compiling `pattern` with `jlens-regress` may need, for [`with_headroom`]. Its
/// parser and the walks of its tree recurse once or more for each group and class a group or
/// class is in, which its `(` and `[` bound; a disjunction adds the logarithm of its terms to
/// that. Measured: 254 groups nested take 450 KiB in a release build and 1.5 MiB in a debug one,
/// and each the last of 4,096 alternatives of the one around it, 490 KiB and 1.5 MiB (0.40 #65;
/// 820 KiB and 3.7 MiB before, most of it to find where a match may begin).
pub fn regex_compile_headroom(pattern: &str) -> usize {
    use regex_frames::*;
    let openers = pattern.bytes().filter(|b| matches!(b, b'(' | b'[')).count();
    COMPILE
        .saturating_add(openers.saturating_mul(COMPILE_LEVEL))
        .min(COMPILE_MOST)
}

/// The stack bytes a match of `pattern` may need, for [`with_headroom`]: none past the
/// matcher's own frame without a lookaround, as only lookarounds recurse, each within the one it
/// is in. Counted from the pattern's `(?=`, `(?!`, `(?<=` and `(?<!`, a bound on how deep they
/// nest. Measured: 255 lookaheads nested take 131 KiB in a release build, 8.7 MiB in a debug one.
pub fn regex_match_headroom(pattern: &str) -> usize {
    use regex_frames::*;
    let lookarounds = pattern
        .as_bytes()
        .windows(3)
        .filter(|w| matches!(w, [b'(', b'?', b'=' | b'!' | b'<']))
        .count();
    if lookarounds == 0 {
        return 0;
    }
    MATCH.saturating_add(lookarounds.min(REGEX_NESTING) * MATCH_LEVEL)
}

/// The address below which a recursive step must go through [`grow`] (natively) or stop
/// ([`exhausted`], on WebAssembly), for a hot recursion that keeps it, such as the evaluator,
/// and compares an address with it in [`above`] at each step instead of reading `stacker`'s
/// thread-local limit. It holds for the stack the caller runs on: a step run by [`grow`] on a
/// new segment takes the floor of that segment, and puts the caller's back when it returns.
/// `usize::MAX` when the limit of the stack is unknown, so that every step goes through
/// [`grow`], as it would without a floor.
#[inline]
pub fn floor() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        engine::looked()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        #[cfg(all(target_os = "linux", target_env = "musl"))]
        musl::map_main_stack();
        match stacker::remaining_stack() {
            Some(remaining) => position()
                .saturating_sub(remaining)
                .saturating_add(NATIVE_RED_ZONE),
            None => usize::MAX,
        }
    }
}

/// The stack bytes left below the caller on the stack it runs on, `None` when the limit of the
/// stack is unknown. On a segment [`grow`] made, that segment's; on WebAssembly, down to address
/// 0. For a host that calls code which must run on the thread's own stack, such as Java's: read
/// where the host calls in, it gives the end of that stack.
#[inline]
pub fn remaining() -> Option<usize> {
    #[cfg(target_arch = "wasm32")]
    {
        Some(position())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        #[cfg(all(target_os = "linux", target_env = "musl"))]
        musl::map_main_stack();
        stacker::remaining_stack()
    }
}

/// Whether the stack is above `floor` (from [`floor`]), so that a step may run without [`grow`].
#[inline(always)]
pub fn above(floor: usize) -> bool {
    position() >= floor
}

/// The address of a local, about the stack pointer. Native stacks grow down on every target
/// jlens supports, and so does WebAssembly's (see [`exhausted`]).
#[inline(always)]
fn position() -> usize {
    let marker = 0u8;
    std::hint::black_box(&marker) as *const u8 as usize
}

/// The main thread on musl. `stacker` asks `pthread_getattr_np` where a thread's stack ends,
/// once for each thread. For the main thread, musl answers with the part of the stack mapped so
/// far, not the part the kernel would map on demand up to `RLIMIT_STACK`: after a shallow start,
/// often less than the 128 KiB [`grow`] keeps. Then every evaluation ran on a new stack segment,
/// mapped and unmapped each time, about 13 µs. Using 1 MiB of the main thread's stack before
/// `stacker` first asks makes the kernel map it, and musl count it.
///
/// Only the first thread to reach [`grow`] is looked at, so that later calls cost an atomic
/// load rather than a thread-local, which a library loaded at run time reaches through a call
/// (group-by 2% slower from Java). A process whose main thread evaluates only after another
/// thread has keeps the cost on it. (The `java` launcher runs `main` on a thread of its own.)
#[cfg(all(target_os = "linux", target_env = "musl"))]
mod musl {
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The stack used, and so mapped, before `stacker` first asks.
    const MAPPED: usize = 1024 * 1024;

    /// The smallest `RLIMIT_STACK` under which the stack is used: room for [`MAPPED`] whatever
    /// depth the host had reached.
    const SMALLEST_LIMIT: u64 = 4 * 1024 * 1024;

    /// Whether no thread has reached [`grow`](super::grow) yet.
    static FIRST: AtomicBool = AtomicBool::new(true);

    /// Maps [`MAPPED`] of the stack, when the first thread to call it is the main thread.
    #[inline]
    pub(super) fn map_main_stack() {
        if FIRST.load(Ordering::Relaxed) && FIRST.swap(false, Ordering::Relaxed) {
            first_call();
        }
    }

    #[cold]
    #[inline(never)]
    fn first_call() {
        // Other threads have the stack they were created with, which musl knows.
        if rustix::thread::gettid() != rustix::process::getpid() {
            return;
        }
        let limit = rustix::process::getrlimit(rustix::process::Resource::Stack).current;
        if limit.is_none_or(|limit| limit >= SMALLEST_LIMIT) {
            use_stack();
        }
    }

    /// Uses [`MAPPED`] bytes of stack: the stack probes touch each page, from the top down.
    #[inline(never)]
    fn use_stack() {
        let pages = [0u8; MAPPED];
        std::hint::black_box(&pages);
    }
}
