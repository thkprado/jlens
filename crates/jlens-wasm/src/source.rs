//! The input of `evaluate`, read from the JavaScript object one level at a time (ADR 0010).
//!
//! Each level costs one call to a JavaScript helper, which reads it as `JSON.stringify` would:
//! it calls `toJSON`, unwraps boxed primitives, leaves out `undefined`, functions and symbols
//! (or writes `null` for them in arrays), and writes `null` for numbers that are not finite. A
//! cycle or a `BigInt` throws the `TypeError` that `JSON.stringify` throws, when the level that
//! holds it is read. The evaluation then fails, and `evaluate` rethrows that exception. An array
//! or object nested more than 1,000 levels deep is not read: its level fails with `U1004`, as in
//! the other bindings, so that the chain of ancestors each level checks for a cycle stays short.
//! A level read whole holds no value deeper ([`Sink::json_members_at`]).
//!
//! A level whose JSON text is refused (too deep, a lone surrogate, a `RangeError` of
//! `JSON.stringify`) is read again value by value, and so are the levels below it, so that an
//! input deeper than 1,000 levels is not serialized again at each of its levels.
//!
//! Writing values one by one costs more per value than `JSON.stringify` and a parse in Rust, so
//! a level of more than [`WHOLE`] values is read whole, everything it holds included, through
//! `JSON.stringify`. A small level stays cheap to reach, and a large one costs what converting
//! it did before levels were read lazily. An index into an array reads the items it picks
//! alone, one call each, whatever the array's length, and a path step reads the one field it
//! looks up, one call per field, whatever the object's width.
//!
//! A long array of objects of which the expression reads at most [`WHOLE`] fields, and never
//! an object whole (`reads()`, ADR 0016), is read in one call without `JSON.stringify`
//! (`jlensItems`): each object with the fields read, which a path step then finds without
//! calling JavaScript again. Any other field is read alone, and the object whole as a level,
//! so the result never depends on the analysis ([`Plan`]).
//!
//! An array of more than [`WHOLE_ITEMS`] is read [`PART`] items at a time, for its text not to be
//! held whole, and so is one of more than [`TIMED_ITEMS`] under a timeout, looking at the clock
//! between the parts; one of more than [`MAX_ITEMS`] is not read (0.40 #53). An array
//! made longer by its `length` alone holds nothing in JavaScript, and each of its items is a
//! `null` here. Under a timeout, the helper also looks at the clock between the items it reads in
//! one call, whose getters and `toJSON`s may take any time, and stops once it is past (0.41 #13):
//! at the evaluation's own deadline, as one counted apart may pass before it ([`Shared::until`]).
//! What an item holds is still read in one go, and so are the fields of an object read whole.
//!
//! The arrays and objects of a level are the members of one [`Sources`], the list of their
//! nodes that the helper returns, so that each costs one allocation. What the expression reads
//! of each member, and the fields written with it, are kept in vectors that the levels of an
//! input share ([`Shared`]) and that the next input reuses.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use jlens_core::Options;
use jlens_core::input::{Sink, Source, Sources};
use jlens_core::reads::Read;

use crate::host::Scope;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
const CIRCULAR = "Converting circular structure to JSON";
const BIGINT = "Do not know how to serialize a BigInt";
// The deepest node whose values are read; the levels below it fail, as in the other bindings.
const MAX_NESTING = 1000;
// The `n` of a level read again value by value, its JSON text refused.
const AGAIN = 0xffffffff;

const tagOf = Object.prototype.toString;
const isRawJSON = JSON.isRawJSON ?? (() => false);
const NO_KEYS = [];

const clock = globalThis.performance;
// Under a timeout, the items read between two looks at the clock, which takes some 30 ns.
const PACE = 8;
// What is thrown, and returned as `true`, once the timeout has passed while a level is read.
const LATE = {};

// The time once `left` milliseconds have passed, as the helpers take it in `until`: 0 stands for no
// timeout.
export function jlensUntil(left) {
  return clock.now() + left;
}

// Whether JSON.stringify asks `v` for a `toJSON`: an object, which a function is too, or a BigInt.
// V8 compares a `typeof` written where it is compared at no cost, and one kept in a variable as a
// text: 1.5% of an evaluation that reads a list.
function converts(v) {
  return (typeof v === "object" && v !== null) || typeof v === "bigint" || typeof v === "function";
}

// The value JSON.stringify writes for `v`, the value of `key`: what `toJSON` returns, and a
// boxed primitive unwrapped. The prototypes tell the objects that box nothing, almost all of them,
// at no cost V8 shows (asking each object for its tag cost 3% of a sum, 0.40 #62); `unbox` tells
// those they cannot. Only a boxed primitive given the prototype of a plain object is missed.
function unwrap(v, key) {
  if (converts(v)) {
    const toJSON = v.toJSON;
    if (typeof toJSON === "function") v = toJSON.call(v, key);
  }
  if (typeof v === "object" && v !== null && (!(v instanceof Object) || v instanceof Number
    || v instanceof String || v instanceof Boolean || v instanceof BigInt)) v = unbox(v);
  return v;
}

