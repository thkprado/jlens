//! JSON text with JavaScript number formatting.

use std::convert::Infallible;
use std::fmt;
use std::io;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserialize, DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Number, Value as JsonValue};

use crate::value::{MAX_NESTING, js_number, nest, write_json_string};

/// Serializes a result as JSON text the way JavaScript's `JSON.stringify` would. Numbers use
/// JavaScript's formatting, so `2432902008176640000` stays an integer and `1e21` prints as
/// `1e+21`. With `pretty`, nested values are indented by two spaces.
///
/// ```
/// use serde_json::json;
///
/// let v = json!({"n": 2.43290200817664e18, "x": [0.1, 1e21]});
/// assert_eq!(jlens_core::format_json(&v, false), r#"{"n":2432902008176640000,"x":[0.1,1e+21]}"#);
/// ```
pub fn format_json(value: &JsonValue, pretty: bool) -> String {
    let mut out = String::new();
    let Ok(()) = write(&mut out, value, pretty, 0);
    out
}

/// The compact text that [`format_json`] gives, `None` when it would take more than `limit` bytes,
/// of which no more are written. [`Options::max_result_size`](crate::Options::max_result_size) does
/// not bound a text so: it counts an escaped character as one byte, and its text may take six.
///
/// ```
/// let text = serde_json::json!(["\u{0}"]);
/// assert_eq!(jlens_core::format_json_within(&text, 10).as_deref(), Some(r#"["\u0000"]"#));
/// assert_eq!(jlens_core::format_json_within(&text, 9), None);
/// ```
pub fn format_json_within(value: &JsonValue, limit: usize) -> Option<String> {
    let mut out = Within {
        text: String::new(),
        limit,
    };
    write(&mut out, value, false, 0).ok()?;
    Some(out.text)
}

/// Parses JSON text into a `serde_json::Value`, as `serde_json::from_str` does, but with arrays
/// and objects nested up to 1,000 levels, as [`Document::parse`](crate::Document::parse) reads
/// them, on a stack of any size. `serde_json` stops at 127, which the JSON Schema written from a
/// sample passes where the sample nests 63 objects: each is two levels of the schema's text.
/// [`drop_json`] drops a value so deep.
///
/// ```
/// let text = format!("{}1{}", "[".repeat(1_000), "]".repeat(1_000));
/// assert!(serde_json::from_str::<serde_json::Value>(&text).is_err());
/// let value = jlens_core::parse_json(&text).unwrap();
/// assert_eq!(jlens_core::format_json(&value, false), text);
/// jlens_core::drop_json(value);
/// ```
pub fn parse_json(text: &str) -> Result<JsonValue, serde_json::Error> {
    parse_json_within(text, MAX_NESTING)
}

/// Parses JSON text as [`parse_json`] does, with arrays and objects nested up to `levels` levels:
/// one more than [`parse_json`] reads for an array of values that each nest as deep as it allows.
pub fn parse_json_within(text: &str, levels: usize) -> Result<JsonValue, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    // The seed counts the levels.
    deserializer.disable_recursion_limit();
    let value = read_within(&mut deserializer, levels)?;
    match deserializer.end() {
        Ok(()) => Ok(value),
        Err(e) => {
            drop_json(value);
            Err(e)
        }
    }
}

/// Reads a value nested up to `levels` levels, on a stack of any size.
pub(crate) fn read_within<'de, D: Deserializer<'de>>(
    deserializer: D,
    levels: usize,
) -> Result<JsonValue, D::Error> {
    Nested { depth: 0, levels }.deserialize(deserializer)
}

/// Deserializes a value nested in `depth` arrays and objects, of the `levels` it may nest.
#[derive(Clone, Copy)]
struct Nested {
    depth: usize,
    levels: usize,
}

impl Nested {
    /// The seed of what an array or object at this level holds, or the error of one nested too
    /// deep. On WebAssembly, whose stack cannot grow, a stack too small is an error too, and the
    /// memory is grown ahead of what the value holds.
    fn inside<E: Error>(self) -> Result<Nested, E> {
        crate::memory::grow_ahead();
        if self.depth >= self.levels {
            let levels = self.levels;
            return Err(E::custom(format!(
                "a value is nested more than {levels} levels deep"
            )));
        }
        if crate::stack::exhausted() {
            return Err(E::custom(
                "the stack is too small for a value nested so deeply",
            ));
        }
        let depth = self.depth + 1;
        Ok(Nested { depth, ..self })
    }
}

