//! The safe functions behind the exports: expressions, documents, options and evaluations, and
//! the replies.

use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use jlens_core::input::{Sink, Source};
use jlens_core::output::Output;
use jlens_core::reads::{Read, Reads};
use jlens_core::{Bindings, Charge, Document, Error, Expression, Options, ParseError};
use serde_json::{Map, Value};

use crate::documents::{self, DOCUMENTS, Named, NotNamed};
use crate::handles::{Cache, Found, Table};
use crate::host::{self, BINDINGS, Bound};
use crate::options::{self, OPTIONS};
use crate::owned::Owned;
use crate::source::{self, Host, Reader};
use crate::values::Encoder;
use crate::{REPLY_ERROR, REPLY_HANDLE, REPLY_JSON, REPLY_UNDEFINED, REPLY_VALUES, buffers};

/// A compiled expression, with its source (for the offsets of its errors) and the fields it
/// reads of its input (for the pruned parse of ADR 0016).
pub(crate) struct Compiled {
    pub(crate) expression: Expression,
    pub(crate) source: String,
    pub(crate) reads: Reads,
    read: Read,
    /// The fields it reads of its input with bindings that hold host functions, by their
    /// [`Bound::functions_key`] ([`bound_read`]).
    bound: [OnceLock<(Arc<str>, Read)>; BOUND_READS],
}

/// The live expressions. `Expression` is `Send` and `Sync`: one serves every thread.
pub(crate) static EXPRESSIONS: Table<Compiled> = Table::new();

thread_local! {
    /// The objects this thread's evaluations found, found again without the tables' locks.
    static FOUND_EXPRESSIONS: RefCell<Cache<Compiled>> = const { RefCell::new(Cache::new()) };
    static FOUND_BINDINGS: RefCell<Cache<Bound>> = const { RefCell::new(Cache::new()) };
    static FOUND_OPTIONS: RefCell<Cache<Options>> = const { RefCell::new(Cache::new()) };
}

thread_local! {
    /// The objects removed from the three tables as this thread last swept, in all.
    static FOUND_SWEPT: Cell<u64> = const { Cell::new(0) };
}

/// Forgets the expressions, bindings and options this thread found that were freed since it last
/// looked, as [`documents::sweep_if_freed`] drops its conversions: three atomic loads and one
/// thread-local when none was, as each thread-local is a call on macOS.
pub(crate) fn sweep_if_freed() {
    // Read before the caches are, so that an object freed during the sweep is swept next time.
    let removed = EXPRESSIONS
        .removed()
        .wrapping_add(BINDINGS.removed())
        .wrapping_add(OPTIONS.removed());
    if FOUND_SWEPT.get() != removed {
        FOUND_SWEPT.set(removed);
        EXPRESSIONS.sweep(&FOUND_EXPRESSIONS);
        BINDINGS.sweep(&FOUND_BINDINGS);
        OPTIONS.sweep(&FOUND_OPTIONS);
    }
}

/// The number of expressions, bindings and options this thread finds again without a lock, for
/// the tests.
pub fn found() -> [usize; 3] {
    [
        Table::cached_count(&FOUND_EXPRESSIONS),
        Table::cached_count(&FOUND_BINDINGS),
        Table::cached_count(&FOUND_OPTIONS),
    ]
}

/// The expression of handle `expression`, for an evaluation.
fn find_expression(expression: u64) -> Result<Found<Compiled>, Vec<u8>> {
    EXPRESSIONS
        .cached(&FOUND_EXPRESSIONS, expression)
        .ok_or_else(|| unknown("expression", expression))
}

/// Compiles the expression in buffer `source`, which stays the caller's, and replies with the
/// expression's handle or the compile error.
pub fn compile(source: u64) -> u64 {
    reply(compile_text(source))
}

fn compile_text(source: u64) -> Result<Vec<u8>, Vec<u8>> {
    let text = buffers::with(source, |bytes| {
        std::str::from_utf8(bytes).map(str::to_owned)
    })
    .ok_or_else(|| unknown("buffer", source))?
    .map_err(|e| failure(&Error::new("U2003").with("message", e.to_string()), ""))?;
    let expression = Expression::compile(&text).map_err(|e| failure(&e, &text))?;
    let reads = expression.reads();
    // An expression that does not read its input needs none of its fields.
    let read = reads
        .input()
        .cloned()
        .unwrap_or_else(|| Read::Fields(Default::default()));
    let compiled = Compiled {
        expression,
        source: text,
        reads,
        read,
        bound: Default::default(),
    };
    handle_reply(EXPRESSIONS.insert(compiled))
}

/// Frees an expression: 1 when it was live, 0 for an unknown or freed handle. An evaluation
/// running on another thread keeps it until it returns; a thread that used it before does not
/// (0.40 #73).
pub fn expression_free(expression: u64) -> u32 {
    let freed = EXPRESSIONS.remove(expression);
    let live = freed.is_some();
    drop(freed);
    sweep_if_freed();
    u32::from(live)
}