// The primitive that the object `v` boxes, or `v` when it boxes none, as JSON.stringify tells
// it: by an internal slot, which a boxed primitive of another realm has, and a Proxy of one or an
// object that inherits from Number.prototype has not. It is asked for no key, so that an object
// is `{}`, and is given `v` by a `toJSON`, so that it does not call that of `v` again. Of a
// boxed BigInt it throws, as of any.
function unbox(v) {
  if (Array.isArray(v)) return v;
  // An object of another realm, or with no prototype, as most here are: its tag is enough, and
  // takes a tenth of the time.
  if (!(v instanceof Object) && !isRawJSON(v)) {
    try {
      if (tagOf.call(v) === "[object Object]") return v;
    } catch {
      // Its own Symbol.toStringTag threw, which JSON.stringify does not read.
    }
  }
  const json = JSON.stringify({ toJSON: () => v }, NO_KEYS);
  return json === "{}" ? v : JSON.parse(json);
}

// `s` for the text of a level: its last code unit replaced with U+FFFD, as a string alone reads
// in Rust, when it is a high surrogate, which would pair with a low surrogate starting the next
// string (a lone surrogate takes one unit either way, so the lengths stay right).
function end(s) {
  const c = s.charCodeAt(s.length - 1);
  return c >= 0xd800 && c <= 0xdbff ? s.slice(0, -1) + "�" : s;
}

// The JSON text of a level of `length` values, the array or object of the node `up`, or
// undefined when it is read value by value: when it holds `n` values or fewer, when it is
// below a level whose text was refused (`flat`), when `v` has a `toJSON`, which JSON.stringify
// would call a second time (`v` is what the first call returned), and when JSON.stringify gives
// no text (a getter of `toJSON` that gives a function only then). Null when JSON.stringify
// runs out of stack (a level nested deeper than it walks) or of string length (a text past the
// engine's longest string): the level is read value by value, and the levels below it too.
function whole(up, length, n) {
  const v = up.v;
  if (length <= n || up.flat || typeof v.toJSON === "function") return undefined;
  return stringify(v);
}

// The JSON text of `v`, undefined or null as `whole` says, or true when it threw LATE.
function stringify(v) {
  let json;
  try {
    json = JSON.stringify(v);
  } catch (e) {
    if (e === LATE) return true;
    // Firefox runs out of stack with an InternalError.
    if (e instanceof RangeError || (e instanceof Error && e.name === "InternalError")) return null;
    throw e;
  }
  return typeof json === "string" ? json : undefined;
}

// The JSON text of the items `from` to `to` of `items`, as `whole` gives an array's, or true when
// the time is past `until` before it is whole. They are read one by one, as JSON.stringify reads
// them, from an array that has the length the first part read. An item's `toJSON` is given its
// index in `items`, not in the part. Some items look at the clock, by a `toJSON` that gives them,
// before JSON.stringify runs their getters: the first ones, and then one in PACE.
function partOf(items, from, to, until) {
  const part = [];
  if (typeof part.toJSON === "function") return undefined;
  for (let i = from; i < to; i++) {
    let v = items[i];
    if (converts(v)) {
      const item = v;
      const toJSON = item.toJSON;
      const own = typeof toJSON === "function";
      const looks = until !== 0 && (i % PACE === 0 || i - from < 4);
      if (own || looks) {
        v = {
          toJSON: () => {
            if (looks && clock.now() > until) throw LATE;
            return own ? toJSON.call(item, String(i)) : item;
          },
        };
      }
    }
    part.push(v);
  }
  return stringify(part);
}

// The length of the array `a` as JSON.stringify reads it (ToLength), read once: a whole number,
// 0 below 1, and a RangeError past 2^31 - 1 (twice it, the level's first number, must stay an
// even 32-bit number). A length that is no number (a Proxy's Symbol or BigInt) throws here,
// inside the helper.
function lengthOf(a) {
  const n = Math.trunc(+a.length);
  if (!(n > 0)) return 0;
  if (n > 0x7fffffff) throw new RangeError("Invalid array length");
  return n;
}

