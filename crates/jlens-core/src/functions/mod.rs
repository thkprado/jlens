//! The built-in function library. Ported from jsonata-js `src/functions.js` and
//! `src/datetime.js` (MIT).
//!
//! Every built-in is described by a `Native` entry: its name, signature, declared parameter
//! names (used when it is partially applied), category, a one-line summary and implementation.
//! The table is the single source of truth for evaluation, editor completion and the generated
//! function reference ([`catalog`]).

mod collections;
mod numeric;
mod parse;
mod strings;

pub(crate) use numeric::{Decimal, Picture};

use std::sync::OnceLock;

use serde::Serialize;

use crate::error::{Error, Result};
use crate::eval::{Env, Evaluator};
use crate::signature::Signature;
use crate::value::{self, Function, Value, Visits};

/// The context of a call to a built-in function.
pub(crate) struct Call<'c, 'a> {
    /// The context value of the call (the input of the function call expression).
    pub input: &'c Value<'a>,
    /// The environment of the call.
    pub env: &'c Env<'a>,
    /// The arguments jsonata-js passes as they are, one bit each from the lowest: all of them in
    /// a tail call, which the trampoline makes, and those a partial application bound. It wraps
    /// a function among the others in a closure that applies it with no input, so a call that
    /// takes the context, in tail position of a lambda's body, takes null there; a lambda passed
    /// as it is takes the input it was made in (0.36 #19).
    pub unwrapped: u64,
}

impl Call<'_, '_> {
    /// Whether the argument at `index` is passed as it is ([`Self::unwrapped`]).
    pub fn unwrapped(&self, index: usize) -> bool {
        index < 64 && self.unwrapped & (1 << index) != 0
    }
}

pub(crate) type NativeImpl =
    for<'a> fn(&mut Evaluator<'_, 'a>, Vec<Value<'a>>, &Call<'_, 'a>) -> Result<Value<'a>>;

/// Groups of built-in functions, as in the JSONata documentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    /// `$string`, `$substring`, `$replace`, ...
    String,
    /// `$number`, `$round`, `$formatNumber`, ...
    Numeric,
    /// `$sum`, `$count`, `$max`, `$min`, `$average`.
    Aggregation,
    /// `$boolean`, `$not`, `$exists`.
    Boolean,
    /// `$count`, `$append`, `$sort`, `$distinct`, ...
    Array,
    /// `$keys`, `$lookup`, `$merge`, `$each`, ...
    Object,
    /// `$map`, `$filter`, `$reduce`, `$single`, `$sift`.
    HigherOrder,
    /// `$now`, `$fromMillis`, `$toMillis`, ...
    DateTime,
    /// `$base64encode`, `$encodeUrl`, ...
    Encoding,
    /// `$type`, `$eval`, `$error`, `$assert`, `$clone`.
    Misc,
}

/// A built-in function.
pub(crate) struct Native {
    pub name: &'static str,
    pub signature: Option<Signature>,
    /// Parameter names of the reference implementation, used for partial application.
    pub params: &'static [&'static str],
    /// Number of parameters before any default value (JavaScript `Function.length`).
    pub arity: usize,
    pub category: Category,
    pub summary: &'static str,
    pub imp: NativeImpl,
    /// The parameters whose strings the function reads, by bit ([`Signature::texts`]): their
    /// bytes are counted at the call, where every function's path meets (0.40 #29).
    pub texts: u64,
}

/// Public description of a built-in function.
#[derive(Debug, Clone, Serialize)]
pub struct FunctionInfo {
    /// The name, without the leading `$`.
    pub name: &'static str,
    /// The signature, such as `<s-nn?:s>`.
    pub signature: String,
    /// Parameter names.
    pub params: &'static [&'static str],
    /// The group the function belongs to.
    pub category: Category,
    /// One-line description.
    pub summary: &'static str,
}

pub(crate) fn arg<'a>(args: &[Value<'a>], i: usize) -> Value<'a> {
    args.get(i).cloned().unwrap_or_default()
}

pub(crate) fn num<'a>(args: &[Value<'a>], i: usize) -> Option<f64> {
    args.get(i).and_then(Value::as_number)
}

