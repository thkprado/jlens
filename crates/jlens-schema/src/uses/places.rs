//! The places of a schema that an answer tells of: the paths that an expression reads, or all of
//! them, each with the shapes that the value there may have.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use indexmap::IndexSet;
use jlens_core::reads::Read;

use super::ROOT;
use super::says::{Says, Together};
use crate::address::ByAddress;
use crate::counted::looked;
use crate::room::{Limits, written};
use crate::service::field_insert;
use crate::shape::{
    Definitions, Gathered, JsonType, Pattern, Schema, Sh, Shape, Stands, UNKNOWN, hidden, members,
    referred, single, some_of, telling,
};

/// The shapes that a value may have, each once, in the order they are read.
#[derive(Default)]
pub(super) struct Union<'a> {
    /// Those kept for this value alone, which come first.
    own: Gathered<'a>,
    shared: Option<Rc<Shared<'a>>>,
}

/// What a definition stands for, where that is many shapes, read once for all the places that refer
/// to it: each field of a syntax tree may be any of hundreds of definitions. So is what is asked of
/// them for each of those places.
pub(super) struct Shared<'a> {
    shapes: Vec<Sh<'a>>,
    stands: Stands,
    addresses: OnceCell<HashSet<*const Shape>>,
    by_name: OnceCell<ByName<'a>>,
    telling: OnceCell<Vec<Sh<'a>>>,
    /// What they say of a value, and what those that have types do.
    told: [OnceCell<Together<'a>>; 2],
}

impl<'a> Shared<'a> {
    fn by_name(&self) -> &ByName<'a> {
        self.by_name.get_or_init(|| ByName::of(&self.shapes))
    }

    /// What all of these say of a value, or those that have types alone, where only `typed` are
    /// asked for.
    fn told(&self, typed: bool) -> &Together<'a> {
        let typed = typed && self.stands.untyped;
        self.told[usize::from(typed)].get_or_init(|| {
            looked(self.shapes.len());
            let shapes = self.shapes.iter().map(|s| s.shape);
            Together::of(shapes.filter(|s| !typed || !s.types.is_empty()))
        })
    }
}

impl<'a> Union<'a> {
    pub(super) fn len(&self) -> usize {
        self.own.shapes.len() + self.of_definition().len()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn of_definition(&self) -> &[Sh<'a>] {
        self.shared.as_ref().map_or(&[], |shared| &shared.shapes)
    }

    fn iter(&self) -> impl Iterator<Item = &Sh<'a>> {
        self.with(self.of_definition())
    }

