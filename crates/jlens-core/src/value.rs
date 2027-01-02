//! The run-time value model (see ADR 0003).
//!
//! JSONata distinguishes *undefined* from `null`, and *sequences* (results of path navigation,
//! which collapse when empty or singleton) from arrays. Arrays therefore carry flags, set and
//! read exactly where jsonata-js sets and reads the corresponding properties on its arrays.
//! Objects are shared and mutable (`Rc<RefCell<…>>`) because the transform operator updates the
//! objects that its pattern selects in place.

use std::cell::{Cell, OnceCell, Ref, RefCell, RefMut};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use serde_json::Value as JsonValue;
use web_time::{Duration, Instant};

use crate::CancelToken;
use crate::ast::{LambdaDef, Span, TransformDef};
use crate::audit::{CaptureLimits, Room};
use crate::document::Counting;
use crate::error::{Error, Result};
use crate::eval::Env;
use crate::functions::Native;
use crate::host::HostFunction;
use crate::output::Builder;
use crate::reads::Read as Needed;
use crate::regex::{Offset, Regex};
use crate::text::BYTES_PER_VISIT;
pub(crate) use crate::text::Text;

/// The fields of an object, in insertion order. Keys are shared: the objects of a converted
/// document that have the same key point to one string (see [`Keys`]).
pub(crate) type Map<'a> = crate::map::Map<Value<'a>>;

/// The keys met while converting one document, so that objects with the same keys (the items
/// of an array, typically) share them instead of allocating each.
///
/// A conversion counted against a [`MemoryBudget`](crate::MemoryBudget) counts here what it
/// allocates, as the table goes with it through the conversion.
#[derive(Default)]
pub(crate) struct Keys {
    table: HashSet<Rc<str>, foldhash::fast::RandomState>,
    counting: Option<Counting>,
}

impl Keys {
    /// Past this many distinct keys, new keys are allocated without being remembered: a
    /// document whose keys are all different (identifiers used as keys) gains nothing from
    /// the table.
    const CAPACITY: usize = 1024;

    /// The table of a conversion counted by `counting`.
    pub(crate) fn counted(counting: Counting) -> Self {
        Keys {
            table: HashSet::default(),
            counting: Some(counting),
        }
    }

    /// The key `key`, shared, not counted: a counted conversion takes
    /// [`get_counted`](Keys::get_counted).
    pub(crate) fn get(&mut self, key: &str) -> Rc<str> {
        if let Some(shared) = self.table.get(key) {
            return shared.clone();
        }
        let key: Rc<str> = key.into();
        if self.table.len() < Self::CAPACITY {
            self.table.insert(key.clone());
        }
        key
    }

    /// The key `key`, shared, or `None` when a new one would pass the conversion's limit, which
    /// then allocates nothing: a key the table has costs no count.
    #[inline]
    pub(crate) fn get_counted(&mut self, key: &str) -> Option<Rc<str>> {
        if let Some(shared) = self.table.get(key) {
            return Some(shared.clone());
        }
        if !self.count(held_by_rc(key.len())) {
            return None;
        }
        let key: Rc<str> = key.into();
        if self.table.len() < Self::CAPACITY {
            self.table.insert(key.clone());
        }
        Some(key)
    }

    /// Counts `bytes` the conversion is about to allocate: `false` when they would pass its
    /// limit. Always `true` for a conversion not counted.
    #[inline]
    pub(crate) fn count(&mut self, bytes: usize) -> bool {
        match &mut self.counting {
            None => true,
            Some(counting) => counting.count(bytes),
        }
    }

    /// Counts what `allocated` says was allocated, for a conversion that is counted only: it is
    /// not called for one that is not.
    #[inline]
    pub(crate) fn count_after(&mut self, allocated: impl FnOnce() -> usize) {
        if let Some(counting) = &mut self.counting {
            counting.count(allocated());
        }
    }

    /// What counted the conversion, taken out.
    pub(crate) fn take_counting(&mut self) -> Option<Counting> {
        self.counting.take()
    }

    /// Makes room for at least the keys of an object of `fields` fields, read whole, so that
    /// the table does not grow one rehash at a time while the first object is read.
    pub(crate) fn reserve(&mut self, fields: usize) {
        let fields = fields.min(Self::CAPACITY);
        self.table.reserve(fields.saturating_sub(self.table.len()));
    }
}

/// What the lazy values of one evaluation share (ADR 0010): the table of their keys and the first
/// error of a [`Source`] that failed to read a level.
#[derive(Default)]
pub(crate) struct Shared {
    keys: RefCell<Keys>,
    failed: Cell<bool>,
    failure: RefCell<Option<String>>,
    /// What stops the evaluation while a source reads: looked at after each read, and by a source
    /// between the parts of a long level ([`Sink::check_limits`]).
    stops: OnceCell<Stops>,
    /// What stopped it there.
    stopped: RefCell<Option<Error>>,
}

/// The limits of an evaluation that reading its input looks at.
pub(crate) struct Stops {
    /// When the evaluation started, and its timeout.
    timeout: Option<(Instant, Duration)>,
    cancel_token: Option<CancelToken>,
    /// The reads from the last look at the clock to the next, and those left before it, itself
    /// included. Without a timeout there is no look to come, but one every 2^32 reads.
    reads: Cell<u32>,
    left: Cell<u32>,
    /// When the clock was last looked at.
    looked: Cell<Option<Instant>>,
}

/// The most reads of a source between two looks at the clock.
const READS_AT_ONCE: u32 = 16;

/// The most a read takes, with the steps after it, for the reads after it to go together.
const QUICK_READ: Duration = Duration::from_micros(10);

impl Stops {
    pub(crate) fn new(
        timeout: Option<(Instant, Duration)>,
        cancel_token: Option<CancelToken>,
    ) -> Stops {
        let first = timeout.map_or(u32::MAX, |_| 1);
        Stops {
            looked: Cell::new(timeout.map(|(started, _)| started)),
            timeout,
            cancel_token,
            reads: Cell::new(first),
            left: Cell::new(first),
        }
    }

    /// Fails as the evaluation's next step would: with `D1012` once the timeout has passed, or
    /// with `U1003` once the token is cancelled. Gives the time, read for a timeout only.
    fn reached(&self) -> Result<Option<Instant>> {
        let mut now = None;
        if let Some((started, timeout)) = self.timeout {
            let time = *now.insert(Instant::now());
            if time.duration_since(started) > timeout {
                return Err(Error::new("D1012").with("value", timeout.as_millis() as u64));
            }
        }
        if self.cancelled() {
            return Err(Error::new("U1003"));
        }
        Ok(now)
    }

    #[inline]
    fn cancelled(&self) -> bool {
        self.cancel_token
            .as_ref()
            .is_some_and(CancelToken::is_cancelled)
    }

    /// Whether [`Self::reached`] is to be asked after a read of a source: the clock is due, or
    /// the token is cancelled. Looking at the clock at each read took a fifth of the time of
    /// reading a field of each `dict` of a Python list, so that quick reads go together, up to
    /// [`READS_AT_ONCE`] ([`Self::pace`]).
    #[inline]
    fn due(&self) -> bool {
        let left = self.left.get();
        if left == 1 {
            return true;
        }
        self.left.set(left - 1);
        self.cancelled()
    }

    /// Sets the read after which the clock is next looked at, looked at `now`: the next one after
    /// a read that is not quick, so that where each is slow the one that passes the timeout is
    /// the last.
    fn pace(&self, now: Option<Instant>) {
        let next = now.map_or(u32::MAX, |now| {
            let reads = self.reads.get();
            let looked = self.looked.replace(Some(now));
            let quick = looked.is_some_and(|at| now.duration_since(at) <= QUICK_READ * reads);
            if quick {
                (4 * reads).min(READS_AT_ONCE)
            } else {
                1
            }
        });
        self.reads.set(next);
        self.left.set(next);
    }
}

impl Shared {
    pub(crate) fn new() -> Rc<Shared> {
        Rc::default()
    }

    /// Whether a level could not be read.
    #[inline]
    pub(crate) fn failed(&self) -> bool {
        self.failed.get()
    }

    /// Has the reads of the sources look at `stops`.
    pub(crate) fn stop_at(&self, stops: Stops) {
        let _ = self.stops.set(stops);
    }

    /// Looks at the evaluation's timeout and token once a source has read, which took as long
    /// as the host did: the evaluation reads the clock every 256 steps, and one step may read a
    /// level of each item of a list. Fifty levels of 100 ms passed a timeout of 100 ms (0.41
    /// #11). What it finds fails the evaluation as a level that cannot be read does, with its
    /// own error, at the next step or at the end.
    #[inline]
    fn look_at_stops(&self) {
        if let Some(stops) = self.stops.get()
            && stops.due()
        {
            self.stop_if_reached(stops);
        }
    }

    /// Looks at what stops the evaluation once its result is written, unless the last read did:
    /// a few slow reads after quick ones may be its last.
    pub(crate) fn look_at_last_reads(&self) {
        if let Some(stops) = self.stops.get()
            && stops.left.get() < stops.reads.get()
        {
            self.stop_if_reached(stops);
        }
    }

    #[cold]
    #[inline(never)]
    fn stop_if_reached(&self, stops: &Stops) {
        match stops.reached() {
            Ok(now) => stops.pace(now),
            Err(e) => {
                self.stopped.borrow_mut().get_or_insert(e);
                self.failed.set(true);
            }
        }
    }

    /// The `U1004` error of the first level that could not be read, or the error of the limit
    /// that stopped its reading.
    #[cold]
    #[inline(never)]
    pub(crate) fn failure(&self) -> Error {
        if let Some(stopped) = &*self.stopped.borrow() {
            return stopped.clone();
        }
        let failure = self.failure.borrow();
        Error::new("U1004").with("message", failure.as_deref().unwrap_or_default())
    }

    fn fail(&self, message: String) {
        self.failed.set(true);
        self.failure.borrow_mut().get_or_insert(message);
    }
}

/// The part of the input that a lazy array or object stands for, not read yet (ADR 0010). The
/// first access to the array's items or the object's map reads one level of it.
struct Pending<'a> {
    origin: Origin<'a>,
    shared: Rc<Shared>,
}

enum Origin<'a> {
    Json(&'a JsonValue),
    /// A member of sources held together, or a source alone (an [`Only`]). The member's index
    /// is kept by its array or object, in room their layout leaves free, so that a lazy value
    /// stays as small as one over JSON.
    Source(Rc<dyn Sources<'a> + 'a>),
}

/// A source written alone, with [`Sink::array`] or [`Sink::object`]: the only member, at index 0.
struct Only<S>(S);

impl<'a, S: Source<'a>> Sources<'a> for Only<S> {
    fn read(&self, _: u32, sink: &mut Sink<'_, 'a>) -> std::result::Result<(), String> {
        self.0.read(sink)
    }

    fn read_field(
        &self,
        _: u32,
        key: &str,
        sink: &mut Sink<'_, 'a>,
    ) -> std::result::Result<bool, String> {
        self.0.read_field(key, sink)
    }

    fn length(&self, _: u32) -> Option<usize> {
        self.0.length()
    }

    fn read_item(
        &self,
        _: u32,
        item: usize,
        sink: &mut Sink<'_, 'a>,
    ) -> std::result::Result<bool, String> {
        self.0.read_item(item, sink)
    }
}

impl<'a> Pending<'a> {
    /// The JSON this stands for, when it is JSON.
    fn json(&self) -> Option<&'a JsonValue> {
        match self.origin {
            Origin::Json(json) => Some(json),
            Origin::Source(_) => None,
        }
    }

    /// Reads the level of the member `member` of `sources` into `level`. A source that fails
    /// leaves the level empty, and hands back its error, which the caller records for the
    /// evaluation (ADR 0010, decision 6) or drops if nothing needs the level yet. Once a read
    /// has failed the evaluation, no level is read before it ends: the step that reads a level
    /// of each item of a list would read the others, each as long as the host takes (0.41 #11).
    fn try_read_source(
        &self,
        sources: &dyn Sources<'a>,
        member: u32,
        level: Level<'_, 'a>,
    ) -> std::result::Result<(), String> {
        if self.shared.failed() {
            return Err(String::new());
        }
        let mut sink = Sink {
            level,
            shared: &self.shared,
            key: None,
        };
        let read = sources.read(member, &mut sink);
        if read.is_err() {
            match sink.level {
                Level::Items(items) => items.clear(),
                Level::Fields(map) => map.clear(),
                Level::Alone(_) => {}
            }
        } else {
            self.shared.look_at_stops();
        }
        read
    }

    /// Reads one value from a source with `read`, a field or an item: `None` when the source
    /// reads its level whole only, undefined when there is no such value or the source failed
    /// (its error is then recorded, as for a level), or once a read has failed the evaluation.
    fn read_source_alone(
        &self,
        read: impl FnOnce(&mut Sink<'_, 'a>) -> std::result::Result<bool, String>,
    ) -> Option<Value<'a>> {
        if self.shared.failed() {
            return Some(Value::Undefined);
        }
        let mut value = Value::Undefined;
        let mut sink = Sink {
            level: Level::Alone(&mut value),
            shared: &self.shared,
            key: None,
        };
        match read(&mut sink) {
            Ok(true) => {
                self.shared.look_at_stops();
                Some(value)
            }
            Ok(false) => None,
            Err(message) => {
                self.shared.fail(message);
                Some(Value::Undefined)
            }
        }
    }

    /// The length the member `member` of `sources` tells, 0 once a read has failed the
    /// evaluation.
    fn length_of(&self, sources: &dyn Sources<'a>, member: u32) -> Option<usize> {
        if self.shared.failed() {
            return Some(0);
        }
        let length = sources.length(member);
        self.shared.look_at_stops();
        length
    }
}

/// A JSONata value.
///
/// The tag takes a whole word. With a byte, LLVM copied a value as that byte and the bytes after
/// it, which a copy reading 16 bytes from the start cannot take from the store while the
/// writes are in flight: about 100,000 times an evaluation of `recursion` (0.32 #10). The
/// value stays three words, as the payload needs the second and third.
#[derive(Clone, Default)]
#[repr(u64)]
pub(crate) enum Value<'a> {
    #[default]
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    String(Text),
    Array(Rc<Array<'a>>),
    Object(Rc<Object<'a>>),
    Function(Rc<Function<'a>>),
}

pub(crate) const SEQUENCE: u8 = 1;
pub(crate) const KEEP_SINGLETON: u8 = 2;
pub(crate) const OUTER_WRAPPER: u8 = 4;
pub(crate) const CONS: u8 = 8;
pub(crate) const TUPLE_STREAM: u8 = 16;

/// An array, with the flags jsonata-js attaches to its arrays.
pub(crate) struct Array<'a> {
    /// The items of an array built by the evaluation, or of a document; empty when the array
    /// is lazy.
    items: Vec<Value<'a>>,
    flags: Cell<u8>,
    /// The items of an array of the input, read on first access. They are kept apart so that
    /// the other arrays read a plain field.
    lazy: Option<Box<LazyItems<'a>>>,
}

struct LazyItems<'a> {
    pending: Pending<'a>,
    /// The array's index among sources held together.
    member: u32,
    items: OnceCell<Vec<Value<'a>>>,
    /// The number of items a source tells, asked once.
    length: OnceCell<Option<usize>>,
    /// The arrays and objects among the items read alone, by their indexes, until the array is
    /// read whole (ADR 0010, amendment).
    alone: RefCell<BTreeMap<usize, Value<'a>>>,
}

/// Past this many items kept alone, an index reads the array whole: it cannot tell how many
/// more will follow it, and each cost more than an item read with the level.
const ITEMS_ALONE: usize = 16;

/// An item read alone costs up to this many read with their level, so that a predicate that
/// picks more than one item in this many reads the level. It knows how many it picks, so that
/// it never pays for both.
const ITEMS_PICKED_SHARE: usize = 10;

impl<'a> LazyItems<'a> {
    /// The items, read from the input on the first call. The items read alone before keep their
    /// values, so that a value read twice is the same value.
    #[inline(never)]
    fn read(&self) -> &Vec<Value<'a>> {
        self.items.get_or_init(|| {
            self.level().unwrap_or_else(|message| {
                self.pending.shared.fail(message);
                Vec::new()
            })
        })
    }

    /// The items if they can be read. If not, nothing is recorded and the array stays unread, so
    /// that only code that needs them fails.
    #[inline(never)]
    fn try_read(&self) -> Option<&Vec<Value<'a>>> {
        if self.items.get().is_none() {
            let items = self.level().ok()?;
            return Some(self.items.get_or_init(|| items));
        }
        self.items.get()
    }

    /// The items, read from the input.
    fn level(&self) -> std::result::Result<Vec<Value<'a>>, String> {
        let pending = &self.pending;
        let mut items = match &pending.origin {
            Origin::Json(JsonValue::Array(items)) => items
                .iter()
                .map(|v| Value::lazy(v, &pending.shared))
                .collect(),
            Origin::Json(_) => Vec::new(),
            Origin::Source(sources) => {
                let mut items = Vec::new();
                pending.try_read_source(&**sources, self.member, Level::Items(&mut items))?;
                items
            }
        };
        for (index, value) in std::mem::take(&mut *self.alone.borrow_mut()) {
            if let Some(slot) = items.get_mut(index) {
                *slot = value;
            }
        }
        Ok(items)
    }

    /// The number of items, read without the items when the input can tell it.
    fn len(&self) -> usize {
        if let Some(items) = self.items.get() {
            return items.len();
        }
        match &self.pending.origin {
            Origin::Json(JsonValue::Array(items)) => items.len(),
            Origin::Json(_) => 0,
            Origin::Source(sources) => {
                let length = || self.pending.length_of(&**sources, self.member);
                match *self.length.get_or_init(length) {
                    Some(length) => length,
                    None => self.read().len(),
                }
            }
        }
    }

    /// The item at `index`, below [`LazyItems::len`], of an array not read whole: read alone
    /// when the input can, and kept when it is an array or an object. With `most` items kept,
    /// the array is read whole instead.
    #[cold]
    #[inline(never)]
    fn read_item(&self, index: usize, most: usize) -> Value<'a> {
        // A source may have answered an earlier item by reading the level whole: its items are
        // then the array's, asked of the source no more, and kept the same (0.39 #42).
        if let Some(items) = self.items.get() {
            return items.get(index).cloned().unwrap_or_default();
        }
        let pending = &self.pending;
        {
            let alone = self.alone.borrow();
            if let Some(value) = alone.get(&index) {
                return value.clone();
            }
            if alone.len() >= most {
                drop(alone);
                return self.read().get(index).cloned().unwrap_or_default();
            }
        }
        let value = match &pending.origin {
            Origin::Json(JsonValue::Array(items)) => match items.get(index) {
                Some(json) => Value::lazy(json, &pending.shared),
                None => return Value::Undefined,
            },
            Origin::Json(_) => return Value::Undefined,
            Origin::Source(sources) => {
                let read = |sink: &mut Sink<'_, 'a>| sources.read_item(self.member, index, sink);
                match pending.read_source_alone(read) {
                    Some(value) => value,
                    None => return self.read().get(index).cloned().unwrap_or_default(),
                }
            }
        };
        // As for the fields of an object, only arrays and objects are kept.
        if let Value::Array(_) | Value::Object(_) = value {
            self.alone.borrow_mut().insert(index, value.clone());
        }
        value
    }

    /// Whether nothing of the array has been read.
    fn is_unread(&self) -> bool {
        self.items.get().is_none() && self.alone.borrow().is_empty()
    }

    /// The values the array holds, read whole or alone, taken out of it.
    fn take(&mut self) -> Vec<Value<'a>> {
        let mut items = self.items.take().unwrap_or_default();
        items.extend(std::mem::take(self.alone.get_mut()).into_values());
        items
    }
}

