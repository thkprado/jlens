//! What the package asks of the JavaScript engine it runs on where a failure must not go
//! through Rust: the calls of host functions, the errors it throws, and whether the engine's
//! stack has room (0.40 #53). Its `Math.pow` too, whose last digit is the engine's (0.41 #13).
//!
//! An exception thrown through Rust skips every destructor, and leaves what was borrowed
//! borrowed for good. So each helper here is caught, and what must end with a call of a host
//! function, the JSONata functions given to it, ends in JavaScript, in a `finally`, whatever
//! happens in Rust.

use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const { apply } = Reflect;
const { pow } = Math;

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

// How many times larger than V8's the frames of the engine are, for the module. JavaScriptCore, which
// alone gives an error a `line` of its own, has a baseline compiler that keeps every variable of a
// function in its frame: up to 11.7 bytes for each of the module's stack, where V8 takes 2.3 at most,
// and its interpreter 5.2. V8 took 3 before Chrome 121 and Node.js 22, which had no `Array.fromAsync`.
const larger = Object.getOwnPropertyDescriptor(new Error(), "line") ? 6 : Array.fromAsync ? 1 : 1.5;

// Every engine puts the arguments of a call on its stack, 0.7 ns each, if the function is
// JavaScript's: SpiderMonkey keeps a native one's elsewhere, and those of a function that it has
// not compiled, as it does after ten calls.
const slots = new Array(14336).fill(0);
let asked = 0;
const descend = () => {
  asked -= slots.length;
  if (asked > 0) apply(descend, undefined, asked < slots.length ? slots.slice(0, asked) : slots);
};
function compiled() {
  asked = 0;
  for (let i = 0; i < 16; i++) descend();
}

// Throws the engine's own error when its stack has no room for `n` values more of V8's frames, and
// for `margin` values.
export function jlensRoom(n, margin) {
  compiled();
  asked = slots.length + n * larger + margin;
  descend();
}

// The values that this thread's stack has room for, of V8's frames, 128 Ki at most.
export function jlensStack() {
  const most = 32 * larger;
  const page = slots.slice(0, 4096);
  let pages = most;
  const next = () => {
    if (++pages < most) apply(next, undefined, page);
  };
  for (let i = 0; i < 16; i++) next();
  pages = 0;
  try {
    apply(next, undefined, page);
  } catch {
    // The stack has as many pages.
  }
  return Math.floor((pages * page.length) / larger);
}

// The levels of a walk over a value that take 25 KiB of this thread's stack at most: V8 takes 240 bytes
// for each, SpiderMonkey 360 and JavaScriptCore's baseline compiler 2,120.
export function jlensLevels() {
  return Math.floor(64 / larger);
}

export function jlensPow(base, exponent) {
  return pow(base, exponent);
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
    fn has_room(values: u32, margin: u32) -> Result<(), JsValue>;
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(catch, js_name = jlensStack)]
    fn stack_values() -> Result<u32, JsValue>;
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(catch, js_name = jlensLevels)]
    fn walk_levels() -> Result<u32, JsValue>;
    // Not caught: two numbers are all it takes, and the `Math.pow` the page had as it loaded.
    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen(js_name = jlensPow)]
    fn power(base: f64, exponent: f64) -> f64;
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

#[cfg(target_arch = "wasm32")]
thread_local! {
    static INSTALLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Has jlens look at the engine's stack too as it recurses, and compute powers with its `Math.pow`.
/// The first call measures that stack, which takes 0.1 to 1 ms.
#[cfg(target_arch = "wasm32")]
pub fn install() {
    if INSTALLED.replace(true) {
        return;
    }
    jlens_core::stack::watch_engine(
        |bytes| has_room((bytes / 8) as u32, (MARGIN / 8) as u32).is_ok(),
        stack_values().map_or(0, |values| values as usize * 8),
        walk_levels().map_or(0, |levels| levels as usize),
    );
    jlens_core::functions::use_pow(power);
}

/// A call from JavaScript: nothing to look at natively, where the stack grows.
#[cfg(not(target_arch = "wasm32"))]
pub struct Entry;

#[cfg(not(target_arch = "wasm32"))]
impl Entry {
    /// Enters the module to evaluate.
    pub fn new() -> Option<Entry> {
        Some(Entry)
    }

    /// Enters the module for what does not evaluate.
    pub fn aside() -> Entry {
        Entry
    }

    /// Enters a part of a call that nests as deep as what it reads.
    pub fn part() -> Entry {
        Entry
    }

    /// Whether the stack was found short.
    pub fn ran_short(&self) -> bool {
        false
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn install() {}
