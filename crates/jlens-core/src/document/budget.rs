//! A limit on the memory documents' conversions hold, shared by every thread (roadmap 0.40 #2),
//! which make room for one another before it refuses (0.41 #14).

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant};

use crate::error::Error;

/// A budget of the bytes that conversions of documents hold, shared by the threads that
/// convert them: [`Document::parse_within`](crate::Document::parse_within) and
/// [`Document::new_within`](crate::Document::new_within) count what a conversion allocates
/// before allocating it, and fail with `U1001` on the conversion that would pass the limit,
/// leaving nothing of it allocated or counted. The error's token is `documents`, which tells it
/// from the other limits'. The other conversions, and the evaluations, go on. A document gives
/// its bytes back when it is dropped.
///
/// It bounds what an application that converts large documents on several threads holds in
/// all, which no limit of one evaluation does: two conversions, each within the memory a
/// process has, may together pass it.
///
/// ```
/// use std::sync::Arc;
/// use jlens_core::{Document, MemoryBudget, ParseError};
///
/// let budget = Arc::new(MemoryBudget::new(4096));
/// let small = Document::parse_within(r#"{"a": [1, 2, 3]}"#, None, &budget).unwrap();
/// assert!(budget.held() > 0);
///
/// let large = format!("[{}]", vec![r#""some text""#; 1000].join(","));
/// let refused = Document::parse_within(&large, None, &budget);
/// assert!(matches!(refused, Err(ParseError::Limit(e)) if e.code() == "U1001"));
///
/// drop(small);
/// assert_eq!(budget.held(), 0);
/// ```
///
/// The bytes are those a document asks of its allocator, as
/// [`Document::memory_size`](crate::Document::memory_size) counts them, so the allocator holds
/// somewhat more: it rounds each allocation up, and keeps what is freed for its next ones.
///
/// A host whose threads keep conversions for their next evaluations may have them dropped
/// before the limit refuses anything: [`MemoryBudget::shedding`].
pub struct MemoryBudget {
    limit: AtomicUsize,
    held: AtomicUsize,
    /// Of the bytes held, those of [`MemoryBudget::charge`], which no thread drops for room.
    fixed: AtomicUsize,
    /// How many conversions were dropped.
    dropped: AtomicUsize,
    /// Drops some of what the calling thread keeps, in a budget that makes room.
    shed: Option<fn(usize) -> bool>,
    /// The turn to wait for room ([`take_turn`](MemoryBudget::take_turn)).
    turn: Mutex<Turn>,
    /// Tells the threads that want the turn that it ended.
    ended: Condvar,
    /// Whether the thread that has the turn waits for bytes now.
    waiting: AtomicBool,
    /// Tells that thread that bytes were given back.
    given: Condvar,
    asked: Apart,
    /// How long a thread waits for room while the bytes held do not change: none are given back
    /// or about to be, and no conversion is under way.
    quiet: Duration,
    /// How long it waits at most.
    longest: Duration,
}

/// Whether the target has threads, for one to wait for another. WebAssembly without them has
/// neither a clock nor a lock to wait with: there the limit refuses at once, and what tells the
/// threads that wait is left out of the package.
const THREADS: bool = cfg!(any(not(target_family = "wasm"), target_feature = "atomics"));

/// The bytes that the waiting thread lacks, or [`GIVING`]: apart from the bytes held, which
/// every conversion writes, as every thread reads this at each of its calls
/// ([`MemoryBudget::give_way`]).
#[repr(align(128))]
struct Apart(AtomicUsize);

/// What is asked for while a thread drops what it was asked for. No other drops anything then,
/// and the one that waits asks for nothing more: it may wake at any time, told or not (on
/// Windows, by whoever tells another condition variable whose address the system's table puts
/// beside).
const GIVING: usize = usize::MAX;

impl Apart {
    /// Writes what `change` makes of the value, unless it makes nothing of it: the value it
    /// replaced.
    fn change(&self, change: impl Fn(usize) -> Option<usize>) -> Option<usize> {
        let mut value = self.0.load(Ordering::Acquire);
        loop {
            let new = change(value)?;
            match (self.0).compare_exchange_weak(value, new, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return Some(value),
                Err(now) => value = now,
            }
        }
    }
}