impl<'de> DeserializeSeed<'de> for Nested {
    type Value = JsonValue;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<JsonValue, D::Error> {
        nest(self.depth, move || deserializer.deserialize_any(self))
    }
}

impl<'de> Visitor<'de> for Nested {
    type Value = JsonValue;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, b: bool) -> Result<JsonValue, E> {
        Ok(JsonValue::Bool(b))
    }

    fn visit_i64<E>(self, n: i64) -> Result<JsonValue, E> {
        Ok(JsonValue::from(n))
    }

    fn visit_u64<E>(self, n: u64) -> Result<JsonValue, E> {
        Ok(JsonValue::from(n))
    }

    fn visit_f64<E>(self, n: f64) -> Result<JsonValue, E> {
        Ok(JsonValue::from(n))
    }

    fn visit_str<E>(self, s: &str) -> Result<JsonValue, E> {
        crate::memory::grow_ahead();
        Ok(JsonValue::from(s))
    }

    fn visit_unit<E>(self) -> Result<JsonValue, E> {
        Ok(JsonValue::Null)
    }

    // What was read before an error is dropped without recursion.
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<JsonValue, A::Error> {
        let inside = self.inside()?;
        let mut items = Vec::new();
        loop {
            match seq.next_element_seed(inside) {
                Ok(Some(item)) => items.push(item),
                Ok(None) => return Ok(JsonValue::Array(items)),
                Err(e) => {
                    drop_json(JsonValue::Array(items));
                    return Err(e);
                }
            }
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsonValue, A::Error> {
        let inside = self.inside()?;
        let mut fields = serde_json::Map::new();
        loop {
            let field = map.next_key::<String>().and_then(|key| match key {
                Some(key) => Ok(Some((key, map.next_value_seed(inside)?))),
                None => Ok(None),
            });
            match field {
                Ok(Some((key, value))) => {
                    if let Some(replaced) = fields.insert(key, value) {
                        drop_json(replaced);
                    }
                }
                Ok(None) => return Ok(JsonValue::Object(fields)),
                Err(e) => {
                    drop_json(JsonValue::Object(fields));
                    return Err(e);
                }
            }
        }
    }
}

/// Drops a JSON value without recursion. `serde_json` drops an array or an object by recursion,
/// a few frames per level, so a value as deep as a result can be (1,000 levels) overflows a
/// small stack, such as a thread of 128 KiB, when it is dropped; this drops it level by level,
/// keeping the members it has not dropped yet, one iterator per level.
///
/// ```
/// let mut value = serde_json::Value::from(1);
/// for _ in 0..100_000 {
///     value = serde_json::Value::Array(vec![value]);
/// }
/// jlens_core::drop_json(value);
/// ```
pub fn drop_json(value: JsonValue) {
    enum Members {
        Items(std::vec::IntoIter<JsonValue>),
        Fields(serde_json::map::IntoIter),
    }
    // An array or object that holds none drops as usual, a level deep: most do, such as the
    // records of a result, which went through `pending` one at a time (+18% on 200 records of
    // three fields, 0.39 #31).
    // So does a scalar, as most arguments and results of a host function are: a call given a
    // number that returns one spent 150 of its 1,870 instructions on dropping them (0.41 #15).
    if flat(&value) {
        return;
    }
    let mut pending = Vec::new();
    let mut next = Some(value);
    loop {
        match next.take() {
            Some(JsonValue::Array(items)) if items.iter().all(flat) => drop(items),
            Some(JsonValue::Object(fields)) if fields.values().all(flat) => drop(fields),
            Some(JsonValue::Array(items)) => pending.push(Members::Items(items.into_iter())),
            Some(JsonValue::Object(fields)) => pending.push(Members::Fields(fields.into_iter())),
            // A scalar, dropped here.
            _ => {}
        }
        let Some(members) = pending.last_mut() else {
            return;
        };
        next = match members {
            Members::Items(items) => items.next(),
            Members::Fields(fields) => fields.next().map(|(_, value)| value),
        };
        if next.is_none() {
            pending.pop();
        }
    }
}

/// Deserializes `T` from a JSON value, then drops the value without recursion (see
/// [`drop_json`]). `serde_json::from_value` drops by recursion what it does not move into `T`,
/// all of the value when it fails, which overflows a small stack on a value as deep as a result
/// can be; this reads the value by reference, as `T::deserialize(&value)` does.
///
/// ```
/// let read: Vec<u32> = jlens_core::deserialize_json(serde_json::json!([1, 2])).unwrap();
/// assert_eq!(read, [1, 2]);
/// ```
pub fn deserialize_json<T: serde::de::DeserializeOwned>(
    value: JsonValue,
) -> Result<T, serde_json::Error> {
    let read = T::deserialize(&value);
    drop_json(value);
    read
}

/// Whether a value is no array or object.
fn flat(value: &JsonValue) -> bool {
    !matches!(value, JsonValue::Array(_) | JsonValue::Object(_))
}

/// A `T` read from an object alone. The `Deserialize` that `serde` derives for a struct takes an
/// array too, as its fields in their order, so that `["tax", "<n:n>"]` would be read where
/// `{"name": "tax", "signature": "<n:n>"}` is meant, and `[]` where every field is optional.
///
/// ```
/// use jlens_core::FromObject;
///
/// #[derive(serde::Deserialize)]
/// struct Limits {
///     nodes: u32,
/// }
/// let FromObject(limits) = serde_json::from_str::<FromObject<Limits>>(r#"{"nodes": 5}"#).unwrap();
/// assert_eq!(limits.nodes, 5);
/// assert!(serde_json::from_str::<Limits>("[5]").is_ok());
/// assert!(serde_json::from_str::<FromObject<Limits>>("[5]").is_err());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FromObject<T>(pub T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for FromObject<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Members<T> {
            type Value = T;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map))
            }
        }
        deserializer
            .deserialize_map(Members(PhantomData))
            .map(FromObject)
    }
}

