//! Input documents converted once, for many evaluations.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value as JsonValue;

mod budget;
mod serialize;

pub(crate) use budget::Counting;
pub use budget::{Charge, MemoryBudget, ParseError};

use std::sync::Arc;

use crate::reads::Read;
use crate::value::{ARRAY_HELD, Keys, MAX_NESTING, Map, OBJECT_HELD, Value, held_by_rc, nest};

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
    /// What the conversion counted against a budget, given back when the document is dropped.
    charge: Option<Charge>,
}

/// How [`Document::parse_with`] reads a document from JSON text. The defaults read it whole,
/// count nothing and keep every member, as [`Document::parse`] does.
///
/// ```
/// use std::sync::Arc;
/// use jlens_core::{Document, DocumentOptions, Expression, MemoryBudget};
///
/// let expr = Expression::compile("items[price > 2].name").unwrap();
/// let reads = expr.reads();
/// let budget = Arc::new(MemoryBudget::new(1 << 20));
/// let options = DocumentOptions::new()
///     .cut(reads.input().unwrap())
///     .within(&budget)
///     .drop_null_fields(true);
/// let text = r#"{"items": [{"name": "pen", "price": null, "notes": "…"}, {"name": "book", "price": 12}]}"#;
/// let doc = Document::parse_with(text, &options).unwrap();
/// assert_eq!(
///     doc.to_json(),
///     serde_json::json!({"items": [{"name": "pen"}, {"name": "book", "price": 12}]})
/// );
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct DocumentOptions<'a> {
    read: Option<&'a Read>,
    budget: Option<&'a Arc<MemoryBudget>>,
    drop_null_fields: bool,
}

impl<'a> DocumentOptions<'a> {
    /// The defaults: the text read whole, counted against no budget, every member kept.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cuts the document by `read`, skipping the fields it leaves out, as
    /// [`Document::parse_cut`] does.
    pub fn cut(mut self, read: &'a Read) -> Self {
        self.read = Some(read);
        self
    }

    /// Counts what the document allocates against `budget`, as [`Document::parse_within`]
    /// does.
    pub fn within(mut self, budget: &'a Arc<MemoryBudget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Whether an object's member whose value is `null` is left out of the document, at any
    /// depth, in a part read whole or cut, as if the text did not write it. Off by default.
    ///
    /// JSONata tells `null` from a field that is not there: `null > 1` fails with `T2010`,
    /// where a missing field gives nothing. An application whose documents write `null` for
    /// "no value" reads them with this option, instead of rewriting their text, so that its
    /// expressions find those fields absent: `$exists(discount)` is `false`, `$keys` does not
    /// list them, and the document written back ([`Document::to_json`]) has not got them.
    ///
    /// A `null` that is an array's item stays, as its place counts, and so does a document
    /// that is `null`; an object left with no member stays, as `{}`. Of a key repeated in an
    /// object, the last value that is not `null` is kept (`{"a": 1, "a": null}` reads as
    /// `{"a": 1}`, where it is `{"a": null}` without the option). A dropped member holds no
    /// memory, and counts nothing against a budget.
    ///
    /// Only JSON text is read so: a document made from values ([`Document::new`],
    /// [`Document::from_serialize`]) keeps what they hold.
    pub fn drop_null_fields(mut self, drop: bool) -> Self {
        self.drop_null_fields = drop;
        self
    }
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
        Document::of(Value::Undefined)
    }

    /// Converts a `serde_json` value.
    pub fn new(json: &JsonValue) -> Self {
        Document::of(Value::from_json(json))
    }

    /// Parses JSON text straight into the internal representation. This is faster than parsing
    /// into a `serde_json::Value` and converting it. Arrays and objects may nest 1,000 levels
    /// deep, as in a value converted to JSON; `serde_json` alone stops at 128.
    pub fn parse(text: &str) -> serde_json::Result<Self> {
        Ok(Document::of(parse_value(text, &mut Keys::default())?))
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
        Ok(Document::of(parse_cut_value(
            text,
            read,
            &mut Keys::default(),
        )?))
    }

    /// Parses JSON text as [`parse`](Document::parse) does, or cut by `read` as
    /// [`parse_cut`](Document::parse_cut) does, counting what the document allocates against
    /// `budget` before allocating it: when it would pass the budget's limit, the parse stops
    /// with a [`ParseError::Limit`], a `U1001` error, having given back what it counted and
    /// freed what it allocated. The document gives its bytes back when it is dropped.
    ///
    /// What it counts is what [`memory_size`](Document::memory_size) says it holds, but for a
    /// key repeated in an object, whose value replaced counts too; the index of an object of
    /// more than eight fields is counted once the object is read.
    pub fn parse_within(
        text: &str,
        read: Option<&Read>,
        budget: &Arc<MemoryBudget>,
    ) -> Result<Self, ParseError> {
        parse_counted::<false>(text, read, budget)
    }