pub(crate) fn text<'a>(args: &[Value<'a>], i: usize) -> Option<crate::value::Text> {
    match args.get(i) {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

macro_rules! natives {
    ($( $name:literal $sig:literal [$($param:literal),*] $arity:literal $cat:ident $summary:literal => $imp:expr ;)*) => {
        fn build() -> Vec<Native> {
            vec![$({
                let signature = Signature::parse($sig).expect("valid built-in signature");
                Native {
                    name: $name,
                    texts: signature.texts(),
                    signature: Some(signature),
                    params: &[$($param),*],
                    arity: $arity,
                    category: Category::$cat,
                    summary: $summary,
                    imp: $imp,
                }
            }),*]
        }
    };
}

use collections as c;
use numeric as n;
use strings as s;

natives! {
    // Aggregation
    "sum" "<a<n>:n>" ["array"] 1 Aggregation "Sum of an array of numbers" => |ev, a, _| sum(&arg(&a, 0), &mut ev.visits());
    "count" "<a:n>" ["array"] 1 Aggregation "Number of items in an array" => |_, a, _| Ok(match arg(&a, 0) {
        Value::Undefined => Value::Number(0.0),
        Value::Array(arr) => Value::Number(arr.len() as f64),
        _ => Value::Number(1.0),
    });
    "max" "<a<n>:n>" ["array"] 1 Aggregation "Largest number in an array" => |ev, a, _| extreme(&arg(&a, 0), js_max, &mut ev.visits());
    "min" "<a<n>:n>" ["array"] 1 Aggregation "Smallest number in an array" => |ev, a, _| extreme(&arg(&a, 0), js_min, &mut ev.visits());
    "average" "<a<n>:n>" ["array"] 1 Aggregation "Mean of an array of numbers" => |ev, a, _| {
        let items = arg(&a, 0);
        let Some(arr) = items.as_array().filter(|a| !a.items().is_empty()) else {
            return Ok(Value::Undefined);
        };
        // Each item is a visit, as `$sum` counts them.
        ev.visits().add(arr.items().len())?;
        let numbers = || arr.items().iter().filter_map(Value::as_number);
        mean(numbers().sum(), arr.len(), numbers)
    };

    // String
    "string" "<x-b?:s>" ["arg", "prettify"] 1 String "Casts a value to a string; objects and arrays become JSON" => |ev, a, _| {
        // A string is its own result, shared, not copied (0.40 #29).
        if let Value::String(s) = arg(&a, 0) {
            return Ok(Value::String(s));
        }
        let pretty = matches!(arg(&a, 1), Value::Bool(true));
        Ok(to_string(&arg(&a, 0), pretty, ev.max_string_length(), &mut ev.visits())?.map_or(Value::Undefined, Value::string))
    };
    "substring" "<s-nn?:s>" ["str", "start", "length"] 3 String "Characters from a start position, optionally limited to a length" => s::substring;
    "substringBefore" "<s-s:s>" ["str", "chars"] 2 String "The part of a string before the first occurrence of a substring" => s::substring_before;
    "substringAfter" "<s-s:s>" ["str", "chars"] 2 String "The part of a string after the first occurrence of a substring" => s::substring_after;
    "lowercase" "<s-:s>" ["str"] 1 String "Converts a string to lower case" => s::lowercase;
    "uppercase" "<s-:s>" ["str"] 1 String "Converts a string to upper case" => s::uppercase;
    "length" "<s-:n>" ["str"] 1 String "Number of characters in a string" => s::length;
    "trim" "<s-:s>" ["str"] 1 String "Normalizes and trims whitespace" => s::trim;
    "pad" "<s-ns?:s>" ["str", "width", "char"] 3 String "Pads a string to a width; positive pads on the right, negative on the left" => s::pad;
    "match" "<s-f<s:o>n?:a<o>>" ["str", "regex", "limit"] 3 String "Matches a regular expression, returning the matches with their positions and groups" => s::match_;
    "contains" "<s-(sf):b>" ["str", "token"] 2 String "Whether a string contains a substring or matches a regular expression" => s::contains;
    "replace" "<s-(sf)(sf)n?:s>" ["str", "pattern", "replacement", "limit"] 4 String "Replaces occurrences of a substring or regular expression" => s::replace;
    "split" "<s-(sf)n?:a<s>>" ["str", "separator", "limit"] 3 String "Splits a string by a separator or regular expression" => s::split;
    "join" "<a<s>s?:s>" ["strs", "separator"] 2 String "Joins an array of strings with an optional separator" => s::join;
    "formatNumber" "<n-so?:s>" ["value", "picture", "options"] 3 Numeric "Formats a number with an XPath picture string" => n::format_number;
    "formatBase" "<n-n?:s>" ["value", "radix"] 2 Numeric "Formats a number in another base (2 to 36)" => n::format_base;
    "formatInteger" "<n-s:s>" ["value", "picture"] 2 Numeric "Formats an integer with an XPath picture string (words, roman, letters, digits)" => |ev, a, _| match num(&a, 0) {
        None => Ok(Value::Undefined),
        Some(v) => crate::datetime::format_integer(v, &text(&a, 1).unwrap_or_default(), ev.max_string_length(), ev).map(Value::string),
    };
    "parseInteger" "<s-s:n>" ["value", "picture"] 2 Numeric "Parses an integer written according to an XPath picture string" => |_, a, _| match text(&a, 0) {
        None => Ok(Value::Undefined),
        // The text is read whole, its bytes counted at the call (0.39 #42, 0.40 #29).
        Some(v) => crate::datetime::parse_integer(&v, &text(&a, 1).unwrap_or_default()).and_then(value::finite),
    };

    // Numeric
    "number" "<(nsb)-:n>" ["arg"] 1 Numeric "Casts a value to a number" => n::number;
    "floor" "<n-:n>" ["arg"] 1 Numeric "Rounds down" => |_, a, _| Ok(num(&a, 0).map_or(Value::Undefined, |v| Value::Number(v.floor())));
    "ceil" "<n-:n>" ["arg"] 1 Numeric "Rounds up" => |_, a, _| Ok(num(&a, 0).map_or(Value::Undefined, |v| Value::Number(v.ceil())));
    "round" "<n-n?:n>" ["arg", "precision"] 2 Numeric "Rounds half to even, optionally to a number of decimal places" => |_, a, _| {
        num(&a, 0).map_or(Ok(Value::Undefined), |v| value::finite(n::round(v, num(&a, 1).unwrap_or(0.0))))
    };
    "abs" "<n-:n>" ["arg"] 1 Numeric "Absolute value" => |_, a, _| Ok(num(&a, 0).map_or(Value::Undefined, |v| Value::Number(v.abs())));
    "sqrt" "<n-:n>" ["arg"] 1 Numeric "Square root" => n::sqrt;
    "power" "<n-n:n>" ["arg", "exp"] 2 Numeric "Raises a number to a power" => n::power;
    "random" "<:n>" [] 0 Numeric "A pseudo-random number between 0 (inclusive) and 1 (exclusive)" => |ev, _, _| Ok(Value::Number(ev.random()));

    // Boolean
    "boolean" "<x-:b>" ["arg"] 1 Boolean "The effective boolean value of a value" => |ev, a, _| Ok(boolean(&arg(&a, 0), ev)?.map_or(Value::Undefined, Value::Bool));
    "not" "<x-:b>" ["arg"] 1 Boolean "Logical negation of the effective boolean value" => |ev, a, _| Ok(boolean(&arg(&a, 0), ev)?.map_or(Value::Undefined, |b| Value::Bool(!b)));
    "exists" "<x:b>" ["arg"] 1 Boolean "Whether a value is defined" => |_, a, _| Ok(Value::Bool(!arg(&a, 0).is_undefined()));

    // Higher-order
    "map" "<af>" ["arr", "func"] 2 HigherOrder "Applies a function to each item of an array" => c::map;
    "zip" "<a+>" [] 0 Array "Combines arrays item by item into an array of arrays" => c::zip;
    "filter" "<af>" ["arr", "func"] 2 HigherOrder "The items of an array for which a predicate holds" => c::filter;
    "single" "<af?>" ["arr", "func"] 2 HigherOrder "The only item of an array matching a predicate; an error otherwise" => c::single;
    "reduce" "<afj?:j>" ["sequence", "func", "init"] 3 HigherOrder "Folds an array into a single value with a function" => c::reduce;
    "sift" "<o-f?:o>" ["arg", "func"] 2 HigherOrder "The key/value pairs of an object for which a predicate holds" => c::sift;

    // Object
    "keys" "<x-:a<s>>" ["arg"] 1 Object "The keys of an object, or the union of keys of an array of objects" => c::keys;
    "lookup" "<x-s:x>" ["input", "key"] 2 Object "The value of a key in an object, or in each object of an array" => |ev, a, _| {
        // No key looks up nothing; jsonata-js looks up "undefined" (compatibility.md).
        let Some(key) = text(&a, 1) else {
            return Ok(Value::Undefined);
        };
        lookup(&arg(&a, 0), &key, ev.max_array_length(), &mut ev.visits())
    };
    "spread" "<x-:a<o>>" ["arg"] 1 Object "Splits an object into an array of single-key objects" => c::spread;
    "merge" "<a<o>:o>" ["arg"] 1 Object "Merges an array of objects into one; later keys win" => c::merge;
    "each" "<o-f:a>" ["obj", "func"] 2 Object "Applies a function to each key/value pair of an object" => c::each;

    // Array
    "append" "<xx:a>" ["arg1", "arg2"] 2 Array "Concatenates two values into an array" => |ev, a, _| append_within(arg(&a, 0), arg(&a, 1), ev.max_array_length(), &mut ev.visits());
    "reverse" "<a:a>" ["arr"] 1 Array "Reverses an array" => c::reverse;
    "sort" "<af?:a>" ["arr", "comparator"] 2 Array "Sorts an array, optionally with a comparator function" => c::sort;
    "shuffle" "<a:a>" ["arr"] 1 Array "Shuffles an array into a random order" => c::shuffle;
    "distinct" "<x:x>" ["arr"] 1 Array "Removes duplicate values from an array" => c::distinct;

    // Misc
    "error" "<s?:x>" ["message"] 1 Misc "Raises an error (D3137) with a message" => c::error;
    "assert" "<bs?:x>" ["condition", "message"] 2 Misc "Raises an error (D3141) when a condition is false" => c::assert;
    "type" "<x:s>" ["value"] 1 Misc "The type of a value: null, number, string, boolean, array, object or function" => c::type_;
    "eval" "<sx?:x>" ["expr", "focus"] 2 Misc "Parses and evaluates a JSONata expression given as a string" => c::eval;
    "clone" "<(oa)-:o>" ["arg"] 1 Misc "A deep copy of a value" => |ev, a, _| clone(&arg(&a, 0), ev.max_string_length(), ev.max_array_length(), &mut ev.visits());

    // Encoding
    "base64encode" "<s-:s>" ["str"] 1 Encoding "Encodes a string as Base64 (each character taken as a byte)" => s::base64encode;
    "base64decode" "<s-:s>" ["str"] 1 Encoding "Decodes a Base64 string (each byte becomes a character)" => s::base64decode;
    "encodeUrlComponent" "<s-:s>" ["str"] 1 Encoding "Percent-encodes a URL component" => s::encode_url_component;
    "encodeUrl" "<s-:s>" ["str"] 1 Encoding "Percent-encodes a URL, leaving reserved characters" => s::encode_url;
    "decodeUrlComponent" "<s-:s>" ["str"] 1 Encoding "Decodes a percent-encoded URL component" => s::decode_url_component;
    "decodeUrl" "<s-:s>" ["str"] 1 Encoding "Decodes a percent-encoded URL, leaving reserved characters encoded" => s::decode_url;

    // Date/time
    "now" "<s?s?:s>" ["picture", "timezone"] 2 DateTime "The evaluation's timestamp as an ISO 8601 string, or formatted with a picture" => |ev, a, _| {
        crate::datetime::from_millis(ev.timestamp(), text(&a, 0).as_deref(), text(&a, 1).as_deref(), ev.max_string_length(), ev).map(Value::string)
    };
    "millis" "<:n>" [] 0 DateTime "The evaluation's timestamp in milliseconds since the epoch" => |ev, _, _| Ok(Value::Number(ev.timestamp()));
    "fromMillis" "<n-s?s?:s>" ["millis", "picture", "timezone"] 3 DateTime "Formats milliseconds since the epoch as a timestamp string" => |ev, a, _| match num(&a, 0) {
        None => Ok(Value::Undefined),
        Some(ms) => crate::datetime::from_millis(ms, text(&a, 1).as_deref(), text(&a, 2).as_deref(), ev.max_string_length(), ev).map(Value::string),
    };
    "toMillis" "<s-s?:n>" ["timestamp", "picture"] 2 DateTime "Parses a timestamp string into milliseconds since the epoch" => |ev, a, _| match text(&a, 0) {
        None => Ok(Value::Undefined),
        Some(ts) => crate::datetime::to_millis(&ts, text(&a, 1).as_deref(), ev.timestamp(), &mut ev.visits())
            .map(|v| v.map_or(Value::Undefined, Value::Number)),
    };
}

fn table() -> &'static [Native] {
    static TABLE: OnceLock<Vec<Native>> = OnceLock::new();
    TABLE.get_or_init(build)
}

/// The built-in function with this name.
pub(crate) fn native(name: &str) -> Option<&'static Native> {
    table().iter().find(|n| n.name == name)
}

