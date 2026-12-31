//! What an expression uses of its schema.
//!
//! [`LanguageService::uses`] joins the fields an expression reads
//! ([`jlens_core::reads`], an upper bound) with what the schema says of each: an application
//! that stores the answer beside an expression can tell, when a new version of the schema
//! arrives, whether anything the expression uses changed.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use indexmap::{IndexMap, IndexSet};
use jlens_core::reads::{Read, Reads};
use jlens_core::{Bindings, Expression, HostFunction, clone_json};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::counted::looked;
use crate::kept;
use crate::service::{LanguageService, field_insert};
use crate::shape::{
    Definitions, Gathered, JsonType, Schema, Sh, Shape, Summaries, UNKNOWN, in_order, members,
    members_of, some_of,
};
use crate::values::distinct;

/// The path of a value itself: the input, or a variable.
const ROOT: &str = "$";

/// What an expression uses of the schema of its input and of each variable, given by
/// [`LanguageService::uses`].
///
/// Each value read is a map from paths to what the schema says there ([`Use`]). In a path, `$` is
/// the value itself, `items[].type` the field `type` of the items of `items`, and a name that is
/// not a plain one is written between backquotes. Every value on the way to a field read has its
/// own path, and so do the items of an array.
///
/// What the schema describes without a name has a path too: `prices.*` for the fields that
/// `prices` does not list and may have ([`Shape::other_fields`]), `headers./^x-/` for those whose
/// name a pattern matches, both under a value read whole, and `point[0]` for the item at a position
/// of a tuple ([`Shape::prefix_items`]), beside `point[]`, its items at any.
/// [`Schema::shape_at`](crate::Schema::shape_at) reads the paths that have no pattern and no
/// position.
///
/// Its JSON form is `{"input": {path: Use}, "bindings": {name: {path: Use}}, "everyBinding":
/// true}`, without `input` when the expression does not read it and without `everyBinding`
/// when it is false, as that of [`Reads`]. Paths and names are written in order, so that two
/// equal answers have the same text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Uses {
    /// What the expression uses of its input; `None` when it does not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<BTreeMap<String, Use>>,
    /// What it uses of each variable it reads, by name (without the `$`). The host functions
    /// declared to the service are left out, and so are the names that the expression binds
    /// itself wherever it reads them ([`Reads::locals`]), unless a variable is declared with
    /// that name.
    #[serde(default)]
    pub bindings: BTreeMap<String, BTreeMap<String, Use>>,
    /// Whether the expression may read any variable whole, as `$eval` can
    /// ([`Reads::every_binding`]): every variable declared with a schema is then in `bindings`,
    /// whole.
    #[serde(default, skip_serializing_if = "is_false")]
    pub every_binding: bool,
}

impl Uses {
    /// The answer of its JSON form, as an application keeps it beside an expression; the error
    /// says what is not in the form. Unlike the derived `Deserialize`, which takes an array for
    /// a struct's fields in order, it takes objects only.
    ///
    /// ```
    /// use jlens_schema::Uses;
    /// use serde_json::json;
    ///
    /// let kept = json!({"input": {"total": {"types": ["number"], "required": true}}});
    /// let uses = Uses::from_json(&kept).unwrap();
    /// assert_eq!(uses.input.unwrap()["total"].required, Some(true));
    /// assert!(Uses::from_json(&json!({"input": {"total": []}})).is_err());
    /// ```
    pub fn from_json(json: &JsonValue) -> Result<Uses, String> {
        fn paths(value: Option<&JsonValue>) -> bool {
            value
                .and_then(JsonValue::as_object)
                .is_none_or(|paths| paths.values().all(JsonValue::is_object))
        }
        let Some(members) = json.as_object() else {
            return Err("an answer must be an object".to_owned());
        };
        let bindings = members.get("bindings").and_then(JsonValue::as_object);
        if !paths(members.get("input"))
            || !bindings.is_none_or(|bindings| bindings.values().all(|value| paths(Some(value))))
        {
            return Err("what the schema says of a path must be an object".to_owned());
        }
        Uses::deserialize(json).map_err(|e| e.to_string())
    }
}

/// What the schema says of one value an expression reads (see [`Uses`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Use {
    /// The schema says nothing of this path: there is no schema for the value, or the field
    /// is not one of those it declares. Nothing else is set then, but `whole`, and `required`
    /// for a field that the object may have all the same.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unknown: bool,
    /// The expression reads the value whole (`*`, `**`, `$eval`, an operand, the result),
    /// not only some of its fields: every path the schema has under this one is listed too.
    #[serde(default, skip_serializing_if = "is_false")]
    pub whole: bool,
    /// The types the schema gives the value; none when it gives none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<JsonType>,
    /// The values the schema lists for it.
    #[serde(
        rename = "enum",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "kept::optional_values"
    )]
    pub enumeration: Option<Vec<JsonValue>>,
    /// The enumeration is closed: declared, not inferred from samples, and with no open
    /// domain, so that a value outside it is warned about (`W0206`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// The open domain of the value ([`Shape::domain`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The string format of the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Whether the object that holds the field requires it: `false` for one that the schema
    /// does not name and the object may have ([`Shape::other_fields`]). `None` for a field that
    /// the object does not have (`W0201`), and for a path that is not a field: the value itself,
    /// the items of an array. A field is always there only when the fields on its way, which
    /// have their own paths, are required too, and the arrays among them always have an item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// The fewest items the array has ([`Shape::min_items`]); `None` when it may be empty, or
    /// is not one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<u64>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Use {
    /// What the schema says of a value that may have any of `shapes`: the types of all, the
    /// values any lists, the first domain and format, and the fewest items of the arrays.
    fn of(shapes: &[Sh]) -> Use {
        let mut types: Vec<JsonType> = Vec::new();
        for t in shapes.iter().flat_map(|shape| &shape.shape.types) {
            if !types.contains(t) {
                types.push(*t);
            }
        }
        // One shape's values are given as it lists them; those of several, each once.
        let mut lists = shapes.iter().filter_map(|s| s.shape.enumeration.as_deref());
        let enumeration = lists.next().map(|first| match shapes.len() {
            1 => first.iter().map(clone_json).collect(),
            _ => {
                let values = distinct(first.iter().chain(lists.flatten()));
                values.into_iter().map(clone_json).collect()
            }
        });
        // A shape with no type, which accepts any value (`{}`), leaves the types unknown.
        if shapes.iter().any(|shape| shape.types.is_empty()) {
            types.clear();
        } else if shapes.len() > 1 {
            in_order(&mut types);
        }
        Use {
            unknown: false,
            whole: false,
            types,
            enumeration,
            closed: !shapes.is_empty()
                && shapes.iter().all(|shape| {
                    shape.enumeration.is_some()
                        && !shape.enumeration_inferred
                        && shape.domain.is_none()
                }),
            domain: shapes.iter().find_map(|shape| shape.domain.clone()),
            format: shapes.iter().find_map(|shape| shape.format.clone()),
            required: None,
            min_items: (shapes.iter())
                .filter(|shape| shape.types.contains(&JsonType::Array))
                .map(|shape| shape.min_items.unwrap_or(0))
                .min()
                .filter(|least| *least > 0)
                // One that a JavaScript number and a `long` of Java hold: no array has as many.
                .map(|least| least.min(u32::MAX.into())),
        }
    }
}

