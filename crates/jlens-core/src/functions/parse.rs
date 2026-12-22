//! JSON text an evaluation parses: `$clone` of a string, which jsonata-js gives to `JSON.parse`
//! as it is.
//!
//! The text is read straight into a value, each array checked against the evaluation's limit
//! and each item and field a visit, as they are read. Through a `serde_json::Value`, a million
//! items were made twice under an array limit of 10, and no step was counted (0.40 #54).

use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use serde::de::{DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

use crate::error::{Error, Result};
use crate::map::Map;
use crate::value::{self, Bytes, Keys, MAX_NESTING, Value, Visits, nest};

/// The value JSON text gives, as `JSON.parse` reads it: `D3141` when it is not JSON, and
/// `U1001` when it is longer than `max_string` bytes, has an array of more than `max_array`
/// items or nests more than [`MAX_NESTING`] levels. No string of it is longer than the text.
pub(super) fn parse<'a>(
    text: &str,
    max_string: usize,
    max_array: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    if text.len() > max_string {
        return Err(value::string_too_long(max_string));
    }
    visits.read(text.len())?;
    let mut reader = Reader {
        keys: Keys::default(),
        max_array,
        visits,
        failure: None,
    };
    let mut deserializer = serde_json::Deserializer::from_str(text);
    // The seeds count the levels: `serde_json` stops at 128.
    deserializer.disable_recursion_limit();
    let seed = ValueSeed {
        reader: &mut reader,
        depth: 0,
        value: PhantomData,
    };
    let parsed = seed
        .deserialize(&mut deserializer)
        .and_then(|value| deserializer.end().map(|()| value));
    parsed.map_err(|e| {
        let failure = reader.failure.take();
        failure.unwrap_or_else(|| Error::new("D3141").with("message", e.to_string()))
    })
}

/// What reading one text shares between its levels.
struct Reader<'v, 'p> {
    keys: Keys,
    max_array: usize,
    visits: &'v mut Visits<'p>,
    /// The error of the evaluation that stopped the read, which the parser's cannot carry.
    failure: Option<Error>,
}

impl Reader<'_, '_> {
    /// The parser's error for one of the evaluation, kept for the end.
    #[cold]
    fn stop<E: serde::de::Error>(&mut self, failure: Error) -> E {
        self.failure = Some(failure);
        E::custom("stopped by a limit of the evaluation")
    }

    /// Counts an item or a field.
    fn visit<E: serde::de::Error>(&mut self) -> Result<(), E> {
        self.visits.visit().map_err(|e| self.stop(e))
    }

    /// The level of what an array or object at `depth` holds.
    fn deeper<E: serde::de::Error>(&mut self, depth: usize) -> Result<usize, E> {
        if depth >= MAX_NESTING {
            return Err(self.stop(value::too_deep()));
        }
        if crate::stack::exhausted() {
            return Err(self.stop(Error::new("D1011").with("value", depth)));
        }
        Ok(depth + 1)
    }
}

/// Reads a value nested in `depth` arrays and objects.
struct ValueSeed<'r, 'v, 'p, 'a> {
    reader: &'r mut Reader<'v, 'p>,
    depth: usize,
    value: PhantomData<Value<'a>>,
}

impl<'de, 'a> DeserializeSeed<'de> for ValueSeed<'_, '_, '_, 'a> {
    type Value = Value<'a>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value<'a>, D::Error> {
        nest(self.depth, move || deserializer.deserialize_any(self))
    }
}

impl<'de, 'a> Visitor<'de> for ValueSeed<'_, '_, '_, 'a> {
    type Value = Value<'a>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, b: bool) -> Result<Value<'a>, E> {
        Ok(Value::Bool(b))
    }

    fn visit_i64<E>(self, n: i64) -> Result<Value<'a>, E> {
        Ok(Value::Number(n as f64))
    }

    fn visit_u64<E>(self, n: u64) -> Result<Value<'a>, E> {
        Ok(Value::Number(n as f64))
    }

    fn visit_f64<E>(self, n: f64) -> Result<Value<'a>, E> {
        Ok(Value::Number(n))
    }

    fn visit_str<E>(self, s: &str) -> Result<Value<'a>, E> {
        Ok(Value::string(s))
    }

    fn visit_unit<E>(self) -> Result<Value<'a>, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value<'a>, A::Error> {
        let ValueSeed { reader, depth, .. } = self;
        let depth = reader.deeper(depth)?;
        let mut items = Vec::new();
        while let Some(item) = seq.next_element_seed(ValueSeed {
            reader: &mut *reader,
            depth,
            value: PhantomData,
        })? {
            if items.len() == reader.max_array {
                return Err(reader.stop(crate::eval::array_too_long(reader.max_array)));
            }
            reader.visit()?;
            items.push(item);
        }
        Ok(Value::array(items, 0))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value<'a>, A::Error> {
        let ValueSeed { reader, depth, .. } = self;
        let depth = reader.deeper(depth)?;
        let mut map = Map::with_capacity(0);
        // A repeated key keeps its first position and takes the last value, as in `JSON.parse`.
        while let Some(key) = access.next_key_seed(KeySeed(&mut reader.keys))? {
            let value = access.next_value_seed(ValueSeed {
                reader: &mut *reader,
                depth,
                value: PhantomData,
            })?;
            reader.visit()?;
            map.insert(key, value);
        }
        Ok(Value::object(map))
    }
}

/// Reads a key into the shared one of the table.
struct KeySeed<'k>(&'k mut Keys);

impl<'de> DeserializeSeed<'de> for KeySeed<'_> {
    type Value = Rc<str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Rc<str>, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl Visitor<'_> for KeySeed<'_> {
    type Value = Rc<str>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E>(self, s: &str) -> Result<Rc<str>, E> {
        Ok(self.0.get(s))
    }
}