impl MemoryBudget {
    /// A budget of `limit` bytes; `usize::MAX` sets no limit, and the budget only counts.
    pub const fn new(limit: usize) -> Self {
        MemoryBudget {
            limit: AtomicUsize::new(limit),
            held: AtomicUsize::new(0),
            fixed: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
            shed: None,
            turn: Mutex::new(Turn {
                taken: None,
                vain: None,
            }),
            ended: Condvar::new(),
            waiting: AtomicBool::new(false),
            given: Condvar::new(),
            asked: Apart(AtomicUsize::new(0)),
            quiet: Duration::from_millis(50),
            longest: Duration::from_secs(1),
        }
    }

    /// A budget of `limit` bytes for threads that keep some of what they count against it and
    /// can do without it, such as each thread's conversions of the documents that all of them
    /// share: it makes room for what the limit would refuse.
    ///
    /// `shed` drops some of what the calling thread keeps, but for what an evaluation under way
    /// uses: at least the bytes it is given, when there are as many. It returns whether it
    /// dropped anything. A thread that the limit refuses calls it where it is, in the middle of
    /// a conversion too, which then goes on; so `shed` neither converts a document nor charges
    /// the budget.
    ///
    /// A thread that has nothing left to drop asks the others, one of which drops as much at
    /// its next call of [`MemoryBudget::give_way`], and waits for what they give back. One
    /// thread waits at a time; the others that want to hold nothing of their conversions
    /// meanwhile, as each of several would hold what the others lack, and convert from the start
    /// in their turn. The limit refuses, with `U1001`, once the bytes held have not changed for
    /// 50 ms, or after a second. What was asked for stays asked of the other threads for 200 ms,
    /// during which the limit refuses at once unless one has dropped something since. It also
    /// refuses at once, with nothing dropped, what has no room beside the bytes of
    /// [`MemoryBudget::charge`], which no thread drops.
    ///
    /// ```
    /// use std::cell::RefCell;
    /// use std::sync::Arc;
    /// use jlens_core::{Document, MemoryBudget};
    ///
    /// thread_local!(static KEPT: RefCell<Vec<Document>> = const { RefCell::new(Vec::new()) });
    ///
    /// /// Drops this thread's conversions, the first it made first.
    /// fn shed(bytes: usize) -> bool {
    ///     KEPT.with_borrow_mut(|kept| {
    ///         let mut given = 0;
    ///         let enough = kept.iter().position(|document| {
    ///             given += document.charged().unwrap_or(0);
    ///             given >= bytes
    ///         });
    ///         kept.drain(..enough.map_or(kept.len(), |last| last + 1)).count() > 0
    ///     })
    /// }
    ///
    /// let budget = Arc::new(MemoryBudget::shedding(10_000, shed));
    /// let text = format!("[{}]", vec!["1"; 100].join(","));
    /// for _ in 0..50 {
    ///     // More than 10,000 bytes in all: the first conversions give way to the last.
    ///     let document = Document::parse_within(&text, None, &budget).unwrap();
    ///     KEPT.with_borrow_mut(|kept| kept.push(document));
    /// }
    /// assert!(budget.held() <= 10_000);
    /// ```
    pub const fn shedding(limit: usize, shed: fn(usize) -> bool) -> Self {
        let mut budget = MemoryBudget::new(limit);
        budget.shed = Some(shed);
        budget
    }

    /// The limit, in bytes; `usize::MAX` when there is none.
    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// Changes the limit. What is already held stays, even past a lower limit; the conversions
    /// that follow count against the new one.
    pub fn set_limit(&self, limit: usize) {
        self.limit.store(limit, Ordering::Relaxed);
        // What the other limit refused may have room now.
        self.locked().vain = None;
    }

    /// The bytes the budget's conversions hold now, and those that conversions under way have
    /// set aside: each takes from the budget 64 KiB at a time, and gives back what it did not
    /// use when it ends.
    pub fn held(&self) -> usize {
        self.held.load(Ordering::Relaxed)
    }

    /// Counts `bytes` that the caller is about to allocate and keep, such as a document's text,
    /// against the budget: they are given back when the [`Charge`] is dropped. Fails with
    /// `U1001` when they would pass the limit, counting nothing.
    pub fn charge(self: &Arc<Self>, bytes: usize) -> Result<Charge, Error> {
        if !self.take(bytes) && !self.make_room(bytes, bytes) {
            if !self.take_turn(bytes) {
                return Err(self.refusal());
            }
            self.end_turn();
        }
        self.fixed.fetch_add(bytes, Ordering::Relaxed);
        Ok(Charge {
            budget: self.clone(),
            bytes,
            fixed: true,
        })
    }