    /// Parses JSON text as `options` say: whole or cut by a [`Read`], counted against a
    /// [`MemoryBudget`] or not, and with the object members whose value is `null` kept or
    /// dropped ([`DocumentOptions::drop_null_fields`]). With the options' defaults it is
    /// [`parse`](Document::parse).
    ///
    /// ```
    /// use jlens_core::{Document, DocumentOptions};
    ///
    /// let text = r#"{"name": "pen", "discount": null, "tags": [null, {"note": null}]}"#;
    /// let options = DocumentOptions::new().drop_null_fields(true);
    /// let doc = Document::parse_with(text, &options).unwrap();
    /// assert_eq!(doc.to_json(), serde_json::json!({"name": "pen", "tags": [null, {}]}));
    /// ```
    pub fn parse_with(text: &str, options: &DocumentOptions<'_>) -> Result<Self, ParseError> {
        let DocumentOptions {
            read,
            budget,
            drop_null_fields,
        } = *options;
        match (budget, drop_null_fields) {
            (Some(budget), false) => parse_counted::<false>(text, read, budget),
            (Some(budget), true) => parse_counted::<true>(text, read, budget),
            (None, true) => parse_dropping(text, read).map_err(ParseError::Json),
            (None, false) => match read {
                None => Document::parse(text),
                Some(read) => Document::parse_cut(text, read),
            }
            .map_err(ParseError::Json),
        }
    }

    /// Converts a `serde_json` value as [`new`](Document::new) does, counting what the
    /// document allocates against `budget` before allocating it, as
    /// [`parse_within`](Document::parse_within) does: when it would pass the budget's limit,
    /// the conversion fails with `U1001`, having given back what it counted and freed what it
    /// allocated.
    pub fn new_within(json: &JsonValue, budget: &Arc<MemoryBudget>) -> crate::Result<Self> {
        let mut counting = Counting::new(budget);
        loop {
            let mut keys = Keys::counted(counting);
            let value = Value::from_json_counted(json, &mut keys);
            counting = match keys.take_counting() {
                Some(refused) if refused.refused() => {
                    // Freed before the budget is given back.
                    drop((value, keys));
                    refused.again()?
                }
                counted => return Ok(Document::counted(value, counted)),
            };
        }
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
        Ok(Document::of(serialize::to_value(
            value,
            &mut Keys::default(),
            0,
        )?))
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
            return Some(Document::of(self.value.clone()));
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
        Some(Document::of(value))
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

    /// The bytes the document's conversion counted against a budget, which it gives back when it
    /// is dropped: `None` for a document not converted against one, or a part of one that
    /// [`pointer`](Document::pointer) gave.
    pub fn charged(&self) -> Option<usize> {
        self.charge.as_ref().map(Charge::bytes)
    }

    fn of(value: Value<'static>) -> Self {
        Document::counted(value, None)
    }

    /// The document of a conversion, which `counting` counted if it was counted.
    fn counted(value: Value<'static>, counting: Option<Counting>) -> Self {
        Document {
            value,
            charge: counting.map(Counting::finish),
        }
    }

    pub(crate) fn value(&self) -> &Value<'static> {
        &self.value
    }
}