    /// Those kept for this value alone, then `shared`: some of those of the definition.
    fn with<'s>(&'s self, shared: &'s [Sh<'a>]) -> impl Iterator<Item = &'s Sh<'a>> {
        self.own.shapes.iter().chain(shared)
    }

    /// Those that say anything of fields that they do not name, and maybe others.
    fn open(&self) -> impl Iterator<Item = &Sh<'a>> {
        let shared = self.shared.as_ref();
        self.with(shared.map_or(&[], |s| &s.by_name().open))
    }

    /// Those that say anything of items, and maybe others.
    fn arrays(&self) -> impl Iterator<Item = &Sh<'a>> {
        let shared = self.shared.as_ref();
        self.with(shared.map_or(&[], |s| &s.by_name().arrays))
    }

    /// Whether one of them names the field `name`.
    fn names(&self, name: &str) -> bool {
        let shared = self.shared.as_ref();
        (self.own.shapes.iter()).any(|s| s.shape.fields.contains_key(name))
            || shared.is_some_and(|s| s.by_name().listing.contains_key(name))
    }

    /// Whether one of them has no type: the value may be anything.
    pub(super) fn is_untyped(&self) -> bool {
        self.own.shapes.iter().any(|s| s.types.is_empty())
            || self.shared.as_ref().is_some_and(|s| s.stands.untyped)
    }

    /// Adds to `says` what these say of what the value is, or those that have types alone, where only
    /// `typed` are asked for.
    pub(super) fn say<'s>(&'s self, typed: bool, says: &mut Says<'s>) {
        looked(self.own.shapes.len());
        let own = self.own.shapes.iter().map(|s| s.shape);
        own.filter(|s| !typed || !s.types.is_empty())
            .for_each(|shape| says.add(shape));
        if let Some(shared) = &self.shared {
            says.add_all(shared.told(typed));
        }
    }

    /// Adds to `says` what these say of what the value is called.
    pub(super) fn name<'s>(&'s self, says: &mut Says<'s>) {
        (self.own.shapes.iter()).for_each(|s| says.name(s.shape));
        if let Some(shared) = &self.shared {
            says.name_all(shared.told(false));
        }
    }

    /// Adds to `out` those to read to tell the types of all that have any in words ([`telling`]).
    pub(super) fn tell(&self, out: &mut Vec<Sh<'a>>) {
        let read = |s: &'_ Shared<'a>| telling(&s.shapes, true);
        let shared = self.shared.as_ref();
        let shared = shared.map_or(&[][..], |s| s.telling.get_or_init(|| read(s)));
        for shape in self.with(shared) {
            if !shape.types.is_empty() {
                out.push(*shape);
            }
        }
    }

    /// Adds what `at` stands for ([`members`]), or what `some` of its values are ([`some_of`]).
    fn add(&mut self, at: Sh<'a>, some: bool, reading: &mut Reading<'a>) -> Stands {
        let own = !some && !at.types.is_empty();
        if let Some(shared) = reading.shared(at, some) {
            let same = |s: &Rc<_>| Rc::ptr_eq(s, &shared) && !own;
            if self.is_empty() || self.shared.as_ref().is_some_and(same) {
                if own {
                    self.own.add(at);
                }
                // It refers to this definition alone, which has shapes.
                let told = shared.stands;
                self.shared = Some(shared);
                return told;
            }
        }
        let before = self.own.shapes.len();
        if let Some(shared) = self.shared.take() {
            shared.shapes.iter().for_each(|s| self.own.add(*s));
        }
        let told = match some {
            true => {
                some_of(at.shape, at.defs, &mut self.own);
                Stands::default()
            }
            false => members(at.shape, at.defs, &mut self.own),
        };
        reading.hold(Reading::SHAPE * (self.own.shapes.len() - before));
        told
    }
}

/// What the schema has at one place: the shapes as it writes them there, before their
/// references are followed, and the shapes they stand for, which tell what the value may be.
pub(super) struct Place<'a> {
    /// The shapes the value may have; `None` when the schema says nothing of it.
    pub shapes: Option<Union<'a>>,
    /// The shapes written at the place: their own label, description and extensions come
    /// before those of the definitions they refer to.
    pub written: Vec<Sh<'a>>,
    /// Whether it is a required field; `None` for a path that is not a field.
    pub required: Option<bool>,
    /// What some of its values are, where nothing tells what they all are ([`some_of`]): for the
    /// list of fields alone.
    pub some: Union<'a>,
    /// Whether only some of the values of the place that holds it are known to have it.
    pub of_some: bool,
}

impl<'a> Place<'a> {
    fn new(required: Option<bool>) -> Place<'a> {
        Place {
            shapes: Some(Union::default()),
            written: Vec::new(),
            required,
            some: Union::default(),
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

    /// Adds `shape`, written at the place: the value may have the shapes it stands for, and is
    /// not known where they are not.
    fn add(&mut self, shape: &'a Shape, defs: &'a Definitions, reading: &mut Reading<'a>) {
        let at = Sh { shape, defs };
        self.written.push(at);
        reading.hold(Reading::SHAPE);
        let unknown = |all: &mut Union<'a>| all.add(at, false, reading).unknown;
        if self.shapes.as_mut().is_none_or(unknown) {
            self.shapes = None;
        }
    }

    /// Adds the shape of a field that the schema does not name ([`Shape::other_fields`]): one that
    /// says nothing leaves the value not known.
    fn add_other(&mut self, shape: &'a Shape, defs: &'a Definitions, reading: &mut Reading<'a>) {
        self.add(shape, defs, reading);
        if shape.is_alike(&UNKNOWN) {
            self.shapes = None;
        }
    }

    /// Reads what some of the values are, where nothing tells what they all are.
    fn read_some(&mut self, reading: &mut Reading<'a>) {
        if self.shapes.as_ref().is_none_or(Union::is_untyped) {
            for written in &self.written {
                self.some.add(*written, true, reading);
            }
        }
    }
}

/// What is read of a schema for one answer: what many of its places ask for, once, and how much the
/// answer holds.
pub(super) struct Reading<'a> {
    schema: Option<&'a Schema>,
    /// For the list of fields, and not for what an expression reads ([`walk`]).
    listing: bool,
    /// What the definitions that refer to others stand for, or what some of their values are; `None`
    /// where that is few shapes.
    definitions: [ByAddress<Option<Rc<Shared<'a>>>>; 2],
    /// The patterns of the shapes whose other fields were looked for, compiled.
    patterns: ByAddress<Vec<Pattern>>,
    limits: Limits,
    /// About the bytes of all that was found, of which there may be [`Limits::held`].
    held: usize,
    /// A digest of the schema, once the answer has held as much as any may.
    digest: Option<u64>,
    /// Whether the places are the nearest because all of them, as they are found, were more than the
    /// answer may hold.
    chosen: bool,
}

impl<'a> Reading<'a> {
    /// What a place takes, besides the text of its path and [`Self::SHAPE`] for each of its shapes.
    const PLACE: usize = 256;
    const SHAPE: usize = 64;

