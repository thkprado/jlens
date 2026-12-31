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

/// The bytes that a [`Level`] takes of the stack in linear memory.
#[cfg(target_arch = "wasm32")]
const LEVEL: usize = 384;

/// The bytes of that stack that a level run by [`grow`] takes, besides its own frame, for it to tell how
/// deep the engine's is. A walk over an expression's tree keeps 50 to 270 there for 1,000 to 3,000 of
/// JavaScriptCore's, in its baseline compiler, where a look asks for 12 for each ([`engine::PER_BYTE`]).
/// The parser, whose frames are larger, stops where they no longer fit, but the engine may have optimized
/// it, and not yet the walks after it: they then ran out of its stack with no look (0.41 #30).
#[cfg(target_arch = "wasm32")]
const WALK: usize = 112;

/// What a level of an evaluation, or of an analysis of its expression, takes of the stack besides its
/// own frame: on WebAssembly, [`LEVEL`] bytes in linear memory, never written, for that stack to tell
/// how deep the engine's is; nothing natively. The engine keeps a function's variables in frames of
/// its own, and only what is borrowed is in linear memory: on x86-64, the levels of `$sum($f($n - 1))`
/// took 3.7 bytes of V8's stack for each of this one's, those of `$map([$n - 1], $f)` 1.6, so that the
/// first ran out of V8's before it was looked at (0.41 #13).
///
/// A value to keep in scope, not a function that runs the level: with the level in a closure, the
/// native compiler gave each node 1.3% more instructions.
pub(crate) struct Level {
    #[cfg(target_arch = "wasm32")]
    room: std::mem::MaybeUninit<[u8; LEVEL]>,
}

impl Level {
    #[inline(always)]
    pub(crate) const fn new() -> Level {
        Level {
            #[cfg(target_arch = "wasm32")]
            room: std::mem::MaybeUninit::uninit(),
        }
    }

    /// Has the room keep a place of its own from here to the end of its scope: what is told its
    /// address, for all the compiler knows, may use it until then.
    #[inline(always)]
    pub(crate) fn hold(&self) {
        #[cfg(target_arch = "wasm32")]
        std::hint::black_box(&self.room);
    }
}

/// The level at which a walk over values first asks [`next_look`]: fewer go by with no look on any
/// engine.
#[cfg(target_arch = "wasm32")]
pub(crate) const FIRST_LEVELS: usize = 8;

#[cfg(target_arch = "wasm32")]
pub(crate) use engine::next_look;

/// Whether a walk over values, of an audit, finds the stack short at level `depth`, looking at the
/// engine's as [`next_look`] does; `false` on native targets, whose stack grows.
#[must_use]
#[inline]
pub(crate) fn short_at(depth: usize) -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        depth >= FIRST_LEVELS && engine::short_at(depth)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = depth;
        false
    }
}

/// What `walk` gives, which cannot fail: `None` where it found the stack short, on WebAssembly, and
/// gave less than the whole.
#[must_use]
#[inline]
pub(crate) fn whole<T>(walk: impl FnOnce() -> T) -> Option<T> {
    #[cfg(target_arch = "wasm32")]
    {
        engine::whole(walk)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Some(walk())
    }
}

/// Drops `held`, what a node of a tree holds, whose drops nest as deep as the tree: on a stack that
/// grows, natively. On WebAssembly, whose stack does not, where it is short they are left for the drop
/// they are all within, which drops them one by one (0.41 #13).
#[inline]
pub(crate) fn drop_held<T: 'static>(held: T) {
    #[cfg(not(target_arch = "wasm32"))]
    grow(|| drop(held));
    #[cfg(target_arch = "wasm32")]
    {
        use std::any::Any;
        use std::cell::{Cell, RefCell};

        thread_local! {
            /// The drops in progress, each within the one before.
            static NESTED: Cell<usize> = const { Cell::new(0) };
            static LEFT: RefCell<Vec<Box<dyn Any>>> = const { RefCell::new(Vec::new()) };
        }
        let depth = NESTED.get();
        if depth >= FIRST_LEVELS && !engine::holds(depth) {
            LEFT.with_borrow_mut(|left| left.push(Box::new(held)));
            return;
        }
        NESTED.set(depth + 1);
        drop(held);
        while depth == 0
            && let Some(held) = LEFT.with_borrow_mut(Vec::pop)
        {
            drop(held);
        }
        NESTED.set(depth);
    }
}