/// A JSON value `depth` levels below the value serialized first, serialized as `serde_json`
/// serializes it, growing the stack every 16 levels (see [`nest`]): `serde_json` serializes by
/// recursion, a few frames per level, which overflows a small stack on a value as deep as a
/// result can be. On WebAssembly, whose stack cannot grow, it fails when little is left (0.41 #13).
/// A text is written without recursion, by [`write_json_text`].
pub(crate) struct Deep<'a>(pub(crate) &'a JsonValue, pub(crate) usize);

impl serde::Serialize for Deep<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error, SerializeMap, SerializeSeq};
        let Deep(value, depth) = *self;
        if !flat(value) && crate::stack::short_at(depth) {
            return Err(S::Error::custom(
                "the stack is too small for a value nested so deeply",
            ));
        }
        match value {
            JsonValue::Array(items) => nest(depth, || {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(&Deep(item, depth + 1))?;
                }
                seq.end()
            }),
            JsonValue::Object(fields) => nest(depth, || {
                let mut map = serializer.serialize_map(Some(fields.len()))?;
                for (key, value) in fields {
                    map.serialize_entry(key, &Deep(value, depth + 1))?;
                }
                map.end()
            }),
            scalar => scalar.serialize(serializer),
        }
    }
}

/// A JSON value as compact text, as [`format_json`] writes it, for the messages of errors and
/// the texts of an audit.
pub(crate) fn json_text(value: &JsonValue) -> String {
    format_json(value, false)
}

/// A JSON value as a `Debug` shows it: by its text, indented for `{:#?}`. `serde_json`'s own goes down
/// the value by recursion, which overflows a small stack on one as deep as a result can be, and its
/// indented form writes each text through as many adapters as there are levels around it: 990
/// levels took 3.7 s (0.41 #21).
pub(crate) struct Shown<'a>(pub(crate) &'a JsonValue);