    fn new(schema: Option<&'a Schema>, listing: bool) -> Self {
        Reading {
            schema,
            listing,
            definitions: Default::default(),
            patterns: ByAddress::default(),
            limits: Limits::now(),
            held: 0,
            digest: None,
            chosen: false,
        }
    }

    /// Counts `bytes` more, and tells whether the answer may hold them.
    fn hold(&mut self, bytes: usize) -> bool {
        self.held = self.held.saturating_add(bytes);
        if self.is_full() && self.digest.is_none() {
            let (bytes, digest) = self.schema.map_or((0, 0), Schema::digest);
            self.digest = Some(digest);
            let of_schema = bytes.saturating_mul(self.limits.of_schema);
            self.limits.held = self.limits.held.max(of_schema);
        }
        !self.is_full()
    }

    /// Whether nothing more is listed, as the answer holds the most that it may.
    fn is_full(&self) -> bool {
        self.held > self.limits.held
    }

    /// Where not all that is read is listed, a digest of the schema: it tells whether what is not may
    /// have changed. The nearest places may fit where all did not, as other positions of tuples are
    /// listed for those that are read alike.
    pub(super) fn left_out(&self) -> Option<String> {
        self.digest
            .filter(|_| self.chosen || self.is_full())
            .map(written)
    }

