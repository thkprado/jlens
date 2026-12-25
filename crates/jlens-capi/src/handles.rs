//! Tables of handles: the objects the host knows only by a `u64`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::LocalKey;

/// A table of objects known by handle. Its lock is held only to add or remove an entry, or to
/// find one a thread has not cached: the work on an object happens on the `Arc` it hands out, so
/// that threads working on different objects never wait for each other.
///
/// A thread finds the objects it uses again without the lock ([`Table::cached`]): each entry's
/// live handle is also kept where any thread reads it with one atomic load, and the thread keeps
/// where the object is in a cache of its own, so that threads evaluating the same expression
/// against the same document write nothing they share (roadmap 0.26 #10), however many
/// expressions each evaluates in turn (0.40 #45).
///
/// The objects are the table's, and of the evaluations that run with them: a cache points to
/// them weakly, so that removing one frees it, whichever threads found it and never call again
/// (0.40 #73). A weak pointer to the object itself would have each evaluation write the one
/// count that every thread shares, which made eight threads up to seven times slower. So a
/// thread has a share of each object it found, with a count of its own, which the object's entry
/// holds for it.
pub struct Table<T> {
    slots: Mutex<Slots<T>>,
    /// The handle of the object in each entry, 0 when it is empty, in chunks that double in
    /// size, made as the table grows and never moved, so that they are read without the lock.
    live: [OnceLock<Box<[AtomicU64]>>; CHUNKS],
    /// The number of objects removed so far, which tells a thread's cache when to drop the
    /// objects it holds that were removed.
    removed: AtomicU64,
    /// The handles last removed: removal `n`, counted from 0, writes entry `n % RECENT` before
    /// `removed` counts it, under the lock. A cache that missed fewer than [`RECENT`] removals
    /// drops those handles instead of checking every object it holds.
    recent: [AtomicU64; RECENT],
}

/// The entries of the first chunk of `live`; chunk `k` holds `FIRST << k`.
const FIRST: usize = 32;
/// Enough chunks for `u32::MAX` entries.
const CHUNKS: usize = 28;
/// The removals a table remembers, a power of two.
const RECENT: usize = 32;

thread_local! {
    /// The times this thread took the lock of a table.
    static LOCKS: Cell<u64> = const { Cell::new(0) };
}

/// The times this thread took the lock of a table of handles, of any, for the tests: an
/// evaluation that finds again what it found before takes none.
pub fn locks() -> u64 {
    LOCKS.get()
}

struct Slots<T> {
    entries: Vec<Entry<T>>,
    /// The indices of the empty entries, reused last in, first out.
    free: Vec<u32>,
}

struct Entry<T> {
    /// Bumped each time the entry is emptied, so that the handles of earlier objects in this
    /// entry stop matching.
    generation: u32,
    value: Option<Arc<T>>,
    /// The share of each thread that found the object, dropped when it is removed.
    shares: Vec<Share<T>>,
}

/// A thread's share of an object: the object's `Arc` behind a count of the thread's own, which
/// its evaluations write where they would write the object's.
type Share<T> = Arc<Arc<T>>;

/// The objects of a table that a thread found, which it finds again without the table's lock:
/// a `thread_local!` for each table that is used that way ([`Table::cached`]). It points to its
/// thread's share of every object found that is still live, by handle: about 70 bytes each, the
/// share included.
pub struct Cache<T> {
    /// `Table::removed` as this cache last saw it.
    removed: u64,
    /// The handle found last.
    found: u64,
    /// The object last found twice in a row, one of `entries`: a thread that uses one object
    /// again and again, its scratch buffer or its options, finds it without hashing.
    last: Option<(u64, Weak<Arc<T>>)>,
    entries: HashMap<u64, Weak<Arc<T>>, ByHandle>,
}

/// Hashes a handle, the only key of a [`Cache`], by one multiplication: the handles of a table
/// differ in their low bits, an entry's index, which an odd factor spreads over the hash's low
/// bits without two of them meeting, and over its high bits.
#[derive(Clone, Copy, Default)]
struct ByHandle;

struct HandleHasher(u64);

/// 2^64 over the golden ratio, odd.
const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15;

impl BuildHasher for ByHandle {
    type Hasher = HandleHasher;

    fn build_hasher(&self) -> HandleHasher {
        HandleHasher(0)
    }
}

