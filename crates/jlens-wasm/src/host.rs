//! JavaScript functions as host functions (see ADR 0006).
//!
//! A `HostFunction` must be `Send + Sync`, and a JavaScript function is neither. So the functions
//! of an evaluation are kept in a registry local to the thread, in a frame that lives as long as
//! the evaluation's [`Scope`], and the host functions refer to them by index. Frames form a
//! stack, because a JavaScript function can itself evaluate an expression.
//!
//! An exception thrown by a JavaScript function is kept in the frame too, and the error that
//! stops the evaluation refers to it (detail `hostException`), so that the evaluation can
//! rethrow the original exception. An evaluation has one error on its way at a time, so only the
//! last exception is kept. So is what the last level of the input that could not be read threw
//! (`source.rs`), which a function given to a JavaScript function throws too, as `evaluate`
//! does.
//!
//! A JSONata function among the arguments reaches the JavaScript function as a JavaScript
//! function that calls it (ADR 0011). It borrows the call, so it ends with it: `jlensCall`
//! (`engine.rs`) ends it as the JavaScript function returns or throws, before any Rust runs, and
//! from then on it throws `U1005`.

use std::cell::RefCell;
use std::rc::Rc;

use jlens_core::{Callable, Error, HostCall, HostFunction, drop_json};
use serde_json::Value;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;

use crate::convert::{enter, from_js, js_error, locate};
use crate::engine::{self, Entry};
use crate::output::JsBuilder;
use jlens_core::Offsets;

/// The detail of an error that refers to the exception kept in the frame, by its number.
const EXCEPTION: &str = "hostException";

/// How many of the errors thrown by the functions given to JavaScript functions an evaluation
/// keeps, the last ones: a JavaScript function may catch one and throw it later, after others. All
/// were kept, though they were caught, and each exception compared with them: 32,000 took 8 s
/// (0.41 #15). One that is forgotten is the JavaScript function's own, as any exception that it
/// throws.
const FAILURES: usize = 8;

/// The largest arity a function's `length` gives, the most parameters V8 lets a function
/// declare: a partial application (`$f(?)`) holds a place for each.
const MAX_ARITY: f64 = 65_535.0;

/// The closure behind the JavaScript function given for a JSONata function.
type Body<'a> = dyn Fn(js_sys::Array) -> Result<JsValue, JsValue> + 'a;

struct Frame {
    functions: Vec<js_sys::Function>,
    /// How many exceptions were kept, the number of the last one.
    number: u64,
    /// The last exception that a JavaScript function threw.
    raised: Option<Raised>,
    /// The last [`FAILURES`] exceptions thrown by the functions given to JavaScript functions, so
    /// that one let through keeps its error.
    failures: Vec<Failure>,
    /// The offsets of the expression, for the errors those functions throw.
    offsets: Rc<Offsets>,
    /// What the last level of the input that could not be read threw, if it threw anything.
    input: Option<JsValue>,
}

/// An exception that a JavaScript function threw.
#[derive(Clone)]
struct Raised {
    exception: JsValue,
    /// The message of the `JlensError` of an error of the evaluation's own, let through.
    own: Option<String>,
}

/// An exception that a function given to a JavaScript function threw, and the error it stands
/// for.
struct Failure {
    exception: JsValue,
    error: Error,
    /// Whether it is the `JlensError` of an error of the evaluation's own: not an exception that
    /// another JavaScript function, or a level of the input, threw.
    own: bool,
}

thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// Runs `f` on a frame of the registry: `None` for one that is gone, which only an exception
/// thrown through Rust, whose destructors it skipped, could ask for. No JavaScript runs in `f`:
/// thrown through Rust, its exception would leave the registry borrowed, failing every later
/// evaluation.
fn with_frame<R>(frame: usize, f: impl FnOnce(&mut Frame) -> R) -> Option<R> {
    FRAMES.with(|frames| frames.borrow_mut().get_mut(frame).map(f))
}

/// The JavaScript functions of one evaluation. Dropping it releases them.
pub struct Scope {
    frame: usize,
    entry: Entry,
}