    /// Takes `bytes` from the budget, unless they would pass its limit.
    fn take(&self, bytes: usize) -> bool {
        let limit = self.limit();
        let mut held = self.held.load(Ordering::Relaxed);
        loop {
            let Some(after) = held.checked_add(bytes).filter(|&after| after <= limit) else {
                return false;
            };
            match self
                .held
                .compare_exchange_weak(held, after, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return true,
                Err(now) => held = now,
            }
        }
    }

    fn give_back(&self, bytes: usize) {
        if bytes == 0 {
            return;
        }
        // In one order with `wait`, which says that it waits before it looks at the bytes
        // held: it finds these given back, or is found waiting here.
        self.held.fetch_sub(bytes, Ordering::SeqCst);
        if THREADS && self.waiting.load(Ordering::SeqCst) {
            self.wake();
        }
    }

    #[cold]
    fn wake(&self) {
        // The thread that waits has the lock from its last look at the bytes held until it
        // sleeps: past the lock, it is told.
        drop(self.locked());
        self.given.notify_one();
    }

    fn locked(&self) -> MutexGuard<'_, Turn> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether nothing that the threads drop makes room for a conversion or a charge of `bytes`.
    fn hopeless(&self, bytes: usize) -> bool {
        let fixed = self.fixed.load(Ordering::Relaxed);
        fixed
            .checked_add(bytes)
            .is_none_or(|all| all > self.limit())
    }

    /// The bytes to give back before the limit allows `bytes` more: 0 when it does, and all
    /// there are when they would pass what can be counted.
    fn lacking(&self, bytes: usize) -> usize {
        match self.held().checked_add(bytes) {
            Some(after) => after.saturating_sub(self.limit()),
            None => usize::MAX,
        }
    }

    /// Takes `bytes`, the last of a conversion's or a charge's `all`, which the limit refused,
    /// once this thread has dropped enough of what it keeps.
    #[cold]
    fn make_room(&self, bytes: usize, all: usize) -> bool {
        let Some(shed) = self.shed.filter(|_| !self.hopeless(all)) else {
            return false;
        };
        loop {
            let lacking = self.lacking(bytes);
            if lacking != 0 && !shed(lacking) {
                return false;
            }
            if self.take(bytes) {
                return true;
            }
        }
    }

    /// Has this thread take the turn to wait for the room that others make, and `all` the bytes
    /// of its conversion or charge; `false`, with neither, when it waited in vain, or would. One
    /// thread has the turn at a time, until [`end_turn`](MemoryBudget::end_turn): a conversion
    /// waits with the bytes it took so far, and of two that did, each would hold what the other
    /// lacks.
    #[cold]
    fn take_turn(&self, all: usize) -> bool {
        if !THREADS || self.shed.is_none() || self.hopeless(all) {
            return false;
        }
        let mut patience = Patience::new(self);
        let mut turn = self.locked();
        // No thread gave way a moment ago, nor since, though what was lacking is still asked for.
        let dropped = self.dropped.load(Ordering::Relaxed);
        if self.vain(&turn).is_some_and(|vain| vain.dropped == dropped) && !self.giving() {
            return false;
        }
        while turn.taken.is_some() {
            let more;
            (turn, more) = patience.sleep(self, &self.ended, turn);
            if turn.taken.is_some() && !more {
                return false;
            }
        }
        turn.taken = Some(patience);
        drop(turn);
        let taken = self.wait(all, all);
        if !taken {
            self.end_turn();
        }
        taken
    }

    fn end_turn(&self) {
        self.locked().taken = None;
        self.ended.notify_one();
    }

