//! JavaScript functions as host functions (see ADR 0006).
//!
//! A `HostFunction` must be `Send + Sync`, and a JavaScript function is neither. So the functions
//! of an evaluation are kept in a registry local to the thread, in a frame that lives as long as
//! the evaluation's [`Scope`], and the host functions refer to them by index. Frames form a
//! stack, because a JavaScript function can itself evaluate an expression.
//!
//! An exception thrown by a JavaScript function is kept in the frame too, and the error that
//! stops the evaluation refers to it (detail `hostException`), so that the evaluation can
//! rethrow the original exception. So is the first exception a level of the input throws
//! (`source.rs`), which a function given to a JavaScript function throws too, as `evaluate`
//! does.
//!
//! A JSONata function among the arguments reaches the JavaScript function as a JavaScript
//! function that calls it (ADR 0011). It borrows the call, through a closure that wasm-bindgen
//! invalidates when the call returns; after that, it throws `U1005`.

use std::cell::RefCell;
use std::rc::Rc;

use jlens_core::{Callable, Error, HostCall, HostFunction, drop_json};
use serde_json::Value;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;

use crate::convert::{from_js, js_error, to_js};
use jlens_core::Offsets;

/// The detail of an error that refers to an exception kept in the frame.
const EXCEPTION: &str = "hostException";

/// The largest arity a function's `length` gives, the most parameters V8 lets a function
/// declare: a partial application (`$f(?)`) holds a place for each.
const MAX_ARITY: f64 = 65_535.0;

#[wasm_bindgen(inline_js = r#"
// Wraps `inner`, which takes the arguments as an array, in a function with an `arity` property,
// as jsonata-js does. Returns the function, and a function that ends it: from then on, it throws
// the error given.
export function jlensCallable(inner, arity) {
  let expired;
  const callable = (...args) => {
    if (expired) throw expired;
    return inner(args);
  };
  // Defined, not assigned: a setter of `arity` on `Function.prototype` would see the function
  // before the call could end it.
  Object.defineProperty(callable, "arity", { value: arity, writable: true, enumerable: true, configurable: true });
  return [callable, (error) => { expired = error; }];
}
"#)]
extern "C" {
    // Caught, as every helper: an exception thrown through Rust would skip the evaluation's destructors, leaving the registry and the
    // expression borrowed for good.
    #[wasm_bindgen(catch, js_name = jlensCallable)]
    fn callable(inner: &JsValue, arity: u32) -> Result<js_sys::Array, JsValue>;
}

/// The closure behind the JavaScript function given for a JSONata function.
type Body<'a> = dyn Fn(js_sys::Array) -> Result<JsValue, JsValue> + 'a;

struct Frame {
    functions: Vec<js_sys::Function>,
    exceptions: Vec<JsValue>,
    /// The exceptions thrown by the functions given to JavaScript functions, and the errors
    /// they stand for, so that an exception let through keeps its error.
    failures: Vec<(JsValue, Error)>,
    /// The offsets of the expression, for the errors those functions throw.
    offsets: Rc<Offsets>,
    /// The first exception a level of the input threw.
    input: Option<JsValue>,
}