impl fmt::Debug for Document {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let json = self.to_json();
        let shown = f
            .debug_tuple("Document")
            .field(&crate::json::Shown(&json))
            .finish();
        crate::drop_json(json);
        shown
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
    let value =
        ValueSeed::<false, false>(keys, depth, PhantomData).deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

/// Parses JSON text, whole or cut by `read`, without the object members whose value is `null`.
fn parse_dropping(text: &str, read: Option<&Read>) -> serde_json::Result<Document> {
    let keys = &mut Keys::default();
    let value = match read {
        None => parse_seed(text, ValueSeed::<false, true>(keys, 0, PhantomData)),
        Some(read) => parse_seed(text, CutSeed::<false, true>(keys, read, 0, PhantomData)),
    };
    value.map(Document::of)
}

/// Parses JSON text, whole or cut by `read`, counting what the document allocates against
/// `budget`; `DROP` leaves out the object members whose value is `null`.
fn parse_counted<const DROP: bool>(
    text: &str,
    read: Option<&Read>,
    budget: &Arc<MemoryBudget>,
) -> Result<Document, ParseError> {
    let mut counting = Counting::new(budget);
    loop {
        let mut keys = Keys::counted(counting);
        let parsed = match read {
            None => parse_seed(text, ValueSeed::<true, DROP>(&mut keys, 0, PhantomData)),
            Some(read) => parse_seed(text, CutSeed::<true, DROP>(&mut keys, read, 0, PhantomData)),
        };
        counting = match (parsed, keys.take_counting()) {
            // A value too: a root object whose index passed the limit once it was read. Freed
            // before the budget is given back, as `new_within` does.
            (parsed, Some(refused)) if refused.refused() => {
                drop((parsed, keys));
                refused.again().map_err(ParseError::Limit)?
            }
            (Ok(value), counted) => return Ok(Document::counted(value, counted)),
            (Err(error), _) => return Err(ParseError::Json(error)),
        };
    }
}

/// Parses JSON text cut by `read`, sharing the keys of its objects through `keys`.
fn parse_cut_value<'a>(text: &str, read: &Read, keys: &mut Keys) -> serde_json::Result<Value<'a>> {
    parse_seed(text, CutSeed::<false, false>(keys, read, 0, PhantomData))
}

/// Parses JSON text with `seed`.
fn parse_seed<'a>(
    text: &str,
    seed: impl for<'de> DeserializeSeed<'de, Value = Value<'a>>,
) -> serde_json::Result<Value<'a>> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.disable_recursion_limit();
    let value = seed.deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

// The seeds below take `COUNTED`, whether the conversion counts what it allocates against a
// budget: a parse that does not is compiled without the counts, at its former speed. They take
// `DROP` too, whether an object's member whose value is `null` is left out (0.40 #42): a parse
// that keeps them is compiled without the test.

/// Counts `bytes` about to be allocated, if the conversion is counted: the error of a refusal
/// when they would pass its limit.
#[inline]
fn counted<const COUNTED: bool, E: serde::de::Error>(
    keys: &mut Keys,
    bytes: impl FnOnce() -> usize,
) -> Result<(), E> {
    match !COUNTED || keys.count(bytes()) {
        true => Ok(()),
        false => Err(refused()),
    }
}

/// The shared key `key`, counted if the conversion is.
#[inline]
fn key<const COUNTED: bool, E: serde::de::Error>(keys: &mut Keys, key: &str) -> Result<Rc<str>, E> {
    match COUNTED {
        true => keys.get_counted(key).ok_or_else(refused),
        false => Ok(keys.get(key)),
    }
}

/// The error that stops a conversion refused; the caller reports the budget's.
#[cold]
fn refused<E: serde::de::Error>() -> E {
    E::custom("the documents' memory limit was reached")
}

/// Pushes `item` on `items`, counting the room the array grows by first, if the conversion is
/// counted: it grows as a `Vec` does on its own, doubling from four.
#[inline]
fn push<'a, const COUNTED: bool, E: serde::de::Error>(
    keys: &mut Keys,
    items: &mut Vec<Value<'a>>,
    item: Value<'a>,
) -> Result<(), E> {
    if COUNTED && items.len() == items.capacity() {
        let more = items.capacity().max(4);
        counted::<COUNTED, E>(keys, || more * size_of::<Value<'_>>())?;
        items.reserve_exact(more);
    }
    items.push(item);
    Ok(())
}

/// The bytes of the entries of an object of `fields` fields.
const fn entries(fields: usize) -> usize {
    fields * size_of::<(Rc<str>, Value<'static>)>()
}

/// Inserts a field in `map`, counting the room it grows by first, as [`push`] does.
#[inline]
fn insert<'a, const COUNTED: bool, E: serde::de::Error>(
    keys: &mut Keys,
    map: &mut Map<'a>,
    key: Rc<str>,
    value: Value<'a>,
) -> Result<(), E> {
    if COUNTED && map.len() == map.capacity() {
        let more = map.capacity().max(4);
        counted::<COUNTED, E>(keys, || entries(more))?;
        map.reserve_exact(more);
    }
    map.insert(key, value);
    Ok(())
}

/// The value of an object read into `map`, counting its index, which it allocates on its own
/// past eight fields, once it is read.
fn object<'a, const COUNTED: bool>(keys: &mut Keys, map: Map<'a>) -> Value<'a> {
    if COUNTED {
        keys.count_after(|| map.allocated() - entries(map.capacity()));
    }
    Value::object(map)
}

