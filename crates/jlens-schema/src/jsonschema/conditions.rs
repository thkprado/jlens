//! What schemas say of some of the values of a place only, kept until all that is said of the place
//! is read.
//!
//! A shape says what every value of its place is, so what a schema says is read into it only where
//! that schema holds for them all. Others hold for some: `then`, `dependentSchemas`, a branch of
//! `anyOf` beside one that says nothing of the value or of the field. They narrow nothing of what
//! holds for all the values, and where nothing does, the values are not known: those they do not
//! hold for may be anything. But they do tell of fields that the object may have, which no warning
//! may then say it has not. The same is true of a schema that only names a field, `required` or
//! `dependentRequired` ([`named`]).
//!
//! So each is kept, whole, beside the shape of its place ([`Shape::conditions`]), and added to it
//! when nothing more is to be read ([`settle`]), or, where nothing tells what the values are, left
//! as what some of them are ([`tell_some`]). A shape inside another, a field or an item, may
//! itself be what some of the schemas say ([`of_some`]): what is said beside it from then on is
//! said of the other values too ([`Conditions::own`]).

use std::cell::Cell;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use indexmap::{IndexMap, IndexSet};

use super::{
    Copies, FEW_LISTED, Holds, add_types, annotate, any_length, drop_repeats, either, is_closed,
    knows_items, merge_all, one_number, other_shapes, union_others,
};
use crate::counted::looked;
use crate::shape::{
    Conditions, Definitions, Field, JsonType, LOST, MAX_LEVELS, OtherFields, Pattern, Shape,
    UNKNOWN,
};

/// Whether something tells what the values of `shape` are: their types, the definitions they have
/// the shape of, or a list of them.
pub(super) fn is_told(shape: &Shape) -> bool {
    !shape.types.is_empty() || !shape.references.is_empty() || shape.enumeration.is_some()
}

/// Whether the values of `shape` may be of other types than those that it tells: no `type` gives
/// these ([`Shape::implied`]), nor does a definition besides, as far as is known here.
pub(super) fn is_open(shape: &Shape) -> bool {
    shape.implied && !shape.bounded
}

/// Whether nothing is said of the values of `shape`, a field, but that it is there.
pub(super) fn is_named(shape: &Shape) -> bool {
    !is_told(shape) && !shape.lost && shape.conditions.is_none()
}

/// Whether what `shape` says is said of some of the values only.
pub(super) fn of_some(shape: &Shape) -> bool {
    shape.partial || shape.elsewhere
}

/// Whether `shape` tells what all the values are, and not some of them only.
pub(super) fn tells_all(shape: &Shape) -> bool {
    is_told(shape) && !of_some(shape)
}

/// Marks what `shape` says as said of some of the values only, those of the schemas read so far:
/// others say nothing of theirs ([`Shape::partial`]). A field that some of the objects do not have
/// is one that the others may have.
pub(super) fn limit(shape: &mut Shape) {
    close(shape);
    shape.partial = true;
    shape.absent = false;
}

/// [`limit`], where the other values have the shape of a definition ([`Shape::elsewhere`]).
pub(super) fn limit_beside(shape: &mut Shape) {
    close(shape);
    shape.elsewhere = true;
    shape.absent = false;
}

/// Makes what was said beside `shape` so far said of its values alone.
fn close(shape: &mut Shape) {
    if !of_some(shape) {
        own_all(shape);
    }
}

/// Makes all that was said beside `shape` said of its values alone.
pub(super) fn own_all(shape: &mut Shape) {
    if let Some(conditions) = &mut shape.conditions {
        conditions.own = conditions.said.len();
    }
}

/// Takes from `shape`, which is said of some of the values only, what was said beside it of the
/// others too.
pub(super) fn take_others(shape: &mut Shape) -> Vec<Shape> {
    match &mut shape.conditions {
        Some(conditions) if shape.partial || shape.elsewhere => {
            conditions.said.split_off(conditions.own)
        }
        _ => Vec::new(),
    }
}

/// [`take_others`], as shapes that the values have besides those of `shape`. The values that one
/// lists narrow those of the schemas beside it, and are not all that it has here.
pub(super) fn other_branches(shape: &mut Shape) -> Vec<Shape> {
    let mut others = take_others(shape);
    others.iter_mut().for_each(|other| other.enumeration = None);
    others
}

/// Leaves nothing known of the values of `shape` but its annotations, whatever else is said of
/// them: what a schema says of them was left out.
pub(super) fn lose(shape: &mut Shape) {
    let mut before = std::mem::replace(shape, Shape::lost());
    annotate(shape, &mut before);
    shape.hidden = before.hidden;
    shape.partial = before.partial;
    shape.elsewhere = before.elsewhere;
}

/// Leaves nothing known of the fields of `shape` but the names of those it lists, whatever else is
/// said of them ([`lose`]).
pub(super) fn lose_fields(shape: &mut Shape) {
    (shape.fields.values_mut()).for_each(|field| lose(&mut field.shape));
    shape.other_fields = Some(Box::new(lost_fields()));
}

/// Says of the fields that wait beside `shape` what one of `mine` and `theirs`, the other fields of
/// two schemas that hold together, says of any field, where the other closes the object: what lists
/// them gives them to the object all the same. So may a definition, one that `shape` refers to
/// (`refers`) or that one of what waits does: the rest is kept beside it for the fields of that.
pub(super) fn keep_rest(
    shape: &mut Shape,
    mut refers: bool,
    mine: &OtherFields,
    theirs: &OtherFields,
    copies: &mut Copies,
) {
    let (other, rest) = match (&mine.rest, &theirs.rest) {
        (Some(rest), None) => (mine, rest),
        (None, Some(rest)) => (theirs, rest),
        _ => return,
    };
    if rest.says_nothing() {
        return;
    }
    refers |= !shape.references.is_empty();
    let waiting = shape.conditions.iter_mut();
    let mut waiting: Vec<&mut Shape> = waiting.flat_map(|c| &mut c.said).collect();
    while let Some(said) = waiting.pop() {
        if !copies.spend(1 + said.fields.len() as u64) {
            return lose(shape);
        }
        refers |= !said.references.is_empty();
        // One that is only named is one that the object is closed to.
        let speaks = |_: &str, shape: &Shape| !is_named(shape);
        say_others(&mut said.fields, 0, &speaks, other, false, copies);
        waiting.extend(said.conditions.iter_mut().flat_map(|c| &mut c.said));
    }
    if refers {
        let mut said = object_of(OtherFields {
            patterns: Vec::new(),
            rest: Some(Box::new(copies.copy_beside(rest))),
        });
        limit_beside(&mut said);
        limit(&mut said);
        add_condition(shape, said, copies);
    }
}

/// What a schema that only says what the other fields of an object are says of a value.
pub(super) fn object_of(other: OtherFields) -> Shape {
    let mut shape = Shape::default();
    shape.types.push(JsonType::Object);
    shape.implied = true;
    shape.other_fields = Some(Box::new(other));
    shape
}

/// The other fields of an object that may have any, of which nothing is known. The pattern matches
/// every name: a schema that closes the object, which holds beside this one, does not take those
/// names from it.
pub(super) fn lost_fields() -> OtherFields {
    OtherFields {
        patterns: vec![(String::new(), Shape::lost())],
        rest: Some(Box::new(Shape::lost())),
    }
}