impl Scope {
    /// A scope for an evaluation of the expression whose offsets are `offsets`. Fails with
    /// `D1011` when the stack is close to exhaustion, as in a host function that evaluates an
    /// expression that calls it, before the evaluation holds anything.
    pub fn enter(offsets: &Rc<Offsets>) -> Result<Scope, JsValue> {
        match Entry::new() {
            Some(entry) => Ok(Scope::within(entry, offsets)),
            None => Err(js_error(&Error::new("D1011"), offsets)),
        }
    }

    /// A scope for a call that reads the functions of the bindings and does not evaluate. Fails as
    /// [`Scope::enter`] does.
    pub fn aside(offsets: &Rc<Offsets>) -> Result<Scope, JsValue> {
        Ok(Scope::within(enter()?, offsets))
    }

    fn within(entry: Entry, offsets: &Rc<Offsets>) -> Scope {
        FRAMES.with(|frames| {
            let mut frames = frames.borrow_mut();
            frames.push(Frame {
                functions: Vec::new(),
                number: 0,
                raised: None,
                failures: Vec::new(),
                offsets: offsets.clone(),
                input: None,
            });
            Scope {
                frame: frames.len() - 1,
                entry,
            }
        })
    }

    /// A host function that calls `function`, bound as `$name`. Without a signature, its arity
    /// is the function's `length`, at most [`MAX_ARITY`] (`Infinity` included; `NaN` is 0),
    /// read with `Reflect.get`: the exception of a getter is
    /// returned, not thrown through Rust. It is marked as not reading the context of its call,
    /// which a JavaScript function cannot read (`this` is `undefined`), for `Expression.reads`.
    pub fn function(
        &self,
        name: &str,
        function: &js_sys::Function,
        signature: Option<&str>,
    ) -> Result<HostFunction, JsValue> {
        let arity = match signature {
            Some(_) => 0,
            None => js_sys::Reflect::get(function, &JsValue::from_str("length"))?
                .as_f64()
                .filter(|n| *n >= 0.0)
                .map_or(0, |n| n.min(MAX_ARITY) as usize),
        };
        let index = with_frame(self.frame, |frame| {
            frame.functions.push(function.clone());
            frame.functions.len() - 1
        })
        .unwrap_or_default();
        let (frame, name) = (self.frame, name.to_owned());
        let imp = move |host: &HostCall<'_>| call(frame, index, &name, host);
        let function = match signature {
            Some(signature) => HostFunction::from_call_with_signature(signature, imp)
                .map_err(|e| crate::convert::type_error(&e.to_string()))?,
            None => HostFunction::from_call(arity, imp),
        };
        Ok(function.without_input())
    }

    /// The JavaScript exception that caused `err`, if a function of this scope threw it, with
    /// the place of the call when it has none ([`locate`]).
    pub fn exception(&self, err: &Error) -> Option<JsValue> {
        let (Raised { exception, own }, offsets) = raised(self.frame, err)?;
        Some(locate(exception, own.as_deref(), err, &offsets))
    }

    /// The exception that stopped the evaluation, when `err` is the failure of a level of the
    /// input.
    pub fn input_exception(&self, err: &Error) -> Option<JsValue> {
        input_exception(self.frame, err)
    }

    /// The scope's frame, which a [`JsSource`](crate::source::JsSource) keeps its exception in.
    pub(crate) fn frame(&self) -> usize {
        self.frame
    }

    /// Whether what ran in this scope, with no other entered since, found the stack short.
    pub(crate) fn ran_short(&self) -> bool {
        self.entry.ran_short()
    }
}

/// Keeps what a level of the input of `frame`'s evaluation that cannot be read threw, `None`
/// when jlens refused it. The evaluation went past the levels before it that could not be read
/// (one that `$distinct` reads in case it tells items apart): the first exception was kept, and
/// thrown for the error of another level (0.41 #15).
pub(crate) fn keep_input_exception(frame: usize, e: Option<JsValue>) {
    let before = with_frame(frame, |frame| std::mem::replace(&mut frame.input, e));
    drop(before);
}

/// The exception that a function of `frame`'s evaluation threw for `err`, and the offsets of the
/// expression; `None` when no function did.
fn raised(frame: usize, err: &Error) -> Option<(Raised, Rc<Offsets>)> {
    let number = err.detail(EXCEPTION)?.as_u64()?;
    with_frame(frame, |frame| {
        let raised = frame.raised.clone().filter(|_| frame.number == number)?;
        Some((raised, frame.offsets.clone()))
    })?
}