// Whether `v` is an object that is not an array.
function isObject(v) {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

// Throws as JSON.stringify does when `v` is the array or object of the node `up` or of one of
// its ancestors.
function checkCycle(v, up) {
  for (let n = up; n !== null; n = n.up) {
    if (n.v === v) throw new TypeError(CIRCULAR);
  }
}

// The node of the array or object `v` under the node `up` (null for the input's), `flat` when
// it is not to be read as JSON text.
function child(v, up, flat) {
  return up === null ? { v, up, d: 1, flat: false } : { v, up, d: up.d + 1, flat };
}

// Reads values: with `kind` 0 the input itself (`node` is the value); with 1 the array or
// object of the node `node[index]`, the nodes of a level; with 2 the item `n` of that array.
// A node is {v, up, d, flat}: an array or object, its parent's node, to detect cycles, its
// depth, the input's 1, and whether it is below a level read again value by value because its
// JSON text was refused (nested too deep, or a lone surrogate): reading its levels as text
// again could cost each level the whole depth below it. A node deeper than MAX_NESTING is not
// read: null. Otherwise, returns the
// numbers, starting with twice the number of values, plus 1 for the fields of an object (a
// second leading number made this function half as slow again in V8), then each value's tag
// and number; the strings and keys as one text (lengths in UTF-16 code units); and the nodes
// of the nested arrays and objects. In an object, each value is followed by the length of its
// key. An array or object of more than `n` values is returned as its JSON text instead (a
// cycle back to an ancestor passes through it again, so JSON.stringify sees it). An array of more
// than `most` items is not read: its length is returned, for jlensPart to read it. An item past
// the end of its array, which a getter may have shortened since its length was read, is
// undefined, for the array to be read whole. True when the time was past `until` while an array
// was read, which is then not read.
export function jlensRead(node, kind, index, n, most, until) {
  const nums = [2];
  let text = "";
  const nested = [];
  const up = kind === 0 ? null : node[index];
  if (up !== null && up.d > MAX_NESTING) return null;
  let flat = up !== null && (up.flat || (kind === 1 && n === AGAIN));
  const put = (v, key) => {
    v = unwrap(v, key);
    switch (typeof v) {
      case "string":
        nums.push(5, v.length);
        text += end(v);
        return true;
      case "number":
        if (isFinite(v)) nums.push(4, v);
        else nums.push(1);
        return true;
      case "boolean":
        nums.push(v ? 3 : 2);
        return true;
      case "bigint":
        throw new TypeError(BIGINT);
      case "object":
        if (v === null) {
          nums.push(1);
          return true;
        }
        checkCycle(v, up);
        nums.push(Array.isArray(v) ? 6 : 7);
        nested.push(child(v, up, flat));
        return true;
      default:
        return false;
    }
  };
  if (kind === 0) {
    put(node, "");
  } else if (kind === 2) {
    if (n >= lengthOf(up.v)) return undefined;
    if (!put(up.v[n], String(n))) nums.push(1);
  } else if (Array.isArray(up.v)) {
    const items = up.v;
    const length = lengthOf(items);
    if (length > most) return length;
    if (until !== 0 && (length > n || n === AGAIN)) return byItems(up, 0, length, flat, until);
    const json = whole(up, length, n);
    if (typeof json === "string") return json;
    if (json === null) flat = true;
    nums[0] = length * 2;
    for (let i = 0; i < length; i++) {
      if (!put(items[i], String(i))) nums.push(1);
    }
  } else {
    const fields = up.v;
    const keys = Object.keys(fields);
    const json = whole(up, keys.length, n);
    if (typeof json === "string") return json;
    if (json === null) flat = true;
    nums[0] = keys.length * 2 + 1;
    for (const key of keys) {
      if (put(fields[key], key)) {
        nums.push(key.length);
        text += end(key);
      }
    }
  }
  return [new Float64Array(nums), text, nested];
}

// Reads the items of the array of the node `nodes[index]`, of which the expression reads the
// fields `keys` of each object, as jlensRead does a level of `n` values or fewer. A longer
// array of objects (its first item one) is not returned as JSON text, but as `readItems` says;
// one of more than `most` items as its length. Null for a node deeper than MAX_NESTING; an array
// at MAX_NESTING, whose objects are below it, is read as a level, whose objects then fail. True as
// jlensRead gives it.
export function jlensItems(nodes, index, n, keys, most, until) {
  const up = nodes[index];
  if (up.d > MAX_NESTING) return null;
  const items = up.v;
  const length = lengthOf(items);
  if (length > most) return length;
  if (length <= n || up.d === MAX_NESTING) return jlensRead(nodes, 1, index, n, most, until);
  const first = items[0];
  if (!isObject(first)) return jlensRead(nodes, 1, index, n, most, until);
  return readItems(up, 0, length, first, keys, up.flat, until);
}

// Reads the items `from` to `to` of the array of the node `nodes[index]`, as jlensRead (with no
// `keys`) or jlensItems reads a level of that many.
export function jlensPart(nodes, index, from, to, n, keys, until) {
  const up = nodes[index];
  if (keys !== undefined && up.d < MAX_NESTING) {
    const first = up.v[from];
    if (isObject(first)) return readItems(up, from, to, first, keys, up.flat, until);
  }
  return byItems(up, from, to, up.flat || n === AGAIN, until);
}

// Reads the items `from` to `to` of the array of the node `up` one by one: as JSON text, or value
// by value when `flat` or when they have none.
function byItems(up, from, to, flat, until) {
  if (!flat) {
    const json = partOf(up.v, from, to, until);
    if (typeof json === "string" || json === true) return json;
    if (json === null) flat = true;
  }
  return readItems(up, from, to, up.v[from], undefined, flat, until);
}

// Reads the items `from` to `to` of the array of the node `up`, `first` the first of them, value
// by value, as jlensRead does; the levels below them are not to be read as text when `flat`.
// With `keys`, the fields the expression reads of each object, each object is tag 8, its node,
// and the value of each key in turn, 0 for one JSON.stringify leaves out, 9 for one that throws
// while it is read (a getter, a BigInt, a cycle, a text past the engine's longest string), left
// to be read alone: a field fails when the expression reads it, as in a level of WHOLE values.
// True when the time is past `until` before the last item, which looks at the clock after each
// item that took a millisecond, and after PACE of the others.
function readItems(up, from, to, first, keys, flat, until) {
  const items = up.v;
  const nums = [(to - from) * 2];
  let text = "";
  const nested = [];
  // Writes `v`, unwrapped, an array or object as a node under `parent`: false when
  // JSON.stringify leaves it out.
  const put = (v, parent) => {
    switch (typeof v) {
      case "string":
        text += end(v);
        nums.push(5, v.length);
        return true;
      case "number":
        if (isFinite(v)) nums.push(4, v);
        else nums.push(1);
        return true;
      case "boolean":
        nums.push(v ? 3 : 2);
        return true;
      case "bigint":
        throw new TypeError(BIGINT);
      case "object":
        if (v === null) {
          nums.push(1);
          return true;
        }
        checkCycle(v, parent);
        nums.push(Array.isArray(v) ? 6 : 7);
        nested.push(child(v, parent, flat));
        return true;
      default:
        return false;
    }
  };
  let look = until === 0 ? -1 : from + 1;
  let looked = 0;
  for (let i = from; i < to; i++) {
    if (i === look) {
      const now = clock.now();
      if (now > until) return true;
      look += now - looked > 1 ? 1 : PACE;
      looked = now;
    }
    const v = unwrap(i === from ? first : items[i], String(i));
    if (keys === undefined || !isObject(v)) {
      if (!put(v, up)) nums.push(1);
      continue;
    }
    checkCycle(v, up);
    const item = child(v, up, flat);
    nums.push(8);
    nested.push(item);
    for (const key of keys) {
      // What `put` pushed before it threw is taken back.
      const pushed = nums.length, held = nested.length;
      try {
        const has = Object.prototype.propertyIsEnumerable.call(v, key);
        if (!(has && put(unwrap(v[key], key), item))) nums.push(0);
      } catch {
        nums.length = pushed;
        nested.length = held;
        nums.push(9);
      }
    }
  }
  return [new Float64Array(nums), text, nested];
}

// Reads the field `key` of the object of the node `nodes[index]`, as JSON.stringify sees it:
// undefined when the object has no own enumerable field `key`, or when JSON.stringify leaves
// its value out; a string, a boolean or null as itself; a number, or null when it is not
// finite; an array or object as [6 or 7, its node], so that the node is member 1; [0] when the
// object's node is deeper than MAX_NESTING.
export function jlensField(nodes, index, key) {
  const up = nodes[index];
  if (up.d > MAX_NESTING) return [0];
  const fields = up.v;
  if (!Object.prototype.propertyIsEnumerable.call(fields, key)) return undefined;
  const v = unwrap(fields[key], key);
  switch (typeof v) {
    case "string":
    case "boolean":
      return v;
    case "number":
      return isFinite(v) ? v : null;
    case "bigint":
      throw new TypeError(BIGINT);
    case "object":
      if (v === null) return null;
      checkCycle(v, up);
      return [Array.isArray(v) ? 6 : 7, child(v, up, up.flat)];
    default:
      return undefined;
  }
}

// The length of the array of the node `nodes[index]`; -1 when the node is deeper than
// MAX_NESTING, for the level to be read, and fail.
export function jlensLength(nodes, index) {
  const up = nodes[index];
  return up.d > MAX_NESTING ? -1 : lengthOf(up.v);
}

// The depth of the node `nodes[index]`, for its level's JSON text to be read within MAX_NESTING.
export function jlensDepth(nodes, index) {
  return nodes[index].d;
}
"#)]
extern "C" {
    #[wasm_bindgen(catch, js_name = jlensUntil)]
    fn time_after(left: f64) -> Result<f64, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensRead)]
    fn read_js(
        node: &JsValue,
        kind: u32,
        index: u32,
        n: u32,
        most: u32,
        until: f64,
    ) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensItems)]
    fn read_items_js(
        nodes: &JsValue,
        index: u32,
        n: u32,
        keys: &JsValue,
        most: u32,
        until: f64,
    ) -> Result<JsValue, JsValue>;
    #[allow(clippy::too_many_arguments)]
    #[wasm_bindgen(catch, js_name = jlensPart)]
    fn read_part_js(
        nodes: &JsValue,
        index: u32,
        from: u32,
        to: u32,
        n: u32,
        keys: &JsValue,
        until: f64,
    ) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensField)]
    fn read_field_js(nodes: &JsValue, index: u32, key: &str) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensLength)]
    fn read_length(nodes: &JsValue, index: u32) -> Result<f64, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensDepth)]
    fn read_depth(nodes: &JsValue, index: u32) -> Result<f64, JsValue>;
}