/// Whether `other` is [`lost_fields`]: whatever another schema says of the fields, nothing is known
/// of them.
pub(super) fn are_lost(other: &OtherFields) -> bool {
    matches!(&other.patterns[..], [(pattern, shape)] if pattern.is_empty() && shape.lost)
}

/// Leaves nothing known of the items of `shape`, whatever else is said of them ([`lose`]).
pub(super) fn lose_items(shape: &mut Shape) {
    shape.prefix_items = Vec::new();
    shape.items = Some(Box::new(Shape::lost()));
}

/// Leaves `shape` unknown, what it says being said of some of the values only.
pub(super) fn doubt(shape: &mut Shape, copies: &mut Copies) {
    let mut said = std::mem::take(shape);
    annotate(shape, &mut said);
    shape.hidden = said.hidden;
    limit(&mut said);
    add_condition(shape, said, copies);
}

/// What a schema that only names some fields says of its values, those of them that are objects:
/// they may have these fields. It gives no type.
pub(super) fn named(names: Vec<String>) -> Shape {
    let mut shape = Shape::default();
    shape.fields = names
        .into_iter()
        .map(|name| (name, Field::default()))
        .collect();
    shape
}

/// Keeps `said`, what a schema says of the values of `shape` that narrows nothing, until all that
/// is said of them is read ([`settle`]). It holds for some of them only where it is [`of_some`],
/// and then what is said beside it of the others too is said of `shape` as well.
pub(super) fn add_condition(shape: &mut Shape, mut said: Shape, copies: &mut Copies) {
    copies.unsettled = true;
    let mut others = take_others(&mut said);
    drop_names(&mut said);
    add_one(shape, said, copies);
    while let Some(mut other) = others.pop() {
        others.append(&mut take_others(&mut other));
        drop_names(&mut other);
        limit(&mut other);
        add_one(shape, other, copies);
    }
}

/// [`add_condition`], for what is said of the values of `said` alone.
fn add_one(shape: &mut Shape, mut said: Shape, copies: &mut Copies) {
    looked(1);
    // Nothing adds a field to the objects that do not have it.
    if shape.absent {
        return;
    }
    if said.lost {
        lose(shape);
    }
    if shape.lost {
        return;
    }
    list_of_types(&mut said);
    if is_told(&said) {
        return shape.conditions.get_or_insert_default().said.push(said);
    }
    if of_some(shape) && is_told(shape) {
        // Nothing holds for all the values, and one that says nothing holds for some.
        doubt(shape, copies);
    }
    let partial = of_some(&said);
    if let Some(inside) = said.conditions.take() {
        add_all(shape, inside.said, partial);
    }
    if !said.fields.is_empty() {
        shape.conditions.get_or_insert_default().said.push(said);
    }
}

/// Leaves in `said`, a condition, the values it lists only beside their types, which tell what it
/// is of. The list narrows, as its bounds do, and nothing reads it but where nothing tells what the
/// values are ([`tell_some`]).
fn list_of_types(said: &mut Shape) {
    if said.types.is_empty() {
        said.enumeration = None;
    }
}

/// Adds `conditions`, those of another schema of the values of `shape`, to its own. Where that
/// schema holds for some of the values only (`partial`), so do they.
pub(super) fn add_all(shape: &mut Shape, mut conditions: Vec<Shape>, partial: bool) {
    if partial {
        conditions.iter_mut().for_each(limit);
    }
    let mine = &mut shape.conditions.get_or_insert_default().said;
    match mine.is_empty() {
        true => *mine = conditions,
        false => {
            looked(conditions.len());
            mine.append(&mut conditions);
        }
    }
}

/// Leaves out of what waits beside `shape`, of which no more is to be read, the names of the fields
/// that its objects have for all their values, or that they are closed to.
fn drop_names(shape: &mut Shape) {
    let Some(mut conditions) = shape.conditions.take() else {
        return;
    };
    let closed = shape.other_fields.as_deref().is_some_and(is_closed);
    let has = |name: &String| match shape.fields.get(name) {
        Some(field) => !of_some(&field.shape),
        None => closed,
    };
    let mut pending: Vec<&mut Shape> = conditions.said.iter_mut().collect();
    while let Some(said) = pending.pop() {
        said.fields
            .retain(|name, field| !(is_named(&field.shape) && has(name)));
        pending.extend(said.conditions.iter_mut().flat_map(|c| &mut c.said));
    }
    shape.conditions = Some(conditions);
}

/// Leaves of what waits beside `branch`, of which no more is to be read before it is one shape of
/// a value among others, what it does not say itself: nothing tells, once it is, which of the
/// others are its own.
pub(super) fn settle_branch(branch: &mut Shape) {
    drop_names(branch);
    let Some(mut conditions) = branch.conditions.take() else {
        return;
    };
    let mut waiting = conditions.said;
    waiting.reverse();
    conditions.said = Vec::with_capacity(waiting.len());
    // Those said of the branch's values alone are the first, on top of those said of others too.
    let others = waiting.len().saturating_sub(conditions.own);
    conditions.own = 0;
    let mut own = true;
    while let Some(mut said) = waiting.pop() {
        own &= waiting.len() >= others;
        let beside = said.conditions.take_if(|_| said.implied);
        let partial = of_some(&said);
        match of_types(said, branch) {
            Some(mut said) => {
                if beside.is_some() {
                    said.conditions = beside;
                }
                if is_told(&said) || said.holds_shapes() {
                    conditions.own += usize::from(own);
                    conditions.said.push(said);
                }
            }
            // What waits beside keywords of objects may speak of the values that are none.
            None => {
                let mut beside = beside.unwrap_or_default().said;
                if partial {
                    beside.iter_mut().for_each(limit);
                }
                waiting.extend(beside.into_iter().rev());
            }
        }
    }
    if branch.implied {
        let mut types = Vec::new();
        let mut pending: Vec<&Shape> = conditions.said.iter().collect();
        while let Some(said) = pending.pop() {
            types.extend(&said.types);
            if said.implied {
                pending.extend(said.conditions.iter().flat_map(|c| &c.said));
            }
        }
        add_types(branch, &types);
    }
    close_own(branch, &mut conditions.said);
    if !conditions.said.is_empty() {
        conditions.own = conditions.own.min(conditions.said.len());
        branch.conditions = Some(conditions);
    }
}

/// Whether `said`, a condition of a shape, is what closes the objects of the shape itself to other
/// fields, or to all but those of its patterns, where the others are those of definitions
/// (`beside_definitions`): it waits for what else is said of the fields of these.
fn closes_own(said: &Shape) -> bool {
    said.elsewhere && !said.partial && said.other_fields.is_some()
}

/// Closes the objects of `shape` itself as one of `said`, which waited beside it, does
/// ([`closes_own`]): no more is to be read of them.
fn close_own(shape: &mut Shape, said: &mut Vec<Shape>) {
    if shape.other_fields.is_none()
        && let Some(at) = said.iter().position(closes_own)
    {
        shape.other_fields = said.remove(at).other_fields.take();
    }
}