/// Replies with what expression `expression` reads (ADR 0016), as `Expression::reads` gives
/// it: an object whose `input` is the `read` of `document_new`, and whose `locals` are the names
/// of its `bindings` that the expression binds itself wherever it reads them (roadmap 0.40 #76).
/// Given bindings `bindings` (0 for none), as `Expression::reads_with` gives it: a call to one
/// of their host functions, which receives nothing else, reads its arguments alone (roadmap
/// 0.33 #11).
pub fn reads(expression: u64, bindings: u64) -> u64 {
    reply(reads_text(expression, bindings))
}

fn reads_text(expression: u64, bindings: u64) -> Result<Vec<u8>, Vec<u8>> {
    let compiled = EXPRESSIONS
        .get(expression)
        .ok_or_else(|| unknown("expression", expression))?;
    let reads = match bindings {
        0 => Owned::of(&compiled.reads),
        bindings => {
            let bound = BINDINGS
                .get(bindings)
                .ok_or_else(|| unknown("bindings", bindings))?;
            Owned::of(&compiled.expression.reads_with(&bound.bindings))
        }
    };
    Ok(json_reply(&reads.0))
}

/// Replies with the built-in functions expression `expression` names, as
/// `Expression::builtins` gives them: a JSON array of names without the `$`, sorted (roadmap
/// 0.40 #20).
pub fn builtins(expression: u64) -> u64 {
    reply(builtins_text(expression))
}

fn builtins_text(expression: u64) -> Result<Vec<u8>, Vec<u8>> {
    let compiled = EXPRESSIONS
        .get(expression)
        .ok_or_else(|| unknown("expression", expression))?;
    let names = compiled.expression.builtins();
    let mut reply = vec![REPLY_JSON];
    // Names of the catalog, which need no escape.
    serde_json::to_writer(&mut reply, &names).map_err(|e| invalid("builtins", e.to_string()))?;
    Ok(reply)
}

/// Replies with the union of the reads in buffer `reads`, a JSON array of what `reads` replies
/// with: what any of several expressions reads.
pub fn union_reads(reads: u64) -> u64 {
    reply(union_text(reads))
}

fn union_text(reads: u64) -> Result<Vec<u8>, Vec<u8>> {
    let all: Vec<Reads> = buffers::with(reads, |bytes| serde_json::from_slice(bytes))
        .ok_or_else(|| unknown("buffer", reads))?
        .map_err(|e| invalid("reads", e.to_string()))?;
    let union = all
        .iter()
        .fold(Reads::default(), |union, reads| union.union(reads));
    Ok(json_reply(&Owned::of(&union).0))
}

/// Replies with the union of the reads in buffer `reads`, a JSON array of `Read`s (`true` or an
/// object of reads), as the `input` of what `reads` replies with: what any of several
/// expressions reads of one value. An empty array gives `{}`, the value with none of its fields,
/// which unites with any read to that read.
pub fn union_read(reads: u64) -> u64 {
    reply(union_read_text(reads))
}

fn union_read_text(reads: u64) -> Result<Vec<u8>, Vec<u8>> {
    let all: Vec<Read> = buffers::with(reads, |bytes| serde_json::from_slice(bytes))
        .ok_or_else(|| unknown("buffer", reads))?
        .map_err(|e| invalid("reads", e.to_string()))?;
    let union = all
        .iter()
        .fold(Read::Fields(Default::default()), |union, read| {
            union.union(read)
        });
    Ok(json_reply(&Owned::of(&union).0))
}

/// Makes options from the JSON text in buffer `options`, which stays the caller's, and replies
/// with their handle or a `U2005` error. The text is an object with `timeout` (milliseconds),
/// `maxDepth`, `maxSteps`, `maxStringLength`, `maxArrayLength`, `maxResultSize`,
/// `maxBacktrackStack`, `now` (milliseconds since the epoch) and `seed`, each optional.
pub fn options_new(options: u64) -> u64 {
    reply(
        buffers::with(options, |bytes| options::parse(bytes))
            .ok_or_else(|| unknown("buffer", options))
            .and_then(|parsed| parsed.map_err(|message| invalid("options", message)))
            .and_then(|parsed| handle_reply(OPTIONS.insert(parsed))),
    )
}

/// Frees options: 1 when they were live, 0 for an unknown or freed handle. An evaluation keeps
/// them until it returns, as [`expression_free`] says.
pub fn options_free(options: u64) -> u32 {
    let freed = OPTIONS.remove(options);
    let live = freed.is_some();
    drop(freed);
    sweep_if_freed();
    u32::from(live)
}

