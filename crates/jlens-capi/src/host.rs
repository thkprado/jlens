//! Bindings, and host functions written in the host's language (ADR 0006, ADR 0011; 0.25 #7).
//!
//! Bindings are made once ([`bindings_new`]): variables, written as values ([`crate::values`]),
//! and host functions, each with a name and an arity or a signature. An evaluation takes their
//! handle. A host function is a call back into the host:
//!
//! ```text
//! function(context, index, frame, area, area_len, arguments_len) -> reply_len
//! ```
//!
//! with `context` as the bindings were given it, `index` the function's place in the bindings'
//! list, `frame` the number of this call, and `area` the address of the call's area, `area_len`
//! bytes that are Rust's and that the host reads and writes until the function returns. The
//! area's first `arguments_len` bytes are the arguments: an `ARRAY` of values, in which an
//! undefined argument is `UNDEFINED` and a function `FUNCTION` with its arity. The host writes
//! its reply at the start of the area and returns the reply's length, 0 for none; for a reply
//! longer than the area, [`area`] makes the area larger first, and tells where it is then. The
//! reply:
//!
//! - [`REPLY_UNDEFINED`]: the result is undefined;
//! - [`REPLY_VALUES`] then one value: the result;
//! - [`REPLY_ERROR`] then a JSON object: the function failed. With `failure`, a number that
//!   [`call`] gave, the error is that call's, let through, when it is one of the last eight of
//!   its evaluation: a host that keeps one for later gives the rest too (0.38 #7). A failure is
//!   taken only by the evaluation it belongs to, whose source its offsets are in: from a host
//!   function of another evaluation, nested in it, the reply is read as if it had no `failure`
//!   (0.39 #26). Otherwise it is an error of `code`, with `message` and `token` when they are
//!   given. `exception` is a number the host gives the exception it keeps, which the error's
//!   envelope carries back as `hostException`, that of the evaluation or of the [`call`] it
//!   comes to first, so that the host can throw it again. An evaluation has one error on its
//!   way at a time, so the host keeps one exception.
//!
//! While the function runs, it can call a function among its arguments with [`call`], given
//! `frame` and the argument's index, from the same thread only: the core's handle borrows the
//! call (ADR 0011), so each call is published in a frame of a scoped thread-local, found by its
//! number. Once the function has returned, or from another thread, the frame is gone, and the
//! call fails with `U1005`. The arguments of such a call, and its reply, go at the start of
//! the area too.
//!
//! A call's area is its thread's: nothing a host function's call reads or writes goes through
//! the table of buffers, whose lock every thread shares, and the host crosses into Rust only
//! for what does not fit the area (0.40 #47). Before, the arguments and the reply were each a
//! buffer by handle, made and freed at each call: seven locks of that table a call, at which
//! more threads than processors waited for one another.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use jlens_core::output::Builder;
use jlens_core::{Bindings, Error, FromObject, HostCall, HostFunction};
use scoped_tls_hkt::scoped_thread_local;
use serde::Deserialize;
use serde_json::Value;

use crate::api::{envelope, failure, handle_reply, invalid, known, reply, unknown};
use crate::handles::Table;
use crate::owned::Owned;
use crate::values::{Decoder, Encoder, FUNCTION, OBJECT, UNDEFINED, drop_arguments};
use crate::{REPLY_ERROR, REPLY_UNDEFINED, REPLY_VALUES, buffers};

/// The host's function that runs its host functions (see the [module](self) documentation).
pub type Function = extern "C" fn(
    context: u64,
    index: u32,
    frame: u64,
    area: usize,
    area_len: usize,
    arguments_len: usize,
) -> u64;

/// The bytes of a call's area, when its arguments need no more: a reply of a few values fits.
const AREA: usize = 4096;

/// The most bytes of an area, or of the arguments as written, that a thread keeps for its next
/// call.
const KEPT: usize = 64 * 1024;

/// How many of the errors that [`call`] gave an evaluation keeps, the last ones. A host function
/// may catch one and let it through later, after others: the error of what it tried first, say.
/// All were kept, whatever became of them: 400,000 that a host function caught took 224 MB (0.41
/// #15). One that is forgotten is the host function's own, as any exception that it throws.
const FAILURES: usize = 8;