/// Whether what waits beside `shape` may give it fields that it does not list.
pub(super) fn waits_for_fields(shape: &Shape) -> bool {
    let gives = |said: &Shape| {
        !said.fields.is_empty()
            || said
                .other_fields
                .as_deref()
                .is_some_and(|other| !is_closed(other))
            || !said.references.is_empty()
            || said.conditions.is_some()
    };
    shape
        .conditions
        .iter()
        .flat_map(|conditions| &conditions.said)
        .any(gives)
}

/// What `said`, a condition of `shape`, says of the values that this has: those of the types that
/// it declares, where they are all known. `None` where it says nothing of them.
fn of_types(mut said: Shape, shape: &Shape) -> Option<Shape> {
    if shape.implied || shape.types.is_empty() || !shape.references.is_empty() {
        return Some(said);
    }
    let has = |t: JsonType| shape.types.iter().any(|u| one_number(*u) == one_number(t));
    let told = is_told(&said);
    said.types.retain(|t| has(*t));
    list_of_types(&mut said);
    let speaks = if told {
        is_told(&said)
    } else {
        has(JsonType::Object)
    };
    speaks.then_some(said)
}

/// What the definitions say, as far as the places that refer to them ask once all are read
/// ([`settle`]).
pub(super) struct Defined {
    /// The names of the definitions, in the order of `definitions`.
    names: IndexSet<String>,
    definitions: Vec<Definition>,
    /// How many times what some references lead to was looked for ([`Defined::reached`]).
    walks: Cell<usize>,
    /// How many places took what some of them say ([`Defined::add_beside`]).
    places: Cell<usize>,
}

/// What one of [`Defined`] says of a value.
struct Definition {
    /// Its types ([`Shape::types`]), and whether it may have others ([`is_open`]).
    types: Vec<JsonType>,
    open: bool,
    /// The definitions it refers to, by their places; `None` for one that is nowhere.
    references: Vec<Option<usize>>,
    /// The names of the fields it lists, and of each, in the same order, whether all its objects may
    /// have it and not some of them only, and whether it says more of it than that it is there.
    fields: IndexSet<String>,
    listed: Vec<(bool, bool)>,
    /// Whether the object may have any field, or some that it does not list (`Some`), and whether it
    /// says more of these than that they may be there.
    any: bool,
    others: Option<bool>,
    /// Where it does not tell what its values are itself, but may refer to definitions that do,
    /// what is said of some of them, or that it is lost.
    said: Vec<Shape>,
    /// Whether something waits beside its shape, which is not among what is known here.
    waits: bool,
    /// Whether it says something of the items of its arrays, and whether it is of those of some of
    /// the arrays only: those of a schema that no `type` tells of.
    items: bool,
    some_items: bool,
    /// The last of the walks that met it.
    met: Cell<usize>,
    /// The last of the places that took what it says.
    taken: Cell<usize>,
}

impl Definition {
    /// What is known here of the values of the definition: their types, and the names of the
    /// fields. What else it says, of a field, of the others or of the items, is there as lost
    /// ([`Shape::lost`]): what another schema says of the same is not all.
    fn aside(&self) -> Shape {
        let mut shape = named(self.fields.iter().cloned().collect());
        for (field, (_, told)) in shape.fields.values_mut().zip(&self.listed) {
            field.shape.lost = *told;
        }
        shape.types = self.types.clone();
        shape.implied = self.open;
        shape.items = self.items.then(|| Box::new(Shape::lost()));
        if let Some(told) = self.others
            && shape.is_object()
        {
            let mut rest = Shape::default();
            rest.lost = told;
            shape.other_fields = Some(Box::new(OtherFields {
                patterns: Vec::new(),
                rest: Some(Box::new(rest)),
            }));
        }
        shape
    }
}

/// The other fields of an object that may have any, of which its schema says nothing.
pub(super) fn any_fields() -> OtherFields {
    OtherFields {
        patterns: Vec::new(),
        rest: Some(Box::default()),
    }
}

/// The definitions that some references lead to ([`Defined::reached`]), but for those that only
/// refer to others.
#[derive(Default)]
struct Reached<'d> {
    /// Those that tell what the value is.
    members: Vec<&'d Definition>,
    /// Those that do not.
    unknown: Vec<&'d Definition>,
    /// Those that refer to others, and say something beside of some of the values.
    beside: Vec<&'d Definition>,
    /// Whether a reference leads to nothing.
    nowhere: bool,
}

impl Reached<'_> {
    /// Whether they tell what the value is, whichever it has the shape of.
    fn tell(&self) -> bool {
        self.unknown.is_empty() && !self.nowhere
    }
}

impl Defined {
    pub(super) fn new(definitions: &Definitions, copies: &mut Copies) -> Defined {
        let names: IndexSet<String> = definitions.keys().cloned().collect();
        let definition = |shape: &Shape| {
            let (any, others) = match shape.other_fields.as_deref() {
                Some(other) if is_closed(other) => (false, None),
                Some(other) => (
                    other.rest.is_some() && gives_all(other),
                    Some(!given(other).all(is_named)),
                ),
                None if shape.fields.is_empty() => (true, Some(false)),
                None => (false, None),
            };
            let fields = shape.fields.iter().filter(|(_, f)| !f.shape.absent);
            let of = |f: &Field| (!f.shape.partial, !is_named(&f.shape));
            let lost = shape.lost.then_some(&*LOST);
            let untold = shape.types.is_empty() && shape.enumeration.is_none();
            let said = shape.conditions.iter().filter(|_| untold);
            let said = said.flat_map(|conditions| &conditions.said).chain(lost);
            let references = shape.references.iter().map(|name| names.get_index_of(name));
            let items = shape.prefix_items.iter().chain(shape.items.as_deref());
            Definition {
                types: shape.types.clone(),
                open: is_open(shape),
                references: references.collect(),
                fields: fields.clone().map(|(name, _)| name.clone()).collect(),
                listed: fields.map(|(_, field)| of(field)).collect(),
                any,
                others,
                said: said.map(|said| copies.copy_beside(said)).collect(),
                waits: shape.conditions.is_some(),
                items: !items.clone().all(is_named),
                some_items: is_open(shape) && items.clone().any(|items| items.partial),
                met: Cell::new(0),
                taken: Cell::new(0),
            }
        };
        let definitions = definitions.values().map(definition).collect();
        Defined {
            names,
            definitions,
            walks: Cell::new(0),
            places: Cell::new(0),
        }
    }