    /// What the definition that `at` refers to stands for, or what `some` of its values are; `None`
    /// where that is few shapes, or `at` says more than that of them.
    fn shared(&mut self, at: Sh<'a>, some: bool) -> Option<Rc<Shared<'a>>> {
        let Sh { shape, defs } = at;
        let definition = single(shape, defs)?;
        let refers = !definition.references.is_empty();
        let more = some && !shape.some_values.is_empty();
        if more || !refers && !(some && !definition.some_values.is_empty()) {
            return None;
        }
        let address = std::ptr::from_ref(definition).addr();
        if let Some(read) = self.definitions[usize::from(some)].get(address) {
            return read.clone();
        }
        let mut all = Gathered::default();
        let stands = match some {
            true => {
                some_of(shape, defs, &mut all);
                Stands::default()
            }
            false => referred(shape, defs, &mut all),
        };
        let many = all.shapes.len() > self.limits.few;
        let shared = many.then(|| {
            self.hold(Self::SHAPE * all.shapes.len());
            Rc::new(Shared {
                shapes: all.shapes,
                stands,
                addresses: OnceCell::new(),
                by_name: OnceCell::new(),
                telling: OnceCell::new(),
                told: Default::default(),
            })
        });
        let read = &mut self.definitions[usize::from(some)];
        read.or_insert_with(address, || shared).clone()
    }

    /// Whether the list of fields leaves out a value of `at` ([`hidden`]).
    fn hides(&mut self, at: Sh<'a>) -> bool {
        // Of a definition of many shapes all are asked, where all are hidden.
        let alone = !at.hidden && matches!(at.types.as_slice(), [] | [JsonType::Null]);
        let shared = (alone && at.some_values.is_empty()).then(|| self.shared(at, false));
        match shared.flatten() {
            Some(shared) => shared.told(false).hidden,
            None => hidden(at.shape, at.defs),
        }
    }

    /// [`Shape::other_field`], whose patterns are compiled once.
    fn other_field(&mut self, shape: &'a Shape, name: &str) -> Option<&'a Shape> {
        let other = shape.other_fields.as_deref();
        let Some(other) = other.filter(|other| shape.is_object() && !other.patterns.is_empty())
        else {
            return shape.other_field(name);
        };
        let compile = || {
            other
                .patterns
                .iter()
                .map(|(p, _)| Pattern::new(p))
                .collect()
        };
        let address = std::ptr::from_ref(other).addr();
        let patterns = self.patterns.or_insert_with(address, compile);
        looked(patterns.len());
        let mut steps = 0;
        let given = other.given(|at| {
            let (matches, taken) = patterns[at].matches(name);
            steps += Self::SHAPE + taken as usize;
            matches
        });
        self.hold(steps);
        given
    }
}

/// One value to describe.
struct Pending<'a> {
    place: Place<'a>,
    path: String,
    /// What is read of it; `None` under a value read whole, where everything is.
    read: Option<&'a Read>,
    /// The arrays whose items led here with the same fields to read, each with the other shapes of
    /// its value: an array that holds itself leads back to them.
    arrays: Rc<HashSet<*const Shape>>,
}

/// The values under those read whole, still to describe: those that the schema names before the
/// others ([`add_others`]), the nearest to the value read whole first, then in the order of their
/// paths, so that where the listing of a recursive schema stops does not depend on the order the
/// schema is written in.
type Below<'a> = BTreeMap<(Level, String), Place<'a>>;

/// Which of the values read whole one is under, whether the schema names it, and how many steps
/// lead to it from there.
type Level = (usize, bool, usize);

/// The shapes gone through, each for one of several readers.
#[derive(Default)]
struct Seen(HashSet<(usize, *const Shape)>);

impl Seen {
    /// Those of `shapes` that `reader` had not seen, which it now has.
    fn new_of<'a>(&mut self, reader: usize, shapes: &Union<'a>) -> Vec<Sh<'a>> {
        // Those of a definition are all seen once: where they are kept stands for them.
        let shared = match &shapes.shared {
            Some(shared) if self.0.insert((reader, Rc::as_ptr(shared).cast())) => &shared.shapes,
            _ => &[][..],
        };
        looked(shapes.own.shapes.len() + shared.len());
        let mut new = Vec::new();
        for shape in shapes.with(shared) {
            if self.0.insert((reader, shape.shape)) {
                new.push(*shape);
            }
        }
        new
    }
}

/// The places found of a schema that are still to describe, and what all those found weigh.
struct Found<'a> {
    reading: Reading<'a>,
    /// Those that an expression reads, in the order they are found.
    read: VecDeque<Pending<'a>>,
    /// Whether those of the fewest steps are taken first, so that where what is under a shape is
    /// listed once, that is under the nearest place.
    nearest: bool,
    below: Below<'a>,
    weight: usize,
    /// The shapes whose fields were read since they weigh too much ([`Found::MOST`]), each with
    /// what was read of it, and those listed under a value read whole.
    once: Seen,
}

impl<'a> Found<'a> {
    /// The most that places weigh before what is under a shape is listed once: a shape that a
    /// place may have weighs one, and the place itself [`Self::PLACE`]. Each name that an
    /// expression reads doubles the paths of a recursive schema whose values may be arrays of one
    /// another: `a.b`, `a[].b`, `[].a.b`, `[].a[].b`.
    const MOST: usize = 1 << 20;
    const PLACE: usize = 16;

    /// Counts a place at `path`, and tells whether the answer may hold it.
    fn weigh(&mut self, place: &Place, path: &str) -> bool {
        self.weight += Self::PLACE + place.shapes.as_ref().map_or(0, Union::len);
        self.reading.hold(Reading::PLACE + path.len())
    }

    /// Adds a place that an expression reads.
    fn read(&mut self, next: Pending<'a>) {
        if self.weigh(&next.place, &next.path) {
            self.read.push_back(next);
        }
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
        if self.weigh(&place, &path) {
            self.below.insert((level, path), place);
        }
    }

