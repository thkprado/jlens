//! Documents, as ADR 0014 keeps them: the JSON text behind an `Arc`, shared by every thread,
//! and converted once per thread into a thread-local cache, since a `jlens_core::Document` is
//! not `Send`.
//!
//! A thread keeps its conversion, by the document's handle, while the document lives. Once it
//! is freed, each thread drops its conversion the next time it calls any export
//! ([`guarded`](crate::guarded)): a thread that never calls one again keeps it until it exits,
//! but keeps no other thread from dropping theirs, nor the text from being freed (0.37 #4).
//!
//! What a document holds (`memory`) is its text and a conversion for each thread that keeps
//! one. The conversions are the same on every thread, so a document keeps the size of one, which
//! the conversion counted as it was made, and the number of threads that hold one.
//!
//! What the documents hold counts against one budget for the process (`BUDGET`, 0.40 #2): the
//! text of each, counted before it is copied or taken, and each thread's conversion, counted by
//! the conversion before it allocates, which gives its bytes back when its thread drops it.
//!
//! What would pass the limit that the host sets has room made for it first (0.41 #14). The
//! thread that makes it drops its conversions that no evaluation uses, those it used the
//! longest ago first (`shed`): it makes them again from their texts when it next evaluates
//! against them. When it has none left, the other threads are asked to drop some of theirs, as
//! a call of theirs begins or ends ([`guarded`](crate::guarded)), and it waits for that a
//! while; a thread that makes no call keeps what it has. What there is still no room for fails
//! with `U1001`, with the token `documents`, on the thread that makes it, as its text is given
//! back or its conversion dropped.
//!
//! No thread drops a text. A host with a garbage collector may hold the documents its
//! application dropped without freeing until it collects, which nothing asks of it while its
//! own memory is mostly free: it collects when the limit refuses, and tries again. It frees
//! what it finds with an export that counts them ([`crate::api::document_dropped`]), so that it
//! knows whether the collection was of any use (0.41 #14).
//!
//! A document made with [`DROP_NULL_FIELDS`] among its flags is converted, on every thread,
//! without the object members whose value is `null` (0.40 #42); its text is kept as given, and
//! counted so.
//!
//! An evaluation takes documents as variables too ([`crate::api::evaluate_document_with`]), in
//! a buffer that lists them, its numbers little-endian:
//!
//! ```text
//! count: u32, then for each document: handle: u64, length: u32, its name: `length` bytes
//! ```
//!
//! A name is UTF-8, without the leading `$`. The bytes after the last document are not read, so
//! that the host may write the list at the start of the scratch buffer it gives the same call.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock};

use jlens_core::reads::Read;
use jlens_core::{Charge, Document, DocumentOptions, Error, MemoryBudget, ParseError};

use crate::handles::Table;

/// The budget of the documents' memory, with no limit until the host sets one.
pub(crate) static BUDGET: LazyLock<Arc<MemoryBudget>> =
    LazyLock::new(|| Arc::new(MemoryBudget::shedding(usize::MAX, shed)));

/// Sets the limit of the documents' memory, in bytes; 0 removes it. What the documents hold
/// already stays held.
pub(crate) fn set_limit(limit: u64) -> u32 {
    BUDGET.set_limit(match limit {
        0 => usize::MAX,
        limit => usize::try_from(limit).unwrap_or(usize::MAX),
    });
    1
}

/// The bytes the documents hold against the budget now: their texts and their conversions.
pub(crate) fn held() -> u64 {
    BUDGET.held() as u64
}

/// The documents that [`crate::api::document_dropped`] freed.
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Counts a document that the host dropped without freeing.
pub(crate) fn count_dropped() {
    DROPPED.fetch_add(1, Ordering::Relaxed);
}

/// The documents the host dropped without freeing, which its garbage collector found and freed
/// so far.
pub(crate) fn dropped() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}

/// Counts against the budget the `bytes` of a document's text, about to be held.
pub(crate) fn charge_text(bytes: usize) -> Result<Charge, Error> {
    BUDGET.charge(bytes)
}

/// The flag of a document whose conversions leave out the object members whose value is `null`,
/// at any depth, as if its text did not write them.
pub const DROP_NULL_FIELDS: u32 = 1;

/// What a document is made of, which each thread converts.
pub(crate) struct Text {
    text: String,
    /// The text's bytes, counted against the budget.
    _charge: Charge,
    /// The fields the conversion keeps; `None` keeps them all.
    read: Option<Read>,
    /// Whether the conversion leaves out the object members whose value is `null` (0.40 #42).
    /// The text keeps them: every thread's conversion drops them as it reads.
    drop_null_fields: bool,
    /// The bytes a conversion holds, counted the first time they are asked for.
    size: OnceLock<usize>,
    /// The number of threads that hold a conversion.
    threads: Arc<AtomicUsize>,
}