    /// The definitions that `references` lead to for the same value; `None` past the budget.
    fn reached(&self, references: &[String], copies: &mut Copies) -> Option<Reached<'_>> {
        let walk = self.walks.get() + 1;
        self.walks.set(walk);
        let mut reached = Reached::default();
        let mut pending: Vec<Option<usize>> = (references.iter())
            .map(|name| self.names.get_index_of(name))
            .collect();
        while let Some(at) = pending.pop() {
            if !copies.spend(STEPS_PER_DEFINITION) {
                return None;
            }
            let Some(at) = at else {
                reached.nowhere = true;
                continue;
            };
            let definition = &self.definitions[at];
            if definition.met.replace(walk) == walk {
                continue;
            }
            pending.extend(&definition.references);
            if !definition.types.is_empty() {
                reached.members.push(definition);
            } else if definition.references.is_empty() {
                reached.unknown.push(definition);
            } else if !definition.said.is_empty() {
                reached.beside.push(definition);
            }
        }
        Some(reached)
    }

    /// Whether one of the definitions that what waits beside `shape` refers to does not tell what
    /// its values are.
    fn untold_beside(&self, shape: &Shape, copies: &mut Copies) -> bool {
        let mut pending: Vec<&Shape> = said_beside(shape).collect();
        while let Some(said) = pending.pop() {
            if !said.references.is_empty() {
                let reached = self.reached(&said.references, copies);
                if !reached.is_some_and(|reached| reached.tell()) {
                    return true;
                }
            }
            pending.extend(said_beside(said));
        }
        false
    }

    /// Adds to `said`, what is said of a place besides, what is said beside each of them, of the
    /// same values, of the types that it declares. And what the definitions that one refers to say
    /// of some of the values, where they do not tell what they are: it tells what some of the
    /// values are alone ([`copied`]).
    fn add_beside(&self, said: &mut Vec<Shape>, copies: &mut Copies) {
        let place = self.places.get() + 1;
        self.places.set(place);
        let mut at = 0;
        while let Some(shape) = said.get_mut(at) {
            at += 1;
            let beside = shape.conditions.take().unwrap_or_default().said.into_iter();
            let mut beside: Vec<Shape> = beside.filter_map(|said| of_types(said, shape)).collect();
            if !shape.references.is_empty() {
                let Some(mut reached) = self.reached(&shape.references, copies) else {
                    *said = vec![Shape::lost()];
                    return;
                };
                if !reached.tell() {
                    reached.unknown.append(&mut reached.beside);
                    if reached.members.iter().any(|m| m.waits) {
                        // They may say more of the values than is known here.
                        *said = vec![Shape::lost()];
                        return;
                    }
                    // The reference is not one that the values take, but the types are.
                    limit(shape);
                    for definition in reached.members {
                        if definition.taken.replace(place) != place {
                            let mut said = definition.aside();
                            limit_beside(&mut said);
                            let room = copies.room_for(&said, 2);
                            beside.push(if room { said } else { Shape::lost() });
                        }
                    }
                }
                for definition in reached.unknown {
                    if definition.said.is_empty() || definition.taken.replace(place) == place {
                        continue;
                    }
                    for said in &definition.said {
                        let mut said = copies.copy_beside(said);
                        limit_beside(&mut said);
                        copied(&mut said);
                        beside.push(said);
                    }
                }
            }
            if of_some(shape) {
                beside.iter_mut().for_each(limit);
            }
            said.append(&mut beside);
        }
    }
}

/// The copies of what a definition says of some of its values, one in another, from which on a
/// place refers to the definition and takes no other: it is not known what its values are, then.
const MOST_AROUND: usize = 2;

/// What waits beside `shape`.
fn said_beside(shape: &Shape) -> impl Iterator<Item = &Shape> {
    shape.conditions.iter().flat_map(|c| &c.said)
}

/// Marks what is inside `said`, the copy of what a definition says of some of its values, as such
/// ([`is_copied`]): what it refers to there is copied in turn, but only so far ([`MOST_AROUND`]),
/// as such a definition may say of what is inside its values that it is one of them.
fn copied(said: &mut Shape) {
    let mut pending = vec![said];
    while let Some(said) = pending.pop() {
        said.inside_mut().0.for_each(limit_beside);
        pending.extend(said.conditions.iter_mut().flat_map(|c| &mut c.said));
    }
}

/// Whether `shape` is a part of a copy of what a definition says of some of its values
/// ([`copied`]).
fn is_copied(shape: &Shape) -> bool {
    shape.partial && shape.elsewhere
}

/// The steps of looking at one of the definitions that a value may have the shape of.
const STEPS_PER_DEFINITION: u64 = 2;

/// Whether every object that is one of `members` may have the field `name`; `false` past the
/// budget.
fn all_have(members: &[&Definition], name: &str, copies: &mut Copies) -> bool {
    let mut objects = members
        .iter()
        .filter(|m| m.types.contains(&JsonType::Object));
    let has = |m: &Definition| m.fields.get_index_of(name).is_some_and(|at| m.listed[at].0);
    copies.walk(members.len()) && objects.all(|m| m.any || has(m))
}

/// Adds to each place of `root`, a document or a definition, what was said of it that narrows
/// nothing ([`add_condition`]): the fields declared, each optional, at any depth, the other fields
/// that the object is open to, and the definitions referred to. What else is said only narrows the
/// values, as any schema beside `root` does, and is left out. Where nothing tells what the values
/// are, what was said is left whole, as what some of them are ([`tell_some`]).
///
/// Until all is read, nothing tells what else is said of a place: whether its values are objects at
/// all, and which fields they may have, those of the definitions it refers to (`defined`) too. The
/// walk keeps its own stack of shapes, and what is said of a place goes down with it.
pub(super) fn settle(root: &mut Shape, defined: &Defined, copies: &mut Copies) {
    // With each, the levels of values around it, and the copies that it is in, one in another
    // ([`copied`]): what tells some of the values alone takes no other ([`Shape::some_values`]).
    let mut pending = vec![(&mut *root, 0, 0)];
    let mut told = false;
    while let Some((shape, levels, around)) = pending.pop() {
        let around = around + usize::from(is_copied(shape));
        if around >= MOST_AROUND && is_told(shape) && defined.untold_beside(shape, copies) {
            // What the definition says is left to the reference, which leads to all of it.
            doubt(shape, copies);
        }
        settle_place(shape, defined, copies);
        tell_some(shape);
        told |= shape.some_values.len() > 1 || some_items(shape) || shape.lost;
        drop_absent(shape);
        // Items of which nothing was known before some of them were said to be something, and
        // nothing is still.
        let gives = |items: &Shape| {
            let mut said = items.conditions.iter().flat_map(|c| &c.said);
            said.any(|said| is_told(said) || !said.fields.is_empty())
        };
        let unknown =
            |items: &mut Box<Shape>| items.partial && **items == *UNKNOWN && !gives(items);
        shape.items.take_if(unknown);
        let deepest = levels == MAX_LEVELS;
        let (inside, of_some) = shape.inside_mut();
        // One that holds no other may still bound the arrays of a definition ([`any_length`]).
        let bounds = |shape: &Shape| {
            (shape.min_items.is_some() || shape.max_items.is_some()) && !shape.references.is_empty()
        };
        for inside in inside.filter(|shape| deepest || shape.holds_shapes() || bounds(shape)) {
            match deepest {
                // What a definition says of its values is deeper here than a schema is read.
                true => *inside = Shape::lost(),
                false => pending.push((inside, levels + 1, around)),
            }
        }
        let of_some = of_some.iter_mut();
        let of_some = of_some.filter(|shape| shape.holds_shapes() || bounds(shape));
        pending.extend(of_some.map(|shape| (shape, levels, MOST_AROUND)));
    }
    // Before shapes are compared: what waited had its lists as they were joined.
    if std::mem::take(&mut copies.repeated) {
        drop_repeats(root);
    }
    if told {
        say_once(root, copies);
    }
}

/// The shapes that [`say_once`] compares a shape with, of those with the same [`mark_of`].
const FEW_ALIKE: usize = 16;

