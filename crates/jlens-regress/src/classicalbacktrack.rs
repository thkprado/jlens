//! Classical backtracking execution engine

use crate::api::Match;
use crate::bytesearch;
use crate::cursor;
use crate::cursor::{Backward, Direction, Forward};
use crate::exec;
use crate::indexing::{AsciiInput, InputIndexer, Utf8Input};
use crate::insn::StartPredicate;
#[cfg(feature = "utf16")]
use crate::insn::UnitStartPredicate;
use crate::insn::{CompiledRegex, Insn, LoopBounds, LoopFields, unpack_char_set};
use crate::interrupt::{Interrupt, MAX_BACKTRACK_STACK, NoInterrupt, Poll};
use crate::matchers;
use crate::matchers::CharProperties;
use crate::position::PositionType;
use crate::scm;
use crate::scm::SingleCharMatcher;
use crate::types::{
    CaptureGroupID, GroupData, IP, Loop1CharID, LoopData, LoopID, MAX_CAPTURE_GROUPS,
};
use crate::util::DebugCheckIndex;
#[cfg(not(feature = "std"))]
use alloc::{boxed::Box, vec::Vec};
use core::ops::Range;

/// BacktrackInsn::SetLoopData is used to restore a position and iteration count.
/// For size reasons, the iteration count is stored as a u32; should the iterations
/// exceed that then we fall back to a more expensive path.
///
/// Lower the limit in debug builds so that we can exercise the more expensive path
/// without needing to overflow a u32.
const MAX_ITERS_STORED_IN_SET_LOOP_DATA: usize = if cfg!(debug_assertions) {
    300
} else {
    u32::MAX as usize
};

/// The most iterations of a greedy 1-char loop that one GreedyLoop1Char entry
/// covers; a longer run pushes an entry per chunk. A character is at most four
/// code units, so an entry's count of code units always fits in its u32.
///
/// As with MAX_ITERS_STORED_IN_SET_LOOP_DATA, debug builds lower the limit so
/// that tests reach that path.
const LOOP1CHAR_CHUNK_ITERS: usize = if cfg!(debug_assertions) {
    75
} else {
    u32::MAX as usize / 4
};

/// jlens-regress: the most iterations a 1-char loop walks between two counts of its steps, when
/// an interrupt may stop the match: a walk as long as the text asked the interrupt nothing.
/// Fewer in debug builds, and no divisor of LOOP1CHAR_CHUNK_ITERS, as that is.
const LOOP1CHAR_POLL_ITERS: usize = if cfg!(debug_assertions) { 32 } else { 1 << 16 };

/// jlens-regress: how many groups the reset of a loop's groups clears for a step, about what a
/// step takes elsewhere. The usual loop, of a few groups, counts none.
const RESET_GROUPS_PER_STEP: usize = 16;

/// The code units from `from` to `to`, travelling in direction `Dir`.
#[inline(always)]
fn distance<Dir: Direction, P: PositionType>(from: P, to: P) -> usize {
    if Dir::FORWARD { to - from } else { from - to }
}

// Note we work hard to ensure this stays 16 bytes with pointer positions.
#[derive(Clone, Debug)]
enum BacktrackInsn<Input: InputIndexer> {
    /// Nothing more to backtrack.
    /// This "backstops" our stack.
    Exhausted,

    /// Restore the IP and position.
    /// IPs here are u32, matching JumpTarget, to keep this enum small.
    SetPosition { ip: u32, pos: Input::Position },

    /// Undo one LoopAgain: decrement the loop's iteration count and restore
    /// the position its previous iteration started at.
    PrevLoopIteration { id: LoopID, entry: Input::Position },

    /// Undo an EnterLoop: restore the loop's state from before this run of it.
    /// For a loop nested in another loop, that is the state an earlier run
    /// left behind, which backtracking into that run still needs.
    SetLoopData {
        id: LoopID,
        iters: u32,
        entry: Input::Position,
    },

    /// Restore only a loop's iteration count. Undoes an EnterLoop whose old
    /// count is too large for SetLoopData, together with a PrevLoopIteration
    /// pushed above it.
    SetLoopIters { id: LoopID, iters: usize },

    /// Set the start (or end, if is_start is false) of a capture group to a position.
    /// This is the value the bound held before it was overwritten.
    SetCaptureGroup {
        id: CaptureGroupID,
        pos: Option<Input::Position>,
        is_start: bool,
    },

    /// Resume by entering a non-greedy loop whose body was skipped.
    EnterNonGreedyLoop {
        // The IP of the loop.
        // This is guaranteed to point to an EnterLoopInsn.
        ip: u32,
        // True if EnterLoop skipped the body, so resuming starts a fresh run of
        // the loop. False if LoopAgain did, so resuming continues the current
        // run, whose count unwinding has already restored.
        entering: bool,
        // The position to enter the body at.
        entry: Input::Position,
    },

    /// Retry a greedy 1-char loop stopping one character earlier than `pos`,
    /// where it last stopped. `remaining` is how far back, in code units, the
    /// earlier stopping points go; at least one character's worth. `id`
    /// locates the loop's instruction through `CompiledRegex::loop1char_ips`.
    GreedyLoop1Char {
        id: Loop1CharID,
        remaining: u32,
        pos: Input::Position,
    },

    /// Retry a non-greedy 1-char loop stopping one character later than `pos`,
    /// where it last stopped, if its body matches there. `remaining` is how
    /// many more iterations the quantifier allows, or 0 if it is unbounded.
    /// `id` as for GreedyLoop1Char.
    NonGreedyLoop1Char {
        id: Loop1CharID,
        remaining: u32,
        pos: Input::Position,
    },
}

#[derive(Debug)]
struct State<Position: PositionType> {
    loops: Box<[LoopData<Position>]>,
    groups: Box<[GroupData<Position>]>,
}

/// jlens-regress: storage the lookarounds reuse instead of allocating it each time: the groups
/// they save, on a stack.
#[derive(Debug)]
struct Lookarounds<Input: InputIndexer> {
    saved_groups: Vec<GroupData<Input::Position>>,
}

impl<Input: InputIndexer> Default for Lookarounds<Input> {
    fn default() -> Self {
        Self {
            saved_groups: Vec::new(),
        }
    }
}

#[derive(Debug)]
pub(crate) struct MatchAttempter<'a, Input: InputIndexer, I: Interrupt = NoInterrupt> {
    re: &'a CompiledRegex,
    /// `re.loop1char_ips`, held directly to save a pointer hop on every 1-char
    /// loop retry.
    loop1char_ips: &'a [u32],
    bts: Vec<BacktrackInsn<Input>>,
    s: State<Input::Position>,
    poll: Poll<I>,
    /// jlens-regress: the depth of the backtrack stack at the last iteration of a loop: the
    /// next one counts a step for each entry the stack grew by since. In memory, as only an
    /// iteration reads it.
    loop_depth: usize,
    /// jlens-regress: the most entries the backtrack stack holds before the match fails,
    /// `MAX_BACKTRACK_STACK` unless a `Searcher` sets another. In memory, as only an iteration
    /// reads it.
    max_stack: usize,
    /// jlens-regress: the length of the backtrack stack when it holds only the current attempt's
    /// `Exhausted`: 1, or above the stack of the attempt a lookaround runs in. A lookaround runs
    /// on the same stack, so the limit counts every entry live, and the stack's storage is
    /// the only one.
    bts_floor: usize,
    // jlens-regress: behind a pointer: as fields of their own, they changed the code of the
    // main loop, which searches without a lookaround run.
    lookarounds: Option<Box<Lookarounds<Input>>>,
}

impl<'a, Input: InputIndexer> MatchAttempter<'a, Input> {
    pub(crate) fn new(re: &'a CompiledRegex, entry: Input::Position) -> Self {
        Self::with_interrupt(re, entry, NoInterrupt)
    }
}

