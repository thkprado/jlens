//! Input documents converted once, for many evaluations.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value as JsonValue;

mod serialize;

use crate::reads::Read;
use crate::value::{Keys, MAX_NESTING, Map, Value, nest};

/// A JSON document in jlens's internal representation.
///
/// Every `evaluate` call converts the parts of its input document that the expression reads
/// from `serde_json::Value`, one level at a time. An expression that reads most of a large
/// document can spend more on that than on the evaluation itself. To evaluate several
/// expressions (a set of rules, say) or the same one several times against one document,
/// convert it once into a `Document` and use
/// [`Expression::evaluate_document`](crate::Expression::evaluate_document).
///
/// ```
/// use jlens_core::{Bindings, Document, Expression, Options};
///
/// let doc = Document::parse(r#"{"items": [{"price": 2}, {"price": 3}]}"#).unwrap();
/// let rules = ["$sum(items.price) > 4", "$count(items) < 10"];
/// for rule in rules {
///     let expr = Expression::compile(rule).unwrap();
///     let result = expr.evaluate_document(&doc, &Bindings::new(), &Options::default());
///     assert_eq!(result.unwrap(), Some(serde_json::json!(true)));
/// }
/// ```
///
/// Evaluations never modify the document: a transform (`|...|`) changes only the copy that the
/// built-in `$clone`, or the host's, makes.
///
/// A `Document` is not `Send`. Convert it on the thread that evaluates against it.
pub struct Document {
    value: Value<'static>,
}

impl Document {
    /// No document: an expression evaluated against it has *undefined* as its input, as with
    /// `None` in [`Expression::evaluate`](crate::Expression::evaluate), and a variable bound to
    /// it is *undefined*. Its [`to_json`](Document::to_json), which has no *undefined*, is
    /// `null`.
    ///
    /// ```
    /// use jlens_core::{Bindings, Document, Expression, Options};
    ///
    /// let state = Document::parse(r#"{"hp": 40, "max": 50}"#).unwrap();
    /// let expr = Expression::compile("$unit.hp / $unit.max").unwrap();
    /// let result = expr.evaluate_document_with(
    ///     &Document::undefined(),
    ///     &[("unit", &state)],
    ///     &Bindings::new(),
    ///     &Options::default(),
    /// );
    /// assert_eq!(result.unwrap(), Some(serde_json::json!(0.8)));
    /// ```
    pub fn undefined() -> Self {
        Document {
            value: Value::Undefined,
        }
    }

    /// Converts a `serde_json` value.
    pub fn new(json: &JsonValue) -> Self {
        Document {
            value: Value::from_json(json),
        }
    }

    /// Parses JSON text straight into the internal representation. This is faster than parsing
    /// into a `serde_json::Value` and converting it. Arrays and objects may nest 1,000 levels
    /// deep, as in a value converted to JSON; `serde_json` alone stops at 128.
    pub fn parse(text: &str) -> serde_json::Result<Self> {
        Ok(Document {
            value: parse_value(text, &mut Keys::default())?,
        })
    }

    /// Parses JSON text cut by `read`, skipping the fields it leaves out, as
    /// [`Read::cut`] would cut the whole document. Give it what the expressions to evaluate
    /// read of their input (one expression's [`Reads::input`], or the union of several), and
    /// the document serves each of them as the whole one would.
    ///
    /// The fields skipped are checked as JSON syntax but not converted, so three values that
    /// [`parse`](Document::parse) rejects pass when skipped: a number too large for a float, a
    /// string with a lone surrogate escape, and arrays and objects nested more than 1,000 levels
    /// deep.
    ///
    /// ```
    /// use jlens_core::{Bindings, Document, Expression, Options};
    ///
    /// let text = r#"{"items": [{"price": 2, "notes": "…"}, {"price": 3, "notes": "…"}]}"#;
    /// let rules = ["$sum(items.price) > 4", "$count(items) < 10"];
    /// let exprs: Vec<_> = rules.iter().map(|r| Expression::compile(r).unwrap()).collect();
    /// let reads = exprs.iter().map(|e| e.reads()).reduce(|a, b| a.union(&b)).unwrap();
    /// let doc = Document::parse_cut(text, reads.input().unwrap()).unwrap();
    /// assert_eq!(doc.to_json(), serde_json::json!({"items": [{"price": 2}, {"price": 3}]}));
    /// for expr in &exprs {
    ///     let result = expr.evaluate_document(&doc, &Bindings::new(), &Options::default());
    ///     assert_eq!(result.unwrap(), Some(serde_json::json!(true)));
    /// }
    /// ```
    ///
    /// [`Reads::input`]: crate::reads::Reads::input
    pub fn parse_cut(text: &str, read: &Read) -> serde_json::Result<Self> {
        let mut keys = Keys::default();
        let mut deserializer = serde_json::Deserializer::from_str(text);
        deserializer.disable_recursion_limit();
        let value = CutSeed(&mut keys, read, 0, PhantomData).deserialize(&mut deserializer)?;
        deserializer.end()?;
        Ok(Document { value })
    }