/// A number that two shapes that are the same give both, of what each tells without the shapes
/// inside it.
fn mark_of(shape: &Shape) -> u64 {
    let mark = |write: &dyn Fn(&mut DefaultHasher)| {
        let mut hasher = DefaultHasher::new();
        write(&mut hasher);
        hasher.finish()
    };
    // Two objects that list the same fields in another order are the same.
    let names = (shape.fields.keys()).fold(0, |all: u64, name| {
        all.wrapping_add(mark(&|hasher| name.hash(hasher)))
    });
    mark(&|hasher| {
        for t in &shape.types {
            (*t as u8).hash(hasher);
        }
        names.hash(hasher);
        shape.prefix_items.len().hash(hasher);
        (&shape.references, &shape.format, &shape.domain).hash(hasher);
        (&shape.label, &shape.description).hash(hasher);
        // Of a list, where a branch is told apart by one value.
        if let Some([value]) = shape.enumeration.as_deref() {
            value.as_str().hash(hasher);
        }
    })
}

/// Leaves what still waits beside `shape` as what some of its values are
/// ([`Shape::some_values`]), as nothing tells what they all are, nor do the definitions that it
/// refers to, which are then among these: each that is told with the shape of its own values
/// alone, a definition with a reference to it, and the fields that are only named in an object
/// of theirs, but for those that another lists.
fn tell_some(shape: &mut Shape) {
    let Some(conditions) = shape.conditions.take() else {
        return;
    };
    if shape.lost || !shape.types.is_empty() {
        return;
    }
    let mut waiting = conditions.said;
    // As they are, where each tells its own values alone: most that a branch says of the fields
    // that another lists.
    let alone = |said: &Shape| {
        !said.types.is_empty() && said.references.is_empty() && said.conditions.is_none()
    };
    if shape.references.is_empty() && waiting.iter().all(alone) {
        waiting.shrink_to_fit();
        shape.some_values = waiting;
        return;
    }
    let mut at = 0;
    let mut references: IndexSet<String> = IndexSet::new();
    let mut named: IndexMap<String, Field> = IndexMap::new();
    let mut some: Vec<Shape> = Vec::new();
    let own = std::mem::take(&mut shape.references);
    let mut refer = |names: Vec<String>, some: &mut Vec<Shape>| {
        for name in names {
            if references.insert(name.clone()) {
                some.push(Shape::referring(name));
            }
        }
    };
    refer(own, &mut some);
    while let Some(said) = waiting.get_mut(at) {
        let mut said = std::mem::take(said);
        at += 1;
        waiting.extend(take_others(&mut said));
        // The definitions that these values have the shape of, and those that they do besides.
        let mut beside = vec![&mut said];
        while let Some(one) = beside.pop() {
            refer(std::mem::take(&mut one.references), &mut some);
            beside.extend(one.conditions.iter_mut().flat_map(|c| &mut c.said));
        }
        if said.types.is_empty() {
            waiting.extend(said.conditions.take().into_iter().flat_map(|c| c.said));
            named.extend(std::mem::take(&mut said.fields));
            continue;
        }
        some.push(said);
    }
    if !named.is_empty() {
        let listed: HashSet<&str> = (some.iter())
            .flat_map(|said| said.fields.keys().map(String::as_str))
            .collect();
        named.retain(|name, field| !field.shape.absent && !listed.contains(name.as_str()));
    }
    if !named.is_empty() {
        let mut object = Shape::default();
        object.types.push(JsonType::Object);
        object.fields = named;
        some.push(object);
    }
    some.shrink_to_fit();
    shape.some_values = some;
}

/// Leaves each of the shapes of some of the values once, in `shape` and inside it, first those
/// inside: one that two schemas say, or that is written both at a place and at what it is made of,
/// as the positions of a tuple and its items are.
fn say_once(shape: &mut Shape, copies: &mut Copies) {
    if !shape.holds_shapes() || jlens_core::stack::exhausted() {
        return;
    }
    jlens_core::stack::grow(|| {
        let (inside, some) = shape.inside_mut();
        (inside.chain(some)).for_each(|shape| say_once(shape, copies));
    });
    if some_items(shape) {
        // A load of what is written back lists first what the positions tell. A position that
        // several tuples give is told here in each of them alone.
        let mut told = items_at(&shape.prefix_items, copies);
        if !told.some_values.is_empty() {
            let items = shape.items.get_or_insert_default();
            told.some_values.append(&mut items.some_values);
            std::mem::swap(&mut items.some_values, &mut told.some_values);
            drop_repeated(items);
        }
    }
    drop_repeated(shape);
}

/// The items of a tuple that any item may follow: some of them are what each of its `positions`
/// tells. The positions are copied, those that the budget has room for.
pub(super) fn items_at(positions: &[Shape], copies: &mut Copies) -> Shape {
    let mut items = Shape::default();
    for mut position in positions.iter().map_while(|p| copies.copy(p)) {
        let mut some = std::mem::take(&mut position.some_values);
        tell_apart(position, &mut items.some_values);
        items.some_values.append(&mut some);
    }
    drop_repeated(&mut items);
    items
}

/// Adds to `some`, what some of the values of a place are, those that `said` tells: the definitions
/// that they have the shape of, each with a reference to it, and the shape of its own values.
fn tell_apart(mut said: Shape, some: &mut Vec<Shape>) {
    let references = std::mem::take(&mut said.references);
    some.extend(references.into_iter().map(Shape::referring));
    if !said.types.is_empty() {
        some.push(said);
    }
}

/// Whether `shape` is a tuple whose items nothing tells: any item may follow its positions.
fn some_items(shape: &Shape) -> bool {
    let items = shape.items.as_deref();
    !shape.prefix_items.is_empty() && items.is_none_or(|items| !items.lost && !is_told(items))
}

/// Leaves once each of the shapes that some of the values of `shape` have, each told apart, but for
/// those of which nothing is known in the end.
fn drop_repeated(shape: &mut Shape) {
    let both = |some: &Shape| some.lost || !some.references.is_empty() && !some.types.is_empty();
    if shape.some_values.iter().any(both) {
        // One may take the shape of a definition once it is settled ([`add_said`]).
        for some in std::mem::take(&mut shape.some_values) {
            tell_apart(some, &mut shape.some_values);
        }
    }
    if shape.some_values.len() < 2 {
        return;
    }
    let some = &shape.some_values;
    let mut again = vec![false; some.len()];
    if some.len() <= FEW_ALIKE {
        // As the positions of a tuple say apart what its items say together.
        for (at, said) in some.iter().enumerate() {
            again[at] = some[..at].contains(said) || some.iter().any(|other| covers(other, said));
        }
    } else {
        let marks = some.iter().enumerate();
        let mut marks: Vec<(u64, u64, usize)> = marks.map(|(at, s)| (mark_of(s), 0, at)).collect();
        marks.sort_unstable();
        for alike in marks.chunk_by(|a, b| a.0 == b.0) {
            let mut kept: Vec<usize> = Vec::new();
            for &(_, _, at) in alike {
                if kept.iter().any(|one| some[*one] == some[at]) {
                    again[at] = true;
                } else if kept.len() < FEW_ALIKE {
                    kept.push(at);
                }
            }
        }
    }
    if !again.contains(&true) {
        return;
    }
    let mut again = again.into_iter();
    (shape.some_values).retain(|_| !again.next().unwrap_or_default());
    shape.some_values.shrink_to_fit();
}