/// Whether the stack is close to exhaustion. Only meaningful on WebAssembly; native targets
/// grow the stack instead and always return `false`. There, it also looks at the stack of the
/// engine that runs the module, once its host has told how (`watch_engine`).
#[must_use]
// Compiled for size, the module would call it at each node of an evaluation: 3% of a recursion.
#[cfg_attr(target_arch = "wasm32", inline(always))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub fn exhausted() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        // rustc links wasm32 modules with `--stack-first`: the stack occupies the start of
        // linear memory and grows down towards address 0, so the address of a local is the
        // space left.
        let position = position();
        engine::outside(position) && engine::short(position)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Fails a serialization that recurses when the stack is short ([`exhausted`]).
#[inline]
pub(crate) fn serialized<E: serde::ser::Error>() -> Result<(), E> {
    match exhausted() {
        true => Err(E::custom(
            "the stack is too small for a tree nested so deeply",
        )),
        false => Ok(()),
    }
}

#[cfg(target_arch = "wasm32")]
pub use engine::{Entry, watch_engine};

/// Runs a walk that is a part of the call in progress, and tells whether it found the stack short:
/// only on WebAssembly, whose stack does not grow.
pub(crate) fn walked<T>(walk: impl FnOnce() -> T) -> (T, bool) {
    #[cfg(target_arch = "wasm32")]
    {
        let part = Entry::part();
        let value = walk();
        (value, part.ran_short())
    }
    #[cfg(not(target_arch = "wasm32"))]
    (walk(), false)
}

/// The stack of the engine that runs the module (0.40 #53). A WebAssembly function has a frame on
/// it besides what it keeps in linear memory, no instruction tells how much of it is left, and
/// past its end the engine throws an exception through the module: no destructor runs, what was
/// borrowed stays borrowed, and the stack pointer in linear memory stays where it was. V8 gives a
/// page about 1 MiB, SpiderMonkey 2 and JavaScriptCore 5, and a Web Worker less, 500 KiB, 1 MiB and
/// 400 KiB, which JavaScript's own frames share (0.41 #13).
///
/// So the host is asked whether there is room ([`watch_engine`]), which costs microseconds: only
/// where the stack in linear memory, which grows with the engine's, is past the part that a call
/// takes with no look, or past what the last look was for ([`Watch`]).
#[cfg(target_arch = "wasm32")]
mod engine {
    use std::cell::Cell;

    use super::{RED_ZONE, position};

    /// How far the stack in linear memory goes with no look at the engine's, by how much of that one
    /// there is.
    #[derive(Clone, Copy)]
    struct Pace {
        /// What an evaluation, or a call back, may take before the first look: as much as a quarter of
        /// the engine's, of which it takes up to seven tenths by then ([`PER_BYTE`]). The
        /// default depth takes 250 to 420 KiB, so that a recursion as deep looks one to six times in a
        /// page, 5 to 40% of its time, and one of 280 levels does not.
        unwatched: usize,
        /// What a look is for, below it, and near the end of the engine's stack down to an eighth of it.
        /// It is the unwatched part too of a call that does not evaluate, whose walks nest some thirty
        /// levels or more within it: it is rarely as deep, and may come from JavaScript that is.
        step: usize,
        /// The levels of a walk over values between two looks, which its bytes in linear memory do not
        /// tell: 16 to 160 a level, for 200 to 2,120 of the engine's.
        levels: usize,
    }

    impl Pace {
        /// For an engine whose stack has `bytes`, of frames as large as V8's.
        const fn of(bytes: usize, levels: usize) -> Pace {
            const fn within(bytes: usize, least: usize, most: usize) -> usize {
                if bytes < least {
                    least
                } else if bytes > most {
                    most
                } else {
                    bytes
                }
            }
            Pace {
                unwatched: within(bytes / 4, 8 * 1024, 256 * 1024),
                step: within(bytes / 14, 4 * 1024, 32 * 1024),
                levels: within(levels, super::FIRST_LEVELS, 64),
            }
        }