/// Deserializes a value, sharing the keys of its objects through one table.
struct ValueSeed<'k, 'a, const COUNTED: bool, const DROP: bool>(
    &'k mut Keys,
    usize,
    PhantomData<Value<'a>>,
);

impl<'de, 'a, const COUNTED: bool, const DROP: bool> DeserializeSeed<'de>
    for ValueSeed<'_, 'a, COUNTED, DROP>
{
    type Value = Value<'a>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value<'a>, D::Error> {
        nest(self.1, move || deserializer.deserialize_any(self))
    }
}

impl<'de, 'a, const COUNTED: bool, const DROP: bool> Visitor<'de>
    for ValueSeed<'_, 'a, COUNTED, DROP>
{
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

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Value<'a>, E> {
        counted::<COUNTED, E>(self.0, || held_by_rc(s.len()))?;
        crate::memory::grow_ahead();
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
        let hint = seq.size_hint().unwrap_or(0);
        counted::<COUNTED, A::Error>(self.0, || ARRAY_HELD + hint * size_of::<Value<'_>>())?;
        let mut items = Vec::with_capacity(hint);
        while let Some(item) =
            seq.next_element_seed(ValueSeed::<COUNTED, DROP>(&mut *self.0, depth, PhantomData))?
        {
            push::<COUNTED, A::Error>(self.0, &mut items, item)?;
        }
        Ok(Value::array(items, 0))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value<'a>, A::Error> {
        let depth = deeper(self.1)?;
        let hint = access.size_hint().unwrap_or(0);
        counted::<COUNTED, A::Error>(self.0, || OBJECT_HELD + entries(hint))?;
        let mut map = Map::with_capacity(hint);
        if DROP {
            // A member whose value is `null` is not kept, as if the text did not write it: its
            // key is taken as the text gives it, and shared (and counted) only once its value
            // is known.
            while let Some(name) = access.next_key_seed(NameSeed)? {
                let value = access.next_value_seed(ValueSeed::<COUNTED, DROP>(
                    &mut *self.0,
                    depth,
                    PhantomData,
                ))?;
                if !matches!(value, Value::Null) {
                    let key = key::<COUNTED, A::Error>(self.0, &name)?;
                    insert::<COUNTED, A::Error>(self.0, &mut map, key, value)?;
                }
            }
            return Ok(object::<COUNTED>(self.0, map));
        }
        // A repeated key keeps its first position and takes the last value, as in `JSON.parse`.
        while let Some(key) = access.next_key_seed(KeySeed::<COUNTED>(self.0))? {
            let value = access.next_value_seed(ValueSeed::<COUNTED, DROP>(
                &mut *self.0,
                depth,
                PhantomData,
            ))?;
            insert::<COUNTED, A::Error>(self.0, &mut map, key, value)?;
        }
        Ok(object::<COUNTED>(self.0, map))
    }
}

/// Deserializes a value cut by a `Read`, skipping the fields it leaves out.
struct CutSeed<'k, 'r, 'a, const COUNTED: bool, const DROP: bool>(
    &'k mut Keys,
    &'r Read,
    usize,
    PhantomData<Value<'a>>,
);

impl<'de, 'a, const COUNTED: bool, const DROP: bool> DeserializeSeed<'de>
    for CutSeed<'_, '_, 'a, COUNTED, DROP>
{
    type Value = Value<'a>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value<'a>, D::Error> {
        match self.1 {
            Read::Whole => {
                ValueSeed::<COUNTED, DROP>(self.0, self.2, PhantomData).deserialize(deserializer)
            }
            Read::Fields(_) => nest(self.2, move || deserializer.deserialize_any(self)),
        }
    }
}