/// Parses the JSON text in buffer `text` into a document, keeping the fields of the JSON
/// `read` in buffer `read` (the `input` of `reads` or `union_reads`; 0 keeps them all), and
/// replies with its handle or the error. Both buffers stay the caller's. This thread keeps
/// its conversion; each other thread converts the text the first time it evaluates against it.
/// `flags` is 0, or [`documents::DROP_NULL_FIELDS`] for a document whose conversions leave out
/// the object members whose value is `null` (0.40 #42); any other bit is refused (`U2005`).
pub fn document_new(text: u64, read: u64, flags: u32) -> u64 {
    reply(document_text(text, read, flags, false))
}

/// Parses as [`document_new`] does, taking the bytes of buffer `text` for the document's text
/// instead of a copy: the call frees that buffer, whatever it replies. A document made from a
/// host's buffer needs the text's memory once instead of twice at its peak (roadmap 0.36 #3).
pub fn document_take(text: u64, read: u64, flags: u32) -> u64 {
    reply(document_text(text, read, flags, true))
}

/// Parses as [`document_new`] does the JSON text in the first `text_len` bytes of buffer
/// `scratch`, with the JSON `read` in the `read_len` bytes after it (0 keeps every field), and
/// replies there when the reply fits (see [Replies](crate#replies)). The text is copied out, and
/// the buffer is found as the scratch is, so that a host whose texts fit the buffer it keeps for
/// its evaluations makes none for them, and takes no lock of their table (0.41 #14).
pub fn document_in(scratch: u64, text_len: usize, read_len: usize, flags: u32) -> u64 {
    reply_into(document_within(scratch, text_len, read_len, flags), scratch)
}

fn document_within(
    scratch: u64,
    text_len: usize,
    read_len: usize,
    flags: u32,
) -> Result<Vec<u8>, Vec<u8>> {
    let (text, read, drop_null_fields, charge) = buffers::with_cached(scratch, |bytes| {
        let end = text_len.checked_add(read_len);
        let (text, read) = end
            .and_then(|end| bytes.get(..end))
            .ok_or_else(|| {
                let len = bytes.len();
                invalid(
                    "input",
                    format!("{text_len} and {read_len} bytes of a buffer of {len}"),
                )
            })?
            .split_at(text_len);
        let read = match read {
            [] => None,
            read => Some(fields(read)?),
        };
        let drop_null_fields = drops_null_fields(flags)?;
        // Counted before it is copied.
        let charge = documents::charge_text(text_len).map_err(|e| failure(&e, ""))?;
        Ok::<_, Vec<u8>>((text.to_vec(), read, drop_null_fields, charge))
    })
    .ok_or_else(|| unknown("buffer", scratch))??;
    document(text, read, drop_null_fields, charge)
}

fn document_text(text: u64, read: u64, flags: u32, take: bool) -> Result<Vec<u8>, Vec<u8>> {
    // The handles are checked before what they hold, so that an unknown one is always `U2002`.
    // A buffer taken is taken first: the call frees it, whatever it replies.
    let taken = match take {
        true => Some(buffers::take(text).ok_or_else(|| unknown("buffer", text))?),
        false => {
            known(text)?;
            None
        }
    };
    let read = match read {
        0 => None,
        read => Some(
            buffers::with(read, |bytes| fields(bytes)).ok_or_else(|| unknown("buffer", read))??,
        ),
    };
    let drop_null_fields = drops_null_fields(flags)?;
    // The text is counted against the documents' budget before it is copied; a buffer taken,
    // as it is.
    let length = taken
        .as_ref()
        .map_or_else(|| buffers::len(text), Vec::capacity);
    let charge = documents::charge_text(length).map_err(|e| failure(&e, ""))?;
    let text = match taken {
        Some(bytes) => bytes,
        None => {
            buffers::with(text, |bytes| bytes.clone()).ok_or_else(|| unknown("buffer", text))?
        }
    };
    document(text, read, drop_null_fields, charge)
}

/// The fields of a document that the JSON `read` keeps.
fn fields(read: &[u8]) -> Result<Read, Vec<u8>> {
    serde_json::from_slice(read).map_err(|e| invalid("read", e.to_string()))
}

/// Whether a document made with `flags` leaves out the members whose value is `null`.
fn drops_null_fields(flags: u32) -> Result<bool, Vec<u8>> {
    match flags & !documents::DROP_NULL_FIELDS {
        0 => Ok(flags & documents::DROP_NULL_FIELDS != 0),
        _ => Err(invalid("flags", format!("no document flags {flags}"))),
    }
}

/// Makes a document of the JSON `text`, whose bytes `charge` counts: the reply with its handle.
fn document(
    text: Vec<u8>,
    read: Option<Read>,
    drop_null_fields: bool,
    charge: Charge,
) -> Result<Vec<u8>, Vec<u8>> {
    let text = String::from_utf8(text).map_err(|e| not_json(e.utf8_error().to_string()))?;
    let text = documents::Text::new(text, read, drop_null_fields, charge);
    let made = documents::insert(text).map_err(|e| match e {
        ParseError::Json(e) => not_json(e.to_string()),
        ParseError::Limit(e) => failure(&e, ""),
    })?;
    handle_reply(made)
}