/// Descriptions of every built-in function, in documentation order.
pub fn catalog() -> Vec<FunctionInfo> {
    table()
        .iter()
        .map(|n| FunctionInfo {
            name: n.name,
            signature: n
                .signature
                .as_ref()
                .map(|s| s.definition.clone())
                .unwrap_or_default(),
            params: n.params,
            category: n.category,
            summary: n.summary,
        })
        .collect()
}

/// A new value for a built-in function name, if there is one.
pub(crate) fn native_value<'a>(name: &str) -> Option<Value<'a>> {
    native(name).map(|native| Value::function(Function::Native(native)))
}

// ---------------------------------------------------------------------------------------------
// Helpers shared with the evaluator.

/// The effective boolean value (`$boolean`); `None` for undefined. An array's items are walked
/// with visits that poll `poll`, built only then: the other values, the common case, take no
/// more than they did.
pub(crate) fn boolean<'a>(v: &Value<'a>, poll: &dyn value::Poll) -> Result<Option<bool>> {
    // An array of one item has the value of its item.
    let mut v = v;
    while let Value::Array(a) = v
        && a.items().len() == 1
    {
        v = &a.items()[0];
    }
    Ok(Some(match v {
        Value::Undefined => return Ok(None),
        Value::Array(a) => any_true(a.items(), &mut Visits::new(poll))?,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => v.is_numeric()? && *n != 0.0,
        Value::Object(o) => !o.borrow().is_empty(),
        Value::Bool(b) => *b,
        Value::Null | Value::Function(_) => false,
    }))
}