impl<'de, 'a, const COUNTED: bool, const DROP: bool> Visitor<'de>
    for CutSeed<'_, '_, 'a, COUNTED, DROP>
{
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

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Value<'a>, E> {
        counted::<COUNTED, E>(self.0, || held_by_rc(s.len()))?;
        crate::memory::grow_ahead();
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
        let hint = seq.size_hint().unwrap_or(0);
        counted::<COUNTED, A::Error>(self.0, || ARRAY_HELD + hint * size_of::<Value<'_>>())?;
        let mut items = Vec::with_capacity(hint);
        while let Some(item) = seq.next_element_seed(CutSeed::<COUNTED, DROP>(
            &mut *self.0,
            self.1,
            depth,
            PhantomData,
        ))? {
            push::<COUNTED, A::Error>(self.0, &mut items, item)?;
        }
        Ok(Value::array(items, 0))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Value<'a>, A::Error> {
        let Read::Fields(fields) = self.1 else {
            return ValueSeed::<COUNTED, DROP>(self.0, self.2, PhantomData).visit_map(access);
        };
        let depth = deeper(self.2)?;
        // Room for the fields of the `Read`, up to eight; past them the map grows with the fields
        // it reads: a slot for each field of the `Read` took gigabytes for many fields over many
        // small objects (0.39 #15). An empty map grows to three slots at its first field, which
        // made a cut document of 100,000 objects of one field 40% slower to drop, and the
        // evaluation over it 30% slower (0.39 #31).
        let room = fields.len().min(8);
        counted::<COUNTED, A::Error>(self.0, || OBJECT_HELD + entries(room))?;
        let mut map = Map::with_capacity(room);
        if DROP {
            // As a whole object drops them: a field read whose value is `null` is not kept.
            while let Some(field) = access.next_key_seed(ReadNameSeed(fields))? {
                let Some((name, read)) = field else {
                    access.next_value::<IgnoredAny>()?;
                    continue;
                };
                let value = access.next_value_seed(CutSeed::<COUNTED, DROP>(
                    &mut *self.0,
                    read,
                    depth,
                    PhantomData,
                ))?;
                if !matches!(value, Value::Null) {
                    let key = key::<COUNTED, A::Error>(self.0, name)?;
                    insert::<COUNTED, A::Error>(self.0, &mut map, key, value)?;
                }
            }
            return Ok(object::<COUNTED>(self.0, map));
        }
        while let Some(field) = access.next_key_seed(FieldSeed::<COUNTED>(&mut *self.0, fields))? {
            match field {
                Some((key, read)) => {
                    let value = access.next_value_seed(CutSeed::<COUNTED, DROP>(
                        &mut *self.0,
                        read,
                        depth,
                        PhantomData,
                    ))?;
                    insert::<COUNTED, A::Error>(self.0, &mut map, key, value)?;
                }
                None => {
                    access.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(object::<COUNTED>(self.0, map))
    }
}

/// Deserializes a key into the shared one of the table, with its `Read`, or into `None` when
/// the field is not read.
struct FieldSeed<'k, 'r, const COUNTED: bool>(&'k mut Keys, &'r BTreeMap<String, Read>);

impl<'de, 'r, const COUNTED: bool> DeserializeSeed<'de> for FieldSeed<'_, 'r, COUNTED> {
    type Value = Option<(Rc<str>, &'r Read)>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de, 'r, const COUNTED: bool> Visitor<'de> for FieldSeed<'_, 'r, COUNTED> {
    type Value = Option<(Rc<str>, &'r Read)>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Self::Value, E> {
        match self.1.get(s) {
            Some(read) => Ok(Some((key::<COUNTED, E>(self.0, s)?, read))),
            None => Ok(None),
        }
    }
}

/// Deserializes a key into the shared one of the table.
struct KeySeed<'k, const COUNTED: bool>(&'k mut Keys);

impl<'de, const COUNTED: bool> DeserializeSeed<'de> for KeySeed<'_, COUNTED> {
    type Value = Rc<str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Rc<str>, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de, const COUNTED: bool> Visitor<'de> for KeySeed<'_, COUNTED> {
    type Value = Rc<str>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<Rc<str>, E> {
        key::<COUNTED, E>(self.0, s)
    }
}

/// Deserializes a key as the text gives it, borrowed from the text unless it has an escape (a
/// copy then, as short-lived as the parser's own of an escaped string, and as little counted),
/// for a read that drops `null` members: it shares a key, and counts it, only once it knows
/// that the member stays.
struct NameSeed;

impl<'de> DeserializeSeed<'de> for NameSeed {
    type Value = Cow<'de, str>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de> Visitor<'de> for NameSeed {
    type Value = Cow<'de, str>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_borrowed_str<E>(self, s: &'de str) -> Result<Self::Value, E> {
        Ok(Cow::Borrowed(s))
    }

    fn visit_str<E>(self, s: &str) -> Result<Self::Value, E> {
        Ok(Cow::Owned(s.to_owned()))
    }
}

/// [`NameSeed`] for a cut object: the key, as its `Read` names it, with that `Read`, or `None`
/// when the field is not read. Nothing is copied, whatever the key's escapes.
struct ReadNameSeed<'r>(&'r BTreeMap<String, Read>);

impl<'de, 'r> DeserializeSeed<'de> for ReadNameSeed<'r> {
    type Value = Option<(&'r str, &'r Read)>;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_str(self)
    }
}