thread_local! {
    /// What this thread's last call of a host function wrote its arguments in, and its area,
    /// for the next call: a call inside a call finds none, and makes its own.
    static SPARE: Cell<(Vec<u8>, Vec<u8>)> = const { Cell::new((Vec::new(), Vec::new())) };
}

/// The live bindings. `Bindings` is `Send` and `Sync`: one serves every thread.
pub(crate) static BINDINGS: Table<Bound> = Table::new();

/// Bindings, and whether they hold host functions.
pub(crate) struct Bound {
    pub(crate) bindings: Bindings,
    pub(crate) functions: bool,
    /// The names and signatures of the host functions, in their order: all that what an
    /// expression reads depends on in its bindings, so two bindings with the same key share an
    /// expression's reads.
    pub(crate) functions_key: Arc<str>,
}

/// A host function, as [`bindings_new`] reads it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    name: String,
    #[serde(default)]
    arity: usize,
    signature: Option<String>,
}

/// Makes bindings of the host functions in buffer `functions` (0 for none), a JSON array of
/// objects with a `name`, and an `arity` or a `signature`, and of the variables in buffer
/// `variables` (0 for none), an `OBJECT` of values. The functions are run by `function`, given
/// `context`, and are marked as not reading the context of their call. Replies with the
/// bindings' handle or the error: a signature's (`S0401`, `S0402`), or `U2005` for functions or
/// variables not in their form, or functions with no `function`.
pub fn bindings_new(
    functions: u64,
    variables: u64,
    function: Option<Function>,
    context: u64,
) -> u64 {
    reply(make(functions, variables, function, context))
}

fn make(
    functions: u64,
    variables: u64,
    function: Option<Function>,
    context: u64,
) -> Result<Vec<u8>, Vec<u8>> {
    // The handles are checked before what they hold, so that an unknown one is always `U2002`.
    for buffer in [functions, variables] {
        if buffer != 0 {
            known(buffer)?;
        }
    }
    let specs: Vec<FromObject<Spec>> = match functions {
        0 => Vec::new(),
        functions => buffers::with(functions, |bytes| serde_json::from_slice(bytes))
            .ok_or_else(|| unknown("buffer", functions))?
            .map_err(|e| invalid("functions", e.to_string()))?,
    };
    let variables = match variables {
        0 => None,
        variables => Some(
            // The wrapping object is no level of the variables (0.39 #47).
            buffers::with(variables, |bytes| Decoder::new(bytes).last_fields())
                .ok_or_else(|| unknown("buffer", variables))?,
        ),
    };
    let mut bindings = Bindings::new();
    match variables.transpose().map_err(|e| failure(&e, ""))? {
        Some(Some(fields)) => {
            for (name, value) in fields {
                bindings = bindings.var(name, value);
            }
        }
        Some(None) => {
            return Err(invalid(
                "variables",
                format!("not an object (tag {OBJECT})"),
            ));
        }
        None => {}
    }
    let functions = !specs.is_empty();
    // As JSON, so that no two lists of names and signatures give one text.
    let functions_key: Arc<str> = serde_json::to_string(
        &specs
            .iter()
            .map(|FromObject(spec)| (&spec.name, &spec.signature))
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default()
    .into();
    if functions && function.is_none() {
        return Err(invalid("functions", "no function to run them".into()));
    }
    for (index, FromObject(spec)) in specs.into_iter().enumerate() {
        let Some(function) = function else { break };
        let index = u32::try_from(index).map_err(|_| invalid("functions", "too many".into()))?;
        let name = spec.name.clone();
        let imp = move |call: &HostCall<'_>| run(function, context, index, &name, call);
        let host = match &spec.signature {
            Some(signature) => HostFunction::from_call_with_signature(signature, imp)
                .map_err(|e| failure(&e, signature))?,
            None => HostFunction::from_call(spec.arity, imp),
        };
        bindings = bindings.function(spec.name, host.without_input());
    }
    handle_reply(BINDINGS.insert(Bound {
        bindings,
        functions,
        functions_key,
    }))
}

/// Frees bindings: 1 when they were live, 0 for an unknown or freed handle. An evaluation keeps
/// them until it returns, as `expression_free` says.
pub fn bindings_free(bindings: u64) -> u32 {
    let freed = BINDINGS.remove(bindings);
    let live = freed.is_some();
    drop(freed);
    crate::api::sweep_if_freed();
    u32::from(live)
}

/// A call of a host function in progress, published for the functions it receives.
struct Frame<'a> {
    id: u64,
    call: &'a HostCall<'a>,
    /// The call's area (see the [module](self) documentation).
    area: &'a RefCell<Vec<u8>>,
    /// The evaluation the call is made in.
    evaluation: &'a Evaluation<'a>,
    /// The call this one runs in, if any: a function of an outer call may still be called.
    parent: Option<&'a Frame<'a>>,
}