impl fmt::Debug for Shown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_json(self.0, f.alternate()))
    }
}

/// Values by their names, such as the details of an error, each as [`Shown`] shows it.
pub(crate) struct ShownFields<'a, M>(pub(crate) &'a M);

impl<'a, M> fmt::Debug for ShownFields<'a, M>
where
    &'a M: IntoIterator<Item = (&'a String, &'a JsonValue)>,
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields = self.0.into_iter();
        f.debug_map()
            .entries(fields.map(|(name, value)| (name, Shown(value))))
            .finish()
    }
}

/// A type that holds itself, such as a node of the syntax tree, as its `Debug` shows it: by its
/// JSON, for the reasons of [`Shown`]. Its `Serialize` is one that keeps to the stack
/// ([`crate::stack`]).
pub(crate) struct ShownTree<'a, T>(pub(crate) &'a T);

impl<T: serde::Serialize> fmt::Debug for ShownTree<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = crate::stack::grow(|| match f.alternate() {
            true => serde_json::to_string_pretty(self.0),
            false => serde_json::to_string(self.0),
        });
        // On WebAssembly, whose stack does not grow, one deeper than what is left holds.
        f.write_str(text.as_deref().unwrap_or("…"))
    }
}

/// Writes [`json_text`] to `out`, up to where it fails.
pub(crate) fn write_json_text(out: &mut dyn io::Write, value: &JsonValue) -> io::Result<()> {
    write(&mut JsonStream { out, js: true }, value, false, 0)
}

/// Writes a JSON value to `out` as compact text, as `serde_json` writes it, its numbers too.
pub(crate) fn write_serde_text(out: &mut dyn io::Write, value: &JsonValue) -> io::Result<()> {
    write(&mut JsonStream { out, js: false }, value, false, 0)
}

/// What [`write`] writes a text to.
trait JsonText {
    type Error;

    /// Adds `text` as it is.
    fn raw(&mut self, text: &str) -> Result<(), Self::Error>;

    /// Adds a string, quoted.
    fn string(&mut self, text: &str) -> Result<(), Self::Error>;

    fn number(&mut self, n: &Number) -> Result<(), Self::Error>;
}

impl JsonText for String {
    type Error = Infallible;

    #[inline]
    fn raw(&mut self, text: &str) -> Result<(), Infallible> {
        self.push_str(text);
        Ok(())
    }

    fn string(&mut self, text: &str) -> Result<(), Infallible> {
        write_json_string(self, text);
        Ok(())
    }

    fn number(&mut self, n: &Number) -> Result<(), Infallible> {
        self.push_str(&number_text(n));
        Ok(())
    }
}

/// A text of at most `limit` bytes.
struct Within {
    text: String,
    limit: usize,
}

/// A text longer than its limit.
struct TooLong;

impl Within {
    #[inline]
    fn check(&self) -> Result<(), TooLong> {
        match self.text.len() <= self.limit {
            true => Ok(()),
            false => Err(TooLong),
        }
    }
}

impl JsonText for Within {
    type Error = TooLong;

    #[inline]
    fn raw(&mut self, text: &str) -> Result<(), TooLong> {
        self.text.push_str(text);
        self.check()
    }

    fn string(&mut self, text: &str) -> Result<(), TooLong> {
        // A long one is measured before it is written: escaped, it may not fit in memory.
        let room = self.limit - self.text.len();
        if text.len() > room / LONGEST_ESCAPE && quoted_len(text) > room {
            return Err(TooLong);
        }
        write_json_string(&mut self.text, text);
        self.check()
    }

    fn number(&mut self, n: &Number) -> Result<(), TooLong> {
        self.text.push_str(&number_text(n));
        self.check()
    }
}

/// The bytes of `\u0000`, the longest escape.
const LONGEST_ESCAPE: usize = 6;

/// The bytes that [`write_json_string`] writes for `text`.
fn quoted_len(text: &str) -> usize {
    let escaped = |b: u8| match b {
        b'"' | b'\\' | 0x8 | 0xc | b'\n' | b'\r' | b'\t' => 2,
        ..0x20 => LONGEST_ESCAPE,
        _ => 1,
    };
    2 + text.bytes().map(escaped).sum::<usize>()
}