    /// Those of `new` that may be listed, under a value read whole.
    fn listed(&mut self, mut new: Vec<Sh<'a>>) -> Vec<Sh<'a>> {
        if self.weight > Self::MOST {
            new.retain(|s| self.once.0.insert((0, s.shape)));
        }
        new
    }

    /// Whether what `read` reads under `place` is to be listed.
    fn is_followed(&mut self, read: &Read, place: &Place<'a>) -> bool {
        if self.weight <= Self::MOST {
            return true;
        }
        let reader = std::ptr::from_ref(read).addr();
        match place.shapes.as_ref().filter(|shapes| !shapes.is_empty()) {
            Some(shapes) => !self.once.new_of(reader, shapes).is_empty(),
            // Those of a value that the schema says nothing of, too.
            None => self.once.0.insert((reader, std::ptr::null())),
        }
    }
}

/// The most steps from a value read whole to what is listed under it: no value nests more, as it
/// could not be read from JSON.
pub(super) const DEEPEST: usize = 1_000;

/// Whether one of `shapes` is one of `arrays`.
fn meet(shapes: &Union, arrays: &HashSet<*const Shape>) -> bool {
    if arrays.is_empty() {
        return false;
    }
    let shared = |shared: &Rc<Shared>| {
        let of = || shared.shapes.iter().map(|s| std::ptr::from_ref(s.shape));
        !shared
            .addresses
            .get_or_init(|| of().collect())
            .is_disjoint(arrays)
    };
    let own = &shapes.own.shapes;
    looked(own.len());
    own.iter()
        .any(|s| arrays.contains(&std::ptr::from_ref(s.shape)))
        || shapes.shared.as_ref().is_some_and(shared)
}

/// Where the shapes of a list are that say anything of a name, of a field that they do not name, or
/// of items.
struct ByName<'a> {
    /// Those that list each name: few do.
    listing: HashMap<&'a str, Vec<usize>>,
    /// Where those that may have any name are, and these.
    any: Vec<usize>,
    open: Vec<Sh<'a>>,
    arrays: Vec<Sh<'a>>,
}