    /// Takes `bytes`, the last of `all`, in this thread's turn, once the others, which it asks
    /// to, have given back enough.
    fn wait(&self, bytes: usize, all: usize) -> bool {
        let mut turn = self.locked();
        let Some(mut patience) = turn.taken else {
            return false;
        };
        let dropped = self.dropped.load(Ordering::Relaxed);
        self.waiting.store(true, Ordering::Relaxed);
        // Said before the bytes held are looked at: see `give_back`.
        fence(Ordering::SeqCst);
        let mut more = true;
        let taken = loop {
            if self.take(bytes) {
                break true;
            }
            if !more || self.hopeless(all) {
                break false;
            }
            self.ask(|| self.lacking(bytes));
            (turn, more) = patience.sleep(self, &self.given, turn);
        };
        self.waiting.store(false, Ordering::Relaxed);
        turn.taken = Some(patience);
        let vain = !taken && !self.hopeless(all);
        if vain {
            turn.vain = Some(Vain {
                by: thread::current().id(),
                dropped,
                at: Instant::now(),
            });
        }
        // What nobody gave stays asked for, by those that the limit refuses next.
        self.ask(|| if vain { self.lacking(bytes) } else { 0 });
        taken
    }

    /// Asks the other threads for the bytes that `lacking` tells, unless one is giving some: its
    /// end is told ([`give`](MemoryBudget::give)). They are counted once that is known, or the
    /// bytes of one that just ended would be asked for again.
    fn ask(&self, lacking: impl Fn() -> usize) {
        self.asked
            .change(|asked| (asked != GIVING).then(|| lacking().min(GIVING - 1)));
    }

    fn giving(&self) -> bool {
        self.asked.0.load(Ordering::Relaxed) == GIVING
    }

    /// The last wait that ended in vain, if it did a moment ago.
    fn vain(&self, turn: &Turn) -> Option<Vain> {
        turn.vain.filter(|vain| vain.at.elapsed() < 4 * self.quiet)
    }

    /// Has the calling thread drop some of what it keeps, as a budget that makes room asks
    /// ([`MemoryBudget::shedding`]), when another waits for it. One atomic load when none does:
    /// a host calls it as each call of its own begins and ends.
    #[inline]
    pub fn give_way(&self) {
        if self.asked.0.load(Ordering::Relaxed) != 0 {
            self.give();
        }
    }

    #[cold]
    fn give(&self) {
        let Some(shed) = self.shed.filter(|_| self.wanted()) else {
            return;
        };
        let answer = |asked| (asked != 0 && asked != GIVING).then_some(GIVING);
        let Some(asked) = self.asked.change(answer) else {
            return;
        };
        let given = shed(asked);
        // What this thread does not have is asked of the others.
        (self.asked.0).store(if given { 0 } else { asked }, Ordering::Release);
        if THREADS && given && self.waiting.load(Ordering::Relaxed) {
            // For it to ask for what it still lacks.
            self.wake();
        }
    }

    /// Whether another thread waits for what is asked, or did in vain a moment ago. What was
    /// asked before is forgotten.
    fn wanted(&self) -> bool {
        if self.waiting.load(Ordering::Relaxed) {
            return true;
        }
        // A thread that has the lock may be about to ask: the next call answers it.
        let Ok(turn) = self.turn.try_lock() else {
            return false;
        };
        if self.waiting.load(Ordering::Relaxed) {
            return true;
        }
        match self.vain(&turn) {
            Some(vain) => vain.by != thread::current().id(),
            None => {
                self.ask(|| 0);
                false
            }
        }
    }

    /// The error of a conversion refused, told from the other size limits by its token: a host
    /// may make room, as by collecting the documents it dropped, and convert again.
    pub(crate) fn refusal(&self) -> Error {
        Error::new("U1001").with("token", "documents").with(
            "message",
            format!(
                "The documents' conversions would pass their memory limit of {} bytes",
                self.limit()
            ),
        )
    }
}

impl fmt::Debug for MemoryBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryBudget")
            .field("limit", &self.limit())
            .field("held", &self.held())
            .finish()
    }
}

/// Who waits for room.
struct Turn {
    /// How long the thread that has the turn waits, if one has.
    taken: Option<Patience>,
    /// The last wait that ended in vain ([`MemoryBudget::vain`]).
    vain: Option<Vain>,
}

/// A wait for room that ended in vain.
#[derive(Clone, Copy)]
struct Vain {
    /// The thread that waited.
    by: ThreadId,
    /// How many conversions had been dropped as it began.
    dropped: usize,
    /// When it ended.
    at: Instant,
}

/// How long a thread waits for room.
#[derive(Clone, Copy)]
struct Patience {
    /// The bytes held as it last looked.
    held: usize,
    /// When it stops, whatever they are.
    end: Instant,
}