/// What the schema has at one place: the shapes as it writes them there, before their
/// references are followed, and the shapes they stand for, which tell what the value may be.
#[derive(Clone)]
struct Place<'a> {
    /// The shapes the value may have; `None` when the schema says nothing of it.
    shapes: Option<Gathered<'a>>,
    /// The shapes written at the place: their own label, description and extensions come
    /// before those of the definitions they refer to.
    written: Vec<Sh<'a>>,
    /// Whether it is a required field; `None` for a path that is not a field.
    required: Option<bool>,
    /// What some of its values are, where nothing tells what they all are ([`some_of`]): for the
    /// list of fields alone.
    some: Vec<Sh<'a>>,
    /// Whether only some of the values of the place that holds it are known to have it.
    of_some: bool,
}

impl<'a> Place<'a> {
    fn new(required: Option<bool>) -> Place<'a> {
        Place {
            shapes: Some(Gathered::default()),
            written: Vec::new(),
            required,
            some: Vec::new(),
            of_some: false,
        }
    }

    /// What the schema says nothing of.
    fn unknown() -> Place<'a> {
        Place {
            shapes: None,
            ..Place::new(None)
        }
    }

    /// The shapes the value may have, where they are known.
    fn known(&self) -> Option<&[Sh<'a>]> {
        self.shapes.as_ref().map(|known| known.shapes.as_slice())
    }

    /// Adds `shape`, written at the place: the value may have the shapes it stands for, and is
    /// not known where they are not.
    fn add(&mut self, shape: &'a Shape, defs: &'a Definitions) {
        self.written.push(Sh { shape, defs });
        let unknown = |all| members(shape, defs, all).unknown;
        if self.shapes.as_mut().is_none_or(unknown) {
            self.shapes = None;
        }
    }

    /// Adds the shape of a field that the schema does not name ([`Shape::other_fields`]): one that
    /// says nothing leaves the value not known.
    fn add_other(&mut self, shape: &'a Shape, defs: &'a Definitions) {
        self.add(shape, defs);
        if shape.is_alike(&UNKNOWN) {
            self.shapes = None;
        }
    }

    /// Reads what some of the values are, where nothing tells what they all are.
    fn read_some(&mut self) {
        let told = |s: &Sh| !s.types.is_empty();
        if self.known().is_none_or(|s| !s.iter().all(told)) {
            let mut some = Gathered::default();
            for written in &self.written {
                some_of(written.shape, written.defs, &mut some);
            }
            self.some = some.shapes;
        }
    }
}

/// One value to describe.
struct Pending<'a> {
    place: Place<'a>,
    path: String,
    /// What is read of it; `None` under a value read whole, where everything is.
    read: Option<&'a Read>,
    /// The arrays whose items led here with the same fields to read: an array that holds
    /// itself leads back to them.
    arrays: Vec<*const Shape>,
}

/// The values under those read whole, still to describe: those that the schema names before the
/// others ([`add_others`]), the nearest to the value read whole first, then in the order of their
/// paths, so that where the listing of a recursive schema stops does not depend on the order the
/// schema is written in.
type Below<'a> = BTreeMap<(Level, String), Place<'a>>;

/// Which of the values read whole one is under, whether the schema names it, and how many steps
/// lead to it from there.
type Level = (usize, bool, usize);

/// The places found of a schema that are still to describe, and what all those found weigh.
#[derive(Default)]
struct Found<'a> {
    /// Those that an expression reads, in the order they are found.
    read: VecDeque<Pending<'a>>,
    /// Whether those of the fewest steps are taken first, so that where what is under a shape is
    /// listed once, that is under the nearest place.
    nearest: bool,
    below: Below<'a>,
    weight: usize,
    /// The shapes whose fields were read since they weigh too much ([`Found::MOST`]), each with
    /// what was read of it, and those listed under a value read whole.
    once: HashSet<(usize, *const Shape)>,
}

impl<'a> Found<'a> {
    /// The most that places weigh before what is under a shape is listed once: a shape that a
    /// place may have weighs one, and the place itself [`Self::PLACE`]. Each name that an
    /// expression reads doubles the paths of a recursive schema whose values may be arrays of one
    /// another: `a.b`, `a[].b`, `[].a.b`, `[].a[].b`.
    const MOST: usize = 1 << 20;
    const PLACE: usize = 16;

    fn weigh(&mut self, place: &Place) {
        self.weight += Self::PLACE + place.known().map_or(0, <[Sh]>::len);
    }

    /// Adds a place that an expression reads.
    fn read(&mut self, next: Pending<'a>) {
        self.weigh(&next.place);
        self.read.push_back(next);
    }

    /// The next of those that an expression reads: the last found, or the nearest.
    fn next_read(&mut self) -> Option<Pending<'a>> {
        match self.nearest {
            true => self.read.pop_front(),
            false => self.read.pop_back(),
        }
    }

    /// Adds a place under a value read whole.
    fn under(&mut self, level: Level, path: String, place: Place<'a>) {
        self.weigh(&place);
        self.below.insert((level, path), place);
    }

    /// Whether what is under `shape` may be listed for `reader`, what is read of it.
    fn may_list(&mut self, reader: usize, shape: *const Shape) -> bool {
        self.weight <= Self::MOST || self.once.insert((reader, shape))
    }

    /// Whether what `read` reads under `place` is to be listed.
    fn is_followed(&mut self, read: &Read, place: &Place) -> bool {
        if self.weight <= Self::MOST {
            return true;
        }
        let reader = std::ptr::from_ref(read).addr();
        let shapes = place.known().unwrap_or_default();
        // Those of a value that the schema says nothing of, too.
        let mut new = shapes.is_empty() && self.may_list(reader, std::ptr::null());
        for shape in shapes {
            new |= self.may_list(reader, shape.shape);
        }
        new
    }
}

/// The most steps from a value read whole to what is listed under it: no value nests more, as it
/// could not be read from JSON.
const DEEPEST: usize = 1_000;

/// The shapes a value of `shape` may have; `None` when a reference leaves them unknown.
fn shapes_of<'a>(shape: &'a Shape, defs: &'a Definitions) -> Option<Vec<Sh<'a>>> {
    match members_of(shape, defs) {
        (shapes, false) => Some(shapes),
        _ => None,
    }
}

/// Whether one of `shapes` is one of `arrays`.
fn meet(shapes: &[Sh], arrays: &[*const Shape]) -> bool {
    const FEW: usize = 1 << 10;
    let mut shapes = shapes.iter().map(|s| std::ptr::from_ref(s.shape));
    looked(shapes.len().min(1) * arrays.len());
    if shapes.len() * arrays.len() <= FEW {
        return shapes.any(|s| arrays.contains(&s));
    }
    let arrays: HashSet<_> = arrays.iter().copied().collect();
    shapes.any(|s| arrays.contains(&s))
}

/// The shapes of a value, to look for each of their fields ([`field_of`]).
struct Having<'a, 's> {
    shapes: &'s [Sh<'a>],
    /// Of many, the places of those that say something of each name.
    by_name: Option<Box<ByName<'a>>>,
}

struct ByName<'a> {
    /// Those that list each name: few do.
    listing: HashMap<&'a str, Vec<usize>>,
    /// Those that may have any name.
    open: Vec<usize>,
}

impl<'a, 's> Having<'a, 's> {
    const FEW: usize = 32;