    /// Serializes a Rust value straight into the internal representation, without a
    /// `serde_json::Value` in between. The document is the one
    /// `Document::new(&serde_json::to_value(value)?)` gives, and the errors are those of
    /// `serde_json::to_value`, except for a value nested more than 1,000 levels deep, which
    /// fails.
    ///
    /// An application that keeps its state in Rust types and evaluates a few expressions each
    /// time it changes builds the document this way, at half the cost of `to_value` and
    /// [`new`](Document::new).
    ///
    /// ```
    /// use jlens_core::{Bindings, Document, Expression, Options};
    /// use serde::Serialize;
    ///
    /// #[derive(Serialize)]
    /// struct Item {
    ///     name: String,
    ///     price: f64,
    /// }
    ///
    /// let items = vec![
    ///     Item { name: "pen".into(), price: 2.0 },
    ///     Item { name: "book".into(), price: 12.5 },
    /// ];
    /// let doc = Document::from_serialize(&items).unwrap();
    /// let expr = Expression::compile("$[price > 5].name").unwrap();
    /// let result = expr.evaluate_document(&doc, &Bindings::new(), &Options::default());
    /// assert_eq!(result.unwrap(), Some(serde_json::json!("book")));
    /// ```
    pub fn from_serialize<T: ?Sized + serde::Serialize>(value: &T) -> serde_json::Result<Self> {
        Ok(Document {
            value: serialize::to_value(value, &mut Keys::default(), 0)?,
        })
    }

    /// The part of the document that a JSON Pointer ([RFC 6901]) names, or `None`, with the
    /// rules of [`serde_json::Value::pointer`]: `""` names the whole document, and `/items/3`
    /// the fourth item of the field `items`. The part shares the document's values: nothing is
    /// copied, so binding it to a variable with
    /// [`Expression::evaluate_document_with`](crate::Expression::evaluate_document_with) costs
    /// no conversion.
    ///
    /// [RFC 6901]: https://www.rfc-editor.org/rfc/rfc6901
    pub fn pointer(&self, pointer: &str) -> Option<Document> {
        if pointer.is_empty() {
            return Some(Document {
                value: self.value.clone(),
            });
        }
        let rest = pointer.strip_prefix('/')?;
        let mut value = self.value.clone();
        for token in rest.split('/') {
            let token = token.replace("~1", "/").replace("~0", "~");
            value = match &value {
                Value::Object(object) => match object.get(&token) {
                    Value::Undefined => return None,
                    field => field,
                },
                Value::Array(array) => array.items().get(index(&token)?)?.clone(),
                _ => return None,
            };
        }
        Some(Document { value })
    }

    /// The bytes the document holds on the heap: its arrays, objects, keys and strings, as
    /// asked of the allocator, which rounds each allocation up to a size of its own. An
    /// application that keeps many documents sizes a budget of its memory with it.
    ///
    /// A part shared with another document, as [`pointer`](Document::pointer) shares it, counts
    /// for each a share, so that the sizes of all the documents add up to what they hold
    /// together; a key that several objects use counts once. It walks the whole document, so
    /// it takes about as long as reading it whole.
    ///
    /// ```
    /// use jlens_core::Document;
    ///
    /// let doc = Document::parse(r#"{"items": [{"price": 2}, {"price": 3}]}"#).unwrap();
    /// let items = doc.pointer("/items").unwrap();
    /// assert!(doc.memory_size() > 0);
    /// assert!(items.memory_size() < doc.memory_size());
    /// ```
    pub fn memory_size(&self) -> usize {
        self.value.memory_size()
    }

    /// The document as JSON.
    pub fn to_json(&self) -> JsonValue {
        self.value.to_json().unwrap_or(JsonValue::Null)
    }

    pub(crate) fn value(&self) -> &Value<'static> {
        &self.value
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Document").field(&self.to_json()).finish()
    }
}