/// Whether any item is true, the items of nested arrays included, all of them checked.
#[inline(never)]
fn any_true<'a>(items: &[Value<'a>], visits: &mut Visits<'_>) -> Result<bool> {
    let mut any = false;
    value::for_each_leaf(items, visits, |item, _| {
        // A leaf is no array, so it walks nothing.
        any |= boolean(item, &value::Unpolled)? == Some(true);
        Ok(())
    })?;
    Ok(any)
}

/// Looks up a field in an object, or in each object of an array (flattening one level), each
/// item of the array and of the arrays nested in it a visit. The result holds at most `max`
/// items: an array that holds one object many times would append far more than it holds.
pub(crate) fn lookup<'a>(
    input: &Value<'a>,
    key: &str,
    max: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    match input {
        Value::Array(a) => {
            let mut out = Vec::new();
            value::for_each_leaf(a.items(), visits, |item, visits| {
                match field(item, key) {
                    Value::Undefined => {}
                    Value::Array(inner) => {
                        // Read before they are counted, as a level of the input tells a length
                        // it may fail to read (0.38 #31).
                        let items = inner.items();
                        if items.len() > max - out.len() {
                            return Err(crate::eval::array_too_long(max));
                        }
                        // Each item appended is a visit too, counted before (0.39 #42).
                        visits.add(items.len())?;
                        out.extend(items.iter().cloned());
                        return Ok(());
                    }
                    other => {
                        if out.len() >= max {
                            return Err(crate::eval::array_too_long(max));
                        }
                        out.push(other)
                    }
                }
                Ok(())
            })?;
            Ok(Value::sequence(out))
        }
        other => Ok(field(other, key)),
    }
}