impl<'a> Array<'a> {
    /// The items, read from the input first if the array is lazy.
    #[inline]
    pub fn items(&self) -> &Vec<Value<'a>> {
        match &self.lazy {
            None => &self.items,
            Some(lazy) => lazy.read(),
        }
    }

    /// The items, or `None`, recording nothing, when they cannot be read: for code that has
    /// another way to its answer, which may not need them.
    pub fn try_items(&self) -> Option<&Vec<Value<'a>>> {
        match &self.lazy {
            None => Some(&self.items),
            Some(lazy) => lazy.try_read(),
        }
    }

    /// The item at `index`, which is below [`Array::len`]. An array of the input not read whole
    /// reads that item alone when its input can, and keeps it when it is an array or an object.
    /// A level that failed to read, or that held fewer items than its input said, gives
    /// undefined past its end, the evaluation failing with its error (0.38 #14).
    #[inline]
    pub fn item(&self, index: usize) -> Value<'a> {
        match &self.lazy {
            None => self.items[index].clone(),
            Some(lazy) => match lazy.items.get() {
                Some(items) => items.get(index).cloned().unwrap_or_default(),
                None => lazy.read_item(index, ITEMS_ALONE),
            },
        }
    }

    /// The items at `indexes`, each below [`Array::len`], in their order. Past [`ITEMS_ALONE`] of
    /// them, an array of the input not read whole reads them alone when they are few for its
    /// length, and its level otherwise, as reading each and then the level would pay for both.
    pub fn pick(&self, indexes: &[usize], out: &mut Vec<Value<'a>>) {
        if let Some(lazy) = &self.lazy
            && indexes.len() > ITEMS_ALONE
            && lazy.items.get().is_none()
        {
            let kept = {
                let alone = lazy.alone.borrow();
                let new = indexes.iter().filter(|i| !alone.contains_key(i)).count();
                alone.len() + new
            };
            if kept <= lazy.len() / ITEMS_PICKED_SHARE {
                out.extend(indexes.iter().map(|&i| lazy.read_item(i, usize::MAX)));
                return;
            }
            lazy.read();
        }
        out.extend(indexes.iter().map(|&i| self.item(i)));
    }

    /// The input JSON this array stands for, when nothing of it has been read.
    fn unread(&self) -> Option<&'a JsonValue> {
        match &self.lazy {
            Some(lazy) if lazy.is_unread() => lazy.pending.json(),
            _ => None,
        }
    }

    /// Whether the array is one of the input, or of a variable, read as the evaluation reaches
    /// it. Such an array holds only values of the input, as no evaluation changes them. False for
    /// those of a [`crate::Document`], which nothing tells from an array the evaluation made.
    pub fn is_input(&self) -> bool {
        self.lazy.is_some()
    }

    pub fn has(&self, flag: u8) -> bool {
        self.flags.get() & flag != 0
    }

    pub fn set(&self, flag: u8) {
        self.flags.set(self.flags.get() | flag);
    }

    pub fn is_sequence(&self) -> bool {
        self.has(SEQUENCE)
    }

    pub fn is_tuple_stream(&self) -> bool {
        self.has(TUPLE_STREAM)
    }

    /// The number of items, read without the items when the input can tell it.
    pub fn len(&self) -> usize {
        match &self.lazy {
            None => self.items.len(),
            Some(lazy) => lazy.len(),
        }
    }
}

/// An object. It is shared and mutable because the transform operator updates in place the
/// objects that its pattern selects.
pub(crate) struct Object<'a> {
    /// The fields; empty until a lazy object is read, or holding the fields read alone.
    map: RefCell<Map<'a>>,
    /// The input a lazy object stands for. It is a plain field, so that the other objects
    /// cost one test of it.
    pending: Option<Pending<'a>>,
    read: Cell<Read>,
    /// The index of a lazy object that is a member of sources held together.
    member: u32,
}

/// How much of a lazy object has been read into its map.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Read {
    Nothing,
    /// Some arrays and objects of its fields, each read alone by a path step (ADR 0010,
    /// amendment).
    Fields,
    Whole,
}

/// What becomes of a level that a source fails to read.
#[derive(Clone, Copy)]
enum Failure {
    /// The level is left empty, and the error stops the evaluation (ADR 0010, decision 6).
    Record,
    /// The level stays as it was, nothing is recorded, and the next read tries again.
    Leave,
}

impl<'a> Object<'a> {
    #[inline]
    fn cell(&self) -> &RefCell<Map<'a>> {
        if let Some(pending) = &self.pending
            && self.read.get() != Read::Whole
        {
            self.read(pending, Failure::Record);
        }
        &self.map
    }

    /// Reads the fields of a lazy object into its map, which nothing borrows yet: every
    /// borrow goes through `cell`. The fields read alone before keep their values, so that a
    /// value read twice is the same value. Returns whether the level could be read; if it could
    /// not, `failure` says what becomes of it.
    #[cold]
    #[inline(never)]
    fn read(&self, pending: &Pending<'a>, failure: Failure) -> bool {
        let before = self.read.replace(Read::Whole);
        let Ok(mut map) = self.map.try_borrow_mut() else {
            return true;
        };
        let mut alone = std::mem::take(&mut *map);
        match &pending.origin {
            Origin::Json(JsonValue::Object(fields)) => {
                *map = Map::with_capacity(fields.len());
                let mut keys = pending.shared.keys.borrow_mut();
                keys.reserve(fields.len());
                for (k, v) in fields {
                    let value = match alone.is_empty() {
                        true => None,
                        false => alone.swap_remove(k.as_str()),
                    };
                    let value = value.unwrap_or_else(|| Value::lazy(v, &pending.shared));
                    map.insert(keys.get(k), value);
                }
            }
            Origin::Json(_) => {}
            Origin::Source(sources) => {
                let level = Level::Fields(&mut map);
                match (
                    pending.try_read_source(&**sources, self.member, level),
                    failure,
                ) {
                    (Ok(()), _) => {}
                    (Err(message), Failure::Record) => pending.shared.fail(message),
                    (Err(_), Failure::Leave) => {
                        *map = alone;
                        self.read.set(before);
                        return false;
                    }
                }
            }
        }
        if before == Read::Fields {
            for (key, value) in alone {
                if let Some(slot) = map.get_mut(&key) {
                    *slot = value;
                }
            }
        }
        true
    }

    /// The field `key`, or undefined. A lazy object not read whole reads that field alone
    /// when its input can, and keeps it when it is an array or an object.
    #[inline]
    pub fn get(&self, key: &str) -> Value<'a> {
        match &self.pending {
            Some(pending) if self.read.get() != Read::Whole => self.read_field(pending, key),
            _ => self.map.borrow().get(key).cloned().unwrap_or_default(),
        }
    }

    #[cold]
    #[inline(never)]
    fn read_field(&self, pending: &Pending<'a>, key: &str) -> Value<'a> {
        if self.read.get() == Read::Fields
            && let Some(value) = self.map.borrow().get(key)
        {
            return value.clone();
        }
        let value = match &pending.origin {
            Origin::Json(JsonValue::Object(fields)) => {
                // `serde_json` hashes keys with SipHash: comparing them costs less in a small
                // object.
                let json = if fields.len() <= 16 {
                    fields.iter().find(|(k, _)| *k == key).map(|(_, v)| v)
                } else {
                    fields.get(key)
                };
                let Some(json) = json else {
                    return Value::Undefined;
                };
                Value::lazy(json, &pending.shared)
            }
            Origin::Json(_) => return Value::Undefined,
            // A binding turns a lone surrogate of a key into U+FFFD when it reads the level
            // whole, but would look a single field up by the key it is given, which holds
            // U+FFFD and misses it: such a key reads the level whole. Only a key that is not
            // ASCII is searched, which `is_ascii` tells a word at a time: `contains` of a
            // character of three bytes cost every field read from a source 12 to 27% (0.39 #31),
            // and the search for its first byte, byte by byte, still 5% of a Python call that
            // reads 400 fields (0.40 #13).
            Origin::Source(_) if !key.is_ascii() && key.contains('\u{FFFD}') => {
                return self.borrow().get(key).cloned().unwrap_or_default();
            }
            Origin::Source(sources) => {
                let read = |sink: &mut Sink<'_, 'a>| sources.read_field(self.member, key, sink);
                match pending.read_source_alone(read) {
                    Some(Value::Undefined) => return Value::Undefined,
                    Some(value) => value,
                    None => return self.borrow().get(key).cloned().unwrap_or_default(),
                }
            }
        };
        // Only arrays and objects are kept: they are the values whose identity shows (the
        // transform changes them in place), and keeping a scalar would cost more than reading
        // it again.
        if let Value::Array(_) | Value::Object(_) = value {
            let key = pending.shared.keys.borrow_mut().get(key);
            self.map.borrow_mut().insert(key, value.clone());
            self.read.set(Read::Fields);
        }
        value
    }

    /// The fields, read from the input first if the object is lazy.
    #[inline]
    pub fn borrow(&self) -> Ref<'_, Map<'a>> {
        self.cell().borrow()
    }

    /// The fields, or `None`, recording nothing, when they cannot be read: for code that has
    /// another way to its answer, which may not need them.
    pub fn try_borrow(&self) -> Option<Ref<'_, Map<'a>>> {
        if let Some(pending) = &self.pending
            && self.read.get() != Read::Whole
            && !self.read(pending, Failure::Leave)
        {
            return None;
        }
        Some(self.map.borrow())
    }

    /// The fields, mutably, read from the input first if the object is lazy.
    #[inline]
    pub fn borrow_mut(&self) -> RefMut<'_, Map<'a>> {
        self.cell().borrow_mut()
    }

    /// The input JSON this object stands for, when it has not been read.
    fn unread(&self) -> Option<&'a JsonValue> {
        match &self.pending {
            Some(p) if self.read.get() == Read::Nothing => p.json(),
            _ => None,
        }
    }

    /// Whether the object is one of the input, or of a variable, as [`Array::is_input`] tells.
    pub fn is_input(&self) -> bool {
        self.pending.is_some()
    }
}

// Arrays and objects nested deeper than the native stack allows (built by a tail-recursive
// function, or read from a `Source`) must be dropped too. The drops of those that hold arrays
// or objects of their own count how deep they are nested in one another, and past
// `DROP_DEPTH` levels, or past `DROP_CHECK_DEPTH` with the stack short, the arrays and objects
// inside are dropped without recursion. The others, most of them, drop as usual.
impl Drop for Array<'_> {
    fn drop(&mut self) {
        let lazy = match self.lazy.as_deref_mut() {
            Some(lazy) => lazy.take(),
            None => Vec::new(),
        };
        // One pass: whether an item is an array, object or function, which its drop may free,
        // and whether every item is a scalar, which needs no drop.
        let (mut scalars, mut holders) = (true, false);
        for item in self.items.iter().chain(&lazy) {
            match item {
                Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_) => {}
                Value::Array(_) | Value::Object(_) | Value::Function(_) => {
                    holders = true;
                    break;
                }
                _ => scalars = false,
            }
        }
        if !holders {
            if scalars {
                forget_scalars(std::mem::take(&mut self.items));
            }
            return;
        }
        drop_in_turn(std::mem::take(&mut self.items).into_iter().chain(lazy));
    }
}

impl Drop for Object<'_> {
    fn drop(&mut self) {
        let map = self.map.get_mut();
        if !map.values().any(holder) {
            return;
        }
        drop_in_turn(std::mem::take(map).into_values());
    }
}

/// Drops `values` in turn. Those that free nothing drop here; from the first that frees an array,
/// object or function, the rest drop a level deeper in the drops ([`nested_drop`]). Values that
/// hold the same array or object twice free it by its second reference, which a check of each
/// before the first drop would not see (0.38 #23).
fn drop_in_turn<'a>(mut values: impl Iterator<Item = Value<'a>>) {
    while let Some(value) = values.next() {
        match value {
            Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_) => {
                std::mem::forget(value);
            }
            value if owned(&value) => {
                let rest = std::iter::once(value).chain(values);
                nested_drop(|deep| {
                    if deep {
                        release(rest.map(Held::Value));
                    } else {
                        rest.for_each(drop);
                    }
                });
                return;
            }
            value => drop(value),
        }
    }
}

/// Frees a list of scalars without dropping each. The compiler's drop of a `Value` stopped
/// being inlined into the drop of a list of them when a string could be [`Text::Joined`], so
/// that each item of a dropped array was a call, numbers included: about 10% of
/// `$sum(items.quantity)` under Linux (0.27 #16).
fn forget_scalars(items: Vec<Value<'_>>) {
    debug_assert!(items.iter().all(|v| matches!(
        v,
        Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_)
    )));
    // A scalar holds nothing to drop, so forgetting it frees what dropping it would.
    items.into_iter().for_each(std::mem::forget);
}

/// Whether a value is an array, object or function, whose drop may free it: when nothing else
/// holds it, or when what else does is being dropped too.
pub(crate) fn holder(v: &Value<'_>) -> bool {
    matches!(v, Value::Array(_) | Value::Object(_) | Value::Function(_))
}

/// Whether a value is an array, object or function that nothing else holds, which dropping it
/// drops.
pub(crate) fn owned(v: &Value<'_>) -> bool {
    match v {
        Value::Array(a) => Rc::strong_count(a) == 1,
        Value::Object(o) => Rc::strong_count(o) == 1,
        Value::Function(f) => Rc::strong_count(f) == 1,
        _ => false,
    }
}

/// How deep drops nest before the values inside are released from a list instead.
const DROP_DEPTH: usize = 100;

/// How deep drops nest before each level also looks at the stack left, and releases the values
/// inside from a list when it is short. A level takes about 2.5 KB of stack in a debug build
/// under Linux: a hundred overflowed a thread of 256 KiB (0.39 #40). Shallower drops, most of
/// them, never look.
const DROP_CHECK_DEPTH: usize = 8;

thread_local! {
    static DROPS: Cell<usize> = const { Cell::new(0) };
}

/// Runs `drop`, a level deeper in the drops of arrays and objects; it is told whether that is
/// past [`DROP_DEPTH`], or past [`DROP_CHECK_DEPTH`] with the stack short.
pub(crate) fn nested_drop(drop: impl FnOnce(bool)) {
    DROPS.with(|drops| {
        let depth = drops.get();
        drops.set(depth + 1);
        drop(depth >= DROP_DEPTH || (depth >= DROP_CHECK_DEPTH && stack_short()));
        drops.set(depth);
    });
}

/// Whether the stack is below its floor, out of line: `nested_drop` is inlined into every drop
/// of an array or object, and few go deep enough to ask.
#[cold]
#[inline(never)]
fn stack_short() -> bool {
    !crate::stack::above(crate::stack::floor())
}

/// What a walk over values polls: the evaluation's timeout, cancellation token, failed reads
/// and steps, each poll spending `steps` of them (ADR 0018).
pub(crate) trait Poll {
    /// Fails as the evaluation's next step would, after spending `steps`.
    fn poll(&self, steps: u64) -> Result<()>;

    /// The visits the steps left can pay for, as a bound on the room a walk allocates before
    /// it visits what fills it (0.39 #42).
    fn room(&self) -> usize {
        usize::MAX
    }

    /// The evaluation's limit on the size of a result (`Options::max_result_size`).
    fn result_limit(&self) -> usize {
        usize::MAX
    }

    /// Whether a walk may read the levels of a [`Source`] the evaluation has not read: an
    /// error's detail may not, as a level that fails to read would replace the error with
    /// `U1004` ([`Value::to_json_detail`]).
    fn reads_input(&self) -> bool {
        true
    }

    /// Counts the visits of reading `bytes` of strings, one for each [`BYTES_PER_VISIT`]
    /// (0.39 #41). The evaluation keeps what is too few for a visit from one call to the next,
    /// so that many short reads add up (0.40 #29); any other poll spends a step for each
    /// [`Visits::PER_STEP`] visits.
    fn read(&self, bytes: usize) -> Result<()> {
        let steps = bytes / BYTES_PER_VISIT / Visits::PER_STEP as usize;
        if steps == 0 {
            return Ok(());
        }
        self.poll(steps as u64)
    }
}