impl From<&JsonValue> for Document {
    fn from(json: &JsonValue) -> Self {
        Document::new(json)
    }
}

/// An array index of a JSON Pointer: digits, without a leading zero, as `serde_json` reads it.
fn index(token: &str) -> Option<usize> {
    if token.starts_with('+') || (token.starts_with('0') && token.len() != 1) {
        return None;
    }
    token.parse().ok()
}

/// Parses JSON text into a value, sharing the keys of its objects through `keys`.
pub(crate) fn parse_value<'a>(text: &str, keys: &mut Keys) -> serde_json::Result<Value<'a>> {
    parse_value_at(text, keys, 0)
}

/// [`parse_value`] for a value nested in `depth` arrays and objects: its own arrays and objects
/// count from there.
pub(crate) fn parse_value_at<'a>(
    text: &str,
    keys: &mut Keys,
    depth: usize,
) -> serde_json::Result<Value<'a>> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.disable_recursion_limit();
    let value = ValueSeed(keys, depth, PhantomData).deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

/// Deserializes a value, sharing the keys of its objects through one table.
struct ValueSeed<'k, 'a>(&'k mut Keys, usize, PhantomData<Value<'a>>);

impl<'de, 'a> DeserializeSeed<'de> for ValueSeed<'_, 'a> {
    type Value = Value<'a>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value<'a>, D::Error> {
        nest(self.1, move || deserializer.deserialize_any(self))
    }
}

impl<'de, 'a> Visitor<'de> for ValueSeed<'_, 'a> {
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

    fn visit_none<E>(self) -> Result<Value<'a>, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value<'a>, A::Error> {
        let depth = deeper(self.1)?;
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element_seed(ValueSeed(&mut *self.0, depth, PhantomData))? {
            items.push(item);
        }
        Ok(Value::array(items, 0))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value<'a>, A::Error> {
        let depth = deeper(self.1)?;
        let mut map = Map::with_capacity(access.size_hint().unwrap_or(0));
        // A repeated key keeps its first position and takes the last value, as in `JSON.parse`.
        while let Some(key) = access.next_key_seed(KeySeed(self.0))? {
            let value = access.next_value_seed(ValueSeed(&mut *self.0, depth, PhantomData))?;
            map.insert(key, value);
        }
        Ok(Value::object(map))
    }
}

/// Deserializes a value cut by a `Read`, skipping the fields it leaves out.
struct CutSeed<'k, 'r, 'a>(&'k mut Keys, &'r Read, usize, PhantomData<Value<'a>>);

impl<'de, 'a> DeserializeSeed<'de> for CutSeed<'_, '_, 'a> {
    type Value = Value<'a>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value<'a>, D::Error> {
        match self.1 {
            Read::Whole => ValueSeed(self.0, self.2, PhantomData).deserialize(deserializer),
            Read::Fields(_) => nest(self.2, move || deserializer.deserialize_any(self)),
        }
    }
}

impl<'de, 'a> Visitor<'de> for CutSeed<'_, '_, 'a> {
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

    fn visit_none<E>(self) -> Result<Value<'a>, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value<'a>, A::Error> {
        // The items of an array are cut by the `Read` of the array.
        let depth = deeper(self.2)?;
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) =
            seq.next_element_seed(CutSeed(&mut *self.0, self.1, depth, PhantomData))?
        {
            items.push(item);
        }
        Ok(Value::array(items, 0))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value<'a>, A::Error> {
        let Read::Fields(fields) = self.1 else {
            return ValueSeed(self.0, self.2, PhantomData).visit_map(access);
        };
        let depth = deeper(self.2)?;
        // Room for the fields of the `Read`, up to eight; past them the map grows with the fields
        // it reads: a slot for each field of the `Read` took gigabytes for many fields over many
        // small objects (0.39 #15). An empty map grows to three slots at its first field, which
        // made a cut document of 100,000 objects of one field 40% slower to drop, and the
        // evaluation over it 30% slower (0.39 #31).
        let mut map = Map::with_capacity(fields.len().min(8));
        while let Some(field) = access.next_key_seed(FieldSeed(&mut *self.0, fields))? {
            match field {
                Some((key, read)) => {
                    let value =
                        access.next_value_seed(CutSeed(&mut *self.0, read, depth, PhantomData))?;
                    map.insert(key, value);
                }
                None => {
                    access.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(Value::object(map))
    }
}

/// Deserializes a key into the shared one of the table, with its `Read`, or into `None` when
/// the field is not read.
struct FieldSeed<'k, 'r>(&'k mut Keys, &'r BTreeMap<String, Read>);

impl<'de, 'r> DeserializeSeed<'de> for FieldSeed<'_, 'r> {
    type Value = Option<(Rc<str>, &'r Read)>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de, 'r> Visitor<'de> for FieldSeed<'_, 'r> {
    type Value = Option<(Rc<str>, &'r Read)>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E>(self, s: &str) -> Result<Self::Value, E> {
        Ok(self.1.get(s).map(|read| (self.0.get(s), read)))
    }
}

/// Deserializes a key into the shared one of the table.
struct KeySeed<'k>(&'k mut Keys);

impl<'de> DeserializeSeed<'de> for KeySeed<'_> {
    type Value = Rc<str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Rc<str>, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for KeySeed<'_> {
    type Value = Rc<str>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E>(self, s: &str) -> Result<Rc<str>, E> {
        Ok(self.0.get(s))
    }
}