/// [`lookup`] in a value that is not an array: the field of an object, or undefined.
#[inline]
pub(crate) fn field<'a>(input: &Value<'a>, key: &str) -> Value<'a> {
    match input {
        Value::Object(o) => o.get(key),
        _ => Value::Undefined,
    }
}

/// `$append`: concatenates, treating non-arrays as single items, into a plain array. Fails
/// with `U1001` before it allocates a result of more than `max` items: it was
/// counted once built (0.38 #31). Each item copied is a visit, counted as it is copied: forty
/// copies of 100,000 items took none (0.39 #42).
fn append_within<'a>(
    a: Value<'a>,
    b: Value<'a>,
    max: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    if a.is_undefined() {
        return Ok(b);
    }
    if b.is_undefined() {
        return Ok(a);
    }
    let (first, second) = (items_of(&a), items_of(&b));
    if first.len().saturating_add(second.len()) > max {
        return Err(crate::eval::array_too_long(max));
    }
    let mut joined = Vec::with_capacity(visits.room(first.len() + second.len()));
    visits.extend(&mut joined, first.iter().cloned())?;
    visits.extend(&mut joined, second.iter().cloned())?;
    Ok(Value::array(joined, 0))
}

/// The items of an array, or the value as the one item of a sequence, read where they are: a
/// copy of a million items came before the first step a function took over them (0.39 #42).
pub(crate) fn items_of<'v, 'a>(v: &'v Value<'a>) -> &'v [Value<'a>] {
    match v {
        Value::Array(a) => a.items(),
        other => std::slice::from_ref(other),
    }
}