/// Whether `shape`, which has more types than `said`, says the same of the values of its types.
fn covers(shape: &Shape, said: &Shape) -> bool {
    let has = |t: JsonType| said.types.contains(&t);
    shape.types.len() > said.types.len()
        && !said.lost
        && said.types.iter().all(|t| shape.types.contains(t))
        && said.references.is_empty()
        && shape.enumeration == said.enumeration
        && (&shape.format, &shape.domain) == (&said.format, &said.domain)
        && (shape.minimum, shape.maximum) == (said.minimum, said.maximum)
        && (&shape.label, &shape.description) == (&said.label, &said.description)
        && (shape.hidden, &shape.examples) == (said.hidden, &said.examples)
        && shape.extensions == said.extensions
        && (!has(JsonType::Array)
            || (shape.min_items, shape.max_items) == (said.min_items, said.max_items)
                && (&shape.items, &shape.prefix_items) == (&said.items, &said.prefix_items))
        && (!has(JsonType::Object)
            || (&shape.fields, &shape.other_fields) == (&said.fields, &said.other_fields))
}

/// Leaves out of `shape`, an object, the fields that its schema gives `false` to
/// ([`Shape::absent`]). But where it tells of no other, it would then be one of which nothing is
/// known, where what it lists is all that it may have; and where it tells what its other fields are,
/// the name would be one of them, in the values of other schemas too.
fn drop_absent(shape: &mut Shape) {
    let absent = |field: &Field| field.shape.absent;
    if !shape.fields.values().any(absent) {
        return;
    }
    let stay = match &shape.other_fields {
        None => shape.fields.values().all(absent),
        Some(other) => given(other).any(|given| !given.says_nothing()),
    };
    if stay {
        let fields = shape.fields.values_mut();
        return fields.for_each(|field| field.shape.absent = false);
    }
    shape.fields.retain(|_, field| !absent(field));
}

/// [`settle`], for the values of `shape` themselves: what is said of what is inside them is left
/// to the shapes there. What is said of other values than those of `shape` is settled apart, as
/// deep as schemas that say something of one value are written one in another.
fn settle_place(shape: &mut Shape, defined: &Defined, copies: &mut Copies) {
    if jlens_core::stack::exhausted() {
        return lose(shape);
    }
    jlens_core::stack::grow(|| settle_place_inner(shape, defined, copies));
}

fn settle_place_inner(shape: &mut Shape, defined: &Defined, copies: &mut Copies) {
    let mut others = other_branches(shape);
    add_said(shape, defined, copies);
    if !others.is_empty() {
        // Nothing holds for all the values: they are as one says or as another does.
        for other in &mut others {
            settle_place(other, defined, copies);
        }
        others.insert(0, std::mem::take(shape));
        *shape = either(others, copies);
        add_said(shape, defined, copies);
    }
}

/// Whether all that `said`, a condition of a shape, says is that the values have the shape of
/// definitions that they have the shape of anyway, as `refers` tells of each.
fn refers_alike(said: &Shape, refers: &dyn Fn(&str) -> bool) -> bool {
    let mut references = said.references.iter();
    said.types.is_empty()
        && !said.lost
        && !said.holds_shapes()
        && references.all(|name| refers(name))
}

/// Whether a name is one of `names`, looked for in a set where there are many.
fn among(names: &[String]) -> impl Fn(&str) -> bool {
    let many = names.len() > FEW_LISTED;
    let set: Option<HashSet<&str>> = many.then(|| names.iter().map(String::as_str).collect());
    move |name| match &set {
        Some(set) => set.contains(name),
        None => {
            looked(names.len());
            names.iter().any(|one| one == name)
        }
    }
}

/// Adds to `shape` what was said beside it of its values. It is left there where nothing tells what
/// the values are: they may be anything, whatever some of them are ([`tell_some`]).
fn add_said(shape: &mut Shape, defined: &Defined, copies: &mut Copies) {
    if !is_told(shape) {
        return;
    }
    let mut said = shape.conditions.take().unwrap_or_default().said;
    if !said.is_empty() {
        let refers = among(&shape.references);
        said.retain(|said| !refers_alike(said, &refers));
    }
    if shape.types.is_empty() && !said.is_empty() {
        match defined.reached(&shape.references, copies) {
            None => return lose(shape),
            Some(reached) if reached.tell() => {}
            Some(_) => {
                let own = said.len();
                shape.conditions = Some(Box::new(Conditions { said, own }));
                return;
            }
        }
    }
    defined.add_beside(&mut said, copies);
    // Items that a definition may say nothing of.
    let items = shape
        .items
        .as_deref()
        .into_iter()
        .chain(&shape.prefix_items);
    let beside = items.clone().any(|items| items.elsewhere);
    let bounded = shape.min_items.is_some() || shape.max_items.is_some();
    let bounded = bounded && !shape.references.is_empty();
    // Or that may be those of a definition alone.
    let others = !shape.types.contains(&JsonType::Array) && items.count() > 0;
    let members = match said.is_empty() && !beside && !bounded && !others {
        true => Vec::new(),
        false => match defined.reached(&shape.references, copies) {
            None => return lose(shape),
            Some(Reached { members, .. }) if members.is_empty() && shape.types.is_empty() => return,
            Some(reached) if reached.tell() => reached.members,
            // Whatever its values are, what it says of its own objects stays.
            Some(_) => return close_own(shape, &mut said),
        },
    };
    if said.iter().any(|said| said.lost) {
        return lose(shape);
    }
    let has = |s: &Shape, t: JsonType| s.types.contains(&t);
    if is_open(shape) || members.iter().any(|m| m.open) {
        // One of a schema that only speaks of values of other types may be any value of the type.
        let own = shape.types.clone();
        let speaking = (members.iter().filter(|m| m.open).map(|m| &m.types))
            .chain(is_open(shape).then_some(&own));
        let types = said.iter().flat_map(|said| &said.types);
        let types: Vec<JsonType> = types
            .filter(|t| speaking.clone().any(|types| !types.contains(t)))
            .copied()
            .collect();
        add_types(shape, &types);
        if !shape.references.is_empty() && said.iter().any(|said| !said.types.is_empty()) {
            // A value of a definition is none of those listed.
            shape.enumeration = None;
            shape.enumeration_inferred = false;
        }
    }
    let objects = |m: &&Definition| m.types.contains(&JsonType::Object);
    if shape.is_object() || members.iter().any(objects) {
        settle_fields(shape, &mut said, &members, copies);
    }
    // Whether some of the arrays are those of a schema that says nothing of their items.
    let silent = (said.iter()).any(|s| has(s, JsonType::Array) && !knows_items(s));
    if silent && members.iter().any(|m| m.some_items) {
        // Neither does the definition: they are arrays besides those that it tells of.
        add_types(shape, &[JsonType::Array]);
    }
    let arrays = |m: &&Definition| m.types.contains(&JsonType::Array);
    if has(shape, JsonType::Array) {
        (said.iter_mut()).for_each(|said| settle_items(shape, said, copies));
        if silent || !shape.implied {
            doubt_items(shape, copies);
        }
    } else if members.iter().any(arrays) {
        (said.iter_mut()).for_each(|said| settle_items(shape, said, copies));
        if shape.items.is_some() || !shape.prefix_items.is_empty() {
            add_types(shape, &[JsonType::Array]);
        }
    } else if !members.is_empty() {
        // None of the values is an array.
        shape.items = None;
        shape.prefix_items = Vec::new();
    }
    // An array may be a value of a definition that only tells what an object is, or what the items
    // of some arrays are, where another schema says that the values are arrays.
    if members
        .iter()
        .any(|m| m.open && (m.some_items || !m.types.contains(&JsonType::Array)))
    {
        if beside && silent {
            for items in (shape.prefix_items.iter_mut()).chain(shape.items.as_deref_mut()) {
                doubt(items, copies);
            }
        }
        any_length(shape);
    }
    // The definitions that some of the values have the shape of, where they may tell what is inside
    // these values, or their types.
    let open = is_open(shape) || members.iter().any(|m| m.open);
    let types: Vec<JsonType> = (shape.types.iter())
        .chain(members.iter().flat_map(|m| &m.types))
        .filter(|t| matches!(t, JsonType::Object | JsonType::Array))
        .copied()
        .collect();
    let common = |m: &&Definition| m.types.iter().any(|t| types.contains(t));
    let others = (said.iter_mut()).flat_map(|said| std::mem::take(&mut said.references));
    let mut others: Vec<String> = others.collect();
    if !others.is_empty() {
        let refers = among(&shape.references);
        others.retain(|name| !refers(name));
    }
    let mut added: IndexSet<String> = IndexSet::new();
    for name in others {
        let name = [name];
        if added.contains(&name[0]) {
            continue;
        }
        let Some(reached) = defined.reached(&name, copies) else {
            return lose(shape);
        };
        if reached.tell() && reached.members.iter().any(|m| open || common(m)) {
            added.extend(name);
        }
    }
    shape.references.extend(added);
}