/// The level of the values of an array or object read at `depth`, or the error of one nested
/// more than [`MAX_NESTING`] levels deep, as a value converted to JSON fails (`serde_json`
/// alone stops at 128). On WebAssembly, whose stack cannot grow, the error of a stack too
/// small comes first.
fn deeper<E: serde::de::Error>(depth: usize) -> Result<usize, E> {
    if depth >= MAX_NESTING {
        return Err(E::custom(format!(
            "a value is nested more than {MAX_NESTING} levels deep"
        )));
    }
    if crate::stack::exhausted() {
        return Err(E::custom(
            "the stack is too small for a value nested so deeply",
        ));
    }
    Ok(depth + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(text: &str) -> usize {
        Document::parse(text).unwrap().memory_size()
    }

    #[test]
    fn a_number_or_a_literal_holds_nothing() {
        for text in ["1", "null", "true", "-2.5e10"] {
            assert_eq!(size(text), 0, "{text}");
        }
        assert_eq!(Document::undefined().memory_size(), 0);
    }

    #[test]
    fn a_string_holds_its_bytes_and_its_counts() {
        let word = size(r#""abcdefgh""#);
        assert_eq!(word, 2 * size_of::<usize>() + 8);
        assert_eq!(size(r#""abcdefghabcdefgh""#), word + 8);
    }

    #[test]
    fn a_key_several_objects_use_counts_once() {
        let key = "k".repeat(100);
        let one = size(&format!(r#"[{{"{key}": 1}}]"#));
        let two = size(&format!(r#"[{{"{key}": 1}}, {{"{key}": 2}}]"#));
        let other = size(&format!(
            r#"[{{"{key}": 1}}, {{"{}": 2}}]"#,
            "j".repeat(100)
        ));
        assert!(two > one);
        // A key of its own: its 100 bytes after its counts.
        let key = (2 * size_of::<usize>() + 100).next_multiple_of(size_of::<usize>());
        assert_eq!(other - two, key);
    }

    #[test]
    fn the_parts_a_pointer_shares_add_up_to_the_whole() {
        let doc =
            Document::parse(r#"{"items": [{"price": 2, "name": "pen"}, {"price": 3}], "n": 1}"#)
                .unwrap();
        let whole = doc.memory_size();
        let items = doc.pointer("/items").unwrap();
        let first = doc.pointer("/items/0/name").unwrap();
        let shares = doc.memory_size() + items.memory_size() + first.memory_size();
        assert!(shares.abs_diff(whole) <= 2, "{shares} {whole}");
        assert!(items.memory_size() < doc.memory_size());
        drop((items, first));
        assert_eq!(doc.memory_size(), whole);
    }

    #[test]
    fn a_document_converted_or_parsed_holds_as_much() {
        let text = r#"{"a": [1, "two", {"b": null}], "c": {"d": "e"}}"#;
        let parsed = Document::parse(text).unwrap();
        let converted = Document::new(&serde_json::from_str(text).unwrap());
        assert!(parsed.memory_size() > 0);
        // Vectors may be given room differently, never more than twice.
        let (p, c) = (parsed.memory_size(), converted.memory_size());
        assert!(p.max(c) < 2 * p.min(c), "{p} {c}");
    }

    #[test]
    fn a_document_nested_as_deep_as_allowed_is_walked() {
        let text = format!("{}{}", "[".repeat(MAX_NESTING), "]".repeat(MAX_NESTING));
        assert!(size(&text) > MAX_NESTING * size_of::<Value<'_>>());
    }
}