/// A number as JavaScript writes it.
fn number_text(n: &Number) -> String {
    match (n.as_i64(), n.as_u64()) {
        (Some(i), _) => i.to_string(),
        (_, Some(u)) => u.to_string(),
        _ => js_number(n.as_f64().unwrap_or(f64::NAN)),
    }
}

/// A writer, given numbers as JavaScript writes them, or as `serde_json` does.
struct JsonStream<'w> {
    out: &'w mut dyn io::Write,
    js: bool,
}

impl JsonText for JsonStream<'_> {
    type Error = io::Error;

    fn raw(&mut self, text: &str) -> io::Result<()> {
        self.out.write_all(text.as_bytes())
    }

    fn string(&mut self, text: &str) -> io::Result<()> {
        Ok(serde_json::to_writer(&mut *self.out, text)?)
    }

    fn number(&mut self, n: &Number) -> io::Result<()> {
        match self.js {
            true => self.raw(&number_text(n)),
            false => Ok(serde_json::to_writer(&mut *self.out, n)?),
        }
    }
}

/// The levels of arrays and objects that [`write`] goes down by calling itself.
const SHALLOW: usize = 16;

/// Writes `value`, `depth` levels down, as JSON text to `out`. With `pretty`, each member is on a
/// line of its own, two spaces further in than what holds it.
///
/// It calls itself for [`SHALLOW`] levels alone, which any stack holds: by recursion, a value as deep
/// as a result can be (1,000 levels) overflows a small one, and on WebAssembly that of the engine,
/// which does not grow and tells nothing of it (0.41 #13). The rest is for [`write_deep`], which
/// writes records of a few objects inside one another 8% slower.
fn write<T: JsonText>(
    out: &mut T,
    value: &JsonValue,
    pretty: bool,
    depth: usize,
) -> Result<(), T::Error> {
    match value {
        JsonValue::Array(items) if !items.is_empty() && depth < SHALLOW => {
            out.raw("[")?;
            for (i, item) in items.iter().enumerate() {
                before(out, i > 0, pretty.then_some(depth + 1))?;
                match item {
                    JsonValue::Number(n) => out.number(n)?,
                    item => write(out, item, pretty, depth + 1)?,
                }
            }
            before(out, false, pretty.then_some(depth))?;
            out.raw("]")
        }
        JsonValue::Object(fields) if !fields.is_empty() && depth < SHALLOW => {
            out.raw("{")?;
            for (i, (key, value)) in fields.iter().enumerate() {
                before(out, i > 0, pretty.then_some(depth + 1))?;
                out.string(key)?;
                out.raw(if pretty { ": " } else { ":" })?;
                write(out, value, pretty, depth + 1)?;
            }
            before(out, false, pretty.then_some(depth))?;
            out.raw("}")
        }
        value => match start(out, value)? {
            None => Ok(()),
            Some(members) => write_deep(out, members, pretty, depth),
        },
    }
}

/// The members of an array or object that are not written yet.
enum Members<'a> {
    Items(std::slice::Iter<'a, JsonValue>),
    Fields(serde_json::map::Iter<'a>),
}

/// Writes a value, or the start of one that has members, and gives those.
#[inline(always)]
fn start<'a, T: JsonText>(
    out: &mut T,
    value: &'a JsonValue,
) -> Result<Option<Members<'a>>, T::Error> {
    match value {
        JsonValue::Null => out.raw("null")?,
        JsonValue::Bool(b) => out.raw(if *b { "true" } else { "false" })?,
        JsonValue::Number(n) => out.number(n)?,
        JsonValue::String(s) => out.string(s)?,
        JsonValue::Array(items) if items.is_empty() => out.raw("[]")?,
        JsonValue::Object(fields) if fields.is_empty() => out.raw("{}")?,
        JsonValue::Array(items) => {
            out.raw("[")?;
            return Ok(Some(Members::Items(items.iter())));
        }
        JsonValue::Object(fields) => {
            out.raw("{")?;
            return Ok(Some(Members::Fields(fields.iter())));
        }
    }
    Ok(None)
}