        /// The least that a look is for.
        const fn least(self) -> usize {
            self.step / 8
        }
    }

    /// The bytes of the engine's stack that a look asks for each byte of the stack in linear memory
    /// that it is for. An evaluation, whose levels take more of the latter for it ([`super::Level`]), takes
    /// 0.6 to 2 of V8's on x86-64, 0.8 to 2.3 on ARM64, whose frames are a fifth larger, and up to 2.8 of
    /// SpiderMonkey's: measured in 119 forms of the language, each around the call of a recursion, in both of
    /// their compilers; and up to 2.9 and 6.1 through a function of the host that calls back ([`FREE_ENTRIES`]).
    /// What does not evaluate takes 1.8 at most, but for walks of up to 240 bytes of V8's a level that take
    /// next to none of the other. What a look finds is 48 KiB more than it asks (`jlens-wasm`'s `MARGIN`), and
    /// more again for an engine of larger frames (its `engine.rs`).
    pub(super) const PER_BYTE: usize = 2;

    /// The calls from the host, each within the one before, among which the engine's stack is
    /// looked at only as [`Pace`] says. The frames of the host's functions between them take
    /// none of the stack in linear memory, so past them one call in [`LOOK_EVERY`] looks.
    const FREE_ENTRIES: usize = 8;
    const LOOK_EVERY: usize = 4;

    type Room = fn(usize) -> bool;

    /// The part of the stack in linear memory that takes no look at the engine's: `span` bytes from
    /// `floor` up.
    ///
    /// A look has a ceiling too, half as far above it as its floor is below. What it found is for the
    /// frames it was made under: past them, the stack may come down again through others, that take
    /// more of the engine's to reach the same place. A recursion through `+` reached far down, and one
    /// through `$not` after it ran out of V8's stack short of there, with no look (0.41 #13).
    #[derive(Clone, Copy)]
    struct Watch {
        floor: usize,
        span: usize,
        /// The floor of the part that the call takes with no look.
        free: usize,
        /// What the next look is for: less than [`Pace`] says once the engine has refused as much,
        /// until the stack is back in the part above `free`.
        step: usize,
    }

    impl Watch {
        /// A span that leaves no ceiling.
        const ALL: usize = 1 << 31;

        /// Down to `floor` with no look, and then one for `step`.
        const fn down_to(floor: usize, step: usize) -> Watch {
            Watch {
                floor,
                span: Watch::ALL,
                free: floor,
                step,
            }
        }

        /// The part around `position`, where a look was made, or where the stack is back up.
        fn around(self, position: usize) -> Watch {
            if position >= self.free {
                return Watch::down_to(self.free, PACE.get().step);
            }
            Watch {
                floor: position.saturating_sub(self.step).max(RED_ZONE),
                span: self.step + self.step / 2,
                ..self
            }
        }
    }

    /// Before the host has told of its engine's stack.
    const UNTOLD: Pace = Pace::of(1024 * 1024, 64);

    thread_local! {
        static ROOM: Cell<Option<Room>> = const { Cell::new(None) };
        static WATCH: Cell<Watch> = const { Cell::new(Watch::down_to(RED_ZONE, UNTOLD.step)) };
        static PACE: Cell<Pace> = const { Cell::new(UNTOLD) };
        /// The calls from the host in progress.
        static ENTRIES: Cell<usize> = const { Cell::new(0) };
        /// Whether the call in progress found a stack short.
        static SHORT: Cell<bool> = const { Cell::new(false) };
    }

    /// Has `room` tell, from now on, whether the engine's stack has room for the bytes it is given,
    /// of that stack, and for what does not look. `stack` is how many it has: the fewer they are under
    /// 1 MiB, the more often it is asked. Both count bytes of V8's frames: for an engine whose frames are
    /// larger, fewer than its own. `levels` is how many levels of a walk over values fit in half of the
    /// room for what does not look: 64 of V8's, and at least 8.
    pub fn watch_engine(room: Room, stack: usize, levels: usize) {
        let pace = Pace::of(stack, levels);
        PACE.set(pace);
        if ROOM.replace(Some(room)).is_none() {
            WATCH.set(Watch::down_to(after(pace.step), pace.step));
        }
    }