    fn of(shapes: &'s [Sh<'a>]) -> Self {
        let by_name = (shapes.len() > Self::FEW).then(|| {
            let (mut listing, mut open) = (HashMap::<&str, Vec<usize>>::new(), Vec::new());
            for (at, shape) in shapes.iter().enumerate() {
                let shape = shape.shape;
                for name in shape.fields.keys() {
                    listing.entry(name).or_default().push(at);
                }
                // An object of which no field is told may have any ([`Shape::other_field`]).
                if shape.other_fields.is_some() || shape.fields.is_empty() && shape.is_object() {
                    open.push(at);
                }
            }
            Box::new(ByName { listing, open })
        });
        Having { shapes, by_name }
    }

    fn field(&self, name: &str) -> Option<(Place<'a>, bool)> {
        let Some(by_name) = &self.by_name else {
            return field_of(self.shapes, name);
        };
        let ByName { listing, open } = &**by_name;
        let listing = listing.get(name).map_or(&[][..], Vec::as_slice);
        let mut having = [listing, open].concat();
        having.sort_unstable();
        having.dedup();
        let having: Vec<Sh> = having.into_iter().map(|at| self.shapes[at]).collect();
        let mut found = field_of(&having, name)?;
        if having.len() < self.shapes.len() {
            found.0.required = Some(false);
        }
        Some(found)
    }
}

/// The field `name` of a value that may have any of `shapes`, required where every shape
/// requires it, as a branch of `anyOf` that lacks it does not, and whether the first shape that
/// lists it hides it ([`Shape::hidden`]). `None` when none has it; no shapes when one is open
/// to it with a shape it does not know ([`Shape::other_field`]).
fn field_of<'a>(shapes: &[Sh<'a>], name: &str) -> Option<(Place<'a>, bool)> {
    let mut found: Option<(Place<'a>, bool)> = None;
    let mut hidden = None;
    let mut lacking = false;
    looked(shapes.len());
    for shape in shapes {
        let field = shape.shape.fields.get(name);
        let other = match field {
            Some(_) => None,
            None => shape.shape.other_field(name),
        };
        if field.is_none() && other.is_none() {
            lacking = true;
            continue;
        }
        let (place, _) = found.get_or_insert_with(|| (Place::new(Some(true)), false));
        if let Some(field) = field {
            hidden.get_or_insert_with(|| crate::shape::hidden(&field.shape, shape.defs));
            place.add(&field.shape, shape.defs);
        } else if let Some(other) = other {
            place.add_other(other, shape.defs);
        }
        let required = field.is_some_and(|f| f.required);
        place.required = Some(place.required == Some(true) && required);
    }
    found.map(|(mut place, _)| {
        if lacking {
            place.required = Some(false);
        }
        (place, hidden == Some(true))
    })
}

/// The items that `shape` tells of. `listing` takes for known those of which only what some of them
/// are is ([`Shape::known_items`]).
fn items_in(shape: &Shape, listing: bool) -> Option<&Shape> {
    match listing {
        true => shape.items.as_deref(),
        false => shape.known_items(),
    }
}

/// The items of a value that may have any of `shapes`; `None` when none is an array of known
/// items. An array whose items are not known beside one whose items are makes them unknown.
fn items_of<'a>(shapes: &[Sh<'a>], listing: bool) -> Option<Place<'a>> {
    let mut found: Option<Place<'a>> = None;
    let mut open = false;
    for shape in shapes {
        let Some(items) = items_in(shape.shape, listing) else {
            open |= shape.types.contains(&JsonType::Array);
            continue;
        };
        found
            .get_or_insert_with(|| Place::new(None))
            .add(items, shape.defs);
    }
    if open && let Some(place) = &mut found {
        place.shapes = None;
    }
    found
}

/// Adds to `found` the fields that a value of any of `shapes` may have and that they do not name,
/// at what `key` gives for what stands for the names in a path: `/…/` for those that a pattern
/// matches, and `*` for any other ([`Shape::other_fields`]).
fn add_others<'a>(
    shapes: &[Sh<'a>],
    found: &mut Found<'a>,
    key: impl Fn(String) -> (Level, String),
) {
    for shape in shapes.iter().filter(|s| s.is_object()) {
        let mut add = |name: String, other: &'a Shape| {
            let place = found.below.entry(key(name));
            let place = place.or_insert_with(|| Place::new(Some(false)));
            place.add_other(other, shape.defs);
            found.weight += Found::PLACE;
        };
        match &shape.shape.other_fields {
            None if shape.fields.is_empty() => add("*".to_owned(), &UNKNOWN),
            None => {}
            Some(other) => {
                for (pattern, inner) in &other.patterns {
                    add(pattern_insert(pattern), inner);
                }
                if let Some(rest) = &other.rest {
                    add("*".to_owned(), rest);
                }
            }
        }
    }
}

/// A pattern as an expression writes it: between `/`, and those inside after a `\`.
fn pattern_insert(pattern: &str) -> String {
    let mut out = "/".to_owned();
    let mut escaped = false;
    for c in pattern.chars() {
        if c == '/' && !escaped {
            out.push('\\');
        }
        escaped = c == '\\' && !escaped;
        out.push(c);
    }
    out + "/"
}

/// The positions of a value that may have any of `shapes`, where one is a tuple
/// ([`Shape::prefix_items`]): what a literal index reads there of all of them.
fn positions_of<'a>(shapes: &[Sh<'a>]) -> Vec<Place<'a>> {
    let longest = shapes.iter().map(|s| s.prefix_items.len()).max();
    (0..longest.unwrap_or(0))
        .map(|at| {
            let mut place = Place::new(None);
            for shape in shapes.iter().filter(|s| s.types.contains(&JsonType::Array)) {
                let items = shape.shape.prefix_items.get(at);
                match items.or(shape.shape.known_items()) {
                    Some(items) => place.add(items, shape.defs),
                    None => place.shapes = None,
                }
            }
            place
        })
        .collect()
}

/// The paths `read` reaches in a value described by `schema`, each with what the schema has
/// there and whether it is read whole. `listing` leaves out the hidden fields
/// ([`Shape::hidden`]) and what is under them, as completion does, and what the schema tells of
/// no field by its name: what [`add_others`] and [`positions_of`] give. It adds what only some of
/// the values are known to have ([`Place::some`]), which no expression is told to use.
fn walk<'a>(
    schema: Option<&'a Schema>,
    read: &'a Read,
    listing: bool,
) -> BTreeMap<String, (Place<'a>, bool)> {
    let listed = list(schema, read, listing, false);
    listed
        .or_else(|| list(schema, read, listing, true))
        .unwrap_or_default()
}

