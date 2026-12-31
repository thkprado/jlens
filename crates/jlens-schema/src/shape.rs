//! The structural metadata model and its inference from sample documents.

use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::sync::LazyLock;

use indexmap::IndexMap;
use jlens_core::clone_json;
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::counted::looked;
use crate::kept::{self, Kept};

/// Maximum number of distinct values tracked as enumeration candidates.
const MAX_ENUM: usize = 10;
/// Maximum number of examples kept per shape.
const MAX_EXAMPLES: usize = 3;

/// Puts `types`, the few of one value, in the order of [`JsonType`]. Not by `sort`, whose code for
/// one more kind of items makes the WebAssembly package 1 KiB larger, compressed.
pub(crate) fn in_order(types: &mut [JsonType]) {
    for end in 1..types.len() {
        let mut at = end;
        while at > 0 && types[at] < types[at - 1] {
            types.swap(at, at - 1);
            at -= 1;
        }
    }
}

/// JSON types, as in JSON Schema (`integer` is a number without a fractional part).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JsonType {
    /// `null`
    Null,
    /// `true` / `false`
    Boolean,
    /// A number without a fractional part.
    Integer,
    /// Any number.
    Number,
    /// A string.
    String,
    /// An array.
    Array,
    /// An object.
    Object,
}

impl JsonType {
    /// The JSON Schema name of the type.
    pub fn name(self) -> &'static str {
        match self {
            JsonType::Null => "null",
            JsonType::Boolean => "boolean",
            JsonType::Integer => "integer",
            JsonType::Number => "number",
            JsonType::String => "string",
            JsonType::Array => "array",
            JsonType::Object => "object",
        }
    }

    /// Reads the types a result is expected to have, as `jlens.json`'s `result` and the
    /// bindings declare them: one type's name (`"boolean"`), or a non-empty array of them. The
    /// error says what the value should have been, to follow the name of what held it.
    ///
    /// ```
    /// use jlens_schema::JsonType;
    /// use serde_json::json;
    ///
    /// assert_eq!(JsonType::one_or_more(&json!("boolean")), Ok(vec![JsonType::Boolean]));
    /// assert!(JsonType::one_or_more(&json!([])).is_err());
    /// ```
    pub fn one_or_more(value: &JsonValue) -> Result<Vec<JsonType>, String> {
        let name = |value: &JsonValue| value.as_str().and_then(JsonType::from_name);
        let types = match value {
            JsonValue::Array(items) => items.iter().map(name).collect(),
            value => name(value).map(|t| vec![t]),
        };
        match types {
            Some(types) if !types.is_empty() => Ok(types),
            _ => Err("must be a JSON type's name or a non-empty array of them".to_owned()),
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "null" => JsonType::Null,
            "boolean" => JsonType::Boolean,
            "integer" => JsonType::Integer,
            "number" => JsonType::Number,
            "string" => JsonType::String,
            "array" => JsonType::Array,
            "object" => JsonType::Object,
            _ => return None,
        })
    }
}

/// The structure of the values found at one place in the documents.
///
/// The values it keeps as written ([`Shape::enumeration`], [`Shape::examples`] and
/// [`Shape::extensions`]) nest at most 64 levels when they come from a JSON Schema, an
/// [`Override`] or a shape deserialized, which are refused past them. One set in code should
/// too: a shape copies, compares, serializes and drops its values as `serde_json` does, by
/// recursion.
///
/// Its `Debug` shows its JSON, without what the inference and the load keep in it for themselves.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    /// The types seen. `Integer` is dropped as soon as a non-integral number is seen.
    pub types: Vec<JsonType>,
    /// Fields of the objects, in first-seen order.
    #[serde(
        skip_serializing_if = "IndexMap::is_empty",
        default,
        serialize_with = "grown"
    )]
    pub fields: IndexMap<String, Field>,
    /// The shape of array items.
    #[serde(
        skip_serializing_if = "Option::is_none",
        default,
        serialize_with = "grown"
    )]
    pub items: Option<Box<Shape>>,
    /// The shapes of the first items of an array, each by its position: a tuple, as a JSON
    /// Schema's `prefixItems` declares it (or `items` as an array until draft-07). A literal
    /// index inside it, `point[1]`, has the shape of its position; `items` is the shape of
    /// every item, these included. Where any item may follow them it has no type, and what they
    /// tell is what some of the items are ([`Shape::some_values`]), or it is `None`.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        default,
        serialize_with = "grown"
    )]
    pub prefix_items: Vec<Shape>,
    /// Smallest number seen.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub minimum: Option<f64>,
    /// Largest number seen.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub maximum: Option<f64>,
    /// The fewest items an array has (`minItems`). An array with at least one is never empty,
    /// so a path over it gives a value. Inference gives 1 to an array no sample had empty.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub min_items: Option<u64>,
    /// `min_items` was inferred from samples, not declared by a JSON Schema: a guess, which
    /// the typing takes as it takes an inferred `required`, written so that it can be
    /// reviewed.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub min_items_inferred: bool,
    /// The most items an array has (`maxItems`), or the length of a tuple closed by `false` for
    /// the items after it ([`Shape::prefix_items`]): no item follows it. Never inferred.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub max_items: Option<u64>,
    /// A string format shared by every string seen: `date-time`, `date`, `time`, `email`,
    /// `uuid` or `uri`.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub format: Option<String>,
    /// The allowed values, when known (from an override, a JSON Schema, or inferred from a small
    /// set of repeated values).
    #[serde(
        rename = "enum",
        skip_serializing_if = "Option::is_none",
        default,
        deserialize_with = "kept::optional_values"
    )]
    pub enumeration: Option<Vec<JsonValue>>,
    /// The enumeration was inferred from samples, not declared by a JSON Schema or an override:
    /// a guess, so a value outside it is not warned about.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub enumeration_inferred: bool,
    /// An open domain: the values come from a list only the application can fetch, which this
    /// identifier names. Completion asks the application for them (see
    /// [`crate::ValueRequest`]), and a value outside the enumeration is not warned about.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub domain: Option<String>,
    /// A few example values.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        default,
        deserialize_with = "kept::values"
    )]
    pub examples: Vec<JsonValue>,
    /// What the value means.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub description: Option<String>,
    /// A short display name.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub label: Option<String>,
    /// Hidden values are not suggested by completion.
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub hidden: bool,
    /// The definitions of the schema ([`Schema::definitions`]) the value may also have the
    /// shape of, by name: what a recursive `$ref` of a JSON Schema becomes, as its shape
    /// cannot be copied here. The value has the shape of any of them, and this one too when it
    /// has types of its own; [`Schema::members`] gives them. A name the schema does not
    /// define leaves the shape unknown: it is what a `$ref` that the load could not follow
    /// becomes ([`crate::SchemaLoader`]), named by the URI it resolves to, or `#/…` where the
    /// load does not know it.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub references: Vec<String>,
    /// The fields an object may have besides those of `fields`, as a JSON Schema's
    /// `patternProperties` and `additionalProperties` declare them. `None` is an object with
    /// the fields of `fields` alone, whose other fields are warned about (`W0201`), or, when
    /// `fields` is empty, an object whose fields are not known at all: any field may be there.
    #[serde(
        skip_serializing_if = "Option::is_none",
        default,
        serialize_with = "grown"
    )]
    pub other_fields: Option<Box<OtherFields>>,
    /// What some of the values are, where nothing tells what they all are ([`Shape::types`] is
    /// empty): the shapes that a branch of a JSON Schema's `anyOf` or `oneOf`, a `then`, an `else`
    /// or a schema of `dependentSchemas` gives, beside others that say nothing of the value, and for
    /// the items of an array, those of the positions of a tuple that any item may follow. One of
    /// the values may have the shape of any of these, of several or of none. Completion, hover and
    /// [`Schema::fields`] offer what these shapes have, and say that it is of some of the values
    /// only; no diagnostic, no result type and no [`crate::Uses`] takes it for what the value is.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        default,
        serialize_with = "grown"
    )]
    pub some_values: Vec<Shape>,
    /// The keywords of a JSON Schema whose names begin with `x-` and that jlens does not read
    /// (all but the `x-jlens-*` of [`Schema::to_json_schema`]), as written: an application's
    /// own, such as a stable key for a field. Kept and written back; nothing else reads them.
    #[serde(
        skip_serializing_if = "IndexMap::is_empty",
        default,
        deserialize_with = "kept::keywords"
    )]
    pub extensions: IndexMap<String, JsonValue>,

    // Inference state.
    #[serde(skip)]
    pub(crate) count: u64,
    #[serde(skip)]
    pub(crate) objects: u64,
    #[serde(skip)]
    pub(crate) strings: u64,
    /// Whether an array or an object was seen since the presence of the fields was last told
    /// ([`Shape::tell_presence`]).
    #[serde(skip)]
    pub(crate) seen: bool,
    /// Scalar values seen other than `null`, which an inferred enumeration is read from.
    #[serde(skip)]
    pub(crate) scalars: u64,
    /// Distinct scalar values seen, `None` once there are too many.
    #[serde(skip)]
    pub(crate) distinct: Option<Vec<JsonValue>>,
    /// The common string format so far: `None` before any string, `Some(None)` when they differ.
    #[serde(skip)]
    pub(crate) common_format: Option<Option<&'static str>>,

    // State of the load of a JSON Schema, which reads what several schemas say of one value: what
    // the shape of one tells the merge with the next (`jsonschema.rs`). Nothing else reads it, and
    // shapes that differ in it alone are equal.
    /// No `type` gives the types: `properties` or `items` tell of them, for want of one.
    #[serde(skip)]
    pub(crate) implied: bool,
    /// Of implied types: the value has the shape of a definition besides
    /// ([`Shape::references`]), whose types are all that it may have.
    #[serde(skip)]
    pub(crate) bounded: bool,
    /// Of a field, or of items: some of the values are those of schemas that say nothing of it.
    #[serde(skip)]
    pub(crate) partial: bool,
    /// Of a field, or of items: some of the values have the shape of definitions instead, which may
    /// say something of it.
    #[serde(skip)]
    pub(crate) elsewhere: bool,
    /// What a schema says of the value was left out: nothing is known of it, whatever another says.
    #[serde(skip)]
    pub(crate) lost: bool,
    /// Of a field: the objects do not have it, as `properties` gives it `false`.
    #[serde(skip)]
    pub(crate) absent: bool,
    /// What schemas that hold for some of the values only say of them, where no other tells what
    /// the values are, or what their items are.
    #[serde(skip)]
    pub(crate) conditions: Option<Box<Conditions>>,
}

/// The shapes of [`Shape::conditions`].
#[derive(Debug, Clone, Default)]
pub(crate) struct Conditions {
    pub(crate) said: Vec<Shape>,
    /// Of a shape that is said of some of the values only: how many of these, the first, are said
    /// of the same values. The rest are said of the others too.
    pub(crate) own: usize,
}

/// The compiler's drop would drop the shapes inside by recursion, a few frames per level: a
/// chain of shapes as deep as a value nests overflows a small stack, and the WebAssembly
/// package's (0.39 #20). The shapes inside, where those that they hold have shapes of their own,
/// are moved to a list and dropped from it, after their own are moved there too; the others, most
/// of them, drop where they are, with what they hold.
impl Drop for Shape {
    fn drop(&mut self) {
        if !self.holds_shapes() {
            return;
        }
        let mut pending = Vec::new();
        self.take_shapes(&mut pending);
        while let Some(mut shape) = pending.pop() {
            shape.take_shapes(&mut pending);
        }
    }
}

impl Shape {
    /// A shape that refers to the definition `name` alone.
    pub(crate) fn referring(name: String) -> Shape {
        let mut shape = Shape::default();
        shape.references = vec![name];
        shape
    }

    /// The shape of a value of which nothing is known, whatever else is said of it.
    pub(crate) fn lost() -> Shape {
        let mut shape = Shape::default();
        shape.lost = true;
        shape
    }