/// Frees a document: 1 when it was live, 0 for an unknown or freed handle. An evaluation
/// running on another thread keeps it until it returns.
pub fn document_free(document: u64) -> u32 {
    let freed = DOCUMENTS.remove(document);
    let live = freed.is_some();
    drop(freed);
    documents::sweep_if_freed();
    u32::from(live)
}

/// Frees a document that the host dropped without freeing, which its garbage collector found, and
/// counts it: 1 when it was live, 0 for an unknown handle or one already freed. One at a time: two
/// of the host's threads may free what a collection found, the one that does so for every object and
/// one that the documents' limit refused, for which the memory must be free once this returns,
/// whichever of them freed it.
pub fn document_dropped(document: u64) -> u32 {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let freed = document_free(document);
    if freed == 1 {
        documents::count_dropped();
    }
    freed
}

/// Replies with the bytes a document holds in native memory, as `documents::memory` counts
/// them, as a JSON number; or with the error of an unknown or freed handle (`U2002`), or of
/// this thread's conversion refused by the documents' memory limit (`U1001`), as an evaluation
/// would (0.40 #31).
pub fn document_memory(document: u64) -> u64 {
    reply(
        documents::memory(document)
            .map(|bytes| {
                let mut reply = vec![REPLY_JSON];
                reply.extend_from_slice(bytes.to_string().as_bytes());
                reply
            })
            .map_err(not_named),
    )
}

/// How an evaluation gives its result.
enum Format {
    /// As JSON text.
    Json,
    /// As values ([`crate::values`]).
    Values,
}

impl Format {
    /// The format named by an export's `result` argument: 0 for JSON text, 1 for values.
    fn named(result: u32) -> Result<Format, Vec<u8>> {
        match result {
            0 => Ok(Format::Json),
            1 => Ok(Format::Values),
            _ => Err(invalid("result", format!("no result format {result}"))),
        }
    }
}

/// Evaluates expression `expression` against the JSON text in the first `len` bytes of buffer
/// `input` (0 for no input), which stays the caller's, with bindings `bindings` (0 for none)
/// and options `options` (0 for the defaults), and replies with the result as JSON text
/// (`result` 0) or as values (`result` 1), or with the error. The fields of the input that the
/// expression does not read are skipped while parsing. A `len` past the buffer's length fails
/// with `U2005`.
pub fn evaluate(
    expression: u64,
    input: u64,
    len: usize,
    bindings: u64,
    options: u64,
    result: u32,
) -> u64 {
    evaluate_into(expression, input, len, bindings, options, result, 0)
}

/// Evaluates as [`evaluate`] does, and replies into buffer `scratch` when the reply fits
/// (see [Replies](crate#replies)). `input` may be `scratch`: the text is read before the reply
/// is written. The buffer is found as the scratch is, without the table's lock once its thread
/// found it, so that a host that keeps a buffer for its texts takes none (0.40 #48).
pub fn evaluate_into(
    expression: u64,
    input: u64,
    len: usize,
    bindings: u64,
    options: u64,
    result: u32,
    scratch: u64,
) -> u64 {
    reply_into(
        Format::named(result)
            .and_then(|format| evaluate_text(expression, input, len, bindings, options, format)),
        scratch,
    )
}

fn evaluate_text(
    expression: u64,
    input: u64,
    len: usize,
    bindings: u64,
    options: u64,
    format: Format,
) -> Result<Vec<u8>, Vec<u8>> {
    let compiled = find_expression(expression)?;
    let bindings = find_bindings(bindings)?;
    let options = find_options(options)?;
    let document = match input {
        0 => None,
        input => {
            // With host functions, what the expression reads is narrower than `compiled.read`;
            // with a binding that hides a built-in, which the analysis takes for the built-in,
            // the input is read whole.
            let bound = match &bindings {
                Some(bound) if compiled.expression.hides_builtin(&bound.bindings) => {
                    Some(Cow::Owned(Read::Whole))
                }
                Some(bound) if bound.functions => Some(bound_read(&compiled, bound)),
                _ => None,
            };
            let read = bound.as_deref().unwrap_or(&compiled.read);
            Some(
                buffers::with_cached(input, |bytes| match bytes.get(..len) {
                    Some(text) => parse(text, read),
                    None => Err(invalid(
                        "input",
                        format!("{len} bytes of a buffer of {}", bytes.len()),
                    )),
                })
                .ok_or_else(|| unknown("buffer", input))??,
            )
        }
    };
    let input = match &document {
        Some(document) => Input::Document(document, &[]),
        None => Input::None,
    };
    run(
        &compiled,
        input,
        bindings.as_deref(),
        options.as_deref().unwrap_or(&DEFAULTS),
        format,
    )
}