/// What [`walk`] gives; `None` where the places weigh more than [`Found::MOST`], but for those
/// taken by the `nearest`.
fn list<'a>(
    schema: Option<&'a Schema>,
    read: &'a Read,
    listing: bool,
    nearest: bool,
) -> Option<BTreeMap<String, (Place<'a>, bool)>> {
    fn join(path: &str, name: String) -> String {
        if path.is_empty() {
            name
        } else {
            format!("{path}.{name}")
        }
    }
    let mut out = BTreeMap::new();
    let root = Place {
        shapes: schema.and_then(|s| shapes_of(&s.root, &s.definitions).map(Gathered::of)),
        written: (schema.iter())
            .map(|s| Sh {
                shape: &s.root,
                defs: &s.definitions,
            })
            .collect(),
        ..Place::new(None)
    };
    // Iterative, so that a deep schema cannot overflow the stack.
    let mut found = Found {
        nearest,
        ..Found::default()
    };
    found.read(Pending {
        place: root,
        path: String::new(),
        read: Some(read),
        arrays: Vec::new(),
    });
    // The values read whole so far, and the shapes listed under each: a recursive schema
    // leads back to them, and what is under a shape is listed once.
    let mut wholes = 0;
    let mut listed: HashSet<(usize, *const Shape)> = HashSet::new();
    // The shapes that positions had where the same fields were read of them: definitions of
    // tuples lead to one another by many paths.
    let mut placed: HashSet<(usize, *const Shape)> = HashSet::new();
    loop {
        if found.weight > Found::MOST && !nearest {
            return None;
        }
        let (next, level) = match found.next_read() {
            Some(next) => (next, None),
            None => match found.below.pop_first() {
                Some(((level, path), place)) => (
                    Pending {
                        place,
                        path,
                        read: None,
                        arrays: Vec::new(),
                    },
                    Some(level),
                ),
                None => break,
            },
        };
        let Pending {
            mut place,
            path,
            read,
            arrays,
        } = next;
        if listing {
            place.read_some();
        }
        let followed = read.is_none_or(|read| found.is_followed(read, &place));
        match (read, place.known()) {
            _ if !followed => {}
            (Some(read @ Read::Fields(fields)), Some(shapes)) => {
                // A path step maps over arrays: the same fields are read of the items, unless
                // the array holds itself, which they were read of already.
                let mut arrays = arrays;
                let again = meet(shapes, &arrays);
                let (items, positions) = match again || fields.is_empty() {
                    true => (None, Vec::new()),
                    false => (items_of(shapes, listing), positions_of(shapes)),
                };
                for (name, field) in fields {
                    let place = match field_of(shapes, name) {
                        Some((place, _)) => place,
                        // A field of an array's items is looked for there.
                        None if items.is_some() => continue,
                        None => Place::unknown(),
                    };
                    found.read(Pending {
                        place,
                        path: join(&path, field_insert(name)),
                        read: Some(field),
                        arrays: Vec::new(),
                    });
                }
                arrays.extend(shapes.iter().map(|s| s.shape as *const Shape));
                // An index may take one position of a tuple, and the fields be read of it alone.
                for (at, place) in positions.into_iter().enumerate() {
                    let mut new = false;
                    for shape in place.known().into_iter().flatten() {
                        new |= placed.insert((std::ptr::from_ref(read).addr(), shape.shape));
                    }
                    if new || place.shapes.is_none() {
                        found.read(Pending {
                            place,
                            path: format!("{path}[{at}]"),
                            read: Some(read),
                            arrays: arrays.clone(),
                        });
                    }
                }
                if let Some(items) = items {
                    found.read(Pending {
                        place: items,
                        path: format!("{path}[]"),
                        read: Some(read),
                        arrays,
                    });
                }
            }
            (Some(Read::Fields(fields)), None) => {
                for (name, read) in fields {
                    found.read(Pending {
                        place: Place::unknown(),
                        path: join(&path, field_insert(name)),
                        read: Some(read),
                        arrays: Vec::new(),
                    });
                }
            }
            (Some(Read::Whole) | None, Some(shapes)) => {
                let (whole, unnamed, depth) = level.unwrap_or_else(|| {
                    wholes += 1;
                    (wholes, false, 0)
                });
                // Where the schema repeats, what is under the value is listed already: the
                // names and items of the shapes not listed yet are, each read in all the
                // shapes, which a union with a listed definition keeps.
                let new: Vec<Sh> = (shapes.iter().copied())
                    .filter(|s| depth < DEEPEST && listed.insert((whole, s.shape)))
                    .filter(|s| found.may_list(0, s.shape))
                    .collect();
                let names: IndexSet<&str> = (new.iter())
                    .flat_map(|s| s.shape.fields.keys().map(String::as_str))
                    .collect();
                let level = (whole, unnamed, depth + 1);
                let having = Having::of(if names.is_empty() { &[] } else { shapes });
                for name in names {
                    match having.field(name) {
                        Some((_, true)) if listing => {}
                        Some((mut inside, _)) => {
                            inside.of_some = place.of_some;
                            found.under(level, join(&path, field_insert(name)), inside);
                        }
                        None => {}
                    }
                }
                if new.iter().any(|s| items_in(s.shape, listing).is_some())
                    && let Some(mut items) = items_of(shapes, listing)
                {
                    items.of_some = place.of_some;
                    found.under(level, format!("{path}[]"), items);
                }
                if !new.is_empty() && !listing {
                    let level = (whole, true, depth + 1);
                    add_others(shapes, &mut found, |name| (level, join(&path, name)));
                    for (at, place) in positions_of(shapes).into_iter().enumerate() {
                        found.under(level, format!("{path}[{at}]"), place);
                    }
                }
            }
            (Some(Read::Whole) | None, None) => {}
        }
        if !place.some.is_empty() {
            // After all that is known of every value, which it leads to none of.
            let (whole, _, depth) = level.unwrap_or((wholes.max(1), true, 0));
            let level = (whole, true, depth + 1);
            let known = place.known().into_iter().flatten();
            let mut names: HashSet<&str> = (known.clone())
                .flat_map(|s| s.shape.fields.keys().map(String::as_str))
                .collect();
            let items = known.clone().any(|s| s.shape.items.is_some());
            let new: Vec<Sh> = (place.some.iter().copied())
                .filter(|s| depth < DEEPEST && listed.insert((whole, s.shape)))
                .collect();
            let having = Having::of(if new.is_empty() { &[] } else { &place.some });
            for name in new.iter().flat_map(|s| s.shape.fields.keys()) {
                if names.insert(name)
                    && let Some((mut inside, false)) = having.field(name)
                {
                    inside.required = Some(false);
                    inside.of_some = true;
                    found.under(level, join(&path, field_insert(name)), inside);
                }
            }
            if !items
                && new.iter().any(|s| s.items.is_some())
                && let Some(mut items) = items_of(&place.some, listing)
            {
                items.of_some = true;
                found.under(level, format!("{path}[]"), items);
            }
        }
        let key = if path.is_empty() {
            ROOT.to_owned()
        } else {
            path
        };
        let whole = matches!(read, Some(Read::Whole));
        out.entry(key).or_insert((place, whole));
    }
    Some(out)
}

/// A field of a schema, or another value it describes, as [`Schema::fields`] lists it: what
/// completion and hover tell of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListedField {
    /// The path, written as [`Uses`] writes it: `$` for the value itself, `items[]` for the
    /// items of `items`, a name that is not a plain one between backquotes.
    pub path: String,
    /// The types, as completion and hover give them (`array<object>`, `string | null`);
    /// `unknown` when the schema gives none.
    pub type_summary: String,
    /// What this tells is of some of the values only, and nothing tells what they all are
    /// ([`Shape::some_values`]): the types, the enumeration and the rest are those that some of
    /// them have, or, under such a value, those of a field or of items that only some of them are
    /// known to have. One of the others may be anything, and no warning is given for it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub some_values: bool,
    /// The types the schema gives the value; none when it gives none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<JsonType>,
    /// Whether the object that holds the field requires it; `None` for a path that is not a
    /// field: the value itself, the items of an array.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// Its short display name (`title`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// What it means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The values the schema lists for it.
    #[serde(
        rename = "enum",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "kept::optional_values"
    )]
    pub enumeration: Option<Vec<JsonValue>>,
    /// The enumeration is closed, as [`Use::closed`] tells.
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Its open domain ([`Shape::domain`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Its string format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Its own `x-` keywords, as written ([`Shape::extensions`]): those of its place first,
    /// then those of the definitions it refers to.
    #[serde(
        default,
        skip_serializing_if = "IndexMap::is_empty",
        deserialize_with = "kept::keywords"
    )]
    pub extensions: IndexMap<String, JsonValue>,
}