impl<'de, 'r> Visitor<'de> for ReadNameSeed<'r> {
    type Value = Option<(&'r str, &'r Read)>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string")
    }

    fn visit_str<E>(self, s: &str) -> Result<Self::Value, E> {
        Ok(self
            .0
            .get_key_value(s)
            .map(|(name, read)| (name.as_str(), read)))
    }
}

/// The level of the values of an array or object read at `depth`, or the error of one nested
/// more than [`MAX_NESTING`] levels deep, as a value converted to JSON fails (`serde_json`
/// alone stops at 128). On WebAssembly, whose stack cannot grow, the error of a stack too
/// small comes first, and the memory is grown ahead of what the conversion allocates.
fn deeper<E: serde::de::Error>(depth: usize) -> Result<usize, E> {
    crate::memory::grow_ahead();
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

    /// Documents of every shape the budget counts: strings, arrays that grow past their first
    /// room, objects past eight fields (with an index), keys shared and not.
    fn shapes() -> Vec<String> {
        let wide = (0..20)
            .map(|i| format!(r#""field{i}": "value {i}""#))
            .collect::<Vec<_>>()
            .join(",");
        let many = (0..1500)
            .map(|i| format!(r#"{{"k{i}": {i}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        vec![
            "1".into(),
            r#""text""#.into(),
            "[]".into(),
            "{}".into(),
            "[1, 2, 3, 4, 5, 6, 7, 8, 9]".into(),
            format!("{{{wide}}}"),
            format!("[{many}]"),
            r#"{"items": [{"price": 2, "name": "pen"}, {"price": 3, "name": "book"}], "n": "x"}"#
                .into(),
        ]
    }

    fn budget(limit: usize) -> Arc<MemoryBudget> {
        Arc::new(MemoryBudget::new(limit))
    }

    #[test]
    fn a_counted_conversion_counts_what_the_document_holds() {
        let read: Read =
            serde_json::from_str(r#"{"items": {"price": true}, "field3": true}"#).unwrap();
        for text in shapes() {
            let json: JsonValue = serde_json::from_str(&text).unwrap();
            let unlimited = budget(usize::MAX);
            for kind in 0..3 {
                let (document, plain) = match kind {
                    0 => (
                        Document::parse_within(&text, None, &unlimited).unwrap(),
                        Document::parse(&text).unwrap(),
                    ),
                    1 => (
                        Document::parse_within(&text, Some(&read), &unlimited).unwrap(),
                        Document::parse_cut(&text, &read).unwrap(),
                    ),
                    _ => (
                        Document::new_within(&json, &unlimited).unwrap(),
                        Document::new(&json),
                    ),
                };
                assert_eq!(document.to_json(), plain.to_json(), "{text}");
                let size = document.memory_size();
                assert_eq!(document.charged(), Some(size), "{text}");
                assert_eq!(unlimited.held(), size, "{text}");
                drop(document);
                assert_eq!(unlimited.held(), 0, "{text}");
            }
        }
    }

    #[test]
    fn a_conversion_refused_at_any_point_leaves_nothing_counted() {
        for text in shapes() {
            let json: JsonValue = serde_json::from_str(&text).unwrap();
            // Every limit below the size, sampled for the large ones.
            let limits = |size: usize| (0..size).step_by((size / 200).max(1));
            let size = Document::parse(&text).unwrap().memory_size();
            for limit in limits(size) {
                let limited = budget(limit);
                let refused = Document::parse_within(&text, None, &limited);
                assert!(
                    matches!(&refused, Err(ParseError::Limit(e))
                        if e.code() == "U1001" && e.token().as_deref() == Some("documents")),
                    "{text} at {limit}: {refused:?}"
                );
                assert_eq!(limited.held(), 0, "{text} at {limit}");
            }
            let exact = budget(size);
            let document = Document::parse_within(&text, None, &exact).unwrap();
            assert_eq!(exact.held(), size, "{text}");
            drop(document);
            // Its arrays have the room of their items, which a parse does not know.
            let size = Document::new(&json).memory_size();
            for limit in limits(size) {
                let limited = budget(limit);
                let refused = Document::new_within(&json, &limited);
                assert!(matches!(&refused, Err(e) if e.code() == "U1001"), "{text}");
                assert_eq!(limited.held(), 0, "{text} at {limit}");
            }
            let exact = budget(size);
            assert!(Document::new_within(&json, &exact).is_ok(), "{text}");
            assert_eq!(exact.held(), 0, "{text}");
        }
    }

    #[test]
    fn documents_share_a_budget_and_give_back_on_drop() {
        let text = r#"{"name": "a long enough name", "items": [1, 2, 3]}"#;
        let size = Document::parse(text).unwrap().memory_size();
        let shared = budget(2 * size);
        let first = Document::parse_within(text, None, &shared).unwrap();
        let second = Document::parse_within(text, None, &shared).unwrap();
        assert!(matches!(
            Document::parse_within(text, None, &shared),
            Err(ParseError::Limit(_))
        ));
        // A part shares the document's values and counts nothing.
        let part = first.pointer("/items").unwrap();
        assert_eq!(part.charged(), None);
        drop(first);
        assert_eq!(shared.held(), size);
        let third = Document::parse_within(text, None, &shared).unwrap();
        drop((second, third, part));
        assert_eq!(shared.held(), 0);
    }

    #[test]
    fn a_charge_counts_until_dropped_and_a_lower_limit_keeps_what_is_held() {
        let shared = budget(100);
        let charge = shared.charge(60).unwrap();
        assert_eq!(charge.bytes(), 60);
        assert_eq!(shared.charge(41).unwrap_err().code(), "U1001");
        shared.set_limit(10);
        assert_eq!(shared.held(), 60);
        assert!(shared.charge(1).is_err());
        drop(charge);
        assert_eq!(shared.held(), 0);
        assert!(shared.charge(10).is_ok());
    }

    #[test]
    fn a_count_past_usize_max_is_refused_and_gives_everything_back() {
        let shared = budget(usize::MAX);
        let mut counting = Counting::new(&shared);
        assert!(counting.count(10));
        assert!(shared.held() >= 10);
        assert!(!counting.count(usize::MAX));
        assert!(counting.refused());
        assert!(!counting.count(1), "refused from then on");
        assert_eq!(counting.again().err().unwrap().code(), "U1001");
        assert_eq!(shared.held(), 0);
    }

    /// `text` read with the `null` members dropped, whole or cut by `read`.
    fn dropped(text: &str, read: Option<&Read>) -> JsonValue {
        let options = DocumentOptions::new().drop_null_fields(true);
        let options = match read {
            Some(read) => options.cut(read),
            None => options,
        };
        let plain = Document::parse_with(text, &options).unwrap();
        let unlimited = budget(usize::MAX);
        let counted = Document::parse_with(text, &options.within(&unlimited)).unwrap();
        assert_eq!(plain.to_json(), counted.to_json(), "{text}");
        // A counted read gives a repeated key room that a plain one does not.
        assert_eq!(counted.charged(), Some(counted.memory_size()), "{text}");
        plain.to_json()
    }

    #[test]
    fn null_members_are_dropped_at_any_depth_and_null_items_stay() {
        let text = r#"{"a": null, "b": {"c": null, "d": [null, {"e": null, "f": 1}]}, "g": 2}"#;
        let json: JsonValue =
            serde_json::from_str(r#"{"b": {"d": [null, {"f": 1}]}, "g": 2}"#).unwrap();
        assert_eq!(dropped(text, None), json);
        assert_eq!(dropped(text, Some(&Read::Whole)), json);
        // A document that is `null`, and an object left with no member.
        assert_eq!(dropped("null", None), JsonValue::Null);
        assert_eq!(
            dropped("[null, null]", None),
            serde_json::json!([null, null])
        );
        assert_eq!(dropped(r#"{"a": null}"#, None), serde_json::json!({}));
        assert_eq!(
            dropped(r#"{"a": {"b": null}}"#, None),
            serde_json::json!({"a": {}})
        );
        // Without the option they stay, with the options' defaults too.
        let kept = Document::parse_with(r#"{"a": null}"#, &DocumentOptions::new()).unwrap();
        assert_eq!(kept.to_json(), serde_json::json!({"a": null}));
    }

    #[test]
    fn null_members_are_dropped_from_a_cut_document() {
        let read: Read = serde_json::from_str(r#"{"a": {"b": true}, "s": true}"#).unwrap();
        let text = r#"{"a": [{"b": null, "x": 1}, {"b": {"c": null, "d": 1}}, null],
            "s": null, "t": null, "u": {"deep": [null]}}"#;
        assert_eq!(
            dropped(text, Some(&read)),
            serde_json::json!({"a": [{}, {"b": {"d": 1}}, null]})
        );
        // A field read in part whose value is `null`.
        assert_eq!(
            dropped(r#"{"a": null, "s": 1}"#, Some(&read)),
            serde_json::json!({"s": 1})
        );
    }

    #[test]
    fn a_repeated_key_keeps_its_last_value_that_is_not_null() {
        let written = |json: JsonValue| serde_json::to_string(&json).unwrap();
        for (text, expected) in [
            (r#"{"a": 1, "a": null}"#, r#"{"a":1}"#),
            (r#"{"a": null, "a": 1}"#, r#"{"a":1}"#),
            (r#"{"a": 1, "b": 2, "a": null, "a": 3}"#, r#"{"a":3,"b":2}"#),
            // The member dropped leaves no position: the text without it starts at `b`.
            (r#"{"a": null, "b": 2, "a": 1}"#, r#"{"b":2,"a":1}"#),
            (r#"{"a": null, "a": null}"#, "{}"),
        ] {
            assert_eq!(written(dropped(text, None)), expected, "{text}");
            let read: Read = serde_json::from_str(r#"{"a": true, "b": true}"#).unwrap();
            assert_eq!(written(dropped(text, Some(&read))), expected, "{text}");
        }
        assert_eq!(
            Document::parse(r#"{"a": 1, "a": null}"#).unwrap().to_json(),
            serde_json::json!({"a": null})
        );
    }

    #[test]
    fn a_key_written_with_an_escape_is_dropped_and_kept_as_any_other() {
        let read: Read = serde_json::from_str(r#"{"a": true, "k\n": true}"#).unwrap();
        // The first key is `a`, written as an escape.
        let text = concat!(
            "{\"\\u0061\": 1, ",
            r#""k\n": null, "x\ty": null, "a": 2, "k\n": "v", "\/": null}"#
        );
        let expected = serde_json::json!({"a": 2, "k\n": "v"});
        assert_eq!(dropped(text, None), expected);
        assert_eq!(dropped(text, Some(&read)), expected);
        let dropped_first = "{\"a\": 1, \"\\u0061\": null}";
        assert_eq!(dropped(dropped_first, None), serde_json::json!({"a": 1}));
        assert_eq!(
            dropped(dropped_first, Some(&read)),
            serde_json::json!({"a": 1})
        );
    }

    #[test]
    fn a_member_dropped_holds_and_counts_nothing() {
        let nulls = (0..2000)
            .map(|i| format!(r#""only null {i}": null"#))
            .collect::<Vec<_>>()
            .join(",");
        let text = format!(r#"{{{nulls}, "a": "kept"}}"#);
        let options = DocumentOptions::new().drop_null_fields(true);
        let size = Document::parse(r#"{"a": "kept"}"#).unwrap().memory_size();
        assert_eq!(
            Document::parse_with(&text, &options).unwrap().memory_size(),
            size
        );
        // A budget of what is kept is enough, and a refusal leaves nothing counted.
        let exact = budget(size);
        let document = Document::parse_with(&text, &options.within(&exact)).unwrap();
        assert_eq!(document.charged(), Some(size));
        drop(document);
        let short = budget(size - 1);
        let refused = Document::parse_with(&text, &options.within(&short));
        assert!(matches!(&refused, Err(ParseError::Limit(e)) if e.code() == "U1001"));
        assert_eq!(short.held(), 0);
    }

    #[test]
    fn dropped_members_are_still_checked_as_json_and_nest_as_deep_as_others() {
        let options = DocumentOptions::new().drop_null_fields(true);
        for text in [
            r#"{"a": nul}"#,
            r#"{"a": null,}"#,
            r#"{"a": null"#,
            r#"{a: null}"#,
        ] {
            assert!(
                matches!(
                    Document::parse_with(text, &options),
                    Err(ParseError::Json(_))
                ),
                "{text}"
            );
        }
        let nested =
            |levels: usize| format!("{}null{}", r#"{"a":"#.repeat(levels), "}".repeat(levels));
        let deepest = Document::parse_with(&nested(MAX_NESTING), &options).unwrap();
        assert!(deepest.memory_size() > 0);
        assert!(Document::parse_with(&nested(MAX_NESTING + 1), &options).is_err());
    }

    #[test]
    fn text_that_is_not_json_is_a_json_error_and_counts_nothing() {
        let shared = budget(usize::MAX);
        for text in [r#"{"a": [1, 2"#, r#"["a", "b"] x"#, "nul"] {
            assert!(matches!(
                Document::parse_within(text, None, &shared),
                Err(ParseError::Json(_))
            ));
            assert_eq!(shared.held(), 0);
        }
    }
}