    /// Where the stack in linear memory has taken `bytes` more than it has.
    fn after(bytes: usize) -> usize {
        position().saturating_sub(bytes).max(RED_ZONE)
    }

    #[inline(always)]
    pub(super) fn floor() -> usize {
        WATCH.get().floor
    }

    /// Whether `position` is outside the part of the stack that takes no look.
    #[inline(always)]
    pub(super) fn outside(position: usize) -> bool {
        let watch = WATCH.get();
        position.wrapping_sub(watch.floor) > watch.span
    }

    /// Whether either stack is close to exhaustion at `position`, [`outside`] that part.
    #[cold]
    #[inline(never)]
    pub(super) fn short(position: usize) -> bool {
        let mut watch = WATCH.get();
        // Back up there is the room that was found further down.
        if position < watch.floor {
            // A call within another asks for as much as that one did. If it went on to where the engine
            // has room for little more, what runs out in an endless recursion through the host might be
            // the compiling of an expression there, or a document's reading, not an evaluation.
            let least = match ENTRIES.get() {
                0 | 1 => PACE.get().least(),
                _ => watch.step,
            };
            loop {
                if position >= RED_ZONE && has_room(watch.step * PER_BYTE) {
                    break;
                }
                if position < RED_ZONE || watch.step <= least {
                    // The next look asks for no more than was refused here.
                    WATCH.set(watch);
                    SHORT.set(true);
                    return true;
                }
                watch.step /= 2;
            }
        }
        WATCH.set(watch.around(position));
        false
    }

    /// Whether the engine's stack has room for code that takes `bytes` of it and does not look,
    /// called at `position`. It has what an evaluation may take before it looks again. For more
    /// than that takes between two looks it is asked, as the first look comes far down a stack
    /// that the call from the host may have found nearly full.
    pub(super) fn has_headroom(position: usize, bytes: usize) -> bool {
        let unlooked = position.saturating_sub(floor()).min(PACE.get().step);
        bytes <= unlooked * PER_BYTE || has_room(bytes)
    }

    /// What `walk` gives, unless it found a stack short. What the call in progress found before is as
    /// it was.
    pub(super) fn whole<T>(walk: impl FnOnce() -> T) -> Option<T> {
        let before = SHORT.replace(false);
        let given = walk();
        (!SHORT.replace(before)).then_some(given)
    }

    /// What the host tells; `true` when nothing asks it.
    fn has_room(bytes: usize) -> bool {
        ROOM.get().is_none_or(|room| room(bytes))
    }

    /// The bytes of V8's stack that a look asks for each level of a walk over values, which takes up to 210
    /// on x86-64 and 240 on ARM64.
    const VALUE: usize = 256;

    /// Those for each level of a tree that is dropped, through four functions: they take 3,110 of
    /// JavaScriptCore's in its baseline compiler, whose frames are taken for six times V8's (0.41 #30).
    const DROPPED: usize = 512;

    /// Whether the engine's stack has room for `levels` more of a walk over values, which ends there
    /// otherwise, or gives less than the whole.
    fn has_levels(levels: usize) -> bool {
        let room = has_room(levels * VALUE);
        SHORT.set(SHORT.get() || !room);
        room
    }

    /// The levels that a walk over values made here goes down between two looks at the engine's stack:
    /// [`Pace`]'s, and four times as many where the only call from the host has not taken yet what it
    /// may with no look, which leaves three tenths of the stack.
    fn levels_apart() -> usize {
        let levels = PACE.get().levels;
        match ENTRIES.get() <= 1 && position() >= WATCH.get().free {
            true => 4 * levels,
            false => levels,
        }
    }

    /// The level at which a walk over values that has come to `depth` looks at the engine's stack next;
    /// `None` when it looked here, and there is no room to go on.
    #[must_use]
    #[cold]
    pub(crate) fn next_look(depth: usize) -> Option<usize> {
        let levels = levels_apart();
        match depth < levels {
            true => Some(levels),
            false => has_levels(levels).then_some(depth + levels),
        }
    }