impl<'a, Input: InputIndexer, I: Interrupt> MatchAttempter<'a, Input, I> {
    pub(crate) fn with_interrupt(
        re: &'a CompiledRegex,
        entry: Input::Position,
        interrupt: I,
    ) -> Self {
        Self {
            re,
            loop1char_ips: &re.loop1char_ips,
            bts: vec![BacktrackInsn::Exhausted],
            s: State {
                loops: vec![LoopData::new(entry); re.loops as usize].into_boxed_slice(),
                groups: vec![GroupData::new(); re.groups as usize].into_boxed_slice(),
            },
            poll: Poll::new(interrupt),
            loop_depth: 1,
            max_stack: MAX_BACKTRACK_STACK,
            bts_floor: 1,
            lookarounds: None,
        }
    }

    #[inline(always)]
    fn push_backtrack(&mut self, bt: BacktrackInsn<Input>) {
        self.bts.push(bt)
    }

    /// Set the end (or start, if `is_start`) of a capture group to `pos`, first
    /// saving the old value so that backtracking restores it.
    ///
    /// A write that leaves the value unchanged needs nothing restored, so it
    /// pushes nothing.
    #[inline(always)]
    fn set_capture_bound_with_bt(
        &mut self,
        id: CaptureGroupID,
        is_start: bool,
        pos: Option<Input::Position>,
    ) {
        let cg = self.s.groups.mat(id as usize);
        let bound = if is_start { &mut cg.start } else { &mut cg.end };
        if *bound != pos {
            self.bts.push(BacktrackInsn::SetCaptureGroup {
                id,
                pos: *bound,
                is_start,
            });
            *bound = pos;
        }
    }

    #[inline(always)]
    fn pop_backtrack(&mut self) {
        // Note we never pop the last instruction so this will never be empty.
        debug_assert!(!self.bts.is_empty());
        if cfg!(feature = "prohibit-unsafe") {
            self.bts.pop();
        } else {
            unsafe { self.bts.set_len(self.bts.len() - 1) }
        }
    }

    /// Start an iteration of a loop at `pos`, first pushing what undoes it.
    ///
    /// `entering` is true for the first iteration of a fresh run of the loop
    /// (EnterLoop). The loop's slot may then hold an earlier run's state, so
    /// that whole state is saved. Otherwise (LoopAgain) the count simply goes
    /// up by one, so undoing it is a decrement and only the entry position is
    /// saved.
    // jlens-regress: on 32-bit targets (wasm32) `u32::MAX as usize` is
    // `usize::MAX`, so in release builds clippy sees the limit check as always true.
    #[allow(clippy::absurd_extreme_comparisons)]
    fn prepare_to_enter_loop(
        bts: &mut Vec<BacktrackInsn<Input>>,
        pos: Input::Position,
        id: LoopID,
        loop_data: &mut LoopData<Input::Position>,
        entering: bool,
    ) {
        if !entering {
            bts.push(BacktrackInsn::PrevLoopIteration {
                id,
                entry: loop_data.entry,
            });
            loop_data.iters += 1;
        } else {
            if loop_data.iters <= MAX_ITERS_STORED_IN_SET_LOOP_DATA {
                bts.push(BacktrackInsn::SetLoopData {
                    id,
                    iters: loop_data.iters as u32,
                    entry: loop_data.entry,
                });
            } else {
                crate::util::cold_path();
                // Unwinding pops the PrevLoopIteration first (count 1 -> 0,
                // entry restored), then restores the old count.
                bts.push(BacktrackInsn::SetLoopIters {
                    id,
                    iters: loop_data.iters,
                });
                bts.push(BacktrackInsn::PrevLoopIteration {
                    id,
                    entry: loop_data.entry,
                });
            }
            loop_data.iters = 1;
        }
        loop_data.entry = pos;
    }

    /// Executes a loop starting at the given instruction pointer.
    ///
    /// # Arguments
    ///
    /// * `loop_fields` - Metadata describing the loop.
    /// * `pos` - The current position in the input.
    /// * `ip` - The instruction pointer of the loop itself.
    /// * `entering` - True for the `EnterLoop` instruction, which starts a fresh
    ///   run of the loop at iteration 0. False for `LoopAgain`, which continues
    ///   the current run from the loop's recorded iteration count.
    ///
    /// # Returns
    ///
    /// The next instruction pointer, or `None` if execution cannot continue.
    //
    // This runs for every EnterLoop and LoopAgain, so at least once per loop
    // iteration. Inlining it into those two call sites keeps the loop fields
    // in registers and makes `entering` a constant.
    #[inline(always)]
    fn run_loop(
        &mut self,
        loop_fields: &LoopFields,
        pos: Input::Position,
        ip: IP,
        entering: bool,
    ) -> Option<IP> {
        let loop_data = self.s.loops.mat(loop_fields.loop_id as usize);
        let iteration = if entering { 0 } else { loop_data.iters };

        let do_taken = iteration < loop_fields.bounds.max;
        let do_not_taken = iteration >= loop_fields.bounds.min;

        let loop_taken_ip = ip + 1;
        let loop_not_taken_ip = loop_fields.exit as IP;

        // If we have looped more than the minimum number of iterations, reject empty
        // matches. ES6 21.2.2.5.1 Note 4: "once the minimum number of
        // repetitions has been satisfied, any more expansions of Atom that match the
        // empty character sequence are not considered for further repetitions."
        if loop_data.entry == pos && iteration > loop_fields.bounds.min {
            return None;
        }

        match (do_taken, do_not_taken) {
            (false, false) => {
                // No arms viable.
                None
            }
            (false, true) => {
                // Only skipping is viable.
                Some(loop_not_taken_ip)
            }
            (true, false) => {
                // Only entering is viable.
                Self::prepare_to_enter_loop(
                    &mut self.bts,
                    pos,
                    loop_fields.loop_id,
                    loop_data,
                    entering,
                );
                Some(loop_taken_ip)
            }
            (true, true) if !loop_fields.greedy => {
                // Both arms are viable; backtrack into the loop.
                self.bts.push(BacktrackInsn::EnterNonGreedyLoop {
                    ip: ip as u32,
                    entering,
                    entry: pos,
                });
                Some(loop_not_taken_ip)
            }
            (true, true) => {
                debug_assert!(loop_fields.greedy, "Should be greedy");
                // Both arms are viable; backtrack out of the loop.
                self.bts.push(BacktrackInsn::SetPosition {
                    ip: loop_not_taken_ip as u32,
                    pos,
                });
                Self::prepare_to_enter_loop(
                    &mut self.bts,
                    pos,
                    loop_fields.loop_id,
                    loop_data,
                    entering,
                );
                Some(loop_taken_ip)
            }
        }
    }

    // Drive the loop up to \p max times.
    // \return the position (min, max), or None on failure.
    #[inline(always)]
    fn run_scm_loop_impl<Dir: Direction, Scm: SingleCharMatcher<Input, Dir>>(
        input: &Input,
        mut pos: Input::Position,
        min: usize,
        max: usize,
        dir: Dir,
        matcher: Scm,
    ) -> Option<(Input::Position, Input::Position)> {
        debug_assert!(min <= max, "min should be <= max");
        // Drive the iteration min times.
        // That tells us the min position.
        for _ in 0..min {
            if !matcher.matches(input, dir, &mut pos) {
                return None;
            }
        }
        let min_pos = pos;

        // Drive it up to the max.
        for _ in 0..(max - min) {
            let saved = pos;
            if !matcher.matches(input, dir, &mut pos) {
                pos = saved;
                break;
            }
        }
        Some((min_pos, pos))
    }