    /// Whether the shape holds other shapes: fields, items, positions, other fields, those of some
    /// of the values or conditions.
    pub(crate) fn holds_shapes(&self) -> bool {
        !self.fields.is_empty()
            || self.items.is_some()
            || !self.prefix_items.is_empty()
            || self.other_fields.is_some()
            || !self.some_values.is_empty()
            || self.conditions.is_some()
    }

    /// The shapes inside: of the fields, the items, the positions, the other fields and some of
    /// the values. Those of the conditions, which a load alone has, are not among them.
    pub(crate) fn inside(&self) -> impl Iterator<Item = &Shape> {
        let fields = self.fields.values().map(|field| &field.shape);
        fields.chain(self.inside_values()).chain(&self.some_values)
    }

    /// [`Shape::inside`], without those of the fields and of some of the values.
    pub(crate) fn inside_values(&self) -> impl Iterator<Item = &Shape> {
        let other = self.other_fields.as_deref();
        let patterns = other.into_iter().flat_map(|other| &other.patterns);
        (self.items.as_deref().into_iter())
            .chain(&self.prefix_items)
            .chain(patterns.map(|(_, shape)| shape))
            .chain(other.and_then(|other| other.rest.as_deref()))
    }

    /// [`Shape::inside`], to change them, with those of some of the values apart: these are of
    /// the same value.
    pub(crate) fn inside_mut(&mut self) -> (impl Iterator<Item = &mut Shape>, &mut [Shape]) {
        let (patterns, rest) = match self.other_fields.as_deref_mut() {
            Some(other) => (&mut other.patterns[..], other.rest.as_deref_mut()),
            None => (&mut [][..], None),
        };
        let inside = (self.fields.values_mut().map(|field| &mut field.shape))
            .chain(self.items.as_deref_mut())
            .chain(&mut self.prefix_items)
            .chain(patterns.iter_mut().map(|(_, shape)| shape))
            .chain(rest);
        (inside, &mut self.some_values)
    }

    /// Moves the shapes inside to `pending`, where one that they hold has shapes of its own; the
    /// others drop here, one level more. The fields of many branches hold what some of the values
    /// have: moved, thousands of them took 5 MB, and as much again each time that the list grew.
    fn take_shapes(&mut self, pending: &mut Vec<Shape>) {
        let mut keep = |shape: Shape| {
            let conditions = shape.conditions.iter().flat_map(|c| &c.said);
            if shape.inside().chain(conditions).any(Shape::holds_shapes) {
                pending.push(shape);
            }
        };
        for (_, field) in std::mem::take(&mut self.fields) {
            keep(field.shape);
        }
        if let Some(items) = self.items.take() {
            keep(*items);
        }
        for shape in std::mem::take(&mut self.prefix_items) {
            keep(shape);
        }
        if let Some(other) = self.other_fields.take() {
            let OtherFields { patterns, rest } = *other;
            for (_, shape) in patterns {
                keep(shape);
            }
            if let Some(rest) = rest {
                keep(*rest);
            }
        }
        for shape in std::mem::take(&mut self.some_values) {
            keep(shape);
        }
        if let Some(conditions) = self.conditions.take() {
            for shape in conditions.said {
                keep(shape);
            }
        }
    }
}

/// A derived clone would copy the shapes inside (fields, items, other fields) with no check
/// of the stack: a schema the reader allows, cloned by `either_of`, overflowed a 256 KiB
/// debug thread on Linux. Each shape is copied through [`jlens_core::stack::grow`]; listing
/// the fields keeps a new one from being left out.
///
/// On WebAssembly, whose stack does not grow, a walk over shapes that finds it short leaves unknown
/// what is below, and the package's call then fails (`stack::Entry::ran_short`, 0.41 #13).
impl Clone for Shape {
    fn clone(&self) -> Self {
        if jlens_core::stack::exhausted() {
            return Shape::default();
        }
        jlens_core::stack::grow(|| Shape {
            types: self.types.clone(),
            fields: field_copies(&self.fields),
            items: self.items.clone(),
            prefix_items: self.prefix_items.clone(),
            minimum: self.minimum,
            maximum: self.maximum,
            min_items: self.min_items,
            min_items_inferred: self.min_items_inferred,
            max_items: self.max_items,
            format: self.format.clone(),
            enumeration: self.enumeration.as_deref().map(kept::value_copies),
            enumeration_inferred: self.enumeration_inferred,
            domain: self.domain.clone(),
            examples: kept::value_copies(&self.examples),
            description: self.description.clone(),
            label: self.label.clone(),
            hidden: self.hidden,
            references: self.references.clone(),
            other_fields: self.other_fields.clone(),
            some_values: self.some_values.clone(),
            extensions: kept::keyword_copies(&self.extensions),
            count: self.count,
            objects: self.objects,
            strings: self.strings,
            seen: self.seen,
            scalars: self.scalars,
            distinct: self.distinct.clone(),
            common_format: self.common_format,
            implied: self.implied,
            bounded: self.bounded,
            partial: self.partial,
            elsewhere: self.elsewhere,
            lost: self.lost,
            absent: self.absent,
            conditions: self.conditions.clone(),
        })
    }
}

/// A copy of `fields` with room for them alone: the map's own clone takes as much as its table
/// of hashes has places for, three fields for one.
fn field_copies(fields: &IndexMap<String, Field>) -> IndexMap<String, Field> {
    let mut copies = IndexMap::with_capacity(fields.len());
    copies.clone_from(fields);
    copies
}

/// A derived comparison or serialization would follow the shapes inside with no check of the
/// stack, as a derived clone would: a chain of 1,000 shapes, which overrides can make, overflowed
/// a thread of 128 KiB (0.40 #9). Each shape is compared, and the fields that hold shapes are
/// serialized (`grown`), through [`jlens_core::stack::grow`].
impl PartialEq for Shape {
    fn eq(&self, other: &Self) -> bool {
        self.is_alike(other)
            && (self.some_values.is_empty() && other.some_values.is_empty()
                || !jlens_core::stack::exhausted()
                    && jlens_core::stack::grow(|| self.some_values == other.some_values))
    }
}

impl Shape {
    /// Whether the two are equal but for what they say of some of the values
    /// ([`Shape::some_values`]).
    pub(crate) fn is_alike(&self, other: &Self) -> bool {
        let Shape {
            types,
            fields,
            items,
            prefix_items,
            minimum,
            maximum,
            min_items,
            min_items_inferred,
            max_items,
            format,
            enumeration,
            enumeration_inferred,
            domain,
            examples,
            description,
            label,
            hidden,
            references,
            other_fields,
            some_values: _,
            extensions,
            count,
            objects,
            strings,
            seen: _,
            scalars,
            distinct,
            common_format,
            implied: _,
            bounded: _,
            partial: _,
            elsewhere: _,
            lost: _,
            absent: _,
            conditions: _,
        } = self;
        if jlens_core::stack::exhausted() {
            return false;
        }
        jlens_core::stack::grow(|| {
            *types == other.types
                && *fields == other.fields
                && *items == other.items
                && *prefix_items == other.prefix_items
                && *minimum == other.minimum
                && *maximum == other.maximum
                && *min_items == other.min_items
                && *min_items_inferred == other.min_items_inferred
                && *max_items == other.max_items
                && *format == other.format
                && *enumeration == other.enumeration
                && *enumeration_inferred == other.enumeration_inferred
                && *domain == other.domain
                && *examples == other.examples
                && *description == other.description
                && *label == other.label
                && *hidden == other.hidden
                && *references == other.references
                && *other_fields == other.other_fields
                && *extensions == other.extensions
                && *count == other.count
                && *objects == other.objects
                && *strings == other.strings
                && *scalars == other.scalars
                && *distinct == other.distinct
                && *common_format == other.common_format
        })
    }
}

/// By its JSON, which is written through [`jlens_core::stack::grow`] (`grown`): a derived one would
/// go down the shapes inside by recursion, and write the indented form (`{:#?}`) through as many
/// adapters as there are levels around each text (0.41 #21).
impl fmt::Debug for Shape {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match f.alternate() {
            true => serde_json::to_string_pretty(self),
            false => serde_json::to_string(self),
        };
        // On WebAssembly, whose stack does not grow, one deeper than what is left holds.
        let text = text.as_deref().unwrap_or("…");
        f.debug_tuple("Shape")
            .field(&format_args!("{text}"))
            .finish_non_exhaustive()
    }
}

/// Serializes a field of a [`Shape`] that holds shapes, through [`jlens_core::stack::grow`].
fn grown<T: Serialize, S: serde::Serializer>(value: &T, serializer: S) -> Result<S::Ok, S::Error> {
    jlens_core::stack::grow(|| value.serialize(serializer))
}

/// A field of an object shape.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    /// The shape of the field's values.
    pub shape: Shape,
    /// Present in every object seen.
    pub required: bool,
    /// Fraction of the objects that have the field (1.0 when required).
    pub presence: f64,
}

/// The fields an object may have besides those it lists ([`Shape::other_fields`]). None of
/// them is required.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtherFields {
    /// The fields whose names match a pattern (`patternProperties`: an ECMAScript regular
    /// expression, which may match anywhere in the name), and the shape each has.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub patterns: Vec<(String, Shape)>,
    /// The shape of any other field (`additionalProperties`): a shape with no types when the
    /// schema says nothing of it; `None` when the object has no other field.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rest: Option<Box<Shape>>,
}

impl OtherFields {
    /// The shape of one of these fields, by whether its name matches each of the patterns, which
    /// `matches` tells of them by their indices: that of the one it matches, or [`Self::rest`]
    /// when it matches none. Nothing is known of a field whose name several match, as its value
    /// has the shapes of all, nor of one of which `matches` cannot tell.
    pub(crate) fn given(&self, mut matches: impl FnMut(usize) -> Option<bool>) -> Option<&Shape> {
        let mut found = None;
        for (at, (_, shape)) in self.patterns.iter().enumerate() {
            match matches(at) {
                Some(false) => {}
                Some(true) if found.is_none() => found = Some(shape),
                _ => return Some(&LOST),
            }
        }
        found.or(self.rest.as_deref())
    }
}

/// The shape of a value the schema says nothing of.
pub(crate) static UNKNOWN: LazyLock<Shape> = LazyLock::new(Shape::default);

/// The shape of a value of which the load could not tell what the schema says ([`Shape::lost`]).
pub(crate) static LOST: LazyLock<Shape> = LazyLock::new(Shape::lost);

/// Steps a pattern of `patternProperties` may take on a field name before it is taken to
/// match: four times [`regress::INTERRUPT_INTERVAL`], well under a millisecond.
const PATTERN_BUDGET: u32 = 4;

/// The same steps that compiling a pattern of `patternProperties` may take before it is taken to
/// match any name: some 50 ms, which a pattern of plain characters takes at about 400 KB, and one
/// of properties (`\p{L}`) at 50.
const COMPILE_BUDGET: u32 = 4096;

/// A pattern of `patternProperties`, compiled: `None` when it is not a regular expression, or ran
/// out of steps (or, on WebAssembly, of stack).
#[derive(Clone)]
pub(crate) struct Pattern(Option<Rc<regress::Regex>>);

impl Pattern {
    /// Compiles `pattern`, or takes it from those this thread compiled last.
    pub(crate) fn new(pattern: &str) -> Pattern {
        use jlens_core::stack::{regex_compile_headroom, with_headroom};
        // Compiling took most of a field's look-up, made at each keystroke. Emptied when full.
        const CAPACITY: usize = 256;
        thread_local! {
            static COMPILED: RefCell<HashMap<String, Pattern>> = RefCell::default();
        }
        COMPILED.with_borrow_mut(|compiled| {
            if let Some(re) = compiled.get(pattern) {
                return re.clone();
            }
            if compiled.len() >= CAPACITY {
                compiled.clear();
            }
            // `regress` recurses without a guard, past the headroom of `grow` (0.40 #26).
            const FLAGS: &str = "u";
            let headroom = regex_compile_headroom(pattern, FLAGS);
            let re = with_headroom(headroom, || {
                let mut budget = COMPILE_BUDGET;
                let compiled = regress::Regex::with_flags_interruptible(pattern, FLAGS, || {
                    budget = budget.saturating_sub(1);
                    budget == 0
                });
                compiled.ok()?.ok().map(Rc::new)
            });
            let Some(re) = re else {
                return Pattern(None);
            };
            compiled.insert(pattern.to_owned(), Pattern(re.clone()));
            Pattern(re)
        })
    }