/// The exception that stopped the evaluation of `frame`, when `err` is the failure of a level of
/// the input (`U1004`): the last that could not be read, as the evaluation reads none after it.
fn input_exception(frame: usize, err: &Error) -> Option<JsValue> {
    if err.code() != "U1004" {
        return None;
    }
    with_frame(frame, |frame| frame.input.clone())?
}

impl Drop for Scope {
    fn drop(&mut self) {
        FRAMES.with(|frames| frames.borrow_mut().truncate(self.frame));
    }
}

fn call(
    frame: usize,
    index: usize,
    name: &str,
    host: &HostCall<'_>,
) -> jlens_core::Result<Option<Value>> {
    // The registry is not borrowed during the call: the function may evaluate expressions too.
    let Some(function) = with_frame(frame, |frame| frame.functions.get(index).cloned()).flatten()
    else {
        return Err(ended(name));
    };
    // Written as they are made JavaScript values, with no JSON between: a `serde_json` value of a
    // list of numbers took 5 times the list (0.41 #15). An argument that cannot be converted (a
    // text past the engine's longest string) fails the call, as an exception of the function would.
    let args = host.arguments();
    let mut js_args = Vec::with_capacity(args);
    for i in 0..args {
        let mut builder = JsBuilder::default();
        let written = host.argument_to(i, &mut builder)?;
        js_args.push(builder.finish(written).map_err(|e| exception(frame, e))?);
    }
    let this = &JsValue::UNDEFINED;
    // The JSONata functions among the arguments, as closures in their places.
    let callables: Vec<(usize, Callable<'_>)> = (0..args)
        .filter_map(|i| Some((i, host.function(i)?)))
        .collect();
    let bodies: Vec<_> = callables
        .iter()
        .map(|(_, callable)| move |args: js_sys::Array| callback(frame, name, callable, &args))
        .collect();
    let closures: Vec<_> = bodies
        .iter()
        .map(|body| Closure::<Body<'_>>::borrow_aborting(body))
        .collect();
    let result = match &js_args[..] {
        _ if !callables.is_empty() => {
            let mut arities = vec![-1; args];
            for ((i, callable), closure) in callables.iter().zip(&closures) {
                js_args[*i] = closure.as_js_value().clone();
                // At most `MAX_ARITY`, the most a host function has.
                arities[*i] = callable.arity() as i32;
            }
            engine::call_function(&function, js_args, &arities, &ended(name).message(), name)
        }
        // Without an array of the arguments, which took a quarter of the call.
        [] => function.call0(this),
        [a] => function.call1(this, a),
        [a, b] => function.call2(this, a, b),
        [a, b, c] => function.call3(this, a, b, c),
        _ => engine::call_function(&function, js_args, &[], "", ""),
    };
    drop(closures);
    let result = result.map_err(|e| exception(frame, e))?;
    if is_thenable(&result).map_err(|e| exception(frame, e))? {
        return Err(Error::new("U1002").with("token", name));
    }
    // A result that cannot be converted (a cycle, a BigInt) fails like a thrown exception.
    from_js(&result, &format!("the result of ${name}")).map_err(|e| exception(frame, e))
}

/// The error of a JSONata function called after the call of `$name` it was given to.
fn ended(name: &str) -> Error {
    Error::new("U1005").with("token", name)
}

/// Calls a JSONata function given to a JavaScript function, `$name`. Its arguments are converted
/// to JSON (a function becomes undefined), and its result back. Its errors are thrown as a
/// `JlensError`, or as the exception a JavaScript function threw: `D1011` when the stack is
/// close to exhaustion, before the call holds anything.
fn callback(
    frame: usize,
    name: &str,
    callable: &Callable<'_>,
    args: &js_sys::Array,
) -> Result<JsValue, JsValue> {
    let Some(_entry) = Entry::new() else {
        return Err(thrown(frame, name, Error::new("D1011")));
    };
    // Each argument, and the result, nests up to 1,000 levels: dropped without recursion
    // (0.39 #40).
    let drop_all = |args: Vec<Option<Value>>| args.into_iter().flatten().for_each(drop_json);
    let mut converted = Vec::with_capacity(args.length() as usize);
    for (i, arg) in args.iter().enumerate() {
        match from_js(&arg, &format!("argument {} of the function", i + 1)) {
            Ok(arg) => converted.push(arg),
            Err(e) => {
                drop_all(converted);
                return Err(e);
            }
        }
    }
    let mut builder = JsBuilder::default();
    let result = callable.call_to(&converted, &mut builder);
    drop_all(converted);
    match result {
        // A result that cannot be converted throws, which the JavaScript function may catch.
        Ok(written) => builder.finish(written),
        Err(err) => Err(thrown(frame, name, err)),
    }
}

/// What a JSONata function given to `$name` throws for `err`: a JavaScript function's exception,
/// or a level's of the input, as `evaluate` would rethrow it, or else a `JlensError`. The frame
/// keeps it among the last ones, so that `$name` letting it through keeps the error.
fn thrown(frame: usize, name: &str, err: Error) -> JsValue {
    let Some(offsets) = with_frame(frame, |frame| frame.offsets.clone()) else {
        return js_error(&ended(name), &Offsets::new(""));
    };
    // Built with the registry not borrowed: it calls JavaScript.
    let (exception, own) = match raised(frame, &err) {
        Some((Raised { exception, own }, _)) => match &own {
            Some(_) => (locate(exception, own.as_deref(), &err, &offsets), true),
            None => (exception, false),
        },
        None => match input_exception(frame, &err) {
            Some(exception) => (exception, false),
            None => (js_error(&err, &offsets), true),
        },
    };
    let failure = Failure {
        exception: exception.clone(),
        error: err,
        own,
    };
    let before = with_frame(frame, |frame| {
        let before = (frame.failures.len() == FAILURES).then(|| frame.failures.remove(0));
        frame.failures.push(failure);
        before
    });
    drop(before);
    exception
}

/// Whether `value` is a thenable, an object or function whose `then` is a function, as a
/// promise resolves it. `then` is read once: the exception of its getter is returned.
fn is_thenable(value: &JsValue) -> Result<bool, JsValue> {
    if !(value.is_object() || value.is_function()) {
        return Ok(false);
    }
    Ok(js_sys::Reflect::get(value, &JsValue::from_str("then"))?.is_function())
}

/// Keeps the exception in the frame and returns an error that refers to it. Its code and message
/// are those of the exception (its `code`, or its `name`, and its `message`), for the audit
/// results that report errors instead of throwing them. An exception that a function given to
/// a JavaScript function threw keeps its error, when it is one of the last: it is found by
/// `Object.is`, as `===` never finds a `NaN`.
fn exception(frame: usize, value: JsValue) -> Error {
    // Taken out while they are compared, which calls JavaScript.
    let failures = with_frame(frame, |frame| std::mem::take(&mut frame.failures));
    let failures = failures.unwrap_or_default();
    let failure = failures
        .iter()
        .rev()
        .find(|failure| js_sys::Object::is(&failure.exception, &value))
        .map(|failure| (failure.error.clone(), failure.own));
    with_frame(frame, |frame| frame.failures = failures);
    let own = match &failure {
        Some((error, true)) => Some(error.message()),
        _ => None,
    };
    let string = |key: &str| {
        value
            .is_object()
            .then(|| js_sys::Reflect::get(&value, &JsValue::from_str(key)).ok())
            .flatten()
            .and_then(|v| v.as_string())
    };
    let error = failure.map(|(error, _)| error).unwrap_or_else(|| {
        let code = string("code")
            .or_else(|| string("name"))
            .unwrap_or_else(|| "Error".into());
        let message = string("message")
            .or_else(|| value.as_string())
            .or_else(|| js_sys::JSON::stringify(&value).ok()?.as_string())
            .unwrap_or_default();
        Error::new(code).with("message", message)
    });
    let kept = with_frame(frame, |frame| {
        frame.number += 1;
        let exception = value;
        (
            frame.number,
            frame.raised.replace(Raised { exception, own }),
        )
    });
    match kept {
        // The one before is dropped with the registry not borrowed.
        Some((number, _before)) => error.with(EXCEPTION, number),
        None => error,
    }
}