/// What counts the bytes of strings that comparing, hashing or copying them reads, a visit for
/// each [`BYTES_PER_VISIT`]: a walk's [`Visits`], or the evaluation's [`Poll`] where no walk
/// runs. Comparing, ordering and hashing strings go through [`equal_strings`],
/// [`order_strings`] and [`DeepHasher`], whatever compares them: `s1 = s2`, `s1 < s2`, `in`,
/// `^()` and `$sort` over strings of 5 MB passed under 50 steps, where `[s1] = [s2]` counted
/// them (0.40 #29).
pub(crate) trait Bytes {
    /// Counts the visits of reading `bytes`, failing as the evaluation's next step would.
    fn read(&mut self, bytes: usize) -> Result<()>;
}

impl Bytes for Visits<'_> {
    #[inline]
    fn read(&mut self, bytes: usize) -> Result<()> {
        self.add(bytes / BYTES_PER_VISIT)
    }
}

impl Bytes for &dyn Poll {
    #[inline]
    fn read(&mut self, bytes: usize) -> Result<()> {
        // A string shorter than a visit, the common case, costs a comparison.
        if bytes < BYTES_PER_VISIT {
            return Ok(());
        }
        Poll::read(*self, bytes)
    }
}

/// Whether two strings are equal, the bytes compared counted first: those of strings of one
/// length, which alone are compared byte by byte.
#[inline]
pub(crate) fn equal_strings(a: &str, b: &str, bytes: &mut impl Bytes) -> Result<bool> {
    if a.len() != b.len() {
        return Ok(false);
    }
    bytes.read(a.len())?;
    Ok(a == b)
}

/// The order of two strings ([`js_string_cmp`]), the bytes compared counted first: at most
/// those of the shorter.
#[inline]
pub(crate) fn order_strings(a: &str, b: &str, bytes: &mut impl Bytes) -> Result<Ordering> {
    bytes.read(a.len().min(b.len()))?;
    Ok(js_string_cmp(a, b))
}

/// The most bytes of compact JSON text the `value` detail of an error takes, and the most
/// visits it is written with: it is there to tell what went wrong, never to carry a result.
pub(crate) const DETAIL_LIMIT: usize = 64 * 1024;

/// The poll of an error's detail: the evaluation's, within [`DETAIL_LIMIT`] visits however many
/// steps are left, and reading nothing of the input the evaluation has not read.
struct Detail<'p> {
    poll: &'p dyn Poll,
    steps: Cell<u64>,
}

impl Poll for Detail<'_> {
    fn poll(&self, steps: u64) -> Result<()> {
        let spent = self.steps.get().saturating_add(steps);
        self.steps.set(spent);
        if spent > (DETAIL_LIMIT / Visits::PER_STEP as usize) as u64 {
            return Err(Error::new("U1001"));
        }
        self.poll.poll(steps)
    }

    fn room(&self) -> usize {
        self.poll.room().min(DETAIL_LIMIT)
    }

    fn reads_input(&self) -> bool {
        false
    }
}

/// The poll of a walk outside an evaluation, or of one that walks nothing: never fails.
pub(crate) struct Unpolled;

impl Poll for Unpolled {
    fn poll(&self, _: u64) -> Result<()> {
        Ok(())
    }
}

/// The visits of a walk over the items and fields of values, which polls the evaluation once
/// every [`Visits::PER_STEP`], a poll standing for a step, as one of the backtracker's does. A
/// value can hold one array many times over: forty levels of `[$a, $a]` take forty arrays of
/// memory and 2^40 visits to walk, which would otherwise run past every limit (0.38 #5).
pub(crate) struct Visits<'p> {
    /// The visits left before the next poll.
    left: u32,
    poll: Option<&'p dyn Poll>,
    /// The levels the walk may enter before it looks at the engine's stack ([`Visits::enter`]).
    #[cfg(target_arch = "wasm32")]
    levels: usize,
}

impl<'p> Visits<'p> {
    /// How many visits a poll stands for.
    pub(crate) const PER_STEP: u32 = 1_024;

    /// The visits of a walk that polls `poll`.
    pub(crate) fn new(poll: &'p dyn Poll) -> Visits<'p> {
        Visits::going_on(poll, Visits::PER_STEP)
    }

    /// The visits of a walk that goes on from a count kept between walks, `left` visits before the
    /// next poll of `poll`.
    pub(crate) fn going_on(poll: &'p dyn Poll, left: u32) -> Visits<'p> {
        Visits {
            left,
            poll: Some(poll),
            #[cfg(target_arch = "wasm32")]
            levels: crate::stack::FIRST_LEVELS,
        }
    }

    /// The visits left before the next poll, for a walk that goes on from there
    /// ([`Visits::going_on`]).
    pub(crate) fn left(&self) -> u32 {
        self.left
    }

    /// The visits since the last poll, for the count that goes on after a walk of
    /// [`Visits::going_on`].
    pub(crate) fn since_poll(&self) -> usize {
        Visits::PER_STEP.saturating_sub(self.left) as usize
    }

    /// The visits of a walk outside an evaluation, which polls nothing.
    pub(crate) fn unwatched() -> Visits<'static> {
        Visits {
            left: u32::MAX,
            poll: None,
            #[cfg(target_arch = "wasm32")]
            levels: crate::stack::FIRST_LEVELS,
        }
    }

    /// What the walk polls: the evaluation, or nothing outside one.
    pub(crate) fn poll(&self) -> &'p dyn Poll {
        self.poll.unwrap_or(&Unpolled)
    }

    /// Whether the walk may read the levels of a [`Source`] the evaluation has not read.
    fn may_read_input(&self) -> bool {
        self.poll.is_none_or(|poll| poll.reads_input())
    }

    /// Fails where the walk may not enter an array or object nested in `depth` others: with `U1001`
    /// past [`MAX_NESTING`] levels and, on WebAssembly, where [`nest`] has no stack to grow, with
    /// `D1011` when little of the engine's is left. A walk takes some 200 bytes of V8's for each
    /// level, and as few as 16 of the stack in linear memory, which tells nothing of it then: so it
    /// looks at V8's as it first enters the levels that [`crate::stack::next_look`] gives. One of 1,000
    /// levels overflowed what an evaluation near its end had left, through the module (0.41 #13).
    #[inline]
    pub(crate) fn enter(&mut self, depth: usize) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        let levels = self.levels;
        #[cfg(not(target_arch = "wasm32"))]
        let levels = MAX_NESTING;
        match depth < levels {
            true => Ok(()),
            false => self.enter_far(depth),
        }
    }

    #[cold]
    #[inline(never)]
    fn enter_far(&mut self, depth: usize) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        if depth < MAX_NESTING {
            let next = crate::stack::next_look(depth).ok_or_else(|| Error::new("D1011"))?;
            self.levels = next.min(MAX_NESTING);
            return Ok(());
        }
        let _ = depth;
        Err(too_deep())
    }

    /// Counts a visit, polling once every [`Visits::PER_STEP`].
    #[inline]
    pub(crate) fn visit(&mut self) -> Result<()> {
        self.add(1)
    }

    /// Counts `visits`, polling once, for a step each [`Visits::PER_STEP`] they complete.
    #[inline]
    pub(crate) fn add(&mut self, visits: usize) -> Result<()> {
        match u32::try_from(visits) {
            Ok(visits) if visits < self.left => {
                self.left -= visits;
                Ok(())
            }
            _ => self.polled(visits),
        }
    }

    /// The room for `len` items or fields a walk visits one each, no more than its steps
    /// left can pay for: an array of millions reserved under a limit of a few steps took
    /// hundreds of megabytes before the first visit failed (0.39 #42).
    #[inline]
    pub(crate) fn room(&self, len: usize) -> usize {
        match self.poll {
            Some(poll) if len > self.left as usize => {
                len.min(poll.room().saturating_add(self.left as usize))
            }
            _ => len,
        }
    }

    /// Collects `items`, each a visit, counted a chunk at a time as they are copied, so that a
    /// long copy reads the clock while it runs, into room for no more than the steps left can
    /// pay for (0.39 #42).
    pub(crate) fn collect<T>(&mut self, items: impl ExactSizeIterator<Item = T>) -> Result<Vec<T>> {
        let mut out = Vec::with_capacity(self.room(items.len()));
        self.extend(&mut out, items)?;
        Ok(out)
    }

    /// Appends `items` to `out` as [`Visits::collect`] does, in the room `out` has or makes.
    pub(crate) fn extend<T>(
        &mut self,
        out: &mut Vec<T>,
        items: impl ExactSizeIterator<Item = T>,
    ) -> Result<()> {
        let mut items = items;
        let mut left = items.len();
        while left > 0 {
            let chunk = left.min(Visits::PER_STEP as usize);
            self.add(chunk)?;
            out.extend(items.by_ref().take(chunk));
            left -= chunk;
        }
        Ok(())
    }

    #[cold]
    #[inline(never)]
    fn polled(&mut self, visits: usize) -> Result<()> {
        let over = visits as u64 - u64::from(self.left);
        let per_step = u64::from(Visits::PER_STEP);
        self.left = Visits::PER_STEP - (over % per_step) as u32;
        match self.poll {
            Some(poll) => poll.poll(1 + over / per_step),
            None => Ok(()),
        }
    }
}

/// The state of a [`Value::deep_eq_within`]: its visits, and the pairs of arrays and objects found
/// equal. Those after the first [`Equal::COUNTED`] are remembered by address, so that a pair two
/// values share many times over is compared once, and a comparison that takes few pairs keeps
/// none (0.38 #5).
struct Equal<'v, 'p> {
    visits: &'v mut Visits<'p>,
    count: usize,
    found: Option<HashSet<(*const (), *const ()), foldhash::fast::RandomState>>,
}

impl Equal<'_, '_> {
    /// How many pairs found equal are counted before they are remembered.
    const COUNTED: usize = 1_024;

    /// Whether `pair` was found equal and remembered.
    #[inline]
    fn known(&self, pair: (*const (), *const ())) -> bool {
        self.found
            .as_ref()
            .is_some_and(|found| found.contains(&pair))
    }

    /// Counts `pair` as found equal, remembering it past [`Equal::COUNTED`].
    #[inline]
    fn add(&mut self, pair: (*const (), *const ())) {
        if self.count < Equal::COUNTED {
            self.count += 1;
        } else {
            self.found.get_or_insert_with(HashSet::default).insert(pair);
        }
    }
}

/// Calls `f` with each value of `items` that is not an array, in order, entering the arrays
/// nested in them, each value a visit; `f` is given the visits, to count what it builds. The
/// walk keeps its own stack, so arrays nested at any depth are walked.
pub(crate) fn for_each_leaf<'v, 'a>(
    items: &'v [Value<'a>],
    visits: &mut Visits<'_>,
    mut f: impl FnMut(&'v Value<'a>, &mut Visits<'_>) -> Result<()>,
) -> Result<()> {
    let mut outer = Vec::new();
    let mut iter = items.iter();
    loop {
        let next = iter.next();
        if next.is_some() {
            visits.visit()?;
        }
        match next {
            Some(Value::Array(a)) => outer.push(std::mem::replace(&mut iter, a.items().iter())),
            Some(leaf) => f(leaf, visits)?,
            None => match outer.pop() {
                Some(rest) => iter = rest,
                None => return Ok(()),
            },
        }
    }
}

/// What [`release`] empties: a value, or a frame of bindings, as the closures of a function
/// built by tail recursion hold one another through their frames.
pub(crate) enum Held<'a> {
    Value(Value<'a>),
    Frame(Env<'a>),
}

impl Held<'_> {
    fn owned(&self) -> bool {
        match self {
            Held::Value(v) => owned(v),
            Held::Frame(f) => Rc::strong_count(f) == 1,
        }
    }
}

/// Drops values and frames, emptying the arrays, objects, functions and frames that only they
/// hold one at a time, from a list of their own, rather than each inside the drop of its parent.
pub(crate) fn release<'a>(held: impl IntoIterator<Item = Held<'a>>) {
    let mut pending: Vec<Held<'a>> = held.into_iter().filter(Held::owned).collect();
    while let Some(next) = pending.pop() {
        match next {
            Held::Value(Value::Array(a)) => {
                if let Some(mut a) = Rc::into_inner(a) {
                    let items = std::mem::take(&mut a.items);
                    pending.extend(items.into_iter().filter(owned).map(Held::Value));
                    if let Some(lazy) = a.lazy.as_deref_mut() {
                        pending.extend(lazy.take().into_iter().filter(owned).map(Held::Value));
                    }
                }
            }
            Held::Value(Value::Object(o)) => {
                if let Some(mut o) = Rc::into_inner(o) {
                    let fields = std::mem::take(o.map.get_mut()).into_values();
                    pending.extend(fields.filter(owned).map(Held::Value));
                }
            }
            Held::Value(Value::Function(f)) => {
                if let Some(mut f) = Rc::into_inner(f) {
                    f.take_held(&mut pending);
                }
            }
            Held::Frame(frame) => {
                if let Some(mut frame) = Rc::into_inner(frame) {
                    frame.take_held(&mut pending);
                }
            }
            Held::Value(_) => {}
        }
    }
}

/// A function value.
pub(crate) enum Function<'a> {
    /// A JSONata `function(...)`, or a tail-call thunk.
    Lambda(Lambda<'a>),
    /// A built-in function.
    Native(&'static Native),
    /// A function of the host application.
    Host(HostFunction),
    /// A function, not itself a partial application, with some arguments supplied (`$f(?, 2)`), by
    /// the places of its parameters; `None` marks a `?`. The list ends with the arguments given,
    /// and the parameters past it are undefined, but for a host function without a signature,
    /// which is passed each.
    Partial {
        target: Rc<Function<'a>>,
        args: Vec<Option<Value<'a>>>,
    },
    /// The function produced by a transform expression.
    Transform {
        def: Arc<TransformDef>,
        env: Env<'a>,
        span: Span,
        position: usize,
    },
    /// A regular expression literal, which is callable as a matcher.
    Regex(Rc<Regex>),
    /// The `next()` function of a regex match object.
    RegexNext {
        re: Rc<Regex>,
        text: Rc<str>,
        last: Offset,
    },
}

pub(crate) struct Lambda<'a> {
    pub def: Arc<LambdaDef>,
    pub input: Value<'a>,
    pub env: Env<'a>,
}

impl<'a> Function<'a> {
    /// Number of parameters, used by higher-order functions to decide which arguments to pass.
    pub fn arity(&self) -> usize {
        match self {
            Function::Lambda(l) => l.def.params.len(),
            Function::Native(n) => n.arity,
            Function::Host(h) => h.arity(),
            Function::Partial { args, .. } => args.iter().filter(|a| a.is_none()).count(),
            Function::Transform { .. } => 1,
            Function::Regex(_) => 2,
            Function::RegexNext { .. } => 0,
        }
    }

    /// The lambda this is, or applies partially.
    pub fn lambda(&self) -> Option<&Lambda<'a>> {
        match self {
            Function::Lambda(l) => Some(l),
            Function::Partial { target, .. } => match &**target {
                Function::Lambda(l) => Some(l),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn is_thunk(&self) -> bool {
        matches!(self, Function::Lambda(l) if l.def.thunk)
    }

    /// Moves what the function holds alone to `pending`, for [`release`]. A frame cannot be
    /// moved out, so the list takes another reference to one only the function holds, and the
    /// function's own is then dropped with no drop of the frame.
    fn take_held(&mut self, pending: &mut Vec<Held<'a>>) {
        let env = match self {
            Function::Lambda(l) => {
                let input = std::mem::take(&mut l.input);
                if owned(&input) {
                    pending.push(Held::Value(input));
                }
                &l.env
            }
            Function::Transform { env, .. } => env,
            Function::Partial { target, args } => {
                let args = std::mem::take(args).into_iter().flatten();
                pending.extend(args.filter(owned).map(Held::Value));
                // The target, a lambda or a transform, holds a frame that can hold the partial
                // before it: `$f($n - 1, |$|{}|(?))` chains them by tail recursion (0.39 #39).
                if Rc::strong_count(target) == 1 {
                    pending.push(Held::Value(Value::Function(target.clone())));
                }
                return;
            }
            _ => return,
        };
        if Rc::strong_count(env) == 1 {
            pending.push(Held::Frame(env.clone()));
        }
    }
}

// A function built by tail recursion can hold a long chain of others, through the arguments of
// a partial application or the frame of a closure (0.38 #14). A function counts in the depth of
// the drops the values it holds, and its frame counts its own (`Frame`'s drop).
impl Drop for Function<'_> {
    fn drop(&mut self) {
        match self {
            Function::Lambda(l) if owned(&l.input) => {
                drop_in_turn(std::iter::once(std::mem::take(&mut l.input)));
            }
            Function::Partial { args, .. } if args.iter().flatten().any(holder) => {
                drop_in_turn(std::mem::take(args).into_iter().flatten());
            }
            _ => {}
        }
    }
}

impl<'a> Value<'a> {
    pub fn string(s: impl Into<Text>) -> Value<'a> {
        Value::String(s.into())
    }