    /// Whether the pattern matches `name`, `None` when that cannot be told, as it was not compiled
    /// or it runs out of steps (or, on WebAssembly, of stack); and the steps it took.
    pub(crate) fn matches(&self, name: &str) -> (Option<bool>, u64) {
        use jlens_core::stack::{regex_match_headroom, with_headroom};
        let Some(re) = &self.0 else {
            return (None, 0);
        };
        let mut budget = PATTERN_BUDGET;
        let mut find = || {
            re.find_from_counted(name, 0, || {
                budget = budget.saturating_sub(1);
                budget == 0
            })
        };
        let found = match regex_match_headroom(re.lookaround_depth()) {
            Some(headroom) => with_headroom(headroom, find),
            None => Some(find()),
        };
        found.map_or((None, 0), |(found, steps)| {
            (found.ok().map(|m| m.is_some()), steps)
        })
    }
}

/// Structural metadata about a family of JSON documents.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    /// The shape of the documents themselves.
    pub root: Shape,
    /// Number of sample documents the schema was inferred from: written to JSON Schema as
    /// `x-jlens-samples` and read back from it (0 for a schema imported without it). For
    /// information only: nothing depends on it.
    pub samples: u64,
    /// The shapes that others refer to by name ([`Shape::references`]): the targets of the
    /// recursive `$ref`s of a JSON Schema, and those copied too often to be copied in place.
    /// Empty for an inferred schema.
    #[serde(skip_serializing_if = "IndexMap::is_empty", default)]
    pub definitions: Definitions,
}

/// The definitions of a schema, by name ([`Schema::definitions`]).
pub type Definitions = IndexMap<String, Shape>;

/// The definitions of a shape that has no schema: none.
pub(crate) static NO_DEFINITIONS: LazyLock<Definitions> = LazyLock::new(Definitions::new);

/// A shape with the definitions its references are read in.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sh<'s> {
    pub shape: &'s Shape,
    pub defs: &'s Definitions,
}

impl std::ops::Deref for Sh<'_> {
    type Target = Shape;

    fn deref(&self) -> &Shape {
        self.shape
    }
}

/// Shapes as they are put together, each once: a few are looked for one by one, and many, as the
/// values of an object of a thousand fields are, or the definitions that a reference stands for,
/// in a set.
#[derive(Debug, Clone, Default)]
pub(crate) struct Gathered<'s> {
    pub shapes: Vec<Sh<'s>>,
    many: Option<Box<Many>>,
    /// The definitions that [`members`] and [`some_of`] read for these.
    members: Once,
    some: Once,
}

/// The shapes of a [`Gathered`], from the first looked for among [`Gathered::FEW`] of them. Made
/// then alone, and boxed: most values have a shape or two, and are moved from place to place.
#[derive(Debug, Clone)]
struct Many(HashSet<*const Shape>);

impl<'s> Gathered<'s> {
    const FEW: usize = 128;

    pub fn of(shapes: Vec<Sh<'s>>) -> Self {
        Gathered {
            shapes,
            ..Gathered::default()
        }
    }

    /// Whether `shape` is one of these.
    pub fn has(&mut self, shape: &Shape) -> bool {
        if self.shapes.len() < Self::FEW {
            looked(self.shapes.len());
            return self.shapes.iter().any(|s| std::ptr::eq(s.shape, shape));
        }
        looked(1);
        let many = self.many.get_or_insert_with(|| {
            looked(self.shapes.len());
            let shapes = self.shapes.iter().map(|s| std::ptr::from_ref(s.shape));
            Box::new(Many(shapes.collect()))
        });
        many.0.contains(&std::ptr::from_ref(shape))
    }

    pub fn add(&mut self, shape: Sh<'s>) {
        if !self.has(shape.shape) {
            if let Some(many) = &mut self.many {
                many.0.insert(shape.shape);
            }
            self.shapes.push(shape);
        }
    }
}

/// What was told of the definitions that many shapes refer to, each read once however many do: one
/// may stand for all the others, as the definition of any node of a syntax tree does, to which the
/// fields of each node refer. Kept from the second shape on, as most values have one alone.
#[derive(Debug, Clone, Default)]
pub(crate) struct Once {
    asked: bool,
    kept: Option<Box<ReadOnce>>,
}

/// The definitions of a [`Once`]: past a few, those after them are looked for in a map.
#[derive(Debug, Clone, Default)]
struct ReadOnce {
    few: Vec<(*const Shape, Stands)>,
    many: HashMap<*const Shape, Stands>,
}

impl Once {
    const FEW: usize = 16;

    /// What `read` tells of `definition`, unless it was read before.
    pub fn read(&mut self, definition: &Shape, read: impl FnOnce() -> Stands) -> Stands {
        if !std::mem::replace(&mut self.asked, true) {
            return read();
        }
        let ReadOnce { few, many } = &mut **self.kept.get_or_insert_default();
        let definition = std::ptr::from_ref(definition);
        looked(few.len() + 1);
        let told = few.iter().find(|(d, _)| *d == definition).map(|(_, t)| *t);
        if let Some(told) = told.or_else(|| many.get(&definition).copied()) {
            return told;
        }
        let told = read();
        if few.len() < Self::FEW {
            few.push((definition, told));
        } else {
            many.insert(definition, told);
        }
        told
    }
}

/// What the shapes that one stands for leave untold ([`members`]).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Stands {
    /// It stands for a shape.
    pub found: bool,
    /// Something is unknown: a reference to a definition that does not exist, or references that
    /// lead to no shape.
    pub unknown: bool,
    /// One of them has no type: the value may be anything.
    pub untyped: bool,
}

impl Stands {
    /// What `shape` leaves untold, where the definitions it refers to leave this.
    pub fn through(self, shape: &Shape) -> Stands {
        let own = shape.references.is_empty() || !shape.types.is_empty();
        Stands {
            found: own || self.found,
            unknown: self.unknown || !(own || self.found),
            untyped: self.untyped || own && shape.types.is_empty(),
        }
    }

    /// Whether the value may be anything.
    pub fn is_open(self) -> bool {
        self.unknown || self.untyped
    }
}

/// The definition that `shape` refers to, where it refers to one alone: it stands for all that
/// this one stands for, and for itself where it has types of its own (`null`, for one that may be).
pub(crate) fn single<'s>(shape: &Shape, defs: &'s Definitions) -> Option<&'s Shape> {
    match shape.references.as_slice() {
        [name] => defs.get(name),
        _ => None,
    }
}

/// Adds to `out` the shapes `shape` stands for: itself, unless it only refers to definitions,
/// and those definitions, with the ones they refer to. Tells what they leave unknown.
pub(crate) fn members<'s>(
    shape: &'s Shape,
    defs: &'s Definitions,
    out: &mut Gathered<'s>,
) -> Stands {
    if shape.references.is_empty() || !shape.types.is_empty() {
        out.add(Sh { shape, defs });
    }
    let told = match single(shape, defs) {
        Some(definition) => {
            let mut once = std::mem::take(&mut out.members);
            let told = once.read(definition, || referred(shape, defs, out));
            out.members = once;
            told
        }
        None if shape.references.is_empty() => Stands::default(),
        None => referred(shape, defs, out),
    };
    told.through(shape)
}

/// Adds to `out` what the definitions that `shape` refers to stand for ([`members`]).
pub(crate) fn referred<'s>(
    shape: &'s Shape,
    defs: &'s Definitions,
    out: &mut Gathered<'s>,
) -> Stands {
    find_referred(shape, defs, &mut |found| {
        out.add(found);
        false
    })
}

/// Goes through what the definitions that `shape` refers to stand for, up to the first of which
/// `test` holds, and tells what those leave unknown.
fn find_referred<'s>(
    shape: &'s Shape,
    defs: &'s Definitions,
    test: &mut dyn FnMut(Sh<'s>) -> bool,
) -> Stands {
    let mut told = Stands::default();
    let mut find = |shape: &'s Shape, told: &mut Stands| {
        if !shape.references.is_empty() && shape.types.is_empty() {
            return false;
        }
        told.found = true;
        told.untyped |= shape.types.is_empty();
        test(Sh { shape, defs })
    };
    // Most refer to one definition, which refers to none.
    if let Some(shape) = single(shape, defs).filter(|d| d.references.is_empty()) {
        find(shape, &mut told);
        return told;
    }
    // Iterative, so that a long chain of definitions cannot overflow the stack. A name is looked up
    // when its turn comes: the first may be all that is asked for.
    let mut seen: HashSet<*const Shape> = HashSet::new();
    let mut pending = vec![shape.references.iter()];
    while let Some(names) = pending.last_mut() {
        let Some(name) = names.next() else {
            pending.pop();
            continue;
        };
        let Some(shape) = defs.get(name) else {
            told.unknown = true;
            continue;
        };
        if seen.insert(shape) {
            if find(shape, &mut told) {
                break;
            }
            pending.push(shape.references.iter());
        }
    }
    told
}

/// Adds to `out` what some of the values of `shape` are, where nothing tells what they all are
/// ([`Shape::some_values`]): the shapes that those there and in the definitions it refers to stand
/// for, each of which tells what its values are.
pub(crate) fn some_of<'s>(shape: &'s Shape, defs: &'s Definitions, out: &mut Gathered<'s>) {
    if shape.references.is_empty() && shape.some_values.is_empty() {
        return;
    }
    match single(shape, defs).filter(|_| shape.some_values.is_empty()) {
        Some(definition) => {
            let mut once = std::mem::take(&mut out.some);
            once.read(definition, || {
                some_below(shape, defs, out);
                Stands::default()
            });
            out.some = once;
        }
        None => some_below(shape, defs, out),
    }
}

/// Adds to `out` what [`some_of`] does, of a shape that refers to definitions or tells of some
/// values.
fn some_below<'s>(shape: &'s Shape, defs: &'s Definitions, out: &mut Gathered<'s>) {
    // Iterative, as a definition may say of some of its values that they are those of another. The
    // definitions of each come before what some of its values are, as in `Schema::stood_for`.
    let mut seen: HashSet<*const Shape> = HashSet::new();
    let mut starts = vec![(shape, false)];
    let mut at = 0;
    while let Some(&(start, some)) = starts.get(at) {
        at += 1;
        let mut pending = vec![start];
        while let Some(shape) = pending.pop() {
            if !seen.insert(shape) || out.has(shape) {
                continue;
            }
            if shape.types.is_empty() {
                starts.extend(shape.some_values.iter().map(|shape| (shape, true)));
            } else if some {
                out.add(Sh { shape, defs });
            }
            let definitions = shape.references.iter().rev();
            pending.extend(definitions.filter_map(|name| defs.get(name)));
        }
    }
}

/// Whether completion leaves out a value of `shape` ([`Shape::hidden`]): the shape hides it,
/// or every definition it refers to does, or all that is known of some of its values.
pub(crate) fn hidden(shape: &Shape, defs: &Definitions) -> bool {
    if shape.hidden {
        return true;
    }
    if shape.types.is_empty() && !shape.some_values.is_empty() {
        let mut some = Gathered::default();
        some_of(shape, defs, &mut some);
        return !some.shapes.is_empty() && some.shapes.iter().all(|s| s.hidden);
    }
    if shape.references.is_empty() {
        return false;
    }
    // Of a reference that may be `null` too (OpenAPI's `nullable`), the definitions. The shape
    // itself is not hidden.
    if !shape.types.is_empty() && shape.types != [JsonType::Null] {
        return false;
    }
    let (mut any, mut shown) = (false, false);
    find_referred(shape, defs, &mut |member| {
        if !std::ptr::eq(member.shape, shape) {
            (any, shown) = (true, !member.hidden);
        }
        shown
    });
    any && !shown
}