impl Patience {
    fn new(budget: &MemoryBudget) -> Self {
        Patience {
            held: budget.held(),
            end: Instant::now() + budget.longest,
        }
    }

    /// Sleeps with `lock` let go until `told` something, or for the budget's `quiet`: the lock
    /// again, and whether to go on waiting.
    fn sleep<'l>(
        &mut self,
        budget: &MemoryBudget,
        told: &Condvar,
        lock: MutexGuard<'l, Turn>,
    ) -> (MutexGuard<'l, Turn>, bool) {
        let left = self.end.saturating_duration_since(Instant::now());
        let (lock, slept) = told
            .wait_timeout(lock, left.min(budget.quiet))
            .unwrap_or_else(PoisonError::into_inner);
        let held = budget.held();
        let changed = std::mem::replace(&mut self.held, held) != held || budget.giving();
        (
            lock,
            !slept.timed_out() || (changed && Instant::now() < self.end),
        )
    }
}

/// Bytes counted against a [`MemoryBudget`], given back when it is dropped.
pub struct Charge {
    budget: Arc<MemoryBudget>,
    bytes: usize,
    /// Whether [`MemoryBudget::charge`] counted them, not a conversion.
    fixed: bool,
}

impl Charge {
    /// The bytes counted.
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        if self.fixed {
            self.budget.fixed.fetch_sub(self.bytes, Ordering::Relaxed);
        } else {
            self.budget.dropped.fetch_add(1, Ordering::Relaxed);
        }
        self.budget.give_back(self.bytes);
    }
}

impl fmt::Debug for Charge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Charge").field(&self.bytes).finish()
    }
}

/// What a conversion under way has counted against a budget, and set aside from it.
pub(crate) struct Counting {
    budget: Arc<MemoryBudget>,
    /// The bytes counted so far.
    used: usize,
    /// The bytes taken from the budget, at least `used`.
    taken: usize,
    /// Whether a count passed the limit: the conversion fails.
    refused: bool,
    /// Whether its thread has the turn to wait for room: a conversion begun
    /// [`again`](Counting::again).
    turn: bool,
}

impl Counting {
    /// What a conversion takes from its budget at a time, so that the threads converting share
    /// one atomic counter at a cost that stays out of the conversion's time.
    const STEP: usize = 64 * 1024;

    pub(crate) fn new(budget: &Arc<MemoryBudget>) -> Self {
        Counting {
            budget: budget.clone(),
            used: 0,
            taken: 0,
            refused: false,
            turn: false,
        }
    }

    /// Counts `bytes` about to be allocated; `false` when they would pass the limit, or the
    /// count `usize`, and from then on.
    #[inline]
    pub(crate) fn count(&mut self, bytes: usize) -> bool {
        if self.refused {
            return false;
        }
        let Some(used) = self.used.checked_add(bytes) else {
            self.refused = true;
            return false;
        };
        self.used = used;
        if self.used <= self.taken {
            return true;
        }
        self.take()
    }

    #[cold]
    fn take(&mut self) -> bool {
        let short = self.used - self.taken;
        // A step when the budget has room for it, else what is short.
        for bytes in [short.max(Self::STEP), short] {
            if self.budget.take(bytes) {
                self.taken += bytes;
                return true;
            }
        }
        if self.make_room(short) {
            self.taken += short;
            return true;
        }
        self.refused = true;
        false
    }

    /// Takes the `short` bytes that the limit refused, once this thread or, in its turn, the
    /// others made room for them.
    fn make_room(&mut self, short: usize) -> bool {
        self.budget.make_room(short, self.used) || (self.turn && self.budget.wait(short, self.used))
    }

    pub(crate) fn refused(&self) -> bool {
        self.refused
    }

    /// The charge of the conversion, which gives back what it took and did not use.
    pub(crate) fn finish(mut self) -> Charge {
        debug_assert!(!self.refused);
        let taken = std::mem::replace(&mut self.taken, 0);
        self.budget.give_back(taken - self.used);
        Charge {
            budget: self.budget.clone(),
            bytes: self.used,
            fixed: false,
        }
    }

    /// Gives back what a refused conversion took, once what it made is freed, and counts it from
    /// the start in the thread's turn to wait for room, with as many bytes taken as it had
    /// counted; or the error of its refusal, when it had its turn, waited in vain, or would.
    pub(crate) fn again(self) -> Result<Counting, Error> {
        let (budget, used, had) = (self.budget.clone(), self.used, self.turn);
        drop(self);
        if had || !budget.take_turn(used) {
            return Err(budget.refusal());
        }
        Ok(Counting {
            budget,
            used: 0,
            taken: used,
            refused: false,
            turn: true,
        })
    }
}