/// The sets of host functions an expression keeps its reads for: an application has one, or
/// a few.
const BOUND_READS: usize = 4;

/// What `compiled` reads of its input when evaluated with `bound`, as `Expression::reads_with`
/// gives it: a call to a host function, which receives its arguments and nothing else, reads
/// them alone, where `compiled.read`, worked out with no bindings, takes it as reading its
/// context whole (roadmap 0.33 #12).
///
/// The analysis costs as much as parsing a few kilobytes, and depends on the bindings only by
/// the names and signatures of their functions ([`Bound::functions_key`]): the expression
/// keeps its answer for the first sets of functions it is evaluated with, which every thread
/// then reads with no lock and nothing written. Past those, the analysis runs at each
/// evaluation. The expressions first evaluated with the same bindings share their key.
fn bound_read<'c>(compiled: &'c Compiled, bound: &Bound) -> Cow<'c, Read> {
    let analyse = || {
        compiled
            .expression
            .reads_with(&bound.bindings)
            .input()
            .cloned()
            .unwrap_or_else(|| Read::Fields(Default::default()))
    };
    for kept in &compiled.bound {
        let (key, read) = kept.get_or_init(|| (bound.functions_key.clone(), analyse()));
        if Arc::ptr_eq(key, &bound.functions_key) || *key == bound.functions_key {
            return Cow::Borrowed(read);
        }
    }
    Cow::Owned(analyse())
}

/// Evaluates expression `expression` against document `document` with bindings `bindings` (0
/// for none) and options `options` (0 for the defaults), and replies with the result as JSON
/// text (`result` 0) or as values (`result` 1), or with the error.
pub fn evaluate_document(
    expression: u64,
    document: u64,
    bindings: u64,
    options: u64,
    result: u32,
) -> u64 {
    evaluate_document_into(expression, document, bindings, options, result, 0)
}

/// Evaluates as [`evaluate_document`] does, and replies into buffer `scratch` when the reply
/// fits (see [Replies](crate#replies)).
pub fn evaluate_document_into(
    expression: u64,
    document: u64,
    bindings: u64,
    options: u64,
    result: u32,
    scratch: u64,
) -> u64 {
    reply_into(
        Format::named(result).and_then(|format| {
            evaluate_on_document(expression, document, bindings, options, format)
        }),
        scratch,
    )
}

fn evaluate_on_document(
    expression: u64,
    document: u64,
    bindings: u64,
    options: u64,
    format: Format,
) -> Result<Vec<u8>, Vec<u8>> {
    let compiled = find_expression(expression)?;
    let bindings = find_bindings(bindings)?;
    let options = find_options(options)?;
    let document = documents::converted(document).map_err(not_named)?;
    run(
        &compiled,
        Input::Document(&document, &[]),
        bindings.as_deref(),
        options.as_deref().unwrap_or(&DEFAULTS),
        format,
    )
}

/// Evaluates expression `expression` against document `document` (0 for no input), as
/// [`evaluate_document`] does, with the documents that buffer `documents` lists bound to
/// variables too (0 for none; [`documents`] gives its form): each is the value of its name,
/// which takes the place of a variable or a host function of the same name in `bindings`, and a
/// later document the place of an earlier one of the same name. None is copied, as
/// `Expression::evaluate_document_with` binds them (ADR 0019). The buffer stays the caller's, and
/// may be `scratch`: it is read before the reply is written.
///
/// A list not in its form fails with `U2005`, and a document it lists that is unknown or freed
/// with `U2002`, after the handles of the other arguments were checked.
pub fn evaluate_document_with(
    expression: u64,
    document: u64,
    documents: u64,
    bindings: u64,
    options: u64,
    result: u32,
    scratch: u64,
) -> u64 {
    reply_into(
        Format::named(result).and_then(|format| {
            evaluate_on_documents(expression, document, documents, bindings, options, format)
        }),
        scratch,
    )
}

fn evaluate_on_documents(
    expression: u64,
    document: u64,
    listed: u64,
    bindings: u64,
    options: u64,
    format: Format,
) -> Result<Vec<u8>, Vec<u8>> {
    let compiled = find_expression(expression)?;
    let bindings = find_bindings(bindings)?;
    let options = find_options(options)?;
    // Converted before the list, so that an unknown input is reported first.
    let input = match document {
        0 => NO_DOCUMENT.with(Rc::clone),
        document => documents::converted(document).map_err(not_named)?,
    };
    let named = match listed {
        0 => Named::default(),
        // Copied out, so that the buffer is not held while the expression runs.
        listed => buffers::with_cached(listed, |bytes| documents::named(bytes))
            .ok_or_else(|| unknown("buffer", listed))?
            .map_err(not_named)?,
    };
    let variables = named.variables();
    run(
        &compiled,
        Input::Document(&input, &variables),
        bindings.as_deref(),
        options.as_deref().unwrap_or(&DEFAULTS),
        format,
    )
}