/// The first shape that `shape` stands for besides itself.
pub(crate) fn first_referred<'s>(shape: &'s Shape, defs: &'s Definitions) -> Option<&'s Shape> {
    let mut first = None;
    find_referred(shape, defs, &mut |found| {
        first = Some(found.shape).filter(|found| !std::ptr::eq(*found, shape));
        first.is_some()
    });
    first
}

/// The shapes `shape` stands for, and whether something is unknown (see [`members`]).
pub(crate) fn members_of<'s>(shape: &'s Shape, defs: &'s Definitions) -> (Vec<Sh<'s>>, bool) {
    let mut out = Gathered::default();
    let told = members(shape, defs, &mut out);
    (out.shapes, told.unknown)
}

/// The shapes `shape` stands for, then what some of its values are ([`some_of`]): all that
/// completion offers what is inside of.
pub(crate) fn offered<'s>(shape: &'s Shape, defs: &'s Definitions) -> Vec<Sh<'s>> {
    let (mut out, _) = members_of(shape, defs);
    let mut some = Gathered::default();
    some_of(shape, defs, &mut some);
    out.append(&mut some.shapes);
    out
}

/// Those of `shapes` whose types are to be read to tell the types of all in words: not one that
/// has none that another before it does not have, as of many objects each after the first. Where
/// they are read with what they refer to, `open` keeps each that refers to definitions, as those may
/// leave the types unknown.
pub(crate) fn telling<'s>(shapes: &[Sh<'s>], open: bool) -> Vec<Sh<'s>> {
    let mut told: Vec<JsonType> = Vec::new();
    let mut telling = Vec::new();
    for shape in shapes {
        let mut tells = open && !shape.references.is_empty();
        for t in &shape.types {
            // An array is told with its items.
            if *t == JsonType::Array && shape.shape.items.is_some() {
                tells = true;
            } else if !told.contains(t) {
                told.push(*t);
                tells = true;
            }
        }
        if tells {
            telling.push(*shape);
        }
    }
    telling
}

/// Types told in words, as [`Shape::type_summary`] tells those of a shape without references:
/// `string`, `array<object> | null`. Many are told by one of these, which keeps what it told of the
/// definitions that arrays have for items: each may be an array of any of them, and each level
/// would tell them all again.
#[derive(Default)]
pub(crate) struct Summaries<'s> {
    /// Arrays in words, by the definition of their items, the types that these have besides, and how
    /// deep in others they are.
    arrays: HashMap<(*const Shape, usize, usize), Word>,
    /// Of what each definition that refers to others stands for, those to read ([`telling`]), and
    /// what they leave unknown.
    referred: HashMap<*const Shape, (Vec<Sh<'s>>, Stands)>,
}

type Word = Cow<'static, str>;

/// The types of a value in words, each once: `null` last.
#[derive(Default)]
struct Words {
    types: Vec<Word>,
    null: bool,
    /// How long they are together.
    length: usize,
}

impl Words {
    /// How much longer than the types of the items of an array those of the value around it may be:
    /// an array that would take more is told as `array` alone. Each may be of any of many, each of
    /// which is one of any of them; the first at each level has room for its items.
    const ROOM: usize = 120;

    fn add(&mut self, word: Word) {
        looked(self.types.len());
        if !self.types.contains(&word) {
            self.length += word.len() + " | ".len();
            self.types.push(word);
        }
    }

    /// The types in a text; `None` where there are none.
    fn told(mut self) -> Option<String> {
        if self.null {
            self.types.push(Cow::Borrowed("null"));
        }
        (!self.types.is_empty()).then(|| self.types.join(" | "))
    }
}

/// An array of which the items are not told.
const ARRAY: Word = Cow::Borrowed("array");

impl<'s> Summaries<'s> {
    /// How many arrays inside one another are told with their items.
    const DEEPEST: usize = 8;

    /// The type of a value that has one of `shapes`: `unknown` when one of them says nothing of
    /// its type, or may be anything (a member of no type, a reference not resolved).
    pub fn of(&mut self, shapes: &[Sh<'s>]) -> String {
        let told = self.words(shapes, 0).told();
        told.unwrap_or_else(|| "unknown".to_owned())
    }

    /// The type of a value of which only what some of the values are is known: of those of `known`
    /// that tell it, then of `some`.
    pub fn of_some(&mut self, known: &[Sh<'s>], some: &[Sh<'s>]) -> String {
        let told = known.iter().filter(|s| !s.types.is_empty());
        let shapes: Vec<_> = told.chain(some).copied().collect();
        self.of(&shapes)
    }

    /// Adds to `out` those to read of what `shape` stands for ([`members`]), and tells what they
    /// leave unknown.
    fn members(&mut self, Sh { shape, defs }: Sh<'s>, out: &mut Gathered<'s>) -> Stands {
        let Some(definition) = single(shape, defs).filter(|d| !d.references.is_empty()) else {
            return members(shape, defs, out);
        };
        if !shape.types.is_empty() {
            out.add(Sh { shape, defs });
        }
        let (shapes, told) = self.referred.entry(definition).or_insert_with(|| {
            let mut all = Gathered::default();
            let told = referred(shape, defs, &mut all);
            (telling(&all.shapes, false), told)
        });
        let mut once = std::mem::take(&mut out.members);
        let told = once.read(definition, || {
            shapes.iter().for_each(|shape| out.add(*shape));
            *told
        });
        out.members = once;
        told.through(shape)
    }

    /// The types of what `shapes` stand for, `depth` arrays deep; none where they may be anything.
    fn words(&mut self, shapes: &[Sh<'s>], depth: usize) -> Words {
        let mut words = Words::default();
        let mut all = Gathered::default();
        for shape in shapes {
            if self.members(*shape, &mut all).is_open() {
                return words;
            }
        }
        let room = Words::ROOM * (Self::DEEPEST + 1 - depth);
        for member in all.shapes {
            for t in &member.types {
                match (t, member.shape.items.as_deref()) {
                    (JsonType::Null, _) => words.null = true,
                    (JsonType::Array, Some(items)) if depth < Self::DEEPEST => {
                        let defs = member.defs;
                        let word = self.array(Sh { shape: items, defs }, depth);
                        let fits = words.length + word.len() <= room;
                        words.add(if fits || words.types.contains(&word) {
                            word
                        } else {
                            ARRAY
                        });
                    }
                    (t, _) => words.add(Cow::Borrowed(t.name())),
                }
            }
        }
        words
    }

    /// An array of `items` in words: `array` alone where they may be anything.
    fn array(&mut self, items: Sh<'s>, depth: usize) -> Word {
        // Many arrays may have items of one definition, which is told once with each types besides.
        let array = items.types.contains(&JsonType::Array);
        let key = match single(items.shape, items.defs).filter(|_| !array) {
            Some(definition) => {
                let types = items
                    .types
                    .iter()
                    .fold(0, |all, t| 8 * all + 1 + *t as usize);
                (std::ptr::from_ref(definition), types, depth)
            }
            None => (std::ptr::from_ref(items.shape), 0, depth),
        };
        let kept = !items.references.is_empty();
        if kept && let Some(word) = self.arrays.get(&key) {
            return word.clone();
        }
        let word = match self.words(&[items], depth + 1).told() {
            Some(told) => Cow::Owned(format!("array<{told}>")),
            None => ARRAY,
        };
        if kept {
            self.arrays.insert(key, word.clone());
        }
        word
    }
}

/// A step of a path: a field, or the items of an array.
#[derive(Clone)]
enum Step {
    Field(String),
    Items,
    /// What some of the values are, by its place in [`Shape::some_values`]: it leads to no other
    /// value, and no path writes it.
    Some(usize),
}

impl Step {
    /// The shape this step leads to from `shape`, created where `shape` does not have it.
    fn or_created<'a>(&self, shape: &'a mut Shape) -> &'a mut Shape {
        // It is told what the values are, from now on.
        shape.some_values.clear();
        match self {
            Step::Some(_) => shape,
            Step::Field(name) => {
                shape.add_type(JsonType::Object);
                shape.fit_enumeration();
                let field = shape.fields.entry(name.clone()).or_insert_with(|| Field {
                    presence: 0.0,
                    ..Field::default()
                });
                &mut field.shape
            }
            Step::Items => {
                shape.add_type(JsonType::Array);
                shape.fit_enumeration();
                shape.items.get_or_insert_with(Default::default)
            }
        }
    }
}

/// Where a path leads: the definition it is in (`None` for the root), the steps from there,
/// none of which goes through a reference, and the steps the schema does not have.
#[derive(Clone, Default)]
struct Location {
    base: Option<String>,
    steps: Vec<Step>,
    rest: Vec<Step>,
}

/// One of the shapes that a place stands for ([`Schema::stood_for`]).
struct Standing<'a> {
    shape: &'a Shape,
    /// Where it is.
    location: Location,
    /// Whether it is the shape of some of the values only ([`Shape::some_values`]).
    some: bool,
}

impl Schema {
    /// An empty schema, to be filled with [`Schema::observe`].
    pub fn new() -> Self {
        Schema::default()
    }

    /// Infers a schema from sample documents.
    ///
    /// It describes 64 levels of fields and items, those that the load of a JSON Schema reads
    /// ([`crate::SchemaLoader::load`]), so that the schema written from it loads: what a value
    /// at the last one holds is left unknown.
    ///
    /// ```
    /// use jlens_schema::Schema;
    /// use serde_json::json;
    ///
    /// let schema = Schema::infer(&[
    ///     json!({"id": 1, "tags": ["a"], "owner": {"name": "Ann"}}),
    ///     json!({"id": 2, "tags": [], "owner": null}),
    /// ]);
    /// let id = &schema.root.fields["id"];
    /// assert!(id.required);
    /// assert_eq!(id.shape.type_summary(), "integer");
    /// assert_eq!(schema.root.fields["owner"].shape.type_summary(), "object | null");
    /// ```
    pub fn infer(samples: &[JsonValue]) -> Self {
        let mut schema = Schema::new();
        schema.observe_all(samples);
        schema
    }

    /// Adds one more sample document. For many, [`Schema::observe_all`] is faster.
    pub fn observe(&mut self, sample: &JsonValue) {
        self.observe_all([sample]);
    }