scoped_thread_local!(static FRAME: for<'a> &'a Frame<'a>);
scoped_thread_local!(static EVALUATION: for<'a> &'a Evaluation<'a>);

/// An evaluation with host functions.
struct Evaluation<'a> {
    /// The source of its expression, for the offsets of errors.
    source: &'a str,
    /// The last [`FAILURES`] errors of the functions its host functions called with [`call`], by
    /// number: one that its host function lets through comes back as its number.
    failures: RefCell<VecDeque<(u64, Error)>>,
}

impl<'a> Evaluation<'a> {
    fn new(source: &'a str) -> Self {
        Evaluation {
            source,
            failures: RefCell::default(),
        }
    }

    /// Keeps `error`, the last one, by `number`.
    fn keep(&self, number: u64, error: Error) {
        let mut failures = self.failures.borrow_mut();
        if failures.len() == FAILURES {
            failures.pop_front();
        }
        failures.push_back((number, error));
    }

    /// The error kept by `number`, unless it is forgotten.
    fn kept(&self, number: u64) -> Option<Error> {
        let failures = self.failures.borrow();
        let kept = failures.iter().rev().find(|(n, _)| *n == number);
        kept.map(|(_, error)| error.clone())
    }
}

/// Numbers the frames, and the failures of [`call`], from 1.
static NUMBERS: AtomicU64 = AtomicU64::new(1);

/// Runs `evaluation` of the expression `source`, which the errors of [`call`] are offsets in.
pub(crate) fn evaluating<R>(source: &str, evaluation: impl FnOnce() -> R) -> R {
    EVALUATION.set(&Evaluation::new(source), evaluation)
}

/// Calls host function `index` of the bindings made with `context`.
fn run(
    function: Function,
    context: u64,
    index: u32,
    name: &str,
    call: &HostCall<'_>,
) -> jlens_core::Result<Option<Value>> {
    let (mut written, mut area) = SPARE.take();
    written.clear();
    // Written as they are read, with no `serde_json::Value` between, which takes 72 bytes for
    // each number (0.41 #15).
    let mut encoder = Encoder::new(written);
    let count = call.arguments();
    let mut array = encoder.array(count);
    for index in 0..count {
        match call.function(index) {
            Some(callable) => {
                encoder.out.push(FUNCTION);
                encoder.count(callable.arity());
            }
            None => {
                if call.argument_to(index, &mut encoder)?.is_none() {
                    encoder.out.push(UNDEFINED);
                }
            }
        }
        encoder.push(&mut array, ());
    }
    encoder.end_array(array);
    let mut written = encoder.out;
    let arguments = written.len();
    if arguments > area.len().max(AREA) {
        // The bytes as written are the area: a copy would take as many again.
        std::mem::swap(&mut written, &mut area);
    } else {
        if area.len() < AREA {
            area.resize(AREA, 0);
        }
        area[..arguments].copy_from_slice(&written);
    }
    let area = RefCell::new(area);
    let (address, room) = {
        let mut bytes = area.borrow_mut();
        (bytes.as_mut_ptr().expose_provenance(), bytes.len())
    };
    let id = NUMBERS.fetch_add(1, Ordering::Relaxed);
    let replied = framed(id, call, &area, || {
        crate::upcall(|| function(context, index, id, address, room, arguments))
    });
    let area = area.into_inner();
    let result = match replied {
        Some(len) => {
            let reply = usize::try_from(len).ok().and_then(|len| area.get(..len));
            read_reply(reply, name)
        }
        None => Err(Error::new("U1001").with(
            "message",
            crate::no_room(&format!("to call the host function ${name}")),
        )),
    };
    if written.capacity() <= KEPT && area.capacity() <= KEPT {
        SPARE.set((written, area));
    }
    result
}

/// Runs `f` with the frame of call `id`, whose area is `area`, published.
fn framed<R>(id: u64, call: &HostCall<'_>, area: &RefCell<Vec<u8>>, f: impl FnOnce() -> R) -> R {
    let in_evaluation = |evaluation: &Evaluation<'_>| {
        let enter = |parent: Option<&Frame<'_>>| {
            let frame = Frame {
                id,
                call,
                area,
                evaluation,
                parent,
            };
            FRAME.set(&frame, f)
        };
        if FRAME.is_set() {
            FRAME.with(|parent| enter(Some(parent)))
        } else {
            enter(None)
        }
    };
    if EVALUATION.is_set() {
        EVALUATION.with(in_evaluation)
    } else {
        in_evaluation(&Evaluation::new(""))
    }
}

