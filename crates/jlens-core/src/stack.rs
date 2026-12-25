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

    /// The bytes of the engine's stack that an evaluation takes for each byte of the stack in
    /// linear memory: 1.2 to 1.9 of V8's, measured in ten shapes of recursion, audited or not, in
    /// both of its compilers.
    pub(super) const PER_BYTE: usize = 2;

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

    /// Has `room` tell, from now on, whether the engine's stack has room for the bytes it is given,
    /// of that stack, and for what does not look.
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
        if position < RED_ZONE || !has_room(STEP * PER_BYTE) {
            return true;
        }
        LOOKED.set(position.saturating_sub(STEP).max(RED_ZONE));
        false
    }

    /// Whether the engine's stack has room for code that takes `bytes` of it and does not look,
    /// called at `position`. It has what an evaluation may take before it looks again. For more
    /// than that takes between two looks it is asked, as the first look comes far down a stack
    /// that the call from the host may have found nearly full.
    pub(super) fn has_headroom(position: usize, bytes: usize) -> bool {
        let unlooked = position.saturating_sub(looked()).min(STEP);
        bytes <= unlooked * PER_BYTE || has_room(bytes)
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

/// The stack that code without a guard of its own needs, for [`with_headroom`]: a number of
/// bytes, or what [`regex_compile_headroom`] and [`regex_match_headroom`] give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Headroom {
    /// The bytes of the thread's stack; on WebAssembly, of the one in linear memory.
    bytes: usize,
    /// The bytes of the stack of the engine that runs the module.
    #[cfg(target_arch = "wasm32")]
    engine: usize,
}

impl From<usize> for Headroom {
    /// `bytes` of stack, and on WebAssembly what an evaluation that takes as many of the stack in
    /// linear memory takes of the engine's.
    fn from(bytes: usize) -> Headroom {
        Headroom {
            bytes,
            #[cfg(target_arch = "wasm32")]
            engine: bytes.saturating_mul(engine::PER_BYTE),
        }
    }
}

/// Runs `f`, which needs `headroom` of stack: natively on a new segment of the stack when less is
/// left, and on WebAssembly only when that much is left above the headroom [`exhausted`] keeps,
/// `None` otherwise. For code that recurses without a guard of its own, as `jlens-regress`
/// does: [`grow`] keeps 128 KiB, and a regular expression may need several times more.
#[inline]
pub fn with_headroom<R>(headroom: impl Into<Headroom>, f: impl FnOnce() -> R) -> Option<R> {
    let headroom = headroom.into();
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    musl::map_main_stack();
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(stacker::maybe_grow(
            headroom.bytes,
            headroom.bytes.saturating_add(NATIVE_RED_ZONE),
            f,
        ))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let position = position();
        let room = position >= RED_ZONE.saturating_add(headroom.bytes)
            && engine::has_headroom(position, headroom.engine);
        room.then(f)
    }
}

/// The bytes of a stack that a recursion of `jlens-regress` may take: a part whatever the
/// pattern, and more for each level it nests and for each alternation above its deepest term.
#[derive(Clone, Copy)]
struct Frames {
    fixed: usize,
    level: usize,
    alternation: usize,
}

impl Frames {
    const fn of(self, levels: usize, alternations: usize) -> usize {
        self.fixed + levels * self.level + alternations * self.alternation
    }
}

/// What compiling and matching take, measured on x86-64 with room to spare for other targets
/// (0.40 #26, #70): compiling, 1.8 to 2.1 KiB for each level, and 2.2 when each is the last of 4,096
/// alternatives, whose walks the parser's larger frames leave room for. An unoptimized build's
/// frames are many times larger: matching nests one of about 34 KiB for each lookaround.
#[cfg(not(target_arch = "wasm32"))]
mod regex_frames {
    use super::Frames;

    const fn frames(fixed: usize, level: usize) -> Frames {
        Frames {
            fixed: fixed * 1024,
            level: level * 1024,
            alternation: 0,
        }
    }

    #[cfg(not(debug_assertions))]
    pub const COMPILE: Frames = frames(64, 4);
    #[cfg(not(debug_assertions))]
    pub const MATCH: Frames = frames(32, 2);
    #[cfg(debug_assertions)]
    pub const COMPILE: Frames = frames(128, 20);
    #[cfg(debug_assertions)]
    pub const MATCH: Frames = frames(128, 48);
}

/// What compiling and matching take on WebAssembly, measured in the package as it is published
/// (0.40 #70): of the stack in linear memory, up to 0.67 KiB for each level; of V8's, in the
/// larger frames of its optimizing compiler, up to 0.56 KiB for each level and 0.16 for each
/// alternation, whose walks nest in it as deep as their tree. What a match takes besides its
/// lookarounds is in the room every function called has.
#[cfg(target_arch = "wasm32")]
mod regex_frames {
    use super::Frames;

    pub const COMPILE: Frames = Frames {
        fixed: 16 * 1024,
        level: 1024,
        alternation: 0,
    };
    pub const MATCH: Frames = Frames {
        fixed: 0,
        ..COMPILE
    };
    pub const ENGINE_COMPILE: Frames = Frames {
        fixed: 16 * 1024,
        level: 768,
        alternation: 192,
    };
    pub const ENGINE_MATCH: Frames = Frames {
        fixed: 0,
        ..ENGINE_COMPILE
    };
}

/// The stack that compiling `pattern` with `flags` in `jlens-regress` may need, for
/// [`with_headroom`]: its parser, and the walks over the tree it makes, recurse for each group a
/// group is in, and the walks for each alternation too ([`regress::Nesting`]). Groups and classes
/// side by side, escaped or in a class take nothing.
pub fn regex_compile_headroom(pattern: &str, flags: &str) -> Headroom {
    let nesting = regress::Nesting::of(pattern, flags);
    let of = |frames: Frames| frames.of(nesting.levels, nesting.alternations);
    Headroom {
        bytes: of(regex_frames::COMPILE),
        #[cfg(target_arch = "wasm32")]
        engine: of(regex_frames::ENGINE_COMPILE),
    }
}

/// The stack that a match may need of a pattern whose lookarounds nest `lookarounds` deep
/// ([`regress::Regex::lookaround_depth`]), for [`with_headroom`]: `None` without one, as only they
/// recurse, each within the one it is in.
pub fn regex_match_headroom(lookarounds: usize) -> Option<Headroom> {
    (lookarounds > 0).then(|| Headroom {
        bytes: regex_frames::MATCH.of(lookarounds, 0),
        #[cfg(target_arch = "wasm32")]
        engine: regex_frames::ENGINE_MATCH.of(lookarounds, 0),
    })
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