    /// Adds more sample documents. What tells of every field how many of the objects have it is
    /// counted once for them all, and [`Schema::observe`] counts it for each.
    pub fn observe_all<'a>(&mut self, samples: impl IntoIterator<Item = &'a JsonValue>) {
        for sample in samples {
            self.samples += 1;
            self.root.observe_within(sample, MAX_LEVELS);
        }
        self.root.tell_presence();
    }

    /// The shape at a path such as `items[].type` (`[]` steps into array items; an empty path or
    /// `$` is the root). A shape that refers to definitions ([`Shape::references`]) is read
    /// through them, as deep as the path goes: each step is taken from any of the shapes the
    /// one before stands for ([`Schema::members`]), and the answer is the first of those the
    /// last one stands for. Where nothing tells what the values at a step are, the path goes on
    /// through what some of them are ([`Shape::some_values`]): [`Schema::fields`] tells of each
    /// path whether it does. `*` is any field that an object does not list and may have
    /// ([`Shape::other_fields`]), as in the paths of [`crate::Uses`]. Those with a pattern or a
    /// position are not read here: `headers./^x-/` is taken for a field of that name, and
    /// `point[0]` leads nowhere.
    pub fn shape_at(&self, path: &str) -> Option<&Shape> {
        // The shape a step leads to, as the schema holds it, and the shapes it stands for:
        // the next step is taken from any of them.
        let mut raw = &self.root;
        let mut shapes = offered(raw, &self.definitions);
        for (name, arrays) in parse_path(path)? {
            let steps = name.as_deref().into_iter().map(Some);
            for step in steps.chain((0..arrays).map(|_| None)) {
                let (mut next, mut some) = (Gathered::default(), Gathered::default());
                let mut first = None;
                for shape in &shapes {
                    let child = match step {
                        Some(name) => shape.shape.field_shape(name),
                        None => shape.shape.items.as_deref(),
                    };
                    if let Some(child) = child {
                        first.get_or_insert(child);
                        members(child, &self.definitions, &mut next);
                        some_of(child, &self.definitions, &mut some);
                    }
                }
                raw = first?;
                shapes = next.shapes;
                shapes.append(&mut some.shapes);
            }
        }
        Some(shapes.first().map_or(raw, |m| m.shape))
    }

    /// The shapes `shape`, one of this schema, stands for: itself when it refers to no
    /// definition; otherwise the definitions it refers to, with those they refer to, and
    /// itself first when it has types of its own. Empty when its references lead nowhere.
    ///
    /// ```
    /// use jlens_schema::Schema;
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "properties": {
    ///         "name": {"type": "string"},
    ///         "children": {"type": "array", "items": {"$ref": "#"}}
    ///     }
    /// }))
    /// .unwrap();
    /// let item = schema.shape_at("children[].children[]").unwrap();
    /// assert!(item.fields.contains_key("name"));
    /// let raw = schema.shape_at("children").unwrap().items.as_deref().unwrap();
    /// assert_eq!(raw.references, ["#"]);
    /// assert!(std::ptr::eq(schema.members(raw)[0], item));
    /// ```
    pub fn members<'a>(&'a self, shape: &'a Shape) -> Vec<&'a Shape> {
        members_of(shape, &self.definitions)
            .0
            .into_iter()
            .map(|m| m.shape)
            .collect()
    }

    /// The shape of field `name` of what `shape` stands for.
    fn field<'a>(&'a self, shape: &'a Shape, name: &str) -> Option<&'a Shape> {
        let offered = offered(shape, &self.definitions);
        offered.iter().find_map(|m| m.shape.field_shape(name))
    }

    /// The shape of the items of what `shape` stands for.
    fn items<'a>(&'a self, shape: &'a Shape) -> Option<&'a Shape> {
        let offered = offered(shape, &self.definitions);
        offered.iter().find_map(|m| m.shape.items.as_deref())
    }

    /// Where `path` leads, as [`Schema::shape_at`] follows it: each step from any of the shapes
    /// the one before stands for, the first place the whole path reaches being the answer.
    /// Where no place has a step, the rest of the path is created from the first that may
    /// take it (an object, an array), or else the first definition, as `null` beside a
    /// reference does not, or else the first.
    fn locate(&self, path: &str) -> Option<Location> {
        let mut pending: Vec<Step> = Vec::new();
        for (name, arrays) in parse_path(path)? {
            pending.extend(name.map(Step::Field));
            pending.extend((0..arrays).map(|_| Step::Items));
        }
        // The places the path has led to, each once, in the order `shape_at` takes them.
        let mut places: Vec<(&Shape, Location)> = vec![(&self.root, Location::default())];
        for at in 0..pending.len() {
            let step = &pending[at];
            let (mut next, mut some): (Vec<(&Shape, Location)>, Vec<_>) = (Vec::new(), Vec::new());
            let mut seen: HashSet<*const Shape> = HashSet::new();
            for (shape, location) in &places {
                for member in self.stood_for(shape, location) {
                    let child = match step {
                        Step::Field(name) => member.shape.fields.get(name).map(|f| &f.shape),
                        Step::Items => member.shape.items.as_deref(),
                        Step::Some(_) => None,
                    };
                    let Some(child) = child else { continue };
                    if !seen.insert(child) {
                        continue;
                    }
                    let mut location = member.location;
                    location.steps.push(step.clone());
                    if member.some { &mut some } else { &mut next }.push((child, location));
                }
            }
            next.append(&mut some);
            if next.is_empty() {
                let mut location = self.chosen(&places, Some(step))?;
                location.rest = pending.split_off(at);
                return Some(location);
            }
            places = next;
        }
        self.chosen(&places, None)
    }

    /// Where `path` leads ([`Schema::locate`]), when it is no deeper than the levels a schema
    /// describes: deeper, the schema written would not load.
    fn place(&self, path: &str) -> Option<Location> {
        let location = self.locate(path)?;
        let steps = (location.steps.iter()).filter(|step| !matches!(step, Step::Some(_)));
        (steps.count() + location.rest.len() <= MAX_LEVELS).then_some(location)
    }

    /// The shapes `shape`, at `location`, stands for ([`Schema::members`]), or itself when its
    /// references lead nowhere, then those of some of its values ([`some_of`]): each at
    /// `location`, or in it, or in the definition that it is or is in.
    fn stood_for<'a>(&'a self, shape: &'a Shape, location: &Location) -> Vec<Standing<'a>> {
        let itself = |some| Standing {
            shape,
            location: location.clone(),
            some,
        };
        if shape.references.is_empty() && shape.some_values.is_empty() {
            return vec![itself(false)];
        }
        let mut out = Vec::new();
        let mut seen: HashSet<*const Shape> = HashSet::new();
        // The shape, then those of some of the values, in the order they are met.
        let mut starts = vec![itself(false)];
        let mut at = 0;
        while let Some(start) = starts.get_mut(at) {
            at += 1;
            let mut pending = vec![Standing {
                location: std::mem::take(&mut start.location),
                ..*start
            }];
            while let Some(standing) = pending.pop() {
                let Standing {
                    shape,
                    location,
                    some,
                } = &standing;
                if !seen.insert(*shape) {
                    continue;
                }
                if shape.types.is_empty() {
                    for (index, shape) in shape.some_values.iter().enumerate() {
                        let mut location = location.clone();
                        location.steps.push(Step::Some(index));
                        starts.push(Standing {
                            shape,
                            location,
                            some: true,
                        });
                    }
                }
                for name in shape.references.iter().rev() {
                    if let Some(definition) = self.definitions.get(name) {
                        pending.push(Standing {
                            shape: definition,
                            location: Location {
                                base: Some(name.clone()),
                                ..Location::default()
                            },
                            some: *some,
                        });
                    }
                }
                let told = !shape.types.is_empty();
                if told || (shape.references.is_empty() && !some) {
                    out.push(standing);
                }
            }
        }
        if out.is_empty() {
            out.push(itself(false));
        }
        out
    }

    /// Of the shapes `places` stand for, where the path stays when none has `step` (or the
    /// path ends): the first that may take it (an object, an array), or else the first
    /// definition, or else the first.
    fn chosen(&self, places: &[(&Shape, Location)], step: Option<&Step>) -> Option<Location> {
        let mut candidates: Vec<(&Shape, Standing)> = (places.iter())
            .flat_map(|(shape, location)| {
                let standing = self.stood_for(shape, location);
                standing.into_iter().map(move |member| (*shape, member))
            })
            .collect();
        let may = |member: &Shape| match step {
            Some(Step::Field(_)) => member.types.contains(&JsonType::Object),
            Some(Step::Items) => member.types.contains(&JsonType::Array),
            Some(Step::Some(_)) | None => false,
        };
        let known = |may: &dyn Fn(&(&Shape, Standing)) -> bool| {
            (candidates.iter()).position(|c| !c.1.some && may(c))
        };
        let at = known(&|(_, member)| may(member.shape))
            .or_else(|| (candidates.iter()).position(|(_, member)| may(member.shape)))
            .or_else(|| known(&|(shape, member)| !std::ptr::eq(member.shape, *shape)))
            .unwrap_or(0);
        (at < candidates.len()).then(|| candidates.swap_remove(at).1.location)
    }

    /// The shape at `location`, with what the schema does not have of it created.
    fn shape_mut(&mut self, location: &Location) -> Option<&mut Shape> {
        let mut shape = match &location.base {
            None => &mut self.root,
            Some(name) => self.definitions.get_mut(name)?,
        };
        for step in &location.steps {
            shape = match step {
                Step::Field(name) => &mut shape.fields.get_mut(name)?.shape,
                Step::Items => shape.items.as_deref_mut()?,
                Step::Some(index) => shape.some_values.get_mut(*index)?,
            };
        }
        for step in &location.rest {
            shape = step.or_created(shape);
        }
        Some(shape)
    }

    /// The shapes at `location` that a literal index reads: where the path steps into the
    /// items of a tuple, it also leads to each of its positions ([`Shape::prefix_items`]), and
    /// from there to what the position has of the rest of the path, with what
    /// [`Schema::shape_mut`] created of it created there too. A position that refers to a
    /// definition is left as it is: the definition is what the path changes, where it leads
    /// there.
    fn positions_mut(&mut self, location: &Location) -> Vec<&mut Shape> {
        let mut out = Vec::new();
        let start = match &location.base {
            None => &mut self.root,
            Some(name) => match self.definitions.get_mut(name) {
                Some(definition) => definition,
                None => return out,
            },
        };
        let existing = location.steps.iter().map(|step| (step, false));
        let created = location.rest.iter().map(|step| (step, true));
        let steps: Vec<(&Step, bool)> = existing.chain(created).collect();
        // Iterative, so that a long path cannot overflow the stack.
        let mut pending = vec![(start, 0, false)];
        while let Some((shape, at, position)) = pending.pop() {
            let Some(&(step, created)) = steps.get(at) else {
                if position {
                    out.push(shape);
                }
                continue;
            };
            if position && !shape.references.is_empty() {
                continue;
            }
            if position && created {
                pending.push((step.or_created(shape), at + 1, true));
                continue;
            }
            match step {
                Step::Field(name) => {
                    if let Some(field) = shape.fields.get_mut(name) {
                        pending.push((&mut field.shape, at + 1, position));
                    }
                }
                Step::Items => {
                    let Shape {
                        items,
                        prefix_items,
                        ..
                    } = shape;
                    if let Some(items) = items {
                        pending.push((items, at + 1, position));
                    }
                    for item in prefix_items {
                        pending.push((item, at + 1, true));
                    }
                }
                // Those that a position lists are not those of the items, nor in their order.
                Step::Some(_) if position && shape.some_values.is_empty() => {
                    pending.push((shape, at + 1, true));
                }
                Step::Some(_) if position => {
                    let some = shape.some_values.iter_mut();
                    pending.extend(some.map(|shape| (shape, at + 1, true)));
                }
                Step::Some(index) => {
                    if let Some(some) = shape.some_values.get_mut(*index) {
                        pending.push((some, at + 1, false));
                    }
                }
            }
        }
        out
    }

    /// Applies overrides: a map from paths (see [`Schema::shape_at`]) to settings. Unknown
    /// paths are created, so overrides can also declare fields the samples did not contain
    /// ([`Schema::missing_override_paths`] lists them first, to catch misspelt paths).
    /// Returns the paths that could not be applied, among them a path of more than 64 steps
    /// (fields and `[]` together), the levels a schema loads ([`Schema::infer`]); through a
    /// reference to a definition, the steps are those inside the definition. A path that goes through a reference to a definition changes
    /// the definition, and so every place that refers to it: of several, the one where
    /// [`Schema::shape_at`] finds the path, or, where none has it whole, the first that has the
    /// most of it.
    ///
    /// ```
    /// use jlens_schema::{Override, Schema};
    /// use serde_json::json;
    ///
    /// let mut schema = Schema::infer(&[json!({"items": [{"type": "a"}]})]);
    /// let overrides: std::collections::BTreeMap<String, Override> = serde_json::from_value(json!({
    ///     "items[].type": {"description": "Product category", "enum": ["a", "b", "c"]},
    ///     "items[].internalCode": {"x-jlens-hidden": true}
    /// })).unwrap();
    /// assert!(schema.apply_overrides(&overrides).is_empty());
    /// let ty = schema.shape_at("items[].type").unwrap();
    /// assert_eq!(ty.description.as_deref(), Some("Product category"));
    /// ```
    pub fn apply_overrides(&mut self, overrides: &BTreeMap<String, Override>) -> Vec<String> {
        let mut failed = Vec::new();
        for (path, o) in overrides {
            let Some(location) = self.place(path) else {
                failed.push(path.clone());
                continue;
            };
            match self.shape_mut(&location) {
                Some(shape) => o.apply(shape),
                None => {
                    failed.push(path.clone());
                    continue;
                }
            }
            // The items of a tuple are also read by position.
            for position in self.positions_mut(&location) {
                o.apply(position);
            }
        }
        failed
    }

    /// The override paths the schema does not contain yet, in path order: the ones
    /// [`Schema::apply_overrides`] would create. Call it before applying them. Declaring a field the
    /// samples lack is allowed, but it is also what a misspelt path does, so each comes with the
    /// existing path it most likely meant, if any. Paths that cannot be applied are left out
    /// (`apply_overrides` returns them).
    ///
    /// ```
    /// use jlens_schema::{Override, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::infer(&[json!({"customer": {"login": "ann"}, "items": [{"type": "a"}]})]);
    /// let overrides: std::collections::BTreeMap<String, Override> = serde_json::from_value(json!({
    ///     "custmer.login": {"x-jlens-domain": "customers"},
    ///     "items.type": {"enum": ["a", "b"]},
    ///     "customer.vip": {"description": "Declared on purpose"}
    /// })).unwrap();
    /// let missing = schema.missing_override_paths(&overrides);
    /// assert_eq!(missing.len(), 3);
    /// assert_eq!(missing[0].path, "custmer.login");
    /// assert_eq!(missing[0].suggestion.as_deref(), Some("customer.login"));
    /// assert_eq!(missing[1].path, "customer.vip");
    /// assert_eq!(missing[1].suggestion, None);
    /// assert_eq!(missing[2].suggestion.as_deref(), Some("items[].type"));
    /// ```
    pub fn missing_override_paths(
        &self,
        overrides: &BTreeMap<String, Override>,
    ) -> Vec<MissingPath> {
        overrides
            .keys()
            .filter(|path| self.place(path).is_some() && self.shape_at(path).is_none())
            .map(|path| MissingPath {
                path: path.clone(),
                suggestion: self.suggest_path(path),
            })
            .collect()
    }

    /// An existing path that `path` most likely meant: the first step that is not found is
    /// either a field of array items (`items.type` for `items[].type`) or a misspelt field name.
    fn suggest_path(&self, path: &str) -> Option<String> {
        let trimmed = path.trim();
        let trimmed = trimmed.strip_prefix('$').unwrap_or(trimmed);
        let trimmed = trimmed.strip_prefix('.').unwrap_or(trimmed);
        let segments = split_path(trimmed);
        let steps = parse_path(path)?;
        let mut shape = &self.root;
        for (i, (name, arrays)) in steps.iter().enumerate() {
            if let Some(name) = name {
                let Some(field) = self.field(shape, name) else {
                    let mut candidates = Vec::new();
                    // A field of the array items, reached without `[]`.
                    if self.items(shape).is_some() {
                        let mut fixed: Vec<String> =
                            segments.iter().map(|s| (*s).to_owned()).collect();
                        match i.checked_sub(1) {
                            Some(prev) => fixed[prev].push_str("[]"),
                            None => fixed.insert(0, "[]".to_owned()),
                        }
                        candidates.push(fixed.join("."));
                    }
                    // A misspelt field name.
                    let offered = offered(shape, &self.definitions);
                    let names: Vec<&str> = (offered.iter())
                        .flat_map(|m| m.shape.fields.keys())
                        .map(String::as_str)
                        .collect();
                    if let Some(near) = crate::service::closest(name, &mut names.iter().copied()) {
                        let quoted = segments[i].starts_with('`');
                        let near = if quoted {
                            format!("`{near}`")
                        } else {
                            near.to_owned()
                        };
                        let mut fixed: Vec<String> =
                            segments.iter().map(|s| (*s).to_owned()).collect();
                        fixed[i] = format!("{near}{}", "[]".repeat(*arrays));
                        candidates.push(fixed.join("."));
                    }
                    return candidates.into_iter().find(|c| self.shape_at(c).is_some());
                };
                shape = field;
            }
            for _ in 0..*arrays {
                shape = self.items(shape)?;
            }
        }
        None
    }
}

