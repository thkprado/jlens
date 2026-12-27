//! What the package asks of the JavaScript engine it runs on where a failure must not go
//! through Rust: the calls of host functions, the errors it throws, and whether the engine's
//! stack has room (0.40 #53).
//!
//! An exception thrown through Rust skips every destructor, and leaves what was borrowed
//! borrowed for good. So each helper here is caught, and what must end with a call of a host
//! function, the JSONata functions given to it, ends in JavaScript, in a `finally`, whatever
//! happens in Rust.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const { apply } = Reflect;
const { isArray } = Array;

// The error named JlensError with `message` and `fields`.
function failure(message, fields) {
  const error = new Error(message);
  error.name = "JlensError";
  return Object.assign(error, fields);
}

export function jlensError(message, fields) {
  return failure(message, JSON.parse(fields));
}

export function jlensTypeError(message) {
  return new TypeError(message);
}

// Gives `error`, what a host function threw, those of `fields` that it lacks: its place, that of
// the call. `own` is given for an error of the evaluation's own that the function let through, the
// message it was thrown with; without it, the `position` and the `token` alone are given.
export function jlensLocate(error, fields, own) {
  if (typeof error !== "object" || error === null) return;
  for (const [key, value] of Object.entries(JSON.parse(fields))) {
    if (own === undefined && key !== "position" && key !== "token") continue;
    try {
      if (key !== "message") {
        if (!(key in error)) error[key] = value;
      } else if (error.message === own) {
        error.message = value;
        // V8 has the message in this text too, which Node.js prints an uncaught error with.
        if (typeof error.stack === "string") error.stack = error.stack.replace(own, () => value);
      }
    } catch {
      // A frozen object, or one whose code throws, is thrown as it is.
    }
  }
}

// Calls the host function `f` with `args`. Those whose arity, in `arities`, is 0 or more are
// closures that call a JSONata function with an array of arguments: `f` receives each as a
// function with an `arity` property, as in jsonata-js, which throws U1005, with the message
// `ended`, once the call has returned or thrown. `arities` is empty when there are none.
export function jlensCall(f, args, arities, ended, token) {
  if (arities.length === 0) return apply(f, undefined, args);
  let live = true;
  for (let i = 0; i < args.length; i++) {
    if (arities[i] < 0) continue;
    const inner = args[i];
    const callable = (...given) => {
      if (!live) throw failure(ended, { code: "U1005", token });
      return inner(given);
    };
    // Defined, not assigned: a setter of `arity` on `Function.prototype` would see the
    // function before the call could end it.
    Object.defineProperty(callable, "arity", { value: arities[i], writable: true, enumerable: true, configurable: true });
    args[i] = callable;
  }
  try {
    return apply(f, undefined, args);
  } finally {
    live = false;
  }
}

const slots = new Array(14336).fill(0);

// Throws the engine's own error when its stack has no room for `n` values more: a call with as
// many arguments puts them there, about a nanosecond each.
export function jlensRoom(n) {
  apply(isArray, undefined, n === slots.length ? slots : new Array(n).fill(0));
}
"#)]
extern "C" {
    #[wasm_bindgen(catch, js_name = jlensError)]
    fn build_error(message: &str, fields: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensTypeError)]
    fn build_type_error(message: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensLocate)]
    fn give_place(error: &JsValue, fields: &str, own: Option<&str>) -> Result<(), JsValue>;
    /// Calls a host function, for `call` in `host.rs`.
    #[wasm_bindgen(catch, js_name = jlensCall)]
    pub fn call_function(
        function: &js_sys::Function,
        args: Vec<JsValue>,
        arities: &[i32],
        ended: &str,
        token: &str,
    ) -> Result<JsValue, JsValue>;
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(catch, js_name = jlensRoom)]
    fn has_room(values: u32) -> Result<(), JsValue>;
}

/// A `JlensError` with `message` and `fields`, a JSON object; the exception that building it
/// threw, when it did.
pub fn error(message: &str, fields: &str) -> JsValue {
    build_error(message, fields).unwrap_or_else(|e| e)
}

/// A `TypeError` with `message`; the exception that building it threw, when it did.
pub fn type_error(message: &str) -> JsValue {
    build_type_error(message).unwrap_or_else(|e| e)
}

/// Gives `error`, an exception of a host function, those of `fields`, a JSON object, that it
/// lacks (`convert::locate`). Giving them may fail, which leaves it as it is.
pub fn locate(error: &JsValue, fields: &str, own: Option<&str>) {
    let _ = give_place(error, fields, own);
}

/// The bytes of the engine's stack left for what does not look at it: the last calls, and the
/// frames of host functions, of which up to three run between two looks.
#[cfg(target_arch = "wasm32")]
const MARGIN: usize = 48 * 1024;

#[cfg(target_arch = "wasm32")]
pub use jlens_core::stack::Entry;

/// Has jlens look at the engine's stack too as it recurses.
#[cfg(target_arch = "wasm32")]
pub fn watch_stack() {
    jlens_core::stack::watch_engine(|bytes| {
        has_room((bytes.saturating_add(MARGIN) / 8) as u32).is_ok()
    });
}

/// A call from JavaScript: nothing to look at natively, where the stack grows.
#[cfg(not(target_arch = "wasm32"))]
pub struct Entry;

#[cfg(not(target_arch = "wasm32"))]
impl Entry {
    /// Enters the module.
    pub fn new() -> Option<Entry> {
        Some(Entry)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn watch_stack() {}
