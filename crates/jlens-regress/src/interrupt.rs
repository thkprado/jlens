//! Interruptible matches (jlens-regress; not in regress 0.12.0).
//!
//! The backtracker counts steps: every failure that sends it back to its backtrack stack and
//! each entry the failure takes off it, every iteration of a loop and each entry it adds to that
//! stack, and a step for each code unit
//! that a loop whose body matches one character walks or a backreference compares. Every
//! [`INTERRUPT_INTERVAL`] steps it asks an [`Interrupt`] whether to stop. Between two steps it
//! does work bounded by the size of the pattern and the length of the text, so a match that
//! would run for minutes stops shortly after its interrupt says so.
//!
//! The backtrack stack holds at most about [`MAX_BACKTRACK_STACK`] entries, whether the match
//! has an interrupt or not, unless a [`Searcher`](crate::Searcher) sets another limit.
//!
//! Compiling counts steps too ([`Steps`]): each character the parser reads, each node a pass of
//! the optimizer or the emitter visits, and the intervals and strings of the classes merged,
//! compared or closed over case, so that
//! [`Regex::with_flags_interruptible`](crate::Regex::with_flags_interruptible) asks its
//! interrupt as a match does.

use core::cell::{Cell, RefCell};
use core::fmt;

/// How many steps the backtracker takes between two calls to [`Interrupt::should_stop`].
///
/// A step costs tens of nanoseconds on the patterns that backtrack catastrophically, so the
/// calls are well under a millisecond apart while their own cost stays negligible.
pub const INTERRUPT_INTERVAL: u32 = 1024;

/// The most entries the backtrack stack of a match holds, its lookarounds' included (they run on
/// the stack of the match they are in), unless a [`Searcher`](crate::Searcher)
/// sets another limit ([`Searcher::max_backtrack_stack`](crate::Searcher::max_backtrack_stack)):
/// a match whose stack grows past it fails. The interruptible searches then return [`Interrupted`] without asking their
/// interrupt, and the others find no match.
///
/// The stack grows past the size of the pattern only as a loop iterates, by what its body
/// pushes: an alternative taken, the iteration itself, a capture group's bounds. Each iteration
/// checks the depth, so a stack holds at most its limit and the entries of one iteration.
/// The limit is 2^19 entries under 2^23, so that the vector holding the stack, which doubles as
/// it grows, stops at 2^23 entries: 128 MiB with entries of 16 bytes, 192 MiB with
/// `index-positions`' 24. `^(a|b)*$` matches about 1.5 million characters within it.
///
/// jlens-regress only; regress 0.12.0 grows the stack until memory runs out.
pub const MAX_BACKTRACK_STACK: usize = (1 << 23) - (1 << 19);

/// Decides whether a match stops before it completes.
///
/// Any `FnMut() -> bool` closure is an `Interrupt`: it returns `true` to stop the match, for
/// example when a deadline has passed or a cancellation flag is set.
pub trait Interrupt {
    /// Whether the backtracker counts steps at all. Only [`NoInterrupt`] sets it to `false`, which
    /// compiles the counting away.
    #[doc(hidden)]
    const ENABLED: bool = true;

    /// Returns `true` to stop the match.
    fn should_stop(&mut self) -> bool;
}

impl<F: FnMut() -> bool> Interrupt for F {
    #[inline]
    fn should_stop(&mut self) -> bool {
        self()
    }
}

/// The interrupt of the matches that cannot be interrupted: the code of regress 0.12.0.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoInterrupt;

impl Interrupt for NoInterrupt {
    const ENABLED: bool = false;

    #[inline(always)]
    fn should_stop(&mut self) -> bool {
        false
    }
}

/// Gives any interrupt the `Debug` implementation that the executors derive.
pub(crate) struct Callback<I>(pub(crate) I);

impl<I: Interrupt> Interrupt for Callback<I> {
    const ENABLED: bool = I::ENABLED;

    #[inline(always)]
    fn should_stop(&mut self) -> bool {
        self.0.should_stop()
    }
}

impl<I> fmt::Debug for Callback<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Callback")
    }
}

/// The result of a match, or of a compilation, that its [`Interrupt`] stopped before it completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interrupted;

impl fmt::Display for Interrupted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the regular expression was interrupted")
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Interrupted {}

/// The step counter of one compilation, which the parser, the optimizer and the emitter share.
/// The interrupt is behind a pointer: compiling is not the place to have the code of each
/// interrupt for its own.
///
/// Once the interrupt has stopped the compilation, every count says so: the parser reads the end
/// of the pattern, the passes end and the emitter fails, whatever they return, and
/// [`Steps::stopped`] tells their caller.
pub(crate) struct Steps<'i> {
    interrupt: RefCell<&'i mut dyn FnMut() -> bool>,
    /// The steps between two questions: [`INTERRUPT_INTERVAL`], but in tests.
    interval: u32,
    /// The steps left before the next question; 0 once stopped.
    countdown: Cell<u32>,
}