/// An override path the schema does not contain (see [`Schema::missing_override_paths`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingPath {
    /// The path, as the overrides wrote it.
    pub path: String,
    /// An existing path it most likely meant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
}

/// Settings applied to the shape at one path (see [`Schema::apply_overrides`]): a fragment of
/// JSON Schema, with the keywords of the schema [`Schema::to_json_schema`] writes, so that an
/// override and the schema written from it say the same.
///
/// Its keys are `title`, `description`, `type`, `enum`, `format`, `examples`, `x-jlens-hidden`
/// and `x-jlens-domain`, and an application's own `x-` keywords outside `x-jlens-`
/// ([`Override::extensions`]). Any other key is refused: the names of before 0.40 (`label`,
/// `hidden`, `domain`) with an error that names the keyword that replaced them, and the other
/// `x-jlens-` keywords, which are jlens's (the marks inference writes among them). A value of
/// `enum` or `examples`, or of a keyword of its own, that nests more than 64 levels is refused
/// too.
///
/// ```
/// use jlens_schema::Override;
/// use serde_json::json;
///
/// let o: Override = serde_json::from_value(json!({
///     "title": "Status", "x-jlens-hidden": true, "x-acme-id": 17
/// })).unwrap();
/// assert_eq!((o.title.as_deref(), o.hidden), (Some("Status"), Some(true)));
/// assert_eq!(o.extensions["x-acme-id"], 17);
/// let old = serde_json::from_value::<Override>(json!({"label": "Status"})).unwrap_err();
/// assert!(old.to_string().contains("`title`"));
/// ```
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Override {
    /// What the value means: `description`.
    pub description: Option<String>,
    /// A short display name: `title`, which the shape keeps as [`Shape::label`].
    pub title: Option<String>,
    /// Hide from completion: `x-jlens-hidden`.
    #[serde(rename = "x-jlens-hidden")]
    pub hidden: Option<bool>,
    /// The allowed values: `enum`.
    #[serde(rename = "enum")]
    pub enumeration: Option<Vec<JsonValue>>,
    /// An open domain, named by an identifier the application understands (see
    /// [`Shape::domain`]): `x-jlens-domain`.
    #[serde(rename = "x-jlens-domain")]
    pub domain: Option<String>,
    /// The string format: `format`.
    pub format: Option<String>,
    /// The types, replacing the inferred ones, with what the shape says of values of a type that
    /// is not one of them: the fields of an object, the items of an array, the range of a number,
    /// the values listed. As in JSON Schema, `type` is one type name or a list of them; it is
    /// written as one name when there is only one, as the export does.
    #[serde(rename = "type", serialize_with = "types_as_json_schema")]
    pub types: Option<Vec<JsonType>>,
    /// Example values: `examples`.
    pub examples: Option<Vec<JsonValue>>,
    /// An application's own keywords, whose names begin with `x-` but not with `x-jlens-`
    /// (`x-acme-id`), as written: each replaces the keyword of the same name in
    /// [`Shape::extensions`], which the schema written carries.
    #[serde(flatten)]
    pub extensions: IndexMap<String, JsonValue>,
}

/// The keys an override reads, for the error on any other.
const OVERRIDE_KEYS: &[&str] = &[
    "title",
    "description",
    "type",
    "enum",
    "format",
    "examples",
    "x-jlens-hidden",
    "x-jlens-domain",
];

impl<'de> Deserialize<'de> for Override {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(Members)
    }
}

/// Reads the members of an [`Override`], each as what its key gives: none is read as a JSON
/// value first, which nests as deep as it is given (a `title` of 990 levels overflowed a
/// thread of 512 KiB as it was refused, 0.40 #57).
struct Members;

impl<'de> serde::de::Visitor<'de> for Members {
    type Value = Override;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object of an override's keywords")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Override, A::Error> {
        use serde::de::Error;
        fn read<'de, T: Deserialize<'de>, A: serde::de::MapAccess<'de>>(
            key: &str,
            map: &mut A,
        ) -> Result<T, A::Error> {
            map.next_value()
                .map_err(|e| A::Error::custom(format_args!("`{key}`: {e}")))
        }
        let values = |kept: Option<Vec<Kept>>| -> Option<Vec<JsonValue>> {
            kept.map(|values| values.into_iter().map(|kept| kept.0).collect())
        };
        let mut o = Override::default();
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "title" => o.title = read(&key, &mut map)?,
                "description" => o.description = read(&key, &mut map)?,
                "enum" => o.enumeration = values(read(&key, &mut map)?),
                "format" => o.format = read(&key, &mut map)?,
                "examples" => o.examples = values(read(&key, &mut map)?),
                "x-jlens-hidden" => o.hidden = read(&key, &mut map)?,
                "x-jlens-domain" => o.domain = read(&key, &mut map)?,
                "type" => o.types = read::<Option<Types>, _>(&key, &mut map)?.map(|types| types.0),
                "label" | "hidden" | "domain" => {
                    let new = match key.as_str() {
                        "label" => "title",
                        "hidden" => "x-jlens-hidden",
                        _ => "x-jlens-domain",
                    };
                    return Err(A::Error::custom(format_args!(
                        "unknown key `{key}`: since 0.40 an override writes it `{new}`, \
                         as JSON Schema does"
                    )));
                }
                _ if key.starts_with("x-jlens-") => {
                    return Err(A::Error::custom(format_args!(
                        "unknown key `{key}`: an override takes no `x-jlens-` keyword but \
                         `x-jlens-hidden` and `x-jlens-domain`"
                    )));
                }
                _ if key.starts_with("x-") => {
                    let kept: Kept = read(&key, &mut map)?;
                    o.extensions.insert(key, kept.0);
                }
                _ => return Err(A::Error::unknown_field(&key, OVERRIDE_KEYS)),
            }
        }
        Ok(o)
    }
}

impl Override {
    /// Sets on `shape` what this override gives.
    fn apply(&self, shape: &mut Shape) {
        // First, as they drop what is of other types, and not what the override gives.
        if let Some(types) = &self.types {
            shape.types = kept_types(types);
            shape.keep_of_types();
            shape.some_values.clear();
        }
        if let Some(d) = &self.description {
            shape.description = Some(d.clone());
        }
        if let Some(t) = &self.title {
            shape.label = Some(t.clone());
        }
        for (keyword, value) in &self.extensions {
            shape.extensions.insert(keyword.clone(), clone_json(value));
        }
        if let Some(h) = self.hidden {
            shape.hidden = h;
        }
        if let Some(e) = &self.enumeration {
            shape.enumeration = Some(kept::value_copies(e));
            shape.enumeration_inferred = false;
        }
        if let Some(d) = &self.domain {
            shape.domain = Some(d.clone());
        }
        if let Some(f) = &self.format {
            shape.format = Some(f.clone());
        }
        if let Some(examples) = &self.examples {
            shape.examples = kept::value_copies(examples);
        }
    }
}

/// Whether `value` is of one of `types`, as JSON Schema tells: `1.0` is an integer.
fn is_one_of(value: &JsonValue, types: &[JsonType]) -> bool {
    let whole = |n: &serde_json::Number| n.as_f64().is_some_and(|n| n.fract() == 0.0);
    types.iter().any(|ty| match (value, ty) {
        (JsonValue::Null, JsonType::Null)
        | (JsonValue::Bool(_), JsonType::Boolean)
        | (JsonValue::Number(_), JsonType::Number)
        | (JsonValue::String(_), JsonType::String)
        | (JsonValue::Array(_), JsonType::Array)
        | (JsonValue::Object(_), JsonType::Object) => true,
        (JsonValue::Number(n), JsonType::Integer) => whole(n),
        _ => false,
    })
}