impl<'a> ByName<'a> {
    fn of(shapes: &[Sh<'a>]) -> Self {
        let mut by_name = ByName {
            listing: HashMap::new(),
            any: Vec::new(),
            open: Vec::new(),
            arrays: Vec::new(),
        };
        for (at, of) in shapes.iter().enumerate() {
            let shape = of.shape;
            looked(1 + shape.fields.len());
            for name in shape.fields.keys() {
                by_name.listing.entry(name).or_default().push(at);
            }
            // An object of which no field is told may have any ([`Shape::other_field`]).
            if shape.other_fields.is_some() || shape.fields.is_empty() && shape.is_object() {
                by_name.any.push(at);
                by_name.open.push(*of);
            }
            let array = shape.types.contains(&JsonType::Array);
            if array || shape.items.is_some() || !shape.prefix_items.is_empty() {
                by_name.arrays.push(*of);
            }
        }
        by_name
    }

    /// Adds to `having` those of `shapes`, whose places these are, that may have the field `name`.
    fn having(&self, name: &str, shapes: &[Sh<'a>], having: &mut Vec<Sh<'a>>) {
        let listing = self.listing.get(name).map_or(&[][..], Vec::as_slice);
        let mut all = [listing, &self.any].concat();
        all.sort_unstable();
        all.dedup();
        having.extend(all.into_iter().map(|at| shapes[at]));
    }
}

/// The shapes of a value, to look for each of their fields ([`field_of`]).
struct Having<'a, 's> {
    shapes: &'s Union<'a>,
    /// Where those of this value alone are by name, if many.
    own: Option<Box<ByName<'a>>>,
}

impl<'a, 's> Having<'a, 's> {
    const FEW: usize = 32;

    /// To look for so many `names`.
    fn of(shapes: &'s Union<'a>, names: usize) -> Self {
        let own = &shapes.own.shapes;
        let many = own.len() > Self::FEW && {
            // As many looks as each name takes in each shape, or as each has names.
            let listed: usize = own.iter().map(|s| s.shape.fields.len()).sum();
            names * own.len() > listed
        };
        let own = many.then(|| Box::new(ByName::of(own)));
        Having { shapes, own }
    }

    fn field(&self, name: &str, reading: &mut Reading<'a>) -> Option<(Place<'a>, bool)> {
        let own = &self.shapes.own.shapes;
        if self.own.is_none() && self.shapes.shared.is_none() {
            return field_of(own, name, reading);
        }
        let mut having = Vec::new();
        match &self.own {
            Some(by_name) => by_name.having(name, own, &mut having),
            None => having.extend_from_slice(own),
        }
        if let Some(shared) = &self.shapes.shared {
            (shared.by_name()).having(name, &shared.shapes, &mut having);
        }
        let mut found = field_of(&having, name, reading)?;
        if having.len() < self.shapes.len() {
            found.0.required = Some(false);
        }
        Some(found)
    }
}

/// The field `name` of a value that may have any of `shapes`, required where every shape
/// requires it, as a branch of `anyOf` that lacks it does not, and whether the first shape that
/// lists it hides it ([`Shape::hidden`]), for a list of fields. `None` when none has it; no shapes
/// when one is open to it with a shape it does not know ([`Shape::other_field`]).
fn field_of<'a>(
    shapes: &[Sh<'a>],
    name: &str,
    reading: &mut Reading<'a>,
) -> Option<(Place<'a>, bool)> {
    let mut found: Option<Place<'a>> = None;
    let mut hidden = None;
    let mut lacking = false;
    looked(shapes.len());
    for shape in shapes {
        let field = shape.shape.fields.get(name);
        let other = match field {
            Some(_) => None,
            None => reading.other_field(shape.shape, name),
        };
        if field.is_none() && other.is_none() {
            lacking = true;
            continue;
        }
        let place = found.get_or_insert_with(|| Place::new(Some(true)));
        if let Some(field) = field {
            let at = Sh {
                shape: &field.shape,
                defs: shape.defs,
            };
            if hidden.is_none() {
                hidden = Some(reading.listing && reading.hides(at));
            }
            place.add(&field.shape, shape.defs, reading);
        } else if let Some(other) = other {
            place.add_other(other, shape.defs, reading);
        }
        let required = field.is_some_and(|f| f.required);
        place.required = Some(place.required == Some(true) && required);
    }
    found.map(|mut place| {
        if lacking {
            place.required = Some(false);
        }
        (place, hidden == Some(true))
    })
}

/// The names of the fields that `shapes` list, each once.
fn names_of<'a>(shapes: &[Sh<'a>]) -> IndexSet<&'a str> {
    let mut names = IndexSet::new();
    for shape in shapes {
        for name in shape.shape.fields.keys() {
            names.insert(name.as_str());
        }
    }
    names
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
fn items_of<'a>(shapes: &Union<'a>, reading: &mut Reading<'a>) -> Option<Place<'a>> {
    let mut found: Option<Place<'a>> = None;
    let mut open = false;
    for shape in shapes.arrays() {
        let Some(items) = items_in(shape.shape, reading.listing) else {
            open |= shape.types.contains(&JsonType::Array);
            continue;
        };
        found
            .get_or_insert_with(|| Place::new(None))
            .add(items, shape.defs, reading);
    }
    if open && let Some(place) = &mut found {
        place.shapes = None;
    }
    found
}

/// Adds to `found`, at `level`, the fields that a value of any of `shapes`, at `path`, may have and
/// that they do not name, by what stands for the names in a path: `/…/` for those that a pattern
/// matches, and `*` for any other ([`Shape::other_fields`]).
fn add_others<'a>(shapes: &Union<'a>, found: &mut Found<'a>, level: Level, path: &str) {
    let mut others: BTreeMap<(Level, String), Place<'a>> = BTreeMap::new();
    for shape in shapes.open().filter(|s| s.is_object()) {
        let mut add = |name: String, other: &'a Shape| {
            let path = join(path, name);
            found.weight += Found::PLACE;
            found.reading.hold(Reading::PLACE + path.len());
            let place = others.entry((level, path));
            let place = place.or_insert_with(|| Place::new(Some(false)));
            place.add_other(other, shape.defs, &mut found.reading);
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
        // What one shape alone says of them is not all.
        if found.reading.is_full() {
            return;
        }
    }
    for (key, place) in others {
        found.below.insert(key, place);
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

/// How many positions of a value that may have any of `shapes` one of them tells apart: of the
/// longest tuple ([`Shape::prefix_items`]).
fn positions_of(shapes: &Union) -> usize {
    let longest = shapes.arrays().map(|s| s.prefix_items.len()).max();
    longest.unwrap_or(0)
}

/// What a literal index reads at the position `at` of all of `shapes`, where one is a tuple.
fn position_of<'a>(shapes: &Union<'a>, at: usize, reading: &mut Reading<'a>) -> Place<'a> {
    let mut place = Place::new(None);
    let arrays = shapes.arrays();
    for shape in arrays.filter(|s| s.types.contains(&JsonType::Array)) {
        let items = shape.shape.prefix_items.get(at);
        match items.or(shape.shape.known_items()) {
            Some(items) => place.add(items, shape.defs, reading),
            None => place.shapes = None,
        }
    }
    place
}

/// The path of the field `name` of the value at `path`. As long as it needs to be, as `format!` would
/// make it twice that: a thousand paths may be of a thousand long names each.
fn join(path: &str, name: String) -> String {
    match path {
        "" => name,
        path => [path, ".", &name].concat(),
    }
}

/// Each path that an answer lists, with what the schema has there and whether it is read whole.
pub(super) type Listed<'a> = BTreeMap<String, (Place<'a>, bool)>;