/// Writes what comes before a member, or before the end: a comma, and the start of a `line` as many
/// levels in.
#[inline(always)]
fn before<T: JsonText>(out: &mut T, comma: bool, line: Option<usize>) -> Result<(), T::Error> {
    const SPACES: &str = "                                                                ";
    if comma {
        out.raw(",")?;
    }
    if let Some(depth) = line {
        out.raw("\n")?;
        let mut left = 2 * depth;
        while left > 0 {
            let some = left.min(SPACES.len());
            out.raw(&SPACES[..some])?;
            left -= some;
        }
    }
    Ok(())
}

/// Writes the `members` of an array or object `depth` levels down, and its end, without recursion, as
/// [`drop_json`] drops them.
#[cold]
fn write_deep<T: JsonText>(
    out: &mut T,
    mut members: Members<'_>,
    pretty: bool,
    depth: usize,
) -> Result<(), T::Error> {
    // Those of the arrays and objects around this one.
    let mut outer = Vec::new();
    let mut first = true;
    loop {
        let depth = depth + outer.len();
        let member = match &mut members {
            Members::Items(items) => items.next().map(|item| (None, item)),
            Members::Fields(fields) => fields.next().map(|(key, value)| (Some(key), value)),
        };
        if let Some((key, value)) = member {
            before(out, !first, pretty.then_some(depth + 1))?;
            first = false;
            if let Some(key) = key {
                out.string(key)?;
                out.raw(if pretty { ": " } else { ":" })?;
            }
            if let Some(inner) = start(out, value)? {
                outer.push(std::mem::replace(&mut members, inner));
                first = true;
            }
            continue;
        }
        before(out, false, pretty.then_some(depth))?;
        out.raw(match members {
            Members::Items(_) => "]",
            Members::Fields(_) => "}",
        })?;
        first = false;
        match outer.pop() {
            Some(next) => members = next,
            None => return Ok(()),
        }
    }
}

/// The levels of arrays and objects a JSON value nests, itself included: 0 for a scalar.
/// Without recursion.
pub(crate) fn json_depth(value: &JsonValue) -> usize {
    let mut deepest = 0;
    let mut pending = vec![(value, 1)];
    while let Some((value, depth)) = pending.pop() {
        let members: Box<dyn Iterator<Item = &JsonValue>> = match value {
            JsonValue::Array(items) => Box::new(items.iter()),
            JsonValue::Object(fields) => Box::new(fields.values()),
            _ => continue,
        };
        deepest = deepest.max(depth);
        pending.extend(members.map(|member| (member, depth + 1)));
    }
    deepest
}