/// The error of a document that a call names and that cannot be evaluated against.
fn not_named(error: NotNamed) -> Vec<u8> {
    match error {
        NotNamed::Form(message) => invalid("documents", message),
        NotNamed::Unknown(handle) => unknown("document", handle),
        NotNamed::NotJson(message) => not_json(message),
        NotNamed::Limit(error) => failure(&error, ""),
    }
}

thread_local! {
    /// No input, for an evaluation on its variables alone.
    static NO_DOCUMENT: Rc<Document> = Rc::new(Document::undefined());
}

/// Evaluates expression `expression` against the host's own values, read through `reader`
/// ([`source`]), with bindings `bindings` (0 for none) and options `options` (0 for the
/// defaults), and replies with the result as JSON text (`result` 0) or as values (`result` 1),
/// or with the error. Buffer `input` holds
/// the input as a level of one value, and stays the caller's; `reader` is given `context` at
/// each call. In values, an array or object of the input that the result holds unchanged is
/// written as its number. A `reader` of 0 fails with `U2005`.
///
/// `input` may be the scratch buffer of [`evaluate_source_into`], and so may the levels the
/// reader returns: each is read before the reader is called again, and the reply is written
/// last ([`source`]).
pub fn evaluate_source(
    expression: u64,
    input: u64,
    reader: Option<Reader>,
    context: u64,
    bindings: u64,
    options: u64,
    result: u32,
) -> u64 {
    evaluate_source_into(
        expression, input, reader, context, bindings, options, result, 0,
    )
}

/// Evaluates as [`evaluate_source`] does, and replies into buffer `scratch` when the reply fits
/// (see [Replies](crate#replies)).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_source_into(
    expression: u64,
    input: u64,
    reader: Option<Reader>,
    context: u64,
    bindings: u64,
    options: u64,
    result: u32,
    scratch: u64,
) -> u64 {
    reply_into(
        Format::named(result).and_then(|format| {
            let compiled = find_expression(expression)?;
            let bindings = find_bindings(bindings)?;
            let options = find_options(options)?;
            known(input)?;
            let reader = reader.ok_or_else(|| invalid("reader", "no reader".into()))?;
            let host = Host::new(reader, context);
            run(
                &compiled,
                Input::Source(source::Input { host: &host, input }),
                bindings.as_deref(),
                options.as_deref().unwrap_or(&DEFAULTS),
                format,
            )
        }),
        scratch,
    )
}

/// The bindings of handle `bindings`, or `None` for 0, none.
pub(crate) fn find_bindings(bindings: u64) -> Result<Option<Found<Bound>>, Vec<u8>> {
    match bindings {
        0 => Ok(None),
        bindings => BINDINGS
            .cached(&FOUND_BINDINGS, bindings)
            .map(Some)
            .ok_or_else(|| unknown("bindings", bindings)),
    }
}

/// The options of handle `options`, or `None` for 0, the defaults.
pub(crate) fn find_options(options: u64) -> Result<Option<Found<Options>>, Vec<u8>> {
    match options {
        0 => Ok(None),
        options => OPTIONS
            .cached(&FOUND_OPTIONS, options)
            .map(Some)
            .ok_or_else(|| unknown("options", options)),
    }
}

/// The default options, shared by the evaluations given none.
pub(crate) static DEFAULTS: LazyLock<Options> = LazyLock::new(Options::default);

/// The input of an evaluation.
enum Input<'i> {
    None,
    /// A document, and the documents bound to variables, by name.
    Document(&'i Document, &'i [(&'i str, &'i Document)]),
    /// The host's values, read through its reader.
    Source(source::Input<'i>),
}

fn run(
    compiled: &Compiled,
    input: Input<'_>,
    bindings: Option<&Bound>,
    options: &Options,
    format: Format,
) -> Result<Vec<u8>, Vec<u8>> {
    match bindings {
        // The errors of the functions host functions call need the source for their offsets.
        Some(bound) if bound.functions => host::evaluating(&compiled.source, || {
            evaluate_with(compiled, input, &bound.bindings, options, format)
        }),
        Some(bound) => evaluate_with(compiled, input, &bound.bindings, options, format),
        None => evaluate_with(compiled, input, &NO_BINDINGS, options, format),
    }
}

/// The bindings of the evaluations given none.
pub(crate) static NO_BINDINGS: LazyLock<Bindings> = LazyLock::new(Bindings::new);