/// The paths `read` reaches in a value described by `schema`, with what was read of the schema for
/// them: its shapes stay in memory as long as that does. `listing` leaves out the hidden fields
/// ([`Shape::hidden`]) and what is under them, as completion does, and what the schema tells of
/// no field by its name: what [`add_others`] and [`position_of`] give. It adds what only some of
/// the values are known to have ([`Place::some`]), which no expression is told to use.
pub(super) fn walk<'a>(
    schema: Option<&'a Schema>,
    read: &'a Read,
    listing: bool,
) -> (Listed<'a>, Reading<'a>) {
    match list(Reading::new(schema, listing), read, false) {
        (Some(listed), reading) => (listed, reading),
        (None, before) => {
            // The digest of the schema is the same.
            let reading = Reading {
                limits: before.limits,
                digest: before.digest,
                chosen: before.is_full(),
                ..Reading::new(schema, listing)
            };
            let (listed, reading) = list(reading, read, true);
            (listed.unwrap_or_default(), reading)
        }
    }
}

/// What [`walk`] gives; `None` where the places weigh more than [`Found::MOST`], or more than an
/// answer may hold, but for those taken by the `nearest`.
fn list<'a>(
    reading: Reading<'a>,
    read: &'a Read,
    nearest: bool,
) -> (Option<Listed<'a>>, Reading<'a>) {
    let (schema, listing) = (reading.schema, reading.listing);
    let mut out = BTreeMap::new();
    let mut found = Found {
        reading,
        read: VecDeque::new(),
        nearest,
        below: BTreeMap::new(),
        weight: 0,
        once: Seen::default(),
    };
    let mut root = match schema {
        Some(_) => Place::new(None),
        None => Place::unknown(),
    };
    if let Some(schema) = schema {
        root.add(&schema.root, &schema.definitions, &mut found.reading);
    }
    // Listed whatever it takes: it says that what is not listed is not.
    found.weigh(&root, "");
    // Iterative, so that a deep schema cannot overflow the stack.
    found.read.push_back(Pending {
        place: root,
        path: String::new(),
        read: Some(read),
        arrays: Rc::default(),
    });
    // The values read whole so far, and the shapes listed under each: a recursive schema
    // leads back to them, and what is under a shape is listed once.
    let mut wholes = 0;
    let mut listed = Seen::default();
    // The shapes that positions had where the same fields were read of them: definitions of
    // tuples lead to one another by many paths.
    let mut placed = Seen::default();
    loop {
        let full = found.reading.is_full();
        if !nearest && (full || found.weight > Found::MOST) {
            return (None, found.reading);
        }
        let (next, level) = match found.next_read() {
            Some(next) => (next, None),
            None => match found.below.pop_first() {
                Some(((level, path), place)) => (
                    Pending {
                        place,
                        path,
                        read: None,
                        arrays: Rc::default(),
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
            mut arrays,
        } = next;
        if listing {
            place.read_some(&mut found.reading);
        }
        let followed = !full && read.is_none_or(|read| found.is_followed(read, &place));
        match (read, &place.shapes) {
            _ if !followed => {}
            (Some(read @ Read::Fields(fields)), Some(shapes)) => {
                // A path step maps over arrays: the same fields are read of the items, unless
                // the array holds itself, which they were read of already.
                let (mut items, mut positions) = (None, 0);
                if !fields.is_empty() && !meet(shapes, &arrays) {
                    items = items_of(shapes, &mut found.reading);
                    positions = positions_of(shapes);
                }
                let having = Having::of(shapes, fields.len());
                for (name, field) in fields {
                    if found.reading.is_full() {
                        break;
                    }
                    let place = match having.field(name, &mut found.reading) {
                        Some((place, _)) => place,
                        // A field of an array's items is looked for there.
                        None if items.is_some() => continue,
                        None => Place::unknown(),
                    };
                    found.read(Pending {
                        place,
                        path: join(&path, field_insert(name)),
                        read: Some(field),
                        arrays: Rc::default(),
                    });
                }
                if positions > 0 || items.is_some() {
                    found.reading.hold(shapes.len());
                    let shapes = shapes.iter().map(|s| std::ptr::from_ref(s.shape));
                    Rc::make_mut(&mut arrays).extend(shapes);
                }
                // An index may take one position of a tuple, and the fields be read of it alone.
                for at in 0..positions {
                    let place = position_of(shapes, at, &mut found.reading);
                    if found.reading.is_full() {
                        break;
                    }
                    let reader = std::ptr::from_ref(read).addr();
                    let new = |shapes| !placed.new_of(reader, shapes).is_empty();
                    if place.shapes.as_ref().is_none_or(new) {
                        found.read(Pending {
                            place,
                            path: [&path, "[", &at.to_string(), "]"].concat(),
                            read: Some(read),
                            arrays: Rc::clone(&arrays),
                        });
                    }
                }
                if let Some(items) = items {
                    found.read(Pending {
                        place: items,
                        path: [&path, "[]"].concat(),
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
                        arrays: Rc::default(),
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
                let new = match depth < DEEPEST {
                    true => found.listed(listed.new_of(whole, shapes)),
                    false => Vec::new(),
                };
                let names = names_of(&new);
                let level = (whole, unnamed, depth + 1);
                if !names.is_empty() {
                    let having = Having::of(shapes, names.len());
                    for name in names {
                        match having.field(name, &mut found.reading) {
                            Some((_, true)) => {}
                            Some((mut inside, false)) => {
                                inside.of_some = place.of_some;
                                found.under(level, join(&path, field_insert(name)), inside);
                            }
                            None => {}
                        }
                        if found.reading.is_full() {
                            break;
                        }
                    }
                }
                if new.iter().any(|s| items_in(s.shape, listing).is_some())
                    && let Some(mut items) = items_of(shapes, &mut found.reading)
                {
                    items.of_some = place.of_some;
                    found.under(level, [&path, "[]"].concat(), items);
                }
                if !new.is_empty() && !listing {
                    let level = (whole, true, depth + 1);
                    add_others(shapes, &mut found, level, &path);
                    for at in 0..positions_of(shapes) {
                        let place = position_of(shapes, at, &mut found.reading);
                        found.under(level, [&path, "[", &at.to_string(), "]"].concat(), place);
                        if found.reading.is_full() {
                            break;
                        }
                    }
                }
            }
            (Some(Read::Whole) | None, None) => {}
        }
        if !place.some.is_empty() && !full {
            // After all that is known of every value, which it leads to none of.
            let (whole, _, depth) = level.unwrap_or((wholes.max(1), true, 0));
            let level = (whole, true, depth + 1);
            let (known, some) = (&place.shapes, &place.some);
            let new = match depth < DEEPEST {
                true => listed.new_of(whole, some),
                false => Vec::new(),
            };
            let names = names_of(&new);
            let having = Having::of(some, names.len());
            for name in names {
                if !known.as_ref().is_some_and(|known| known.names(name))
                    && let Some((mut inside, false)) = having.field(name, &mut found.reading)
                {
                    inside.required = Some(false);
                    inside.of_some = true;
                    found.under(level, join(&path, field_insert(name)), inside);
                }
                if found.reading.is_full() {
                    break;
                }
            }
            let items = |known: &Union| known.arrays().any(|s| s.shape.items.is_some());
            if !known.as_ref().is_some_and(items)
                && new.iter().any(|s| s.items.is_some())
                && let Some(mut items) = items_of(some, &mut found.reading)
            {
                items.of_some = true;
                found.under(level, [&path, "[]"].concat(), items);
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
    (Some(out), found.reading)
}