impl ListedField {
    fn of(path: String, place: &Place, summaries: &mut Summaries) -> ListedField {
        let known = place.known();
        let told = known.iter().copied().flatten();
        let some: Vec<Sh> = (told.filter(|s| !s.types.is_empty()))
            .chain(&place.some)
            .copied()
            .collect();
        let shapes = match place.some.is_empty() {
            true => known,
            false => Some(some.as_slice()),
        };
        let all = || {
            (place.written.iter())
                .chain(known.into_iter().flatten())
                .chain(&place.some)
        };
        let mut field = match shapes {
            Some(shapes) => {
                let described = Use::of(shapes);
                ListedField {
                    types: described.types,
                    enumeration: described.enumeration,
                    closed: described.closed,
                    domain: described.domain,
                    format: described.format,
                    ..ListedField::default()
                }
            }
            None => ListedField::default(),
        };
        field.path = path;
        field.some_values = place.of_some || !place.some.is_empty();
        // Another value is of none of these.
        field.closed &= !field.some_values;
        field.required = place.required;
        field.label = all().find_map(|s| s.label.clone());
        field.description = all().find_map(|s| s.description.clone());
        for shape in all() {
            for (keyword, value) in &shape.extensions {
                field
                    .extensions
                    .entry(keyword.clone())
                    .or_insert_with(|| clone_json(value));
            }
        }
        field.type_summary = match shapes {
            None => "unknown".to_owned(),
            Some(_) if !place.some.is_empty() => summaries.of(&some),
            // As the types: one written shape that may be anything makes the value so.
            Some(_) => summaries.of(&place.written),
        };
        field
    }
}

impl Schema {
    /// The fields of the schema, and the other values it describes, each with what completion
    /// and hover tell of it, in the order of their paths: what an application needs to build
    /// its own list of attributes, or to match the fields of two versions of a schema, without
    /// walking it. Overrides applied to the schema ([`Schema::apply_overrides`]) are in it; a
    /// hidden field ([`Shape::hidden`]) and what is under it are left out.
    ///
    /// The paths are those of [`LanguageService::uses`] for an expression that reads the whole
    /// value, but those of what the schema describes without a name (`prices.*`, `point[0]`): `$`
    /// is the value itself, and a recursive schema is listed down to where it repeats, a thousand
    /// steps at most. Those of what only some of the values are known to have are listed too, and
    /// say so ([`ListedField::some_values`]), which no answer of [`LanguageService::uses`] has.
    ///
    /// ```
    /// use jlens_schema::Schema;
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "required": ["status"],
    ///     "properties": {
    ///         "status": {
    ///             "title": "Status",
    ///             "type": "string",
    ///             "enum": ["open", "closed"],
    ///             "x-attribute-id": 17
    ///         },
    ///         "lines": {"type": "array", "items": {
    ///             "type": "object",
    ///             "properties": {"sku": {"type": "string", "x-jlens-domain": "products"}}
    ///         }},
    ///         "internal": {"type": "string", "x-jlens-hidden": true}
    ///     }
    /// }))
    /// .unwrap();
    /// let fields = schema.fields();
    /// let paths: Vec<&str> = fields.iter().map(|f| f.path.as_str()).collect();
    /// assert_eq!(paths, ["$", "lines", "lines[]", "lines[].sku", "status"]);
    /// assert_eq!(
    ///     serde_json::to_value(&fields[4]).unwrap(),
    ///     json!({
    ///         "path": "status",
    ///         "typeSummary": "string",
    ///         "types": ["string"],
    ///         "required": true,
    ///         "label": "Status",
    ///         "enum": ["open", "closed"],
    ///         "closed": true,
    ///         "extensions": {"x-attribute-id": 17}
    ///     })
    /// );
    /// assert_eq!(fields[3].domain.as_deref(), Some("products"));
    /// assert_eq!(fields[1].type_summary, "array<object>");
    /// ```
    pub fn fields(&self) -> Vec<ListedField> {
        let mut summaries = Summaries::default();
        walk(Some(self), &Read::Whole, true)
            .into_iter()
            .map(|(path, (place, _))| ListedField::of(path, &place, &mut summaries))
            .collect()
    }
}

/// The paths `read` reaches in a value described by `schema`, each with what it says there. Put in
/// the map one by one, as the variables are: `collect` sorts a list first, whose code for each
/// kind of map makes the WebAssembly package more than 1 KiB larger, compressed.
fn collect(schema: Option<&Schema>, read: &Read) -> BTreeMap<String, Use> {
    let mut out = BTreeMap::new();
    for (path, (place, whole)) in walk(schema, read, false) {
        let mut entry = match place.known() {
            Some(shapes) => Use::of(shapes),
            None => Use::default(),
        };
        entry.unknown = place.shapes.is_none();
        entry.whole = whole;
        entry.required = place.required;
        out.insert(path, entry);
    }
    out
}

impl LanguageService {
    /// The fields of the schema of the service's input, as [`Schema::fields`] lists them;
    /// none without a schema.
    pub fn fields(&self) -> Vec<ListedField> {
        self.schema
            .as_deref()
            .map(Schema::fields)
            .unwrap_or_default()
    }

    /// What an expression uses of the schema of its input and of the variables declared to the
    /// service, from the fields it reads ([`Expression::reads`](jlens_core::Expression::reads),
    /// or `reads_with` when host functions are marked as not reading their context).
    ///
    /// The answer follows the analysis of the reads, which is an upper bound: the fields the
    /// expression names, those of a predicate included, and the whole value where the analysis
    /// cannot follow it (`*`, `**`, `$eval`, a value given to a host function), with every
    /// path the schema has under it. It does not depend on the rest of the schema: two schemas
    /// that give equal answers differ in nothing the expression uses, whose result has the same
    /// type with both, and the same warnings. Not told are the names that `W0201` suggests, which
    /// definition a place has where a recursive schema repeats, and whether the items that a path
    /// goes over without reading them (`rows.%.id`) are arrays themselves.
    ///
    /// A new version of this crate may tell more of one schema: answers are compared with answers
    /// of the same version.
    ///
    /// Under a value read whole, a recursive schema is listed down to where it repeats: what
    /// is under a definition is listed once, at the place nearest to the value read whole, and
    /// the path of another value of that definition is the last on its way. No path has more than
    /// a thousand steps under such a value, as no value nests more.
    ///
    /// Where the values of a recursive schema may be arrays of one another, each name that the
    /// expression reads doubles the paths: `a.b` is `a[].b`, `[].a.b` and `[].a[].b` too. Past
    /// tens of thousands of them, what is under a definition is listed once there too, at the
    /// place nearest to the input.
    ///
    /// ```
    /// use jlens_core::Expression;
    /// use jlens_schema::{LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "required": ["items"],
    ///     "properties": {
    ///         "customer": {"type": "object", "properties": {"name": {"type": "string"}}},
    ///         "items": {"type": "array", "items": {
    ///             "type": "object",
    ///             "required": ["type"],
    ///             "properties": {
    ///                 "type": {"type": "string", "enum": ["book", "toy"]},
    ///                 "price": {"type": "number"}
    ///             }
    ///         }}
    ///     }
    /// }))
    /// .unwrap();
    /// let service = LanguageService::new(Some(schema));
    /// let expression = Expression::compile(r#"$sum(items[type = "book"].price)"#).unwrap();
    /// let uses = service.uses(&expression.reads());
    /// assert_eq!(
    ///     serde_json::to_value(&uses).unwrap(),
    ///     json!({
    ///         "input": {
    ///             "$": {"types": ["object"]},
    ///             "items": {"types": ["array"], "required": true},
    ///             "items[]": {"types": ["object"]},
    ///             "items[].price": {"whole": true, "types": ["number"], "required": false},
    ///             "items[].type": {
    ///                 "whole": true, "types": ["string"], "enum": ["book", "toy"],
    ///                 "closed": true, "required": true
    ///             }
    ///         },
    ///         "bindings": {}
    ///     })
    /// );
    /// ```
    pub fn uses(&self, reads: &Reads) -> Uses {
        let declared = |name: &str| self.variables.get(name).map(Option::as_deref);
        let mut bindings: BTreeMap<String, BTreeMap<String, Use>> = BTreeMap::new();
        for (name, read) in reads.bindings() {
            // A host function is not a value the schemas describe, nor is a variable of the
            // expression's own, a label of a path that may end before it (0.40 #76).
            let host = || self.functions.contains_key(name);
            if declared(name).is_some() || !reads.locals().contains(name) && !host() {
                bindings.insert(name.clone(), collect(declared(name).flatten(), read));
            }
        }
        // `$eval` may read any of them whole, one the expression reads in part too.
        if reads.every_binding() {
            for (name, schema) in &self.variables {
                let schema = schema.as_deref();
                if schema.is_some() || bindings.contains_key(name) {
                    bindings.insert(name.clone(), collect(schema, &Read::Whole));
                }
            }
        }
        Uses {
            input: reads
                .input()
                .map(|read| collect(self.schema.as_deref(), read)),
            bindings,
            every_binding: reads.every_binding(),
        }
    }