impl Hasher for HandleHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    /// Not what a `u64` key calls.
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(FACTOR);
        }
    }

    fn write_u64(&mut self, handle: u64) {
        self.0 = handle.wrapping_mul(FACTOR);
    }
}

/// An object found by [`Table::cached`], which lives until this is dropped, even once removed.
pub struct Found<T>(Share<T>);

impl<T> std::ops::Deref for Found<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

/// The capacity past which a [`Cache`] that lost three quarters of its objects gives the room
/// back.
const SHRINK: usize = 64;

impl<T> Cache<T> {
    /// An empty cache.
    pub const fn new() -> Self {
        Cache {
            removed: 0,
            found: 0,
            last: None,
            entries: HashMap::with_hasher(ByHandle),
        }
    }
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Table<T> {
    /// An empty table.
    pub const fn new() -> Self {
        Table {
            slots: Mutex::new(Slots {
                entries: Vec::new(),
                free: Vec::new(),
            }),
            live: [const { OnceLock::new() }; CHUNKS],
            removed: AtomicU64::new(0),
            recent: [const { AtomicU64::new(0) }; RECENT],
        }
    }

    /// Takes the table's lock, counted for [`locks`].
    fn lock(&self) -> MutexGuard<'_, Slots<T>> {
        LOCKS.set(LOCKS.get() + 1);
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds `value` and returns its handle, or `None` when the table is full (`u32::MAX - 1`
    /// live objects).
    pub fn insert(&self, value: T) -> Option<u64> {
        let value = Some(Arc::new(value));
        let mut slots = self.lock();
        let index = match slots.free.pop() {
            Some(index) => index,
            None => {
                let index = u32::try_from(slots.entries.len())
                    .ok()
                    .filter(|&index| index < u32::MAX)?;
                slots.entries.push(Entry {
                    generation: 0,
                    value: None,
                    shares: Vec::new(),
                });
                index
            }
        };
        let entry = &mut slots.entries[index as usize];
        entry.value = value;
        let handle = handle(entry.generation, index);
        // Every index below `u32::MAX` has its chunk.
        if let Some(live) = self.live_entry(index, true) {
            live.store(handle, Ordering::Release);
        }
        Some(handle)
    }

    /// The object of `handle`, if it is live.
    pub fn get(&self, handle: u64) -> Option<Arc<T>> {
        let (generation, index) = parts(handle)?;
        let slots = self.lock();
        let entry = slots.entries.get(index as usize)?;
        match entry.generation == generation {
            true => entry.value.clone(),
            false => None,
        }
    }

    /// The object of `handle`, if it is live, as [`Table::get`] finds it, but found again by
    /// this thread, in its `cache`, without the table's lock, whatever the number of objects the
    /// thread uses. The cache keeps no removed object from being freed; an evaluation that holds
    /// one does, until it returns.
    pub fn cached(
        &self,
        cache: &'static LocalKey<RefCell<Cache<T>>>,
        handle: u64,
    ) -> Option<Found<T>> {
        let (_, index) = parts(handle)?;
        let live = self.live_entry(index, false)?.load(Ordering::Acquire) == handle;
        cache.with_borrow_mut(|cache| {
            self.prune_in(cache);
            if !live {
                return None;
            }
            // A share is gone when its object was removed since `live` was read: the look under
            // the lock says so.
            if let Some((last, share)) = &cache.last
                && *last == handle
                && let Some(share) = share.upgrade()
            {
                return Some(Found(share));
            }
            let again = std::mem::replace(&mut cache.found, handle) == handle;
            if let Some(kept) = cache.entries.get(&handle)
                && let Some(share) = kept.upgrade()
            {
                // Not at every change of object: pointing there writes the share's count twice.
                if again {
                    cache.last = Some((handle, kept.clone()));
                }
                return Some(Found(share));
            }
            let (kept, share) = self.share(handle)?;
            cache.entries.insert(handle, kept);
            Some(Found(share))
        })
    }

    /// A new share of the object of `handle`, if it is live, and what the thread's cache keeps
    /// of it.
    #[inline(never)]
    fn share(&self, handle: u64) -> Option<(Weak<Arc<T>>, Share<T>)> {
        let (generation, index) = parts(handle)?;
        let mut slots = self.lock();
        let entry = slots.entries.get_mut(index as usize)?;
        if entry.generation != generation {
            return None;
        }
        let share = Arc::new(entry.value.clone()?);
        // Made under the lock, as a share that no cache points to is that of a thread that ended.
        let kept = Arc::downgrade(&share);
        let shares = &mut entry.shares;
        if shares.len() == shares.capacity() {
            shares.retain(|share| Arc::weak_count(share) != 0);
            // Room for as many again, so that the next look at each is as many threads away.
            shares.reserve_exact(shares.len());
        }
        shares.push(share.clone());
        Some((kept, share))
    }

    /// Drops from this thread's `cache` the objects removed since it last looked: one atomic
    /// load when none was. Every export calls it, so that a thread that stops using a table
    /// keeps nothing of its removed objects past its next call ([`crate::guarded`], 0.38 #7).
    pub fn sweep(&self, cache: &'static LocalKey<RefCell<Cache<T>>>) {
        if cache.with_borrow(|cache| cache.removed) != self.removed.load(Ordering::Acquire) {
            cache.with_borrow_mut(|cache| self.prune_in(cache));
        }
    }

    /// The number of objects this thread's `cache` points to, for the tests.
    pub fn cached_count(cache: &'static LocalKey<RefCell<Cache<T>>>) -> usize {
        cache.with_borrow(|cache| cache.entries.len())
    }

    /// Drops from `cache` the objects removed since it last looked: one atomic load when none
    /// was, which is all that each look-up runs of it.
    #[inline]
    fn prune_in(&self, cache: &mut Cache<T>) {
        let removed = self.removed.load(Ordering::Acquire);
        if cache.removed != removed {
            self.prune_missed(cache, removed);
        }
    }

    /// Drops from `cache` the objects removed up to removal `removed`: the handles of the last
    /// removals when it missed few, so that a thread holding thousands of objects does not
    /// check each one whenever any is removed.
    #[inline(never)]
    fn prune_missed(&self, cache: &mut Cache<T>, removed: u64) {
        let seen = std::mem::replace(&mut cache.removed, removed);
        if cache.entries.is_empty() {
            return;
        }
        let missed = removed.wrapping_sub(seen);
        if missed < RECENT as u64 {
            let mut handles = [0; RECENT];
            for (n, handle) in (0..missed).zip(&mut handles) {
                let removal = seen.wrapping_add(n) as usize;
                *handle = self.recent[removal % RECENT].load(Ordering::Acquire);
            }
            // Removal `seen + RECENT`, the first to write over one of these, starts after
            // `removed` counts the one before it: none was written over if it has not yet.
            if self.removed.load(Ordering::Acquire).wrapping_sub(seen) < RECENT as u64 {
                for handle in &handles[..missed as usize] {
                    cache.entries.remove(handle);
                }
                return self.settle(cache);
            }
        }
        cache.entries.retain(|&kept, _| self.is_live(kept));
        self.settle(cache);
    }

    /// After objects were dropped from `cache`: forgets the one found last if it was one of
    /// them, as only an object that is no longer live is dropped, and gives back the room of
    /// a cache that lost most of its objects.
    fn settle(&self, cache: &mut Cache<T>) {
        if let Some((last, _)) = &cache.last
            && !self.is_live(*last)
        {
            cache.last = None;
        }
        if cache.entries.capacity() > SHRINK && cache.entries.len() < cache.entries.capacity() / 4 {
            cache.entries.shrink_to(cache.entries.len() * 2);
        }
    }

    /// Removes the object of `handle` and returns it, if it was live. Its handle is unknown
    /// from then on, even after the entry holds another object.
    pub fn remove(&self, handle: u64) -> Option<Arc<T>> {
        let (generation, index) = parts(handle)?;
        let mut slots = self.lock();
        let entry = slots.entries.get_mut(index as usize)?;
        if entry.generation != generation {
            return None;
        }
        let value = entry.value.take()?;
        let shares = std::mem::take(&mut entry.shares);
        entry.generation = entry.generation.wrapping_add(1);
        slots.free.push(index);
        if let Some(live) = self.live_entry(index, false) {
            live.store(0, Ordering::Release);
        }
        // Under the lock, so that one removal at a time writes its entry and then counts.
        let removal = self.removed.load(Ordering::Relaxed);
        self.recent[removal as usize % RECENT].store(handle, Ordering::Release);
        self.removed
            .store(removal.wrapping_add(1), Ordering::Release);
        drop(slots);
        // One for each thread that found the object, dropped without the lock.
        drop(shares);
        Some(value)
    }

    /// The number of objects removed so far: one atomic load.
    pub fn removed(&self) -> u64 {
        self.removed.load(Ordering::Acquire)
    }

    /// Whether `handle` names the object in its entry: one atomic load, without the lock.
    pub fn is_live(&self, handle: u64) -> bool {
        parts(handle)
            .and_then(|(_, index)| self.live_entry(index, false))
            .is_some_and(|live| live.load(Ordering::Acquire) == handle)
    }

    /// Where entry `index`'s live handle is kept, its chunk made when `make` is set.
    fn live_entry(&self, index: u32, make: bool) -> Option<&AtomicU64> {
        let (chunk, offset) = chunk(index);
        let entries = self.live.get(chunk)?;
        let entries = match make {
            true => {
                entries.get_or_init(|| (0..FIRST << chunk).map(|_| AtomicU64::new(0)).collect())
            }
            false => entries.get()?,
        };
        entries.get(offset)
    }
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// The chunk of `live` that holds entry `index`, and its offset there: chunk `k` holds the
/// entries from `FIRST * (2^k - 1)` on.
fn chunk(index: u32) -> (usize, usize) {
    let index = index as usize;
    let chunk = (index / FIRST + 1).ilog2() as usize;
    (chunk, index - FIRST * ((1 << chunk) - 1))
}

/// The handle of entry `index` in its `generation`: the generation in the high half, the index
/// plus one in the low half, so that no handle is 0.
fn handle(generation: u32, index: u32) -> u64 {
    (u64::from(generation) << 32) | u64::from(index + 1)
}

fn parts(handle: u64) -> Option<(u32, u32)> {
    let index = (handle as u32).checked_sub(1)?;
    Some(((handle >> 32) as u32, index))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_freed_handle_stays_unknown_after_its_entry_is_reused() {
        let table = Table::new();
        let first = table.insert("first").unwrap();
        assert_eq!(table.remove(first).as_deref(), Some(&"first"));
        let second = table.insert("second").unwrap();
        assert_ne!(first, second);
        assert_eq!(first as u32, second as u32, "the entry is reused");
        assert!(table.get(first).is_none());
        assert!(table.remove(first).is_none());
        assert_eq!(table.get(second).as_deref(), Some(&"second"));
    }

    #[test]
    fn no_handle_is_zero_and_zero_is_unknown() {
        let table = Table::new();
        assert_ne!(table.insert(()).unwrap(), 0);
        assert!(table.get(0).is_none());
        assert!(table.remove(0).is_none());
        assert!(
            table.get(1 << 32).is_none(),
            "index 0 means none in any generation"
        );
    }

    #[test]
    fn the_chunks_hold_every_index_once() {
        let mut next = 0;
        for index in (0..10_000).chain([u32::MAX - 2, u32::MAX - 1]) {
            let (chunk, offset) = chunk(index);
            assert!(chunk < CHUNKS && offset < FIRST << chunk, "{index}");
            if index < 10_000 {
                assert_eq!(FIRST * ((1 << chunk) - 1) + offset, next);
                next += 1;
            }
        }
    }

    static TABLE: Table<&str> = Table::new();
    thread_local! {
        static CACHE: RefCell<Cache<&'static str>> = const { RefCell::new(Cache::new()) };
    }

    #[test]
    fn a_cached_object_is_unknown_once_removed_on_any_thread() {
        let handles: Vec<u64> = (0..100).map(|_| TABLE.insert("x").unwrap()).collect();
        for &handle in &handles {
            assert_eq!(TABLE.cached(&CACHE, handle).as_deref().copied(), Some("x"));
            assert_eq!(TABLE.cached(&CACHE, handle).as_deref().copied(), Some("x"));
        }
        assert_eq!(CACHE.with_borrow(|cache| cache.entries.len()), 100);
        let before = locks();
        for &handle in &handles {
            assert_eq!(TABLE.cached(&CACHE, handle).as_deref().copied(), Some("x"));
        }
        assert_eq!(locks(), before, "found again without the lock");
        let kept = *handles.last().unwrap();
        let held = TABLE.cached(&CACHE, kept).unwrap();
        std::thread::spawn(move || TABLE.remove(kept).unwrap())
            .join()
            .unwrap();
        assert!(TABLE.cached(&CACHE, kept).is_none());
        assert_eq!(*held, "x", "an object in use stays until dropped");
        assert!(
            CACHE.with_borrow(|cache| cache.last.is_none()),
            "found last, and removed"
        );
        assert!(CACHE.with_borrow(|cache| !cache.entries.contains_key(&kept)));
        assert_eq!(CACHE.with_borrow(|cache| cache.entries.len()), 99);
        let reused = TABLE.insert("y").unwrap();
        assert_eq!(reused as u32, kept as u32, "the entry is reused");
        assert!(TABLE.cached(&CACHE, kept).is_none());
        assert_eq!(TABLE.cached(&CACHE, reused).as_deref().copied(), Some("y"));
        assert!(TABLE.cached(&CACHE, 0).is_none());
        assert!(
            TABLE.cached(&CACHE, u64::from(u32::MAX)).is_none(),
            "an entry never made"
        );
        for handle in handles.into_iter().filter(|&h| h != kept).chain([reused]) {
            TABLE.remove(handle).unwrap();
        }
        // More removals than the table remembers: every object is checked.
        assert_eq!(CACHE.with_borrow(|cache| cache.entries.len()), 100);
        assert!(TABLE.cached(&CACHE, reused).is_none());
        assert_eq!(CACHE.with_borrow(|cache| cache.entries.len()), 0);
        assert!(CACHE.with_borrow(|cache| cache.entries.capacity()) <= SHRINK);
    }

    static FEW: Table<u32> = Table::new();
    thread_local! {
        static FOUND_FEW: RefCell<Cache<u32>> = const { RefCell::new(Cache::new()) };
    }

    #[test]
    fn a_cache_drops_the_few_objects_removed_since_it_looked_and_no_other() {
        let handles: Vec<u64> = (0..1_000).map(|n| FEW.insert(n).unwrap()).collect();
        for &handle in &handles {
            FEW.cached(&FOUND_FEW, handle).unwrap();
        }
        // Each number of removals between two looks, below and above what the table
        // remembers, on another thread; then the same handles' entries used again.
        let mut live = handles.clone();
        for missed in [1, 2, RECENT - 1, RECENT, RECENT + 1, 3 * RECENT, 5] {
            let gone: Vec<u64> = live.drain(..missed).collect();
            let removed = gone.clone();
            std::thread::spawn(move || removed.iter().for_each(|&h| drop(FEW.remove(h).unwrap())))
                .join()
                .unwrap();
            FEW.sweep(&FOUND_FEW);
            assert_eq!(Table::cached_count(&FOUND_FEW), live.len(), "{missed}");
            for &handle in &gone {
                assert!(FEW.cached(&FOUND_FEW, handle).is_none(), "{missed}");
            }
            let before = locks();
            for &handle in &live {
                assert!(FEW.cached(&FOUND_FEW, handle).is_some(), "{missed}");
            }
            assert_eq!(locks(), before, "{missed}");
            for n in 0..missed {
                let again = FEW.insert(n as u32).unwrap();
                assert_eq!(*FEW.cached(&FOUND_FEW, again).unwrap(), n as u32);
                live.push(again);
            }
        }
        for handle in live {
            FEW.remove(handle).unwrap();
        }
        FEW.sweep(&FOUND_FEW);
        assert_eq!(Table::cached_count(&FOUND_FEW), 0);
    }

    /// An object that counts itself while it lives.
    struct Counted(&'static AtomicU64);

    impl Counted {
        fn new(live: &'static AtomicU64) -> Self {
            live.fetch_add(1, Ordering::Relaxed);
            Counted(live)
        }
    }

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }

    static IDLE: Table<Counted> = Table::new();
    static IDLE_LIVE: AtomicU64 = AtomicU64::new(0);
    thread_local! {
        static FOUND_IDLE: RefCell<Cache<Counted>> = const { RefCell::new(Cache::new()) };
    }

    #[test]
    fn a_removed_object_is_freed_whichever_idle_threads_found_it() {
        // A thread's cache kept the object itself until the thread's next call, so a pool's
        // idle threads held whatever others closed (0.40 #73).
        const OBJECTS: usize = 100;
        const THREADS: usize = 4;
        let handles: Vec<u64> = (0..OBJECTS)
            .map(|_| IDLE.insert(Counted::new(&IDLE_LIVE)).unwrap())
            .collect();
        let live = || IDLE_LIVE.load(Ordering::Relaxed);
        // What a step sees is looked at when the threads have ended, as a panic between two
        // steps would leave the others waiting.
        let step = std::sync::Barrier::new(THREADS + 1);
        std::thread::scope(|scope| {
            let idle: Vec<_> = (0..THREADS)
                .map(|_| {
                    scope.spawn(|| {
                        // Each once, and the last one again, which the cache keeps in front.
                        let found = (handles.iter().chain(&handles[OBJECTS - 1..]))
                            .filter(|&&handle| IDLE.cached(&FOUND_IDLE, handle).is_some())
                            .count();
                        let used = IDLE.cached(&FOUND_IDLE, handles[0]);
                        step.wait();
                        // The test's thread removes them all.
                        step.wait();
                        drop(used);
                        step.wait();
                        // Idle while it looks.
                        step.wait();
                        (found, Table::cached_count(&FOUND_IDLE))
                    })
                })
                .collect();
            step.wait();
            let found = live();
            let removed = (handles.iter())
                .filter(|&&handle| IDLE.remove(handle).is_some())
                .count();
            let in_use = live();
            step.wait();
            step.wait();
            let unused = live();
            step.wait();
            for thread in idle {
                let (found, pointed_to) = thread.join().unwrap();
                assert_eq!(found, OBJECTS + 1);
                assert_eq!(pointed_to, OBJECTS, "the thread did not look since");
            }
            assert_eq!(removed, OBJECTS);
            assert_eq!([found, in_use, unused], [OBJECTS as u64, 1, 0]);
        });
    }

    static ENDED: Table<u32> = Table::new();
    thread_local! {
        static FOUND_ENDED: RefCell<Cache<u32>> = const { RefCell::new(Cache::new()) };
    }

    #[test]
    fn an_object_has_room_for_twice_the_shares_of_the_threads_it_had_at_once() {
        let handle = ENDED.insert(7).unwrap();
        let shares = || {
            let slots = ENDED.lock();
            let shares = &slots.entries[parts(handle).unwrap().1 as usize].shares;
            (shares.len(), shares.capacity())
        };
        let find = move || assert_eq!(*ENDED.cached(&FOUND_ENDED, handle).unwrap(), 7);
        find();
        assert_eq!(shares().0, 1);
        find();
        assert_eq!(shares().0, 1, "one for each thread");
        // Threads one after another, as a server with a thread for each request makes them.
        for _ in 0..100 {
            std::thread::spawn(find).join().unwrap();
        }
        assert!(shares().1 <= 4, "{:?}", shares());
        // Many at once: a share each.
        const THREADS: usize = 50;
        let step = std::sync::Barrier::new(THREADS + 1);
        std::thread::scope(|scope| {
            let live: Vec<_> = (0..THREADS)
                .map(|_| {
                    scope.spawn(|| {
                        let found = ENDED.cached(&FOUND_ENDED, handle).is_some();
                        step.wait();
                        step.wait();
                        let before = locks();
                        let again = ENDED.cached(&FOUND_ENDED, handle).is_some();
                        (found, again, locks() - before)
                    })
                })
                .collect();
            step.wait();
            let many = shares();
            for _ in 0..200 {
                let _ = std::thread::spawn(find).join();
            }
            let later = shares();
            step.wait();
            // Joined, as the scope's end does not wait for a thread's cache to be dropped.
            for thread in live {
                assert_eq!(thread.join().unwrap(), (true, true, 0), "its share stays");
            }
            // This thread's too, and those of the last threads that had ended.
            assert!((THREADS + 1..=THREADS + 4).contains(&many.0), "{many:?}");
            for (kept, room) in [many, later] {
                assert!(kept <= room && room <= 2 * (THREADS + 1), "{room}");
            }
        });
        // Theirs go when the list next has no room: this thread's stays, and the last one's.
        while shares().0 < shares().1 {
            std::thread::spawn(find).join().unwrap();
        }
        std::thread::spawn(find).join().unwrap();
        assert_eq!(shares().0, 2);
        assert_eq!(*ENDED.remove(handle).unwrap(), 7);
        assert!(ENDED.cached(&FOUND_ENDED, handle).is_none());
        assert_eq!(shares(), (0, 0), "they go with the object");
    }

    #[test]
    fn handles_spread_over_a_cache() {
        // Sequential indices, in any generation, meet in no low bits of their hashes.
        for generation in [0, 7] {
            let mut low: Vec<u64> = (0..4_096)
                .map(|index| ByHandle.hash_one(handle(generation, index)) & 4_095)
                .collect();
            low.sort_unstable();
            low.dedup();
            assert_eq!(low.len(), 4_096);
        }
    }
}
