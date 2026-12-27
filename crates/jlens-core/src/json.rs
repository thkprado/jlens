//! JSON text with JavaScript number formatting.

use std::io;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::Value as JsonValue;

use crate::value::{js_number, nest, write_json_string};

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
    write(&mut out, value, pretty, 0);
    out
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
    let flat = |v: &JsonValue| !matches!(v, JsonValue::Array(_) | JsonValue::Object(_));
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
/// result can be.
pub(crate) struct Deep<'a>(pub(crate) &'a JsonValue, pub(crate) usize);

impl serde::Serialize for Deep<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeMap, SerializeSeq};
        let Deep(value, depth) = *self;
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
    let mut out = Vec::new();
    // A vector takes all it is given, and the text is made of strings.
    let _ = write_json_text(&mut out, value);
    String::from_utf8(out).unwrap_or_default()
}

/// Writes [`json_text`] to `out`, up to where it fails.
pub(crate) fn write_json_text(out: &mut impl io::Write, value: &JsonValue) -> io::Result<()> {
    /// Numbers as JavaScript writes them.
    struct JsNumbers;
    impl serde_json::ser::Formatter for JsNumbers {
        fn write_f64<W: ?Sized + io::Write>(&mut self, out: &mut W, n: f64) -> io::Result<()> {
            out.write_all(js_number(n).as_bytes())
        }
    }
    let mut serializer = serde_json::Serializer::with_formatter(out, JsNumbers);
    serde::Serialize::serialize(&Deep(value, 0), &mut serializer).map_err(io::Error::from)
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

/// Clones a JSON value as `Clone` does, on a stack that grows: `serde_json` clones by recursion,
/// a few frames per level, which overflows a small stack, such as a thread of 128 KiB, on a
/// value as deep as a result can be (1,000 levels). See [`drop_json`] for its drop.
///
/// ```
/// let value = serde_json::json!({"items": [1, 2]});
/// assert_eq!(jlens_core::clone_json(&value), value);
/// ```
pub fn clone_json(value: &JsonValue) -> JsonValue {
    fn clone_at(value: &JsonValue, depth: usize) -> JsonValue {
        match value {
            JsonValue::Array(items) => nest(depth, || {
                JsonValue::Array(items.iter().map(|v| clone_at(v, depth + 1)).collect())
            }),
            JsonValue::Object(fields) => nest(depth, || {
                JsonValue::Object(
                    fields
                        .iter()
                        .map(|(k, v)| (k.clone(), clone_at(v, depth + 1)))
                        .collect(),
                )
            }),
            scalar => scalar.clone(),
        }
    }
    clone_at(value, 0)
}

/// Whether two JSON values are equal, as `==` says, growing the stack every 16 levels as
/// [`clone_json`] does. Objects compare as sets of fields, whatever their order.
pub(crate) fn json_eq(a: &JsonValue, b: &JsonValue) -> bool {
    fn eq_at(a: &JsonValue, b: &JsonValue, depth: usize) -> bool {
        match (a, b) {
            (JsonValue::Array(a), JsonValue::Array(b)) => nest(depth, || {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| eq_at(a, b, depth + 1))
            }),
            (JsonValue::Object(a), JsonValue::Object(b)) => nest(depth, || {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, a)| b.get(k).is_some_and(|b| eq_at(a, b, depth + 1)))
            }),
            (a, b) => a == b,
        }
    }
    eq_at(a, b, 0)
}

fn write(out: &mut String, value: &JsonValue, pretty: bool, depth: usize) {
    let newline = |out: &mut String, depth: usize| {
        if pretty {
            out.push('\n');
            out.push_str(&"  ".repeat(depth));
        }
    };
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => out.push_str(&i.to_string()),
            (_, Some(u)) => out.push_str(&u.to_string()),
            _ => out.push_str(&js_number(n.as_f64().unwrap_or(f64::NAN))),
        },
        JsonValue::String(s) => write_json_string(out, s),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                nest(depth + 1, || write(out, item, pretty, depth + 1));
            }
            newline(out, depth);
            out.push(']');
        }
        JsonValue::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_json_string(out, k);
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                nest(depth + 1, || write(out, v, pretty, depth + 1));
            }
            newline(out, depth);
            out.push('}');
        }
    }
}