impl Text {
    pub(crate) fn new(
        text: String,
        read: Option<Read>,
        drop_null_fields: bool,
        charge: Charge,
    ) -> Self {
        Text {
            text,
            _charge: charge,
            read,
            drop_null_fields,
            size: OnceLock::new(),
            threads: Arc::default(),
        }
    }

    fn convert(&self) -> Result<Document, ParseError> {
        let options = DocumentOptions::new()
            .within(&BUDGET)
            .drop_null_fields(self.drop_null_fields);
        let options = match &self.read {
            Some(read) => options.cut(read),
            None => options,
        };
        Document::parse_with(&self.text, &options)
    }
}

/// The live documents.
pub(crate) static DOCUMENTS: Table<Text> = Table::new();

/// A conversion this thread keeps, counted among its document's threads while it is kept.
struct Kept {
    handle: u64,
    document: Rc<Document>,
    threads: Arc<AtomicUsize>,
    /// Its last use, by the number of this thread's uses ([`next_use`]).
    used: Cell<u64>,
}

impl Kept {
    fn new(handle: u64, document: Rc<Document>, text: &Text) -> Self {
        text.threads.fetch_add(1, Ordering::Relaxed);
        Kept {
            handle,
            document,
            threads: text.threads.clone(),
            used: Cell::new(next_use()),
        }
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.threads.fetch_sub(1, Ordering::Relaxed);
    }
}

thread_local! {
    /// The documents this thread has converted, by handle. A thread holds no document's text
    /// between its calls: a freed document's text is dropped once no conversion of it runs,
    /// whichever thread found it last.
    static CONVERTED: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
    /// [`Table::removed`] of [`DOCUMENTS`] as this thread last swept.
    static SWEPT: Cell<u64> = const { Cell::new(0) };
    /// How many times this thread used a conversion of its own.
    static USES: Cell<u64> = const { Cell::new(0) };
}

/// The number of one more use of a conversion by this thread.
fn next_use() -> u64 {
    USES.set(USES.get() + 1);
    USES.get()
}

/// Drops this thread's conversions that no evaluation uses, those used the longest ago first,
/// until they give back `bytes`: whether there was any. The budget calls it on a thread that
/// the limit refuses, in the middle of a conversion too, and on one that gives way to it.
fn shed(bytes: usize) -> bool {
    let mut given = 0;
    let mut dropped = false;
    while given < bytes {
        // Dropped once the cache is no longer borrowed.
        let Some(kept) = CONVERTED.with_borrow_mut(|cache| {
            let idle = cache
                .iter()
                .enumerate()
                .filter(|(_, kept)| Rc::strong_count(&kept.document) == 1);
            let (at, _) = idle.min_by_key(|(_, kept)| kept.used.get())?;
            Some(cache.swap_remove(at))
        }) else {
            break;
        };
        given += kept.document.charged().unwrap_or(0);
        dropped = true;
    }
    dropped
}

/// Drops some of this thread's conversions when another thread waits for room: one atomic load
/// when none does. Every export calls it as it begins and as it ends ([`crate::guarded`]).
pub(crate) fn give_way() {
    BUDGET.give_way();
}

/// Converts `text`, to fail on text that is not JSON, adds it to the documents and keeps the
/// conversion for this thread; `None` when the table is full.
pub(crate) fn insert(text: Text) -> Result<Option<u64>, ParseError> {
    let document = Rc::new(text.convert()?);
    // Counted before the text moves into the table; dropped, and uncounted, if it is full.
    let mut kept = Kept::new(0, document, &text);
    let Some(handle) = DOCUMENTS.insert(text) else {
        return Ok(None);
    };
    CONVERTED.with_borrow_mut(|cache| {
        kept.handle = handle;
        cache.push(kept);
    });
    Ok(Some(handle))
}

/// This thread's conversion of the document of `handle`, made on its first use: one atomic
/// load and no lock once made.
pub(crate) fn converted(handle: u64) -> Result<Rc<Document>, NotNamed> {
    if !DOCUMENTS.is_live(handle) {
        return Err(NotNamed::Unknown(handle));
    }
    let kept = CONVERTED.with_borrow(|cache| {
        cache.iter().find(|kept| kept.handle == handle).map(|kept| {
            kept.used.set(next_use());
            kept.document.clone()
        })
    });
    if let Some(document) = kept {
        return Ok(document);
    }
    // The text is held only while it converts.
    let text = DOCUMENTS.get(handle).ok_or(NotNamed::Unknown(handle))?;
    let document = Rc::new(text.convert().map_err(|e| match e {
        ParseError::Json(e) => NotNamed::NotJson(e.to_string()),
        ParseError::Limit(e) => NotNamed::Limit(e),
    })?);
    let kept = Kept::new(handle, document.clone(), &text);
    drop(text);
    CONVERTED.with_borrow_mut(|cache| cache.push(kept));
    Ok(document)
}