/// The kinds of reads of the helper: the input, a level, an item.
const INPUT: u32 = 0;
const LEVEL: u32 = 1;
const ITEM: u32 = 2;

/// The number of values above which a level is read whole, as JSON text.
const WHOLE: u32 = 16;

/// The items of an array read in one call when it is read in parts: a few hundred microseconds
/// between two looks at the clock.
const PART: u32 = 4096;

/// The most items of an array read in one call under a timeout, and without one. Reading in parts
/// costs 4 to 13 ns an item, 4 to 20% of a sum of numbers, which shorter arrays do not pay.
const TIMED_ITEMS: u32 = 1 << 14;
const WHOLE_ITEMS: u32 = 1 << 20;

/// The most items of an array of the input that are read: 1 GiB here. More, up to the 4 GiB a
/// module may hold, would end the module as it ran out of memory.
const MAX_ITEMS: u32 = 1 << 26;

/// What the expression reads of a value it does not read whole (`reads()`, ADR 0016), made
/// ready for the reading of its levels.
pub struct Plan {
    /// The fields it reads, sorted by key, with what it reads of each one's value (`None` when
    /// it reads it whole).
    fields: Vec<(String, Option<Rc<Plan>>)>,
    /// Their keys, as a JavaScript array for the helper; `undefined` when there are more than
    /// [`WHOLE`].
    keys: JsValue,
}

impl Plan {
    /// What `read` reads, `None` when it reads the value whole, or nests too deep for the stack left:
    /// the levels below are then read whole.
    pub fn new(read: &Read) -> Option<Rc<Plan>> {
        if jlens_core::stack::exhausted() {
            return None;
        }
        jlens_core::stack::grow(|| {
            let fields: Vec<_> = read
                .fields()?
                .iter()
                .map(|(key, read)| (key.clone(), Plan::new(read)))
                .collect();
            let keys = match fields.len() <= WHOLE as usize {
                true => fields
                    .iter()
                    .map(|(key, _)| JsValue::from_str(key))
                    .collect::<js_sys::Array>()
                    .into(),
                false => JsValue::UNDEFINED,
            };
            Some(Rc::new(Plan { fields, keys }))
        })
    }