fn evaluate_with(
    compiled: &Compiled,
    input: Input<'_>,
    bindings: &Bindings,
    options: &Options,
    format: Format,
) -> Result<Vec<u8>, Vec<u8>> {
    let expression = &compiled.expression;
    let result = match format {
        Format::Json => match &input {
            Input::Document(document, variables) => {
                expression.evaluate_document_with(document, variables, bindings, options)
            }
            Input::None => expression.evaluate_with(None, bindings, options),
            Input::Source(source) => expression.evaluate_source(source, bindings, options),
        }
        .map(|value| {
            value.map(|value| {
                let reply = json_reply(&value);
                // It nests up to 1,000 levels (0.39 #40).
                jlens_core::drop_json(value);
                reply
            })
        }),
        Format::Values => {
            let mut encoder = match &input {
                Input::Source(source) => {
                    Encoder::with_input(vec![REPLY_VALUES], source.host.clone())
                }
                _ => Encoder::new(vec![REPLY_VALUES]),
            };
            let write = |output: Output<'_, '_>| {
                Ok(output
                    .write(&mut encoder)?
                    .map(|()| std::mem::take(&mut encoder.out)))
            };
            match &input {
                Input::Document(document, variables) => expression
                    .evaluate_document_with_to(document, variables, bindings, options, write),
                Input::None => expression.evaluate_source_to(&NoInput, bindings, options, write),
                Input::Source(source) => {
                    expression.evaluate_source_to(source, bindings, options, write)
                }
            }
        }
    };
    Ok(result
        .map_err(|e| failure(&e, &compiled.source))?
        .unwrap_or_else(|| vec![REPLY_UNDEFINED]))
}

/// No input: an evaluation of [`evaluate`] given none.
struct NoInput;

impl Source<'_> for NoInput {
    fn read(&self, _sink: &mut Sink<'_, '_>) -> Result<(), String> {
        Ok(())
    }
}

/// Parses JSON text for the fields `read` names; text that is not UTF-8 is not JSON either
/// (RFC 8259).
fn parse(bytes: &[u8], read: &Read) -> Result<Document, Vec<u8>> {
    let text = std::str::from_utf8(bytes).map_err(|e| not_json(e.to_string()))?;
    Document::parse_cut(text, read).map_err(|e| not_json(e.to_string()))
}

/// The reply of a panic caught at an export: a `U2004` error with the panic's message.
pub fn panicked(payload: Box<dyn Any + Send>) -> u64 {
    let message = match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(message) => (*message).to_owned(),
            Err(_) => "a panic".to_owned(),
        },
    };
    buffers::insert(failure(&Error::new("U2004").with("message", message), ""))
}

pub(crate) fn reply(reply: Result<Vec<u8>, Vec<u8>>) -> u64 {
    buffers::insert(reply.unwrap_or_else(|error| error))
}

/// Writes `reply` at the start of buffer `scratch` when it fits, and returns its length in the
/// high half, the low half 0, which no handle has. Otherwise, or when `scratch` is 0 or unknown,
/// stores it in a buffer of its own and returns that buffer's handle, as [`reply`] does.
pub(crate) fn reply_into(reply: Result<Vec<u8>, Vec<u8>>, scratch: u64) -> u64 {
    let reply = reply.unwrap_or_else(|error| error);
    if scratch != 0
        && let Ok(len) = u32::try_from(reply.len())
        && buffers::with_cached(scratch, |bytes| match bytes.get_mut(..reply.len()) {
            Some(start) => {
                start.copy_from_slice(&reply);
                true
            }
            None => false,
        }) == Some(true)
    {
        return u64::from(len) << 32;
    }
    buffers::insert(reply)
}

/// The reply holding `handle`, or the `U1001` error when its table was full.
pub(crate) fn handle_reply(handle: Option<u64>) -> Result<Vec<u8>, Vec<u8>> {
    let handle = handle.ok_or_else(full)?;
    let mut reply = vec![REPLY_HANDLE];
    reply.extend_from_slice(&handle.to_le_bytes());
    Ok(reply)
}

/// The reply holding `value` as compact JSON text.
pub(crate) fn json_reply(value: &Value) -> Vec<u8> {
    let text = jlens_core::format_json(value, false);
    let mut reply = Vec::with_capacity(1 + text.len());
    reply.push(REPLY_JSON);
    reply.extend_from_slice(text.as_bytes());
    reply
}

/// The `U2001` reply for input that is not JSON.
pub(crate) fn not_json(message: String) -> Vec<u8> {
    failure(&Error::new("U2001").with("message", message), "")
}

/// The `U2005` reply for an argument that is not in its form, `kind` its token (the crate's
/// documentation lists them).
pub(crate) fn invalid(kind: &str, message: String) -> Vec<u8> {
    failure(
        &Error::new("U2005")
            .with("token", kind)
            .with("message", message),
        "",
    )
}

/// Fails for a handle that names no live buffer: asked before what the call's handles hold is
/// read, so that an unknown one is always `U2002`.
pub(crate) fn known(buffer: u64) -> Result<(), Vec<u8>> {
    match buffers::is_live(buffer) {
        true => Ok(()),
        false => Err(unknown("buffer", buffer)),
    }
}

/// The `U2002` reply for a handle that names no live object of its `kind`.
pub(crate) fn unknown(kind: &str, handle: u64) -> Vec<u8> {
    failure(
        &Error::new("U2002")
            .with("token", kind)
            .with("value", handle),
        "",
    )
}