    // Run the loop at \p ip, whose body matches one character, between \p min
    // and \p max times from \p pos. This is always inlined, so that a caller
    // passing constant counts gets a loop specialized to them; callers that
    // walk use with_scm_loop_impl instead, sharing one copy.
    // \return the positions after min and after the last iteration, or None if
    // fewer than min iterations match.
    #[inline(always)]
    fn with_scm_loop_inline<Dir: Direction>(
        re: &CompiledRegex,
        input: &Input,
        pos: Input::Position,
        min: usize,
        max: usize,
        dir: Dir,
        ip: IP,
    ) -> Option<(Input::Position, Input::Position)> {
        match re.insns.iat(ip + 1) {
            &Insn::Bracket(idx) => {
                let bc = re.brackets.iat(idx as usize);
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::Bracket { bc })
            }
            Insn::AsciiBracket(bytes) => {
                // A single iteration isn't worth unpacking for. This is the common
                // case for lazy loops like `[a-z]+?`: on each backtrack they try
                // just one more iteration, calling us with min = max = 1.
                // Note max==1 is often known at compile time due to inlining.
                if max == 1 {
                    Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSet { bytes })
                } else {
                    let bytes = &bytes.unpack();
                    Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSet { bytes })
                }
            }
            Insn::AsciiRanges1(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSet { bytes })
            }
            Insn::AsciiRanges2(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSet { bytes })
            }
            Insn::AsciiRanges3(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSet { bytes })
            }
            &Insn::CodePointRange(range) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::CodePointRange { range })
            }
            Insn::MatchAny => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchAny::new())
            }
            Insn::MatchAnyExceptLineTerminator => Self::run_scm_loop_impl(
                input,
                pos,
                min,
                max,
                dir,
                scm::MatchAnyExceptLineTerminator::new(),
            ),
            &Insn::CharSet { lo, hi } => {
                let chars = unpack_char_set(lo, hi);
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::CharSet { chars })
            }
            &Insn::ByteSet2(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteArraySet(bytes))
            }
            &Insn::ByteSet3(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteArraySet(bytes))
            }
            &Insn::ByteSet4(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteArraySet(bytes))
            }
            Insn::ByteSeq1(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSeq(bytes))
            }
            Insn::ByteSeq2(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSeq(bytes))
            }
            Insn::ByteSeq3(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSeq(bytes))
            }
            Insn::ByteSeq4(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSeq(bytes))
            }
            Insn::ByteSeq5(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSeq(bytes))
            }
            Insn::ByteSeq6(bytes) => {
                Self::run_scm_loop_impl(input, pos, min, max, dir, scm::MatchByteSeq(bytes))
            }
            _ => {
                unreachable!("Missing SCM: {:?}", re.insns.iat(ip + 1));
            }
        }
    }

    // with_scm_loop_inline, not inlined, for the loop walks: they share this one
    // copy of the dispatch instead of each getting their own. Left to itself,
    // LLVM inlines this small wrapper, and with it the dispatch, into
    // try_at_pos, doubling its size and slowing every match that backtracks.
    #[inline(never)]
    fn with_scm_loop_impl<Dir: Direction>(
        re: &CompiledRegex,
        input: &Input,
        pos: Input::Position,
        min: usize,
        max: usize,
        dir: Dir,
        ip: IP,
    ) -> Option<(Input::Position, Input::Position)> {
        Self::with_scm_loop_inline(re, input, pos, min, max, dir, ip)
    }

    // jlens-regress: the code units a 1-char loop that failed to reach its
    // minimum read: those of the iterations that matched, and one more.
    #[cold]
    #[inline(never)]
    fn failed_walk<Dir: Direction>(
        re: &CompiledRegex,
        input: &Input,
        pos: Input::Position,
        min: usize,
        dir: Dir,
        ip: IP,
    ) -> usize {
        Self::with_scm_loop_impl(re, input, pos, 0, min, dir, ip)
            .map_or(0, |(_, end)| distance::<Dir, _>(pos, end))
            + 1
    }

    // jlens-regress: after a 1-char loop failed, count what it read unless its walk counted it
    // already, a minimum past LOOP1CHAR_POLL_ITERS.
    // \return whether the match was interrupted.
    #[cold]
    #[inline(never)]
    fn loop1char_failed<Dir: Direction>(
        &mut self,
        input: &Input,
        pos: Input::Position,
        min: usize,
        dir: Dir,
        ip: IP,
        countdown: &mut u32,
    ) -> bool {
        if !self.poll.interrupted && min <= LOOP1CHAR_POLL_ITERS {
            let read = Self::failed_walk(self.re, input, pos, min, dir, ip);
            self.poll.charge(countdown, read);
        }
        self.poll.interrupted
    }

    // jlens-regress: walk the minimum of a 1-char loop longer than LOOP1CHAR_POLL_ITERS in
    // chunks, counting the steps of each, and of a chunk that fails what it read.
    // \return the position after the minimum, or None if the loop failed or was interrupted
    // (`self.poll.interrupted`).
    #[cold]
    #[inline(never)]
    fn walk_minimum<Dir: Direction>(
        &mut self,
        input: &Input,
        dir: Dir,
        mut pos: Input::Position,
        min: usize,
        ip: IP,
        countdown: &mut u32,
    ) -> Option<Input::Position> {
        let mut left = min;
        while left > 0 {
            let n = left.min(LOOP1CHAR_POLL_ITERS);
            let Some((end, _)) = Self::with_scm_loop_impl(self.re, input, pos, n, n, dir, ip)
            else {
                let read = Self::failed_walk(self.re, input, pos, n, dir, ip);
                self.poll.charge(countdown, read);
                return None;
            };
            if self.poll.charge(countdown, distance::<Dir, _>(pos, end)) {
                return None;
            }
            pos = end;
            left -= n;
        }
        Some(pos)
    }

    // Run the greedy 1-char loop at \p ip from \p pos. The big idea here is that
    // we don't need to save our position every iteration: we know that our loop
    // body matches a single character so we can backtrack by matching a
    // character backwards.
    // \return where the loop stops, or None if it failed.
    // jlens-regress: with an interrupt, the walk counts a step for each code unit it walks on
    // `countdown`, at least every LOOP1CHAR_POLL_ITERS iterations, and returns None if
    // interrupted (`self.poll.interrupted`). The entries are the same as without one, as the
    // limit of the backtrack stack counts them.
    #[allow(clippy::too_many_arguments)]
    fn run_greedy_loop1char<Dir: Direction>(
        &mut self,
        input: &Input,
        dir: Dir,
        pos: Input::Position,
        id: Loop1CharID,
        min: usize,
        max: usize,
        ip: IP,
        countdown: &mut u32,
    ) -> Option<Input::Position> {
        // Take as many iterations as possible. Each other stopping point, back
        // to the end of the minimum iterations, is a retry. An entry counts how
        // far back its stopping points go in code units, which costs one
        // subtraction here; counting iterations would slow the walk. The walk
        // goes in chunks so that each entry's count fits.
        let poll = if I::ENABLED {
            LOOP1CHAR_POLL_ITERS
        } else {
            usize::MAX
        };
        // The iterations the last entry has room for: all of an entry's, when the next chunk
        // pushes one.
        let mut room = LOOP1CHAR_CHUNK_ITERS;
        let (pos, walk_min) = if I::ENABLED && min > LOOP1CHAR_POLL_ITERS {
            (self.walk_minimum(input, dir, pos, min, ip, countdown)?, 0)
        } else {
            (pos, min)
        };
        let mut left = max - min;
        let mut n = left.min(poll.min(room));
        let (mut start, mut end) =
            Self::with_scm_loop_impl(self.re, input, pos, walk_min, walk_min + n, dir, ip)?;
        let mut walked = distance::<Dir, _>(pos, end);
        loop {
            if I::ENABLED && self.poll.charge(countdown, walked) {
                return None;
            }
            let span = distance::<Dir, _>(start, end);
            debug_assert!(span <= 4 * LOOP1CHAR_CHUNK_ITERS, "Chunk too long");
            if I::ENABLED && room < LOOP1CHAR_CHUNK_ITERS {
                let Some(BacktrackInsn::GreedyLoop1Char { remaining, pos, .. }) =
                    self.bts.last_mut()
                else {
                    rs_unreachable!("The chunk before pushed an entry")
                };
                *remaining += span as u32;
                *pos = end;
            } else if span > 0 {
                self.bts.push(BacktrackInsn::GreedyLoop1Char {
                    id,
                    remaining: span as u32,
                    pos: end,
                });
            }
            left -= n;
            // Fewer than n code units means fewer than n iterations: the body
            // stopped matching.
            if left == 0 || span < n {
                return Some(end);
            }
            crate::util::cold_path();
            room -= n;
            let full = room == 0;
            if full {
                room = LOOP1CHAR_CHUNK_ITERS;
            }
            n = left.min(poll.min(room));
            start = end;
            (_, end) = Self::with_scm_loop_impl(self.re, input, start, 0, n, dir, ip)?;
            walked = distance::<Dir, _>(start, end);
            // Another entry grows the stack with the text, as an iteration of `LoopAgain` does.
            if full && walked > 0 && self.bts.len() > self.max_stack {
                return self.stack_exceeded();
            }
        }
    }

    // Run the non-greedy 1-char loop at \p ip from \p pos. It takes only the
    // minimum; each retry then tries one more iteration, so the loop never
    // looks further ahead than it has to.
    // \return where the loop stops, or None if it failed.
    // jlens-regress: counts its walk as run_greedy_loop1char does.
    #[allow(clippy::too_many_arguments)]
    fn run_nongreedy_loop1char<Dir: Direction>(
        &mut self,
        input: &Input,
        dir: Dir,
        pos: Input::Position,
        id: Loop1CharID,
        min: usize,
        max: usize,
        ip: IP,
        countdown: &mut u32,
    ) -> Option<Input::Position> {
        let (pos, walk_min) = if I::ENABLED && min > LOOP1CHAR_POLL_ITERS {
            (self.walk_minimum(input, dir, pos, min, ip, countdown)?, 0)
        } else {
            (pos, min)
        };
        let (min_pos, _) =
            Self::with_scm_loop_impl(self.re, input, pos, walk_min, walk_min, dir, ip)?;
        if I::ENABLED
            && self
                .poll
                .charge(countdown, distance::<Dir, _>(pos, min_pos))
        {
            return None;
        }
        if min < max {
            // Count the iterations the quantifier still allows, or 0 if it is
            // unbounded. The optimizer keeps bounded counts within a u32.
            let remaining = if max == usize::MAX { 0 } else { max - min };
            debug_assert!(remaining <= u32::MAX as usize, "Count should fit in u32");
            self.bts.push(BacktrackInsn::NonGreedyLoop1Char {
                id,
                remaining: remaining as u32,
                pos: min_pos,
            });
        }
        Some(min_pos)
    }

    // Run a lookaround instruction, which is either forwards or backwards
    // (according to Direction). The half-open range
    // start_group..end_group is the range of contained capture groups.
    // \return whether we matched and negate was false, or did not match but negate
    // is true.
    fn run_lookaround<Dir: Direction>(
        &mut self,
        input: &Input,
        ip: IP,
        pos: Input::Position,
        start_group: CaptureGroupID,
        end_group: CaptureGroupID,
        negate: bool,
    ) -> bool {
        // Copy capture groups, because if the match fails (or if we are inverted)
        // we need to restore these.
        let range = (start_group as usize)..(end_group as usize);
        // jlens-regress: saving the groups, and restoring them, counts a step for each; if
        // interrupted, the caller sees `self.poll.interrupted`. A lookaround with no groups, the
        // usual one, skips the count.
        if I::ENABLED && !range.is_empty() {
            let mut countdown = self.poll.countdown;
            let stop = self.poll.charge(&mut countdown, range.len());
            self.poll.countdown = countdown;
            if stop {
                return false;
            }
        }
        // jlens-regress: the groups go on `saved_groups`, reused by the next lookaround; nested
        // ones save theirs above.
        let store = self.lookarounds.get_or_insert_with(Default::default);
        let base = store.saved_groups.len();
        store
            .saved_groups
            .extend_from_slice(self.s.groups.iat(range.clone()));

        // Start with an "empty" backtrack stack. jlens-regress: the lookaround's is the top of
        // ours, above an `Exhausted` of its own, so that the stack's limit counts the entries of
        // every attempt live, and nested lookarounds hold no stack apart (upstream gives each
        // a new one).
        let sentinel = self.bts.len();
        self.bts.push(BacktrackInsn::Exhausted);
        let floor = core::mem::replace(&mut self.bts_floor, sentinel + 1);

        // Enter into the lookaround's instruction stream. jlens-regress: its loops count the
        // growth of the stack above its floor.
        let loop_depth = self.loop_depth;
        let matched = self.try_at_pos(*input, ip, pos, Dir::new()).is_some();
        if I::ENABLED {
            self.loop_depth = loop_depth;
        }

        // Put back our bts. The lookaround's attempt left only its `Exhausted`, which goes, or,
        // interrupted or past the stack's limit, nothing above the match's first entry.
        self.bts_floor = floor;
        self.bts.truncate(sentinel);
        let store = match self.lookarounds.as_deref_mut() {
            Some(store) => store,
            None => rs_unreachable!("The lookaround's storage was allocated above"),
        };

        // If we are a positive lookahead that successfully matched, retain the
        // capture groups (but we need to set up backtracking). Otherwise restore
        // them.
        if matched && !negate {
            // Save each bound the lookaround changed. A bound it left alone
            // needs nothing restored.
            for (idx, old) in store.saved_groups[base..].iter().enumerate() {
                debug_assert!(idx + (start_group as usize) < MAX_CAPTURE_GROUPS);
                let id = (idx as CaptureGroupID) + start_group;
                let cur = *self.s.groups.iat(id as usize);
                if cur.start != old.start {
                    self.bts.push(BacktrackInsn::SetCaptureGroup {
                        id,
                        pos: old.start,
                        is_start: true,
                    });
                }
                if cur.end != old.end {
                    self.bts.push(BacktrackInsn::SetCaptureGroup {
                        id,
                        pos: old.end,
                        is_start: false,
                    });
                }
            }
        } else {
            self.s
                .groups
                .mat(range)
                .copy_from_slice(&store.saved_groups[base..]);
        }
        store.saved_groups.truncate(base);
        matched != negate
    }

    /// jlens-regress: counts the entry on top of the backtrack stack, which a failure takes off
    /// it and goes on, and returns whether the match stops. An entry above `loop_depth` is a step:
    /// no iteration of a loop counted it, and the groups of a large pattern, set outside a loop
    /// or in an iteration that fails, may pop 131,070 for one failure. An entry at or below it,
    /// which an iteration counted, lowers it, so that the next iteration counts the stack's
    /// growth from where the failure left it. The entry a failure goes back to, the last it
    /// takes off, is the failure's own step.
    #[inline(always)]
    fn count_pop(&mut self, countdown: &mut u32) -> bool {
        let depth = self.bts.len();
        if depth > self.loop_depth {
            self.poll.tick(countdown)
        } else {
            self.loop_depth = depth - 1;
            false
        }
    }

    /// jlens-regress: fails the match whose backtrack stack grew past its limit, as an interrupt
    /// would, without asking it.
    #[cold]
    #[inline(never)]
    fn stack_exceeded(&mut self) -> Option<Input::Position> {
        self.poll.interrupted = true;
        self.bts.truncate(1);
        None
    }

    /// Attempt to backtrack.
    /// \return true if we backtracked, false if we exhaust the backtrack stack.
    /// jlens-regress: false also when the entries it takes off stop the match
    /// (`self.poll.interrupted`), each counted on `countdown`.
    fn try_backtrack<Dir: Direction>(
        &mut self,
        input: &Input,
        ip: &mut IP,
        pos: &mut Input::Position,
        dir: Dir,
        countdown: &mut u32,
    ) -> bool {
        loop {
            // We always have a single Exhausted instruction backstopping our stack,
            // so we do not need to check for empty bts.
            debug_assert!(!self.bts.is_empty(), "Backtrack stack should not be empty");
            let bt = match self.bts.last_mut() {
                Some(bt) => bt,
                None => rs_unreachable!("BT stack should never be empty"),
            };
            match bt {
                BacktrackInsn::Exhausted => return false,

                BacktrackInsn::SetPosition {
                    ip: saved_ip,
                    pos: saved_pos,
                } => {
                    *ip = *saved_ip as IP;
                    *pos = *saved_pos;
                    self.pop_backtrack();
                    return true;
                }
                &mut BacktrackInsn::PrevLoopIteration { id, entry } => {
                    let loop_data = self.s.loops.mat(id as usize);
                    debug_assert!(loop_data.iters >= 1, "No iteration to undo");
                    loop_data.iters -= 1;
                    loop_data.entry = entry;
                    if I::ENABLED && self.count_pop(countdown) {
                        return false;
                    }
                    self.pop_backtrack();
                }
                &mut BacktrackInsn::SetLoopData { id, iters, entry } => {
                    let loop_data = self.s.loops.mat(id as usize);
                    loop_data.iters = iters as usize;
                    loop_data.entry = entry;
                    if I::ENABLED && self.count_pop(countdown) {
                        return false;
                    }
                    self.pop_backtrack();
                }
                &mut BacktrackInsn::SetLoopIters { id, iters } => {
                    self.s.loops.mat(id as usize).iters = iters;
                    if I::ENABLED && self.count_pop(countdown) {
                        return false;
                    }
                    self.pop_backtrack();
                }
                &mut BacktrackInsn::SetCaptureGroup {
                    id,
                    pos: saved_pos,
                    is_start,
                } => {
                    let cg = self.s.groups.mat(id as usize);
                    if is_start {
                        cg.start = saved_pos;
                    } else {
                        cg.end = saved_pos;
                    }
                    if I::ENABLED && self.count_pop(countdown) {
                        return false;
                    }
                    self.pop_backtrack();
                }

                &mut BacktrackInsn::EnterNonGreedyLoop {
                    ip: loop_ip,
                    entering,
                    entry,
                } => {
                    self.pop_backtrack();
                    let loop_ip = loop_ip as IP;
                    *ip = loop_ip + 1;
                    *pos = entry;
                    let loop_id = match self.re.insns.iat(loop_ip) {
                        &Insn::EnterLoop { loop_id, .. }
                        | &Insn::EnterLoopLarge { loop_id, .. } => loop_id,
                        _ => rs_unreachable!("EnterNonGreedyLoop must point at a loop instruction"),
                    };
                    let loop_data = self.s.loops.mat(loop_id as usize);
                    debug_assert!(
                        entering || loop_data.iters >= 1,
                        "Continuing a run of a loop that has not been entered"
                    );
                    Self::prepare_to_enter_loop(&mut self.bts, *pos, loop_id, loop_data, entering);
                    return true;
                }

                BacktrackInsn::GreedyLoop1Char {
                    id,
                    remaining,
                    pos: stop,
                } => {
                    // The match failed with the loop stopped at `stop`; stop one
                    // character earlier, against the direction of travel.
                    let loop_ip = *self.loop1char_ips.iat(*id as usize) as IP;
                    let earlier = if Dir::FORWARD {
                        input.next_left_pos(*stop)
                    } else {
                        input.next_right_pos(*stop)
                    };
                    let Some(earlier) = earlier else {
                        rs_unreachable!("Should be able to step back since retries remain")
                    };
                    // In debug builds, this panics if the step went past the
                    // loop's minimum.
                    *remaining -= distance::<Dir, _>(earlier, *stop) as u32;
                    *pos = earlier;
                    *ip = loop_ip + 2;
                    if *remaining == 0 {
                        // That was the last retry.
                        self.pop_backtrack();
                    } else {
                        *stop = earlier;
                    }
                    return true;
                }

                BacktrackInsn::NonGreedyLoop1Char {
                    id,
                    remaining,
                    pos: stop,
                } => {
                    // The match failed with the loop stopped at `stop`; try one
                    // more iteration there. If the body does not match, no later
                    // stopping point exists either.
                    let loop_ip = *self.loop1char_ips.iat(*id as usize) as IP;
                    // With constant counts, this inlines to a single match.
                    let Some((later, _)) =
                        Self::with_scm_loop_inline(self.re, input, *stop, 1, 1, dir, loop_ip)
                    else {
                        if I::ENABLED && self.count_pop(countdown) {
                            return false;
                        }
                        self.pop_backtrack();
                        continue;
                    };
                    *pos = later;
                    *ip = loop_ip + 2;
                    if *remaining == 1 {
                        // That was the last iteration the quantifier allows.
                        self.pop_backtrack();
                    } else {
                        // An unbounded loop's 0 stays 0.
                        *remaining = remaining.saturating_sub(1);
                        *stop = later;
                    }
                    return true;
                }
            }
        }
    }

    /// jlens-regress: the code units from `pos` to the end of the text, in direction `Dir`.
    #[inline(always)]
    fn text_left<Dir: Direction>(input: &Input, pos: Input::Position) -> usize {
        if Dir::FORWARD {
            distance::<Dir, _>(pos, input.right_end())
        } else {
            distance::<Dir, _>(pos, input.left_end())
        }
    }

    /// Attempt to match at a given IP and position.
    fn try_at_pos<Dir: Direction>(
        &mut self,
        inp: Input,
        ip: IP,
        pos: Input::Position,
        dir: Dir,
    ) -> Option<Input::Position> {
        // jlens-regress: the attempt counts its steps on a local copy of the counter.
        if !I::ENABLED {
            return self.attempt(inp, ip, pos, dir, &mut 0);
        }
        let mut countdown = self.poll.countdown;
        // Each attempt starts on a stack that holds only `Exhausted` (above the floor of a
        // lookaround's).
        self.loop_depth = self.bts_floor;
        let result = self.attempt(inp, ip, pos, dir, &mut countdown);
        self.poll.countdown = countdown;
        result
    }

    /// The body of `try_at_pos`, which counts its steps on `countdown` (jlens-regress).
    #[inline(always)]
    fn attempt<Dir: Direction>(
        &mut self,
        inp: Input,
        mut ip: IP,
        mut pos: Input::Position,
        dir: Dir,
        countdown: &mut u32,
    ) -> Option<Input::Position> {
        debug_assert!(
            self.bts.len() == self.bts_floor,
            "Should be only initial exhausted backtrack insn"
        );
        // TODO: we are inconsistent about passing Input by reference or value.
        let input = &inp;
        let re = self.re;
        // These are not really loops, they are just labels that we effectively 'goto'
        // to.
        #[allow(clippy::never_loop)]
        'nextinsn: loop {
            'backtrack: loop {
                // Helper macro to either increment ip and go to the next insn, or backtrack.
                macro_rules! next_or_bt {
                    ($e:expr) => {
                        if $e {
                            ip += 1;
                            continue 'nextinsn;
                        } else {
                            break 'backtrack;
                        }
                    };
                }

                match re.insns.iat(ip) {
                    &Insn::CharSet { lo, hi } => {
                        let chars = unpack_char_set(lo, hi);
                        let m = scm::CharSet { chars }.matches(input, dir, &mut pos);
                        next_or_bt!(m);
                    }

                    &Insn::ByteSet2(bytes) => {
                        next_or_bt!(scm::MatchByteArraySet(bytes).matches(input, dir, &mut pos))
                    }
                    &Insn::ByteSet3(bytes) => {
                        next_or_bt!(scm::MatchByteArraySet(bytes).matches(input, dir, &mut pos))
                    }
                    &Insn::ByteSet4(bytes) => {
                        next_or_bt!(scm::MatchByteArraySet(bytes).matches(input, dir, &mut pos))
                    }

                    Insn::ByteSeq1(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq2(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq3(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq4(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq5(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq6(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq7(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq8(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq9(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq10(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq11(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq12(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq13(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq14(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    Insn::ByteSeq15(v) => {
                        next_or_bt!(cursor::try_match_lit(input, dir, &mut pos, v))
                    }
                    &Insn::ByteSeqN((start, end)) => {
                        let v = re.byte_literal_buffer.iat(start as usize..end as usize);
                        // jlens-regress: the comparison may be as long as the literal: a step for
                        // each byte, when it fits in the text left.
                        if I::ENABLED
                            && v.len() <= Self::text_left::<Dir>(input, pos)
                            && self.poll.charge(countdown, v.len())
                        {
                            self.bts.truncate(1);
                            return None;
                        }
                        next_or_bt!(input.match_byte_slice(dir, &mut pos, v))
                    }

                    Insn::AsciiBracket(bitmap) => next_or_bt!(
                        scm::MatchByteSet { bytes: bitmap }.matches(input, dir, &mut pos)
                    ),

                    Insn::AsciiRanges1(bytes) => {
                        next_or_bt!(scm::MatchByteSet { bytes }.matches(input, dir, &mut pos))
                    }
                    Insn::AsciiRanges2(bytes) => {
                        next_or_bt!(scm::MatchByteSet { bytes }.matches(input, dir, &mut pos))
                    }
                    Insn::AsciiRanges3(bytes) => {
                        next_or_bt!(scm::MatchByteSet { bytes }.matches(input, dir, &mut pos))
                    }
                    &Insn::CodePointRange(range) => {
                        next_or_bt!(scm::CodePointRange { range }.matches(input, dir, &mut pos))
                    }

                    &Insn::Bracket(idx) => {
                        next_or_bt!(
                            scm::Bracket {
                                bc: re.brackets.iat(idx as usize)
                            }
                            .matches(input, dir, &mut pos)
                        )
                    }

                    Insn::MatchAny => {
                        next_or_bt!(scm::MatchAny::new().matches(input, dir, &mut pos))
                    }

                    Insn::MatchAnyExceptLineTerminator => {
                        next_or_bt!(
                            scm::MatchAnyExceptLineTerminator::new().matches(input, dir, &mut pos)
                        )
                    }

                    &Insn::WordBoundary { invert } => {
                        // Copy the positions since these destructively move them.
                        let prev_wordchar = input
                            .peek_left(pos)
                            .is_some_and(Input::CharProps::is_word_char);
                        let curr_wordchar = input
                            .peek_right(pos)
                            .is_some_and(Input::CharProps::is_word_char);
                        let is_boundary = prev_wordchar != curr_wordchar;
                        next_or_bt!(is_boundary != invert)
                    }

                    &Insn::WordBoundaryUnicodeICase { invert } => {
                        let prev_wordchar = input
                            .peek_left(pos)
                            .is_some_and(Input::CharProps::is_word_char_unicode_icase);
                        let curr_wordchar = input
                            .peek_right(pos)
                            .is_some_and(Input::CharProps::is_word_char_unicode_icase);
                        let is_boundary = prev_wordchar != curr_wordchar;
                        next_or_bt!(is_boundary != invert)
                    }

                    Insn::StartOfLine { multiline } => {
                        let multiline = *multiline;
                        let matches = match input.peek_left(pos) {
                            None => true,
                            Some(c) if multiline && Input::CharProps::is_line_terminator(c) => true,
                            _ => false,
                        };
                        next_or_bt!(matches)
                    }
                    Insn::EndOfLine { multiline } => {
                        let multiline = *multiline;
                        let matches = match input.peek_right(pos) {
                            None => true, // we're at the right of the string
                            Some(c) if multiline && Input::CharProps::is_line_terminator(c) => true,
                            _ => false,
                        };
                        next_or_bt!(matches)
                    }

                    &Insn::Jump { target } => {
                        ip = target as usize;
                        continue 'nextinsn;
                    }

                    &Insn::BeginCaptureGroup(cg_idx) => {
                        // Forwards we enter at the start; backwards, at the end.
                        debug_assert!(
                            if Dir::FORWARD {
                                self.s.groups.iat(cg_idx as usize).end.is_none()
                            } else {
                                self.s.groups.iat(cg_idx as usize).start.is_none()
                            },
                            "Should not have already exited capture group we are entering"
                        );
                        self.set_capture_bound_with_bt(cg_idx, Dir::FORWARD, Some(pos));
                        next_or_bt!(true)
                    }

                    &Insn::EndCaptureGroup(cg_idx) => {
                        // Forwards we exit at the end; backwards, at the start.
                        debug_assert!(
                            if Dir::FORWARD {
                                self.s.groups.iat(cg_idx as usize).start_matched()
                            } else {
                                self.s.groups.iat(cg_idx as usize).end_matched()
                            },
                            "Capture group should have been entered"
                        );
                        self.set_capture_bound_with_bt(cg_idx, !Dir::FORWARD, Some(pos));
                        next_or_bt!(true)
                    }

                    &Insn::ResetCaptureGroups { start, end } => {
                        // jlens-regress: the groups that are clear already push nothing for the
                        // iteration to count.
                        if I::ENABLED
                            && self
                                .poll
                                .charge(countdown, (end - start) as usize / RESET_GROUPS_PER_STEP)
                        {
                            self.bts.truncate(1);
                            return None;
                        }
                        for cg_idx in start..end {
                            self.set_capture_bound_with_bt(cg_idx, true, None);
                            self.set_capture_bound_with_bt(cg_idx, false, None);
                        }
                        next_or_bt!(true)
                    }

                    &Insn::BackRef {
                        group: cg_idx,
                        icase,
                    } => {
                        let cg = self.s.groups.mat(cg_idx as usize);
                        // Backreferences to a capture group that did not match always succeed (ES5
                        // 15.10.2.9).
                        // Note we may be in the capture group we are examining, e.g. /(abc\1)/.
                        let matched;
                        if let Some(orig_range) = cg.as_range() {
                            // The comparison walks the group, which may be as long as the text:
                            // it counts a step for each code unit it may read (jlens-regress).
                            // A group longer than the text left fails at once; ignoring case,
                            // the comparison reads up to the end of the text.
                            if I::ENABLED {
                                let len = orig_range.end - orig_range.start;
                                let left = Self::text_left::<Dir>(input, pos);
                                let read = if icase {
                                    len.min(left)
                                } else if len <= left {
                                    len
                                } else {
                                    0
                                };
                                if self.poll.charge(countdown, read) {
                                    self.bts.truncate(1);
                                    return None;
                                }
                            }
                            if icase {
                                matched = matchers::backref_icase(input, dir, orig_range, &mut pos);
                            } else {
                                matched = matchers::backref(input, dir, orig_range, &mut pos);
                            }
                        } else {
                            // This group has not been exited and so the match succeeds (ES6
                            // 21.2.2.9).
                            matched = true;
                        }
                        next_or_bt!(matched)
                    }

                    &Insn::Lookahead {
                        negate,
                        start_group,
                        end_group,
                        continuation,
                    } => {
                        // jlens-regress: the lookaround's attempt counts on, and
                        // interrupts through, `self.poll`.
                        if I::ENABLED {
                            self.poll.countdown = *countdown;
                        }
                        let matched = self.run_lookaround::<Forward>(
                            input,
                            ip + 1,
                            pos,
                            start_group,
                            end_group,
                            negate,
                        );
                        if I::ENABLED {
                            *countdown = self.poll.countdown;
                        }
                        // jlens-regress: an interrupt, or the stack's limit, interrupt or not,
                        // stopped the lookaround: the match stops too.
                        if self.poll.interrupted {
                            self.bts.truncate(1);
                            return None;
                        }
                        if matched {
                            ip = continuation as IP;
                            continue 'nextinsn;
                        } else {
                            break 'backtrack;
                        }
                    }

                    &Insn::Lookbehind {
                        negate,
                        start_group,
                        end_group,
                        continuation,
                    } => {
                        // jlens-regress: the lookaround's attempt counts on, and
                        // interrupts through, `self.poll`.
                        if I::ENABLED {
                            self.poll.countdown = *countdown;
                        }
                        let matched = self.run_lookaround::<Backward>(
                            input,
                            ip + 1,
                            pos,
                            start_group,
                            end_group,
                            negate,
                        );
                        if I::ENABLED {
                            *countdown = self.poll.countdown;
                        }
                        // jlens-regress: as after a lookahead.
                        if self.poll.interrupted {
                            self.bts.truncate(1);
                            return None;
                        }
                        if matched {
                            ip = continuation as IP;
                            continue 'nextinsn;
                        } else {
                            break 'backtrack;
                        }
                    }

                    &Insn::Alt { secondary } => {
                        self.push_backtrack(BacktrackInsn::SetPosition { ip: secondary, pos });
                        next_or_bt!(true);
                    }

                    Insn::EnterLoop { .. } | Insn::EnterLoopLarge { .. } => {
                        // Entering a loop, not re-entering it.
                        match self.run_loop(&re.loop_fields(ip), pos, ip, true) {
                            Some(next_ip) => {
                                ip = next_ip;
                                continue 'nextinsn;
                            }
                            None => {
                                break 'backtrack;
                            }
                        }
                    }

                    &Insn::LoopAgain { begin } => {
                        // jlens-regress: only an iterating loop grows the stack past the size of
                        // the pattern, so its depth is checked here, interrupt or not.
                        let depth = self.bts.len();
                        if depth > self.max_stack {
                            return self.stack_exceeded();
                        }
                        if I::ENABLED {
                            let grown = depth.saturating_sub(self.loop_depth);
                            if self.poll.charge(countdown, 1 + grown) {
                                self.bts.truncate(1);
                                return None;
                            }
                            self.loop_depth = depth;
                        }
                        let begin = begin as IP;
                        match self.run_loop(&re.loop_fields(begin), pos, begin, false) {
                            Some(next_ip) => {
                                ip = next_ip;
                                continue 'nextinsn;
                            }
                            None => break 'backtrack,
                        }
                    }

                    &Insn::Loop1CharBody { id, bounds, greedy } => {
                        let LoopBounds {
                            min: min_iters,
                            max: max_iters,
                        } = bounds.into();
                        let stop = if greedy {
                            self.run_greedy_loop1char(
                                input, dir, pos, id, min_iters, max_iters, ip, countdown,
                            )
                        } else {
                            self.run_nongreedy_loop1char(
                                input, dir, pos, id, min_iters, max_iters, ip, countdown,
                            )
                        };
                        // The walk may be as long as the text: it counts a step for each code
                        // unit it walked or, when it fails to reach its minimum, for each it
                        // read, walked again to count them (jlens-regress). Failing with no more
                        // than its result keeps the walk's code as fast as upstream's. A minimum
                        // past LOOP1CHAR_POLL_ITERS counted what it read as it walked.
                        // A walk that an interrupt stopped returned None too.
                        if I::ENABLED
                            && stop.is_none()
                            && self.loop1char_failed(input, pos, min_iters, dir, ip, countdown)
                        {
                            self.bts.truncate(1);
                            return None;
                        }
                        let Some(stop) = stop else {
                            break 'backtrack;
                        };
                        pos = stop;
                        // Oh no where is the continuation? It's one past the loop
                        // body, which is one past the loop. Strap in!
                        ip += 2;
                        continue 'nextinsn;
                    }

                    Insn::Goal => {
                        // Keep all but the initial give-up bts. jlens-regress: and those below a
                        // lookaround's.
                        self.bts.truncate(self.bts_floor);
                        return Some(pos);
                    }

                    Insn::JustFail => {
                        break 'backtrack;
                    }
                }
            }

            // This after the backtrack loop.
            // A break 'backtrack will jump here.
            if I::ENABLED && self.poll.tick(countdown) {
                self.bts.truncate(1);
                return None;
            }
            if self.try_backtrack(input, &mut ip, &mut pos, dir, countdown) {
                continue 'nextinsn;
            } else {
                // jlens-regress: or the entries it took off stopped the match.
                if I::ENABLED && self.poll.interrupted {
                    self.bts.truncate(1);
                    return None;
                }
                // We have exhausted the backtracking stack. jlens-regress: or a loop over one
                // character emptied it at its limit, with no interrupt.
                debug_assert!(
                    self.bts.len() == self.bts_floor || self.poll.interrupted,
                    "Should have exhausted backtrack stack"
                );
                return None;
            }
        }

        // This is outside the nextinsn loop.
        // It is an error to get here.
        // Every instruction should either continue 'nextinsn, or break 'backtrack.
        {
            #![allow(unreachable_code)]
            rs_unreachable!("Should not fall to end of nextinsn loop")
        }
    }
}

#[derive(Debug)]
pub struct BacktrackExecutor<'r, Input: InputIndexer, I: Interrupt = NoInterrupt> {
    input: Input,
    matcher: MatchAttempter<'r, Input, I>,
}

impl<'r, 't, I: Interrupt> BacktrackExecutor<'r, Utf8Input<'t>, I> {
    pub(crate) fn with_interrupt(re: &'r CompiledRegex, text: &'t str, interrupt: I) -> Self {
        let input = Utf8Input::new(text, re.flags.unicode);
        Self {
            input,
            matcher: MatchAttempter::with_interrupt(re, input.left_end(), interrupt),
        }
    }

    /// jlens-regress: an executor that searches with the storage a completed search of the same
    /// text left, instead of allocating its own.
    pub(crate) fn with_storage(
        re: &'r CompiledRegex,
        text: &'t str,
        interrupt: I,
        storage: Storage<'t>,
    ) -> Self {
        Self {
            input: Utf8Input::new(text, re.flags.unicode),
            matcher: MatchAttempter {
                re,
                loop1char_ips: &re.loop1char_ips,
                bts: storage.bts,
                s: storage.s,
                poll: Poll::new(interrupt),
                loop_depth: 1,
                max_stack: MAX_BACKTRACK_STACK,
                bts_floor: 1,
                lookarounds: storage.lookarounds,
            },
        }
    }

    /// jlens-regress: the storage, for the next search of the text. A completed search leaves
    /// it as a new executor has it: one `Exhausted` backtrack and no group set; one that was
    /// interrupted may not, and its storage is not kept.
    pub(crate) fn into_storage(self) -> Storage<'t> {
        Storage {
            bts: self.matcher.bts,
            s: self.matcher.s,
            lookarounds: self.matcher.lookarounds,
        }
    }
}

/// jlens-regress: the storage of a backtracker over a `&str`, which a
/// [`Searcher`](crate::Searcher) keeps between the searches of one text.
#[derive(Debug)]
pub(crate) struct Storage<'t> {
    bts: Vec<BacktrackInsn<Utf8Input<'t>>>,
    s: State<<Utf8Input<'t> as InputIndexer>::Position>,
    lookarounds: Option<Box<Lookarounds<Utf8Input<'t>>>>,
}

// jlens-regress: over any interrupt, for the interruptible searches of UTF-16 text.
#[cfg(feature = "utf16")]
impl<'r, Input: InputIndexer, I: Interrupt> BacktrackExecutor<'r, Input, I> {
    pub(crate) fn new(input: Input, matcher: MatchAttempter<'r, Input, I>) -> Self {
        Self { input, matcher }
    }
}

impl<Input: InputIndexer, I: Interrupt> BacktrackExecutor<'_, Input, I> {
    /// jlens-regress: sets the most entries the backtrack stack holds before a match fails.
    pub(crate) fn set_max_stack(&mut self, entries: usize) {
        self.matcher.max_stack = entries;
    }

    /// jlens-regress: whether the interrupt stopped the last match.
    pub(crate) fn interrupted(&self) -> bool {
        self.matcher.poll.interrupted
    }

    /// jlens-regress: the steps counted since the interrupt was last asked.
    pub(crate) fn steps_since_asked(&self) -> u32 {
        crate::INTERRUPT_INTERVAL - self.matcher.poll.countdown
    }

    fn successful_match(&mut self, start: Input::Position, end: Input::Position) -> Match {
        // We want to simultaneously map our groups to offsets, and clear the groups.
        // A for loop is the easiest way to do this while satisfying the borrow checker.
        // TODO: avoid allocating so much.
        let mut captures = Vec::new();
        captures.reserve_exact(self.matcher.s.groups.len());
        for gd in self.matcher.s.groups.iter_mut() {
            captures.push(match gd.as_range() {
                Some(r) => Some(Range {
                    start: self.input.pos_to_offset(r.start),
                    end: self.input.pos_to_offset(r.end),
                }),
                None => None,
            });
            gd.start = None;
            gd.end = None;
        }
        Match {
            range: self.input.pos_to_offset(start)..self.input.pos_to_offset(end),
            captures,
            group_names: self.matcher.re.group_names.clone(),
        }
    }

    /// \return the next match for an anchored regex that only matches at the start.
    /// This avoids any string searching and only tries matching at the given position.
    fn next_match_anchored(
        &mut self,
        pos: Input::Position,
        next_start: &mut Option<Input::Position>,
    ) -> Option<Match> {
        let inp = self.input;
        // For anchored regexes, only try matching at the current position
        if let Some(end) = self.matcher.try_at_pos(inp, 0, pos, Forward::new()) {
            // jlens-regress: as in next_match_with_prefix_search.
            if self.matcher.poll.interrupted {
                return None;
            }
            // If we matched the empty string, we have to increment.
            if end != pos {
                *next_start = Some(end)
            } else {
                *next_start = inp.next_right_pos(end);
            }
            Some(self.successful_match(pos, end))
        } else {
            // Anchored regex failed to match at this position, no more matches
            None
        }
    }

    /// \return the next match, searching the remaining bytes using the given
    /// prefix searcher to quickly find the first potential match location.
    fn next_match_with_prefix_search<PrefixSearch: bytesearch::ByteSearcher>(
        &mut self,
        mut pos: Input::Position,
        next_start: &mut Option<Input::Position>,
        prefix_search: &PrefixSearch,
    ) -> Option<Match> {
        let inp = self.input;
        loop {
            // Find the next start location, or None if none.
            // Don't try this unless CODE_UNITS_ARE_BYTES - i.e. don't do byte searches
            // on UTF-16 or UCS2.
            if Input::CODE_UNITS_ARE_BYTES {
                pos = inp.find_bytes(pos, prefix_search)?;
            }
            if let Some(end) = self.matcher.try_at_pos(inp, 0, pos, Forward::new()) {
                // jlens-regress: a lookaround that passed the stack's limit failed, so the
                // match does not stand, interrupt or not.
                if self.matcher.poll.interrupted {
                    return None;
                }
                // If we matched the empty string, we have to increment.
                if end != pos {
                    *next_start = Some(end)
                } else {
                    *next_start = inp.next_right_pos(end);
                }
                return Some(self.successful_match(pos, end));
            }
            // jlens-regress: the interrupt or the stack's limit stopped the match.
            if self.matcher.poll.interrupted {
                return None;
            }
            // Didn't find it at this position, try the next one.
            pos = inp.next_right_pos(pos)?;
        }
    }

    /// \return the next match, searching the remaining code units using the
    /// given searcher to quickly find the first potential match location.
    #[cfg(feature = "utf16")]
    fn next_match_with_unit_search<UnitSearch: bytesearch::UnitSearcher>(
        &mut self,
        mut pos: Input::Position,
        next_start: &mut Option<Input::Position>,
        unit_search: &UnitSearch,
    ) -> Option<Match> {
        let inp = self.input;
        loop {
            // Find the next start location, or None if none.
            pos = inp.find_units(pos, unit_search)?;
            if let Some(end) = self.matcher.try_at_pos(inp, 0, pos, Forward::new()) {
                // jlens-regress: a lookaround that passed the stack's limit failed, so the
                // match does not stand, interrupt or not.
                if self.matcher.poll.interrupted {
                    return None;
                }
                // If we matched the empty string, we have to increment.
                if end != pos {
                    *next_start = Some(end)
                } else {
                    *next_start = inp.next_right_pos(end);
                }
                return Some(self.successful_match(pos, end));
            }
            // jlens-regress: stop once the interrupt or the stack's limit stopped the match, as
            // upstream stops once the budget runs out: we don't know if this position may have
            // matched.
            if self.matcher.poll.interrupted {
                return None;
            }
            // Didn't find it at this position, try the next one.
            pos = inp.next_right_pos(pos)?;
        }
    }
}

impl<Input: InputIndexer, I: Interrupt + core::fmt::Debug> exec::MatchProducer
    for BacktrackExecutor<'_, Input, I>
{
    type Position = Input::Position;

    fn initial_position(&self, offset: usize) -> Option<Self::Position> {
        self.input.try_move_right(self.input.left_end(), offset)
    }

    fn next_match(
        &mut self,
        pos: Input::Position,
        next_start: &mut Option<Input::Position>,
    ) -> Option<Match> {
        // UTF-16 and UCS-2 input cannot be searched for bytes, so it is searched
        // for the predicate's code units instead.
        #[cfg(feature = "utf16")]
        if !Input::CODE_UNITS_ARE_BYTES
            && !matches!(self.matcher.re.start_pred, StartPredicate::StartAnchored)
        {
            return match &self.matcher.re.unit_start_pred {
                UnitStartPredicate::Arbitrary => {
                    self.next_match_with_prefix_search(pos, next_start, &bytesearch::EmptyString {})
                }
                UnitStartPredicate::UnitSet1(units) => {
                    self.next_match_with_unit_search(pos, next_start, units)
                }
                UnitStartPredicate::UnitSet2(units) => {
                    self.next_match_with_unit_search(pos, next_start, units)
                }
                UnitStartPredicate::UnitSet3(units) => {
                    self.next_match_with_unit_search(pos, next_start, units)
                }
                UnitStartPredicate::UnitSeq(units) => self.next_match_with_unit_search(
                    pos,
                    next_start,
                    &bytesearch::UnitSequence::new(units),
                ),
                UnitStartPredicate::Latin1Bracket(bitmap) => {
                    self.next_match_with_unit_search(pos, next_start, bitmap)
                }
            };
        }

        match &self.matcher.re.start_pred {
            StartPredicate::Arbitrary => {
                self.next_match_with_prefix_search(pos, next_start, &bytesearch::EmptyString {})
            }
            StartPredicate::StartAnchored => self.next_match_anchored(pos, next_start),
            StartPredicate::ByteSet1(bytes) => {
                self.next_match_with_prefix_search(pos, next_start, bytes)
            }
            StartPredicate::ByteSet2(bytes) => {
                self.next_match_with_prefix_search(pos, next_start, bytes)
            }
            StartPredicate::ByteSet3(bytes) => {
                self.next_match_with_prefix_search(pos, next_start, bytes)
            }
            StartPredicate::ByteSeq(bytes) => {
                self.next_match_with_prefix_search(pos, next_start, bytes.as_ref())
            }
            StartPredicate::ByteBracket(bitmap) => {
                self.next_match_with_prefix_search(pos, next_start, bitmap)
            }
        }
    }
}

impl<'r, 't> exec::Executor<'r, 't> for BacktrackExecutor<'r, Utf8Input<'t>> {
    type AsAscii = BacktrackExecutor<'r, AsciiInput<'t>>;

    fn new(re: &'r CompiledRegex, text: &'t str) -> Self {
        let input = Utf8Input::new(text, re.flags.unicode);
        Self {
            input,
            matcher: MatchAttempter::new(re, input.left_end()),
        }
    }
}

impl<'r, 't> exec::Executor<'r, 't> for BacktrackExecutor<'r, AsciiInput<'t>> {
    type AsAscii = BacktrackExecutor<'r, AsciiInput<'t>>;

    fn new(re: &'r CompiledRegex, text: &'t str) -> Self {
        let input = AsciiInput::new(text, re.flags.unicode);
        Self {
            input,
            matcher: MatchAttempter::new(re, input.left_end()),
        }
    }
}