    /// The position of field `key` among the fields read.
    fn position(&self, key: &str) -> Option<usize> {
        self.fields
            .binary_search_by(|(k, _)| k.as_str().cmp(key))
            .ok()
    }

    /// What the expression reads of the value of field `key`.
    fn field(&self, key: &str) -> Option<Rc<Plan>> {
        self.position(key).and_then(|i| self.fields[i].1.clone())
    }
}

/// What the levels of one input share, so that a level costs one allocation.
struct Shared {
    /// The frame of the evaluation's host functions, which keeps what the last level that could
    /// not be read threw, for `evaluate` and the functions given to host functions to rethrow.
    frame: usize,
    /// The most items of an array read in one call.
    most: u32,
    /// The time, by the helpers' clock, past which they read no more items of an array; 0 for
    /// none, and NaN until the first level is read ([`Shared::until`]).
    until: Cell<f64>,
    /// The members of the levels read with a plan, each level's in a run from its `base`.
    members: RefCell<Vec<Member>>,
    /// The values of the fields written with their objects, in the order of their plans.
    held: RefCell<Vec<Held>>,
    /// The strings of `held`.
    text: RefCell<String>,
}

thread_local! {
    /// The vectors of the last input's `Shared`, emptied, so that an evaluation does not
    /// allocate them again.
    static SPARE: RefCell<(Vec<Member>, Vec<Held>, String)> = RefCell::default();
}

/// The most members whose vector is kept for the next input.
const SPARE_MEMBERS: usize = 1 << 12;

impl Shared {
    fn new(frame: usize, most: u32, until: f64) -> Rc<Shared> {
        let (members, held, text) = SPARE.with_borrow_mut(std::mem::take);
        Rc::new(Shared {
            frame,
            most,
            until: Cell::new(until),
            members: RefCell::new(members),
            held: RefCell::new(held),
            text: RefCell::new(text),
        })
    }

    /// The time past which the helpers read no more items of an array, 0 for none: the evaluation's
    /// own deadline, told by `sink`. It is known once a level is read, as the evaluation's clock
    /// starts after the input itself was read, and is then the same for all of them. A millisecond
    /// later, so that whatever is rounded, a helper is late only when the evaluation is too.
    fn until(&self, sink: &Sink<'_, '_>) -> f64 {
        let until = self.until.get();
        if !until.is_nan() {
            return until;
        }
        let until = sink.time_left().map_or(0.0, |left| {
            time_after(left.as_secs_f64() * 1e3 + 1.0).unwrap_or(0.0)
        });
        self.until.set(until);
        until
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let (mut members, mut held, mut text) = (
            std::mem::take(self.members.get_mut()),
            std::mem::take(self.held.get_mut()),
            std::mem::take(self.text.get_mut()),
        );
        if members.capacity() > SPARE_MEMBERS
            || held.capacity() > SPARE_MEMBERS * 4
            || text.capacity() > SPARE_MEMBERS * 16
        {
            return;
        }
        members.clear();
        held.clear();
        text.clear();
        // Dropped during the thread's teardown, when SPARE is gone, the vectors are freed.
        let _ = SPARE.try_with(|spare| *spare.borrow_mut() = (members, held, text));
    }
}

/// What the expression reads of a member, and where its fields start in `held` when it was
/// written with them.
struct Member {
    plan: Option<Rc<Plan>>,
    held: Option<u32>,
    /// Whether it is an array, whose items the plan reads.
    array: bool,
}

/// The value of a field written with its object.
#[derive(Clone, Copy)]
enum Held {
    /// A field the object lacks, or whose value JSON.stringify leaves out.
    Undefined,
    /// A field that threw while it was read with its object, read again alone.
    Unread,
    Null,
    Bool(bool),
    Number(f64),
    /// The range of the string in the shared text.
    String(u32, u32),
    /// The member that is the array or object.
    Array(u32),
    Object(u32),
}

/// The input of an evaluation, a JavaScript value.
pub struct JsSource {
    value: JsValue,
    plan: Option<Rc<Plan>>,
    shared: Rc<Shared>,
}

impl JsSource {
    /// The input of an evaluation with `options`, of which the expression reads what `plan` says.
    /// `scope` keeps the exception a level throws ([`Scope::input_exception`]).
    pub fn input(
        value: JsValue,
        plan: Option<Rc<Plan>>,
        scope: &Scope,
        options: &Options,
    ) -> JsSource {
        let (most, until) = match options.timeout {
            Some(_) => (TIMED_ITEMS, f64::NAN),
            None => (WHOLE_ITEMS, 0.0),
        };
        JsSource {
            value,
            plan,
            shared: Shared::new(scope.frame(), most, until),
        }
    }
}

impl<'a> Source<'a> for JsSource {
    fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        let parts = read_js(&self.value, INPUT, 0, 0, 0, 0.0);
        let parts = keep(&self.shared, parts)?;
        write(
            array(&self.shared, parts)?,
            sink,
            &self.shared,
            self.plan.as_ref(),
        )
    }
}

/// The arrays and objects of a level: the nodes the helper returned for them.
struct Nested {
    nodes: JsValue,
    shared: Rc<Shared>,
    this: Weak<Nested>,
    /// Where the level's members start in the shared members, when it was read with a plan:
    /// member `i` is at `base + i`, wrapping.
    base: Option<u32>,
}