impl Drop for Counting {
    /// A conversion that fails gives back what it took; one that had the turn ends it.
    fn drop(&mut self) {
        self.budget.give_back(self.taken);
        if THREADS && self.turn {
            self.budget.end_turn();
        }
    }
}

/// Why [`Document::parse_within`](crate::Document::parse_within) or
/// [`Document::parse_with`](crate::Document::parse_with) made no document.
#[derive(Debug)]
pub enum ParseError {
    /// The text is not JSON, or nests more than 1,000 levels deep.
    Json(serde_json::Error),
    /// The document would pass its budget's limit: a `U1001` error.
    Limit(Error),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Json(error) => error.fmt(f),
            ParseError::Limit(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ParseError::Json(error) => Some(error),
            ParseError::Limit(error) => Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::sync::Barrier;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;

    use super::*;
    use crate::Document;

    thread_local! {
        /// The conversions this thread keeps, as a host's would.
        static KEPT: RefCell<Vec<Document>> = const { RefCell::new(Vec::new()) };
        /// How many times it was asked to drop some.
        static SHEDS: Cell<usize> = const { Cell::new(0) };
    }

    fn keep(document: Document) {
        KEPT.with_borrow_mut(|kept| kept.push(document));
    }

    fn kept() -> usize {
        KEPT.with_borrow(Vec::len)
    }

    /// Drops this thread's conversions, the first it made first.
    fn shed(bytes: usize) -> bool {
        SHEDS.set(SHEDS.get() + 1);
        let mut given = 0;
        let dropped: Vec<Document> = KEPT.with_borrow_mut(|kept| {
            let enough = kept.iter().position(|document| {
                given += document.charged().unwrap();
                given >= bytes
            });
            kept.drain(..enough.map_or(kept.len(), |last| last + 1))
                .collect()
        });
        !dropped.is_empty()
    }

    /// A budget that makes room, whose threads wait for it as long as `quiet` and `longest` say:
    /// so long that a loaded machine passes no test for them, or so little that a test which
    /// waits in vain is short.
    fn budget(limit: usize, quiet: u64, longest: u64) -> Arc<MemoryBudget> {
        let mut budget = MemoryBudget::shedding(limit, shed);
        budget.quiet = Duration::from_millis(quiet);
        budget.longest = Duration::from_millis(longest);
        Arc::new(budget)
    }

    /// A document that several steps of [`Counting::STEP`] count, and what its conversion holds.
    fn text() -> (String, usize) {
        let items: Vec<String> = (0..2_000).map(|i| format!(r#"{{"id": {i}}}"#)).collect();
        let text = format!("[{}]", items.join(","));
        let size = Document::parse(&text).unwrap().memory_size();
        assert!(size > 3 * Counting::STEP);
        (text, size)
    }

    fn refused(result: Result<Document, ParseError>) -> bool {
        match result {
            Ok(_) => false,
            Err(ParseError::Limit(error)) => error.code() == "U1001",
            Err(ParseError::Json(error)) => panic!("{error}"),
        }
    }

    #[test]
    fn a_thread_drops_what_it_keeps_before_it_is_refused() {
        let (text, size) = text();
        let budget = budget(3 * size + 100, 60_000, 60_000);
        for _ in 0..10 {
            keep(Document::parse_within(&text, None, &budget).unwrap());
        }
        assert_eq!((kept(), budget.held()), (3, 3 * size));
        // A charge is given the room of as many as it takes, and a conversion of JSON its own.
        let charge = budget.charge(size + 200).unwrap();
        assert_eq!((kept(), budget.held()), (1, 2 * size + 200));
        drop(charge);
        budget.set_limit(size + 100);
        let json = serde_json::from_str(&text).unwrap();
        let converted = Document::new_within(&json, &budget).unwrap();
        // Smaller than that of the text, whose arrays grew as they were read.
        let smaller = converted.charged().unwrap();
        assert_eq!((kept(), budget.held()), (0, smaller));
        drop(converted);
        budget.set_limit(3 * size + 100);
        keep(Document::parse_within(&text, None, &budget).unwrap());
        // What does not fit beside the charges, whatever is dropped, is refused with nothing
        // dropped.
        let charge = budget.charge(size + 200).unwrap();
        let sheds = SHEDS.get();
        assert!(budget.charge(2 * size).is_err());
        assert!(budget.charge(usize::MAX).is_err());
        assert_eq!((kept(), SHEDS.get()), (1, sheds));
        drop(charge);
        // Nor is there room for more than can be counted, with no limit.
        budget.set_limit(usize::MAX);
        let charge = budget.charge(1).unwrap();
        assert!(budget.charge(usize::MAX).is_err());
        assert_eq!((kept(), SHEDS.get()), (1, sheds));
        drop(charge);
        // A conversion larger than the limit is refused where it passes it.
        budget.set_limit(smaller - 1);
        assert!(refused(Document::parse_within(&text, None, &budget)));
        assert!(Document::new_within(&json, &budget).is_err());
        assert_eq!(budget.held(), 0);
    }

    #[test]
    fn threads_refused_at_once_convert_one_after_another() {
        // Room for one conversion and a half: of the threads that convert at once, each would
        // hold the part that the others lack.
        let (text, size) = text();
        let budget = budget(size + size / 2, 60_000, 60_000);
        let started = Barrier::new(4);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    started.wait();
                    for _ in 0..25 {
                        let document = Document::parse_within(&text, None, &budget).unwrap();
                        assert_eq!(document.charged(), Some(size));
                        thread::yield_now();
                        drop(document);
                        budget.give_way();
                    }
                });
            }
        });
        assert_eq!(budget.held(), 0);
        assert!(budget.locked().taken.is_none(), "the turn ended");
    }

    #[test]
    fn a_thread_that_calls_gives_way_to_one_that_waits() {
        let (text, size) = text();
        // With room for the steps that two conversions at once set aside.
        let budget = budget(4 * size + 2 * Counting::STEP, 60_000, 60_000);
        let (kept_there, served) = (Barrier::new(3), AtomicBool::new(false));
        // Two threads keep two conversions each, and call all the time.
        let left: usize = thread::scope(|scope| {
            let callers: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(|| {
                        for _ in 0..2 {
                            keep(Document::parse_within(&text, None, &budget).unwrap());
                        }
                        kept_there.wait();
                        while !served.load(Ordering::Relaxed) {
                            budget.give_way();
                            thread::yield_now();
                        }
                        kept()
                    })
                })
                .collect();
            kept_there.wait();
            // This one keeps nothing. One of them answers it, not both.
            let charge = budget.charge(size).unwrap();
            served.store(true, Ordering::Relaxed);
            let left = callers
                .into_iter()
                .map(|caller| caller.join().unwrap())
                .sum();
            assert_eq!(charge.bytes(), size);
            left
        });
        assert_eq!(left, 3);
        assert_eq!(budget.held(), 0);
        assert_eq!(budget.asked.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_thread_waits_no_longer_than_the_others_may_give() {
        let (text, size) = text();
        // Another thread keeps a conversion, and calls no more.
        let budget = budget(size + size / 2, 5, 10_000);
        let (kept_there, done) = (Barrier::new(2), Barrier::new(2));
        thread::scope(|scope| {
            let idle = scope.spawn(|| {
                keep(Document::parse_within(&text, None, &budget).unwrap());
                kept_there.wait();
                done.wait();
            });
            kept_there.wait();
            for _ in 0..2 {
                assert!(refused(Document::parse_within(&text, None, &budget)));
                assert!(budget.charge(size).is_err());
                assert_eq!(budget.held(), size, "nothing of what was refused stays");
            }
            // There is still room for what fits.
            assert!(budget.charge(size / 2).is_ok());
            done.wait();
            // Joined, as a scope alone does not wait for what the thread keeps to be dropped.
            idle.join().unwrap();
        });
        assert_eq!(budget.held(), 0);
    }

    #[test]
    fn one_thread_gives_at_a_time_and_is_waited_for() {
        static GIVES: AtomicBool = AtomicBool::new(false);
        static ENOUGH: AtomicBool = AtomicBool::new(false);
        /// Drops what this thread keeps, once told to.
        fn slowly(bytes: usize) -> bool {
            if kept() == 0 {
                return shed(bytes);
            }
            GIVES.store(true, Ordering::Relaxed);
            while !ENOUGH.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            shed(bytes)
        }
        let (text, size) = text();
        let mut budget = MemoryBudget::shedding(size + size / 2, slowly);
        budget.quiet = Duration::from_millis(5);
        budget.longest = Duration::from_secs(60);
        let budget = Arc::new(budget);
        let kept_there = Barrier::new(2);
        thread::scope(|scope| {
            scope.spawn(|| {
                keep(Document::parse_within(&text, None, &budget).unwrap());
                kept_there.wait();
                while kept() == 1 {
                    budget.give_way();
                    thread::yield_now();
                }
            });
            kept_there.wait();
            // Asked for by a thread that waits, so that the next finds it under way.
            budget.waiting.store(true, Ordering::Relaxed);
            budget.ask(|| size);
            while !GIVES.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            let waits = scope.spawn(|| budget.charge(size).is_ok());
            // Ten times as long as a thread waits while nothing happens, and woken for nothing.
            let mut waited = true;
            for _ in 0..10 {
                thread::sleep(budget.quiet);
                budget.wake();
                budget.give_way();
                waited &= budget.giving() && !waits.is_finished();
            }
            ENOUGH.store(true, Ordering::Relaxed);
            assert!(waits.join().unwrap() && waited);
            assert_eq!(SHEDS.get(), 0, "this thread is not asked");
        });
        assert_eq!(budget.held(), 0);
    }

    #[test]
    fn what_a_wait_in_vain_asked_for_stays_asked() {
        let (text, size) = text();
        let budget = budget(2 * size + 100, 200, 60_000);
        let (tell, told) = mpsc::channel();
        let (say, said) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn({
                let (text, budget) = (&text, &budget);
                move || {
                    for _ in 0..2 {
                        keep(Document::parse_within(text, None, budget).unwrap());
                    }
                    say.send(()).unwrap();
                    // It calls once, when it is told to, or the test failed.
                    let _ = told.recv();
                    budget.give_way();
                    let _ = say.send(());
                    let _ = told.recv();
                    assert_eq!(kept(), 1);
                }
            });
            // Dropped where the test fails, for the thread to end.
            let tell = tell;
            said.recv().unwrap();
            let begun = Instant::now();
            assert!(refused(Document::parse_within(&text, None, &budget)));
            assert!(begun.elapsed() >= budget.quiet / 2);
            let begun = Instant::now();
            for _ in 0..20 {
                assert!(refused(Document::parse_within(&text, None, &budget)));
            }
            // Twenty waits would take four seconds.
            assert!(begun.elapsed() < 10 * budget.quiet);
            tell.send(()).unwrap();
            said.recv().unwrap();
            // The room is there, though that thread calls no more.
            assert!(!refused(Document::parse_within(&text, None, &budget)));
            tell.send(()).unwrap();
        });
    }

    #[test]
    fn what_nobody_gives_is_not_asked_for_long() {
        let (text, size) = text();
        let budget = budget(size + 100, 10, 1_000);
        // This thread uses it, and has nothing to drop.
        let used = Document::parse_within(&text, None, &budget).unwrap();
        assert!(refused(Document::parse_within(&text, None, &budget)));
        assert!(budget.asked.0.load(Ordering::Relaxed) > 0);
        // Once it no longer uses it, it drops nothing for itself, at any time.
        keep(used);
        budget.give_way();
        assert_eq!(kept(), 1);
        thread::sleep(5 * budget.quiet);
        budget.give_way();
        assert_eq!(kept(), 1);
        assert_eq!(budget.asked.0.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_wait_ends_though_bytes_are_given_back_all_the_time() {
        let budget = budget(1_000, 60_000, 50);
        let (held, done) = (Barrier::new(2), AtomicBool::new(false));
        thread::scope(|scope| {
            scope.spawn(|| {
                // A part of what the other thread lacks, given back and taken again; counted as
                // a conversion's, which the other may wait for.
                let mut counting = Counting::new(&budget);
                assert!(counting.count(900));
                held.wait();
                while !done.load(Ordering::Relaxed) {
                    let mut more = Counting::new(&budget);
                    assert!(more.count(50));
                    drop(more);
                }
            });
            held.wait();
            assert!(budget.charge(500).is_err());
            done.store(true, Ordering::Relaxed);
        });
        assert_eq!(budget.held(), 0);
    }
}