/// The doubles that hold `n` between them: `n` twice, but for an integer that no double is
/// (some past 2^53 are not), which a range that ends at the nearest would leave out.
fn around(n: &serde_json::Number) -> (f64, f64) {
    let near = n.as_f64().unwrap_or(0.0);
    let exact = (n.as_i64().map(i128::from)).or(n.as_u64().map(i128::from));
    match exact.map(|exact| (near as i128).cmp(&exact)) {
        Some(Ordering::Greater) => (near.next_down(), near),
        Some(Ordering::Less) => (near, near.next_up()),
        _ => (near, near),
    }
}

/// `types` as a shape keeps them ([`Shape::add_type`]): each once, in order, an integer
/// within a number.
fn kept_types(types: &[JsonType]) -> Vec<JsonType> {
    let mut shape = Shape::default();
    for &ty in types {
        shape.add_type(ty);
    }
    std::mem::take(&mut shape.types)
}

/// `type` as JSON Schema writes it, `"integer"` or `["string", "null"]`, kept as a shape keeps
/// it ([`kept_types`]). An empty list is refused, as in JSON Schema.
struct Types(Vec<JsonType>);

impl<'de> Deserialize<'de> for Types {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OneOrMore;
        impl<'de> serde::de::Visitor<'de> for OneOrMore {
            type Value = Vec<JsonType>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a type name or a non-empty list of type names")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                JsonType::deserialize(serde::de::value::StrDeserializer::new(v)).map(|t| vec![t])
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut types = Vec::new();
                while let Some(t) = seq.next_element::<JsonType>()? {
                    types.push(t);
                }
                if types.is_empty() {
                    return Err(serde::de::Error::invalid_length(0, &self));
                }
                Ok(kept_types(&types))
            }
        }
        deserializer.deserialize_any(OneOrMore).map(Types)
    }
}

/// Writes `type` as [`Schema::to_json_schema`] does: one name alone, several as a list.
fn types_as_json_schema<S>(types: &Option<Vec<JsonType>>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match types.as_deref() {
        Some([one]) => one.serialize(serializer),
        _ => types.serialize(serializer),
    }
}

/// The most steps a path takes, its fields and its `[]` together: as many as a value nests
/// (1,000 levels).
pub(crate) const MAX_PATH_STEPS: usize = 1_000;

/// The levels of fields and items, one inside another, that a schema describes: those of a
/// document or a definition that a load reads, which inference and the overrides keep to, for
/// what they write to load (0.40 #62).
pub(crate) const MAX_LEVELS: usize = 64;

/// Parses `a.b[].c` into `[(Some("a"), 0), (Some("b"), 1), (Some("c"), 0)]`; `None` for a
/// backquote that does not open or close a name, or a dot with no name before it
/// (`..a`, `a..b`, `a.`).
pub(crate) fn parse_path(path: &str) -> Option<Vec<(Option<String>, usize)>> {
    let path = path.trim();
    let path = path.strip_prefix('$').unwrap_or(path);
    let path = path.strip_prefix('.').unwrap_or(path);
    if path.is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut steps = 0;
    for segment in split_path(path) {
        let mut name = segment;
        let mut arrays = 0;
        while let Some(rest) = name.strip_suffix("[]") {
            name = rest;
            arrays += 1;
        }
        // A name between backquotes is taken as written, the empty one included.
        let quoted = name.len() >= 2 && name.starts_with('`') && name.ends_with('`');
        let name = if quoted {
            &name[1..name.len() - 1]
        } else {
            name
        };
        if name.contains('`') || (!quoted && name.is_empty() && arrays == 0) {
            return None;
        }
        steps += usize::from(quoted || !name.is_empty()) + arrays;
        if steps > MAX_PATH_STEPS {
            return None;
        }
        out.push((
            (quoted || !name.is_empty()).then(|| name.to_owned()),
            arrays,
        ));
    }
    Some(out)
}