    /// What `expression` uses of the schemas of the service, as [`uses`](Self::uses) gives it
    /// for the fields the expression reads, with a call to a host function declared to the
    /// service ([`with_function`](Self::with_function)) taken as reading its arguments alone,
    /// and the context that a `-` of its signature may take.
    ///
    /// That is what the host functions of the WebAssembly, Python and Java packages do, which
    /// receive their arguments and nothing else, and in Rust those marked
    /// [`without_input`](HostFunction::without_input). When a declared function reads the
    /// context of its call ([`HostCall::input`](jlens_core::HostCall::input)), give the
    /// expression's own reads to [`uses`](Self::uses): there the call of a function reads its
    /// context whole, so `$describe(items[0])` uses the whole input, and here `items` alone.
    /// A function declared with a signature that is not one is taken that way too.
    ///
    /// ```
    /// use jlens_core::Expression;
    /// use jlens_schema::{FunctionDecl, LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "properties": {
    ///         "items": {"type": "array", "items": {"type": "string"}},
    ///         "total": {"type": "number"}
    ///     }
    /// }))
    /// .unwrap();
    /// let service = LanguageService::new(Some(schema))
    ///     .with_function(FunctionDecl::new("describe", "Describes a value"));
    /// let expression = Expression::compile("$describe(items[0])").unwrap();
    /// let uses = service.uses_of(&expression);
    /// assert_eq!(
    ///     serde_json::to_value(&uses).unwrap(),
    ///     json!({
    ///         "input": {
    ///             "$": {"types": ["object"]},
    ///             "items": {"whole": true, "types": ["array"], "required": false},
    ///             "items[]": {"types": ["string"]}
    ///         },
    ///         "bindings": {}
    ///     })
    /// );
    /// // The reads alone take the call as reading the input whole.
    /// assert!(service.uses(&expression.reads()).input.unwrap().contains_key("total"));
    /// ```
    ///
    /// The functions declared to the service are taken for all those of the application, as
    /// [`Expression::reads_with`] takes those of its bindings: a variable that is none of them is a
    /// value wherever the expression puts it.
    pub fn uses_of(&self, expression: &Expression) -> Uses {
        self.uses(&expression.reads_with(&self.host_bindings()))
    }