/// [`add_said`], for the fields of an object. What is said besides of a shape that refers to
/// definitions, `members`, whose fields are known, makes an object of its own beside them, which
/// the value may be too (see `shape::members`).
fn settle_fields(
    shape: &mut Shape,
    said: &mut [Shape],
    members: &[&Definition],
    copies: &mut Copies,
) {
    use std::mem::take;
    // An object whose fields were not known stays one whose fields are not known, and so are
    // those said of some of the objects only, unless one schema or another tells of them all, as
    // `then` and `else` do.
    let own = shape.is_object();
    // Its own objects are closed to other fields where only those of definitions are not.
    let closed = own && said.iter().any(closes_own);
    let open = own && !closed && shape.fields.is_empty() && shape.other_fields.is_none();
    let lists =
        |said: &Shape| said.is_object() && (!said.fields.is_empty() || said.other_fields.is_some());
    let unknown = open && !said.iter().any(|said| !of_some(said) && lists(said));
    // What the other fields are for every value, or that there are none but those of a pattern.
    let whole = shape.other_fields.is_some();
    let shut = (shape.other_fields.as_deref()).is_some_and(|other| other.rest.is_none());
    let mut within = true;
    for said in said {
        let partial = of_some(said);
        if partial {
            // Some of the objects closed to other fields leave the others as they are.
            said.other_fields = said.other_fields.take().filter(|other| !is_closed(other));
            other_shapes(said).for_each(limit);
        }
        // The fields listed and the patterns are looked at again for each of what is said.
        let patterns = shape
            .other_fields
            .as_ref()
            .map_or(0, |other| other.patterns.len());
        within = copies.walk(patterns);
        if let Some(other) = within.then_some(said.other_fields.as_ref()).flatten() {
            within = copies.walk(shape.fields.len());
            if within {
                let speaks = |name: &str, _: &Shape| !said.fields.contains_key(name);
                say_others(&mut shape.fields, 0, &speaks, other, partial, copies);
            }
        }
        if !within {
            lose_fields(shape);
            break;
        }
        // A field that the object is closed to: but one that a definition lists, which may be
        // there though `unevaluatedProperties` closes the object to the others. One that it may
        // have anyway is listed, with the shape that its other fields have.
        let given = !said.elsewhere && shape.other_fields.as_deref().is_some_and(is_closed);
        let before = shape.fields.len();
        for (name, mut field) in take(&mut said.fields) {
            if partial {
                limit(&mut field.shape);
            }
            if field.shape.absent {
                continue;
            }
            let named = is_named(&field.shape);
            // A field that the values have anyway, as every definition says and what is beside
            // them: not where the definitions beside it are those of what is said here.
            let mine = shape.fields.get(&name);
            let told = |s: &Shape| !s.partial && (!s.elsewhere || !members.is_empty());
            let has = mine.map_or(!own, |mine| told(&mine.shape));
            if named && has && all_have(members, &name, copies) {
                continue;
            }
            if let Some(mine) = shape.fields.get_mut(&name) {
                add_condition(&mut mine.shape, field.shape, copies);
            } else if !(named && given) {
                if unknown && field.shape.partial {
                    doubt(&mut field.shape, copies);
                }
                field.required = false;
                field.presence = 0.0;
                shape.fields.insert(name, field);
            }
        }
        if let Some(other) = &shape.other_fields {
            say_others(
                &mut shape.fields,
                before,
                &|_, _| true,
                other,
                false,
                copies,
            );
        }
        match (&mut shape.other_fields, said.other_fields.take()) {
            (_, None) => {}
            // The object may be closed to the fields that no schema read by then gives, and those
            // that a definition does may be there all the same.
            (Some(mine), Some(other)) if whole && !(shut && said.elsewhere) => {
                say_beside(mine, &other, copies);
            }
            (Some(mine), Some(other)) => union_others(mine, *other, Holds::Either, copies),
            (none, other) => *none = other,
        }
    }
    if open && within {
        // It may have any other field, whatever those of some of the objects are.
        let mut other = shape.other_fields.take().unwrap_or_default();
        let tells = given(&other).any(|given| !given.says_nothing());
        if tells {
            let patterns = other.patterns.iter_mut().map(|(_, shape)| shape);
            let given = patterns.chain(other.rest.as_deref_mut());
            for given in given.filter(|given| !given.says_nothing()) {
                doubt(given, copies);
            }
            other.rest.get_or_insert_default();
        } else {
            *other = any_fields();
        }
        shape.other_fields = (tells || !shape.fields.is_empty()).then_some(other);
    }
    if closed {
        shape.other_fields.get_or_insert_default();
    }
    if !own && (!shape.fields.is_empty() || shape.other_fields.is_some()) {
        add_types(shape, &[JsonType::Object]);
    }
}

/// Whether an object whose other fields are `other` may have any field with the shape that they
/// say, or none that it does not list.
pub(super) fn gives_all(other: &OtherFields) -> bool {
    is_closed(other) || (other.rest.is_some() && !given(other).any(of_some))
}

/// The shapes that `other` gives.
fn given(other: &OtherFields) -> impl Iterator<Item = &Shape> {
    let patterns = other.patterns.iter().map(|(_, shape)| shape);
    patterns.chain(other.rest.as_deref())
}

/// Whether `given` says of the values something that a shape which holds for them all does not
/// leave out: the names of fields inside them, at any depth.
fn adds(given: &Shape) -> bool {
    given.lost || given.holds_shapes() || !given.references.is_empty()
}

/// Whether the types that `shape` has are not all that is known of what its values are: no `type`
/// gives them here.
fn takes_types(shape: &Shape) -> bool {
    shape.implied || shape.types.is_empty() || !shape.references.is_empty()
}