/// The segments of a path: split at each `.` that is not between backquotes, so that a name
/// holding one is written `` `a.b` ``.
fn split_path(path: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    for (i, b) in path.bytes().enumerate() {
        match b {
            b'`' => quoted = !quoted,
            b'.' if !quoted => {
                out.push(&path[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&path[start..]);
    out
}

impl Shape {
    /// Records one value, down to 64 levels of fields and items inside it ([`Schema::infer`]).
    pub fn observe(&mut self, value: &JsonValue) {
        self.observe_within(value, MAX_LEVELS);
        self.tell_presence();
    }

    /// Tells of the fields of the objects seen since the last time how many of the objects have
    /// each, here and in the shapes inside: once for all these objects, as an array may hold
    /// thousands, each of which would change what is told of thousands of fields.
    fn tell_presence(&mut self) {
        let mut pending = vec![self];
        while let Some(shape) = pending.pop() {
            if !std::mem::take(&mut shape.seen) {
                continue;
            }
            looked(shape.fields.len());
            for field in shape.fields.values_mut() {
                // Of a schema that was loaded, no object may have been seen.
                if shape.objects > 0 {
                    field.required = field.shape.count == shape.objects;
                    field.presence = field.shape.count as f64 / shape.objects as f64;
                }
                pending.push(&mut field.shape);
            }
            pending.extend(shape.items.as_deref_mut());
        }
    }

    /// Records one value, with `levels` levels of what it holds: with none left, an object is
    /// one whose fields are not known, and an array one whose items are not. What it changes of
    /// the presence of the fields is left to [`Shape::tell_presence`].
    fn observe_within(&mut self, value: &JsonValue, levels: usize) {
        if jlens_core::stack::exhausted() {
            return;
        }
        self.count += 1;
        self.seen |= matches!(value, JsonValue::Array(_) | JsonValue::Object(_));
        let ty = match value {
            JsonValue::Null => JsonType::Null,
            JsonValue::Bool(_) => JsonType::Boolean,
            JsonValue::Number(n) => {
                let (least, most) = around(n);
                self.minimum = Some(self.minimum.map_or(least, |m| m.min(least)));
                self.maximum = Some(self.maximum.map_or(most, |m| m.max(most)));
                // Respect how the number was written: `1500.0` is a number, `1500` an integer.
                if n.is_i64() || n.is_u64() {
                    JsonType::Integer
                } else {
                    JsonType::Number
                }
            }
            JsonValue::String(s) => {
                self.strings += 1;
                let format = detect_format(s);
                self.common_format = Some(match self.common_format {
                    None => format,
                    Some(prev) if prev == format => prev,
                    Some(_) => None,
                });
                self.format = self.common_format.flatten().map(str::to_owned);
                JsonType::String
            }
            JsonValue::Array(items) => {
                // 1 while no array seen was empty; one empty array drops it for good.
                let first = !self.types.contains(&JsonType::Array);
                if first || self.min_items.is_some() {
                    self.min_items = (!items.is_empty()).then_some(1);
                    self.min_items_inferred = self.min_items.is_some();
                }
                if let Some(inside) = levels.checked_sub(1) {
                    let item_shape = self.items.get_or_insert_with(Default::default);
                    for item in items {
                        jlens_core::stack::grow(|| item_shape.observe_within(item, inside));
                    }
                }
                JsonType::Array
            }
            JsonValue::Object(map) => {
                self.objects += 1;
                if let Some(inside) = levels.checked_sub(1) {
                    for (k, v) in map {
                        let shape = &mut self.fields.entry(k.clone()).or_default().shape;
                        jlens_core::stack::grow(|| shape.observe_within(v, inside));
                    }
                }
                JsonType::Object
            }
        };
        self.add_type(ty);
        if matches!(
            ty,
            JsonType::String | JsonType::Integer | JsonType::Number | JsonType::Boolean
        ) {
            // The first scalar starts the list, unless an object or an array came before it;
            // `null`s neither start it nor count as repeated values.
            self.scalars += 1;
            let containers =
                (self.types.iter()).any(|t| matches!(t, JsonType::Object | JsonType::Array));
            if self.scalars == 1 && !containers {
                self.distinct = Some(Vec::new());
            }
            if let Some(distinct) = &mut self.distinct {
                if !distinct.contains(value) {
                    distinct.push(value.clone());
                }
                if distinct.len() > MAX_ENUM {
                    self.distinct = None;
                }
            }
            if self.examples.len() < MAX_EXAMPLES && !self.examples.contains(value) {
                self.examples.push(value.clone());
            }
        } else if !matches!(ty, JsonType::Null) {
            self.distinct = None;
        }
        // Repeated values from a small set look like an enumeration.
        self.enumeration = self
            .distinct
            .as_ref()
            .filter(|d| d.len() >= 2 && (d.len() as u64) < self.scalars)
            .cloned();
        self.enumeration_inferred = self.enumeration.is_some();
        self.fit_enumeration();
    }

    /// Fits an enumeration inferred from samples to the types: the values listed are of one of
    /// them, `null` too where that is one, which a list without it would refuse, and there is
    /// no list where fewer than two values besides `null` are left, or where the value may be an
    /// object or an array, which are not listed.
    fn fit_enumeration(&mut self) {
        let types = &self.types;
        let Some(values) = (self.enumeration.as_mut()).filter(|_| self.enumeration_inferred) else {
            return;
        };
        values.retain(|value| !value.is_null() && is_one_of(value, types));
        if values.len() < 2 || types.contains(&JsonType::Object) || types.contains(&JsonType::Array)
        {
            self.enumeration = None;
            self.enumeration_inferred = false;
        } else if types.contains(&JsonType::Null) {
            values.push(JsonValue::Null);
        }
    }

    /// Drops what the shape says of values of a type that is not one of its own, which an
    /// override replaced: the fields of an object, the items of an array, the range of a number,
    /// the format of a string, and of the values listed and the examples those of that type.
    fn keep_of_types(&mut self) {
        let types = std::mem::take(&mut self.types);
        let has = |some: &[JsonType]| some.iter().any(|ty| types.contains(ty));
        if !has(&[JsonType::Object]) {
            self.fields.clear();
            self.other_fields = None;
        }
        if !has(&[JsonType::Array]) {
            self.items = None;
            self.prefix_items.clear();
            (self.min_items, self.max_items) = (None, None);
            self.min_items_inferred = false;
        }
        if !has(&[JsonType::Integer, JsonType::Number]) {
            (self.minimum, self.maximum) = (None, None);
        }
        if !has(&[JsonType::String]) {
            self.format = None;
        }
        self.examples.retain(|value| is_one_of(value, &types));
        if let Some(values) = &mut self.enumeration {
            values.retain(|value| is_one_of(value, &types));
            if values.is_empty() {
                self.enumeration = None;
                self.enumeration_inferred = false;
            }
        }
        self.types = types;
        self.fit_enumeration();
    }

    fn add_type(&mut self, ty: JsonType) {
        let ty = if ty == JsonType::Integer && self.types.contains(&JsonType::Number) {
            JsonType::Number
        } else {
            ty
        };
        if ty == JsonType::Number {
            self.types.retain(|t| *t != JsonType::Integer);
        }
        if !self.types.contains(&ty) {
            self.types.push(ty);
            in_order(&mut self.types);
        }
    }

    /// Whether objects with fields were seen here.
    pub fn is_object(&self) -> bool {
        self.types.contains(&JsonType::Object)
    }

    /// The shape of field `name` when [`Shape::fields`] does not list it but the object may
    /// still have it ([`Shape::other_fields`]); a shape with no types when its shape is not
    /// known. `None` when the object has no such field.
    ///
    /// The shape of a pattern the name matches, or else of the other fields. A name that
    /// several patterns match, or one whose match cannot be told (a pattern that is not a
    /// regular expression, or that takes too long), has a shape that is not known.
    ///
    /// ```
    /// use jlens_schema::{JsonType, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "properties": {"id": {"type": "string"}},
    ///     "patternProperties": {"^x-": {"type": "string"}},
    ///     "additionalProperties": {"type": "number"}
    /// }))
    /// .unwrap();
    /// assert_eq!(schema.root.other_field("x-tag").unwrap().types, [JsonType::String]);
    /// assert_eq!(schema.root.other_field("total").unwrap().types, [JsonType::Number]);
    /// assert!(schema.root.other_field("id").is_none());
    /// ```
    pub fn other_field(&self, name: &str) -> Option<&Shape> {
        if !self.is_object() || self.fields.contains_key(name) {
            return None;
        }
        let Some(other) = &self.other_fields else {
            return self.fields.is_empty().then(|| &*UNKNOWN);
        };
        other.given(|at| Pattern::new(&other.patterns[at].0).matches(name).0)
    }

    /// Whether the shape says nothing of its values, not even a description, to the merge with
    /// another shape either.
    pub(crate) fn says_nothing(&self) -> bool {
        std::ptr::eq(self, &*UNKNOWN)
            || (!self.lost && self.conditions.is_none() && *self == *UNKNOWN)
    }

    /// The shape of the items ([`Shape::items`]), `None` too where all that is known of them is
    /// what some of them are ([`Shape::some_values`]).
    pub(crate) fn known_items(&self) -> Option<&Shape> {
        let nothing = |items: &Shape| !items.some_values.is_empty() && items.is_alike(&UNKNOWN);
        self.items.as_deref().filter(|items| !nothing(items))
    }

    /// The shape of field `name`: listed in [`Shape::fields`], or one of its
    /// [`Shape::other_field`]s.
    pub(crate) fn field_shape(&self, name: &str) -> Option<&Shape> {
        match self.fields.get(name) {
            Some(field) => Some(&field.shape),
            None => self.other_field(name),
        }
    }

    /// The shapes the fields of an object that [`Shape::fields`] does not list may have: of
    /// its patterns, and of the other fields, which have no types when they are not known.
    pub(crate) fn other_shapes(&self) -> Vec<&Shape> {
        if !self.is_object() {
            return Vec::new();
        }
        match &self.other_fields {
            None if self.fields.is_empty() => vec![&UNKNOWN],
            None => Vec::new(),
            Some(other) => other
                .patterns
                .iter()
                .map(|(_, shape)| shape)
                .chain(other.rest.as_deref())
                .collect(),
        }
    }

    /// A short type description: `string`, `array<object>`, `integer | null`, ...
    pub fn type_summary(&self) -> String {
        jlens_core::stack::grow(|| self.type_summary_inner())
    }

    fn type_summary_inner(&self) -> String {
        if self.types.is_empty() {
            return "unknown".into();
        }
        let parts: Vec<String> = self
            .types
            .iter()
            .filter(|t| **t != JsonType::Null)
            .chain(self.types.iter().filter(|t| **t == JsonType::Null))
            .map(|t| match t {
                JsonType::Array => match &self.items {
                    Some(items) if !items.types.is_empty() => {
                        format!("array<{}>", items.type_summary())
                    }
                    _ => "array".into(),
                },
                other => other.name().into(),
            })
            .collect();
        parts.join(" | ")
    }
}

/// Recognizes common string formats.
fn detect_format(s: &str) -> Option<&'static str> {
    let b = s.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    let is_date = b.len() >= 10
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10);
    let is_time_at =
        |i: usize| b.len() >= i + 5 && digits(i..i + 2) && b[i + 2] == b':' && digits(i + 3..i + 5);
    if is_date && b.len() == 10 {
        return Some("date");
    }
    if is_date && b.len() > 10 && matches!(b[10], b'T' | b't' | b' ') && is_time_at(11) {
        return Some("date-time");
    }
    if is_time_at(0) && (b.len() == 5 || (b.len() >= 8 && b[5] == b':' && digits(6..8))) {
        return Some("time");
    }
    let hex = |r: std::ops::Range<usize>| {
        b.get(r)
            .is_some_and(|d| d.iter().all(u8::is_ascii_hexdigit))
    };
    if b.len() == 36
        && hex(0..8)
        && b[8] == b'-'
        && hex(9..13)
        && b[13] == b'-'
        && hex(14..18)
        && b[18] == b'-'
        && hex(19..23)
        && b[23] == b'-'
        && hex(24..36)
    {
        return Some("uuid");
    }
    if let Some((user, domain)) = s.split_once('@')
        && !user.is_empty()
        && !user.contains(char::is_whitespace)
        && domain.contains('.')
        && !domain.contains(['@', ' '])
        && !domain.starts_with('.')
        && !domain.ends_with('.')
    {
        return Some("email");
    }
    if let Some((scheme, rest)) = s.split_once("://")
        && !scheme.is_empty()
        && scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
        && !rest.is_empty()
        && !rest.contains(char::is_whitespace)
    {
        return Some("uri");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A pattern that takes too many steps, to match or to compile (0.40 #64), cannot be told to
    /// match a name or not.
    #[test]
    fn patterns_stop_at_their_budget() {
        let matches = |pattern: &str, name: &str| Pattern::new(pattern).matches(name).0;
        assert_eq!(matches("^x-", "x-a"), Some(true));
        assert_eq!(matches("^x-", "a"), Some(false));
        assert_eq!(matches("(", "a"), None);
        assert_eq!(matches("^(a+)+$", &format!("{}!", "a".repeat(40))), None);
        let properties = |n: usize| format!("^{}", r"\p{C}".repeat(n));
        assert_eq!(matches(&properties(1_000), "a"), Some(false));
        assert_eq!(matches(&properties(50_000), "a"), None);
        // Kept as such, so that it is not compiled again.
        assert_eq!(matches(&properties(50_000), "a"), None);
    }

    #[test]
    fn infers_types_presence_and_items() {
        let schema = Schema::infer(&[
            json!({"id": 1, "price": 2.5, "items": [{"type": "a"}, {"type": "a", "extra": true}]}),
            json!({"id": 2, "price": 3, "items": []}),
        ]);
        let root = &schema.root;
        assert_eq!(root.fields["price"].shape.type_summary(), "number");
        assert_eq!(root.fields["items"].shape.type_summary(), "array<object>");
        let item = schema.shape_at("items[]").unwrap();
        assert!(item.fields["type"].required);
        assert!(!item.fields["extra"].required);
        assert_eq!(item.fields["extra"].presence, 0.5);
        assert_eq!(item.fields["type"].shape.enumeration, None);
        assert_eq!(schema.shape_at("id").unwrap().minimum, Some(1.0));
    }

    #[test]
    fn detects_formats_and_enumerations() {
        let schema = Schema::infer(&[
            json!({"at": "2024-01-02T10:00:00Z", "day": "2024-01-02", "mail": "a@b.co", "kind": "x"}),
            json!({"at": "2024-01-03T11:30:00+01:00", "day": "2024-01-03", "mail": "c@d.org", "kind": "y"}),
            json!({"at": "2024-01-04T12:00:00Z", "day": "2024-01-04", "mail": "e@f.io", "kind": "x"}),
        ]);
        let field = |n: &str| &schema.root.fields[n].shape;
        assert_eq!(field("at").format.as_deref(), Some("date-time"));
        assert_eq!(field("day").format.as_deref(), Some("date"));
        assert_eq!(field("mail").format.as_deref(), Some("email"));
        assert_eq!(
            field("kind").enumeration,
            Some(vec![json!("x"), json!("y")])
        );
        assert!(field("kind").enumeration_inferred);
        assert_eq!(field("mail").enumeration, None);
        assert!(!field("mail").enumeration_inferred);
    }

    /// A list of the values seen left out the `null` beside them, and a range the integer it ended
    /// at where no double is that integer: a validator refused the samples (0.41 #16).
    #[test]
    fn what_is_inferred_takes_null_and_every_integer() {
        let infer = |samples: &[JsonValue]| Schema::infer(samples).root;
        let shape = infer(&[json!(null), json!("a"), json!("b"), json!("a")]);
        assert_eq!(
            shape.enumeration,
            Some(vec![json!("a"), json!("b"), json!(null)])
        );
        assert!(shape.enumeration_inferred);
        // The doubles next to 2^53 are two apart, and those next to 2^64 are 2,048 and 4,096.
        let (near, last) = ((1_i64 << 53) + 1, u64::MAX);
        let shape = infer(&[json!(near), json!(last)]);
        let range = (shape.minimum.unwrap(), shape.maximum.unwrap());
        assert_eq!(range, (2_f64.powi(53), 2_f64.powi(64)));
        let shape = infer(&[json!(-near)]);
        let range = (shape.minimum.unwrap(), shape.maximum.unwrap());
        assert_eq!(range, (-2_f64.powi(53) - 2.0, -2_f64.powi(53)));
        let shape = infer(&[json!(1), json!(2.5)]);
        assert_eq!((shape.minimum, shape.maximum), (Some(1.0), Some(2.5)));
    }

    /// An override of the types left beside them what the samples said of others: the fields of
    /// an object where a string is, which the schema read back had, and lists of values of which
    /// none was of the type (0.41 #16).
    #[test]
    fn an_override_of_the_types_leaves_nothing_of_others() {
        let written = |values: JsonValue, overrides: JsonValue| {
            let samples = values.as_array().unwrap().iter();
            let samples: Vec<JsonValue> = samples.map(|value| json!({ "a": value })).collect();
            let mut schema = Schema::infer(&samples);
            let overrides = serde_json::from_value(overrides).unwrap();
            assert!(schema.apply_overrides(&overrides).is_empty());
            schema.to_json_schema()["properties"]["a"].clone()
        };
        for (values, overrides, expected) in [
            (
                json!([{"x": 1}]),
                json!({"a": {"type": "string"}}),
                json!({"type": "string"}),
            ),
            (
                json!([[1, 2]]),
                json!({"a": {"type": "object"}}),
                json!({"type": "object"}),
            ),
            (
                json!([1, 2, 1]),
                json!({"a": {"type": "string"}}),
                json!({"type": "string"}),
            ),
            (
                json!(["2024-01-02", "2024-01-03"]),
                json!({"a": {"type": ["integer", "array"]}}),
                json!({"type": ["integer", "array"]}),
            ),
            // The values seen that are of the types stay, with `null` where it is one of them.
            (
                json!(["x", "y", "x", null]),
                json!({"a": {"type": "string"}}),
                json!({
                    "type": "string", "enum": ["x", "y"], "x-jlens-enum-inferred": true,
                    "examples": ["x", "y"]
                }),
            ),
            (
                json!(["x", "y", "x"]),
                json!({"a": {"type": ["string", "null"]}}),
                json!({
                    "type": ["null", "string"], "enum": ["x", "y", null],
                    "x-jlens-enum-inferred": true, "examples": ["x", "y"]
                }),
            ),
            (
                json!([1, 2.5, 3, 1]),
                json!({"a": {"type": "integer"}}),
                json!({
                    "type": "integer", "enum": [1, 3], "x-jlens-enum-inferred": true,
                    "minimum": 1, "maximum": 3, "examples": [1, 3]
                }),
            ),
            (
                json!([1, "x", 1]),
                json!({"a": {"type": "string"}}),
                json!({"type": "string", "examples": ["x"]}),
            ),
            // What the override gives is as it gives it.
            (
                json!([1, 2, 1]),
                json!({"a": {"type": "string", "enum": ["1", null], "examples": [2]}}),
                json!({"type": "string", "enum": ["1", null], "examples": [2]}),
            ),
            // A path below declares an object, which a list of the strings seen would refuse.
            (
                json!(["x", "y", "x"]),
                json!({"a.b": {"type": "string"}}),
                json!({
                    "type": ["string", "object"], "examples": ["x", "y"],
                    "properties": {"b": {"type": "string"}}
                }),
            ),
        ] {
            assert_eq!(written(values, overrides.clone()), expected, "{overrides}");
        }
    }

    #[test]
    fn paths() {
        assert_eq!(
            parse_path("$.items[].`a b`").unwrap(),
            vec![(Some("items".into()), 1), (Some("a b".into()), 0)]
        );
        assert_eq!(parse_path("").unwrap(), vec![]);
        // A dot between backquotes is part of the name, and `` is the empty name.
        assert_eq!(
            parse_path("`a.b`[].``.c").unwrap(),
            vec![
                (Some("a.b".into()), 1),
                (Some(String::new()), 0),
                (Some("c".into()), 0)
            ]
        );
        assert_eq!(parse_path("[].a").unwrap()[0], (None, 1));
    }
}