impl Nested {
    /// A level whose members, read with a plan when `planned`, start at `base` in the shared
    /// members.
    fn new(nodes: JsValue, shared: &Rc<Shared>, planned: bool, base: u32) -> Rc<Nested> {
        Rc::new_cyclic(|this| Nested {
            nodes,
            shared: shared.clone(),
            this: this.clone(),
            base: planned.then_some(base),
        })
    }

    /// Runs `f` on member `index`, when the level was read with a plan.
    fn with_member<R>(&self, index: u32, f: impl FnOnce(&Member) -> Option<R>) -> Option<R> {
        let at = self.base?.wrapping_add(index);
        f(self.shared.members.borrow().get(at as usize)?)
    }

    /// What the expression reads of member `index`.
    fn plan(&self, index: u32) -> Option<Rc<Plan>> {
        self.with_member(index, |member| member.plan.clone())
    }

    /// Writes field `key` of member `index` to `sink` when it was written with the member:
    /// `false` when it was not. Out of line, as [`plan_member`].
    #[inline(never)]
    fn held_field(&self, index: u32, key: &str, sink: &mut Sink<'_, '_>) -> bool {
        let Some(held) = self.with_member(index, |member| {
            let at = member.plan.as_ref()?.position(key)?;
            let held = self.shared.held.borrow();
            held.get(member.held? as usize + at).copied()
        }) else {
            return false;
        };
        match held {
            Held::Unread => return false,
            Held::Undefined => {}
            Held::Null => sink.null(),
            Held::Bool(b) => sink.bool(b),
            Held::Number(n) => sink.number(n),
            Held::String(from, to) => {
                sink.string(&self.shared.text.borrow()[from as usize..to as usize]);
            }
            Held::Array(member) | Held::Object(member) => {
                // A member is read through its `Rc`, so the level is alive.
                let Some(this) = self.this.upgrade() else {
                    return false;
                };
                match held {
                    Held::Array(_) => sink.array_of(&this, member),
                    _ => sink.object_of(&this, member),
                }
            }
        }
        true
    }
}

impl Nested {
    /// Reads values of member `index` with `read`, given the number of values above which they
    /// are read as JSON text, and the time past which they are not: `None` when they were, and
    /// written to `sink`; otherwise what `read` returned.
    fn read_text(
        &self,
        index: u32,
        sink: &mut Sink<'_, '_>,
        read: impl Fn(u32, f64) -> Result<JsValue, JsValue>,
    ) -> Result<Option<JsValue>, String> {
        let parts = self.read_in_time(WHOLE, sink, &read)?;
        let Some(text) = parts.as_string() else {
            return Ok(Some(parts));
        };
        // Within the 1,000 levels the helpers read, counted from the input; a depth not read (it
        // cannot throw) refuses the text.
        let depth = read_depth(&self.nodes, index).unwrap_or(f64::INFINITY) as usize;
        if sink.json_members_at(&text, depth).is_ok() {
            return Ok(None);
        }
        // Text that does not parse (a lone surrogate, or nesting too deep): the values are read
        // again, one by one, and the levels below them too (`AGAIN`).
        self.read_in_time(u32::MAX, sink, &read).map(Some)
    }

    /// What `read` returns, given `n` and the time past which it reads no more: when it is, the
    /// evaluation fails.
    fn read_in_time(
        &self,
        n: u32,
        sink: &Sink<'_, '_>,
        read: &impl Fn(u32, f64) -> Result<JsValue, JsValue>,
    ) -> Result<JsValue, String> {
        let until = self.shared.until(sink);
        let parts = keep(&self.shared, read(n, until))?;
        if until == 0.0 || parts.as_bool() != Some(true) {
            return Ok(parts);
        }
        sink.check_limits()?;
        // The evaluation has time left, by a clock that was replaced or set back meanwhile: the
        // level is read whatever it takes, as the next deadline might be as wrong.
        keep(&self.shared, read(n, 0.0))
    }

    /// Reads the array of `length` items that member `index` is, [`PART`] at a time, looking at the
    /// evaluation's limits between them.
    #[cold]
    #[inline(never)]
    fn read_long(
        &self,
        index: u32,
        length: u32,
        plan: Option<&Rc<Plan>>,
        sink: &mut Sink<'_, '_>,
    ) -> Result<(), String> {
        if length > MAX_ITEMS {
            return Err(refused(
                &self.shared,
                format!("an array of {length} items is longer than the {MAX_ITEMS} that are read"),
            ));
        }
        let keys = plan.map_or(JsValue::UNDEFINED, |plan| plan.keys.clone());
        for from in (0..length).step_by(PART as usize) {
            sink.check_limits()?;
            sink.reserve((length - from) as usize);
            let to = (from + PART).min(length);
            let read = |n, until| read_part_js(&self.nodes, index, from, to, n, &keys, until);
            if let Some(parts) = self.read_text(index, sink, read)? {
                write(array(&self.shared, parts)?, sink, &self.shared, plan)?;
            }
        }
        Ok(())
    }
}