impl<'i> Steps<'i> {
    pub(crate) fn new(interrupt: &'i mut dyn FnMut() -> bool) -> Self {
        Self::every(INTERRUPT_INTERVAL, interrupt)
    }

    pub(crate) fn every(interval: u32, interrupt: &'i mut dyn FnMut() -> bool) -> Self {
        Steps {
            interrupt: RefCell::new(interrupt),
            interval,
            countdown: Cell::new(interval),
        }
    }

    /// Counts `n` steps, and returns whether the compilation stops.
    #[inline]
    pub(crate) fn count(&self, n: usize) -> bool {
        let left = self.countdown.get();
        if n < left as usize {
            self.countdown.set(left - n as u32);
            false
        } else {
            self.ask(n)
        }
    }

    /// Counts the `n` intervals of a set copied, merged or compared: a step for each eight, which
    /// take about what a step elsewhere does.
    #[inline]
    pub(crate) fn count_intervals(&self, n: usize) -> bool {
        self.count(n / 8)
    }

    /// Counts `n` strings of a class copied, sorted or emitted, each of which takes its own
    /// allocations: 16 steps for each.
    pub(crate) fn count_strings(&self, n: usize) -> bool {
        self.count(16 * n)
    }

    /// Whether the interrupt stopped the compilation.
    pub(crate) fn stopped(&self) -> bool {
        self.countdown.get() == 0
    }

    /// Asks the interrupt once for each interval that `n` steps complete.
    #[cold]
    #[inline(never)]
    fn ask(&self, mut n: usize) -> bool {
        while !self.stopped() {
            let left = self.countdown.get() as usize;
            if n < left {
                self.countdown.set((left - n) as u32);
                return false;
            }
            n -= left;
            let stop = (*self.interrupt.borrow_mut())();
            self.countdown.set(if stop { 0 } else { self.interval });
        }
        true
    }
}

/// The step counter of one match.
pub(crate) struct Poll<I> {
    interrupt: I,
    /// The steps left before the next check, between two attempts. An attempt counts on a
    /// copy of its own, which the compiler keeps in a register: a counter in memory makes
    /// every step wait on its last store.
    pub(crate) countdown: u32,
    pub(crate) interrupted: bool,
}

impl<I: Interrupt> Poll<I> {
    pub(crate) fn new(interrupt: I) -> Self {
        Self {
            interrupt,
            countdown: INTERRUPT_INTERVAL,
            interrupted: false,
        }
    }

    /// Counts a step on `countdown`, an attempt's copy of the counter, and returns whether the
    /// match stops. Callers test `I::ENABLED` first.
    #[inline(always)]
    pub(crate) fn tick(&mut self, countdown: &mut u32) -> bool {
        *countdown -= 1;
        *countdown == 0 && {
            *countdown = INTERRUPT_INTERVAL;
            self.check()
        }
    }

    /// Counts `n` steps on `countdown`, an attempt's copy of the counter, and returns whether the
    /// match stops. A failure charges a step for each entry it takes off the backtrack stack, at
    /// least one; a loop's iteration one step and one for each entry the backtrack stack
    /// grew by since the last iteration; a loop whose body matches one
    /// character, the code units it walked; a backreference, the length of its group. The
    /// interrupt is asked once for each [`INTERRUPT_INTERVAL`] steps, as the steps one at a time
    /// would. Callers test `I::ENABLED` first.
    #[inline(always)]
    pub(crate) fn charge(&mut self, countdown: &mut u32, n: usize) -> bool {
        if n < *countdown as usize {
            *countdown -= n as u32;
            false
        } else {
            self.charge_slow(countdown, n)
        }
    }

    #[cold]
    #[inline(never)]
    fn charge_slow(&mut self, countdown: &mut u32, mut n: usize) -> bool {
        loop {
            n -= *countdown as usize;
            *countdown = INTERRUPT_INTERVAL;
            if self.check() {
                return true;
            }
            if n < INTERRUPT_INTERVAL as usize {
                *countdown -= n as u32;
                return false;
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn check(&mut self) -> bool {
        self.interrupted = self.interrupted || self.interrupt.should_stop();
        self.interrupted
    }
}

impl<I> fmt::Debug for Poll<I> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Poll")
            .field("countdown", &self.countdown)
            .field("interrupted", &self.interrupted)
            .finish_non_exhaustive()
    }
}