/// Clones a JSON value as `Clone` does, without recursion: `serde_json` clones by recursion, a few
/// frames per level, which overflows a small stack, such as a thread of 128 KiB, on a value as deep
/// as a result can be (1,000 levels). See [`drop_json`] for its drop.
///
/// ```
/// let value = serde_json::json!({"items": [1, 2]});
/// assert_eq!(jlens_core::clone_json(&value), value);
/// ```
pub fn clone_json(value: &JsonValue) -> JsonValue {
    /// The clone of an array or object so far, the members to clone yet, and the key of the one
    /// being cloned.
    enum Open<'a> {
        Items(Vec<JsonValue>, std::slice::Iter<'a, JsonValue>),
        Fields(
            serde_json::Map<String, JsonValue>,
            serde_json::map::Iter<'a>,
            Option<&'a String>,
        ),
    }
    impl Open<'_> {
        fn done(self) -> JsonValue {
            match self {
                Open::Items(items, _) => JsonValue::Array(items),
                Open::Fields(fields, ..) => JsonValue::Object(fields),
            }
        }
    }
    /// The clone of a value, or the start of that of an array or object that holds one of either:
    /// one that holds none clones as usual, a level deep, the table of an object copied as it is.
    /// A long array is not looked through first.
    fn start(value: &JsonValue) -> Result<JsonValue, Open<'_>> {
        match value {
            JsonValue::Array(items) if items.len() > 16 || !items.iter().all(flat) => {
                Err(Open::Items(Vec::with_capacity(items.len()), items.iter()))
            }
            JsonValue::Object(fields) if !fields.values().all(flat) => {
                let room = serde_json::Map::with_capacity(fields.len());
                Err(Open::Fields(room, fields.iter(), None))
            }
            value => Ok(value.clone()),
        }
    }
    let mut open = match start(value) {
        Ok(clone) => return clone,
        Err(open) => open,
    };
    // Those of the arrays and objects around this one.
    let mut outer = Vec::new();
    loop {
        // Every member up to one that has some of its own.
        let inner = match &mut open {
            Open::Items(items, left) => loop {
                match left.next() {
                    None => break None,
                    Some(item) if flat(item) => items.push(item.clone()),
                    Some(item) => match start(item) {
                        Ok(item) => items.push(item),
                        Err(inner) => break Some(inner),
                    },
                }
            },
            Open::Fields(fields, left, key) => loop {
                match left.next().map(|(name, value)| (name, start(value))) {
                    None => break None,
                    Some((name, Ok(value))) => {
                        fields.insert(name.clone(), value);
                    }
                    Some((name, Err(inner))) => {
                        *key = Some(name);
                        break Some(inner);
                    }
                }
            },
        };
        if let Some(inner) = inner {
            outer.push(std::mem::replace(&mut open, inner));
            continue;
        }
        let Some(next) = outer.pop() else {
            return open.done();
        };
        let clone = std::mem::replace(&mut open, next).done();
        match &mut open {
            Open::Items(items, _) => items.push(clone),
            Open::Fields(fields, _, key) => {
                if let Some(key) = key.take() {
                    fields.insert(key.clone(), clone);
                }
            }
        }
    }
}