/// The bytes the document of `handle` holds in memory: its text, and a conversion for each
/// thread that keeps one, this one included, which converts it if it has not. A conversion's
/// size is what it counted as it was made. The error of this thread's conversion, refused by
/// the documents' memory limit, or of a handle that names no live document.
pub(crate) fn memory(handle: u64) -> Result<usize, NotNamed> {
    let document = converted(handle)?;
    let text = DOCUMENTS.get(handle).ok_or(NotNamed::Unknown(handle))?;
    let size = *text
        .size
        .get_or_init(|| document.charged().unwrap_or_else(|| document.memory_size()));
    let threads = text.threads.load(Ordering::Relaxed);
    Ok(text.text.capacity() + size * threads)
}

/// The documents an evaluation binds to variables: their names, one after another, and this
/// thread's conversion of each, with where its name ends.
#[derive(Default)]
pub(crate) struct Named {
    names: String,
    documents: Vec<(usize, Rc<Document>)>,
}

impl Named {
    /// The variables, as `Expression::evaluate_document_with` takes them.
    pub(crate) fn variables(&self) -> Vec<(&str, &Document)> {
        let mut start = 0;
        self.documents
            .iter()
            .map(|(end, document)| {
                let name = &self.names[start..*end];
                start = *end;
                (name, &**document)
            })
            .collect()
    }
}

/// Why a list of documents names none.
pub(crate) enum NotNamed {
    /// The list is not in its form.
    Form(String),
    /// It lists a handle that names no live document.
    Unknown(u64),
    /// A document's text does not convert: it did when the document was made.
    NotJson(String),
    /// This thread's conversion of a document would pass the documents' memory limit.
    Limit(Error),
}

/// The documents an evaluation binds to variables, as `bytes` lists them (see the
/// [module](self) documentation), each converted for this thread. The list's form is checked
/// whole before its handles, and what it holds is copied: in two allocations, however many
/// documents it lists, as an evaluation makes it at each call.
pub(crate) fn named(bytes: &[u8]) -> Result<Named, NotNamed> {
    const SHORT: &str = "the list ends before its last document";
    /// The next document of the list: its handle and its name.
    fn next<'b>(rest: &mut &'b [u8]) -> Option<(u64, &'b [u8])> {
        let (handle, tail) = rest.split_first_chunk::<8>()?;
        let (length, tail) = tail.split_first_chunk::<4>()?;
        let (name, tail) = tail.split_at_checked(u32::from_le_bytes(*length) as usize)?;
        *rest = tail;
        Some((u64::from_le_bytes(*handle), name))
    }
    let (count, listed) = bytes
        .split_first_chunk::<4>()
        .ok_or_else(|| NotNamed::Form(SHORT.to_owned()))?;
    let count = u32::from_le_bytes(*count);
    let mut rest = listed;
    let mut length = 0;
    for _ in 0..count {
        let (_, name) = next(&mut rest).ok_or_else(|| NotNamed::Form(SHORT.to_owned()))?;
        std::str::from_utf8(name)
            .map_err(|e| NotNamed::Form(format!("a name is not UTF-8: {e}")))?;
        length += name.len();
    }
    // The count is that of the documents the buffer holds, now.
    let mut named = Named {
        names: String::with_capacity(length),
        documents: Vec::with_capacity(count as usize),
    };
    let mut rest = listed;
    for _ in 0..count {
        let Some((handle, name)) = next(&mut rest) else {
            break;
        };
        let document = converted(handle)?;
        // Checked above.
        named
            .names
            .push_str(std::str::from_utf8(name).unwrap_or_default());
        named.documents.push((named.names.len(), document));
    }
    Ok(named)
}

/// Drops this thread's conversions of the documents that were freed, if any was since its last
/// sweep: one atomic load when none was. Every export calls it first ([`crate::guarded`]).
pub(crate) fn sweep_if_freed() {
    // Read before the handles are, so that a document freed during the sweep is swept next time.
    let removed = DOCUMENTS.removed();
    if SWEPT.get() != removed {
        SWEPT.set(removed);
        CONVERTED.with_borrow_mut(|cache| cache.retain(|kept| DOCUMENTS.is_live(kept.handle)));
    }
}

/// The number of conversions this thread holds, for the tests.
pub fn cached() -> usize {
    CONVERTED.with_borrow(Vec::len)
}