impl<'a> Sources<'a> for Nested {
    fn read(&self, index: u32, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        let (plan, array) = self
            .with_member(index, |member| Some((member.plan.clone(), member.array)))
            .unwrap_or((None, false));
        // An array of which the expression reads a few fields of each item.
        let items = plan
            .as_ref()
            .filter(|plan| array && !plan.keys.is_undefined());
        let most = self.shared.most;
        let read = |n, until| match items {
            Some(plan) => read_items_js(&self.nodes, index, n, &plan.keys, most, until),
            None => read_js(&self.nodes, LEVEL, index, n, most, until),
        };
        let parts = self.read_text(index, sink, read)?;
        let Some(parts) = parts else { return Ok(()) };
        match parts.dyn_into::<js_sys::Array>() {
            Ok(parts) => write(parts, sink, &self.shared, plan.as_ref()),
            // The length of an array read in parts, or null for a level too deep to be read.
            Err(other) => match other.as_f64() {
                Some(length) => self.read_long(index, length as u32, plan.as_ref(), sink),
                None => Err(refused(&self.shared, TOO_DEEP.into())),
            },
        }
    }

    fn read_field(&self, index: u32, key: &str, sink: &mut Sink<'_, 'a>) -> Result<bool, String> {
        if self.base.is_some() && self.held_field(index, key, sink) {
            return Ok(true);
        }
        let value = keep(&self.shared, read_field_js(&self.nodes, index, key))?;
        if let Some(n) = value.as_f64() {
            sink.number(n);
        } else if let Some(s) = value.as_string() {
            sink.string(&s);
        } else if let Some(b) = value.as_bool() {
            sink.bool(b);
        } else if value.is_null() {
            sink.null();
        } else if value.is_object() {
            // [6 or 7, the node]: the node is member 1 of a level of its own; [0] when the
            // object is too deep to be read.
            let array = match value.unchecked_ref::<js_sys::Array>().get(0).as_f64() {
                Some(6.0) => true,
                Some(7.0) => false,
                _ => return Err(refused(&self.shared, TOO_DEEP.into())),
            };
            let plan = self.plan(index).and_then(|plan| plan.field(key));
            let mut members = self.shared.members.borrow_mut();
            let base = (members.len() as u32).wrapping_sub(1);
            if plan.is_some() {
                members.push(Member {
                    plan: plan.clone(),
                    held: None,
                    array,
                });
            }
            drop(members);
            let level = Nested::new(value, &self.shared, plan.is_some(), base);
            if array {
                sink.array_of(&level, 1);
            } else {
                sink.object_of(&level, 1);
            }
        }
        Ok(true)
    }

    fn length(&self, index: u32) -> Option<usize> {
        // A length that throws, a proxy's, is left to the reading of the level.
        let length = read_length(&self.nodes, index).ok()?;
        (length >= 0.0 && length <= f64::from(u32::MAX)).then_some(length as usize)
    }

    fn read_item(&self, index: u32, item: usize, sink: &mut Sink<'_, 'a>) -> Result<bool, String> {
        let Ok(item) = u32::try_from(item) else {
            return Ok(false);
        };
        let parts = read_js(&self.nodes, ITEM, index, item, 0, 0.0);
        let parts = keep(&self.shared, parts)?;
        // Past the end of an array shortened since its length was read: read whole, the array
        // has no such item.
        if parts.is_undefined() {
            return Ok(false);
        }
        // The item is read as its array's plan says.
        let plan = self.plan(index);
        write(
            array(&self.shared, parts)?,
            sink,
            &self.shared,
            plan.as_ref(),
        )?;
        Ok(true)
    }
}

/// The result of a call to the helper, keeping the exception it throws. Its `message` is read
/// with `Reflect.get`, which catches a getter's exception: an exception thrown through Rust
/// would skip the evaluation's destructors.
fn keep(shared: &Shared, result: Result<JsValue, JsValue>) -> Result<JsValue, String> {
    result.map_err(|e| {
        let message = crate::convert::message(&e);
        crate::host::keep_input_exception(shared.frame, Some(e));
        message
    })
}

/// The `message` of a level that jlens refuses, forgetting what an earlier one threw, which the
/// evaluation went past.
#[cold]
fn refused(shared: &Shared, message: String) -> String {
    crate::host::keep_input_exception(shared.frame, None);
    message
}

/// The failure of a level nested more than 1,000 levels deep (`MAX_NESTING` in the helpers),
/// which is not read, as in the other bindings: the chain of nodes the helpers walk to find a
/// cycle stays short.
const TOO_DEEP: &str = "an array or object is nested more than 1000 levels deep";

/// The array a helper returned; null, for a level too deep to be read, is its failure, as
/// anything else would throw through Rust when indexed.
fn array(shared: &Shared, parts: JsValue) -> Result<js_sys::Array, String> {
    parts
        .dyn_into()
        .map_err(|_| refused(shared, TOO_DEEP.into()))
}