/// Whether two JSON values are equal, as `==` says, without recursion, as [`clone_json`] clones
/// them. Objects compare as sets of fields, whatever their order.
pub(crate) fn json_eq(a: &JsonValue, b: &JsonValue) -> bool {
    let mut pending = vec![(a, b)];
    while let Some((a, b)) = pending.pop() {
        match (a, b) {
            (JsonValue::Array(a), JsonValue::Array(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                pending.extend(a.iter().zip(b));
            }
            (JsonValue::Object(a), JsonValue::Object(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                for (key, a) in a {
                    match b.get(key) {
                        Some(b) => pending.push((a, b)),
                        None => return false,
                    }
                }
            }
            (a, b) if a != b => return false,
            _ => {}
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// `levels` arrays and objects inside one another, each with members on both sides of it.
    fn nested(levels: usize) -> JsonValue {
        let mut value = json!([]);
        for level in 0..levels {
            value = match level % 3 {
                0 => json!([level, value, {}, "\u{1}é\"", [1, [2]]]),
                1 => json!({"b": null, "a": value, "c\n": {"d": [true]}, "": []}),
                _ => json!([value]),
            };
        }
        value
    }

    #[test]
    fn a_text_within_a_limit_is_the_same_text_or_none() {
        let long = "\u{0}\u{1f}\u{7f}\u{8}\u{c}\n\r\t\"\\/é𝄞 ".repeat(3);
        for value in [
            nested(40),
            json!([]),
            json!([null, true, -1.5, 1e21, [[]], {}]),
            json!({"k\n": long, "\u{0}\u{0}": [long, 1]}),
        ] {
            let text = format_json(&value, false);
            assert_eq!(format_json_within(&value, text.len()).as_ref(), Some(&text));
            for limit in 0..text.len() {
                assert_eq!(format_json_within(&value, limit), None, "{limit}: {text}");
            }
        }
        for text in ["", "a", &long] {
            let written = format_json(&json!(text), false);
            assert_eq!(quoted_len(text), written.len(), "{written}");
        }
    }

    #[test]
    fn a_text_is_as_serde_json_writes_it_at_any_depth() {
        for levels in [
            0,
            1,
            2,
            3,
            SHALLOW - 1,
            SHALLOW,
            SHALLOW + 1,
            SHALLOW + 2,
            60,
        ] {
            let value = nested(levels);
            let text = serde_json::to_string(&value).unwrap();
            assert_eq!(format_json(&value, false), text);
            assert_eq!(
                format_json(&value, true),
                serde_json::to_string_pretty(&value).unwrap()
            );
            let mut out = Vec::new();
            write_json_text(&mut out, &value).unwrap();
            assert_eq!(out, text.as_bytes());
        }
    }

    #[test]
    fn a_text_is_read_as_serde_json_reads_it() {
        let read = |text: &str| parse_json(text).map_err(|e| e.to_string());
        let expected = |text: &str| {
            let read: serde_json::Result<JsonValue> = serde_json::from_str(text);
            read.map_err(|e| e.to_string())
        };
        for levels in 0..=60 {
            let text = format_json(&nested(levels), false);
            assert_eq!(read(&text), expected(&text));
        }
        for text in [
            "null",
            " [true , false]\n",
            "-0",
            "1.0",
            "1e5",
            "1e400",
            "0.1",
            "5e-324",
            "9223372036854775807",
            "-9223372036854775808",
            "18446744073709551615",
            "18446744073709551616",
            "01",
            "+1",
            ".5",
            r#""\u00e9\ud83d\ude00\n""#,
            r#""\ud800""#,
            r#""\x""#,
            "\"\t\"",
            "\"",
            r#"{"a":1,"b":2,"a":[3]}"#,
            r#"{"a":[[1]],"a":2}"#,
            "",
            " ",
            "nul",
            "[1,]",
            "[1 2]",
            "[",
            "[1",
            "[1}",
            r#"{"a"}"#,
            r#"{"a":}"#,
            r#"{"a":1,}"#,
            "{1:2}",
            "[[1]] 2",
            "{} {}",
            "[1]\u{0}",
        ] {
            assert_eq!(read(text), expected(text), "{text}");
        }
    }

    #[test]
    fn the_numbers_of_a_text_are_those_of_who_reads_it() {
        let value = json!([1.0, 1e21, -0.0, 0.1, u64::MAX, {"n": 1e21}]);
        assert_eq!(
            format_json(&value, false),
            r#"[1,1e+21,0,0.1,18446744073709551615,{"n":1e+21}]"#
        );
        let mut out = Vec::new();
        write_serde_text(&mut out, &value).unwrap();
        assert_eq!(out, serde_json::to_vec(&value).unwrap());
    }

    #[test]
    fn a_string_is_escaped_wherever_the_character_is() {
        for special in ['"', '\\', '\n', '\u{0}', '\u{1f}', '\u{7f}', 'é', '😀'] {
            for (before, after) in [("", ""), ("a", ""), ("", "é"), ("é😀", "ab"), ("\t", "\"")]
            {
                let text = format!("{before}{special}{after}");
                let mut out = String::new();
                write_json_string(&mut out, &text);
                assert_eq!(out, serde_json::to_string(&text).unwrap());
            }
        }
    }

    #[test]
    fn a_clone_holds_the_same_in_the_same_order() {
        let long: JsonValue = (0..40)
            .map(|i| if i % 7 == 0 { json!([i]) } else { json!(i) })
            .collect();
        for value in [
            json!(1),
            json!([]),
            json!({}),
            json!([1, 2]),
            long,
            nested(60),
        ] {
            let clone = clone_json(&value);
            assert_eq!(clone, value);
            assert!(json_eq(&clone, &value));
            assert_eq!(format_json(&clone, false), format_json(&value, false));
        }
    }

    #[test]
    fn values_that_differ_anywhere_are_not_equal() {
        let of = |a, b| json!([1, {"x": [a], "y": b}, [[]]]);
        assert!(json_eq(&of(1, 2), &of(1, 2)));
        assert!(json_eq(&json!({"x": 1, "y": 2}), &json!({"y": 2, "x": 1})));
        for other in [
            of(2, 2),
            of(1, 3),
            json!([1, {"x": [1], "z": 2}, [[]]]),
            json!([1, {"x": [1]}, [[]]]),
            json!([1]),
            json!(1),
        ] {
            assert!(!json_eq(&of(1, 2), &other), "{other}");
            assert!(!json_eq(&other, &of(1, 2)), "{other}");
        }
    }
}