/// The result of a host function, from its `reply`: none when it gave a length past its call's
/// area.
fn read_reply(reply: Option<&[u8]>, name: &str) -> jlens_core::Result<Option<Value>> {
    let invalid = |message: &str| {
        Error::new("U2005")
            .with("token", "reply")
            .with("message", format!("the host function ${name} {message}"))
    };
    let bytes = reply.ok_or_else(|| invalid("gave a reply longer than its call's area"))?;
    match bytes.split_first() {
        None => Err(invalid("gave no reply")),
        Some((&REPLY_UNDEFINED, [])) => Ok(None),
        Some((&REPLY_VALUES, values)) => Decoder::new(values).last_value().map(Some),
        Some((&REPLY_ERROR, envelope)) => {
            let envelope = Owned::read(envelope)
                .map_err(|e| invalid(&format!("failed with an error not in its form: {e}")))?;
            Err(host_error(&envelope.0))
        }
        _ => Err(invalid("gave a reply not in its form")),
    }
}

/// The error a host function failed with.
fn host_error(envelope: &Value) -> Error {
    let text = |name: &str| envelope.get(name).and_then(Value::as_str);
    let failure = envelope
        .get("failure")
        .and_then(Value::as_u64)
        .filter(|_| EVALUATION.is_set())
        .and_then(|number| EVALUATION.with(|evaluation| evaluation.kept(number)));
    let mut error = failure.unwrap_or_else(|| {
        let mut error = Error::new(text("code").unwrap_or("Exception"));
        for detail in ["message", "token"] {
            if let Some(value) = text(detail) {
                error = error.with(detail, value);
            }
        }
        error
    });
    if let Some(exception) = envelope.get("exception").and_then(Value::as_u64) {
        error = error.with("hostException", exception);
    }
    error
}

/// Runs `f` on the area of the host function's call `frame`, while that call runs on this
/// thread: what a host written in Rust reads and writes it through, as the tests' is, which
/// has the area's address and no way to use it without `unsafe`. `None` for a call that is not
/// in progress on this thread, or whose area `f` itself is running on.
pub fn with_area<R>(frame: u64, f: impl FnOnce(&mut Vec<u8>) -> R) -> Option<R> {
    if !FRAME.is_set() {
        return None;
    }
    FRAME.with(|mut found| {
        while found.id != frame {
            found = found.parent?;
        }
        found
            .area
            .try_borrow_mut()
            .ok()
            .map(|mut area| f(&mut area))
    })
}

/// Makes `area` at least `len` bytes, the bytes it holds kept: `false` when it cannot be.
fn grown(area: &mut Vec<u8>, len: usize) -> bool {
    if area.len() < len {
        if area.try_reserve_exact(len - area.len()).is_err() {
            return false;
        }
        area.resize(len, 0);
    }
    true
}

