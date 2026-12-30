//! The values a schema keeps as they are written: those of `enum`, `const` and `examples`, and
//! those of an application's own keywords (`x-`).
//!
//! They nest at most [`MAX_LEVELS`] levels, checked where they come in: the load of a JSON
//! Schema ([`keep`]) and the overrides and shapes that are deserialized ([`Kept`]). Past them,
//! what comes in is refused. `serde_json` clones, compares, writes and drops a value by
//! recursion, a few frames per level, which overflows a small stack on a value as deep as one
//! given to a binding can be (1,000 levels), and the public types of this crate that hold such
//! values (`Shape`, `Override`, `Use`) do so by their derived impls: bounded here once, each of
//! them is (0.40 #57).

use std::fmt;

use indexmap::IndexMap;
use jlens_core::clone_json;
use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value as JsonValue};

/// The levels of arrays and objects a value kept nests at most, itself included: as many as the
/// load follows schemas inside one another.
pub(crate) const MAX_LEVELS: usize = 64;

/// What is said of a value that nests more than [`MAX_LEVELS`] levels.
fn too_deep(keyword: &str) -> String {
    format!("a value of `{keyword}` is nested more than {MAX_LEVELS} levels deep")
}

/// A copy of `value`, one of those of `keyword`; an error when it nests more than
/// [`MAX_LEVELS`] levels.
pub(crate) fn keep(keyword: &str, value: &JsonValue) -> Result<JsonValue, String> {
    let nests = |value: &&JsonValue| value.is_array() || value.is_object();
    let mut pending: Vec<_> = Some(value)
        .filter(nests)
        .map(|v| (v, 1))
        .into_iter()
        .collect();
    while let Some((value, level)) = pending.pop() {
        if level > MAX_LEVELS {
            return Err(too_deep(keyword));
        }
        match value {
            JsonValue::Array(items) => {
                pending.extend(items.iter().filter(nests).map(|v| (v, level + 1)));
            }
            JsonValue::Object(fields) => {
                pending.extend(fields.values().filter(nests).map(|v| (v, level + 1)));
            }
            _ => {}
        }
    }
    Ok(clone_json(value))
}

/// Copies of values kept. `serde_json` clones an object of [`MAX_LEVELS`] levels in more than the
/// 128 KiB that `jlens_core::stack::grow` keeps, in a debug build.
pub(crate) fn value_copies(values: &[JsonValue]) -> Vec<JsonValue> {
    values.iter().map(clone_json).collect()
}

/// Copies of an application's own keywords, as [`value_copies`].
pub(crate) fn keyword_copies(
    keywords: &IndexMap<String, JsonValue>,
) -> IndexMap<String, JsonValue> {
    (keywords.iter())
        .map(|(name, value)| (name.clone(), clone_json(value)))
        .collect()
}

/// A JSON value deserialized as `serde_json` does, but for one that nests more than
/// [`MAX_LEVELS`] levels, which is an error met at the first level past them: what is read of
/// it is as shallow, and the rest is not read.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Kept(pub(crate) JsonValue);

impl<'de> Deserialize<'de> for Kept {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Level(MAX_LEVELS).deserialize(deserializer).map(Kept)
    }
}

/// Reads a value that may nest this many levels more.
struct Level(usize);

impl Level {
    /// The level inside an array or an object at this one. On WebAssembly, whose stack does not
    /// grow, the error of one too small comes first.
    fn inside<E: Error>(&self) -> Result<usize, E> {
        if jlens_core::stack::exhausted() {
            return Err(E::custom(
                "the stack is too small for a value nested so deeply",
            ));
        }
        self.0.checked_sub(1).ok_or_else(|| {
            E::custom(format_args!(
                "a value is nested more than {MAX_LEVELS} levels deep"
            ))
        })
    }
}

impl<'de> DeserializeSeed<'de> for Level {
    type Value = JsonValue;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<JsonValue, D::Error> {
        jlens_core::stack::grow(|| deserializer.deserialize_any(self))
    }
}

/// The name of the only field of the map that `serde_json` gives a number as when it is built
/// with `arbitrary_precision`.
const NUMBER: &str = "$serde_json::private::Number";

impl<'de> Visitor<'de> for Level {
    type Value = JsonValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any valid JSON value")
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<JsonValue, E> {
        Ok(value.into())
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<JsonValue, E> {
        Ok(value.into())
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<JsonValue, E> {
        Ok(value.into())
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<JsonValue, E> {
        Ok(value.into())
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<JsonValue, E> {
        Ok(value.into())
    }

    fn visit_string<E: Error>(self, value: String) -> Result<JsonValue, E> {
        Ok(value.into())
    }

    fn visit_unit<E: Error>(self) -> Result<JsonValue, E> {
        Ok(JsonValue::Null)
    }

    fn visit_none<E: Error>(self) -> Result<JsonValue, E> {
        Ok(JsonValue::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<JsonValue, D::Error> {
        // A level of the format's, which JSON does not have.
        Level(self.inside()?).deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<JsonValue, A::Error> {
        let inside = self.inside()?;
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(Level(inside))? {
            items.push(item);
        }
        Ok(JsonValue::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsonValue, A::Error> {
        let mut fields = Map::new();
        while let Some(name) = map.next_key::<String>()? {
            if name == NUMBER && fields.is_empty() {
                let digits: String = map.next_value()?;
                let number: Number = digits.parse().map_err(A::Error::custom)?;
                return Ok(JsonValue::Number(number));
            }
            let inside = self.inside()?;
            fields.insert(name, map.next_value_seed(Level(inside))?);
        }
        // An empty object is a level too.
        self.inside()?;
        Ok(JsonValue::Object(fields))
    }
}

/// Deserializes the values of an `enum`.
pub(crate) fn optional_values<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<JsonValue>>, D::Error> {
    let kept = Option::<Vec<Kept>>::deserialize(deserializer)?;
    Ok(kept.map(|values| values.into_iter().map(|kept| kept.0).collect()))
}

/// Deserializes the values of `examples`.
pub(crate) fn values<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<JsonValue>, D::Error> {
    let kept = Vec::<Kept>::deserialize(deserializer)?;
    Ok(kept.into_iter().map(|kept| kept.0).collect())
}

/// Deserializes an application's own keywords.
pub(crate) fn keywords<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<IndexMap<String, JsonValue>, D::Error> {
    let kept = IndexMap::<String, Kept>::deserialize(deserializer)?;
    Ok(kept
        .into_iter()
        .map(|(name, kept)| (name, kept.0))
        .collect())
}

#[cfg(test)]
mod tests {
    use serde::de::value::Error as ValueError;

    use super::*;

    /// Gives `null` within as many options, as a format that writes them may: JSON does not.
    struct Options(usize);

    impl<'de> Deserializer<'de> for Options {
        type Error = ValueError;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, ValueError> {
            match self.0 {
                0 => visitor.visit_none(),
                n => visitor.visit_some(Options(n - 1)),
            }
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            option unit unit_struct newtype_struct seq tuple tuple_struct map struct enum
            identifier ignored_any
        }
    }

    /// Each option is a level: any number of them, one within another, was read (0.41 #21).
    #[test]
    fn options_within_options_are_levels() {
        let read = |options| Kept::deserialize(Options(options));
        assert_eq!(read(MAX_LEVELS), Ok(Kept(JsonValue::Null)));
        assert!(read(MAX_LEVELS + 1).is_err());
    }
}