thread_local! {
    static FRAMES: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// The JavaScript functions of one evaluation. Dropping it releases them.
pub struct Scope {
    frame: usize,
}

impl Scope {
    /// A scope for an evaluation of the expression whose offsets are `offsets`.
    pub fn enter(offsets: &Rc<Offsets>) -> Scope {
        FRAMES.with(|frames| {
            let mut frames = frames.borrow_mut();
            frames.push(Frame {
                functions: Vec::new(),
                exceptions: Vec::new(),
                failures: Vec::new(),
                offsets: offsets.clone(),
                input: None,
            });
            Scope {
                frame: frames.len() - 1,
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
        let index = FRAMES.with(|frames| {
            let functions = &mut frames.borrow_mut()[self.frame].functions;
            functions.push(function.clone());
            functions.len() - 1
        });
        let (frame, name) = (self.frame, name.to_owned());
        let imp = move |args: &[Option<Value>], host: &HostCall<'_>| {
            call(frame, index, &name, args, host)
        };
        let function = match signature {
            Some(signature) => HostFunction::with_signature(signature, imp)
                .map_err(|e| crate::convert::type_error(&e.to_string()))?,
            None => HostFunction::new(arity, imp),
        };
        Ok(function.without_input())
    }

    /// The JavaScript exception that caused `err`, if a function of this scope threw it.
    pub fn exception(&self, err: &Error) -> Option<JsValue> {
        let index = err.detail(EXCEPTION)?.as_u64()? as usize;
        FRAMES.with(|frames| frames.borrow()[self.frame].exceptions.get(index).cloned())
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
}

/// Keeps `e`, an exception a level of the input of `frame`'s evaluation threw, when it is the
/// first.
pub(crate) fn keep_input_exception(frame: usize, e: JsValue) {
    FRAMES.with(|frames| {
        if let Some(frame) = frames.borrow_mut().get_mut(frame) {
            frame.input.get_or_insert(e);
        }
    });
}

/// The exception that stopped the evaluation of `frame`, when `err` is the failure of a level of
/// the input (`U1004`).
fn input_exception(frame: usize, err: &Error) -> Option<JsValue> {
    if err.code() != "U1004" {
        return None;
    }
    FRAMES.with(|frames| frames.borrow().get(frame)?.input.clone())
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
    args: &[Option<Value>],
    host: &HostCall<'_>,
) -> jlens_core::Result<Option<Value>> {
    // The registry is not borrowed during the call: the function may evaluate expressions too.
    let function = FRAMES.with(|frames| frames.borrow()[frame].functions[index].clone());
    // An argument that cannot be converted (a text past the engine's longest string) fails the
    // call, as an exception of the function would.
    let js_args = js_sys::Array::new_with_length(args.len() as u32);
    for (i, arg) in args.iter().enumerate() {
        let arg = match arg {
            Some(arg) => to_js(arg).map_err(|e| exception(frame, e))?,
            None => JsValue::UNDEFINED,
        };
        js_args.set(i as u32, arg);
    }
    // The JSONata functions among the arguments, as JavaScript functions.
    let callables: Vec<(u32, Callable<'_>)> = (0..args.len())
        .filter_map(|i| Some((i as u32, host.function(i)?)))
        .collect();
    let bodies: Vec<_> = callables
        .iter()
        .map(|(_, callable)| move |args: js_sys::Array| callback(frame, callable, &args))
        .collect();
    let closures: Vec<_> = bodies
        .iter()
        .map(|body| Closure::<Body<'_>>::borrow_aborting(body))
        .collect();
    let mut ends = Vec::with_capacity(closures.len());
    let mut wrapped = Ok(());
    for ((i, callable), closure) in callables.iter().zip(&closures) {
        match self::callable(closure.as_js_value(), callable.arity() as u32) {
            Ok(pair) => {
                js_args.set(*i, pair.get(0));
                ends.push(js_sys::Function::from(pair.get(1)));
            }
            Err(e) => {
                wrapped = Err(e);
                break;
            }
        }
    }
    // The function is not called when a JSONata function among its arguments could not be
    // wrapped: the exception is the call's.
    let result = wrapped.and_then(|()| function.apply(&JsValue::UNDEFINED, &js_args));
    if !ends.is_empty() {
        let expired = js_error(&Error::new("U1005").with("token", name), &offsets(frame));
        for end in &ends {
            let _ = end.call1(&JsValue::UNDEFINED, &expired);
        }
    }
    drop(closures);
    let result = result.map_err(|e| exception(frame, e))?;
    if is_thenable(&result).map_err(|e| exception(frame, e))? {
        return Err(Error::new("U1002").with("token", name));
    }
    // A result that cannot be converted (a cycle, a BigInt) fails like a thrown exception.
    from_js(&result, &format!("the result of ${name}")).map_err(|e| exception(frame, e))
}

/// Calls a JSONata function given to a JavaScript function. Its arguments are converted to JSON
/// (a function becomes undefined), and its result back. Its errors are thrown as a `JlensError`,
/// or as the exception a JavaScript function threw.
fn callback(
    frame: usize,
    callable: &Callable<'_>,
    args: &js_sys::Array,
) -> Result<JsValue, JsValue> {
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
    let result = callable.call(&converted);
    drop_all(converted);
    match result {
        // A result that cannot be converted throws, which the JavaScript function may catch.
        Ok(result) => result.map_or(Ok(JsValue::UNDEFINED), |value| {
            let js = to_js(&value);
            drop_json(value);
            js
        }),
        Err(err) => {
            // A JavaScript function's exception, or a level's of the input, as `evaluate`
            // would rethrow it.
            let kept = err.detail(EXCEPTION).and_then(|i| i.as_u64()).map(|i| {
                FRAMES.with(|frames| frames.borrow()[frame].exceptions[i as usize].clone())
            });
            let thrown = kept
                .or_else(|| input_exception(frame, &err))
                .unwrap_or_else(|| js_error(&err, &offsets(frame)));
            FRAMES.with(|frames| {
                frames.borrow_mut()[frame]
                    .failures
                    .push((thrown.clone(), err))
            });
            Err(thrown)
        }
    }
}

/// The offsets of the expression of `frame`, taken out of the registry: building an error calls
/// JavaScript, which can throw (a `RangeError` near the stack's limit) through Rust, and a
/// borrow held then would never end, failing every later evaluation.
fn offsets(frame: usize) -> Rc<Offsets> {
    FRAMES.with(|frames| frames.borrow()[frame].offsets.clone())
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
/// a JavaScript function threw keeps its error: it is found by `Object.is`, as `===` never finds
/// a `NaN`.
fn exception(frame: usize, value: JsValue) -> Error {
    let failure = FRAMES.with(|frames| {
        let failures = &frames.borrow()[frame].failures;
        failures
            .iter()
            .rev()
            .find(|(thrown, _)| js_sys::Object::is(thrown, &value))
            .map(|(_, err)| err.clone())
    });
    if let Some(err) = &failure
        && err.detail(EXCEPTION).is_some()
    {
        return err.clone();
    }
    let string = |key: &str| {
        value
            .is_object()
            .then(|| js_sys::Reflect::get(&value, &JsValue::from_str(key)).ok())
            .flatten()
            .and_then(|v| v.as_string())
    };
    let error = failure.unwrap_or_else(|| {
        let code = string("code")
            .or_else(|| string("name"))
            .unwrap_or_else(|| "Error".into());
        let message = string("message")
            .or_else(|| value.as_string())
            .or_else(|| js_sys::JSON::stringify(&value).ok()?.as_string())
            .unwrap_or_default();
        Error::new(code).with("message", message)
    });
    let index = FRAMES.with(|frames| {
        let exceptions = &mut frames.borrow_mut()[frame].exceptions;
        exceptions.push(value);
        exceptions.len() - 1
    });
    error.with(EXCEPTION, index)
}