/// `$string`: `None` for undefined.
pub(crate) fn to_string<'a>(
    v: &Value<'a>,
    pretty: bool,
    limit: usize,
    visits: &mut Visits<'_>,
) -> Result<Option<String>> {
    Ok(Some(match v {
        Value::Undefined => return Ok(None),
        Value::String(s) => s.to_string(),
        Value::Function(_) => String::new(),
        Value::Number(n) if !n.is_finite() => {
            return Err(Error::new("D3001").with("value", value::json_number(*n)));
        }
        other => value::stringify(other, pretty, limit, visits)?,
    }))
}

/// `$sum`, each item a visit: a partial application (`$sum(?)`) reaches it with no signature
/// check, which counts them otherwise (0.39 #42).
fn sum<'a>(items: &Value<'a>, visits: &mut Visits<'_>) -> Result<Value<'a>> {
    let Value::Array(a) = items else {
        return Ok(Value::Undefined);
    };
    visits.add(a.items().len())?;
    value::finite(a.items().iter().filter_map(Value::as_number).sum())
}

/// `Math.max` of two numbers: NaN when either is, and +0 above -0 (`f64::max` drops NaN, and
/// may give either zero). The comparison is `f64::max`'s, without a branch on the data (one
/// instruction on AArch64); the branches taken only for NaN and zero are predictable, where
/// choosing by `a > b` mispredicts on unsorted items and cost 3-4% of `$max` over 200 numbers.
#[inline]
pub(crate) fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let m = a.max(b);
    if m == 0.0 {
        if a.is_sign_negative() && b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else {
        m
    }
}

/// `Math.min` of two numbers: NaN when either is, and -0 below +0, as [`js_max`].
#[inline]
pub(crate) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    let m = a.min(b);
    if m == 0.0 {
        if a.is_sign_negative() || b.is_sign_negative() {
            -0.0
        } else {
            0.0
        }
    } else {
        m
    }
}

/// `$max` or `$min`, each item a visit, as [`sum`] counts them.
fn extreme<'a>(
    items: &Value<'a>,
    pick: fn(f64, f64) -> f64,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    match items {
        Value::Array(a) if !a.items().is_empty() => {
            visits.add(a.items().len())?;
            Ok(Value::Number(
                a.items()
                    .iter()
                    .filter_map(Value::as_number)
                    .reduce(pick)
                    .unwrap_or(f64::NAN),
            ))
        }
        _ => Ok(Value::Undefined),
    }
}

/// `$average` of `len` numbers (at least one) whose sum is `total`: when the sum overflows, the
/// mean of finite numbers is still finite, so it is taken again from `numbers`, each divided.
pub(crate) fn mean<'a, I: Iterator<Item = f64>>(
    total: f64,
    len: usize,
    numbers: impl FnOnce() -> I,
) -> Result<Value<'a>> {
    let n = len as f64;
    if total.is_infinite() {
        return value::finite(numbers().map(|x| x / n).sum());
    }
    Ok(Value::Number(total / n))
}