    /// Whether a walk that keeps no count of its looks, only its level `depth`, is short of stack there.
    #[cold]
    pub(super) fn short_at(depth: usize) -> bool {
        let levels = levels_apart();
        depth.is_multiple_of(levels) && !has_levels(levels)
    }

    /// Whether there is room at the level `depth` of the drop of a tree, which ends whole all the same.
    #[cold]
    pub(super) fn holds(depth: usize) -> bool {
        let levels = levels_apart();
        !depth.is_multiple_of(levels) || has_room(levels * DROPPED)
    }

    /// A call from the host: an evaluation, or a call back from a function of the host; or a part of
    /// one. It ends when dropped.
    pub struct Entry {
        watch: Watch,
        short: bool,
    }

    impl Entry {
        /// Enters the module to evaluate; `None` when the stack is close to exhaustion.
        pub fn new() -> Option<Entry> {
            let entry = Entry::within(PACE.get().unwatched);
            (!super::exhausted()).then_some(entry)
        }

        /// Enters the module for a walk that does not evaluate, and gives less than the whole near
        /// the end of the stack, which [`Entry::ran_short`] then tells.
        pub fn aside() -> Entry {
            Entry::within(PACE.get().step)
        }

        /// Enters a part of the call in progress that nests as deep as what it reads, as JSON text: it
        /// is looked at as a call that does not evaluate is, though an evaluation makes it.
        pub fn part() -> Entry {
            Entry::taking(PACE.get().step)
        }

        /// Whether a walk of this call, the last one entered, found the stack short.
        pub fn ran_short(&self) -> bool {
            SHORT.get()
        }

        /// Enters the module, as [`Entry::taking`] says, but for one call in [`LOOK_EVERY`] past
        /// [`FREE_ENTRIES`], which looks at once.
        fn within(unwatched: usize) -> Entry {
            let entries = ENTRIES.get();
            let entry = Entry::taking(unwatched);
            if entries >= FREE_ENTRIES && entries.is_multiple_of(LOOK_EVERY) && ROOM.get().is_some()
            {
                // Above any stack.
                WATCH.set(Watch::down_to(1 << 30, WATCH.get().step));
            }
            entry
        }

        /// Looks at the engine's stack once this has taken `unwatched` bytes of the one in linear
        /// memory, or sooner, where the call it is within would.
        fn taking(unwatched: usize) -> Entry {
            let entry = Entry {
                watch: WATCH.get(),
                short: SHORT.replace(false),
            };
            let entries = ENTRIES.get();
            ENTRIES.set(entries + 1);
            if ROOM.get().is_some() {
                let floor = after(unwatched);
                WATCH.set(match entries {
                    0 => Watch::down_to(floor, PACE.get().step),
                    _ => Watch::down_to(floor.max(entry.watch.floor), entry.watch.step),
                });
            }
            entry
        }
    }

    impl Drop for Entry {
        fn drop(&mut self) {
            WATCH.set(self.watch);
            SHORT.set(self.short);
            ENTRIES.set(ENTRIES.get().saturating_sub(1));
        }
    }
}

/// Runs `f`, a level of a recursion, first growing the stack if little of it is left. On WebAssembly,
/// whose stack does not grow, it stops nothing: the level takes some of the stack in linear memory, by
/// which [`exhausted`], asked before each, tells what the recursion has taken of the engine's.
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
        // Never written, as a [`Level`]'s.
        let room = std::mem::MaybeUninit::<[u8; WALK]>::uninit();
        std::hint::black_box(&room);
        f()
    }
}

/// [`grow`] on native targets, and nothing on WebAssembly: for a level that tells by itself how deep it
/// is, by a frame as large as the parser's, a [`Level`], or its number, as [`crate::value::nest`], and for
/// what is no level of a walk. Inlined, the room that [`grow`] takes is in the frame of the function that
/// calls it, even for one level in 16.
#[cfg(target_arch = "wasm32")]
#[inline]
pub(crate) fn grow_natively<R>(f: impl FnOnce() -> R) -> R {
    f()
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use grow as grow_natively;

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
#[must_use = "`None` says that `f` did not run"]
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
#[must_use]
#[inline]
pub fn floor() -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        engine::floor()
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
#[must_use]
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