/// The address of the area of the host function's call `frame`, made at least `len` bytes
/// first, the bytes it held kept: where the host writes a reply, or the arguments of a
/// [`call`], that the area was too small for, and where it reads a call's reply that was. The
/// address is valid until the next call of this function or of [`call`] for the frame, or
/// until the host function returns. 0 for a call that is not in progress on this thread, or
/// when the area cannot be made that large.
pub fn area(frame: u64, len: usize) -> usize {
    with_area(frame, |area| match grown(area, len) {
        true => area.as_mut_ptr().expose_provenance(),
        false => 0,
    })
    .unwrap_or(0)
}

/// Calls argument `index`, a function, of the host function's call `frame`, with the arguments
/// in the first `arguments` bytes of that call's area (0 for none), an `ARRAY` of values and
/// `UNDEFINED`s. Replies with the result as values, or the error, whose envelope has a
/// `failure`, the number to reply with when the host function lets the error through. The
/// reply is written at the start of the call's area, made larger when the reply needs it
/// ([`area`] tells where it is then), and its length returned in the high 32 bits, the low 32
/// bits 0, which no handle has, as an evaluation replies into its scratch buffer. A call after
/// the host function returned, or from another thread, fails with `U1005`, in a buffer of its
/// own, by handle, as there is no area; an argument that is not a function fails with `U2005`.
pub fn call(frame: u64, index: u32, arguments: u64) -> u64 {
    let mut replied = call_in(frame, index, arguments).unwrap_or_else(|error| error);
    let written = u32::try_from(replied.len()).ok().filter(|&len| {
        let place = |area: &mut Vec<u8>| match area.get_mut(..len as usize) {
            Some(start) => start.copy_from_slice(&replied),
            // The reply's bytes are the area: a copy would take as many again.
            None => *area = std::mem::take(&mut replied),
        };
        with_area(frame, place).is_some()
    });
    match written {
        Some(len) => u64::from(len) << 32,
        None => reply(Ok(replied)),
    }
}

fn call_in(frame: u64, index: u32, arguments: u64) -> Result<Vec<u8>, Vec<u8>> {
    let args = arguments_in(frame, arguments)?;
    let reply = call_with(frame, index, &args);
    // Each nests up to 1,000 levels (0.39 #40).
    drop_arguments(args);
    reply
}

/// The arguments in the first `len` bytes of the area of call `frame`, none for 0.
fn arguments_in(frame: u64, len: u64) -> Result<Vec<Option<Value>>, Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    with_area(frame, |area| {
        let bytes = usize::try_from(len).ok().and_then(|len| area.get(..len));
        bytes.map(|bytes| Decoder::new(bytes).last_arguments())
    })
    .ok_or_else(|| failure(&Error::new("U1005"), ""))?
    .ok_or_else(|| invalid("values", "arguments longer than the call's area".into()))?
    .map_err(|e| failure(&e, ""))
}

fn call_with(frame: u64, index: u32, args: &[Option<Value>]) -> Result<Vec<u8>, Vec<u8>> {
    let expired = || failure(&Error::new("U1005"), "");
    if !FRAME.is_set() {
        return Err(expired());
    }
    FRAME.with(|mut found| {
        while found.id != frame {
            found = found.parent.ok_or_else(expired)?;
        }
        let callable = found
            .call
            .function(index as usize)
            .ok_or_else(|| invalid("function", format!("argument {index} is not a function")))?;
        // The function runs in the evaluation of its frame, which the host calls it makes take
        // for their errors' offsets and failures, not one nested since.
        let evaluation = found.evaluation;
        let mut encoder = Encoder::new(vec![REPLY_VALUES]);
        match EVALUATION.set(evaluation, || callable.call_to(args, &mut encoder)) {
            Ok(None) => Ok(vec![REPLY_UNDEFINED]),
            Ok(Some(())) => Ok(encoder.out),
            Err(error) => {
                let number = NUMBERS.fetch_add(1, Ordering::Relaxed);
                let envelope = envelope(&error, evaluation.source, Some(number));
                evaluation.keep(number, error);
                let mut reply = vec![REPLY_ERROR];
                reply.extend_from_slice(envelope.as_bytes());
                Err(reply)
            }
        }
    })
}
