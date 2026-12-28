//! Conversions at the JavaScript boundary: values, offsets and errors.

use jlens_core::{Bindings, Offsets, Options, drop_json, format_json};
use serde::Serialize;
use serde_json::Value;
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;

use crate::engine::Entry;
use crate::host::Scope;

/// Rewrites every `span` and `range` object (`{start, end}`) of `value`, however deep, from byte
/// offsets to UTF-16 offsets.
pub fn convert_spans(offsets: &Offsets, value: &mut Value) {
    convert_spans_in(offsets, value, |_| true);
}

/// Rewrites the spans of the nodes of `tree`, an audit tree, from byte offsets to UTF-16
/// offsets. Only the nodes are walked: a captured value may have a field named `span` too.
pub fn convert_audit_spans(offsets: &Offsets, tree: &mut Value) {
    if let Some(root) = tree.get_mut("root") {
        convert_spans_in(offsets, root, |member| member == "children");
    }
}

/// Rewrites the spans of `value` and of what it holds in its members `within`, without recursion: a
/// tree nests more levels than the engine's stack may hold (0.41 #13).
fn convert_spans_in(offsets: &Offsets, value: &mut Value, within: fn(&str) -> bool) {
    if offsets.is_ascii() {
        return;
    }
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            Value::Array(items) => pending.extend(items),
            Value::Object(map) => {
                for (key, member) in map.iter_mut() {
                    match member {
                        Value::Object(span)
                            if (key == "span" || key == "range") && span.len() == 2 =>
                        {
                            convert_bounds(offsets, span);
                        }
                        member if within(key) => pending.push(member),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Rewrites the `start` and `end` of a span from byte offsets to UTF-16 offsets.
pub fn convert_bounds(offsets: &Offsets, span: &mut serde_json::Map<String, Value>) {
    for bound in ["start", "end"] {
        if let Some(n) = span.get(bound).and_then(Value::as_u64) {
            span.insert(bound.into(), offsets.to_utf16(n as usize).into());
        }
    }
}

/// The text of `value`, the argument `what`, `None` for `undefined` and `null`; a `TypeError` when
/// it is not a string. For an argument after others: the generated module refuses a value that
/// is no string for a parameter of type `String` too, but keeps the arguments before it.
pub fn optional_text(value: Option<&JsValue>, what: &str) -> Result<Option<String>, JsValue> {
    let Some(value) = value.filter(|value| !value.is_null() && !value.is_undefined()) else {
        return Ok(None);
    };
    match value.as_string() {
        Some(text) => Ok(Some(text)),
        None => Err(type_error(&format!("{what} must be a string"))),
    }
}

/// The levels of arrays and objects a value nests, as many as `Document::parse` reads.
pub const LEVELS: usize = 1_000;

/// Converts a JS value to JSON, through `JSON.stringify`. `undefined` (and values that
/// stringify to nothing, such as functions) become `None`: for a value of the expression's, its
/// input or a variable. The options and declarations of a call are read by [`data`].
pub fn from_js(value: &JsValue, what: &str) -> Result<Option<Value>, JsValue> {
    from_js_within(value, what, LEVELS)
}

/// As [`from_js`], of a value that nests at most `levels` levels.
pub fn from_js_within(
    value: &JsValue,
    what: &str,
    levels: usize,
) -> Result<Option<Value>, JsValue> {
    if value.is_undefined() {
        return Ok(None);
    }
    let text = stringify(value, what)?;
    match text.as_string() {
        Some(text) => parse_json(&text, what, levels).map(Some),
        None => Ok(None),
    }
}

/// The JSON of `value`, the options or declarations of a call named `what`, as [`data`] reads it:
/// `None` for `undefined` and `null`, which both mean that none are given.
pub fn given(value: &JsValue, what: &str) -> Result<Option<Value>, JsValue> {
    Ok(data(value, what)?.filter(|json| !json.is_null()))
}

/// The JSON of `value`, what a call is given as data, named `what`: `None` for `undefined`. A
/// function or a symbol in its place, or in that of a member at any level, is a `TypeError` that
/// names it: `JSON.stringify` leaves it out, so the call would go on as if it had not been given
/// (0.40 #62, 0.41 #13).
pub fn data(value: &JsValue, what: &str) -> Result<Option<Value>, JsValue> {
    if value.is_undefined() {
        return Ok(None);
    }
    let text = data_text(value, what).map_err(|e| no_json(what, &e))?;
    let Some(text) = text.as_string() else {
        return Err(type_error(&format!("{what} has no JSON form")));
    };
    if let Some(place) = text.strip_prefix('!') {
        return Err(type_error(&format!(
            "{place} is a function or a symbol, which has no JSON form"
        )));
    }
    parse_json(&text, what, LEVELS).map(Some)
}

/// `JSON.stringify(value)`, its exception a `TypeError` that names `what`.
fn stringify(value: &JsValue, what: &str) -> Result<JsValue, JsValue> {
    js_sys::JSON::stringify(value)
        .map(JsValue::from)
        .map_err(|e| no_json(what, &e))
}

/// The `TypeError` of a value named `what` that JSON cannot hold, for the exception `e`. Its
/// message is read with [`message`]: formatting it with `Debug` would run its getters, and walk
/// a circular array, with no `catch` (0.38 #25).
fn no_json(what: &str, e: &JsValue) -> JsValue {
    type_error(&format!(
        "{what} cannot be converted to JSON: {}",
        message(e)
    ))
}

/// The message of an exception: its `message`, read with `Reflect.get`, which catches a
/// getter's exception (one thrown through Rust would skip the evaluation's destructors), or the
/// exception itself when it is a string; otherwise "an exception".
pub fn message(e: &JsValue) -> String {
    let message = match e.is_object() {
        true => js_sys::Reflect::get(e, &JsValue::from_str("message"))
            .ok()
            .and_then(|m| m.as_string()),
        false => e.as_string(),
    };
    message.unwrap_or_else(|| "an exception".into())
}

/// Converts a JS value to a jlens document, through `JSON.stringify` and a parse straight into
/// the internal representation. `undefined` (and values that stringify to nothing) become `None`.
pub fn document(value: &JsValue, what: &str) -> Result<Option<jlens_core::Document>, JsValue> {
    if value.is_undefined() {
        return Ok(None);
    }
    let text = stringify(value, what)?;
    match text.as_string() {
        Some(text) => well_formed(&text, jlens_core::Document::parse)
            .map(Some)
            .map_err(|e| type_error(&format!("{what} is not valid JSON: {e}"))),
        None => Ok(None),
    }
}

/// Parses the JSON text of a JavaScript value as the input is read: arrays and objects nested
/// up to `levels` levels (`serde_json` alone stops at 128), and a lone surrogate U+FFFD.
fn parse_json(text: &str, what: &str, levels: usize) -> Result<Value, JsValue> {
    well_formed(text, |text| {
        let mut deserializer = serde_json::Deserializer::from_str(text);
        deserializer.disable_recursion_limit();
        let value = serde::de::DeserializeSeed::deserialize(Deep(levels), &mut deserializer)?;
        deserializer.end()?;
        Ok(value)
    })
    .map_err(|e| type_error(&format!("{what} is not valid JSON: {e}")))
}

/// `parse(text)`, or, when that fails and `text` escapes a lone surrogate (as `JSON.stringify`
/// writes one), `parse` of the text with each lone surrogate U+FFFD, as the input reads it.
/// Valid text pays nothing more.
fn well_formed<T>(
    text: &str,
    parse: impl Fn(&str) -> serde_json::Result<T>,
) -> serde_json::Result<T> {
    reading(|| {
        parse(text).or_else(|e| match replace_lone_surrogates(text) {
            Some(text) => parse(&text),
            None => Err(e),
        })
    })
}

/// Runs `read`, which nests as deep as the JSON text it reads. The engine's stack is looked at as
/// for any call that does not evaluate, also when an evaluation reads the text (its input, a
/// variable, what a host function gave), whose own first look comes later (0.41 #13).
pub fn reading<T>(read: impl FnOnce() -> T) -> T {
    let _part = Entry::part();
    read()
}

/// JSON text with each escape of a lone surrogate (`\ud800`, not part of a pair) replaced with
/// `�`; `None` when it has none.
fn replace_lone_surrogates(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let unit = |at: usize| -> Option<u16> {
        let escape = bytes.get(at..at + 6)?;
        if escape[0] != b'\\' || escape[1] != b'u' {
            return None;
        }
        u16::from_str_radix(std::str::from_utf8(&escape[2..]).ok()?, 16).ok()
    };
    let (mut out, mut copied, mut string, mut i) = (String::new(), 0, false, 0);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => string = !string,
            b'\\' if string => {
                if let Some(u) = unit(i) {
                    let paired = (0xD800..0xDC00).contains(&u)
                        && unit(i + 6).is_some_and(|low| (0xDC00..0xE000).contains(&low));
                    if paired {
                        i += 12;
                        continue;
                    }
                    if (0xD800..0xE000).contains(&u) {
                        out.push_str(&text[copied..i]);
                        out.push_str("\\ufffd");
                        copied = i + 6;
                    }
                    i += 6;
                    continue;
                }
                // Any other escape is two bytes: `\"` does not end the string.
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    (copied > 0).then(|| out + &text[copied..])
}

/// Deserializes a `serde_json::Value` that nests at most `.0` levels: an array or object nested
/// deeper fails, as in `Document::parse`, and so does one for which the stack is too small
/// (WebAssembly's cannot grow).
struct Deep(usize);

impl Deep {
    /// The levels left inside an array or object at this one. The memory is grown ahead of what
    /// it holds, as `Document::parse` grows it.
    fn deeper<E: serde::de::Error>(&self) -> Result<usize, E> {
        jlens_core::memory::grow_ahead();
        let Some(left) = self.0.checked_sub(1) else {
            return Err(E::custom("a value is nested more than 1000 levels deep"));
        };
        if jlens_core::stack::exhausted() {
            return Err(E::custom(
                "the stack is too small for a value nested so deeply",
            ));
        }
        Ok(left)
    }
}

impl<'de> serde::de::DeserializeSeed<'de> for Deep {
    type Value = Value;

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Deep {
    type Value = Value;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value, E> {
        Ok(Value::Bool(b))
    }

    fn visit_i64<E>(self, n: i64) -> Result<Value, E> {
        Ok(Value::from(n))
    }

    fn visit_u64<E>(self, n: u64) -> Result<Value, E> {
        Ok(Value::from(n))
    }

    fn visit_f64<E>(self, n: f64) -> Result<Value, E> {
        Ok(serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, s: &str) -> Result<Value, E> {
        jlens_core::memory::grow_ahead();
        Ok(Value::String(s.to_owned()))
    }

    fn visit_string<E>(self, s: String) -> Result<Value, E> {
        Ok(Value::String(s))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    // What was read before an error is dropped without recursion (0.39 #40).
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let left = self.deeper()?;
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        loop {
            match seq.next_element_seed(Deep(left)) {
                Ok(Some(item)) => items.push(item),
                Ok(None) => return Ok(Value::Array(items)),
                Err(e) => {
                    drop_json(Value::Array(items));
                    return Err(e);
                }
            }
        }
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let left = self.deeper()?;
        let mut fields = serde_json::Map::new();
        loop {
            let field = map.next_key::<String>().and_then(|key| match key {
                Some(key) => Ok(Some((key, map.next_value_seed(Deep(left))?))),
                None => Ok(None),
            });
            match field {
                Ok(Some((key, value))) => {
                    if let Some(replaced) = fields.insert(key, value) {
                        drop_json(replaced);
                    }
                }
                Ok(None) => return Ok(Value::Object(fields)),
                Err(e) => {
                    drop_json(Value::Object(fields));
                    return Err(e);
                }
            }
        }
    }
}

/// A JSON value, dropped without recursion: it nests up to 1,000 levels, more in a schema
/// written by `to_json_schema` (0.39 #40).
pub struct Owned(pub Option<Value>);

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            drop_json(value);
        }
    }
}

/// Converts JSON to a JS value, through `JSON.parse`. Numbers are formatted the way
/// JavaScript formats them, so they round-trip exactly. The exception of a text the engine
/// cannot hold is returned (a `RangeError` past its longest string, which a value within the
/// default limits reaches: a string of 90 MB of `\u0000` is written six times as long), never
/// a trap, which would skip the destructors that release the expression and the registry of
/// host functions.
pub fn to_js(value: &Value) -> Result<JsValue, JsValue> {
    js_sys::JSON::parse(&format_json(value, false))
}

/// Runs `call`, which does not evaluate: `D1011` where the engine's stack has no room for all of it,
/// as what cannot fail in it gives less than the whole there (0.41 #13).
pub fn aside<T>(call: impl FnOnce() -> Result<T, JsValue>) -> Result<T, JsValue> {
    install_hooks();
    let entry = Entry::aside();
    let given = call()?;
    match entry.ran_short() {
        true => Err(too_deep()),
        false => Ok(given),
    }
}

/// The error of a call that does not evaluate, where the engine's stack has no room for it.
#[cold]
fn too_deep() -> JsValue {
    js_error(&jlens_core::Error::new("D1011"), &Offsets::new(""))
}

/// Serializes a Rust value to a JS value through JSON.
pub fn ser_to_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    // It fails for a value too deep for the stack alone.
    let json = serde_json::to_value(value).map_err(|_| too_deep())?;
    let js = to_js(&json);
    drop_json(json);
    js
}

/// A function registered on an expression with `registerFunction`.
#[derive(Clone)]
pub struct Registered {
    pub name: String,
    pub function: js_sys::Function,
    pub signature: Option<String>,
}

/// Reads the `bindings` argument (`undefined`, `null` or an object), after the functions
/// registered on the expression. A function in the bindings becomes a host function of `scope`,
/// and replaces a registered function of the same name. An exception thrown while the bindings
/// are read (by a getter or a Proxy) is returned, so that the scope is dropped before it is
/// rethrown.
pub fn bindings(
    value: &JsValue,
    scope: &Scope,
    registered: &[Registered],
) -> Result<Bindings, JsValue> {
    let mut out = Bindings::new();
    for r in registered {
        let function = scope.function(&r.name, &r.function, r.signature.as_deref())?;
        out = out.function(r.name.clone(), function);
    }
    if value.is_undefined() || value.is_null() {
        return Ok(out);
    }
    let entries = entries(value)?;
    if !entries.is_object() {
        return Err(type_error("bindings must be an object"));
    }
    for entry in entries.unchecked_into::<js_sys::Array>().iter() {
        let entry: js_sys::Array = entry.unchecked_into();
        let Some(name) = entry.get(0).as_string() else {
            continue;
        };
        let value = entry.get(1);
        if let Some(function) = value.dyn_ref::<js_sys::Function>() {
            let function = scope.function(&name, function, None)?;
            out = out.function(name, function);
        } else if let Some(json) = from_js(&value, &format!("binding {name}"))? {
            out = out.var(name, json);
        }
    }
    Ok(out)
}

#[wasm_bindgen(inline_js = r#"
const read = new Float64Array(18);
let nowText = "";
let set = 0;

// Writes the tag and number of option `i` into `read`. The tag is 0 for undefined or null, 1 for
// a number, 2 for a Date (`now` only: its time, NaN when invalid), 3 for a string (`now` only,
// kept until jlensNow gives it) and 4 for anything else. No code of the caller runs here: a Date is told
// by `getTime`, which throws for anything else, not by `Object.prototype.toString`, which reads
// `Symbol.toStringTag` (a getter there could evaluate, and write the options of its call).
function put(i, v) {
  let tag = 4;
  let n = 0;
  if (v === undefined || v === null) tag = 0;
  else if (typeof v === "number") (tag = 1), (n = v);
  else if (i === 6 && typeof v === "string") (tag = 3), (nowText = v);
  else if (i === 6 && typeof v === "object") {
    try {
      n = Date.prototype.getTime.call(v);
      tag = 2;
    } catch {}
  }
  read[2 * i] = tag;
  read[2 * i + 1] = n;
  if (tag !== 0) set = 1;
}

// The entries of the bindings `value`, an object; -1 when it is an array (or a Proxy of one),
// or not an object. An exception (a Proxy, a getter) is let through, caught by Rust.
export function jlensEntries(value) {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return -1;
  return Object.entries(value);
}

// Reads the evaluation options into `read`, in the order of `convert::options`. Each option is
// read once, as a property (getters and inherited properties included, `toJSON` not called),
// each at its own site, which V8 caches for the shape of the options. Returns -1 when `options`
// is not a plain object, 0 when no option is set, and 1 otherwise.
export function jlensOptions(options) {
  if (typeof options !== "object" || Array.isArray(options)) return -1;
  // All read before any is written: a getter may evaluate, and write the options of its call.
  const timeout = options.timeout;
  const maxDepth = options.maxDepth;
  const maxSteps = options.maxSteps;
  const maxStringLength = options.maxStringLength;
  const maxArrayLength = options.maxArrayLength;
  const maxResultSize = options.maxResultSize;
  const maxBacktrackStack = options.maxBacktrackStack;
  const now = options.now;
  const seed = options.seed;
  set = 0;
  put(0, timeout);
  put(1, maxDepth);
  put(2, maxSteps);
  put(3, maxStringLength);
  put(4, maxArrayLength);
  put(5, maxResultSize);
  put(6, now);
  put(7, seed);
  put(8, maxBacktrackStack);
  return set;
}

export function jlensOptionsRead() {
  return read;
}

export function jlensNow() {
  const text = nowText;
  nowText = "";
  return text;
}

// The text of `JSON.stringify(value)`, with one difference: where `value`, named `what`, is a
// function or a symbol, or has one at any level, which would be left out, the text is `!` and its
// place, as `what.key[0].key`.
export function jlensData(value, what) {
  // The arrays and objects around what is being written, and the key of each in the one before.
  const around = [];
  const keys = [];
  const within = (holder) => {
    while (around.length > 0 && around[around.length - 1] !== holder) {
      around.pop();
      keys.pop();
    }
  };
  let place;
  try {
    return JSON.stringify(value, function (key, v) {
      const type = typeof v;
      if (type === "function" || type === "symbol") {
        within(this);
        place = what;
        [...keys, key].slice(1).forEach((key, i) => {
          place += Array.isArray(around[i]) ? `[${key}]` : `.${key}`;
        });
        throw place;
      }
      if (type === "object" && v !== null) {
        within(this);
        around.push(v);
        keys.push(key);
      }
      return v;
    });
  } catch (e) {
    if (place === undefined) throw e;
    return `!${place}`;
  }
}
"#)]
extern "C" {
    #[wasm_bindgen(catch, js_name = jlensOptions)]
    fn read_options(options: &JsValue) -> Result<i32, JsValue>;
    #[wasm_bindgen(catch, js_name = jlensEntries)]
    fn entries(value: &JsValue) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = jlensOptionsRead)]
    fn options_read() -> js_sys::Float64Array;
    #[wasm_bindgen(js_name = jlensNow)]
    fn options_now() -> String;
    #[wasm_bindgen(catch, js_name = jlensData)]
    fn data_text(value: &JsValue, what: &str) -> Result<JsValue, JsValue>;
}

thread_local! {
    /// The array `jlensOptions` writes into.
    static OPTIONS_READ: js_sys::Float64Array = options_read();
    /// `$toMillis`, for a timestamp given as a string.
    static TO_MILLIS: jlens_core::Expression =
        jlens_core::Expression::compile("$toMillis($t)").expect("a valid expression");
}

/// An option, as `jlensOptions` reads it.
enum Opt {
    Unset,
    Number(f64),
    Date(f64),
    Text,
    Other,
}

/// Reads the evaluation options: `timeout` (milliseconds), `maxDepth`, `maxSteps`,
/// `maxStringLength`, `maxArrayLength`, `maxResultSize`, `maxBacktrackStack`, `now` and `seed`.
/// They are read from
/// the object itself, not through JSON: `undefined` and `null` mean the default, a number must
/// be finite, and `now` may be a `Date`.
pub fn options(options: Option<&JsValue>) -> Result<Options, JsValue> {
    let mut out = Options::default();
    let Some(options) = options else {
        return Ok(out);
    };
    match read_options(options)? {
        -1 => return Err(type_error("options must be an object")),
        0 => return Ok(out),
        _ => {}
    }
    let mut read = [0.0; 18];
    OPTIONS_READ.with(|array| array.copy_to(&mut read));
    let get = |i: usize| match read[2 * i] as u8 {
        0 => Opt::Unset,
        1 => Opt::Number(read[2 * i + 1]),
        2 => Opt::Date(read[2 * i + 1]),
        3 => Opt::Text,
        _ => Opt::Other,
    };
    // Taken here, for the helper not to keep it when an option before it is refused.
    let now_text = matches!(get(6), Opt::Text).then(options_now);
    // A non-negative integer below 2^64.
    let integer = |i: usize, key: &str| -> Result<Option<u64>, JsValue> {
        match get(i) {
            Opt::Unset => Ok(None),
            Opt::Number(n) if n >= 0.0 && n.fract() == 0.0 && n < u64::MAX as f64 => {
                Ok(Some(n as u64))
            }
            _ => Err(type_error(&format!(
                "options.{key} must be a non-negative integer"
            ))),
        }
    };
    // A count larger than the address space limits nothing more than the largest one.
    let count = |i: usize, key: &str| -> Result<Option<usize>, JsValue> {
        Ok(integer(i, key)?.map(|n| usize::try_from(n).unwrap_or(usize::MAX)))
    };
    match get(0) {
        Opt::Unset => {}
        Opt::Number(ms) if ms >= 0.0 && ms.is_finite() => {
            // A timeout too long for a `Duration` never expires.
            out.timeout = std::time::Duration::try_from_secs_f64(ms / 1000.0).ok();
        }
        _ => {
            return Err(type_error(
                "options.timeout must be a number of milliseconds",
            ));
        }
    }
    out.max_depth = count(1, "maxDepth")?;
    out.max_steps = integer(2, "maxSteps")?;
    out.max_string_length = count(3, "maxStringLength")?;
    out.max_array_length = count(4, "maxArrayLength")?;
    out.max_result_size = count(5, "maxResultSize")?;
    let now = match get(6) {
        Opt::Unset => None,
        Opt::Number(ms) | Opt::Date(ms) => Some(millis(ms)),
        Opt::Text => Some(timestamp(&now_text.unwrap_or_default())),
        Opt::Other => Some(None),
    };
    if let Some(now) = now {
        out.now = Some(now.ok_or_else(|| {
            type_error(
                "options.now must be milliseconds since the epoch, a Date or an ISO 8601 timestamp",
            )
        })?);
    }
    out.seed = integer(7, "seed")?;
    out.max_backtrack_stack = count(8, "maxBacktrackStack")?;
    Ok(out)
}

/// The milliseconds of a JavaScript date, from `-8.64e15` to `8.64e15`, as in Java.
const MAX_NOW: i64 = 8_640_000_000_000_000;

/// An integer number of milliseconds since the epoch within [`MAX_NOW`] of it, or `None` (an
/// invalid `Date` is `NaN`).
fn millis(ms: f64) -> Option<i64> {
    (ms.fract() == 0.0 && ms.abs() <= MAX_NOW as f64).then_some(ms as i64)
}

/// The milliseconds of an ISO 8601 timestamp.
fn timestamp(text: &str) -> Option<i64> {
    TO_MILLIS.with(
        |expr| match expr.evaluate(None, &Bindings::new().var("t", text)) {
            Ok(Some(Value::Number(n))) => n.as_f64().and_then(millis),
            _ => None,
        },
    )
}

/// The fields of a jlens error but its `value`, as JSON, with offsets in UTF-16 code units: the
/// value is written from the error, not copied, by [`set_error_value`].
pub fn error_fields(err: &jlens_core::Error, offsets: &Offsets) -> serde_json::Map<String, Value> {
    let mut map = serde_json::Map::new();
    map.insert("code".into(), err.code().into());
    map.insert("message".into(), err.message().into());
    if let Some(position) = err.position() {
        map.insert("position".into(), position.into());
    }
    if let Some(span) = err.span() {
        map.insert("start".into(), offsets.to_utf16(span.start).into());
        map.insert("end".into(), offsets.to_utf16(span.end).into());
    }
    if let Some(token) = err.token() {
        map.insert("token".into(), token.into());
    }
    map
}

/// A JS `Error` named `JlensError`, carrying the fields of [`error_fields`] and the error's
/// `value`.
pub fn js_error(err: &jlens_core::Error, offsets: &Offsets) -> JsValue {
    let mut fields = error_fields(err, offsets);
    let message = fields.shift_remove("message");
    let message = message.as_ref().and_then(Value::as_str).unwrap_or_default();
    let error = crate::engine::error(message, &format_json(&Value::Object(fields), false));
    set_error_value(&error, err);
    error
}

/// `exception`, which a host function threw for `err`, given the `position` and the `token` of
/// `err`, those of the call, when it is an object that has none. `own` is given for the
/// `JlensError` of an error of the evaluation's own that the function let through, the message
/// it was thrown with: it gets the `start` and the `end` too, and the message of `err`, unless
/// the function wrote another. A function called with arguments that its signature refuses has
/// neither a place nor a name until the host function's call gives it its own (0.41 #15).
pub fn locate(
    exception: JsValue,
    own: Option<&str>,
    err: &jlens_core::Error,
    offsets: &Offsets,
) -> JsValue {
    let fields = Value::Object(error_fields(err, offsets));
    crate::engine::locate(&exception, &format_json(&fields, false), own);
    exception
}

/// Sets the `value` of `err` on `target`, written from the error, not copied: it nests up to
/// 1,000 levels (0.39 #40). Left out when it cannot be converted (a text past the engine's
/// longest string): the error is thrown or reported without it.
pub fn set_error_value(target: &JsValue, err: &jlens_core::Error) {
    if let Some(Ok(value)) = err.value().map(to_js) {
        let _ = js_sys::Reflect::set(target, &JsValue::from_str("value"), &value);
    }
}

// Named in release builds too, where `install_hooks` does not call it, so that cargo's
// `unused_dependencies` lint does not flag the dependency.
#[cfg(not(debug_assertions))]
use console_error_panic_hook as _;

/// Has jlens look at the engine's stack, and reports Rust panics on the browser console (debug
/// builds only).
pub fn install_hooks() {
    crate::engine::install();
    #[cfg(debug_assertions)]
    console_error_panic_hook::set_once();
}

/// A JS `TypeError` for invalid arguments.
pub fn type_error(message: &str) -> JsValue {
    crate::engine::type_error(message)
}