/// Writes the values the helper returned, `parts`, to `sink`. `plan` is what the expression
/// reads of the level: of each value when they are an array's items or the one value of an
/// item or the input, of the object when they are its fields.
fn write(
    parts: js_sys::Array,
    sink: &mut Sink<'_, '_>,
    shared: &Rc<Shared>,
    plan: Option<&Rc<Plan>>,
) -> Result<(), String> {
    let nums = parts
        .get(0)
        .unchecked_into::<js_sys::Float64Array>()
        .to_vec();
    let text = parts.get(1).as_string().unwrap_or_default();
    let mut nums = nums.into_iter();
    let head = nums.next().unwrap_or(0.0) as usize;
    sink.reserve(head / 2);
    let fields = head % 2 == 1;
    let mut text = Text::new(&text);
    // The members of the level, made when its first array or object is met. With a plan,
    // each member's is pushed to the shared members in the order of the members.
    let mut nested: Option<Rc<Nested>> = None;
    let mut next_nested = 0;
    while let Some(tag) = nums.next() {
        let value = match tag as u8 {
            1 => Entry::Null,
            2 => Entry::Bool(false),
            3 => Entry::Bool(true),
            4 => Entry::Number(nums.next().unwrap_or(f64::NAN)),
            5 => Entry::String(text.take(nums.next().unwrap_or(0.0) as usize)),
            6 => Entry::Array,
            7 => Entry::Object,
            8 => Entry::Some,
            _ => break,
        };
        let key = fields.then(|| text.take(nums.next().unwrap_or(0.0) as usize));
        if let Some(key) = key {
            sink.key(key);
        }
        match value {
            Entry::Null => sink.null(),
            Entry::Bool(b) => sink.bool(b),
            Entry::Number(n) => sink.number(n),
            Entry::String(s) => sink.string(s),
            Entry::Array | Entry::Object | Entry::Some => {
                let level = nested.get_or_insert_with(|| {
                    let base = shared.members.borrow().len() as u32;
                    Nested::new(parts.get(2), shared, plan.is_some(), base)
                });
                let member = next_nested;
                next_nested += 1;
                if let Some(plan) = plan {
                    let array = matches!(value, Entry::Array);
                    let some = matches!(value, Entry::Some);
                    let place = Place {
                        nums: &mut nums,
                        text: &mut text,
                        next_nested: &mut next_nested,
                    };
                    plan_member(shared, plan, key, array, some, place);
                }
                match value {
                    Entry::Array => sink.array_of(level, member),
                    _ => sink.object_of(level, member),
                }
            }
        }
    }
    Ok(())
}

/// Where a level's decoding is: the numbers and text left, and the next member's number.
struct Place<'p, 't, I> {
    nums: &'p mut I,
    text: &'p mut Text<'t>,
    next_nested: &'p mut u32,
}

/// Pushes to the shared members what the expression reads of a member of a level read with
/// `plan`, the value of field `key` or an item, an `array` or an object; with `some` of its
/// fields, which follow, kept. Out of line, so that a level read without a plan stays as
/// cheap as before plans.
#[inline(never)]
fn plan_member<I: Iterator<Item = f64>>(
    shared: &Shared,
    plan: &Rc<Plan>,
    key: Option<&str>,
    array: bool,
    some: bool,
    place: Place<'_, '_, I>,
) {
    let plan = match key {
        Some(key) => plan.field(key),
        None => Some(plan.clone()),
    };
    let at = shared.members.borrow().len();
    let held = plan.clone().filter(|_| some);
    shared.members.borrow_mut().push(Member {
        plan,
        held: None,
        array,
    });
    if let Some(plan) = held {
        let start = hold(shared, &plan, place);
        shared.members.borrow_mut()[at].held = Some(start);
    }
}

/// Keeps the values of the fields `plan` lists, which follow in the numbers, the arrays and
/// objects among them as the next members: where they start in the shared `held`.
fn hold<I: Iterator<Item = f64>>(shared: &Shared, plan: &Plan, place: Place<'_, '_, I>) -> u32 {
    let Place {
        nums,
        text,
        next_nested,
    } = place;
    let start = shared.held.borrow().len() as u32;
    for (_, field) in &plan.fields {
        let value = match nums.next().unwrap_or(0.0) as u8 {
            1 => Held::Null,
            2 => Held::Bool(false),
            3 => Held::Bool(true),
            4 => Held::Number(nums.next().unwrap_or(f64::NAN)),
            5 => {
                let s = text.take(nums.next().unwrap_or(0.0) as usize);
                let mut kept = shared.text.borrow_mut();
                let from = kept.len() as u32;
                kept.push_str(s);
                Held::String(from, kept.len() as u32)
            }
            tag @ (6 | 7) => {
                let member = *next_nested;
                *next_nested += 1;
                shared.members.borrow_mut().push(Member {
                    plan: field.clone(),
                    held: None,
                    array: tag == 6,
                });
                match tag {
                    6 => Held::Array(member),
                    _ => Held::Object(member),
                }
            }
            9 => Held::Unread,
            _ => Held::Undefined,
        };
        shared.held.borrow_mut().push(value);
    }
    start
}

enum Entry<'t> {
    Null,
    Bool(bool),
    Number(f64),
    String(&'t str),
    Array,
    Object,
    /// An object written with the fields its plan lists.
    Some,
}

/// The strings of a level, taken in turn by their lengths in UTF-16 code units.
struct Text<'t> {
    rest: &'t str,
    ascii: bool,
}

impl<'t> Text<'t> {
    fn new(text: &'t str) -> Text<'t> {
        Text {
            rest: text,
            ascii: text.is_ascii(),
        }
    }

    fn take(&mut self, units: usize) -> &'t str {
        let end = if self.ascii {
            units.min(self.rest.len())
        } else {
            let mut seen = 0;
            self.rest
                .char_indices()
                .find_map(|(i, c)| {
                    let at = (seen >= units).then_some(i);
                    seen += c.len_utf16();
                    at
                })
                .unwrap_or(self.rest.len())
        };
        let (taken, rest) = self.rest.split_at(end);
        self.rest = rest;
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::Text;

    #[test]
    fn text_is_taken_by_utf16_units() {
        let mut text = Text::new("aé𝄞bcd");
        assert_eq!(text.take(1), "a");
        assert_eq!(text.take(3), "é𝄞");
        assert_eq!(text.take(0), "");
        assert_eq!(text.take(2), "bc");
        assert_eq!(text.take(9), "d");
        let mut ascii = Text::new("abc");
        assert_eq!((ascii.take(2), ascii.take(5)), ("ab", "c"));
    }
}