/// Says of each of `fields`, those from the place `first` on, what `other` does: the patterns and
/// the other fields of a schema that holds beside the one that lists them. It speaks of those that
/// `speaks` tells by their names and by what is said of them, and of some of the values only where it
/// is `partial`.
///
/// Where only some of the schemas list the field ([`of_some`]), it has the shape said here in the
/// values of the others, or is not known. Of a field that is given for all the values, this adds
/// the fields inside alone, and the types where no `type` is known to give them: what else it says
/// only narrows.
pub(super) fn say_others(
    fields: &mut IndexMap<String, Field>,
    first: usize,
    speaks: &dyn Fn(&str, &Shape) -> bool,
    other: &OtherFields,
    partial: bool,
    copies: &mut Copies,
) {
    let (any, all) = (
        given(other).any(adds),
        given(other).all(Shape::says_nothing),
    );
    // Compiled once for all the fields, and only for those it says something of.
    let mut patterns: Option<Option<Vec<Pattern>>> = None;
    for (name, field) in fields.iter_mut().skip(first) {
        let shape = &mut field.shape;
        let some = of_some(shape);
        let types = takes_types(shape);
        if shape.absent || !(any || some || (types && !all)) || !speaks(name, shape) {
            continue;
        }
        let mut say = |given: &Shape, partial: bool, copies: &mut Copies| {
            let nothing = given.says_nothing();
            if !(some || (types && !nothing) || adds(given)) {
                return;
            }
            let whole = !partial && !of_some(given);
            if whole && nothing {
                return doubt(shape, copies);
            }
            if whole && (of_some(shape) || !is_told(shape) || shape.implied) {
                // Nothing else tells what all the values are.
                let given = copies.copy(given).unwrap_or_else(Shape::lost);
                return merge_all(shape, given, copies);
            }
            let mut given = match nothing {
                true => Shape::default(),
                false => copies.copy_beside(given),
            };
            if partial {
                limit(&mut given);
            }
            add_condition(shape, given, copies);
        };
        let compile = |(pattern, _): &(String, Shape)| copies.compile(pattern);
        let Some(patterns) =
            patterns.get_or_insert_with(|| other.patterns.iter().map(compile).collect())
        else {
            say(&LOST, partial, copies);
            continue;
        };
        // Those that match the name, or may, and whether what they say is said of all the values:
        // of several, one schema gives one and another the other, or a schema both.
        let mut matching: Vec<(&Shape, bool)> = Vec::new();
        for (pattern, (_, given)) in patterns.iter().zip(&other.patterns) {
            match copies.test(pattern, name) {
                Some(Some(false)) => {}
                Some(told) => matching.push((given, told.is_some())),
                None => {
                    matching = vec![(&LOST, true)];
                    break;
                }
            }
        }
        if matching.is_empty() {
            matching.extend(other.rest.as_deref().map(|rest| (rest, true)));
        }
        let one = matching.len() == 1;
        for (given, told) in matching {
            say(given, partial || !told || !one, copies);
        }
    }
}

/// Says of the other fields of an object, which `mine` gives for all its values, what `other` does,
/// those of a schema that holds beside it. Which of the names that one of them gives another does
/// is not told, so that each may be said of any: but a pattern of both gives in each the names that
/// it matches, of which the rest of the other says nothing.
fn say_beside(mine: &mut OtherFields, other: &OtherFields, copies: &mut Copies) {
    let looks = mine.patterns.len().saturating_mul(1 + other.patterns.len());
    if !copies.walk(looks) {
        *mine = lost_fields();
        return;
    }
    let theirs = |pattern: &str| other.patterns.iter().find(|(theirs, _)| theirs == pattern);
    let others = (other.patterns.iter())
        .filter(|(theirs, _)| !mine.patterns.iter().any(|(pattern, _)| pattern == theirs));
    let mut others: Vec<&Shape> = others.map(|(_, given)| given).collect();
    let silent = |given: &&Shape| given.says_nothing();
    let any_silent = others.iter().any(silent);
    others.retain(|given| !silent(given));
    let patterns = mine.patterns.iter_mut();
    let patterns = patterns.map(|(pattern, shape)| (theirs(pattern), shape));
    for (given, shape) in patterns.chain(mine.rest.as_deref_mut().map(|shape| (None, shape))) {
        let first = given.map(|(_, given)| given).or(other.rest.as_deref());
        let some = of_some(shape);
        if some && (any_silent || first.is_some_and(|first| silent(&first))) {
            add_condition(shape, Shape::default(), copies);
        }
        let types = some || takes_types(shape);
        for given in first.iter().chain(&others) {
            if shape.lost {
                break;
            }
            if adds(given) || (types && !silent(given)) {
                let mut given = copies.copy_beside(given);
                limit(&mut given);
                add_condition(shape, given, copies);
            }
        }
    }
}

/// [`add_said`], for the items of an array: the fields of a position are fields of the items, and
/// of the position they are at. Of a shape that is no array, but refers to definitions that are,
/// they make an array of its own beside them ([`settle_fields`]).
fn settle_items(shape: &mut Shape, said: &mut Shape, copies: &mut Copies) {
    let own = shape.types.contains(&JsonType::Array);
    let partial = of_some(said);
    let mut within = copies.walk(shape.prefix_items.len());
    for (index, position) in shape.prefix_items.iter_mut().enumerate() {
        let at = said.prefix_items.get(index).or(said.items.as_deref());
        let Some(at) = at.filter(|_| within) else {
            break;
        };
        // One that may be anything says so of a position that only some of the arrays give.
        if at.says_nothing() && !of_some(position) {
            continue;
        }
        let mut at = copies.copy_beside(at);
        within = !at.lost;
        if partial {
            limit(&mut at);
        }
        add_condition(position, at, copies);
    }
    if !within {
        return lose_items(shape);
    }
    let after = said.items.as_deref().filter(|items| !items.says_nothing());
    if shape.items.is_none() && after.is_none() && said.prefix_items.is_empty() {
        return;
    }
    // The items after a tuple that says nothing of them are not known.
    let after = said.items.take().map(|items| *items);
    let positions = match after.as_ref().is_some_and(is_told) {
        true => Vec::new(),
        false => std::mem::take(&mut said.prefix_items),
    };
    let positions = positions.into_iter().map(|mut position| {
        limit(&mut position);
        position
    });
    let after = after.map(|mut items| {
        if partial {
            limit(&mut items);
        }
        items
    });
    for mut given in positions.chain(after) {
        if own || shape.items.is_some() {
            // Items that nothing told of before are not known, whatever some of them are.
            let mine = shape.items.get_or_insert_with(|| {
                let mut unknown = Shape::default();
                limit(&mut unknown);
                Box::new(unknown)
            });
            add_condition(mine, given, copies);
        } else if !given.says_nothing() {
            limit(&mut given);
            shape.items = Some(Box::new(given));
        }
    }
}

/// Leaves unknown what `shape` says of the items of some of the arrays only: it says nothing of
/// those of the others.
pub(super) fn doubt_items(shape: &mut Shape, copies: &mut Copies) {
    if !copies.walk(shape.prefix_items.len()) {
        return lose_items(shape);
    }
    for items in (shape.prefix_items.iter_mut()).chain(shape.items.as_deref_mut()) {
        if items.partial {
            if is_told(items) {
                doubt(items, copies);
            }
            limit(items);
            own_all(items);
        }
    }
}