    /// Bindings with a host function for each function declared to the service, marked as
    /// reading its arguments alone, for the analysis of what an expression reads.
    pub(crate) fn host_bindings(&self) -> Bindings {
        let mut bindings = Bindings::new();
        // A declared variable hides the function of its name.
        let functions = (self.functions.values()).filter(|f| !self.variables.contains_key(&f.name));
        for function in functions {
            let host = match &function.signature {
                Some(signature) => HostFunction::with_signature(signature, |_, _| Ok(None)),
                None => Ok(HostFunction::new(0, |_, _| Ok(None))),
            };
            // A signature that is not one tells nothing of the context: the call reads it.
            if let Ok(host) = host {
                bindings = bindings.function(function.name.clone(), host.without_input());
            }
        }
        bindings
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Schema;
    use jlens_core::Expression;
    use serde_json::json;

    fn schema() -> Schema {
        Schema::from_json_schema(&json!({
            "type": "object",
            "required": ["customer"],
            "properties": {
                "customer": {
                    "type": "object",
                    "required": ["login"],
                    "properties": {
                        "login": {"type": "string", "format": "email"},
                        "country": {"type": "string", "x-jlens-domain": "countries"},
                        "odd.name": {"type": ["string", "null"]}
                    }
                },
                "status": {"enum": ["open", "closed"], "x-jlens-enum-inferred": true},
                "items": {"type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "type": {"type": "string", "enum": ["a", "b"]},
                        "tags": {"type": "array", "items": {"type": "array", "items": {
                            "type": "object",
                            "properties": {"name": {"type": "string"}}
                        }}}
                    }
                }}
            }
        }))
        .unwrap()
    }

    fn uses(service: &LanguageService, text: &str) -> JsonValue {
        let reads = Expression::compile(text).unwrap().reads();
        serde_json::to_value(service.uses(&reads)).unwrap()
    }

    #[test]
    fn a_declared_function_reads_its_arguments_alone() {
        use crate::FunctionDecl;
        let service = LanguageService::new(Some(schema()))
            .with_variable("x", None)
            .with_function(FunctionDecl::new("plain", ""))
            .with_function(FunctionDecl::new("context", "").signature("<s-:s>"))
            .with_function(FunctionDecl::new("broken", "").signature("<n<s>>"));
        let of = |text: &str| {
            let expression = Expression::compile(text).unwrap();
            serde_json::to_value(service.uses_of(&expression)).unwrap()
        };
        let paths = |uses: &JsonValue| -> Vec<String> {
            uses["input"]
                .as_object()
                .map(|input| input.keys().cloned().collect())
                .unwrap_or_default()
        };
        // Nothing of the input, where the reads alone take it whole.
        assert_eq!(of("$plain(1)"), json!({"bindings": {}}));
        assert!(uses(&service, "$plain(1)")["input"]["$"]["whole"] == json!(true));
        assert_eq!(
            paths(&of("$plain(customer.login)")),
            ["$", "customer", "customer.login"]
        );
        assert_eq!(
            of("$plain($x)")["bindings"],
            json!({"x": {"$": {"unknown": true, "whole": true}}})
        );
        // A `-` takes the context when the argument is left out: a string here, with no field.
        assert_eq!(paths(&of("status.$context()")), ["$", "status"]);
        assert_eq!(
            of("$context()")["input"],
            json!({"$": {"types": ["object"]}})
        );
        // A signature that is not one, and a function that is not declared, read the context.
        assert_eq!(of("$broken(1)")["input"]["$"]["whole"], json!(true));
        assert_eq!(of("$other(1)")["input"]["$"]["whole"], json!(true));
    }

    /// A name that the expression binds itself wherever it reads it is a variable of the
    /// service's only if it is declared (0.40 #76); one it also reads elsewhere is one anyway.
    #[test]
    fn a_name_of_the_expression_counts_if_declared() {
        let service = LanguageService::new(Some(schema()));
        let limits = Schema::from_json_schema(&json!({"properties": {"type": {"type": "string"}}}));
        let declared = LanguageService::new(Some(schema()))
            .with_variable_schema("o", limits.unwrap())
            .with_variable("x", None);
        let used = json!({
            "$": {"types": ["object"]},
            "type": {"whole": true, "types": ["string"], "required": false}
        });
        let unknown = json!({"$": {"unknown": true, "whole": true}});
        for (text, alone, with) in [
            ("items.tags@$o{'k': $o.type}", json!({}), json!({"o": used})),
            (
                "(status ? $x := 1 : 0; $x)",
                json!({}),
                json!({"x": unknown}),
            ),
            (
                "(items.tags@$o; $o)",
                json!({"o": unknown}),
                json!({"o": {
                    "$": {"whole": true, "types": ["object"]},
                    "type": {"types": ["string"], "required": false}
                }}),
            ),
        ] {
            assert_eq!(uses(&service, text)["bindings"], alone, "{text}");
            assert_eq!(uses(&declared, text)["bindings"], with, "{text}");
        }
    }

    fn input(text: &str) -> JsonValue {
        uses(&LanguageService::new(Some(schema())), text)["input"].clone()
    }

    /// What the schema describes without a name has a path, that `Schema::shape_at` reads where
    /// it has no position and no pattern, which it takes for the name of a field.
    #[test]
    fn the_paths_without_a_name() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "prices": {"type": "object", "additionalProperties": {"type": "number"}},
                "headers": {"type": "object", "patternProperties": {"^x-": {"type": "string"}}},
                "point": {
                    "type": "array", "prefixItems": [{"type": "integer"}, {"type": "null"}],
                    "items": false
                }
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let all = uses(&service, "[prices, headers, point]")["input"].clone();
        for (path, types, shape) in [
            ("prices.*", json!(["number"]), Some("number")),
            ("headers./^x-/", json!(["string"]), Some("unknown")),
            (
                "point[]",
                json!(["null", "integer"]),
                Some("integer | null"),
            ),
            ("point[0]", json!(["integer"]), None),
            ("point[1]", json!(["null"]), None),
        ] {
            assert_eq!(all[path]["types"], types, "{path}");
            let found = schema.shape_at(path).map(Shape::type_summary);
            assert_eq!(found.as_deref(), shape, "{path}");
        }
        // They are not among the fields that the schema lists.
        let listed: Vec<String> = schema.fields().into_iter().map(|f| f.path).collect();
        assert_eq!(listed, ["$", "headers", "point", "point[]", "prices"]);
    }

    #[test]
    fn the_fields_named_with_those_of_a_predicate() {
        assert_eq!(
            input("items[type = 'a'].tags.name"),
            json!({
                "$": {"types": ["object"]},
                "items": {"types": ["array"], "required": false},
                "items[]": {"types": ["object"]},
                "items[].type": {
                    "whole": true, "types": ["string"], "enum": ["a", "b"], "closed": true,
                    "required": false
                },
                "items[].tags": {"types": ["array"], "required": false},
                "items[].tags[]": {"types": ["array"]},
                "items[].tags[][]": {"types": ["object"]},
                "items[].tags[][].name": {"whole": true, "types": ["string"], "required": false}
            })
        );
    }

    #[test]
    fn what_the_schema_says_of_a_field() {
        let all = input("[customer.login, customer.country, customer.`odd.name`, status]");
        assert_eq!(
            all["customer.login"],
            json!({"whole": true, "types": ["string"], "format": "email", "required": true})
        );
        assert_eq!(
            all["customer.country"],
            json!({"whole": true, "types": ["string"], "domain": "countries", "required": false})
        );
        assert_eq!(
            all["customer.`odd.name`"],
            json!({"whole": true, "types": ["null", "string"], "required": false})
        );
        // An inferred enumeration is not closed.
        assert_eq!(
            all["status"],
            json!({"whole": true, "types": ["string"], "enum": ["open", "closed"], "required": false})
        );
        assert_eq!(
            all["customer"],
            json!({"types": ["object"], "required": true})
        );
        // Every path is one the schema reads.
        let schema = schema();
        for path in all.as_object().unwrap().keys() {
            assert!(schema.shape_at(path).is_some(), "{path}");
        }
    }

    #[test]
    fn a_field_the_schema_does_not_have() {
        assert_eq!(
            input("customer.Login.x & items.price & status.a"),
            json!({
                "$": {"types": ["object"]},
                "customer": {"types": ["object"], "required": true},
                "customer.Login": {"unknown": true},
                "customer.Login.x": {"unknown": true, "whole": true},
                "items": {"types": ["array"], "required": false},
                "items[]": {"types": ["object"]},
                "items[].price": {"unknown": true, "whole": true},
                "status": {"types": ["string"], "enum": ["open", "closed"], "required": false},
                "status.a": {"unknown": true, "whole": true}
            })
        );
    }

    #[test]
    fn a_field_an_open_object_may_have() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "meta": {"type": "object"},
                "totals": {"type": "object", "additionalProperties": {"type": "number"}}
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        assert_eq!(
            uses(&service, "meta.a & totals.usd")["input"],
            json!({
                "$": {"types": ["object"]},
                "meta": {"types": ["object"], "required": false},
                "meta.a": {"unknown": true, "whole": true, "required": false},
                "totals": {"types": ["object"], "required": false},
                "totals.usd": {"types": ["number"], "required": false, "whole": true}
            })
        );
    }

    /// What no name leads to under a value read whole: the fields that the schema does not name,
    /// those of a pattern, and the positions of a tuple (0.41 #17).
    #[test]
    fn a_value_read_whole_lists_what_has_no_name() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "prices": {"type": "object", "additionalProperties": {"type": "number"}},
                "headers": {
                    "type": "object",
                    "properties": {"host": {"type": "string"}},
                    "patternProperties": {"^x-": {"type": "string"}, "a/b\\/c": {"type": "null"}},
                    "additionalProperties": true
                },
                "closed": {"type": "object", "properties": {"a": {}}, "additionalProperties": false},
                "point": {
                    "type": "array", "minItems": 2,
                    "prefixItems": [{"type": "integer"}, {"type": "object", "properties": {
                        "*": {"type": "string"}
                    }}]
                }
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let input = |text: &str| uses(&service, text)["input"].clone();
        assert_eq!(
            input("$sum(prices.*)"),
            json!({
                "$": {"types": ["object"]},
                "prices": {"whole": true, "types": ["object"], "required": false},
                "prices.*": {"types": ["number"], "required": false}
            })
        );
        assert_eq!(
            input("headers.*"),
            json!({
                "$": {"types": ["object"]},
                "headers": {"whole": true, "types": ["object"], "required": false},
                "headers.host": {"types": ["string"], "required": false},
                "headers./^x-/": {"types": ["string"], "required": false},
                "headers./a\\/b\\/c/": {"types": ["null"], "required": false},
                "headers.*": {"unknown": true, "required": false}
            })
        );
        assert_eq!(
            input("closed"),
            json!({
                "$": {"types": ["object"]},
                "closed": {"whole": true, "types": ["object"], "required": false},
                "closed.a": {"required": false}
            })
        );
        // The items after the positions may be anything, as the schema does not close them.
        assert_eq!(
            input("point"),
            json!({
                "$": {"types": ["object"]},
                "point": {"whole": true, "types": ["array"], "required": false, "minItems": 2},
                "point[0]": {"types": ["integer"]},
                "point[1]": {"types": ["object"]},
                "point[1].`*`": {"types": ["string"], "required": false}
            })
        );
        // An index may take one position, and the field be read of it alone.
        assert_eq!(
            input("point[1].name"),
            json!({
                "$": {"types": ["object"]},
                "point": {"types": ["array"], "required": false, "minItems": 2},
                "point.name": {"unknown": true, "whole": true},
                "point[0]": {"types": ["integer"]},
                "point[0].name": {"unknown": true, "whole": true},
                "point[1]": {"types": ["object"]},
                "point[1].name": {"unknown": true, "whole": true}
            })
        );
        // The list of the fields has those alone, and what some of the items have, those at a
        // position.
        let fields = schema.fields().into_iter().map(|f| (f.path, f.some_values));
        let (some, fields): (Vec<_>, Vec<_>) = fields.partition(|(_, some)| *some);
        let paths = |of: Vec<(String, bool)>| of.into_iter().map(|(p, _)| p).collect::<Vec<_>>();
        assert_eq!(
            paths(fields),
            [
                "$",
                "closed",
                "closed.a",
                "headers",
                "headers.host",
                "point",
                "prices"
            ]
        );
        assert_eq!(paths(some), ["point[]", "point[].`*`"]);
    }

    /// Tuples of definitions that lead to one another by a number of paths that doubles at each:
    /// the answer lists each once.
    #[test]
    fn tuples_that_lead_to_one_another_are_listed_once() {
        let levels = 40;
        let mut defs = serde_json::Map::new();
        for i in 0..levels {
            let next = json!({"$ref": format!("#/$defs/d{}", (i + 1) % levels)});
            defs.insert(
                format!("d{i}"),
                json!({"type": "array", "prefixItems": [next, next, {
                    "type": "object", "properties": {"name": {"type": "string"}}
                }]}),
            );
        }
        let schema = Schema::from_json_schema(&json!({
            "$defs": defs, "type": "object", "properties": {"a": {"$ref": "#/$defs/d0"}}
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        for text in ["a", "a.name", "a[0][1].name"] {
            let paths = uses(&service, text)["input"].as_object().unwrap().len();
            assert!((levels..=8 * levels).contains(&paths), "{text}: {paths}");
        }
    }

    /// Each name read of a value that may be an array of others like it, or one of them, is read by
    /// twice as many paths: past a number, what is under a definition is listed once, by the path
    /// with the fewest steps.
    #[test]
    fn paths_that_double_at_each_name_are_bounded() {
        let node = json!({"$ref": "#/$defs/node"});
        let schema = Schema::from_json_schema(&json!({
            "$ref": "#/$defs/node",
            "$defs": {"node": {
                "type": ["object", "array"], "properties": {"a": node, "b": node}, "items": node
            }}
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        // `a`, `a[]`, `[].a` and `[].a[]` lead to those of `b`, and what is under each is listed.
        let few = uses(&service, "a.b");
        let few = few["input"].as_object().unwrap();
        assert!(
            ["a.b", "a[].b", "[].a.b", "[].a[].b", "[].a[].b.a"]
                .iter()
                .all(|p| few.contains_key(*p))
        );
        let names = 60;
        let path = vec!["a"; names].join(".");
        let many = uses(&service, &path);
        let many = many["input"].as_object().unwrap();
        assert!(many.len() < 70_000, "{}", many.len());
        for steps in 1..=names {
            assert_eq!(
                many[&path[..2 * steps - 1]]["types"],
                json!(["array", "object"])
            );
        }
    }

    /// No value has more than a thousand levels, and the paths of a chain of definitions stop there:
    /// their text grew as the square of it.
    #[test]
    fn a_chain_of_definitions_is_listed_as_deep_as_a_value_nests() {
        let links = 2_500;
        let link =
            |i| json!({"type": "object", "properties": {"n": {"$ref": format!("#/$defs/d{i}")}}});
        let defs: serde_json::Map<_, _> = (0..links)
            .map(|i| (format!("d{i}"), link((i + 1) % links)))
            .collect();
        let schema = json!({"$ref": "#/$defs/d0", "$defs": defs});
        let schema = Schema::from_json_schema(&schema).unwrap();
        assert_eq!(schema.fields().len(), DEEPEST + 1);
        let service = LanguageService::new(Some(schema));
        let paths = uses(&service, "n")["input"].as_object().unwrap().len();
        assert_eq!(paths, DEEPEST + 2);
    }

    #[test]
    fn a_value_needed_without_its_fields() {
        assert_eq!(
            input("$count(items)"),
            json!({
                "$": {"types": ["object"]},
                "items": {"types": ["array"], "required": false}
            })
        );
    }

    #[test]
    fn a_value_read_whole_lists_what_is_under_it() {
        let under = input("customer.*");
        assert_eq!(
            under.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "$",
                "customer",
                "customer.`odd.name`",
                "customer.country",
                "customer.login"
            ]
        );
        assert_eq!(under["customer"]["whole"], true);
        assert_eq!(under["customer.login"].get("whole"), None);

        // `$eval` reads the input whole, and every variable.
        let service = LanguageService::new(Some(schema()))
            .with_variable(
                "limits",
                Some(schema().root.fields["customer"].shape.clone()),
            )
            .with_variable("free", None);
        let all = uses(&service, "$eval('1')");
        assert_eq!(all["everyBinding"], true);
        assert_eq!(all["input"]["$"]["whole"], true);
        assert_eq!(all["input"].as_object().unwrap().len(), 13);
        assert!(all["input"]["items[].tags[][].name"].is_object());
        assert_eq!(all["bindings"]["limits"]["$"]["whole"], true);
        assert_eq!(all["bindings"]["limits"].as_object().unwrap().len(), 4);
        assert_eq!(all["bindings"].get("free"), None);
    }

    #[test]
    fn variables_and_host_functions() {
        let service = LanguageService::new(None)
            .with_variable("order", Some(schema().root))
            .with_variable("free", None)
            .with_function(crate::FunctionDecl::new("rate", ""));
        assert_eq!(
            uses(
                &service,
                "$order.customer.login & $free.a & $other & $rate(1)"
            ),
            json!({
                // The call of a host function reads its context.
                "input": {"$": {"unknown": true, "whole": true}},
                "bindings": {
                    "order": {
                        "$": {"types": ["object"]},
                        "customer": {"types": ["object"], "required": true},
                        "customer.login": {
                            "whole": true, "types": ["string"], "format": "email",
                            "required": true
                        }
                    },
                    "free": {"$": {"unknown": true}, "a": {"unknown": true, "whole": true}},
                    "other": {"$": {"unknown": true, "whole": true}}
                }
            })
        );
    }

    #[test]
    fn the_root_as_an_array_and_the_json_form() {
        let schema = Schema::from_json_schema(&json!({
            "type": "array",
            "items": {"type": "object", "properties": {"a": {"type": "integer"}}}
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let reads = Expression::compile("a > 1").unwrap().reads();
        let uses = service.uses(&reads);
        let json = serde_json::to_value(&uses).unwrap();
        assert_eq!(
            json,
            json!({
                "input": {
                    "$": {"types": ["array"]},
                    "[]": {"types": ["object"]},
                    "[].a": {"whole": true, "types": ["integer"], "required": false}
                },
                "bindings": {}
            })
        );
        assert!(schema.shape_at("[].a").is_some());
        assert_eq!(serde_json::from_value::<Uses>(json).unwrap(), uses);
        assert!(serde_json::from_value::<Uses>(json!({"inputs": {}})).is_err());
    }

    #[test]
    fn an_array_of_unknown_items_beside_a_recursive_one_leaves_the_items_unknown() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "$defs": {"list": {"type": "array", "items": {
                "type": "object",
                "properties": {"a": {"type": "string"}, "next": {"$ref": "#/$defs/list"}}
            }}},
            "properties": {
                "arr": {"anyOf": [{"$ref": "#/$defs/list"}, {"type": "array"}]},
                "known": {"$ref": "#/$defs/list"}
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        let input = &uses(&service, "arr.a")["input"];
        assert_eq!(input["arr[]"], json!({"unknown": true}));
        assert_eq!(input["arr[].a"], json!({"unknown": true, "whole": true}));
        // The list alone keeps its items.
        let input = &uses(&service, "known.a")["input"];
        assert_eq!(input["known[]"], json!({"types": ["object"]}));
    }
}