    pub fn array(items: Vec<Value<'a>>, flags: u8) -> Value<'a> {
        Value::Array(Rc::new(Array {
            items,
            flags: Cell::new(flags),
            lazy: None,
        }))
    }

    /// A new sequence (jsonata-js `createSequence`).
    pub fn sequence(items: Vec<Value<'a>>) -> Value<'a> {
        Value::array(items, SEQUENCE)
    }

    pub fn object(map: Map<'a>) -> Value<'a> {
        Value::Object(Rc::new(Object {
            map: RefCell::new(map),
            pending: None,
            read: Cell::new(Read::Whole),
            member: 0,
        }))
    }

    pub fn function(f: Function<'a>) -> Value<'a> {
        Value::Function(Rc::new(f))
    }

    pub fn is_undefined(&self) -> bool {
        matches!(self, Value::Undefined)
    }

    pub fn is_array(&self) -> bool {
        matches!(self, Value::Array(_))
    }

    pub fn is_function(&self) -> bool {
        matches!(self, Value::Function(_))
    }

    pub fn as_array(&self) -> Option<&Rc<Array<'a>>> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    /// Whether this is an array with `flag` set.
    pub fn has_flag(&self, flag: u8) -> bool {
        self.as_array().is_some_and(|a| a.has(flag))
    }

    /// The items of an array, or the value itself as a single item (`undefined` included, like
    /// `createSequence(value)` in jsonata-js).
    pub fn items_or_self(&self) -> Vec<Value<'a>> {
        match self {
            Value::Array(a) => a.items().clone(),
            other => vec![other.clone()],
        }
    }

    /// jsonata-js `isNumeric`: a number that is not NaN. Infinite numbers raise D1001.
    pub fn is_numeric(&self) -> Result<bool> {
        match self {
            Value::Number(n) if n.is_nan() => Ok(false),
            Value::Number(n) if n.is_infinite() => {
                Err(Error::new("D1001").with("value", json_number(*n)))
            }
            Value::Number(_) => Ok(true),
            _ => Ok(false),
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    /// The symbol used by function signatures: `s n b l a o f`, or `m` for undefined.
    pub fn signature_symbol(&self) -> char {
        match self {
            Value::Undefined => 'm',
            Value::Null => 'l',
            Value::Bool(_) => 'b',
            Value::Number(_) => 'n',
            Value::String(_) => 's',
            Value::Array(_) => 'a',
            Value::Object(_) => 'o',
            Value::Function(_) => 'f',
        }
    }

    /// jsonata-js `isArrayOfNumbers`.
    pub fn is_array_of_numbers(&self) -> Result<bool> {
        match self {
            Value::Array(a) => {
                for item in a.items() {
                    if !item.is_numeric()? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// jsonata-js `isArrayOfStrings`.
    pub fn is_array_of_strings(&self) -> bool {
        match self {
            Value::Array(a) => a.items().iter().all(|i| matches!(i, Value::String(_))),
            _ => false,
        }
    }

    /// Strict equality (`===`) as used by the `in` operator.
    pub fn strict_eq(&self, other: &Value<'a>) -> bool {
        match (self, other) {
            (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a == b,
            (Value::String(a), Value::String(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => Rc::ptr_eq(a, b),
            (Value::Object(a), Value::Object(b)) => Rc::ptr_eq(a, b),
            (Value::Function(a), Value::Function(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// [`Value::strict_eq`], the bytes of two strings compared counted in `bytes` first
    /// ([`equal_strings`]).
    #[inline]
    pub(crate) fn strict_eq_within(
        &self,
        other: &Value<'a>,
        bytes: &mut impl Bytes,
    ) -> Result<bool> {
        match (self, other) {
            (Value::String(a), Value::String(b)) => equal_strings(a, b, bytes),
            _ => Ok(self.strict_eq(other)),
        }
    }

    /// [`Value::deep_eq_within`] outside an evaluation.
    #[cfg(test)]
    pub(crate) fn deep_eq(&self, other: &Value<'a>) -> Result<bool> {
        self.deep_eq_within(other, &Unpolled)
    }

    /// Deep equality (jsonata-js `isDeepEqual`), used by `=` and `!=`, each pair of values below
    /// the two a visit that polls `poll`. Values nested more than [`MAX_NESTING`] levels deep are
    /// not compared: `U1001`. Two scalars, the common case, are compared with nothing built.
    #[inline]
    pub(crate) fn deep_eq_within(&self, other: &Value<'a>, poll: &dyn Poll) -> Result<bool> {
        match (self, other) {
            (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
                self.deep_eq_walk(other, &mut Visits::new(poll))
            }
            _ => self.strict_eq_within(other, &mut { poll }),
        }
    }

    /// [`Value::deep_eq_within`] of two arrays or two objects, with the visits of a walk.
    #[inline(never)]
    pub(crate) fn deep_eq_walk(&self, other: &Value<'a>, visits: &mut Visits<'_>) -> Result<bool> {
        let mut equal = Equal {
            visits,
            count: 0,
            found: None,
        };
        self.deep_eq_at(other, 0, &mut equal)
    }

    /// [`Value::deep_eq_within`] for values nested in `depth` arrays and objects.
    fn deep_eq_at(
        &self,
        other: &Value<'a>,
        depth: usize,
        equal: &mut Equal<'_, '_>,
    ) -> Result<bool> {
        let nested = |x: &Value<'a>, y: &Value<'a>, equal: &mut Equal<'_, '_>| {
            equal.visits.visit()?;
            nest(depth + 1, || x.deep_eq_at(y, depth + 1, equal))
        };
        match (self, other) {
            (Value::Array(_), Value::Array(_)) | (Value::Object(_), Value::Object(_)) => {
                equal.visits.enter(depth)?;
            }
            _ => {}
        }
        match (self, other) {
            (Value::Array(a), Value::Array(b)) => {
                if Rc::ptr_eq(a, b) {
                    return Ok(true);
                }
                if a.items().len() != b.items().len() {
                    return Ok(false);
                }
                let pair = (Rc::as_ptr(a) as *const (), Rc::as_ptr(b) as *const ());
                if equal.known(pair) {
                    return Ok(true);
                }
                for (x, y) in a.items().iter().zip(b.items()) {
                    if !nested(x, y, equal)? {
                        return Ok(false);
                    }
                }
                equal.add(pair);
                Ok(true)
            }
            (Value::Object(a), Value::Object(b)) => {
                if Rc::ptr_eq(a, b) {
                    return Ok(true);
                }
                let pair = (Rc::as_ptr(a) as *const (), Rc::as_ptr(b) as *const ());
                let (a, b) = (a.borrow(), b.borrow());
                if a.len() != b.len() {
                    return Ok(false);
                }
                if equal.known(pair) {
                    return Ok(true);
                }
                // Objects of one shape hold their keys in one order: their fields are compared in
                // pairs, and a key is looked up only from the first pair whose keys differ. The
                // values compared, and their order, are those of a lookup for each key.
                let mut fields = a.iter();
                let mut unpaired = None;
                for ((k, v), (l, w)) in fields.by_ref().zip(b.iter()) {
                    // Keys are strings too, their bytes compared counted (0.40 #29).
                    if !Rc::ptr_eq(k, l) && !equal_strings(k, l, equal.visits)? {
                        unpaired = Some((k, v));
                        break;
                    }
                    if !nested(v, w, equal)? {
                        return Ok(false);
                    }
                }
                for (k, v) in unpaired.into_iter().chain(fields) {
                    // A lookup hashes the key and compares it.
                    equal.visits.read(2 * k.len())?;
                    match b.get(k) {
                        Some(w) if nested(v, w, equal)? => {}
                        _ => return Ok(false),
                    }
                }
                equal.add(pair);
                Ok(true)
            }
            // Strings of one length are compared by their bytes, at a visit each few (0.39 #41).
            _ => self.strict_eq_within(other, equal.visits),
        }
    }

    /// Converts input JSON into a value. On WebAssembly, whose stack cannot grow, what is nested past
    /// where it is short converts to `null` ([`crate::stack::whole`] tells it, 0.41 #13).
    pub fn from_json(json: &JsonValue) -> Value<'a> {
        Value::from_json_with::<false>(json, &mut Keys::default(), 0)
    }

    /// [`Value::from_json`] of what the host gives an evaluation; `D1011` where the stack is short.
    pub(crate) fn given(json: &JsonValue) -> Result<Value<'a>> {
        crate::stack::whole(|| Value::from_json(json)).ok_or_else(|| Error::new("D1011"))
    }

    /// [`Value::from_json`] counted by the conversion of `keys`: once it is refused, what is
    /// left converts to `null`, allocating nothing.
    pub(crate) fn from_json_counted(json: &JsonValue, keys: &mut Keys) -> Value<'a> {
        Value::from_json_with::<true>(json, keys, 0)
    }

    /// [`Value::from_json`] for JSON nested in `depth` arrays and objects.
    /// Counted against the budget of `keys` when `COUNTED`, which a conversion that is not is
    /// compiled without.
    fn from_json_with<const COUNTED: bool>(
        json: &JsonValue,
        keys: &mut Keys,
        depth: usize,
    ) -> Value<'a> {
        let count = |keys: &mut Keys, bytes: usize| !COUNTED || keys.count(bytes);
        if crate::stack::short_at(depth) {
            return Value::Null;
        }
        match json {
            JsonValue::Null => Value::Null,
            JsonValue::Bool(b) => Value::Bool(*b),
            JsonValue::Number(n) => Value::Number(n.as_f64().unwrap_or(f64::NAN)),
            // A conversion counted against a budget converts nothing more once it is refused.
            JsonValue::String(s) => match count(keys, held_by_rc(s.len())) {
                true => Value::string(s.as_str()),
                false => Value::Null,
            },
            JsonValue::Array(items) => {
                if !count(keys, ARRAY_HELD + items.len() * size_of::<Value<'_>>()) {
                    return Value::Null;
                }
                Value::array(
                    items
                        .iter()
                        .map(|v| {
                            nest(depth + 1, || {
                                Value::from_json_with::<COUNTED>(v, keys, depth + 1)
                            })
                        })
                        .collect(),
                    0,
                )
            }
            JsonValue::Object(map) => {
                let entries = map.len() * size_of::<(Rc<str>, Value<'_>)>();
                if !count(keys, OBJECT_HELD + entries) {
                    return Value::Null;
                }
                let mut out = Map::with_capacity(map.len());
                for (k, v) in map {
                    let v = nest(depth + 1, || {
                        Value::from_json_with::<COUNTED>(v, keys, depth + 1)
                    });
                    let key = match COUNTED {
                        true => match keys.get_counted(k) {
                            Some(key) => key,
                            None => return Value::Null,
                        },
                        false => keys.get(k),
                    };
                    out.insert(key, v);
                }
                // The index of a large object, counted once built.
                if COUNTED {
                    keys.count_after(|| out.allocated() - entries);
                }
                Value::object(out)
            }
        }
    }

    /// Converts what `read` keeps of a variable, as [`Read::cut`](Needed::cut) cuts it, without
    /// the copy. The fields are looked up, not walked, so a wide object costs what is read of
    /// it; they come out in the order of `read`, which an expression that does not read an
    /// object whole cannot see.
    pub(crate) fn from_json_read(json: &JsonValue, read: &Needed, keys: &mut Keys) -> Value<'a> {
        Value::from_json_read_at(json, read, keys, 0)
    }

    fn from_json_read_at(
        json: &JsonValue,
        read: &Needed,
        keys: &mut Keys,
        depth: usize,
    ) -> Value<'a> {
        let Needed::Fields(fields) = read else {
            return Value::from_json_with::<false>(json, keys, depth);
        };
        if crate::stack::short_at(depth) {
            return Value::Null;
        }
        match json {
            JsonValue::Object(map) => {
                let mut out = Map::with_capacity(fields.len().min(map.len()));
                for (name, read) in fields {
                    if let Some(v) = map.get(name) {
                        let v = nest(depth + 1, || {
                            Value::from_json_read_at(v, read, keys, depth + 1)
                        });
                        out.insert(keys.get(name), v);
                    }
                }
                Value::object(out)
            }
            JsonValue::Array(items) => Value::array(
                items
                    .iter()
                    .map(|v| {
                        nest(depth + 1, || {
                            Value::from_json_read_at(v, read, keys, depth + 1)
                        })
                    })
                    .collect(),
                0,
            ),
            scalar => Value::from_json_with::<false>(scalar, keys, depth),
        }
    }

    /// A value over input JSON that reads it one level at a time, on first access (ADR 0010):
    /// an array or object is converted only when the evaluation reads it. `keys` is shared by
    /// the lazy values of one evaluation.
    pub fn lazy(json: &'a JsonValue, shared: &Rc<Shared>) -> Value<'a> {
        let pending = || Pending {
            origin: Origin::Json(json),
            shared: shared.clone(),
        };
        match json {
            JsonValue::Array(items) if !items.is_empty() => Value::lazy_array(pending(), 0),
            JsonValue::Object(fields) if !fields.is_empty() => Value::lazy_object(pending(), 0),
            JsonValue::Null => Value::Null,
            JsonValue::Bool(b) => Value::Bool(*b),
            JsonValue::Number(n) => Value::Number(n.as_f64().unwrap_or(f64::NAN)),
            JsonValue::String(s) => Value::string(s.as_str()),
            JsonValue::Array(_) => Value::array(Vec::new(), 0),
            JsonValue::Object(_) => Value::object(Map::default()),
        }
    }

    fn lazy_array(pending: Pending<'a>, member: u32) -> Value<'a> {
        Value::Array(Rc::new(Array {
            items: Vec::new(),
            flags: Cell::new(0),
            lazy: Some(Box::new(LazyItems {
                pending,
                member,
                items: OnceCell::new(),
                length: OnceCell::new(),
                alone: RefCell::default(),
            })),
        }))
    }

    fn lazy_object(pending: Pending<'a>, member: u32) -> Value<'a> {
        Value::Object(Rc::new(Object {
            map: RefCell::new(Map::new()),
            pending: Some(pending),
            read: Cell::new(Read::Nothing),
            member,
        }))
    }

    /// The input of an evaluation, read from a [`Source`] that writes it as the only value of
    /// its level (nothing for undefined). The error of a source that fails is returned.
    pub(crate) fn from_source(source: &dyn Source<'a>, shared: &Rc<Shared>) -> Result<Value<'a>> {
        let mut items = Vec::new();
        let mut sink = Sink {
            level: Level::Items(&mut items),
            shared,
            key: None,
        };
        source
            .read(&mut sink)
            .map_err(|message| Error::new("U1004").with("message", message))?;
        Ok(items.into_iter().next().unwrap_or_default())
    }

    /// The input JSON an array or object stands for, when it has not been read.
    fn unread(&self) -> Option<&'a JsonValue> {
        match self {
            Value::Array(a) => a.unread(),
            Value::Object(o) => o.unread(),
            _ => None,
        }
    }

    /// The member of sources an array or object of the input was read from: whether read or
    /// not, it stands for the source's value, since an evaluation never changes its input.
    fn member(&self) -> Option<crate::output::Member> {
        let (pending, index) = match self {
            Value::Array(a) => a.lazy.as_ref().map(|lazy| (&lazy.pending, lazy.member))?,
            Value::Object(o) => (o.pending.as_ref()?, o.member),
            _ => return None,
        };
        match &pending.origin {
            Origin::Source(sources) => Some(crate::output::Member::new(sources, index)),
            Origin::Json(_) => None,
        }
    }

    /// Converts a result into JSON, following `JSON.stringify`: undefined and functions are
    /// dropped from objects and become `null` in arrays; a top-level one yields `None`. It has
    /// no nesting limit: it converts documents, whose depth their JSON bounds. On WebAssembly, whose
    /// stack cannot grow, what is nested past where it is short is left out, which
    /// `stack::Entry::ran_short` tells the host's call.
    pub fn to_json(&self) -> Option<JsonValue> {
        self.to_json_at(0)
    }

    /// [`Value::to_json`] for a value nested in `depth` arrays and objects.
    fn to_json_at(&self, depth: usize) -> Option<JsonValue> {
        if crate::stack::short_at(depth) {
            return None;
        }
        if let Some(json) = self.unread() {
            return Some(copy_json(json, depth));
        }
        Some(match self {
            Value::Undefined | Value::Function(_) => return None,
            Value::Null => JsonValue::Null,
            Value::Bool(b) => JsonValue::Bool(*b),
            Value::Number(n) => json_number(*n),
            Value::String(s) => JsonValue::String(s.to_string()),
            Value::Array(a) => JsonValue::Array(
                a.items()
                    .iter()
                    .map(|v| nest(depth + 1, || v.to_json_at(depth + 1)).unwrap_or(JsonValue::Null))
                    .collect(),
            ),
            Value::Object(o) => JsonValue::Object(
                o.borrow()
                    .iter()
                    .filter_map(|(k, v)| {
                        nest(depth + 1, || v.to_json_at(depth + 1)).map(|j| (k.to_string(), j))
                    })
                    .collect(),
            ),
        })
    }

    /// Converts a value into JSON like [`Value::to_json`], failing when its compact JSON text
    /// would be longer than `limit` bytes, or when it is nested more than [`MAX_NESTING`]
    /// levels deep. The size is counted while converting, which stops as soon as it is
    /// exceeded.
    pub(crate) fn to_json_within(
        &self,
        limit: usize,
    ) -> std::result::Result<Option<JsonValue>, TooLarge> {
        let mut budget = limit;
        self.to_json_spending(&mut budget, &mut Visits::unwatched(), 0)
    }

    /// [`Value::to_json_within`] within an evaluation, which `poll` stands for: the fields it
    /// leaves out count against its limits ([`Value::write_spending`]).
    pub(crate) fn to_json_polled(
        &self,
        limit: usize,
        poll: &dyn Poll,
    ) -> std::result::Result<Option<JsonValue>, TooLarge> {
        let mut budget = limit;
        self.to_json_spending(&mut budget, &mut Visits::new(poll), 0)
    }

    /// [`Value::to_json`] for a value nested in `depth` arrays and objects, spending the length
    /// of its compact JSON text from `budget`. Escaped characters count as one byte, and
    /// numbers about as many bytes as JavaScript prints. A value that appears several times (an
    /// object bound to a variable and nested in itself, say) counts each time, as it does in
    /// the text.
    pub(crate) fn to_json_spending(
        &self,
        budget: &mut usize,
        visits: &mut Visits<'_>,
        depth: usize,
    ) -> std::result::Result<Option<JsonValue>, TooLarge> {
        self.write_spending(&mut JsonBuilder, budget, visits, depth)
    }

    /// Writes a value with `builder` (ADR 0017), as [`Value::to_json_spending`] converts it,
    /// spending the length of its compact JSON text from `budget`. Each item and field counts
    /// as a visit, those left out too, which spend nothing from the budget: an object of a
    /// thousand functions held 2^16 times by an array wrote 2^16 bytes in 390 ms (0.38 #23), and
    /// an array held 2^16 times wrote 2^17 items with no visit (0.38 #31).
    pub(crate) fn write_spending<B: Builder>(
        &self,
        builder: &mut B,
        budget: &mut usize,
        visits: &mut Visits<'_>,
        depth: usize,
    ) -> std::result::Result<Option<B::Value>, TooLarge> {
        if let Some(json) = self.unread() {
            return write_json_within(json, builder, budget, visits, depth).map(Some);
        }
        if let Some(member) = self.member() {
            if let Some(built) = builder.input(member) {
                return Ok(Some(built));
            }
            if !visits.may_read_input() && !self.is_read_whole() {
                return Err(TooLarge::Limit(Error::new("U1004")));
            }
        }
        if matches!(self, Value::Array(_) | Value::Object(_)) {
            visits.enter(depth).map_err(TooLarge::Limit)?;
        }
        Ok(Some(match self {
            Value::Undefined | Value::Function(_) => return Ok(None),
            Value::Null => {
                charge(budget, 4)?;
                builder.null()
            }
            Value::Bool(b) => {
                charge(budget, if *b { 4 } else { 5 })?;
                builder.bool(*b)
            }
            Value::Number(n) => {
                charge(budget, number_len(*n))?;
                write_number(builder, *n)
            }
            Value::String(s) => {
                charge(budget, s.len() + 2)?;
                // Writing a string copies its text, or makes it for a joined one, a copy counted
                // before it, as a step counts those an evaluation reads: written after the last
                // step, four of 8 MiB went out within 200 steps (0.39 #41), as did a string
                // that was not joined (0.40 #29).
                visits.read(s.len()).map_err(TooLarge::Limit)?;
                builder.string(s)
            }
            Value::Array(a) => {
                let items = a.items();
                charge(budget, 1 + items.len().max(1))?;
                visits.add(items.len()).map_err(TooLarge::Limit)?;
                // Each item takes a byte at least: no more room than the budget pays for.
                let mut out = builder.array(items.len().min(*budget));
                for v in items.iter() {
                    let item = match v {
                        Value::Undefined | Value::Function(_) => {
                            charge(budget, 4)?;
                            builder.null()
                        }
                        v => match nest(depth + 1, || {
                            v.write_spending(builder, budget, visits, depth + 1)
                        })? {
                            Some(item) => item,
                            None => builder.null(),
                        },
                    };
                    builder.push(&mut out, item);
                }
                builder.end_array(out)
            }
            Value::Object(o) => {
                let o = o.borrow();
                charge(budget, if o.is_empty() { 2 } else { 1 })?;
                visits.add(o.len()).map_err(TooLarge::Limit)?;
                let mut out = builder.object(fields_within(o.len(), *budget));
                for (k, v) in o.iter() {
                    if let Some(value) = match v {
                        Value::Undefined | Value::Function(_) => None,
                        v => {
                            charge(budget, k.len() + 4)?;
                            visits.read(k.len()).map_err(TooLarge::Limit)?;
                            nest(depth + 1, || {
                                v.write_spending(builder, budget, visits, depth + 1)
                            })?
                        }
                    } {
                        builder.insert(&mut out, k, value);
                    }
                }
                builder.end_object(out)
            }
        }))
    }

    /// The JSON of a value shown in the detail of an error of the evaluation `poll` stands for;
    /// `None` when it is undefined, or does not fit: its text longer than [`DETAIL_LIMIT`] or
    /// the evaluation's `max_result_size`, more visits than [`DETAIL_LIMIT`] or the steps left,
    /// or a level of the input the evaluation has not read. An object holding a thousand
    /// functions 2^20 times over took 3 s under a timeout of 5 ms to write, and an error under
    /// a `max_result_size` of 64 carried 31 MB; a level whose source failed replaced the error
    /// with `U1004` (0.40 #28).
    pub(crate) fn to_json_detail(&self, poll: &dyn Poll) -> Option<JsonValue> {
        let detail = Detail {
            poll,
            steps: Cell::new(0),
        };
        let mut budget = poll.result_limit().min(DETAIL_LIMIT);
        self.to_json_spending(&mut budget, &mut Visits::new(&detail), 0)
            .unwrap_or(None)
    }

    /// Whether an array or object of a [`Source`] has had its level read whole; true for
    /// every other value.
    fn is_read_whole(&self) -> bool {
        match self {
            Value::Array(a) => a
                .lazy
                .as_ref()
                .is_none_or(|lazy| lazy.items.get().is_some()),
            Value::Object(o) => o.pending.is_none() || o.read.get() == Read::Whole,
            _ => true,
        }
    }
}

/// Input read one level at a time, for evaluations whose input is not a `serde_json::Value`
/// (see [`Expression::evaluate_source`](crate::Expression::evaluate_source) and ADR 0010).
///
/// A source stands for an array, an object, or the input itself. Each level is read once, on
/// the evaluation's first access to it, and only the levels the expression reaches are read.
/// A source that borrows nothing implements `Source<'a>` for every `'a`.
///
/// An evaluation with a timeout reads the clock after a read, or after up to 16 while they take
/// microseconds, so that a slow source stops it with `D1012` at the read that passes the timeout.
/// Nothing more is read then, nor after an error or a cancellation.
pub trait Source<'a> {
    /// Writes the values of this level to `sink`, in order: the items of an array, the fields
    /// of an object (each value after its key, given with [`Sink::key`]), or the input itself
    /// as the only value (nothing when it is undefined). Nested arrays and objects are written
    /// as new sources, read when the evaluation reaches them.
    ///
    /// An error stops the evaluation with `U1004`, whose message is the error's. The level is
    /// left empty, and the evaluation fails at its next step, before it calls a host function,
    /// or before it returns its result.
    fn read(&self, sink: &mut Sink<'_, 'a>) -> std::result::Result<(), String>;

    /// Writes the value of the field `key` of the object this source stands for, as the only
    /// value (nothing when the object has no such field), and returns `true`. A source that
    /// reads its object whole only returns `false`, writing nothing; that is the default.
    ///
    /// A path step calls it on an object not read whole yet. The object keeps an array or an
    /// object written this way, so that it is read once; when the object is needed whole, its
    /// level is read with [`Source::read`], and the arrays and objects read before keep their
    /// values. A scalar is not kept: the step reads it again. Implement it when one field costs
    /// less than the whole level, as a lookup in a hash map does. An error stops the
    /// evaluation as it does in [`Source::read`].
    ///
    /// It is never asked for a key holding U+FFFD: that key reads the level whole, since a
    /// source that writes a key it cannot hold in UTF-8 (a lone surrogate) as U+FFFD would not
    /// find it by the key it is given.
    fn read_field(&self, key: &str, sink: &mut Sink<'_, 'a>) -> std::result::Result<bool, String> {
        let _ = (key, sink);
        Ok(false)
    }

    /// The number of items of the array this source stands for, when the source can tell it
    /// without reading them: the number of values [`Source::read`] writes. `None`, the default,
    /// when it cannot.
    ///
    /// With [`Source::read_item`], it lets an index into the array (`items[0]`, `items[-1]`,
    /// `items[[0..2]]`) read the items it picks, not the whole level; `$count` reads it too.
    fn length(&self) -> Option<usize> {
        None
    }

    /// Writes the item at `index` of the array this source stands for, below its
    /// [`Source::length`], as the only value, and returns `true`. A source that reads its array
    /// whole only returns `false`, writing nothing; that is the default.
    ///
    /// The array keeps an array or an object written this way, as an object keeps its fields
    /// read with [`Source::read_field`]; past 16 of them, or when it is needed whole, its level
    /// is read with [`Source::read`], and the items read before keep their values. Implement
    /// it, with [`Source::length`], when one item costs less than the whole level. An error
    /// stops the evaluation as it does in [`Source::read`].
    fn read_item(
        &self,
        index: usize,
        sink: &mut Sink<'_, 'a>,
    ) -> std::result::Result<bool, String> {
        let _ = (index, sink);
        Ok(false)
    }
}

/// The sources of several arrays and objects, held together: each is a member, known by its
/// index. [`Sink::array`] and [`Sink::object`] allocate each source they are given, besides
/// the array or object itself; [`Sink::array_of`] and [`Sink::object_of`] share one value of
/// this trait instead, so that the arrays and objects of a level cost one allocation each.
///
/// A member is read as a [`Source`] is, by the method of the same name, given its index.
pub trait Sources<'a> {
    /// Writes the values of the member at `index` to `sink`, as [`Source::read`] does.
    fn read(&self, index: u32, sink: &mut Sink<'_, 'a>) -> std::result::Result<(), String>;

    /// Writes the value of the field `key` of the member at `index`, as [`Source::read_field`]
    /// does. A member read whole only returns `false`, writing nothing; that is the default.
    fn read_field(
        &self,
        index: u32,
        key: &str,
        sink: &mut Sink<'_, 'a>,
    ) -> std::result::Result<bool, String> {
        let _ = (index, key, sink);
        Ok(false)
    }

    /// The number of items of the member at `index`, as [`Source::length`] tells it.
    fn length(&self, index: u32) -> Option<usize> {
        let _ = index;
        None
    }

    /// Writes the item `item` of the member at `index`, as [`Source::read_item`] does. A member
    /// read whole only returns `false`, writing nothing; that is the default.
    fn read_item(
        &self,
        index: u32,
        item: usize,
        sink: &mut Sink<'_, 'a>,
    ) -> std::result::Result<bool, String> {
        let _ = (index, item, sink);
        Ok(false)
    }
}

/// Where a [`Source`] writes the values of a level.
pub struct Sink<'s, 'a> {
    level: Level<'s, 'a>,
    shared: &'s Rc<Shared>,
    key: Option<Rc<str>>,
}

enum Level<'s, 'a> {
    Items(&'s mut Vec<Value<'a>>),
    Fields(&'s mut Map<'a>),
    /// The value of one field or item, read alone: the first value written.
    Alone(&'s mut Value<'a>),
}

impl<'a> Sink<'_, 'a> {
    /// Tells how many more values the level holds, when the source knows: room is made for
    /// them at once. It is only a hint.
    pub fn reserve(&mut self, additional: usize) {
        const HINT: usize = 1 << 16;
        let left = additional;
        let additional = additional.min(HINT);
        match &mut self.level {
            Level::Items(items) if left > HINT => {
                // A long level is given room as it is read, no more than a million items or as
                // many as it has: a source may miscount, or stop at a limit (0.40 #53).
                if items.capacity() - items.len() < HINT {
                    items.reserve_exact(left.min(items.len().max(1 << 20)));
                }
            }
            Level::Items(items) => items.reserve(additional),
            Level::Fields(map) => {
                map.reserve(additional);
                self.shared.keys.borrow_mut().reserve(additional);
            }
            Level::Alone(_) => {}
        }
    }

    /// Fails once the evaluation has passed its timeout, or is cancelled: for a source that
    /// reads a long level in parts to look between them, and return the error. The evaluation
    /// then stops with `D1012` or `U1003`, as its next step would, not with `U1004`.
    pub fn check_limits(&self) -> std::result::Result<(), String> {
        let Some(stops) = self.shared.stops.get() else {
            return Ok(());
        };
        stops.reached().map(drop).map_err(|e| {
            let message = e.message();
            self.shared.stopped.borrow_mut().get_or_insert(e);
            message
        })
    }

    /// The time left until the evaluation passes its timeout, zero once it has: for a source whose
    /// read may take long, as one that waits for a database does, to stop by then, and return the
    /// error of [`Sink::check_limits`]. `None` without a timeout, and while the input itself is read,
    /// before the evaluation starts.
    ///
    /// For the WebAssembly package, whose JavaScript helpers stop by it.
    #[doc(hidden)]
    pub fn time_left(&self) -> Option<Duration> {
        let (started, timeout) = self.shared.stops.get()?.timeout?;
        Some(timeout.saturating_sub(started.elapsed()))
    }

    /// The key of the next value, in an object; ignored in an array or for the input. In an
    /// object, a value written without a key is left out, and a key written again replaces the
    /// earlier value, keeping its position.
    pub fn key(&mut self, key: &str) {
        if let Level::Fields(_) = self.level {
            self.key = Some(self.shared.keys.borrow_mut().get(key));
        }
    }

    /// Writes `null`.
    pub fn null(&mut self) {
        self.push(Value::Null);
    }

    /// Writes a boolean.
    pub fn bool(&mut self, value: bool) {
        self.push(Value::Bool(value));
    }

    /// Writes a number. JSON has no NaN or infinity: a source that follows JSON writes `null`
    /// for them, as `JSON.stringify` does.
    pub fn number(&mut self, value: f64) {
        self.push(Value::Number(value));
    }

    /// Writes a string.
    pub fn string(&mut self, value: &str) {
        crate::memory::grow_ahead();
        self.push(Value::string(value));
    }

    /// Writes the items of a JSON array, or the fields of a JSON object, given as text: an
    /// array's items in an array, an object's fields in an object. They are converted at once,
    /// with everything they hold, rather than one level at a time. When the text is not valid
    /// JSON, or nests deeper than 1,000 levels, nothing is written and the error is returned.
    ///
    /// Use it for a level that is cheaper to serialize than to write value by value.
    pub fn json_members(&mut self, text: &str) -> std::result::Result<(), String> {
        self.json_members_at(text, 1)
    }

    /// [`Sink::json_members`] for the level of an array or object nested `depth` levels deep in
    /// the input, the input itself at 1: the text fails when it holds an array or object
    /// nested more than 1,000 levels deep in the input, so that a source that stops there
    /// stops there for a level read whole too.
    pub fn json_members_at(&mut self, text: &str, depth: usize) -> std::result::Result<(), String> {
        let value: Value<'a> = crate::document::parse_value_at(
            text,
            &mut self.shared.keys.borrow_mut(),
            depth.saturating_sub(1),
        )
        .map_err(|e| e.to_string())?;
        match (value, &mut self.level) {
            (Value::Array(array), Level::Items(items)) => match Rc::try_unwrap(array) {
                Ok(mut array) => items.extend(std::mem::take(&mut array.items)),
                Err(array) => items.extend(array.items().iter().cloned()),
            },
            (Value::Object(object), Level::Fields(map)) => match Rc::try_unwrap(object) {
                Ok(object) => map.extend(object.map.take()),
                Err(object) => {
                    map.extend(object.borrow().iter().map(|(k, v)| (k.clone(), v.clone())))
                }
            },
            (_, Level::Items(_)) => return Err("expected a JSON array".into()),
            (_, Level::Fields(_)) => return Err("expected a JSON object".into()),
            (_, Level::Alone(_)) => return Err("a field or an item is written as one value".into()),
        }
        Ok(())
    }

    /// Writes an array, read from `source` when the evaluation reaches it.
    pub fn array(&mut self, source: impl Source<'a> + 'a) {
        let pending = self.pending(Rc::new(Only(source)));
        self.push(Value::lazy_array(pending, 0));
    }

    /// Writes an object, read from `source` when the evaluation reaches it.
    pub fn object(&mut self, source: impl Source<'a> + 'a) {
        let pending = self.pending(Rc::new(Only(source)));
        self.push(Value::lazy_object(pending, 0));
    }

    /// Writes an array, the member at `index` of `sources`, read when the evaluation reaches
    /// it.
    pub fn array_of<S: Sources<'a> + 'a>(&mut self, sources: &Rc<S>, index: u32) {
        let pending = self.pending(sources.clone());
        self.push(Value::lazy_array(pending, index));
    }

    /// Writes an object, the member at `index` of `sources`, read when the evaluation reaches
    /// it.
    pub fn object_of<S: Sources<'a> + 'a>(&mut self, sources: &Rc<S>, index: u32) {
        let pending = self.pending(sources.clone());
        self.push(Value::lazy_object(pending, index));
    }

    fn pending(&self, sources: Rc<dyn Sources<'a> + 'a>) -> Pending<'a> {
        crate::memory::grow_ahead();
        Pending {
            origin: Origin::Source(sources),
            shared: self.shared.clone(),
        }
    }

    fn push(&mut self, value: Value<'a>) {
        match &mut self.level {
            Level::Items(items) => items.push(value),
            Level::Fields(map) => {
                if let Some(key) = self.key.take() {
                    map.insert(key, value);
                }
            }
            Level::Alone(alone) => {
                if alone.is_undefined() {
                    **alone = value;
                }
            }
        }
    }
}

/// A copy of input JSON, nested in `depth` arrays and objects, with its numbers as
/// [`Value::to_json`] writes them: what converting it to a value and back gives, without
/// building the value.
fn copy_json(json: &JsonValue, depth: usize) -> JsonValue {
    if crate::stack::short_at(depth) {
        return JsonValue::Null;
    }
    match json {
        JsonValue::Number(n) => json_number(n.as_f64().unwrap_or(f64::NAN)),
        JsonValue::Array(items) => JsonValue::Array(
            items
                .iter()
                .map(|v| nest(depth + 1, || copy_json(v, depth + 1)))
                .collect(),
        ),
        JsonValue::Object(fields) => JsonValue::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), nest(depth + 1, || copy_json(v, depth + 1))))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Writes input JSON nested in `depth` arrays and objects with `builder`, as [`copy_json`] copies
/// it, spending the length of the text from `budget` and counting its items and fields as
/// [`Value::write_spending`] does.
fn write_json_within<B: Builder>(
    json: &JsonValue,
    builder: &mut B,
    budget: &mut usize,
    visits: &mut Visits<'_>,
    depth: usize,
) -> std::result::Result<B::Value, TooLarge> {
    if matches!(json, JsonValue::Array(_) | JsonValue::Object(_)) {
        visits.enter(depth).map_err(TooLarge::Limit)?;
    }
    Ok(match json {
        JsonValue::Null => {
            charge(budget, 4)?;
            builder.null()
        }
        JsonValue::Bool(b) => {
            charge(budget, if *b { 4 } else { 5 })?;
            builder.bool(*b)
        }
        JsonValue::Number(n) => {
            let n = n.as_f64().unwrap_or(f64::NAN);
            charge(budget, number_len(n))?;
            write_number(builder, n)
        }
        JsonValue::String(s) => {
            charge(budget, s.len() + 2)?;
            visits.read(s.len()).map_err(TooLarge::Limit)?;
            builder.string(s)
        }
        JsonValue::Array(items) => {
            charge(budget, 1 + items.len().max(1))?;
            visits.add(items.len()).map_err(TooLarge::Limit)?;
            let mut out = builder.array(items.len().min(*budget));
            for v in items {
                let item = nest(depth + 1, || {
                    write_json_within(v, builder, budget, visits, depth + 1)
                })?;
                builder.push(&mut out, item);
            }
            builder.end_array(out)
        }
        JsonValue::Object(fields) => {
            charge(budget, if fields.is_empty() { 2 } else { 1 })?;
            visits.add(fields.len()).map_err(TooLarge::Limit)?;
            let mut out = builder.object(fields_within(fields.len(), *budget));
            for (k, v) in fields {
                charge(budget, k.len() + 4)?;
                visits.read(k.len()).map_err(TooLarge::Limit)?;
                let v = nest(depth + 1, || {
                    write_json_within(v, builder, budget, visits, depth + 1)
                })?;
                builder.insert(&mut out, k, v);
            }
            builder.end_object(out)
        }
    })
}

/// The room to reserve for an object of `len` fields written within `budget`: no more fields
/// than the budget can pay for, at five bytes each at least (`"":1,`), so that a large object
/// over a small limit fails before it reserves what it would not fill.
#[inline]
fn fields_within(len: usize, budget: usize) -> usize {
    len.min(budget / 5)
}

/// Writes a number, or `null` for one that is not finite.
#[inline]
fn write_number<B: Builder>(builder: &mut B, n: f64) -> B::Value {
    if n.is_finite() {
        builder.number(n)
    } else {
        builder.null()
    }
}

/// Builds `serde_json` values: the result of [`Value::to_json_within`].
pub(crate) struct JsonBuilder;

/// An array [`JsonBuilder`] is writing. Its items, as deep as a result can be, are dropped
/// without recursion when the writing fails, as past the size limit (0.40 #32): `end_array`
/// takes them, so a finished array leaves none to drop.
pub(crate) struct JsonItems(Vec<JsonValue>);

impl Drop for JsonItems {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            std::mem::take(&mut self.0)
                .into_iter()
                .for_each(crate::drop_json);
        }
    }
}

/// An object [`JsonBuilder`] is writing, whose fields are dropped as [`JsonItems`]'s items are.
/// `end_object` takes the map itself: an empty one would make a hasher's keys, as
/// `serde_json`'s `preserve_order` map does.
pub(crate) struct JsonFields(Option<serde_json::Map<String, JsonValue>>);

impl Drop for JsonFields {
    fn drop(&mut self) {
        if let Some(fields) = self.0.take() {
            fields
                .into_iter()
                .for_each(|(_, value)| crate::drop_json(value));
        }
    }
}

impl Builder for JsonBuilder {
    type Value = JsonValue;
    type Array = JsonItems;
    type Object = JsonFields;

    fn null(&mut self) -> JsonValue {
        JsonValue::Null
    }

    fn bool(&mut self, value: bool) -> JsonValue {
        JsonValue::Bool(value)
    }

    #[inline]
    fn number(&mut self, value: f64) -> JsonValue {
        json_number(value)
    }

    fn string(&mut self, value: &str) -> JsonValue {
        JsonValue::String(value.to_owned())
    }

    fn array(&mut self, len: usize) -> JsonItems {
        JsonItems(Vec::with_capacity(len))
    }

    fn push(&mut self, array: &mut JsonItems, item: JsonValue) {
        array.0.push(item);
    }

    fn end_array(&mut self, mut array: JsonItems) -> JsonValue {
        JsonValue::Array(std::mem::take(&mut array.0))
    }

    fn object(&mut self, len: usize) -> JsonFields {
        JsonFields(Some(serde_json::Map::with_capacity(len)))
    }

    fn insert(&mut self, object: &mut JsonFields, key: &str, value: JsonValue) {
        if let Some(fields) = &mut object.0 {
            fields.insert(key.to_owned(), value);
        }
    }

    fn end_object(&mut self, mut object: JsonFields) -> JsonValue {
        JsonValue::Object(object.0.take().unwrap_or_default())
    }
}

/// A value of any evaluation behind a trait object, whatever the lifetime of its input. Public
/// types that show a value (`audit::ValueRef`, `HostCall`) hold one, so that they keep a single
/// lifetime (ADR 0010).
pub(crate) trait Inspect: std::fmt::Debug {
    fn to_json(&self) -> Option<JsonValue>;
    fn to_json_polled(
        &self,
        limit: usize,
        poll: &dyn Poll,
    ) -> std::result::Result<Option<JsonValue>, TooLarge>;
    fn capture(&self, limits: &CaptureLimits, room: &mut Room) -> Option<JsonValue>;
    fn as_bool(&self) -> Option<bool>;
    fn signature_symbol(&self) -> char;
}

impl Inspect for Value<'_> {
    fn to_json(&self) -> Option<JsonValue> {
        // Within the nesting limit: a tracer may keep the JSON, and a deeper one would
        // overflow the stack when dropped.
        Value::to_json_within(self, usize::MAX).unwrap_or(None)
    }

    fn to_json_polled(
        &self,
        limit: usize,
        poll: &dyn Poll,
    ) -> std::result::Result<Option<JsonValue>, TooLarge> {
        Value::to_json_polled(self, limit, poll)
    }

    fn capture(&self, limits: &CaptureLimits, room: &mut Room) -> Option<JsonValue> {
        // The capture grows the stack every 16 levels from the 16th; the first ones need the
        // red zone too, which a tracer called near the end of a small thread lacks (0.39 #39).
        nest(0, || {
            room.of_one(|room| crate::audit::capture(self, limits, room, 0))
        })
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn signature_symbol(&self) -> char {
        Value::signature_symbol(self)
    }
}

/// The result of an evaluation as a tracer's `end` sees it: its JSON is written within the
/// size limit of the result, which the evaluation wrote it in already, where it was written
/// with no limit, again (0.38 #31).
#[derive(Debug)]
pub(crate) struct Finished<'v, 'a> {
    pub(crate) value: &'v Value<'a>,
    pub(crate) limit: usize,
}

impl Inspect for Finished<'_, '_> {
    fn to_json(&self) -> Option<JsonValue> {
        self.value.to_json_within(self.limit).unwrap_or(None)
    }

    fn to_json_polled(
        &self,
        limit: usize,
        poll: &dyn Poll,
    ) -> std::result::Result<Option<JsonValue>, TooLarge> {
        self.value.to_json_polled(limit.min(self.limit), poll)
    }

    fn capture(&self, limits: &CaptureLimits, room: &mut Room) -> Option<JsonValue> {
        Inspect::capture(self.value, limits, room)
    }

    fn as_bool(&self) -> Option<bool> {
        Inspect::as_bool(self.value)
    }

    fn signature_symbol(&self) -> char {
        self.value.signature_symbol()
    }
}

/// Takes `bytes` from `budget`, failing when there are not enough left.
fn charge(budget: &mut usize, bytes: usize) -> std::result::Result<(), TooLarge> {
    *budget = budget.checked_sub(bytes).ok_or(TooLarge::Size)?;
    Ok(())
}

/// The deepest arrays and objects may nest in a value that is converted to JSON, compared or
/// serialized. jsonata-js is limited by the JavaScript stack; jlens fails cleanly instead, and
/// the JSON it returns can then be dropped or serialized by recursive code (`serde_json`).
pub(crate) const MAX_NESTING: usize = 1_000;

/// Runs the step of a recursive walk over values that enters level `depth`, growing the stack
/// natively every 16 levels: the red zone of [`crate::stack::grow`] covers the frames between,
/// and checking at each value would slow the walks down. On WebAssembly, whose stack cannot grow,
/// it only runs the step: a walk that may fail stops by [`Visits::enter`].
#[inline]
pub(crate) fn nest<R>(depth: usize, step: impl FnOnce() -> R) -> R {
    if depth.is_multiple_of(16) {
        crate::stack::grow_natively(step)
    } else {
        step()
    }
}

/// The bytes of the allocation of an `Rc` of `bytes`: the counts first.
pub(crate) const fn held_by_rc(bytes: usize) -> usize {
    (2 * size_of::<usize>() + bytes).next_multiple_of(size_of::<usize>())
}

/// The bytes an array holds besides its items, as [`Value::memory_size`] counts them.
pub(crate) const ARRAY_HELD: usize = held_by_rc(size_of::<Array<'static>>());

/// The bytes an object holds besides its fields, as [`Value::memory_size`] counts them.
pub(crate) const OBJECT_HELD: usize = held_by_rc(size_of::<Object<'static>>());

impl Value<'_> {
    /// The bytes the value holds on the heap, as [`crate::Document::memory_size`] counts them: without
    /// what is nested past where the stack is short, on WebAssembly, as [`Value::to_json`].
    pub(crate) fn memory_size(&self) -> usize {
        let mut held = 0.0;
        self.hold(1.0, 0, &mut held);
        held.round() as usize
    }

    /// Adds to `held` the bytes the value holds on the heap, times `share`: the part of the
    /// allocations that hold it which counts as the walk's. An allocation behind an `Rc` counts
    /// for each of its holders a share, so that the shares of all its holders add up to it.
    fn hold(&self, share: f64, depth: usize, held: &mut f64) {
        fn rc(bytes: usize) -> f64 {
            held_by_rc(bytes) as f64
        }
        fn of<T: ?Sized>(share: f64, rc: &Rc<T>) -> f64 {
            share / Rc::strong_count(rc) as f64
        }
        if crate::stack::short_at(depth) {
            return;
        }
        let items = |items: &[Value<'_>], share: f64, held: &mut f64| {
            for item in items {
                nest(depth + 1, || item.hold(share, depth + 1, held));
            }
        };
        match self {
            Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_) => {}
            Value::String(Text::Flat(text)) => *held += of(share, text) * rc(text.len()),
            // Its text, once read, or its parts: as long as the text either way.
            Value::String(text @ Text::Joined(joined)) => {
                let bytes = rc(size_of::<crate::text::Joined>()) + text.len() as f64;
                *held += of(share, joined) * bytes;
            }
            Value::Array(array) => {
                let share = of(share, array);
                let vec =
                    |items: &Vec<Value<'_>>| (items.capacity() * size_of::<Value<'_>>()) as f64;
                *held += share * (rc(size_of::<Array<'_>>()) + vec(&array.items));
                items(&array.items, share, held);
                if let Some(lazy) = &array.lazy {
                    *held += share * size_of::<LazyItems<'_>>() as f64;
                    if let Some(read) = lazy.items.get() {
                        *held += share * vec(read);
                        items(read, share, held);
                    }
                }
            }
            Value::Object(object) => {
                let share = of(share, object);
                let map = object.map.borrow();
                *held += share * (rc(size_of::<Object<'_>>()) + map.allocated() as f64);
                for (key, value) in map.iter() {
                    *held += of(share, key) * rc(key.len());
                    nest(depth + 1, || value.hold(share, depth + 1, held));
                }
            }
            Value::Function(function) => {
                *held += of(share, function) * rc(size_of::<Function<'_>>())
            }
        }
    }
}

/// The error of a value nested more than [`MAX_NESTING`] levels deep.
pub(crate) fn too_deep() -> Error {
    Error::new("U1001").with(
        "message",
        format!("A value is nested more than {MAX_NESTING} levels deep"),
    )
}

/// Hashes of values: what [`Value::deep_eq_within`] finds equal hashes the same, so `0` and `-0`
/// are one number and the fields of an object count in any order. Values with one hash may still
/// differ.
///
/// A value can hold one array many times, at each of many levels, which
/// [`Value::deep_eq_within`] passes over by comparing pointers, and a walk would take once per
/// path. So past a budget that follows
/// the number of items hashed, the hashes of arrays and objects are remembered by address.
///
/// The items and fields walked are visits, counted as the walk reaches them, so that a walk
/// within the budget stops at the evaluation's limits too (0.39 #15).
pub(crate) struct DeepHasher {
    state: foldhash::fast::RandomState,
    /// What the walk may still visit before it starts remembering.
    budget: usize,
    /// The hash and the levels of each array or object, by address, once the budget has run out.
    known: HashMap<usize, (u64, usize), foldhash::fast::RandomState>,
    /// The error that stopped the walk, a limit reached while counting its visits.
    stopped: Option<Error>,
}

/// A value's hash, and how many levels of arrays and objects it holds.
type Hashed = Option<(u64, usize)>;

impl DeepHasher {
    /// What each item may visit before the walk starts remembering: far more than most items
    /// hold, and the time it takes is linear in the items.
    const BUDGET_PER_ITEM: usize = 64;

    /// A hasher for `items` values. The values must not change while it hashes them, and must
    /// stay alive with it, as it knows them by address.
    pub(crate) fn new(items: usize) -> DeepHasher {
        DeepHasher {
            state: foldhash::fast::RandomState::default(),
            budget: items.saturating_mul(Self::BUDGET_PER_ITEM),
            known: HashMap::default(),
            stopped: None,
        }
    }

    /// The hash of `value`, or `None` when it holds what comparing it may fail on or not, by what
    /// it is compared with: an array or object at [`MAX_NESTING`] levels or deeper, or a level of
    /// a source that cannot be read, which stays unread. The items of arrays and fields of
    /// objects walked count in `visits`, whose limits stop the walk with their error.
    pub(crate) fn hash(
        &mut self,
        value: &Value<'_>,
        visits: &mut Visits<'_>,
    ) -> Result<Option<u64>> {
        match self.value(value, 0, visits) {
            Some((hash, _)) => Ok(Some(hash)),
            None => self.stopped.take().map_or(Ok(None), Err),
        }
    }

    fn value(&mut self, value: &Value<'_>, depth: usize, visits: &mut Visits<'_>) -> Hashed {
        match value {
            Value::Array(a) => {
                self.enter(depth, visits)?;
                let address = Rc::as_ptr(a).cast::<()>().addr();
                self.nested(address, depth, |this| {
                    this.array(a.try_items()?, depth, visits)
                })
            }
            Value::Object(o) => {
                self.enter(depth, visits)?;
                let address = Rc::as_ptr(o).cast::<()>().addr();
                self.nested(address, depth, |this| {
                    this.object(&*o.try_borrow()?, depth, visits)
                })
            }
            _ => {
                // A string's bytes are read, at a visit each few (0.39 #41).
                if let Value::String(s) = value {
                    self.walk(s.len() / BYTES_PER_VISIT, visits)?;
                }
                let mut hasher = self.state.build_hasher();
                write_scalar(&mut hasher, value, usize::MAX);
                Some((hasher.finish(), 0))
            }
        }
    }

    /// `None` for an array or object at `depth` that has no hash, being too deep, or that the walk may
    /// not enter ([`Visits::enter`]), keeping the error.
    fn enter(&mut self, depth: usize, visits: &mut Visits<'_>) -> Option<()> {
        if depth >= MAX_NESTING {
            return None;
        }
        visits.enter(depth).map_err(|e| self.stopped = Some(e)).ok()
    }

    /// The hash that `walk` gives the array or object at `address`, remembered past the budget.
    fn nested(
        &mut self,
        address: usize,
        depth: usize,
        walk: impl FnOnce(&mut DeepHasher) -> Hashed,
    ) -> Hashed {
        if self.budget == 0
            && let Some(&(hash, levels)) = self.known.get(&address)
        {
            return (depth + levels <= MAX_NESTING).then_some((hash, levels));
        }
        let hashed = walk(self)?;
        if self.budget == 0 {
            self.known.insert(address, hashed);
        }
        Some(hashed)
    }

    /// Counts `walked` items or fields as visits, keeping the error of a limit they reach.
    #[inline]
    fn walk(&mut self, walked: usize, visits: &mut Visits<'_>) -> Option<()> {
        match visits.add(walked) {
            Ok(()) => Some(()),
            Err(e) => {
                self.stopped = Some(e);
                None
            }
        }
    }

    fn array(&mut self, items: &[Value<'_>], depth: usize, visits: &mut Visits<'_>) -> Hashed {
        self.budget = self.budget.saturating_sub(items.len() + 1);
        self.walk(items.len(), visits)?;
        let mut hasher = self.state.build_hasher();
        hasher.write_u8(7);
        hasher.write_usize(items.len());
        let mut levels = 0;
        for item in items {
            let (hash, below) = nest(depth + 1, || self.value(item, depth + 1, visits))?;
            hasher.write_u64(hash);
            levels = levels.max(below);
        }
        Some((hasher.finish(), levels + 1))
    }

    fn object(&mut self, map: &Map<'_>, depth: usize, visits: &mut Visits<'_>) -> Hashed {
        self.budget = self.budget.saturating_sub(map.len() + 1);
        self.walk(map.len(), visits)?;
        // Fields are added up, which leaves out their order.
        let mut fields = 0u64;
        let mut levels = 0;
        for (key, value) in map {
            // A key's bytes are read too (0.40 #29).
            self.walk(key.len() / BYTES_PER_VISIT, visits)?;
            let (hash, below) = nest(depth + 1, || self.value(value, depth + 1, visits))?;
            let mut hasher = self.state.build_hasher();
            hasher.write(key.as_bytes());
            hasher.write_u64(hash);
            fields = fields.wrapping_add(hasher.finish());
            levels = levels.max(below);
        }
        let mut hasher = self.state.build_hasher();
        hasher.write_u8(8);
        hasher.write_usize(map.len());
        hasher.write_u64(fields);
        Some((hasher.finish(), levels + 1))
    }
}

/// Hashes a value that is not an array or an object, so that what [`Value::strict_eq`] finds equal
/// hashes the same: of a string, its first `string` bytes, and its length if it is longer.
#[inline(always)]
pub(crate) fn write_scalar(hasher: &mut impl Hasher, value: &Value<'_>, string: usize) {
    match value {
        Value::Undefined => hasher.write_u8(0),
        Value::Null => hasher.write_u8(1),
        Value::Bool(b) => hasher.write_u8(2 + u8::from(*b)),
        Value::Number(n) => {
            hasher.write_u8(4);
            hasher.write_u64(if *n == 0.0 { 0 } else { n.to_bits() });
        }
        Value::String(s) => {
            let s: &str = s;
            hasher.write_u8(5);
            if s.len() > string {
                hasher.write_usize(s.len());
            }
            hasher.write(&s.as_bytes()[..s.len().min(string)]);
        }
        Value::Function(f) => {
            hasher.write_u8(6);
            hasher.write_usize(Rc::as_ptr(f).cast::<()>().addr());
        }
        Value::Array(_) | Value::Object(_) => {}
    }
}

/// A value whose JSON text would exceed a size limit, or the nesting limit, or whose
/// conversion met a limit of the evaluation (the timeout, the steps, the cancellation token).
#[derive(Debug)]
pub(crate) enum TooLarge {
    Size,
    Limit(Error),
}

impl TooLarge {
    /// The `U1001` error, whose message is `size` for a value too large.
    pub(crate) fn error(self, size: impl FnOnce() -> String) -> Error {
        match self {
            TooLarge::Size => Error::new("U1001").with("message", size()),
            TooLarge::Limit(e) => e,
        }
    }
}

/// The length of a number in JSON text: its digits for an integer, about as many as
/// JavaScript prints otherwise, and 4 for `null` (a number that is not finite).
fn number_len(n: f64) -> usize {
    if !n.is_finite() {
        4
    } else if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        let mut len = usize::from(n < 0.0) + 1;
        let mut rest = (n as i64).unsigned_abs() / 10;
        while rest > 0 {
            len += 1;
            rest /= 10;
        }
        len
    } else {
        ryu_js::Buffer::new().format(n).len()
    }
}

/// A computed number, or D1001 when it overflowed to infinity, which JSON cannot hold.
pub(crate) fn finite<'a>(n: f64) -> Result<Value<'a>> {
    if n.is_infinite() {
        Err(Error::new("D1001").with("value", json_number(n)))
    } else {
        Ok(Value::Number(n))
    }
}

/// A number as JSON: integral values become JSON integers, non-finite ones `null`.
pub(crate) fn json_number(n: f64) -> JsonValue {
    if n.fract() == 0.0 && n.abs() < 9.007_199_254_740_992e15 {
        JsonValue::from(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(JsonValue::Null, JsonValue::Number)
    }
}

/// `StrWhiteSpaceChar` of ECMAScript: `WhiteSpace` and `LineTerminator`. Unlike
/// `char::is_whitespace`, it holds U+FEFF and not U+0085. `Number`, `parseInt` and the regex
/// class `\s` skip these.
pub(crate) fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Formats a number exactly like JavaScript's `Number.prototype.toString`.
pub(crate) fn js_number(n: f64) -> String {
    if n == 0.0 {
        return "0".into();
    }
    ryu_js::Buffer::new().format(n).to_owned()
}

/// `Number(n.toPrecision(15))` for non-integers, as `$string` does before printing a number.
pub(crate) fn round15(n: f64) -> f64 {
    if n.fract() == 0.0 || !n.is_finite() {
        return n;
    }
    format!("{n:.14e}").parse().unwrap_or(n)
}

/// Compares strings like JavaScript's `<`, by UTF-16 code units.
///
/// The bytes both start with are skipped, a block at a time, and the first characters that
/// differ decide. Unit by unit, two strings of 4 MiB that differ at the end took 5 ms to compare,
/// and take 0.16 ms on the Ryzen; two short codes 7.3 ns, and 5.0 (0.39 #41).
pub(crate) fn js_string_cmp(a: &str, b: &str) -> Ordering {
    let (x, y) = (a.as_bytes(), b.as_bytes());
    let shorter = x.len().min(y.len());
    let mut same = 0;
    while same + 64 <= shorter && x[same..same + 64] == y[same..same + 64] {
        same += 64;
    }
    while same < shorter && x[same] == y[same] {
        same += 1;
    }
    if same == shorter {
        return x.len().cmp(&y.len());
    }
    if x[same] < 0x80 && y[same] < 0x80 {
        return x[same].cmp(&y[same]);
    }
    // Back to the start of the characters that differ: both strings are the same text before.
    while !a.is_char_boundary(same) {
        same -= 1;
    }
    let first = |s: &str| s[same..].chars().next().map_or(0, utf16_order);
    first(a).cmp(&first(b))
}

/// A character's place in the order of its first UTF-16 code unit: those from U+E000 to U+FFFF
/// come after the characters past U+FFFF, whose first unit is a surrogate from U+D800.
#[inline]
fn utf16_order(c: char) -> u32 {
    match c as u32 {
        c @ ..0xD800 => c,
        c @ 0x1_0000.. => c - 0x1_0000 + 0xD800,
        c => c + 0x10_0000,
    }
}

/// Writes `s` as a JSON string literal with `JSON.stringify` escaping. What needs no escape is copied
/// a run at a time, never a character at a time.
pub(crate) fn write_json_string(out: &mut String, s: &str) {
    out.push('"');
    let mut copied = 0;
    for (i, b) in s.bytes().enumerate() {
        if b >= 0x20 && b != b'"' && b != b'\\' {
            continue;
        }
        if copied < i {
            out.push_str(&s[copied..i]);
        }
        copied = i + 1;
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x8 => out.push_str("\\b"),
            0xc => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            _ => {
                // Not through `write!`, which made a text of U+0000s ten times slower.
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.push_str("\\u00");
                out.push(HEX[usize::from(b >> 4)] as char);
                out.push(HEX[usize::from(b & 0xf)] as char);
            }
        }
    }
    out.push_str(&s[copied..]);
    out.push('"');
}

/// `JSON.stringify` with the replacer jsonata-js uses in `$string`: numbers are rounded to 15
/// significant digits, infinite numbers raise D1001, functions become `""`.
pub(crate) fn stringify<'a>(
    value: &Value<'a>,
    pretty: bool,
    limit: usize,
    visits: &mut Visits<'_>,
) -> Result<String> {
    let mut out = String::new();
    let value = match value {
        Value::Array(a) if a.has(OUTER_WRAPPER) && !a.items().is_empty() => &a.items()[0],
        v => v,
    };
    write_json(&mut out, value, pretty, 0, limit, visits)?;
    Ok(out)
}

/// The error of a string that would exceed the size limit of `limit` bytes.
pub(crate) fn string_too_long(limit: usize) -> Error {
    Error::new("U1001").with(
        "message",
        format!("A string would exceed the size limit of {limit} bytes"),
    )
}

/// Writes the JSON text of a value, failing as soon as the text is longer than `limit` bytes:
/// a value that appears many times could otherwise make a text far too long to hold. Each item
/// and field is a visit.
fn write_json<'a>(
    out: &mut String,
    value: &Value<'a>,
    pretty: bool,
    depth: usize,
    limit: usize,
    visits: &mut Visits<'_>,
) -> Result<()> {
    // What is written is checked before it is: a string's escapes take up to six times its
    // bytes, besides its quotes, and an indent two bytes a level (0.38 #31).
    let room = |out: &String, len: usize| {
        if out.len().saturating_add(len) > limit {
            return Err(string_too_long(limit));
        }
        Ok(())
    };
    let newline = |out: &mut String, depth: usize| -> Result<()> {
        if pretty {
            room(out, 1 + 2 * depth)?;
            out.push('\n');
            for _ in 0..depth {
                out.push_str("  ");
            }
        }
        Ok(())
    };
    // A string's bytes are visits, counted before it is written (0.40 #29).
    let string = |out: &mut String, s: &str, visits: &mut Visits<'_>| -> Result<()> {
        visits.read(s.len())?;
        let most = s.len().saturating_mul(6).saturating_add(2);
        if out.len().saturating_add(most) > limit {
            room(out, json_string_len(s))?;
        }
        write_json_string(out, s);
        Ok(())
    };
    if matches!(value, Value::Array(_) | Value::Object(_)) {
        visits.enter(depth)?;
    }
    match value {
        Value::Undefined | Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if !value.is_numeric()? {
                out.push_str("null"); // NaN
            } else {
                out.push_str(&js_number(round15(*n)));
            }
        }
        Value::String(s) => string(out, s, visits)?,
        Value::Function(_) => out.push_str("\"\""),
        Value::Array(a) if a.items().is_empty() => out.push_str("[]"),
        Value::Array(a) => {
            out.push('[');
            for (i, item) in a.items().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1)?;
                visits.visit()?;
                nest(depth + 1, || {
                    write_json(out, item, pretty, depth + 1, limit, visits)
                })?;
            }
            newline(out, depth)?;
            out.push(']');
        }
        Value::Object(o) => {
            let o = o.borrow();
            let mut first = true;
            out.push('{');
            for (k, v) in o.iter() {
                if v.is_undefined() {
                    continue;
                }
                if !first {
                    out.push(',');
                }
                first = false;
                newline(out, depth + 1)?;
                string(out, k, visits)?;
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                visits.visit()?;
                nest(depth + 1, || {
                    write_json(out, v, pretty, depth + 1, limit, visits)
                })?;
            }
            if !first {
                newline(out, depth)?;
            }
            out.push('}');
        }
    }
    if out.len() > limit {
        return Err(string_too_long(limit));
    }
    Ok(())
}

/// The value that parsing the text of [`stringify()`] gives, made without the text: a deep copy
/// in which numbers are rounded to 15 significant digits, functions are `""`, and undefined is
/// `null` in an array and left out of an object. Strings and keys are shared with `value`. It
/// fails as `stringify` does, the text it would write counted and checked against `limit` where
/// `stringify` checks its text, so that a value too large or too deep fails with the same error.
pub(crate) fn deep_copy<'a>(
    value: &Value<'a>,
    limit: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    let value = match value {
        Value::Array(a) if a.has(OUTER_WRAPPER) && !a.items().is_empty() => &a.items()[0],
        v => v,
    };
    let mut copy = Copier {
        len: 0,
        limit,
        keys: Keys::default(),
        visits,
    };
    copy.value(value, 0)
}

/// The state of a [`deep_copy`]: the length of the text `stringify` would have written so far,
/// the keys of the input JSON copied, shared as in a document, and its visits, each item and
/// field one.
struct Copier<'v, 'p> {
    len: usize,
    limit: usize,
    keys: Keys,
    visits: &'v mut Visits<'p>,
}

impl Copier<'_, '_> {
    /// The room to reserve for `len` items or fields: no more than the text left before the
    /// limit can hold, at least two bytes each, so that a large array or object of a value too
    /// long reserves no more than the limit allows (0.38 #5), and no more than the steps left
    /// can visit (0.39 #42).
    #[inline]
    fn room(&self, len: usize) -> usize {
        self.visits
            .room(len)
            .min(self.limit.saturating_sub(self.len) / 2 + 1)
    }

    /// Adds `bytes` of text, which `stringify` checks only after a whole value.
    #[inline]
    fn add(&mut self, bytes: usize) {
        self.len = self.len.saturating_add(bytes);
    }

    /// Fails when the text so far is longer than the limit, as `stringify` checks it.
    #[inline]
    fn check(&self) -> Result<()> {
        if self.len > self.limit {
            return Err(string_too_long(self.limit));
        }
        Ok(())
    }

    /// Copies a value nested in `depth` arrays and objects, as [`write_json`] writes it.
    fn value<'a>(&mut self, value: &Value<'a>, depth: usize) -> Result<Value<'a>> {
        if let Some(json) = value.unread() {
            return self.json(json, depth);
        }
        if matches!(value, Value::Array(_) | Value::Object(_)) {
            self.visits.enter(depth)?;
        }
        let copy = match value {
            Value::Undefined | Value::Null => {
                self.add(4);
                Value::Null
            }
            Value::Bool(b) => {
                self.add(if *b { 4 } else { 5 });
                Value::Bool(*b)
            }
            Value::Number(n) => self.number(*n)?,
            Value::String(s) => {
                self.visits.read(s.len())?;
                self.add(json_string_len(s));
                Value::String(s.clone())
            }
            Value::Function(_) => {
                self.add(2);
                Value::string("")
            }
            Value::Array(a) => {
                let items = a.items();
                if items.is_empty() {
                    self.add(2);
                    self.check()?;
                    return Ok(Value::array(Vec::new(), 0));
                }
                let mut out = Vec::with_capacity(self.room(items.len()));
                for item in items.iter() {
                    // The `[` before the first item, a `,` before each other.
                    self.add(1);
                    self.visits.visit()?;
                    out.push(nest(depth + 1, || self.value(item, depth + 1))?);
                }
                self.add(1);
                Value::array(out, 0)
            }
            Value::Object(o) => {
                let o = o.borrow();
                let mut out = Map::with_capacity(self.room(o.len()));
                for (k, v) in o.iter() {
                    if v.is_undefined() {
                        continue;
                    }
                    self.key(k)?;
                    self.visits.visit()?;
                    out.insert(k.clone(), nest(depth + 1, || self.value(v, depth + 1))?);
                }
                self.add(if out.is_empty() { 2 } else { 1 });
                Value::object(out)
            }
        };
        self.check()?;
        Ok(copy)
    }

    /// Adds the `{` or `,` before a field and its key, which `stringify` checks before it
    /// writes it, so that a key too long fails before its value does, then the `:`.
    fn key(&mut self, key: &str) -> Result<()> {
        self.visits.read(key.len())?;
        self.add(json_string_len(key) + 1);
        self.check()?;
        self.add(1);
        Ok(())
    }

    /// A number as its text in `stringify` parses back: rounded, and `0` for `-0`.
    fn number<'a>(&mut self, n: f64) -> Result<Value<'a>> {
        if !Value::Number(n).is_numeric()? {
            self.add(4);
            return Ok(Value::Null);
        }
        let n = round15(n);
        self.add(number_len(n));
        Ok(Value::Number(if n == 0.0 { 0.0 } else { n }))
    }

    /// Copies input JSON not read yet, as [`Copier::value`] copies the values read from it.
    fn json<'a>(&mut self, json: &JsonValue, depth: usize) -> Result<Value<'a>> {
        if matches!(json, JsonValue::Array(_) | JsonValue::Object(_)) {
            self.visits.enter(depth)?;
        }
        let copy = match json {
            JsonValue::Null => {
                self.add(4);
                Value::Null
            }
            JsonValue::Bool(b) => {
                self.add(if *b { 4 } else { 5 });
                Value::Bool(*b)
            }
            JsonValue::Number(n) => self.number(n.as_f64().unwrap_or(f64::NAN))?,
            JsonValue::String(s) => {
                self.visits.read(s.len())?;
                self.add(json_string_len(s));
                Value::string(s.as_str())
            }
            JsonValue::Array(items) => {
                if items.is_empty() {
                    self.add(2);
                    self.check()?;
                    return Ok(Value::array(Vec::new(), 0));
                }
                let mut out = Vec::with_capacity(self.room(items.len()));
                for item in items {
                    self.add(1);
                    self.visits.visit()?;
                    out.push(nest(depth + 1, || self.json(item, depth + 1))?);
                }
                self.add(1);
                Value::array(out, 0)
            }
            JsonValue::Object(fields) => {
                let mut out = Map::with_capacity(self.room(fields.len()));
                self.keys.reserve(self.room(fields.len()));
                for (k, v) in fields {
                    self.key(k)?;
                    self.visits.visit()?;
                    let v = nest(depth + 1, || self.json(v, depth + 1))?;
                    out.insert(self.keys.get(k), v);
                }
                self.add(if out.is_empty() { 2 } else { 1 });
                Value::object(out)
            }
        };
        self.check()?;
        Ok(copy)
    }
}

/// The length of `s` written by [`write_json_string`], quotes included.
fn json_string_len(s: &str) -> usize {
    let escapes: usize = s
        .bytes()
        .map(|b| match b {
            b'"' | b'\\' | 0x8 | 0xc | b'\n' | b'\r' | b'\t' => 1,
            b if b < 0x20 => 5,
            _ => 0,
        })
        .sum();
    s.len() + escapes + 2
}

impl std::fmt::Debug for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Undefined => f.write_str("undefined"),
            Value::Function(_) => f.write_str("<function>"),
            other => match stringify(
                other,
                false,
                crate::eval::DEFAULT_MAX_STRING_LENGTH,
                &mut Visits::unwatched(),
            ) {
                Ok(s) => f.write_str(&s),
                Err(_) => f.write_str("<invalid>"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each control character as `JSON.stringify` writes it, as long as `json_string_len` says.
    #[test]
    fn control_characters_are_escaped_as_json_stringify_does() {
        let text: String = (0u8..0x20)
            .map(char::from)
            .chain(['"', '\\', 'é'])
            .collect();
        let mut out = String::new();
        write_json_string(&mut out, &text);
        let expected = concat!(
            r#""\u0000\u0001\u0002\u0003\u0004\u0005\u0006\u0007\b\t\n\u000b\f\r\u000e\u000f"#,
            r#"\u0010\u0011\u0012\u0013\u0014\u0015\u0016\u0017\u0018\u0019\u001a\u001b\u001c"#,
            r#"\u001d\u001e\u001f\"\\é""#,
        );
        assert_eq!(out, expected);
        assert_eq!(json_string_len(&text), out.len());
    }

    /// What [`Function::take_held`] must move to the list, for each variant, when the function
    /// holds it alone: what can hold another function, which a drop by recursion would follow
    /// through a chain of them (0.39 #39, where a partial's target was left to it). A variant
    /// added to `Function` fails to compile here until it says what it holds.
    fn held(f: &Function<'_>) -> usize {
        match f {
            // Its input and its frame.
            Function::Lambda(_) => 2,
            // Its target and the arguments supplied.
            Function::Partial { args, .. } => 1 + args.iter().flatten().count(),
            // Its frame.
            Function::Transform { .. } => 1,
            // Nothing that can hold a function.
            Function::Native(_)
            | Function::Host(_)
            | Function::Regex(_)
            | Function::RegexNext { .. } => 0,
        }
    }

    #[test]
    fn each_function_releases_what_it_holds() {
        use crate::ast::NodeKind;
        use crate::eval::Frame;

        let ast = crate::parse("[function($x) { $x }, |$|{}|]").unwrap();
        let (lambda, transform) = match &ast.root.kind {
            NodeKind::Array { items, .. } => match (&items[0].kind, &items[1].kind) {
                (NodeKind::Lambda(l), NodeKind::Transform(t)) => (l.clone(), t.clone()),
                kinds => panic!("{kinds:?}"),
            },
            kind => panic!("{kind:?}"),
        };
        let owned = || Value::from_json(&serde_json::json!([1]));
        let transform = || Function::Transform {
            def: transform.clone(),
            env: Frame::new(None),
            span: Span::default(),
            position: 0,
        };
        let functions = [
            Function::Lambda(Lambda {
                def: lambda,
                input: owned(),
                env: Frame::new(None),
            }),
            Function::Partial {
                target: Rc::new(transform()),
                args: vec![Some(owned()), None, Some(Value::Number(1.0))],
            },
            transform(),
        ];
        for mut f in functions {
            // The number of a partial is no holder, and is dropped where it is.
            let expected = match &f {
                Function::Partial { .. } => held(&f) - 1,
                _ => held(&f),
            };
            let mut pending = Vec::new();
            f.take_held(&mut pending);
            assert_eq!(pending.len(), expected, "arity {}", f.arity());
            // What it held is the list's alone once the function is gone.
            drop(f);
            assert!(pending.iter().all(Held::owned));
        }
    }

    fn stringify<'a>(value: &Value<'a>, pretty: bool, limit: usize) -> Result<String> {
        super::stringify(value, pretty, limit, &mut Visits::unwatched())
    }

    fn deep_copy<'a>(value: &Value<'a>, limit: usize) -> Result<Value<'a>> {
        super::deep_copy(value, limit, &mut Visits::unwatched())
    }

    #[test]
    fn numbers_print_like_javascript() {
        assert_eq!(js_number(1.0), "1");
        assert_eq!(js_number(-0.0), "0");
        assert_eq!(js_number(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(js_number(round15(0.1 + 0.2)), "0.3");
        assert_eq!(js_number(1e21), "1e+21");
        assert_eq!(js_number(123456789012.5), "123456789012.5");
    }

    #[test]
    fn json_size_is_the_length_of_the_compact_text() {
        let v = Value::from_json(&serde_json::json!({
            "a": [1, -25, 2.5, null, true, false, 1e21],
            "bc": "xyz",
            "d": {},
            "e": [],
            "f": [{}]
        }));
        let len = stringify(&v, false, usize::MAX).unwrap().len();
        assert_eq!(v.to_json_within(len).unwrap(), v.to_json());
        assert!(v.to_json_within(len - 1).is_err());
    }

    #[test]
    fn objects_reserve_the_room_their_budget_allows() {
        /// Keeps the largest room asked for an object.
        struct Room(usize);
        impl Builder for Room {
            type Value = ();
            type Array = ();
            type Object = ();
            fn null(&mut self) {}
            fn bool(&mut self, _: bool) {}
            fn number(&mut self, _: f64) {}
            fn string(&mut self, _: &str) {}
            fn array(&mut self, _: usize) {}
            fn push(&mut self, _: &mut (), _: ()) {}
            fn end_array(&mut self, _: ()) {}
            fn object(&mut self, len: usize) {
                self.0 = self.0.max(len);
            }
            fn insert(&mut self, _: &mut (), _: &str, _: ()) {}
            fn end_object(&mut self, _: ()) {}
        }
        let mut map = Map::with_capacity(100_000);
        for i in 0..100_000 {
            map.insert(Rc::from(i.to_string()), Value::Number(1.0));
        }
        let object = Value::object(map);
        let mut room = Room(0);
        assert!(
            object
                .write_spending(&mut room, &mut 100, &mut Visits::unwatched(), 0)
                .is_err()
        );
        // Each field is at least five bytes (`"":1,`).
        assert!(room.0 <= 20, "{} fields reserved", room.0);
    }

    #[test]
    fn stringify_matches_json_stringify() {
        let v = Value::from_json(&serde_json::json!({"a": [1, 2.5, null], "b": "x\"y\n", "c": {}}));
        assert_eq!(
            stringify(&v, false, usize::MAX).unwrap(),
            r#"{"a":[1,2.5,null],"b":"x\"y\n","c":{}}"#
        );
        assert_eq!(
            stringify(&v, true, usize::MAX).unwrap(),
            "{\n  \"a\": [\n    1,\n    2.5,\n    null\n  ],\n  \"b\": \"x\\\"y\\n\",\n  \"c\": {}\n}"
        );
    }

    #[test]
    fn a_field_read_alone_is_kept_when_its_object_is_read_whole() {
        let json = serde_json::json!({"a": {"b": 1}, "c": [2], "d": "x"});
        let shared = Shared::new();
        let Value::Object(o) = Value::lazy(&json, &shared) else {
            panic!("an object");
        };
        let (Value::Object(a), Value::Array(c)) = (o.get("a"), o.get("c")) else {
            panic!("fields");
        };
        assert!(o.get("missing").is_undefined());
        assert!(o.unread().is_none());
        let Value::Object(again) = o.get("a") else {
            panic!("a field");
        };
        assert!(Rc::ptr_eq(&a, &again));
        let map = o.borrow();
        assert_eq!(
            map.keys().map(|k| &**k).collect::<Vec<_>>(),
            ["a", "c", "d"]
        );
        assert!(matches!(&map["a"], Value::Object(whole) if Rc::ptr_eq(whole, &a)));
        assert!(matches!(&map["c"], Value::Array(whole) if Rc::ptr_eq(whole, &c)));
    }

    #[test]
    fn an_item_read_alone_is_kept_when_its_array_is_read_whole() {
        let json = serde_json::json!([{"b": 1}, [2], "x", {"c": 3}]);
        let shared = Shared::new();
        let Value::Array(a) = Value::lazy(&json, &shared) else {
            panic!("an array");
        };
        assert_eq!(a.len(), 4);
        assert!(a.unread().is_some());
        assert_eq!(a.item(2).as_str(), Some("x"));
        assert!(a.unread().is_some());
        let (Value::Object(first), Value::Array(second)) = (a.item(0), a.item(1)) else {
            panic!("items");
        };
        assert!(a.unread().is_none());
        let Value::Object(again) = a.item(0) else {
            panic!("an item");
        };
        assert!(Rc::ptr_eq(&first, &again));
        let items = a.items();
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[0], Value::Object(whole) if Rc::ptr_eq(whole, &first)));
        assert!(matches!(&items[1], Value::Array(whole) if Rc::ptr_eq(whole, &second)));
        assert!(
            matches!(a.item(3), Value::Object(o) if Rc::ptr_eq(&o, match &items[3] {
                Value::Object(o) => o,
                _ => panic!("an object"),
            }))
        );
    }

    #[test]
    fn equality() {
        let a = Value::from_json(&serde_json::json!({"x": [1, {"y": 2}]}));
        let b = Value::from_json(&serde_json::json!({"x": [1.0, {"y": 2}]}));
        assert!(a.deep_eq(&b).unwrap());
        assert!(!a.strict_eq(&b));
        assert_eq!(js_string_cmp("a", "b"), Ordering::Less);
    }

    /// Strings compare as their UTF-16 code units after any prefix they share, a long one
    /// skipped by blocks, and the characters they differ in sharing their first bytes.
    #[test]
    fn strings_compare_by_code_units_after_their_prefix() {
        let long = "ab".repeat(100);
        for (a, b) in [
            ("a", "b"),
            ("", "a"),
            ("ab", "abc"),
            ("\u{e9}", "\u{ea}"),
            ("x\u{ff61}", "x\u{1f600}"),
            ("\u{1f600}", "\u{1f601}"),
            ("\u{7ff}", "\u{800}"),
            ("\u{d7ff}", "\u{10000}"),
            ("\u{e000}", "\u{10000}"),
            ("\u{ffff}", "\u{10ffff}"),
            ("\u{e9}a", "a\u{e9}"),
        ] {
            for prefix in ["", "q", long.as_str()] {
                let (a, b) = (format!("{prefix}{a}"), format!("{prefix}{b}"));
                let units = a.encode_utf16().cmp(b.encode_utf16());
                assert_eq!(js_string_cmp(&a, &b), units, "{a:?} {b:?}");
                assert_eq!(js_string_cmp(&b, &a), units.reverse(), "{a:?} {b:?}");
                assert_eq!(js_string_cmp(&a, &a), Ordering::Equal);
            }
        }
    }

    /// Fields compared in pairs while the keys agree, then looked up: the order of the keys
    /// never matters.
    #[test]
    fn objects_equal_in_any_order() {
        let of = |json| Value::from_json(&json);
        let a = of(serde_json::json!({"a": 1, "b": 2, "c": 3, "d": 4}));
        for (other, equal) in [
            (serde_json::json!({"a": 1, "b": 2, "c": 3, "d": 4}), true),
            (serde_json::json!({"a": 1, "b": 2, "d": 4, "c": 3}), true),
            (serde_json::json!({"d": 4, "c": 3, "b": 2, "a": 1}), true),
            (serde_json::json!({"a": 1, "b": 2, "d": 4, "c": 5}), false),
            (serde_json::json!({"a": 1, "b": 2, "c": 3, "e": 4}), false),
            (serde_json::json!({"a": 1, "c": 3, "b": 2, "e": 4}), false),
            (serde_json::json!({"a": 1, "b": 2, "c": 3}), false),
        ] {
            let b = of(other);
            assert_eq!(a.deep_eq(&b).unwrap(), equal, "{a:?} = {b:?}");
            assert_eq!(b.deep_eq(&a).unwrap(), equal, "{b:?} = {a:?}");
        }
    }

    mod deep_copy {
        use proptest::prelude::*;

        use super::*;

        /// A value to build: what a value can hold that its text does not show as is.
        #[derive(Debug, Clone)]
        enum Shape {
            Undefined,
            Null,
            Bool(bool),
            Number(f64),
            String(String),
            Function,
            Array(Vec<Shape>, u8),
            Object(Vec<(String, Shape)>),
            /// Input JSON, read one level at a time, unread or with its first field or item read.
            Input(JsonValue, bool),
        }

        fn build<'a>(shape: &'a Shape) -> Value<'a> {
            match shape {
                Shape::Undefined => Value::Undefined,
                Shape::Null => Value::Null,
                Shape::Bool(b) => Value::Bool(*b),
                Shape::Number(n) => Value::Number(*n),
                Shape::String(s) => Value::string(s.as_str()),
                Shape::Function => crate::functions::native_value("sum").unwrap(),
                Shape::Array(items, flags) => {
                    Value::array(items.iter().map(build).collect(), *flags)
                }
                Shape::Object(fields) => Value::object(
                    fields
                        .iter()
                        .map(|(k, v)| (Rc::from(k.as_str()), build(v)))
                        .collect(),
                ),
                Shape::Input(json, read) => {
                    let value = Value::lazy(json, &Shared::new());
                    if *read {
                        match &value {
                            Value::Array(a) if a.len() > 0 => drop(a.item(0)),
                            Value::Object(o) => {
                                if let Some(key) = json.as_object().and_then(|o| o.keys().next()) {
                                    o.get(key);
                                }
                            }
                            _ => {}
                        }
                    }
                    value
                }
            }
        }

        fn text() -> impl Strategy<Value = String> {
            const CHARS: [char; 12] = [
                'a', 'é', '😀', '"', '\\', '\n', '\r', '\t', '\u{8}', '\u{c}', '\u{1}', '\u{1f}',
            ];
            prop::collection::vec(prop::sample::select(&CHARS[..]), 0..4)
                .prop_map(|c| c.into_iter().collect())
        }

        fn number() -> impl Strategy<Value = f64> {
            prop_oneof![
                any::<f64>(),
                -1e6..1e6f64,
                prop::sample::select(
                    &[
                        0.0,
                        -0.0,
                        f64::NAN,
                        f64::INFINITY,
                        0.1 + 0.2,
                        1e21,
                        -1e-7,
                        123_456_789_012.5,
                        9_007_199_254_740_993.0,
                    ][..]
                ),
            ]
        }

        fn json() -> impl Strategy<Value = JsonValue> {
            let leaf = prop_oneof![
                Just(JsonValue::Null),
                any::<bool>().prop_map(JsonValue::Bool),
                number()
                    .prop_map(|n| serde_json::Number::from_f64(n)
                        .map_or(JsonValue::Null, JsonValue::Number)),
                text().prop_map(JsonValue::String),
            ];
            leaf.prop_recursive(3, 24, 4, |inner| {
                prop_oneof![
                    prop::collection::vec(inner.clone(), 0..4).prop_map(JsonValue::Array),
                    prop::collection::vec((text(), inner), 0..4)
                        .prop_map(|f| JsonValue::Object(f.into_iter().collect())),
                ]
            })
        }

        fn shape() -> impl Strategy<Value = Shape> {
            let flags =
                prop::sample::select(&[0, SEQUENCE, KEEP_SINGLETON, OUTER_WRAPPER, CONS][..]);
            let leaf = prop_oneof![
                Just(Shape::Undefined),
                Just(Shape::Null),
                any::<bool>().prop_map(Shape::Bool),
                number().prop_map(Shape::Number),
                text().prop_map(Shape::String),
                Just(Shape::Function),
                (json(), any::<bool>()).prop_map(|(j, r)| Shape::Input(j, r)),
            ];
            leaf.prop_recursive(4, 32, 4, move |inner| {
                prop_oneof![
                    (prop::collection::vec(inner.clone(), 0..4), flags.clone())
                        .prop_map(|(items, f)| Shape::Array(items, f)),
                    prop::collection::vec((text(), inner), 0..4).prop_map(Shape::Object),
                ]
            })
        }

        /// The copy `$clone` made before: the text, parsed.
        fn by_text<'a>(value: &Value<'a>, limit: usize) -> Result<Value<'a>> {
            let text = stringify(value, false, limit)?;
            Ok(Value::from_json(&serde_json::from_str(&text).unwrap()))
        }

        /// Whether two values are the same, numbers to the bit and arrays with their flags.
        fn same(a: &Value, b: &Value) -> bool {
            match (a, b) {
                (Value::Undefined, Value::Undefined) | (Value::Null, Value::Null) => true,
                (Value::Bool(a), Value::Bool(b)) => a == b,
                (Value::Number(a), Value::Number(b)) => a.to_bits() == b.to_bits(),
                (Value::String(a), Value::String(b)) => a == b,
                (Value::Array(a), Value::Array(b)) => {
                    a.flags.get() == b.flags.get()
                        && a.items().len() == b.items().len()
                        && a.items()
                            .iter()
                            .zip(b.items().iter())
                            .all(|(a, b)| same(a, b))
                }
                (Value::Object(a), Value::Object(b)) => {
                    let (a, b) = (a.borrow(), b.borrow());
                    a.len() == b.len()
                        && a.iter()
                            .zip(b.iter())
                            .all(|((ka, a), (kb, b))| ka == kb && same(a, b))
                }
                _ => false,
            }
        }

        proptest! {
            #[test]
            fn gives_the_values_and_errors_of_the_text(
                shape in shape(),
                limit in prop_oneof![0..64usize, Just(usize::MAX)],
            ) {
                let value = build(&shape);
                let expected = by_text(&value, limit);
                let copy = deep_copy(&value, limit);
                match (&expected, &copy) {
                    (Ok(e), Ok(c)) => prop_assert!(same(e, c), "{expected:?} != {copy:?}"),
                    (Err(e), Err(c)) => {
                        prop_assert_eq!(e.code(), c.code());
                        prop_assert_eq!(e.to_string(), c.to_string());
                    }
                    _ => prop_assert!(false, "{expected:?} != {copy:?}"),
                }
            }
        }

        #[test]
        fn copies_up_to_the_nesting_limit_as_the_text_does() {
            let mut json = JsonValue::from(1);
            for _ in 0..MAX_NESTING {
                json = JsonValue::Array(vec![json]);
            }
            // As deep as allowed: the text was too deep for `serde_json` to parse back (128
            // levels), the copy is whole.
            let value = Value::from_json(&json);
            let copy = deep_copy(&value, usize::MAX).unwrap();
            let text = stringify(&value, false, usize::MAX).unwrap();
            assert_eq!(stringify(&copy, false, usize::MAX).unwrap(), text);
            // One level deeper, the same error as the text.
            let json = JsonValue::Array(vec![json]);
            for value in [Value::from_json(&json), Value::lazy(&json, &Shared::new())] {
                let expected = by_text(&value, usize::MAX).unwrap_err();
                let copy = deep_copy(&value, usize::MAX).unwrap_err();
                assert_eq!(
                    (copy.code(), copy.to_string()),
                    (expected.code(), expected.to_string())
                );
            }
        }
    }
}