/// The `U1001` reply for a table of handles that is full.
fn full() -> Vec<u8> {
    failure(
        &Error::new("U1001").with("message", "Too many live objects in the C API"),
        "",
    )
}

/// The reply of an error, its offsets converted to UTF-16 against `source`, the expression's.
pub(crate) fn failure(error: &Error, source: &str) -> Vec<u8> {
    let mut reply = vec![REPLY_ERROR];
    reply.extend_from_slice(envelope(error, source, None).as_bytes());
    reply
}

/// The envelope of an error as JSON text, its offsets converted to UTF-16 against `source`, with
/// a `failure` when `failure` is given ([`host::call`]). A host function's exception is named by
/// its `hostException` ([`host`]). The error's value is written from the error, not copied: it
/// nests up to 1,000 levels, which a copy would be dropped by recursion with (0.39 #40).
pub(crate) fn envelope(error: &Error, source: &str, failure: Option<u64>) -> String {
    let mut envelope = Map::new();
    envelope.insert("code".into(), error.code().into());
    envelope.insert("message".into(), error.message().into());
    if let Some(position) = error.position() {
        envelope.insert("position".into(), position.into());
    }
    if let Some(span) = error.span() {
        envelope.insert("start".into(), utf16(source, span.start).into());
        envelope.insert("end".into(), utf16(source, span.end).into());
    }
    if let Some(token) = error.token() {
        envelope.insert("token".into(), token.into());
    }
    if let Some(failure) = failure {
        envelope.insert("failure".into(), failure.into());
    }
    // An object with a code and a message: its text ends with its closing brace.
    let mut text = jlens_core::format_json(&Value::Object(envelope), false);
    text.pop();
    for (name, value) in [
        ("value", error.value()),
        ("hostException", error.detail("hostException")),
    ] {
        if let Some(value) = value {
            text.push_str(",\"");
            text.push_str(name);
            text.push_str("\":");
            text.push_str(&jlens_core::format_json(value, false));
        }
    }
    text.push('}');
    text
}

/// The offset in UTF-16 code units of byte offset `byte` of `text`.
fn utf16(text: &str, byte: usize) -> usize {
    text.char_indices()
        .take_while(|&(at, _)| at < byte)
        .map(|(_, c)| c.len_utf16())
        .sum()
}

#[cfg(test)]
mod tests {
    use std::sync::{Barrier, Weak};

    use super::*;

    /// The handle that `export` replies, given a buffer that holds `text`.
    fn made(text: &str, export: impl FnOnce(u64) -> u64) -> u64 {
        let buffer = buffers::insert(text.as_bytes().to_vec());
        let reply = buffers::take(export(buffer)).expect("a reply");
        assert_eq!(reply[0], REPLY_HANDLE, "{text}");
        assert_eq!(buffers::free(buffer), 1);
        u64::from_le_bytes(reply[1..].try_into().unwrap())
    }

    /// The object of `handle` in `table`, to see when it is dropped.
    fn seen<T>(table: &Table<T>, handle: u64) -> Weak<T> {
        Arc::downgrade(&table.get(handle).expect("live"))
    }

    #[test]
    fn what_an_idle_thread_used_is_dropped_when_it_is_freed() {
        // Each kind has a cache of its own in the thread, which held it until the thread's next
        // call (0.40 #73).
        let expression = made("1", compile);
        let bindings = made("[]", |functions| host::bindings_new(functions, 0, None, 0));
        let options = made(r#"{"maxDepth": 10}"#, options_new);
        let compiled = seen(&EXPRESSIONS, expression);
        let bound = seen(&BINDINGS, bindings);
        let limits = seen(&OPTIONS, options);
        let step = Barrier::new(2);
        // What a step sees is looked at when the thread has ended, as a panic between two steps
        // would leave the other waiting.
        std::thread::scope(|scope| {
            let idle = scope.spawn(|| {
                let replies: Vec<_> = (0..3)
                    .map(|_| evaluate_into(expression, 0, 0, bindings, options, 0, 0))
                    .map(|reply| buffers::take(reply).unwrap())
                    .collect();
                let used = found();
                step.wait();
                // Idle while the other thread frees them and looks.
                step.wait();
                (replies, used, found())
            });
            step.wait();
            let freed = [
                expression_free(expression),
                host::bindings_free(bindings),
                options_free(options),
            ];
            let held = [
                compiled.strong_count(),
                bound.strong_count(),
                limits.strong_count(),
            ];
            step.wait();
            let (replies, used, since) = idle.join().unwrap();
            assert_eq!(replies, vec![vec![REPLY_JSON, b'1']; 3]);
            assert_eq!([used, since], [[1, 1, 1]; 2], "no call since");
            assert_eq!(freed, [1; 3]);
            assert_eq!(held, [0; 3], "the expression, the bindings, the options");
        });
    }
}