/// `$clone`: a deep copy with the values jsonata-js gets by serializing and parsing, made
/// without the text for an array or an object ([`value::deep_copy`]). The text is limited to
/// `limit` bytes, like a string. A string is its own text, which a partial application
/// (`$clone(?)`), whose arguments no signature checks, reads as JSON: the arrays it makes hold
/// at most `max_array` items (0.40 #54).
pub(crate) fn clone<'a>(
    v: &Value<'a>,
    limit: usize,
    max_array: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    match v {
        Value::Array(_) | Value::Object(_) => value::deep_copy(v, limit, visits),
        Value::String(text) => parse::parse(text, limit, max_array, visits),
        scalar => match to_string(scalar, false, limit, visits)? {
            Some(text) => parse::parse(&text, limit, max_array, visits),
            None => Ok(Value::Undefined),
        },
    }
}

/// The stable merge sort of jsonata-js: `swap(a, b)` returns true when `b` must come first.
pub(crate) fn merge_sort<T: Clone>(
    items: Vec<T>,
    swap: &mut dyn FnMut(&T, &T) -> Result<bool>,
) -> Result<Vec<T>> {
    if items.len() <= 1 {
        return Ok(items);
    }
    let mut left = items;
    let right = left.split_off(left.len() / 2);
    let left = merge_sort(left, swap)?;
    let right = merge_sort(right, swap)?;
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if swap(&left[i], &right[j])? {
            out.push(right[j].clone());
            j += 1;
        } else {
            out.push(left[i].clone());
            i += 1;
        }
    }
    out.extend_from_slice(&left[i..]);
    out.extend_from_slice(&right[j..]);
    Ok(out)
}

/// The room for the list of the `given` arguments of a call of `func`, to which the call of a
/// partial application of a lambda adds those it keeps: it grew once for each item otherwise.
pub(super) fn call_room(func: &Value<'_>, given: usize) -> usize {
    match func {
        Value::Function(f) => match &**f {
            Function::Partial { args, .. } if f.lambda().is_some() => args.len().max(given),
            _ => given,
        },
        _ => given,
    }
}

/// The arguments passed to the function argument of `$map`, `$filter`, `$each`, ...: the value,
/// then the index (or key) and the whole collection if the function declares them.
pub(crate) fn hof_args<'a>(
    func: &Value<'a>,
    a1: Value<'a>,
    a2: Value<'a>,
    a3: Value<'a>,
) -> Vec<Value<'a>> {
    let arity = match func {
        Value::Function(f) => f.arity(),
        _ => 1,
    };
    let mut args = Vec::with_capacity(call_room(func, arity.clamp(1, 3)));
    args.push(a1);
    if arity >= 2 {
        args.push(a2);
    }
    if arity >= 3 {
        args.push(a3);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::{js_max, js_min};

    /// As `Math.max` and `Math.min` in V8.
    #[test]
    fn extremes_follow_javascript() {
        let bits = |x: f64| x.to_bits();
        for (a, b) in [(0.0, -0.0), (-0.0, 0.0), (0.0, 0.0)] {
            assert_eq!(bits(js_max(a, b)), bits(0.0), "max({a}, {b})");
        }
        assert_eq!(bits(js_max(-0.0, -0.0)), bits(-0.0));
        assert_eq!(bits(js_max(-0.0, -5.0)), bits(-0.0));
        assert_eq!(bits(js_max(0.0, -5.0)), bits(0.0));
        for (a, b) in [(0.0, -0.0), (-0.0, 0.0), (-0.0, -0.0), (-0.0, 5.0)] {
            assert_eq!(bits(js_min(a, b)), bits(-0.0), "min({a}, {b})");
        }
        assert_eq!(bits(js_min(0.0, 0.0)), bits(0.0));
        assert_eq!(bits(js_min(0.0, 5.0)), bits(0.0));
        for (a, b) in [(1.0, f64::NAN), (f64::NAN, 1.0), (f64::INFINITY, f64::NAN)] {
            assert!(js_max(a, b).is_nan() && js_min(a, b).is_nan(), "{a}, {b}");
        }
        assert_eq!(js_max(-3.0, 2.0), 2.0);
        assert_eq!(js_min(-3.0, 2.0), -3.0);
        assert_eq!(js_max(f64::NEG_INFINITY, -1e308), -1e308);
    }
}
