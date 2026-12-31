//! Static typing of expressions against a schema.
//!
//! The walk mirrors the evaluator's context rules: each path step is evaluated against the
//! *elements* of the previous step's result (arrays are flattened), predicates see the elements
//! of their step, `@$var` and `:=` bind variables, and block scopes end with the block. The
//! types are sets of schema shapes; `partial` marks that something unknown contributed, in
//! which case no "missing field" warnings are produced. A type also tells whether its value may
//! be undefined, and which operand makes it so.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;

use jlens_core::ast::{
    BinaryOp, FallbackOp, LambdaDef, Node, NodeKind, Span, Stage, TemplatePart, TransformDef,
};

use crate::counted::looked;
use crate::shape::{
    Definitions, Field, Gathered, JsonType, NO_DEFINITIONS, Once, Sh, Shape, Stands, members,
    members_of, referred, single, some_of,
};

/// The catalog of built-in functions, built once: [`jlens_core::function_catalog`] copies every
/// signature at each call, which the diagnostics paid at each keystroke.
pub(crate) fn built_ins() -> &'static [jlens_core::FunctionInfo] {
    static CATALOG: LazyLock<Vec<jlens_core::FunctionInfo>> =
        LazyLock::new(jlens_core::function_catalog);
    &CATALOG
}

/// The type of a value: the shapes it may have.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ty<'s> {
    /// The shapes, each read through its references already: one that refers to definitions
    /// is replaced by those it stands for.
    pub shapes: Vec<Sh<'s>>,
    /// What some of the values are, each a shape that tells it, where nothing tells what they all
    /// are ([`Shape::some_values`]): the type is `partial` then. The shapes stand for what those of
    /// [`Ty::shapes`] do, an array of them where [`Ty::form`] is one. For what completion and hover
    /// show alone: nothing else reads them, and no other part of the type depends on them.
    pub some: Vec<Sh<'s>>,
    /// Something unknown contributed (a user function, an object constructor, no schema...).
    pub partial: bool,
    /// The value may be undefined: the span of the operand that makes it so (a field the
    /// objects may lack, a filter, an array that may be empty, a function that may give
    /// nothing...). `None` when it is always there, as far as the shapes tell: a `partial`
    /// type may be anything, undefined included. The context a node is walked against is
    /// always there, as each item of a path is.
    pub undefined: Option<Span>,
    /// The value may be a sequence: several values gathered in an array, as a path over several
    /// items gives them, and one value alone. The span of the operand that makes it so (the step
    /// over an array, a filter...). The shapes are then those of the values, or arrays of them
    /// that the sequence flattens: [`Ty::elements`] gives the values.
    pub sequence: Option<Span>,
    /// The value is several only because a group-by evaluates it against an array of the items
    /// of its group: it is one value for a group of one item ([`Ty::grouped`]). A path, a
    /// variable or a condition that gives such a value keeps this, unless another cause makes it
    /// several too.
    pub by_group: bool,
    /// Whether the value is the shapes themselves or an array of them.
    pub form: Form,
    /// Where [`Ty::form`] is an array of the shapes: whether that array may be empty, as one
    /// built of values that may be undefined is (`[customer.address]`, `$sort(items)`).
    pub empty: bool,
    /// The value may be a function, or hold one: a built-in's name, a lambda, a regular
    /// expression, a variable or a result not known. A value of the documents never is, known
    /// or not. `~>` composes two functions, where it calls the right one with any other value.
    pub function: bool,
    /// The value may be an array of the shapes, or one of the shapes that is an array, which
    /// what reads the value takes as one value: an array that a path built with a constructor
    /// (`(meta.[a, b]).$count($)` is 2), or one of several that a test kept (`rows[$[0] > 1]`,
    /// whose items are rows, but for one row alone, which gives its own items).
    pub whole: bool,
    /// The value may be a sequence that `[]` keeps an array where it has one item (`note[]`):
    /// the path that gives it as its last step, and `$distinct`, give that item alone.
    pub kept: bool,
    /// The context an expression is evaluated against, which the engine wraps where it is an
    /// array: a path that starts with a block or a call runs once over it, where it runs over
    /// the items of an array that is the context inside a path.
    pub document: bool,
    /// The context of an array constructor that starts a path, which the engine gives it in an
    /// array: `*` there is the context itself, and `[*].id` is its `id`.
    pub wrapped: bool,
    /// The objects may lack any of their fields, one the schema requires too: `$sift` keeps some.
    pub sifted: bool,
}

/// Adds to `out` what `value` tells, as what some of the values are ([`Ty::some`]).
fn add_told<'s>(out: &mut Gathered<'s>, value: Ty<'s>) {
    let told = value.shapes.into_iter().filter(|s| !s.types.is_empty());
    told.chain(value.some).for_each(|s| out.add(s));
}

/// The type of a value of any of several types, each added to those before it: of the items of an
/// array constructor, which may be thousands of one shape each.
struct United<'s> {
    /// The type, but for its shapes.
    ty: Ty<'s>,
    shapes: Gathered<'s>,
    some: Gathered<'s>,
    /// Whether one of them may be several ([`Ty::may_be_several`]).
    several: bool,
}

impl<'s> United<'s> {
    fn of(mut ty: Ty<'s>) -> Self {
        United {
            several: ty.may_be_several(),
            shapes: Gathered::of(std::mem::take(&mut ty.shapes)),
            some: Gathered::of(std::mem::take(&mut ty.some)),
            ty,
        }
    }

    fn add(&mut self, other: Ty<'s>) {
        let ty = &mut self.ty;
        if ty.by_group && !other.by_group {
            ty.sequence = other.sequence.or(ty.sequence);
        }
        let several = other.may_be_several();
        ty.by_group = (ty.by_group || other.by_group)
            && (ty.by_group || !self.several)
            && (other.by_group || !several);
        self.several |= several;
        other.shapes.into_iter().for_each(|s| self.shapes.add(s));
        other.some.into_iter().for_each(|s| self.some.add(s));
        ty.partial |= other.partial;
        ty.function |= other.function;
        ty.whole |= other.whole;
        ty.kept |= other.kept;
        ty.sifted |= other.sifted;
        ty.undefined = ty.undefined.or(other.undefined);
        ty.sequence = ty.sequence.or(other.sequence);
        ty.empty |= other.empty;
        if ty.form != other.form {
            ty.form = Form::Either;
        }
    }

    fn done(self) -> Ty<'s> {
        Ty {
            shapes: self.shapes.shapes,
            some: self.some.shapes,
            ..self.ty
        }
    }
}

/// What several shapes stand for, put together as [`Ty::of`] tells each: the values of a field of an
/// object that may have many shapes, or the items of such an array.
#[derive(Default)]
struct Joined<'s> {
    shapes: Gathered<'s>,
    some: Gathered<'s>,
    partial: bool,
    /// Those that [`Joined::add_open`] added to `some`, kept apart: [`some_of`] passes over what its
    /// list has, as told with all that is under it.
    open: Gathered<'s>,
    /// The definitions that [`Joined::add_some`] read.
    told: Once,
}

impl<'s> Joined<'s> {
    fn add(&mut self, shape: &'s Shape, defs: &'s Definitions) {
        let told = members(shape, defs, &mut self.shapes);
        self.add_open(told, shape, defs);
    }

    /// Adds what some of the values of `shape` are, where they may be anything.
    fn add_open(&mut self, told: Stands, shape: &'s Shape, defs: &'s Definitions) {
        if told.is_open() {
            self.partial = true;
            let known = self.open.shapes.len();
            some_of(shape, defs, &mut self.open);
            let new = self.open.shapes[known..].iter();
            new.for_each(|s| self.some.add(*s));
        }
    }

    /// Adds what `shape` tells, as what some of the values are ([`add_told`]).
    fn add_some(&mut self, shape: &'s Shape, defs: &'s Definitions) {
        let some = &mut self.some;
        if let Some(definition) = single(shape, defs).filter(|_| shape.some_values.is_empty()) {
            if !shape.types.is_empty() {
                some.add(Sh { shape, defs });
            }
            let told = self.told.read(definition, || {
                let value = Ty::of(definition, defs);
                let found = !value.shapes.is_empty();
                if found {
                    add_told(some, value);
                }
                Stands {
                    found,
                    ..Stands::default()
                }
            });
            if told.found {
                return;
            }
        }
        add_told(some, Ty::of(shape, defs));
    }
}

/// The items that a path step finds in a value: the shapes known, and those of some of the values
/// only ([`Ty::some`]).
#[derive(Default)]
struct Found<'s> {
    known: Gathered<'s>,
    some: Gathered<'s>,
    /// What some of the items of the arrays known are, read once all that is known is: an array
    /// among them may be one of those known too.
    waiting: Gathered<'s>,
}

impl<'s> Found<'s> {
    /// Adds the items of `shape`, one of `some` of the values only where that says so, at every
    /// level of its arrays. `arrays` holds the arrays already entered: a recursive schema leads
    /// back to them. Gives whether an item may be anything.
    fn push(&mut self, shape: Sh<'s>, some: bool, arrays: &mut Vec<*const Shape>) -> bool {
        if shape.types.is_empty() {
            return true;
        }
        let mut unknown = false;
        if shape.types.contains(&JsonType::Array)
            && !arrays.contains(&(shape.shape as *const Shape))
        {
            match &shape.shape.items {
                Some(items) if arrays.len() < 32 => {
                    arrays.push(shape.shape);
                    let (known, lost) = members_of(items, shape.defs);
                    unknown = lost;
                    for item in known {
                        unknown |= self.push(item, some, arrays);
                    }
                    if unknown && !some {
                        some_of(items, shape.defs, &mut self.waiting);
                    } else if unknown {
                        let mut of_some = Gathered::default();
                        some_of(items, shape.defs, &mut of_some);
                        for item in of_some.shapes {
                            self.push(item, true, arrays);
                        }
                    }
                }
                _ => unknown = true,
            }
        }
        if shape.types.iter().any(|t| *t != JsonType::Array) {
            match some {
                true => self.some.add(shape),
                false => self.known.add(shape),
            }
        }
        unknown
    }
}

/// The values that `*` gives of one of many shapes, and what it asks of each ([`Ty::wildcard`]).
#[derive(Default)]
struct Given<'s> {
    found: Found<'s>,
    /// What was asked of the definitions that the values refer to, each asked once; `None` of one
    /// that leads to no shape.
    asked: HashMap<*const Shape, Option<Asked>>,
    /// What was asked of arrays of these definitions.
    arrays: HashMap<*const Shape, Asked>,
    /// Those that [`Given::tell`] told, with whether they lead to a shape.
    told: HashMap<*const Shape, bool>,
    /// Those that it told arrays of.
    told_arrays: HashSet<*const Shape>,
}

/// What `*` asks of a value.
#[derive(Debug, Clone, Copy, Default)]
struct Asked {
    /// [`Ty::always_array`].
    always_array: bool,
    /// [`Ty::may_be_array`].
    may_be_array: bool,
    /// [`Ty::may_add_nothing`].
    may_add_nothing: bool,
    /// [`Ty::may_hold_empty_arrays`].
    may_hold_empty_arrays: bool,
    /// Whether it may be anything, or have items that may.
    partial: bool,
}

impl<'s> Given<'s> {
    /// Adds what `value` has.
    fn ask(&mut self, value: &Ty<'s>) -> Asked {
        Asked {
            always_array: value.always_array(),
            may_be_array: value.may_be_array(),
            may_add_nothing: value.may_add_nothing(),
            may_hold_empty_arrays: value.may_hold_empty_arrays(),
            partial: value.gather_elements(&mut self.found) || value.partial,
        }
    }

    /// Adds what a value of `shape` has.
    fn ask_shape(&mut self, shape: &'s Shape, defs: &'s Definitions) -> Asked {
        if let Some(definition) = alone(shape, defs) {
            let own = !shape.types.is_empty();
            if own {
                self.found.known.add(Sh { shape, defs });
            }
            let asked = match self.asked.get(&std::ptr::from_ref(definition)) {
                Some(asked) => *asked,
                None => {
                    let value = Ty::of(definition, defs);
                    let asked = (!value.shapes.is_empty()).then(|| self.ask(&value));
                    self.asked.insert(definition, asked);
                    asked
                }
            };
            if let Some(asked) = asked {
                let always_array = asked.always_array && !own;
                return Asked {
                    always_array,
                    ..asked
                };
            }
        }
        if let Some((items, definition)) = array_of(shape, defs) {
            if !items.types.is_empty() {
                self.found.known.add(Sh { shape: items, defs });
            }
            let shape = Sh { shape, defs };
            let ask = || {
                let value = Ty::of(shape.shape, defs);
                Asked {
                    partial: value.gather_elements(&mut self.found) || value.partial,
                    may_hold_empty_arrays: value.may_hold_empty_arrays(),
                    ..Asked::default()
                }
            };
            let asked = *self.arrays.entry(definition).or_insert_with(ask);
            let array = |t: &JsonType| *t == JsonType::Array;
            let always_array = shape.types.iter().all(array);
            if !always_array {
                self.found.known.add(shape);
            }
            return Asked {
                always_array,
                may_be_array: true,
                may_add_nothing: empty_array(&shape),
                ..asked
            };
        }
        self.ask(&Ty::of(shape, defs))
    }

    /// Adds what a value of `shape` has, as what some of the values are ([`add_told`]).
    fn tell(&mut self, shape: &'s Shape, defs: &'s Definitions) {
        let some = &mut self.found.some;
        if let Some(definition) = alone(shape, defs) {
            if !shape.types.is_empty() {
                some.add(Sh { shape, defs });
            }
            let tell = || {
                let value = Ty::of(definition, defs);
                let found = !value.shapes.is_empty();
                if found {
                    add_told(some, value.elements());
                }
                found
            };
            if *self.told.entry(definition).or_insert_with(tell) {
                return;
            }
        }
        if let Some((items, definition)) = array_of(shape, defs)
            && !self.told_arrays.insert(definition)
        {
            for shape in [items, shape] {
                if shape.types.iter().any(|t| *t != JsonType::Array) {
                    self.found.some.add(Sh { shape, defs });
                }
            }
            return;
        }
        add_told(&mut self.found.some, Ty::of(shape, defs).elements());
    }
}

/// The definition that `shape` refers to where it says nothing else of its values, but for types of
/// its own, none of which is an array.
fn alone<'s>(shape: &Shape, defs: &'s Definitions) -> Option<&'s Shape> {
    let array = shape.types.contains(&JsonType::Array);
    single(shape, defs).filter(|_| shape.some_values.is_empty() && !array)
}

/// The items of `shape`, where its values may be arrays, and the definition that these refer to alone
/// ([`alone`]).
fn array_of<'s>(shape: &'s Shape, defs: &'s Definitions) -> Option<(&'s Shape, &'s Shape)> {
    let array = shape.types.contains(&JsonType::Array) && shape.references.is_empty();
    let items = shape.items.as_deref().filter(|_| array)?;
    Some((items, alone(items, defs)?))
}

/// What a filter leaves for the filter after it to read, as the evaluation gives it: the one
/// value it selected by position, whose items the next filter reads when it is an array
/// (`rows[0][1]`, and `rows[$i][$j]` where `$i` is a number), or the values its test kept,
/// which the next filter reads as they are (`rows[$[0] > 1][0]` is a row).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Held {
    /// One value, selected by its position; also what the first filter reads.
    Value,
    /// The values a test kept.
    Sequence,
    /// Either: the filter may be a position, the same for every item, or a test.
    Either,
}

impl Held {
    /// What the filter after one that held this reads of `ty`, the values that one gave.
    fn read<'s>(self, ty: &Ty<'s>) -> Ty<'s> {
        let kept = || Ty {
            shapes: ty.shapes.clone(),
            some: ty.some.clone(),
            partial: ty.partial,
            function: ty.function,
            form: ty.form,
            empty: ty.empty,
            sifted: ty.sifted,
            ..Ty::default()
        };
        match self {
            Held::Value => ty.items(),
            Held::Sequence => kept(),
            Held::Either => kept().union(ty.items()),
        }
    }

    /// What the filter `expr` holds for the next one, when `chained` says there is one: `test`
    /// is the type of the filter's expression, and `constant` whether it gives the same value
    /// for every item. A number literal selects by position; another expression does where it
    /// gives one number, the same for every item, which only a constant expression always
    /// does.
    fn after(expr: &Node, test: &Ty<'_>, constant: bool, chained: bool) -> Held {
        if !chained || matches!(expr.kind, NodeKind::Number { .. }) {
            return Held::Value;
        }
        let numeric = |t: &JsonType| matches!(t, JsonType::Number | JsonType::Integer);
        let number = |s: &Sh<'_>| s.types.iter().any(numeric);
        let unknown = test.partial || test.shapes.iter().any(|s| s.types.is_empty());
        let may = unknown
            || test.shapes.is_empty()
            || (test.form != Form::Array && test.shapes.iter().any(number));
        let always = constant
            && !unknown
            && test.form == Form::Value
            && test.sequence.is_none()
            && !test.shapes.is_empty()
            && test.shapes.iter().all(|s| s.types.iter().all(numeric));
        match (may, always) {
            (false, _) => Held::Sequence,
            (true, true) => Held::Value,
            (true, false) => Held::Either,
        }
    }
}

/// Whether a value is what its shapes describe or an array of such values: an array constructor
/// gives one, as do built-in functions such as `$sort`. Paths read the items of either.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) enum Form {
    /// The shapes themselves.
    #[default]
    Value,
    /// An array whose items have the shapes.
    Array,
    /// Either of the two.
    Either,
}

impl<'s> Ty<'s> {
    /// A value that may be anything, a function included.
    pub fn unknown() -> Self {
        Ty {
            function: true,
            ..Ty::data()
        }
    }

    /// A value not known that is no function and holds none: one of a document, or of the host.
    pub fn data() -> Self {
        Ty {
            partial: true,
            ..Ty::default()
        }
    }

    /// No value: what an expression that never gives one has, and the items of an empty array.
    pub fn nothing() -> Self {
        Ty::default()
    }

    /// A value of one JSON type without fields: a literal, the result of an operator, an array
    /// whose items are not told.
    pub fn literal(ty: JsonType) -> Self {
        static SHAPES: LazyLock<[Shape; 6]> = LazyLock::new(|| {
            [
                JsonType::Null,
                JsonType::Boolean,
                JsonType::Integer,
                JsonType::Number,
                JsonType::String,
                JsonType::Array,
            ]
            .map(|t| {
                let mut shape = Shape::default();
                shape.types = vec![t];
                shape
            })
        });
        match SHAPES.iter().find(|s| s.types[0] == ty) {
            Some(shape) => Ty::of(shape, &NO_DEFINITIONS),
            None => Ty::data(),
        }
    }

    /// A number, one with no fraction where `whole` says so.
    fn number(whole: bool) -> Self {
        Ty::literal(match whole {
            true => JsonType::Integer,
            false => JsonType::Number,
        })
    }

    /// The type of a value of `shape`, a shape of the schema whose definitions are `defs`.
    pub fn of(shape: &'s Shape, defs: &'s Definitions) -> Self {
        let mut shapes = Gathered::default();
        let partial = members(shape, defs, &mut shapes).is_open();
        let mut some = Gathered::default();
        if partial {
            some_of(shape, defs, &mut some);
        }
        Ty {
            shapes: shapes.shapes,
            some: some.shapes,
            partial,
            ..Ty::default()
        }
    }

    /// The type of a value that has one of `shapes`.
    pub fn of_any(shapes: &[Sh<'s>]) -> Self {
        let mut all = Joined::default();
        for shape in shapes {
            all.add(shape.shape, shape.defs);
        }
        Ty {
            shapes: all.shapes.shapes,
            some: all.some.shapes,
            partial: all.partial,
            ..Ty::default()
        }
    }

    pub fn union(self, other: Ty<'s>) -> Self {
        let mut united = United::of(self);
        united.add(other);
        united.done()
    }

    /// This type, undefined where `cause` is (when it is `Some`).
    pub fn or_undefined(mut self, cause: Option<Span>) -> Self {
        self.undefined = self.undefined.or(cause);
        self
    }

    /// This type as an array of its values, as an array constructor or `$sort` gives it, an
    /// array that may be empty where `empty` says so.
    fn into_array(mut self, empty: bool) -> Self {
        self.form = Form::Array;
        self.sequence = None;
        self.by_group = false;
        self.undefined = None;
        self.empty = empty;
        self.whole = false;
        self.kept = false;
        self
    }

    /// The items that what reads this value finds in it, one level down: a path's next step, a
    /// filter, a callback or an array constructor.
    fn read_items(&self) -> Ty<'s> {
        if self.whole {
            Held::Either.read(self)
        } else {
            self.items()
        }
    }

    /// This value as `[]` gives it: an array of its items, of one too.
    fn keep_array(&self) -> Self {
        let mut array = (self.read_items().into_item()).into_array(self.may_be_empty());
        array.undefined = self.undefined;
        array.kept = true;
        array
    }

    /// This value, an item, as the values of a group-by read it: the item where it is alone in its
    /// group, else the array of the group's items, to which an item that is an array adds its own.
    fn grouped(self) -> Self {
        let empty = self.may_be_empty();
        let by_group = self.by_group || !self.may_be_several();
        let several = self.read_items().into_item().into_array(empty);
        Ty {
            by_group,
            ..self.union(several)
        }
    }

    /// This value as what a function given it reads: an array of them, where it is a sequence of
    /// several values, and one alone.
    fn given(&self) -> Self {
        let mut ty = match self.sequence {
            Some(_) => {
                let items = self.read_items();
                items.clone().union(items.into_item().into_array(false))
            }
            None => self.clone(),
        };
        (ty.undefined, ty.by_group) = (None, false);
        (ty.document, ty.wrapped) = (false, false);
        ty
    }

    /// This value as one item of an array that keeps it as it is: an array built of the shapes
    /// is one array there, whose items are not told ([`Form`] has one level).
    fn into_item(self) -> Self {
        let array = Ty {
            function: self.function,
            ..Ty::literal(JsonType::Array)
        };
        let values = || Ty {
            form: Form::Value,
            empty: false,
            whole: false,
            kept: false,
            ..self
        };
        match self.form {
            Form::Value => values(),
            Form::Array => array,
            Form::Either => values().union(array),
        }
    }

    /// Whether this value may itself be a function: an array built of functions is none, where
    /// a sequence of one of them is it.
    pub fn may_be_function(&self) -> bool {
        self.function && (self.form != Form::Array || self.sequence.is_some())
    }

    /// Whether this is known to be no value: a field that no item has. An empty array is a value
    /// ([`Ty::into_array`]).
    pub fn never_there(&self) -> bool {
        self.shapes.is_empty() && self.form == Form::Value && !self.partial && !self.function
    }

    /// Whether this value may add no items to an array built of it: where it may be
    /// undefined, may be anything, or may be an empty array.
    fn may_add_nothing(&self) -> bool {
        self.undefined.is_some() || self.partial || self.may_be_empty()
    }

    /// The items of this value, one level down, as a filter reads them: those of an array, a
    /// value that is not an array as it is. [`Ty::elements`] goes down every level, as a path
    /// step does.
    pub fn items(&self) -> Ty<'s> {
        self.items_at(None)
    }

    /// The item a literal index takes from this value, `point[1]`, where it is one array and
    /// one of its shapes tells that position ([`Shape::prefix_items`]): the shape of the
    /// position for a tuple that reaches it, and of every item for another array, as
    /// [`Ty::items`] gives. `None` where no shape tells the position, and for an array of the
    /// shapes or a sequence, whose items are not at the positions of the shapes.
    fn item_at(&self, index: usize) -> Option<Ty<'s>> {
        let one = self.form == Form::Value && self.sequence.is_none();
        let told = |s: &Sh<'s>| s.shape.prefix_items.len() > index;
        if one && self.shapes.iter().any(told) {
            return Some(self.items_at(Some(index)));
        }
        (one && self.some.iter().any(told)).then(|| Ty {
            some: self.items_at(Some(index)).some,
            ..self.items()
        })
    }

    /// [`Ty::items`], with the item at `position` read by its position where a shape has it.
    fn items_at(&self, position: Option<usize>) -> Ty<'s> {
        let mut out = Ty {
            partial: self.partial,
            function: self.function,
            sifted: self.sifted,
            ..Ty::default()
        };
        let mut all = Joined::default();
        // What only some of the items of an array are, which those after them may not be.
        let mut unlisted = Gathered::default();
        if self.form != Form::Value {
            // The shapes are those of the items already.
            self.shapes.iter().for_each(|s| all.shapes.add(*s));
            self.some.iter().for_each(|s| all.some.add(*s));
        }
        if self.form != Form::Array {
            for shape in &self.shapes {
                if shape.types.is_empty() {
                    all.partial = true;
                    continue;
                }
                if shape.types.contains(&JsonType::Array) {
                    let at = position.and_then(|p| shape.shape.prefix_items.get(p));
                    match at.or(shape.shape.items.as_deref()) {
                        Some(items) if at.or(shape.shape.known_items()).is_some() => {
                            all.add(items, shape.defs);
                        }
                        Some(items) => {
                            let told = members(items, shape.defs, &mut unlisted);
                            all.add_open(told, items, shape.defs);
                        }
                        None => all.partial = true,
                    }
                }
                if shape.types.iter().any(|t| *t != JsonType::Array) {
                    all.shapes.add(*shape);
                }
            }
            for shape in &self.some {
                if shape.types.contains(&JsonType::Array) {
                    let at = position.and_then(|p| shape.shape.prefix_items.get(p));
                    if let Some(items) = at.or(shape.shape.items.as_deref()) {
                        all.add_some(items, shape.defs);
                    }
                }
                if shape.types.iter().any(|t| *t != JsonType::Array) {
                    all.some.add(*shape);
                }
            }
        }
        out.partial |= all.partial;
        out.shapes = all.shapes.shapes;
        out.some = all.some.shapes;
        out
    }

    /// This type, not fully known where `unknown` is: a value computed from a value that may be
    /// anything may be undefined.
    fn unknown_if(mut self, unknown: bool) -> Self {
        self.partial |= unknown;
        self
    }

    /// Whether this value may hold several values for a filter to keep: an array, or a
    /// sequence. A filter of one value keeps it or nothing.
    fn may_hold_several(&self) -> bool {
        self.partial || self.form != Form::Value || self.sequence.is_some() || self.has_arrays()
    }

    /// Whether this value, the test of a filter, may be the positions of several items: an array
    /// of numbers, which may give one position twice (`name[[0, 0]]` is the name twice).
    fn may_be_positions(&self) -> bool {
        let number = |t: &JsonType| matches!(t, JsonType::Number | JsonType::Integer);
        self.may_be_several() && (self.items().shapes.iter()).any(|s| s.types.iter().any(number))
    }

    /// Whether this value is always one array, where it is there: an array built as one, or
    /// one value whose shapes are all arrays.
    fn always_array(&self) -> bool {
        !self.partial
            && !self.may_be_function()
            && self.sequence.is_none()
            && match self.form {
                Form::Array => true,
                Form::Either => false,
                Form::Value => {
                    !self.shapes.is_empty()
                        && (self.shapes.iter())
                            .all(|s| s.types.iter().all(|t| *t == JsonType::Array))
                }
            }
    }

    /// Whether this value, or one of a sequence of them, may be an array.
    fn may_be_array(&self) -> bool {
        self.form != Form::Value || self.has_arrays()
    }

    /// Whether this value may be several: an array, or a sequence.
    fn may_be_several(&self) -> bool {
        self.sequence.is_some() || self.may_be_array()
    }

    /// Whether one of the shapes may be an array.
    fn has_arrays(&self) -> bool {
        self.shapes
            .iter()
            .any(|s| s.types.contains(&JsonType::Array))
    }

    /// Whether this value may be an empty array: one built empty, or a shape of an array with
    /// no `minItems` of at least 1.
    fn may_be_empty(&self) -> bool {
        let shapes =
            || (self.shapes.iter()).any(|s| s.types.contains(&JsonType::Array) && empty_array(s));
        match self.form {
            Form::Value => shapes(),
            Form::Array => self.empty,
            Form::Either => self.empty || shapes(),
        }
    }

    /// Whether arrays inside this value, at any depth, may be empty: a field looked up over it
    /// finds nothing in them (`[[]].x`), where a step that is not a lookup runs over the empty
    /// array as one item (`[[]].$count($)` is 0).
    fn may_hold_empty_arrays(&self) -> bool {
        // `arrays` holds the arrays already entered: a recursive schema leads back to them.
        fn inside(shape: &Sh<'_>, arrays: &mut Vec<*const Shape>) -> bool {
            if !shape.types.contains(&JsonType::Array)
                || arrays.contains(&(shape.shape as *const Shape))
            {
                return false;
            }
            if arrays.len() >= 32 {
                return true;
            }
            let Some(items) = &shape.shape.items else {
                return false;
            };
            arrays.push(shape.shape);
            let (items, _) = members_of(items, shape.defs);
            items.iter().any(|item| {
                item.types.contains(&JsonType::Array) && (empty_array(item) || inside(item, arrays))
            })
        }
        let mut arrays = Vec::new();
        // An array built of the shapes has them as its items.
        let items = self.form != Form::Value
            && (self.shapes.iter()).any(|s| s.types.contains(&JsonType::Array) && empty_array(s));
        items || self.shapes.iter().any(|s| inside(s, &mut arrays))
    }

    /// Whether the numbers this value may be, or hold in its arrays, are known to have no
    /// fraction: what is computed of them by `+`, `-`, `*` and `%` has none either. Not those of
    /// a field that the schema does not have, which a document may have all the same.
    fn whole_numbers(&self) -> bool {
        let elements = self.elements();
        let fraction = |s: &Sh<'_>| s.types.contains(&JsonType::Number);
        !self.never_there()
            && !elements.partial
            && !elements.function
            && !elements.shapes.iter().any(fraction)
    }

    /// The items a path step iterates over: arrays are replaced by their items, recursively.
    pub fn elements(&self) -> Ty<'s> {
        let mut found = Found::default();
        let unknown = self.gather_elements(&mut found);
        Ty {
            partial: self.partial || unknown,
            function: self.function,
            sifted: self.sifted,
            shapes: found.known.shapes,
            some: found.some.shapes,
            ..Ty::default()
        }
    }

    /// Adds the shapes of [`Ty::elements`] to `out`, and gives whether an item may be anything.
    fn gather_elements(&self, out: &mut Found<'s>) -> bool {
        let mut arrays = Vec::new();
        let mut unknown = false;
        for shape in &self.shapes {
            unknown |= out.push(*shape, false, &mut arrays);
        }
        arrays.clear();
        let waiting = std::mem::take(&mut out.waiting);
        for shape in self.some.iter().chain(&waiting.shapes) {
            out.push(*shape, true, &mut arrays);
        }
        unknown
    }

    /// The fields available on the (element) shapes, merged by name in first-seen order, each
    /// with the definitions its shape is read in, then those that only some of the values are known
    /// to have ([`Ty::some`]), told so.
    pub fn fields(&self) -> Vec<(&'s str, &'s Field, &'s Definitions, bool)> {
        let Ty { shapes, some, .. } = self.elements();
        let mut out: Vec<(&'s str, &'s Field, &'s Definitions, bool)> = Vec::new();
        // A shape has each name once: only another can have given it already.
        let alone = shapes.len() + some.len() == 1;
        let mut names: HashSet<&'s str> = HashSet::new();
        let known = shapes.iter().map(|shape| (shape, false));
        for (shape, of_some) in known.chain(some.iter().map(|shape| (shape, true))) {
            for (name, field) in &shape.shape.fields {
                if alone || names.insert(name) {
                    out.push((name, field, shape.defs, of_some));
                }
            }
        }
        out
    }

    /// Whether one of the (element) shapes has field `name`: lists it, or is open to it
    /// ([`Shape::other_field`]).
    pub fn has_field(&self, name: &str) -> bool {
        self.elements()
            .shapes
            .iter()
            .any(|shape| shape.field_shape(name).is_some())
    }

    /// The value of field `name` on the element shapes, looked up by the step at `at`, which
    /// makes it undefined where an array may be empty, an item may not be an object, or an
    /// object may lack the field.
    pub fn field(&self, name: &str, at: Span) -> Ty<'s> {
        let elements = self.elements();
        let mut out = Ty {
            partial: elements.partial,
            function: elements.function,
            ..Ty::default()
        };
        // The lookup finds nothing in an empty array, at any depth (`x` over `[[]]`), nor in a
        // function or another value of no shape that is known to have no fields.
        let mut miss = self.may_be_empty()
            || self.may_hold_empty_arrays()
            || elements.function
            || (elements.shapes.is_empty() && !elements.partial);
        let mut all = Joined::default();
        for shape in &elements.shapes {
            let field = shape.shape.fields.get(name);
            miss |= shape.types.iter().any(|t| *t != JsonType::Object)
                || !field.is_some_and(|f| f.required && !elements.sifted);
            let given = match field {
                Some(field) => Some(&field.shape),
                None => shape.shape.other_field(name),
            };
            if let Some(given) = given {
                all.add(given, shape.defs);
            }
        }
        for shape in &elements.some {
            if let Some(field) = shape.shape.field_shape(name) {
                all.add_some(field, shape.defs);
            }
        }
        out.partial |= all.partial;
        (out.shapes, out.some) = (all.shapes.shapes, all.some.shapes);
        out.undefined = miss.then_some(at);
        out
    }

    /// Whether this is known to be objects whose fields are all known.
    pub fn is_known_objects(&self) -> bool {
        let elements = self.elements();
        !elements.partial && elements.shapes.iter().any(|s| s.is_object())
    }

    /// The signature symbols of the values this type may have, and of the items of its arrays;
    /// `None` when the type is not fully known. Undefined (`m`) is left out.
    pub fn symbols(&self) -> Option<Symbols> {
        fn symbol(t: JsonType) -> char {
            match t {
                JsonType::Null => 'l',
                JsonType::Boolean => 'b',
                JsonType::Integer | JsonType::Number => 'n',
                JsonType::String => 's',
                JsonType::Array => 'a',
                JsonType::Object => 'o',
            }
        }
        fn add(set: &mut String, c: char) {
            if !set.contains(c) {
                set.push(c);
            }
        }
        if self.partial || self.function || self.never_there() {
            return None;
        }
        let mut shapes = Symbols::default();
        // Those of the definitions that the items of these arrays refer to, each read once.
        let mut read: HashMap<*const Shape, (Stands, String)> = HashMap::new();
        for shape in &self.shapes {
            for &t in &shape.types {
                add(&mut shapes.values, symbol(t));
                if t == JsonType::Array {
                    let Some(items) = shape.shape.items.as_deref() else {
                        shapes.open = true;
                        continue;
                    };
                    let below = || {
                        let (mut below, mut symbols) = (Gathered::default(), String::new());
                        let told = referred(items, shape.defs, &mut below);
                        for &t in below.shapes.iter().flat_map(|s| &s.types) {
                            add(&mut symbols, symbol(t));
                        }
                        (told, symbols)
                    };
                    let one;
                    let (told, below) = match single(items, shape.defs) {
                        Some(definition) if self.shapes.len() > 1 => {
                            read.entry(definition).or_insert_with(below)
                        }
                        _ => {
                            one = below();
                            &one
                        }
                    };
                    if told.through(items).is_open() {
                        shapes.open = true;
                        continue;
                    }
                    let own = items.types.iter().map(|t| symbol(*t));
                    for symbol in own.chain(below.chars()) {
                        add(&mut shapes.items, symbol);
                    }
                }
            }
        }
        // Items not known are values not known where the value is an array of the shapes or a
        // sequence of them, which gives their items as values.
        if shapes.open && (self.form != Form::Value || self.sequence.is_some()) {
            return None;
        }
        // An array of the shapes, or a sequence of their values, is an array whose items are
        // those values.
        let mut out = match self.form {
            Form::Value => shapes.clone(),
            Form::Array => Symbols {
                values: String::new(),
                items: shapes.values.clone(),
                open: false,
            },
            Form::Either => Symbols {
                values: shapes.values.clone(),
                items: shapes.values.clone(),
                open: false,
            },
        };
        if self.form != Form::Value {
            add(&mut out.values, 'a');
            // An array of arrays: their items are counted with the items, which a path
            // flattens.
            for c in shapes.items.chars() {
                add(&mut out.items, c);
            }
        }
        if self.sequence.is_some() {
            add(&mut out.values, 'a');
            let values = shapes.values.chars().filter(|c| *c != 'a');
            for c in values.chain(shapes.items.chars()).collect::<Vec<_>>() {
                add(&mut out.items, c);
                // A sequence of one value is that value: an item of an array it flattened too.
                add(&mut out.values, c);
            }
        }
        Some(out)
    }

    /// What `*`, the step at `at`, gives of this value, one item: the values of the fields of an
    /// object, or the items of an array. Where one of them is an array, the evaluation gives an
    /// array of what they all hold, at every level, one of a single value or of none too; where
    /// none is, it gives a sequence of them.
    fn wildcard(&self, at: Span) -> Ty<'s> {
        let mut out = Ty {
            partial: self.partial,
            function: self.function,
            ..Ty::default()
        };
        // Whether there may be no value to give, several, one that is an array, or none but
        // empty arrays; and whether one always is an array.
        let mut none = self.function || (self.shapes.is_empty() && !self.partial);
        let (mut several, mut some_array, mut empty) = (false, false, false);
        let mut array = !none && !self.partial;
        let mut given = Given::default();
        // `values` with whether each is always there; `many` where each stands for several.
        let mut read = |values: Vec<(Asked, bool)>, many: bool| {
            let there = |test: &dyn Fn(&Asked) -> bool| values.iter().any(|(v, t)| *t && test(v));
            none |= !there(&|_| true);
            array &= there(&|v| v.always_array);
            empty |= !there(&|v| !v.may_add_nothing && !v.may_hold_empty_arrays);
            several |= many || values.len() > 1;
            for (value, _) in values {
                some_array |= value.may_be_array;
                out.partial |= value.partial;
            }
        };
        if self.form != Form::Value {
            let items = Ty {
                form: Form::Value,
                ..self.clone()
            };
            read(vec![(given.ask(&items), !self.empty)], true);
            out.sifted |= self.sifted;
        }
        let objects = match self.form {
            Form::Array => &[],
            _ => self.shapes.as_slice(),
        };
        for shape in objects {
            if shape.types.contains(&JsonType::Array) {
                let items = match &shape.shape.items {
                    Some(items) => given.ask_shape(items, shape.defs),
                    None => given.ask(&Ty::data()),
                };
                read(vec![(items, !empty_array(shape))], true);
            }
            if shape.is_object() {
                let others = shape.shape.other_shapes();
                let many = !others.is_empty();
                let fields =
                    (shape.shape.fields.values()).map(|f| (&f.shape, f.required && !self.sifted));
                let values = fields.chain(others.into_iter().map(|s| (s, false)));
                let asked = values.map(|(s, there)| (given.ask_shape(s, shape.defs), there));
                read(asked.collect(), many);
            }
            if !(shape.types.iter()).all(|t| matches!(t, JsonType::Array | JsonType::Object)) {
                read(Vec::new(), false);
            }
        }
        let some = match self.form {
            Form::Array => &[],
            _ => self.some.as_slice(),
        };
        for shape in some {
            let fields = shape.shape.fields.values().map(|f| &f.shape);
            let values = fields.chain(shape.shape.other_shapes());
            for value in values.chain(shape.shape.items.as_deref()) {
                given.tell(value, shape.defs);
            }
        }
        out.shapes = given.found.known.shapes;
        out.some = given.found.some.shapes;
        out.form = match (array, some_array) {
            (true, _) => Form::Array,
            (false, true) => Form::Either,
            (false, false) => Form::Value,
        };
        out.empty = some_array && empty;
        out.sequence = (several && !array).then_some(at);
        out.undefined = none.then_some(at);
        out
    }

    fn descendants(&self) -> Ty<'s> {
        let mut out = Ty {
            partial: self.partial,
            function: self.function,
            sifted: self.sifted,
            ..Ty::default()
        };
        let elements = self.elements();
        out.partial |= elements.partial;
        let mut below = Below::of(elements.shapes, HashSet::new());
        // What some of the values below are, read once all that is known is.
        let mut some = Gathered::of(elements.some);
        while let Some(shape) = below.next() {
            // Nor is it told what an array holds whose items are not.
            let array = shape.types.contains(&JsonType::Array);
            out.partial |= shape.types.is_empty() || (array && shape.shape.known_items().is_none());
            out.shapes.push(shape);
            for (child, told) in below.enter(shape, referred) {
                let told = told.through(child);
                out.partial |= told.unknown;
                if told.is_open() {
                    some_of(child, shape.defs, &mut some);
                }
            }
        }
        let mut below = Below::of(some.shapes, below.seen);
        while let Some(shape) = below.next() {
            if shape.types.is_empty() {
                continue;
            }
            out.some.push(shape);
            below.enter(shape, |child, defs, all| {
                add_told(all, Ty::of(child, defs));
                Stands::default()
            });
        }
        out
    }
}

/// What `**` has still to go through, each shape once: the first value and all that is below it,
/// then the one after it.
struct Below<'s> {
    /// The shapes gone through: a recursive schema leads back to them.
    seen: HashSet<*const Shape>,
    pending: Vec<Next<'s>>,
    /// The shapes that each definition stands for, from the first that no other place led to, and
    /// what they leave untold.
    read: HashMap<*const Shape, (std::vec::IntoIter<Sh<'s>>, Stands)>,
}

#[derive(Clone, Copy)]
enum Next<'s> {
    Shape(Sh<'s>),
    /// Those that a definition stands for.
    Definition(*const Shape),
}

impl<'s> Below<'s> {
    fn of(shapes: Vec<Sh<'s>>, seen: HashSet<*const Shape>) -> Self {
        Below {
            seen,
            pending: shapes.into_iter().rev().map(Next::Shape).collect(),
            read: HashMap::new(),
        }
    }

    // Iterative, so that a deep schema cannot overflow the stack.
    fn next(&mut self) -> Option<Sh<'s>> {
        while let Some(next) = self.pending.pop() {
            let new = |shape: &Sh<'s>| !self.seen.contains(&std::ptr::from_ref(shape.shape));
            let shape = match next {
                Next::Shape(shape) => Some(shape).filter(new),
                Next::Definition(definition) => {
                    let left = self.read.get_mut(&definition).map(|(left, _)| left);
                    let shape = left.and_then(|left| left.find(new));
                    self.pending.extend(shape.map(|_| next));
                    shape
                }
            };
            if let Some(shape) = shape {
                self.seen.insert(shape.shape);
                return Some(shape);
            }
        }
        None
    }

    /// Goes next through the values one level below those of `shape`: gives the shape of each, with
    /// what the definitions that it refers to leave untold, as `read` does, which adds what they
    /// stand for.
    fn enter(
        &mut self,
        shape: Sh<'s>,
        read: impl Fn(&'s Shape, &'s Definitions, &mut Gathered<'s>) -> Stands,
    ) -> Vec<(&'s Shape, Stands)> {
        let (from, defs) = (self.pending.len(), shape.defs);
        let read = |shape| {
            let mut all = Gathered::default();
            let told = read(shape, defs, &mut all);
            (all.shapes.into_iter(), told)
        };
        let mut entered = Vec::new();
        for shape in inside(shape.shape) {
            if shape.references.is_empty() || !shape.types.is_empty() {
                self.pending.push(Next::Shape(Sh { shape, defs }));
            }
            let told = match single(shape, defs).filter(|_| shape.some_values.is_empty()) {
                Some(definition) => {
                    self.pending.push(Next::Definition(definition));
                    let read = self.read.entry(definition).or_insert_with(|| read(shape));
                    read.1
                }
                None => {
                    let (shapes, told) = read(shape);
                    self.pending.extend(shapes.map(Next::Shape));
                    told
                }
            };
            entered.push((shape, told));
        }
        self.pending[from..].reverse();
        entered
    }
}

/// The shapes of the values one level below those of `shape`, which `**` goes through.
fn inside(shape: &Shape) -> impl Iterator<Item = &Shape> {
    let children = shape.fields.values().map(|f| &f.shape);
    // What a schema says of items is of none where the value is no array.
    let arrays = shape.types.contains(&JsonType::Array);
    // The items of a tuple that any item may follow are known by position only.
    let positions: &[Shape] = match arrays && shape.known_items().is_none() {
        true => &shape.prefix_items,
        false => &[],
    };
    children
        .chain(shape.other_shapes())
        .chain(shape.items.as_deref().filter(|_| arrays))
        .chain(positions)
}

/// Signature symbols (`s`, `n`, `a`...), see [`Ty::symbols`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Symbols {
    /// The types of the value.
    pub values: String,
    /// The types of the items of its arrays.
    pub items: String,
    /// An array whose items are not known (`{"type": "array"}`): `items` may lack some. Only a
    /// value that is the shapes themselves, not an array or a sequence of them, has it.
    pub open: bool,
}

impl Symbols {
    /// Whether the arrays the value may be are known to have no items: `[]`.
    pub fn empty_array(&self) -> bool {
        self.values.contains('a') && self.items.is_empty() && !self.open
    }
}

/// Where the names of a list are in it, those of each in order, once the list has more than
/// [`Places::FEW`]: a few are looked for one by one.
#[derive(Debug, Clone, Default)]
struct Places(Option<HashMap<String, Vec<usize>>>);

impl Places {
    const FEW: usize = 32;

    /// Adds `name` to `list`.
    fn push<T>(&mut self, list: &mut Vec<(String, T)>, name: String, value: T) {
        list.push((name, value));
        if list.len() > Self::FEW {
            let new = if self.0.is_none() { 0 } else { list.len() - 1 };
            let places = self.0.get_or_insert_default();
            for (at, (name, _)) in list.iter().enumerate().skip(new) {
                match places.get_mut(name) {
                    Some(places) => places.push(at),
                    None => _ = places.insert(name.clone(), vec![at]),
                }
            }
        }
    }

    /// Leaves the first `len` of `list`.
    fn truncate<T>(&mut self, list: &mut Vec<(String, T)>, len: usize) {
        if len <= Self::FEW {
            self.0 = None;
        }
        let dropped = list.drain(len.min(list.len())..);
        let Some(kept) = &mut self.0 else {
            return;
        };
        for (name, _) in dropped {
            if let Some(places) = kept.get_mut(&name) {
                places.truncate(places.partition_point(|at| *at < len));
            }
        }
    }

    /// Where the last `name` of `list` in `range` is, of those that `is` holds for.
    fn last<T>(
        &self,
        list: &[(String, T)],
        range: Range<usize>,
        name: &str,
        is: impl Fn(&T) -> bool,
    ) -> Option<usize> {
        let Some(places) = &self.0 else {
            looked(range.len());
            let mut some = list[range.clone()].iter();
            let found = some.rposition(|(n, value)| n == name && is(value));
            return found.map(|at| range.start + at);
        };
        looked(1);
        let places = places.get(name)?;
        let before = places.partition_point(|at| *at < range.end);
        let places = places[..before].iter().rev().copied();
        let mut places = places.take_while(|at| *at >= range.start);
        places.find(|at| is(&list[*at].1))
    }
}

/// Variables in scope, innermost last.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope<'s> {
    variables: Vec<(String, Ty<'s>)>,
    places: Places,
    /// The assignments that the walk has not come to yet, in the frames around the node it is at
    /// ([`Frames`]), each with where its `:=` starts, or [`COME`]: the next one to come last,
    /// those of the outermost frame first.
    later: Vec<(String, usize)>,
    later_places: Places,
    /// The functions around the node that may be called later, the innermost last, which see some
    /// of those too.
    functions: Vec<Function>,
}

/// In place of where a `:=` of [`Scope::later`] starts, once the walk has come to it.
const COME: usize = usize::MAX;

/// A function that may be called later, and so sees what the frames around it assign after it,
/// each with no type: a name assigned again may have either value.
#[derive(Debug, Clone)]
struct Function {
    /// How many variables were in the scope before it.
    scope: usize,
    /// Those of [`Scope::later`] that it sees.
    later: Range<usize>,
}

impl<'s> Scope<'s> {
    pub fn len(&self) -> usize {
        self.variables.len()
    }

    pub fn push(&mut self, name: String, ty: Ty<'s>) {
        self.places.push(&mut self.variables, name, ty);
    }

    /// Leaves the first `len` variables.
    fn truncate(&mut self, len: usize) {
        self.places.truncate(&mut self.variables, len);
    }

    /// The type of the innermost variable called `name`; `Some(None)` where nothing is known of it,
    /// as a function sees one that is assigned after it.
    pub fn find(&self, name: &str) -> Option<Option<&Ty<'s>>> {
        self.find_before(name, self.len())
    }

    /// [`Scope::find`] of what was in the scope before the variable at the place `end`.
    fn find_before(&self, name: &str, end: usize) -> Option<Option<&Ty<'s>>> {
        let place = self.places.last(&self.variables, 0..end, name, |_| true);
        let functions = self.functions.iter().rev().skip_while(|f| f.scope > end);
        let mut inside = functions.take_while(|f| place.is_none_or(|place| place < f.scope));
        let sees = |f: &Function| {
            let places = &self.later_places;
            let later = places.last(&self.later, f.later.clone(), name, |start| *start != COME);
            later.is_some()
        };
        match inside.any(sees) {
            true => Some(None),
            false => place.map(|place| Some(&self.variables[place].1)),
        }
    }

    pub fn has(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// The names of [`Scope::names`], at most: one may be there more than once.
    pub fn count(&self) -> usize {
        let later = self.functions.iter().map(|f| f.later.len());
        self.len() + later.sum::<usize>()
    }

    /// The names that the node may read, the innermost last, each with its type, where it is
    /// known.
    pub fn names(&self) -> Vec<(&str, Option<&Ty<'s>>)> {
        let mut names = Vec::new();
        let (mut from, mut seen) = (0, 0..0);
        for Function { scope, later } in &self.functions {
            let bound = &self.variables[from..*scope];
            names.extend(bound.iter().map(|(name, ty)| (name.as_str(), Some(ty))));
            // A transform sees those that a function in it does, which then are there already,
            // but for those bound again since.
            let again: HashSet<&str> = match seen.end > later.start {
                true => bound.iter().map(|(name, _)| name.as_str()).collect(),
                false => HashSet::new(),
            };
            let coming = later.clone().zip(&self.later[later.clone()]);
            let coming = coming.filter(|(_, (_, start))| *start != COME);
            let new = coming
                .filter(|(at, (name, _))| !seen.contains(at) || again.contains(name.as_str()));
            names.extend(new.map(|(_, (name, _))| (name.as_str(), None)));
            (from, seen) = (*scope, later.clone());
        }
        let bound = self.variables[from..].iter();
        names.extend(bound.map(|(name, ty)| (name.as_str(), Some(ty))));
        names
    }
}

impl<'s> FromIterator<(String, Ty<'s>)> for Scope<'s> {
    fn from_iter<I: IntoIterator<Item = (String, Ty<'s>)>>(variables: I) -> Self {
        let mut scope = Scope::default();
        for (name, ty) in variables {
            scope.push(name, ty);
        }
        scope
    }
}

/// What the walk reports to its visitor.
pub(crate) enum Event<'a, 's> {
    /// A field name used as a path step, with the context it is looked up in.
    Field {
        node: &'a Node,
        name: &'a str,
        ctx: &'a Ty<'s>,
        scope: &'a Scope<'s>,
    },
    /// A variable reference.
    Variable {
        node: &'a Node,
        name: &'a str,
        ty: &'a Ty<'s>,
        scope: &'a Scope<'s>,
    },
    /// A call of a function named by a variable, `$name(...)`, or its partial application.
    Call {
        /// The `$name` node.
        node: &'a Node,
        name: &'a str,
        /// The span and type of each argument, the value applied with `~>` included.
        types: &'a [(Span, Ty<'s>)],
        /// Whether it is a partial application, `$name(?, …)`, each of whose arguments stands in
        /// its place, the type of a `?` not known.
        partial: bool,
        /// Whether a variable of the expression has the name where the call is.
        bound: bool,
    },
    /// A variable bound by `:=`, a function parameter, `@$name` or `#$name`.
    Bind { name: &'a str },
    /// Filters and a group-by written after a call that `~>` applies, which are never evaluated:
    /// `items ~> $sort()[0]` is `items ~> $sort()`.
    Unreached {
        /// The application, whose value the clauses were meant for.
        node: &'a Node,
        /// The clauses, from the first to the last.
        clauses: Span,
    },
    /// A comparison, `=`, `!=` or `in`, reported after both sides are walked.
    Compare {
        /// The comparison.
        node: &'a Node,
        op: BinaryOp,
        /// The type of the left-hand side.
        lhs: &'a Ty<'s>,
        rhs: &'a Node,
        /// The left-hand side, the operand whose type is `lhs`.
        left: &'a Node,
        /// The type of the right-hand side.
        right: &'a Ty<'s>,
        scope: &'a Scope<'s>,
    },
    /// An order comparison (`<`, `<=`, `>`, `>=`) or arithmetic (`+`, `-`, `*`, `/`, `%`),
    /// reported after both sides are walked.
    Operands {
        /// The operation.
        node: &'a Node,
        op: BinaryOp,
        /// The left-hand side and its type.
        lhs: (&'a Node, &'a Ty<'s>),
        /// The right-hand side and its type.
        rhs: (&'a Node, &'a Ty<'s>),
        scope: &'a Scope<'s>,
    },
    /// A negation, `-x`, reported after its operand is walked.
    Negate {
        /// The operation.
        node: &'a Node,
        /// The operand.
        operand: &'a Node,
        /// The operand's type.
        ty: &'a Ty<'s>,
        scope: &'a Scope<'s>,
    },
}

/// Functions whose result has the type of their first argument.
const PASSTHROUGH: &[&str] = &[
    "sort", "filter", "reverse", "distinct", "shuffle", "single", "clone", "sift",
];
/// Functions whose result structure is not derived from their arguments.
const OPAQUE: &[&str] = &[
    "map", "each", "zip", "eval", "spread", "match", "lookup", "reduce", "error", "assert", "merge",
];

pub(crate) struct Walker<'s, 'v> {
    pub root: Ty<'s>,
    pub externals: &'v Scope<'s>,
    /// The declared functions that no variable of the same name hides, each with the type of
    /// its result: what its signature declares, never undefined (`declared_result`).
    pub functions: &'v Scope<'s>,
    pub visit: &'v mut dyn FnMut(Event<'_, 's>),
    frames: Frames,
    /// The variables of the tuples that the last path or block walked gives the path around it
    /// (`(items#$i.price).{'price': $, 'of': %.name, 'at': $i}`), whose steps after it see them.
    given: Vec<(String, Ty<'s>)>,
    /// Whether a filter may have kept an item twice: positions do, `items[[0, 0]]`.
    twice: bool,
}

/// The assignments the walk has not come to yet, in the frames around the node it is at. A block
/// and a call of a function have a frame each, as do the steps of a path that run over tuples
/// ([`tuples_from`]), and the expression has one: `:=` binds in the frame it is evaluated in,
/// until the frame ends.
///
/// A function's body runs when it is called, so it sees what the frames around it assign after
/// it: itself, and a function defined later. Any other node sees only what was assigned before.
///
/// The names are in [`Scope::later`], which a node inside a function reads.
#[derive(Default)]
struct Frames {
    /// Where those of the innermost frame start.
    frame: usize,
    /// Where those of the frames inside the innermost function start: it sees those before them
    /// since the walk entered it.
    function: usize,
    /// The part of the innermost frame, by its place in the text, whose names
    /// [`Frames::enter_repeated`] put in the scope last.
    repeated: Known,
}

/// Where the names of [`Scope::later`] are that are in the scope already, with no type, but for
/// those bound again since: the parts nested in one that put them there have no need to put them
/// again, which would take a place in the scope for each name at each level.
#[derive(Clone, Copy, Default)]
struct Known {
    /// The part of the text that assigns them.
    start: usize,
    end: usize,
    /// How long the scope was once it held them.
    scope: usize,
}

impl Known {
    fn covers(&self, at: usize) -> bool {
        (self.start..self.end).contains(&at)
    }
}

/// What the frame around another has of its own, for [`Frames::leave`] to put back.
struct Around {
    frame: usize,
    repeated: Known,
}

impl Frames {
    /// Starts a frame whose expressions are `body`, and gives the one around it.
    fn enter<'a>(
        &mut self,
        body: impl IntoIterator<Item = &'a Node>,
        scope: &mut Scope<'_>,
    ) -> Around {
        let around = Around {
            frame: std::mem::replace(&mut self.frame, scope.later.len()),
            repeated: std::mem::take(&mut self.repeated),
        };
        let mut pending: Vec<&Node> = body.into_iter().collect();
        while let Some(node) = pending.pop() {
            if let NodeKind::Bind { lhs, .. } = &node.kind
                && let NodeKind::Variable { name, .. } = &lhs.kind
            {
                let places = &mut scope.later_places;
                places.push(&mut scope.later, name.clone(), node.span.start);
            }
            // The filters and the group-by of a block or a function are outside its frame.
            match &node.kind {
                NodeKind::Block { .. } => node.for_each_attr_child(|c| pending.push(c)),
                NodeKind::Lambda(def) if !def.thunk => {
                    node.for_each_attr_child(|c| pending.push(c));
                }
                // So is what a path evaluates for each tuple.
                NodeKind::Path { steps, .. } if tuples_from(steps) < steps.len() => {
                    for_each_part(node, steps, |part, tuple| {
                        if !tuple {
                            pending.push(part);
                        }
                    });
                }
                _ => node.for_each_child(|c| pending.push(c)),
            }
        }
        around
    }

    /// Ends the innermost frame; `around` is what [`Frames::enter`] gave.
    fn leave(&mut self, around: Around, scope: &mut Scope<'_>) {
        scope.later_places.truncate(&mut scope.later, self.frame);
        self.frame = around.frame;
        self.repeated = around.repeated;
    }

    /// Takes the assignment of `name` that starts at `start`, which the walk has come to.
    fn assigned(&mut self, name: &str, start: usize, scope: &mut Scope<'_>) {
        let (later, places) = (&mut scope.later, &scope.later_places);
        let frame = self.frame..later.len();
        let Some(at) = places.last(later, frame, name, |from| *from == start) else {
            return;
        };
        // The next one to come is the last, but for what is evaluated in another order than it is
        // written, as the keys of an object are before its values.
        later[at].1 = COME;
        let come = later[self.frame..].iter().rev();
        let left = later.len() - come.take_while(|(_, start)| *start == COME).count();
        scope.later_places.truncate(later, left);
        // The parts of a transform are in the frame around it, and see those of that frame.
        let functions = scope.functions.iter_mut().rev();
        for function in functions.take_while(|f| f.later.end > left) {
            function.later.end = left;
        }
    }

    /// Lets the function that the walk enters see in `scope` the names that the frames around it
    /// assign after it is defined. Gives how many functions were around it, for
    /// [`Frames::leave_function`].
    fn enter_function(&mut self, scope: &mut Scope<'_>) -> usize {
        let around = scope.functions.len();
        let later = self.function..scope.later.len();
        if !later.is_empty() {
            scope.functions.push(Function {
                scope: scope.len(),
                later,
            });
        }
        around
    }

    /// Ends the function that [`Frames::enter_function`] entered with `around` around it.
    fn leave_function(&mut self, around: usize, scope: &mut Scope<'_>) {
        scope.functions.truncate(around);
    }

    /// Puts in `scope` the names assigned inside `span`, in the innermost frame: by a part that
    /// may be evaluated several times, or not at all, such as a step of a path with its filters.
    /// It then sees what it assigned for the item before (`items.[$last, $last := price]`), and
    /// what follows it may find the name with another value, or none. Gives what
    /// [`Frames::repeated`] was, to put back after the part.
    fn enter_repeated(&mut self, span: Span, scope: &mut Scope<'_>) -> Known {
        self.enter_repeated_but(span, |_| false, scope)
    }

    /// [`Frames::enter_repeated`] without the names whose assignment starts where `not` says:
    /// in parts among those of `span` that are evaluated after them.
    fn enter_repeated_but(
        &mut self,
        span: Span,
        not: impl Fn(usize) -> bool,
        scope: &mut Scope<'_>,
    ) -> Known {
        let names = Self::coming(&scope.later[self.frame..], span);
        let names = names.filter(|(_, start)| !not(*start)).cloned().collect();
        put(names, self.repeated, scope);
        let known = Known {
            start: span.start,
            end: span.end,
            scope: scope.len(),
        };
        std::mem::replace(&mut self.repeated, known)
    }

    /// The names assigned inside `span`, in the innermost frame.
    fn assigned_in(&self, span: Span, scope: &Scope<'_>) -> Vec<String> {
        let names = Self::coming(&scope.later[self.frame..], span);
        names.map(|(name, _)| name.clone()).collect()
    }

    /// Those of `later`, the assignments of a frame, that are inside `span`, the first to come
    /// first.
    fn coming(later: &[(String, usize)], span: Span) -> impl Iterator<Item = &(String, usize)> {
        (later.iter().rev())
            .filter(|(_, start)| *start != COME)
            .take_while(move |(_, start)| *start < span.end)
            .filter(move |(_, start)| *start >= span.start)
    }
}

/// Puts in `scope`, with no type, the `names` that are not `known` there already: each comes
/// with where it is assigned.
fn put(names: Vec<(String, usize)>, known: Known, scope: &mut Scope<'_>) {
    // Those bound again since, the last names of the scope.
    let again: HashSet<String> = match !names.is_empty() && known.start < known.end {
        true => {
            let last = scope.variables.iter().skip(known.scope);
            last.map(|(name, _)| name.clone()).collect()
        }
        false => HashSet::new(),
    };
    for (name, at) in names {
        if !known.covers(at) || again.contains(&name) {
            scope.push(name, Ty::unknown());
        }
    }
}

/// Where the steps of a path start to run over tuples, each in a frame that holds what the steps
/// before bound for its item (`@$v`, `#$i`, `%`) and what the step assigns: `steps.len()` where
/// none does. An array constructor that starts the path is evaluated before them.
fn tuples_from(steps: &[Node]) -> usize {
    let first = (steps.iter().position(|s| s.attrs().tuple)).unwrap_or(steps.len());
    let built = first == 0 && steps.first().is_some_and(|s| s.attrs().cons_array);
    first + usize::from(built)
}

/// Calls `f` for each part of `path`, whose steps, `steps`, come to run over tuples, with whether
/// it is evaluated for each tuple, in a frame of its own, or in the frame around the path: the
/// steps before those, the terms of a sort that makes the tuples, which reads the items there
/// are before them (`items^(price)#$i`), and the group-by of a path that may give nothing before
/// it has tuples.
fn for_each_part<'n>(path: &'n Node, steps: &'n [Node], mut f: impl FnMut(&'n Node, bool)) {
    let from = tuples_from(steps);
    for (i, step) in steps.iter().enumerate() {
        match &step.kind {
            NodeKind::Sort { terms } if i == from => {
                terms.iter().for_each(|t| f(&t.expr, false));
                step.for_each_attr_child(|c| f(c, true));
            }
            _ => f(step, i >= from),
        }
    }
    let grouped = steps.first().is_some_and(|s| s.attrs().tuple);
    path.for_each_attr_child(|c| f(c, grouped));
}

/// Whether `pattern`, that of a transform, gives each object once, and before those inside it:
/// the update of an object then reads its fields as the value had them. A path of fields, `*`,
/// one `**` and filters does; other expressions may give one twice (`[$, $]`, `items.%`).
fn gives_each_once(pattern: &Node) -> bool {
    let (mut everywhere, mut sorted) = (0, false);
    let mut nodes = vec![pattern];
    while let Some(node) = nodes.pop() {
        if node.attrs().group.is_some() {
            return false;
        }
        match &node.kind {
            NodeKind::Path { steps, .. } => nodes.extend(steps),
            NodeKind::Block { exprs, .. } if exprs.len() == 1 => nodes.extend(exprs),
            NodeKind::Name { .. } | NodeKind::Wildcard => {}
            NodeKind::Variable { name, .. } if name.is_empty() => {}
            NodeKind::Descendant => everywhere += 1,
            NodeKind::Sort { .. } => sorted = true,
            _ => return false,
        }
    }
    everywhere == 0 || (everywhere == 1 && !sorted)
}

/// Makes what was assigned since `mark` unknown: by a part that may not be evaluated, such as a
/// branch of a condition.
fn perhaps(scope: &mut Scope<'_>, mark: usize) {
    for (_, ty) in scope.variables.iter_mut().skip(mark) {
        *ty = Ty::unknown();
    }
}

impl<'s, 'v> Walker<'s, 'v> {
    /// A walker of an expression over a document of type `root`; see the fields.
    pub fn new(
        root: Ty<'s>,
        externals: &'v Scope<'s>,
        functions: &'v Scope<'s>,
        visit: &'v mut dyn FnMut(Event<'_, 's>),
    ) -> Self {
        Walker {
            root,
            externals,
            functions,
            visit,
            frames: Frames::default(),
            given: Vec::new(),
            twice: false,
        }
    }

    /// Walks `root`, the whole expression, evaluated against `ctx`, and gives the type of its
    /// result.
    pub fn run(&mut self, root: &Node, ctx: &Ty<'s>, scope: &mut Scope<'s>) -> Ty<'s> {
        self.frames.enter([root], scope);
        self.walk(root, ctx, scope)
    }

    fn lookup(&self, name: &str, scope: &Scope<'s>) -> Ty<'s> {
        let found = scope.find(name).or_else(|| self.externals.find(name));
        found.flatten().cloned().unwrap_or_else(Ty::unknown)
    }

    /// Walks `node` evaluated against context `ctx`, returning the type of its result.
    fn walk(&mut self, node: &Node, ctx: &Ty<'s>, scope: &mut Scope<'s>) -> Ty<'s> {
        // Very deep expressions are typed only down to where the stack allows.
        if jlens_core::stack::exhausted() {
            return Ty::unknown();
        }
        jlens_core::stack::grow(|| self.walk_inner(node, ctx, scope))
    }

    fn walk_inner(&mut self, node: &Node, ctx: &Ty<'s>, scope: &mut Scope<'s>) -> Ty<'s> {
        let ty = match &node.kind {
            NodeKind::Path {
                steps,
                keep_singleton_array,
            } => {
                let around = self.frames.repeated;
                let assigned = self.frames.assigned_in(node.span, scope);
                let mark = scope.len();
                // Where the scope holds what the steps bind for each item: `@$v`, `#$i`, and what
                // `%` refers to.
                let mut own: Vec<usize> = Vec::new();
                let first = steps.first();
                let simple = first.is_some_and(Self::is_simple_step);
                // A first step that looks no field up runs over the items of an array too, but
                // for a variable, an array constructor, and the document, which is one item.
                let by_item = !simple
                    && !ctx.document
                    && first.is_some_and(|s| {
                        !matches!(s.kind, NodeKind::Variable { .. }) && !s.attrs().cons_array
                    });
                let runs = by_item && ctx.may_be_array();
                let mut cur = if runs { ctx.items() } else { ctx.clone() };
                // The steps, and what they hold, are evaluated against the array itself, but for
                // those after a variable that a focus binds, `$x@$v.(…)`: the document, still.
                cur.document = ctx.document
                    && first.is_some_and(|s| matches!(s.kind, NodeKind::Variable { .. }));
                cur.wrapped = false;
                let mut result = Ty::unknown();
                // Where the path may give nothing. Each step is walked against one item, and
                // gives nothing where its result for an item may be undefined, a filter may
                // drop every item, or the step before gave an empty array. An empty array of
                // the last step is the result as it is, unless the step ran over several items:
                // their arrays are then flattened into a sequence, which is undefined when
                // empty. The array constructor that starts a path is never flattened.
                //
                // `several` is where the steps may start to run over several items: the step
                // that gave arrays, or a sequence. A step that runs over several items gives a
                // sequence, as does a filter that may keep several. Over an array, a first step
                // that looks fields up runs over its items; another, a block or a function
                // (`(1 + 1).$string()`), is evaluated once against the document, and for each
                // item inside a path.
                let start = first.map_or(node.span, |s| s.span);
                let mut undefined = (runs && ctx.may_be_empty()).then_some(start);
                let mut several = (runs || (simple && ctx.may_be_array())).then_some(start);
                let mut sequence = None;
                // Whether anything but the group whose items are the context made them several
                // ([`Ty::by_group`]). The first such cause is the one told, not the group.
                let mut otherwise = several.is_some() && !ctx.by_group;
                // A step that may be anything, and so may give an array: the steps after it run
                // over several items where one of them is known (`$v.$$.id`); where none is,
                // nothing is known of the result, a sequence included (`a.b` with no schema).
                let mut anything = None;
                // A step before bound a variable (`@$v`): the steps after it are evaluated
                // against the items of the step before it.
                let mut bound = false;
                // A step before the last that may be anything may give nothing, and the steps
                // after it are then not evaluated: where the result is known all the same, as
                // a step that does not read its context gives it (`$v.$$`), it may be
                // undefined there.
                let mut unknown_before = None;
                // Whether a step may give a function, or a value that holds one.
                let mut function = false;
                // Whether a filter's test is not known, and may be positions: they may take one
                // value twice.
                let mut repeats = false;
                // A step made tuples, this one or one before it: the steps from there on are
                // evaluated for each, in a frame of its own, and the path gives the item of each,
                // an array among them whole. An array constructor that starts the path makes none.
                let from = tuples_from(steps);
                let tuple_parts = || {
                    let mut parts = Vec::new();
                    for_each_part(node, steps, |part, tuple| {
                        if tuple {
                            parts.push(part);
                        }
                    });
                    parts
                };
                let mut frame = None;
                // The last step built an array for each item it ran over, which the path's
                // sequence keeps whole.
                let mut whole = false;
                // A step gave an array that is read whole: one after it that gives its context,
                // `(id.[$]).($)`, gives that array, still whole.
                let mut built = false;
                // The array constructor that starts the path may give an empty array, which is
                // then the path's value: `[note].$` is `[]` without a note.
                let mut starts_empty = false;
                let last = steps.len().saturating_sub(1);
                for (i, step) in steps.iter().enumerate() {
                    let cons = i == 0 && step.attrs().cons_array;
                    let tuple = i >= from;
                    let sorted = matches!(step.kind, NodeKind::Sort { .. });
                    if i == from && !sorted {
                        frame = Some(self.frames.enter(tuple_parts(), scope));
                    } else if i <= from {
                        // Evaluated in the frame around the path, for each item; an array
                        // constructor that starts the path, once.
                        self.frames.repeated = around;
                        if !cons {
                            self.frames.enter_repeated(step.span, scope);
                        }
                    }
                    // A step that a parent operator (`%`) refers to binds the item it is
                    // evaluated against, under the operator's label. The item is always there: an
                    // item of an array, but for a document, which is one.
                    if let Some(label) = &step.attrs().ancestor_label {
                        let mut item = match i {
                            0 if !ctx.document => cur.items(),
                            _ => cur.clone(),
                        };
                        item.document = false;
                        own.push(scope.len());
                        scope.push(label.clone(), item);
                    }
                    // Whether the step may run over several items.
                    let over_items = several.is_some() || anything.is_some();
                    // `*`, `**` and a name written as a text have filters and a group-by of their
                    // own where they start the path, `*[0].id` and `'items'{type: price}.toy`, as
                    // a step that is walked whole.
                    let clauses = Self::is_simple_step(step)
                        && (!step.attrs().predicate.is_empty() || step.attrs().group.is_some());
                    // An array constructor that starts the path is evaluated as it is alone,
                    // over a document that is an array too, which `*` reads as one item, and so
                    // does a name for its clauses, which read what all the items gave.
                    let one = ctx.document && (clauses || matches!(step.kind, NodeKind::Wildcard));
                    let assigned = scope.len();
                    let mut res = if cons {
                        let over = Ty {
                            wrapped: true,
                            ..ctx.clone()
                        };
                        self.step(step, &over, true, scope)
                    } else {
                        self.step(step, &cur, i == 0 && !one, scope)
                    };
                    if clauses {
                        res = self.filtered(step, res, scope);
                    }
                    if tuple {
                        // What the step assigned for a tuple, no other step finds.
                        perhaps(scope, assigned);
                    }
                    if i == from && sorted {
                        frame = Some(self.frames.enter(tuple_parts(), scope));
                    }
                    res.whole |= built && res.may_be_array();
                    built |= res.whole;
                    // A block around a path that a `%` after the block reaches gives its tuples,
                    // but where it starts the path and is read as an array constructor is.
                    if step.attrs().tuple && matches!(step.kind, NodeKind::Block { .. }) {
                        let mut given = std::mem::take(&mut self.given);
                        given.retain(|_| !cons);
                        own.extend(scope.len()..scope.len() + given.len());
                        (given.into_iter()).for_each(|(name, ty)| scope.push(name, ty));
                    }
                    function |= res.function;
                    if i < last && res.partial {
                        unknown_before = unknown_before.or(Some(step.span));
                    }
                    // An array constructor after the first step gives one array for each item,
                    // which the next step reads whole (`items.[price].$count($)`), and a sort
                    // gives as it is; their filters read the items.
                    whole = step.attrs().stages.is_empty()
                        && match step.kind {
                            NodeKind::Sort { .. } => whole,
                            NodeKind::Array { .. } => i > 0 && step.attrs().cons_array,
                            _ => false,
                        };
                    built |= whole;
                    // An array the step may give: a shape of one, or a value built as one, such
                    // as a variable bound to an array constructor (`$p.($)`).
                    let arrays = !cons && (res.has_arrays() || res.form != Form::Value);
                    undefined = undefined.or(res.undefined);
                    // A lookup after it finds nothing in the empty arrays it may hold.
                    let lookup = steps.get(i + 1).is_some_and(|s| {
                        matches!(
                            s.kind,
                            NodeKind::Name { .. } | NodeKind::Wildcard | NodeKind::Descendant
                        )
                    });
                    // A sort gives each item as it is, an empty array too.
                    let empty = (res.may_be_empty() && (lookup || !sorted))
                        || (lookup && res.may_hold_empty_arrays());
                    if cons && i < last {
                        starts_empty = res.may_be_empty();
                        // A block that starts so is read as the constructor is, and gives the
                        // steps after it nothing where its value is no array: `([1].$).$`.
                        if !res.always_array() {
                            undefined = undefined.or(Some(step.span));
                        }
                    } else if !cons && !whole && empty && (i < last || several.is_some() || tuple) {
                        // One the path builds is an item where it is empty too.
                        undefined = undefined.or(Some(step.span));
                    }
                    if !res.partial {
                        if !otherwise {
                            several = anything.or(several);
                        }
                        otherwise |= anything.is_some();
                    }
                    if otherwise || res.by_group {
                        several = several.or(res.sequence);
                    } else {
                        several = res.sequence.or(several);
                        otherwise = res.sequence.is_some();
                    }
                    sequence = several;
                    // What the step's filters, and the steps after it, read of its result: the
                    // items one level down, as the path's sequence gives them, so that the
                    // items of `array<array<T>>` are arrays (`m.($count($))`), or tuples whose
                    // positions are known.
                    let mut elements = if whole {
                        Ty {
                            whole,
                            ..res.clone()
                        }
                    } else if sorted {
                        // The items sorted, as they are: an array among them is one item.
                        cur.clone()
                    } else {
                        Self::read_after(step, &res)
                    };
                    elements.by_group = false;
                    // What the filters keep. A literal index, `point[1]`, takes one item: of a
                    // tuple, the item at its position, and an index after it takes an item
                    // of that item, `rows[0][1]`. The position holds where the step gives one
                    // array for each item it runs over: where those items are arrays
                    // themselves, the step reads them all, and the index is one into all
                    // their values. A filter after another reads what that one held
                    // ([`Held`]): the items of the one array a position selected,
                    // `rows[$i][$j]`, or the values a test kept.
                    let mut kept: Option<Ty<'s>> = None;
                    let mut held = Held::Value;
                    // What the next step reads of the values the last filter kept.
                    let mut next = Held::Value;
                    let mut literal_so_far = true;
                    let mut one_array = None;
                    // Whether the value the next filter reads may hold several items, and the
                    // filter that may have kept several: a number takes one item, which holds
                    // several where it is an array (`matrix[0][x > 0]`).
                    let mut over_several = res.may_hold_several() || (tuple && over_items);
                    let mut kept_several = None;
                    let stages = &step.attrs().stages;
                    // The step's position and focus are bound before its filters, which read
                    // them; a filter after a focus (`items@$v[...]`) is evaluated against the
                    // context of the step, as jsonata-js evaluates it over the tuples. For the
                    // first step that is one item of an array, as for `%` above.
                    if i == 0 && step.attrs().focus.is_some() && (simple || cons) && !ctx.document {
                        cur = cur.items();
                    }
                    if let Some(index) = &step.attrs().index {
                        (self.visit)(Event::Bind { name: index });
                        own.push(scope.len());
                        scope.push(index.clone(), Ty::literal(JsonType::Integer));
                    }
                    if let Some(focus) = &step.attrs().focus {
                        (self.visit)(Event::Bind { name: focus });
                        own.push(scope.len());
                        scope.push(focus.clone(), elements.clone());
                    }
                    for (ss, stage) in stages.iter().enumerate() {
                        if let Stage::Index { var, .. } = stage {
                            (self.visit)(Event::Bind { name: var });
                            own.push(scope.len());
                            scope.push(var.clone(), Ty::literal(JsonType::Integer));
                        }
                        if let Stage::Filter {
                            expr,
                            span,
                            constant,
                        } = stage
                        {
                            // The items the filter runs over: those of the step's result, or what
                            // the filter before held.
                            let reads = match &kept {
                                Some(kept) => held.read(kept),
                                None => elements.clone(),
                            };
                            let over = if step.attrs().focus.is_some() {
                                &cur
                            } else {
                                &reads
                            };
                            // In the frame of a tuple, the test may find what it assigned
                            // itself, for all that is told here.
                            let repeated = self.frames.repeated;
                            if tuple {
                                self.frames.enter_repeated(*span, scope);
                            }
                            let assigned = scope.len();
                            let test = self.walk(expr, over, scope);
                            if tuple {
                                perhaps(scope, assigned);
                                self.frames.repeated = repeated;
                            }
                            undefined = undefined.or(Some(*span));
                            let number = Self::number_filter(expr);
                            if number {
                                kept_several = None;
                                if tuple {
                                    // One tuple of all those there are.
                                    (several, anything, sequence) = (None, None, None);
                                    otherwise = false;
                                }
                            } else if over_several || test.may_be_positions() {
                                kept_several = Some(*span);
                            }
                            let positions = !number && test.partial;
                            repeats |= positions;
                            self.twice |= positions || test.may_be_positions();
                            let literal =
                                Self::literal_index(Some(stage)).filter(|_| literal_so_far);
                            literal_so_far = literal.is_some();
                            // Of tuples, it is the position among the items of all the arrays
                            // the step gave.
                            let position = match (&kept, literal) {
                                (_, Some(_)) if tuple && (over_items || kept.is_some()) => None,
                                (Some(kept), Some(index)) => kept.item_at(index),
                                (None, Some(index)) => res.item_at(index).filter(|_| {
                                    *one_array.get_or_insert_with(|| {
                                        let over = if i == 0 { ctx } else { &result };
                                        // A variable gives one value for each item: `$` the
                                        // item itself.
                                        let whole = matches!(step.kind, NodeKind::Variable { .. });
                                        !bound && (whole || !over.items().has_arrays())
                                    })
                                }),
                                _ => None,
                            };
                            let item = position.unwrap_or(reads);
                            if number {
                                over_several = !tuple && item.may_hold_several();
                            }
                            kept = Some(item);
                            // A position bound between two filters changes nothing the second reads.
                            let mut rest = stages[ss + 1..].iter();
                            let chained = rest.any(|s| matches!(s, Stage::Filter { .. }));
                            next = Held::after(expr, &test, *constant, true);
                            // Of tuples, a position takes one, whose item is read whole
                            // (`rows#$i[1].($count($))`), as is that of each one a test kept.
                            if tuple {
                                next = Held::Sequence;
                            }
                            held = if chained { next } else { Held::Value };
                        }
                    }
                    // The next step reads what the last filter held, as a filter after it would:
                    // the items of the one value an index took, or the values a test kept.
                    if let Some(kept) = &kept {
                        elements = next.read(kept);
                    }
                    // The next steps run over several items where this one gave arrays, or
                    // its filters may have kept several items or an array.
                    sequence = if otherwise {
                        sequence.or(kept_several)
                    } else {
                        kept_several.or(sequence)
                    };
                    // A step that may be anything may give an array too: the steps after it may
                    // run over several items, which a step that does not read them, the root
                    // `$$`, gives as several values (`$v.$$.id`).
                    let (gives_several, partial) = match &kept {
                        Some(kept) => (
                            kept_several.is_some() || kept.has_arrays() || kept.form != Form::Value,
                            kept.partial,
                        ),
                        None => ((arrays && !whole) || cons, res.partial),
                    };
                    if gives_several {
                        if otherwise || (kept.is_none() && res.by_group) {
                            several = several.or(Some(step.span));
                        } else {
                            several = Some(step.span);
                            if kept_several.is_none() {
                                sequence = sequence.and(several);
                            }
                            otherwise = true;
                        }
                    } else if partial {
                        anything = anything.or(Some(step.span));
                    }
                    // A filter gives the items it keeps, and a sort all of them: arrays among
                    // them stay whole, but for one alone.
                    if let Some(kept) = &mut kept {
                        let several = if tuple { sequence } else { kept_several };
                        kept.whole = several.is_some() && kept.may_be_array();
                    } else if tuple && !whole {
                        // The items of the arrays the step gave, a tuple each.
                        if res.may_be_array() {
                            sequence = sequence.or(Some(step.span));
                        }
                        kept = Some(Ty {
                            whole: sequence.is_some() && elements.may_be_array(),
                            ..elements.clone()
                        });
                    }
                    let res = kept.unwrap_or_else(|| Ty {
                        whole: res.whole || (sorted && sequence.is_some() && res.may_be_array()),
                        ..res
                    });
                    if step.attrs().focus.is_some() {
                        bound = true;
                    } else {
                        cur = elements;
                    }
                    result = res;
                }
                if let Some(group) = &node.attrs().group {
                    // The group reads what a step after the last would. A step that may be
                    // anything, or a context a first step runs over that may be, may be an array.
                    let several = sequence.is_some()
                        || result.may_hold_several()
                        || anything.is_some()
                        || repeats
                        || (!simple && ctx.partial);
                    self.frames.repeated = match frame {
                        Some(_) => Known::default(),
                        None => around,
                    };
                    result = self.object(&group.pairs, &cur, several, &own, scope);
                } else {
                    if !result.partial {
                        undefined = undefined.or(unknown_before);
                    }
                    // One value for each item of a context that may be an array, for all that is
                    // told of it: `$count(a).$string()` in a step over what is not known.
                    result.partial |= by_item && !runs && ctx.partial;
                    result.undefined = undefined;
                    result.sequence = sequence;
                    result.by_group = several.is_some() && !otherwise;
                    if whole {
                        // The array built for one item, or an array of those of several.
                        if sequence.is_some() {
                            let (one, empty) = (result.items(), result.may_be_empty());
                            result = one.union(result.into_item()).into_array(empty);
                            result.undefined = undefined;
                        }
                        result.whole = true;
                    } else if result.kept {
                        // The items `[]` kept in an array are the path's sequence, or the array
                        // that had no sequence to keep (`meta.(sizes[])`).
                        let empty = result.may_be_empty();
                        let mut items = result.items();
                        if empty {
                            items = items.union(Ty::nothing().into_array(true));
                        }
                        items.undefined = undefined;
                        items.sequence = sequence.or(steps.last().map(|s| s.span));
                        result = items;
                    }
                    if starts_empty {
                        // The constructor's own array, which a path that starts at a variable
                        // or a call that gives it takes as one item, empty as it is
                        // (`$sort([note].$).$count($)` is 0).
                        result = result.union(Ty::nothing().into_array(true));
                        result.whole = true;
                    }
                    // `[]` keeps the result an array: the path's own, and that after a sort,
                    // which is the node's. An array constructor's is then an item, as is that of
                    // the one tuple a position took (`id.%.rows[0][]`).
                    if *keep_singleton_array || node.attrs().keep_array {
                        result.whole |= frame.is_some() && result.may_be_array();
                        result = result.keep_array();
                    }
                }
                // A tuple stream (`@$v`, `#$i`) gives what its steps are evaluated against,
                // which is not told here.
                let tuples = steps.iter().any(|s| {
                    s.attrs().focus.is_some()
                        || s.attrs().index.is_some()
                        || s.attrs()
                            .stages
                            .iter()
                            .any(|t| matches!(t, Stage::Index { .. }))
                });
                self.given.clear();
                if node.attrs().tuple && node.attrs().group.is_none() {
                    let own = own.iter().map(|&i| scope.variables[i].clone());
                    self.given.extend(own);
                }
                scope.truncate(mark);
                if let Some(frame) = frame {
                    self.frames.leave(frame, scope);
                }
                self.frames.repeated = around;
                // What follows the path may find what it assigned.
                for name in assigned {
                    scope.push(name, Ty::unknown());
                }
                if tuples {
                    // Those may be the context, and any step's value, or the items of an array
                    // that a step gave (`id#$i.[$uppercase]` is a function).
                    result.function |= ctx.function || function;
                    if result.form == Form::Array {
                        result.form = Form::Either;
                    }
                }
                return result.unknown_if(tuples);
            }
            NodeKind::Name { .. } | NodeKind::Wildcard | NodeKind::Descendant => {
                self.step(node, ctx, false, scope)
            }
            NodeKind::Variable { name, .. } => {
                let ty = match name.as_str() {
                    "" => Ty {
                        wrapped: false,
                        ..ctx.clone()
                    },
                    "$" => self.root.clone(),
                    other => self.lookup(other, scope),
                };
                (self.visit)(Event::Variable {
                    node,
                    name,
                    ty: &ty,
                    scope,
                });
                ty
            }
            NodeKind::Binary { op, lhs, rhs } => {
                let left = self.walk(lhs, ctx, scope);
                let mark = scope.len();
                let right = self.walk(rhs, ctx, scope);
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    perhaps(scope, mark);
                }
                match op {
                    BinaryOp::Eq | BinaryOp::Ne | BinaryOp::In => (self.visit)(Event::Compare {
                        node,
                        op: *op,
                        lhs: &left,
                        rhs,
                        left: lhs,
                        right: &right,
                        scope,
                    }),
                    BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge
                    | BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Mod => (self.visit)(Event::Operands {
                        node,
                        op: *op,
                        lhs: (lhs, &left),
                        rhs: (rhs, &right),
                        scope,
                    }),
                    _ => {}
                }
                // Arithmetic, an order comparison and a range are undefined where a side is;
                // `=`, `!=`, `in`, `and` and `or` are false there, and `&` reads it as "".
                let either = left.undefined.or(right.undefined);
                let unknown = left.partial || right.partial;
                match op {
                    BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Mod => {
                        // Only a division gives a fraction of whole numbers.
                        let whole = left.whole_numbers() && right.whole_numbers();
                        Ty::number(whole && *op != BinaryOp::Div)
                            .or_undefined(either)
                            .unknown_if(unknown)
                    }
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        Ty::literal(JsonType::Boolean)
                            .or_undefined(either)
                            .unknown_if(unknown)
                    }
                    BinaryOp::Concat => Ty::literal(JsonType::String),
                    // The numbers from one side to the other, none where the first is the greater,
                    // or a side undefined.
                    BinaryOp::Range => {
                        let number = |n: &Node| match n.kind {
                            NodeKind::Number { value } if n.attrs().predicate.is_empty() => {
                                Some(value)
                            }
                            _ => None,
                        };
                        let some = match (number(lhs), number(rhs)) {
                            (Some(first), Some(last)) => first <= last,
                            _ => false,
                        };
                        Ty::literal(JsonType::Integer)
                            .into_array(!some)
                            .or_undefined(either.or(unknown.then_some(node.span)))
                    }
                    _ => Ty::literal(JsonType::Boolean),
                }
            }
            NodeKind::Negate { expr } => {
                let ty = self.walk(expr, ctx, scope);
                (self.visit)(Event::Negate {
                    node,
                    operand: expr,
                    ty: &ty,
                    scope,
                });
                Ty::number(ty.whole_numbers())
                    .or_undefined(ty.undefined)
                    .unknown_if(ty.partial)
            }
            NodeKind::Array { items } => {
                let mut ty = United::of(Ty::nothing());
                let mut empty = true;
                for item in items {
                    let item_ty = self.walk(item, ctx, scope);
                    // An item that is not an array constructor is appended: an array it gives
                    // adds its items, as the evaluator's constructor does, and an undefined
                    // value adds nothing. An array constructor's array is one item, as are the
                    // several that a filter of it kept (`[[1, 2][$ > 0]]` is `[[1, 2]]`).
                    ty.add(match item.kind {
                        NodeKind::Array { .. } => {
                            empty &= item_ty.undefined.is_some();
                            let several = item_ty.sequence.is_some();
                            let item = item_ty.into_item();
                            if several {
                                item.union(Ty::literal(JsonType::Array))
                            } else {
                                item
                            }
                        }
                        _ => {
                            empty &= item_ty.may_add_nothing();
                            item_ty.read_items().into_item()
                        }
                    });
                }
                // An array is always there, empty where its items are undefined.
                ty.done().into_array(empty)
            }
            // An object built over an array that is the context inside a path, or in a group,
            // groups its items; one built over a document is given it whole, as one item.
            NodeKind::Object { pairs } => {
                let several = !ctx.document && ctx.may_be_array();
                let mut item = if several { ctx.items() } else { ctx.clone() };
                (item.document, item.wrapped) = (false, false);
                self.object(pairs, &item, several, &[], scope)
            }
            NodeKind::Condition {
                condition,
                then,
                otherwise,
            } => {
                self.walk(condition, ctx, scope);
                let mark = scope.len();
                let t = self.walk(then, ctx, scope);
                perhaps(scope, mark);
                match otherwise {
                    Some(e) => {
                        let t = t.union(self.walk(e, ctx, scope));
                        perhaps(scope, mark);
                        t
                    }
                    // Undefined where the condition is false.
                    None => t.or_undefined(Some(condition.span)),
                }
            }
            NodeKind::Fallback { op, lhs, rhs } => {
                let left = self.walk(lhs, ctx, scope);
                let mark = scope.len();
                let right = self.walk(rhs, ctx, scope);
                perhaps(scope, mark);
                // The fallback is taken where the value is undefined (`??`), or where it may
                // also be false (`?:`): the result is undefined only where the fallback is.
                let undefined = match op {
                    FallbackOp::Default => right.undefined,
                    FallbackOp::Coalesce => left.undefined.and(right.undefined),
                };
                let mut t = left.union(right);
                t.undefined = undefined;
                t
            }
            NodeKind::Block { exprs, .. } => {
                let mark = scope.len();
                let around = self.frames.enter(exprs, scope);
                // `()` is undefined.
                let mut last = Ty::unknown().or_undefined(Some(node.span));
                for e in exprs {
                    last = self.walk(e, ctx, scope);
                }
                self.frames.leave(around, scope);
                scope.truncate(mark);
                // The tuples of its last expression, a path, are the block's, whose filters see
                // their variables.
                if node.attrs().tuple && node.attrs().group.is_none() {
                    let given = std::mem::take(&mut self.given);
                    let own = given.iter().cloned();
                    own.for_each(|(name, ty)| scope.push(name, ty));
                    let ty = self.filtered(node, last, scope);
                    scope.truncate(mark);
                    self.given = given;
                    return ty;
                }
                last
            }
            NodeKind::Bind { lhs, rhs } => {
                let ty = self.walk(rhs, ctx, scope);
                if let NodeKind::Variable { name, .. } = &lhs.kind {
                    (self.visit)(Event::Bind { name });
                    self.frames.assigned(name, node.span.start, scope);
                    scope.push(name.clone(), ty.clone());
                }
                ty
            }
            NodeKind::Function { procedure, args } => {
                self.call(node.span, procedure, args, None, ctx, scope)
            }
            NodeKind::Partial { procedure, args } => {
                self.walk(procedure, ctx, scope);
                let name = match &procedure.kind {
                    NodeKind::Variable { name, .. } => Some(name),
                    _ => None,
                };
                let bound = name.is_some_and(|n| scope.has(n));
                let types: Vec<_> = (args.iter())
                    .map(|a| (a.span, self.walk(a, ctx, scope)))
                    .collect();
                if let Some(name) = name {
                    (self.visit)(Event::Call {
                        node: procedure,
                        name,
                        types: &types,
                        partial: true,
                        bound,
                    });
                }
                Ty::unknown()
            }
            NodeKind::Apply { lhs, rhs } => {
                let value = self.walk(lhs, ctx, scope);
                let attrs = rhs.attrs();
                let bare = attrs.predicate.is_empty() && attrs.group.is_none();
                match &rhs.kind {
                    NodeKind::Function { procedure, args } => {
                        let applied = Some((lhs.span, value));
                        let ty = self.call(rhs.span, procedure, args, applied, ctx, scope);
                        // The call is made without its filters and its group-by, which bind to
                        // it and are never evaluated: `x ~> $sort()[0]` is `x ~> $sort()`. They
                        // are read as they are meant, over what it gives.
                        if !bare {
                            let filters = attrs.predicate.iter().filter_map(|s| match s {
                                Stage::Filter { span, .. } => Some(*span),
                                _ => None,
                            });
                            let clauses = filters.chain(attrs.group.as_ref().map(|g| g.span));
                            if let Some(clauses) = clauses.reduce(|a, b| a.to(b)) {
                                (self.visit)(Event::Unreached { node, clauses });
                            }
                            self.filtered(rhs, ty.clone(), scope);
                        }
                        ty
                    }
                    // `x ~> $f` is the call `$f(x)`, unless `x` is a function too: the two are
                    // composed, and the result is a function.
                    NodeKind::Variable { .. } if bare => {
                        let composed = value.may_be_function();
                        let ty = self.call(rhs.span, rhs, &[], Some((lhs.span, value)), ctx, scope);
                        if composed { Ty::unknown() } else { ty }
                    }
                    // A copy of `x`, changed: undefined where `x` is.
                    NodeKind::Transform(def) if bare => {
                        let composed = value.may_be_function();
                        let input = if composed {
                            Ty::unknown()
                        } else {
                            value.given()
                        };
                        let copy = self.transform(rhs, def, &input, scope);
                        if composed {
                            Ty::unknown()
                        } else {
                            copy.or_undefined(value.undefined)
                        }
                    }
                    _ => {
                        self.walk(rhs, ctx, scope);
                        Ty::unknown()
                    }
                }
            }
            // The call in tail position of a function, evaluated in the function's frame.
            NodeKind::Lambda(def) if def.thunk => self.walk(&def.body, ctx, scope),
            NodeKind::Lambda(def) => {
                self.lambda(def, &[], false, ctx, scope);
                Ty::unknown()
            }
            // What it is applied to is not told here, where nothing applies it.
            NodeKind::Transform(def) => {
                self.transform(node, def, &Ty::unknown(), scope);
                Ty::unknown()
            }
            NodeKind::Sort { .. } => self.step(node, ctx, false, scope),
            NodeKind::String { .. } => Ty::literal(JsonType::String),
            NodeKind::Template { parts } => {
                for part in parts {
                    if let TemplatePart::Expr { expression, .. } = part {
                        self.walk(expression, ctx, scope);
                    }
                }
                Ty::literal(JsonType::String)
            }
            NodeKind::Number { value } => Ty::number(value.fract() == 0.0),
            NodeKind::Bool { .. } => Ty::literal(JsonType::Boolean),
            NodeKind::Null => Ty::literal(JsonType::Null),
            // A function of a string; an argument of `$match` or `$replace` that is known.
            NodeKind::Regex { .. } => Ty {
                function: true,
                ..Ty::nothing()
            },
            // The item bound by the step the operator refers to; unknown where that step is
            // not in scope here (inside a block that ended, or a step the walk cannot type).
            NodeKind::Parent { label, .. } => self.lookup(label, scope),
            NodeKind::Placeholder | NodeKind::Error { .. } => Ty::unknown(),
        };
        self.filtered(node, ty, scope)
    }

    /// Walks the parts of the transform `node`, applied to a value of type `input`, and gives the
    /// type of what it gives: a copy whose fields are not told, as the update may change any.
    /// The parts are evaluated in the frame around the transform.
    fn transform(
        &mut self,
        node: &Node,
        def: &TransformDef,
        input: &Ty<'s>,
        scope: &mut Scope<'s>,
    ) -> Ty<'s> {
        let repeated = self.frames.enter_repeated(node.span, scope);
        let mark = scope.len();
        let around = self.frames.enter_function(scope);
        // The update runs for each value the pattern gives, one that an update before it may have
        // changed where the pattern gives a value twice.
        let twice = std::mem::take(&mut self.twice);
        let mut matches = self.walk(&def.pattern, input, scope).read_items();
        matches.partial |= self.twice || !gives_each_once(&def.pattern);
        self.twice |= twice;
        let update = self.walk(&def.update, &matches, scope);
        if let Some(delete) = &def.delete {
            // It reads the value once updated.
            matches.partial = true;
            self.walk(delete, &matches, scope);
        }
        scope.truncate(mark);
        self.frames.leave_function(around, scope);
        self.frames.repeated = repeated;
        Ty {
            function: input.function || update.function,
            ..Ty::data()
        }
    }

    /// The type of `node`, whose value before its filters and its group-by is typed as `ty`.
    fn filtered(&mut self, node: &Node, mut ty: Ty<'s>, scope: &mut Scope<'s>) -> Ty<'s> {
        // Whether the filters so far were literal indexes, each of which takes one item of
        // one value: the next one takes an item of that item. A step read outside a path may
        // read the items of several arrays.
        let mut one = !Self::is_simple_step(node);
        let mut held = if ty.whole { Held::Either } else { Held::Value };
        // What a group-by reads of the value: its items, or what the last filter held.
        let mut next = Held::Value;
        // Whether a test that is not known may be positions, which take one value twice.
        let mut repeats = false;
        let stages = &node.attrs().predicate;
        // They run for each item, or for none.
        let around = self.frames.repeated;
        if !stages.is_empty() || node.attrs().group.is_some() {
            self.frames.enter_repeated(node.span, scope);
        }
        let mark = scope.len();
        for (ss, stage) in stages.iter().enumerate() {
            if let Stage::Filter {
                expr,
                span,
                constant,
            } = stage
            {
                // The filter runs over the items of the value, one level down, or over what
                // the filter before held.
                let test = self.walk(expr, &held.read(&ty), scope);
                // A filter gives the items it keeps: one for an index or of one value, a
                // sequence otherwise. A literal index into a tuple gives the item at its
                // position. A filter after another reads what that one held ([`Held`]).
                let undefined = ty.undefined.or(Some(*span));
                let literal = Self::literal_index(Some(stage)).filter(|_| one);
                one = literal.is_some();
                ty = match literal.and_then(|index| ty.item_at(index)) {
                    // The filters after a literal index read the item it took.
                    Some(item) => item,
                    None => {
                        let number = Self::number_filter(expr);
                        repeats |= !number && test.partial;
                        self.twice |= !number && (test.partial || test.may_be_positions());
                        let several = ty.may_hold_several() || test.may_be_positions();
                        let sequence = (!number && several).then_some(*span);
                        let mut kept = held.read(&ty);
                        kept.undefined = ty.undefined;
                        kept.sequence = sequence;
                        kept.whole = sequence.is_some() && kept.may_be_array();
                        kept
                    }
                };
                ty.undefined = undefined;
                let chained = matches!(stages.get(ss + 1), Some(Stage::Filter { .. }));
                next = Held::after(expr, &test, *constant, true);
                held = if chained { next } else { Held::Value };
            }
        }
        // A sequence a test kept is the one value it holds, where it holds one: the group reads
        // its items then.
        let next = match next {
            Held::Sequence => Held::Either,
            other => other,
        };
        let elements = next.read(&ty);
        // `[]` keeps what a filter gives an array, of one item too, as in a path: `1[][0]` is
        // `[1]`, and an index that selects an array gives that array (0.35 #9), empty or not.
        // Without a filter, the value is kept as it is unless it is a sequence, which it may not
        // be.
        let several = ty.may_hold_several() || repeats;
        if node.attrs().keep_array && stages.iter().any(|s| matches!(s, Stage::Filter { .. })) {
            ty = ty.keep_array();
        }
        if let Some(group) = &node.attrs().group {
            ty = self.object(&group.pairs, &elements, several, &[], scope);
        }
        self.frames.repeated = around;
        perhaps(scope, mark);
        ty
    }

    /// The type of the object that `pairs` build of the items `item`, whose fields are not told.
    /// A key is evaluated against each item, its value against the items that gave the key
    /// ([`Ty::grouped`]) where there may be `several`: so are the variables that a path binds for
    /// each item, `tuple` in the scope.
    fn object(
        &mut self,
        pairs: &[(Node, Node)],
        item: &Ty<'s>,
        several: bool,
        tuple: &[usize],
        scope: &mut Scope<'s>,
    ) -> Ty<'s> {
        let mut object = Ty::data();
        let mark = scope.len();
        // The keys are evaluated for every item before any value, which is for each group.
        let around = self.frames.repeated;
        let over = |part: fn(&(Node, Node)) -> &Node| {
            let (first, last) = (pairs.first()?, pairs.last()?);
            several.then(|| part(first).span.to(part(last).span))
        };
        if let Some(keys) = over(|(k, _)| k) {
            let of_a_value = |at: usize| {
                let next = pairs.partition_point(|(_, v)| v.span.end <= at);
                pairs.get(next).is_some_and(|(_, v)| v.span.start <= at)
            };
            self.frames.enter_repeated_but(keys, of_a_value, scope);
        }
        for (k, _) in pairs {
            self.walk(k, item, scope);
        }
        self.frames.repeated = around;
        if let Some(values) = over(|(_, v)| v) {
            self.frames.enter_repeated(values, scope);
        }
        for &i in tuple {
            let mut ty = std::mem::take(&mut scope.variables[i].1);
            if several {
                ty = ty.grouped();
            }
            // Of no items, the pairs are evaluated once, where the path binds nothing: the name
            // is then one bound around it.
            if let Some(outer) = scope.find_before(&scope.variables[i].0, i) {
                ty = ty.union(outer.cloned().unwrap_or_else(Ty::unknown));
            }
            scope.variables[i].1 = ty;
        }
        let group = if several {
            item.clone().grouped()
        } else {
            item.clone()
        };
        for (_, v) in pairs {
            object.function |= self.walk(v, &group, scope).function;
        }
        self.frames.repeated = around;
        perhaps(scope, mark);
        object
    }

    /// The result of one path step. Its stages and group-by are handled by the path, whose
    /// `first` step runs over the items of an array `ctx`.
    fn step(&mut self, step: &Node, ctx: &Ty<'s>, first: bool, scope: &mut Scope<'s>) -> Ty<'s> {
        // Whether the items the step runs over may be arrays.
        let in_arrays = |ctx: &Ty<'s>| match first {
            true => ctx.items().may_be_array(),
            false => ctx.may_be_array(),
        };
        match &step.kind {
            NodeKind::Name { name } => {
                (self.visit)(Event::Field {
                    node: step,
                    name,
                    ctx,
                    scope,
                });
                let mut ty = ctx.field(name, step.span);
                // Looked up in an array among the items, it gives a sequence of what those of
                // the array hold, whose arrays are flattened (`meta.[$].sizes`).
                if in_arrays(ctx) {
                    let empty = ty.may_be_empty().then_some(step.span);
                    ty = ty.or_undefined(empty);
                    ty.sequence = Some(step.span);
                }
                ty
            }
            NodeKind::Wildcard if ctx.wrapped => {
                let mut ty = ctx.elements();
                if ctx.may_be_array() {
                    (ty.form, ty.empty) = (Form::Either, true);
                    (ty.undefined, ty.sequence) = (Some(step.span), Some(step.span));
                }
                ty
            }
            NodeKind::Wildcard => {
                let over = first && ctx.may_be_array();
                let item = if over { ctx.items() } else { ctx.clone() };
                let none = (over && ctx.may_be_empty()).then_some(step.span);
                item.wildcard(step.span).or_undefined(none)
            }
            // Descendants are not told apart: any may be missing, and there may be several.
            NodeKind::Descendant => {
                let mut ty = ctx.descendants().or_undefined(Some(step.span));
                ty.sequence = Some(step.span);
                ty
            }
            // One item is not compared, and a term is evaluated where those before it are equal.
            NodeKind::Sort { terms } => {
                for term in terms {
                    let mark = scope.len();
                    self.walk(&term.expr, ctx, scope);
                    perhaps(scope, mark);
                }
                ctx.clone()
            }
            _ => self.walk(step, ctx, scope),
        }
    }

    /// What the filters of `step` (`step.attrs().stages`) and the step after it read of `res`, the
    /// step's result: its items, one level down. A filter that the step applies to its own value
    /// (`$v[...]`, a block's) keeps a sequence that the evaluation gives as its one value where
    /// it holds one: the step after reads the values a test kept, or the items of the one kept
    /// (`$v[$count($) > 1].$`); after a number, the items of the item it took.
    fn read_after(step: &Node, res: &Ty<'s>) -> Ty<'s> {
        let last = step.attrs().predicate.iter().rev().find_map(|s| match s {
            Stage::Filter { expr, .. } => Some(expr),
            _ => None,
        });
        match last {
            Some(expr) if !Self::number_filter(expr) => Held::Either.read(res),
            None => res.read_items(),
            _ => res.items(),
        }
    }

    /// Whether the filter `expr` is a number, `[0]` or `[-1]`, which keeps one item at most of
    /// the value it reads: the filters after it read that item, which holds several where it is
    /// an array (`matrix[0][x > 0]`), and keep it or none where it is not.
    fn number_filter(expr: &Node) -> bool {
        match &expr.kind {
            NodeKind::Number { .. } => true,
            NodeKind::Negate { expr } => matches!(expr.kind, NodeKind::Number { .. }),
            _ => false,
        }
    }

    /// The position a filter takes when it is a literal index from the start, `[1]`: a whole
    /// number that is not negative.
    fn literal_index(stage: Option<&Stage>) -> Option<usize> {
        let Stage::Filter { expr, .. } = stage? else {
            return None;
        };
        match expr.kind {
            NodeKind::Number { value }
                if value >= 0.0
                    && value.fract() == 0.0
                    && value < 1e9
                    && expr.attrs().predicate.is_empty()
                    && expr.attrs().group.is_none() =>
            {
                Some(value as usize)
            }
            _ => None,
        }
    }

    fn is_simple_step(step: &Node) -> bool {
        matches!(
            step.kind,
            NodeKind::Name { .. }
                | NodeKind::Wildcard
                | NodeKind::Descendant
                | NodeKind::Sort { .. }
        )
    }

    /// Walks a lambda whose parameters have the types `hints`, unknown past them, and gives the
    /// type of its body. One that may be called later, and not at once (`now`), may find what is
    /// assigned after it.
    fn lambda(
        &mut self,
        def: &LambdaDef,
        hints: &[Ty<'s>],
        now: bool,
        ctx: &Ty<'s>,
        scope: &mut Scope<'s>,
    ) -> Ty<'s> {
        let mark = scope.len();
        let functions = match now {
            true => scope.functions.len(),
            false => self.frames.enter_function(scope),
        };
        for (i, p) in def.params.iter().enumerate() {
            (self.visit)(Event::Bind { name: p });
            scope.push(p.clone(), hints.get(i).cloned().unwrap_or_else(Ty::unknown));
        }
        let around = self.frames.enter([&def.body], scope);
        let function = self.frames.function;
        if !now {
            self.frames.function = self.frames.frame;
        }
        let ty = self.walk(&def.body, ctx, scope);
        self.frames.function = function;
        self.frames.leave(around, scope);
        self.frames.leave_function(functions, scope);
        scope.truncate(mark);
        ty
    }

    /// Whether `node` names a function whose result is no function and holds none: a declared
    /// one, whose result is JSON, or a built-in that does not give what it was given.
    fn gives_data(&self, node: &Node, scope: &Scope<'s>) -> bool {
        let NodeKind::Variable { name, .. } = &node.kind else {
            return false;
        };
        let hidden = scope.has(name);
        let declared = self.functions.has(name);
        let external = self.externals.has(name);
        let built_in = !external
            && name != "append"
            && !PASSTHROUGH.contains(&name.as_str())
            && !OPAQUE.contains(&name.as_str())
            && built_ins().iter().any(|f| f.name == name);
        !hidden && (declared || built_in)
    }

    /// The type of a call: `span` is the call's, `applied` the value applied with `~>`.
    fn call(
        &mut self,
        span: Span,
        procedure: &Node,
        args: &[Node],
        applied: Option<(Span, Ty<'s>)>,
        ctx: &Ty<'s>,
        scope: &mut Scope<'s>,
    ) -> Ty<'s> {
        self.walk(procedure, ctx, scope);
        let name = match &procedure.kind {
            NodeKind::Variable { name, .. } => Some(name.as_str()),
            _ => None,
        };
        // The function is read before its arguments, which may assign its name.
        let bound = name.is_some_and(|n| scope.has(n));
        let builtin = name.filter(|n| {
            !bound && built_ins().iter().any(|f| f.name == *n) && !self.externals.has(n)
        });
        let mut typed: Vec<(Span, Ty<'s>)> = applied.into_iter().collect();
        // Whether the arguments may give the result a function: one is, or holds one, but for a
        // callback that gives none.
        let mut function = typed.iter().any(|(_, t)| t.function);
        for arg in args {
            let first = typed.first().map_or_else(Ty::unknown, |(_, t)| t.clone());
            match &arg.kind {
                NodeKind::Lambda(def) if typed.len() == 1 => {
                    // Type the parameters of callbacks from the array they iterate over, one
                    // level: the items of an array of arrays are arrays. These functions call it
                    // at once, where another may keep it, `$append([], function(){…})`.
                    let elements = first.read_items();
                    let hints = match builtin {
                        Some("map" | "filter" | "single") => {
                            Some(vec![elements, Ty::literal(JsonType::Integer), first])
                        }
                        Some("sort") => Some(vec![elements.clone(), elements]),
                        Some("reduce") => Some(vec![Ty::unknown(), elements]),
                        Some("each" | "sift") => Some(Vec::new()),
                        _ => None,
                    };
                    let now = hints.is_some();
                    let hints = hints.unwrap_or_default();
                    function |= self.lambda(def, &hints, now, ctx, scope).function;
                    typed.push((arg.span, Ty::unknown()));
                }
                // A transform is given each item.
                NodeKind::Transform(def)
                    if typed.len() == 1
                        && matches!(builtin, Some("map" | "filter" | "single"))
                        && arg.attrs().predicate.is_empty()
                        && arg.attrs().group.is_none() =>
                {
                    function |= (self.transform(arg, def, &first.read_items(), scope)).function;
                    typed.push((arg.span, Ty::unknown()));
                }
                _ => {
                    let ty = self.walk(arg, ctx, scope);
                    let callback = !typed.is_empty()
                        && (matches!(arg.kind, NodeKind::Regex { .. })
                            || self.gives_data(arg, scope));
                    function |= ty.function && !callback;
                    typed.push((arg.span, ty));
                }
            }
        }
        if let Some(name) = name {
            (self.visit)(Event::Call {
                node: procedure,
                name,
                types: &typed,
                partial: false,
                bound,
            });
        }
        let declared = name.filter(|_| !bound).and_then(|n| self.functions.find(n));
        if let Some(Some(ty)) = declared {
            return ty.clone();
        }
        let types: Vec<Ty<'s>> = typed.into_iter().map(|(_, t)| t).collect();
        let Some(name) = builtin else {
            return Ty::unknown();
        };
        // An argument left out is the context, where the signature allows it, which is there:
        // `name.$replace('a', note)` is `$replace(name, 'a', note)`, whose first two arguments
        // are `name` and `'a'`.
        let context = usize::from(takes_context(name, types.len()));
        let args =
            |n: usize| (types.iter().take(n.saturating_sub(context))).find_map(|t| t.undefined);
        // An argument not fully known may be undefined too, as may a context not fully known.
        let unknown = |n: usize| {
            (types.iter().take(n.saturating_sub(context))).any(|t| t.partial)
                || (context == 1 && n > 0 && ctx.partial)
        };
        let gives = gives_undefined(name).unwrap_or(GivesUndefined::Maybe);
        let unknown = match gives {
            GivesUndefined::For(n) => unknown(n),
            _ => false,
        };
        let undefined = match gives {
            GivesUndefined::Never => None,
            GivesUndefined::For(n) => args(n),
            // Undefined for an empty array.
            GivesUndefined::Maybe if matches!(name, "max" | "min" | "average") => {
                let empty = (types.first()).is_none_or(|t| t.partial || t.may_be_empty());
                args(1).or(empty.then_some(span))
            }
            GivesUndefined::Maybe => args(1).or(Some(span)),
        };
        let first = || types.first().cloned().unwrap_or_else(Ty::unknown);
        let mut ty = match name {
            // An array of the items, even of one value: `$sort(5)` is `[5]`.
            "sort" | "reverse" | "shuffle" => {
                // One of a single item is the argument itself.
                let first = first();
                let empty = first.partial || first.may_be_empty();
                let mut ty = first.read_items().into_item().into_array(empty);
                ty.kept = first.kept;
                ty.whole = first.whole;
                ty
            }
            // The items kept, a sequence of them, as a filter gives it.
            "filter" => {
                let mut kept = first().read_items();
                kept.sequence = Some(span);
                kept.whole = kept.may_be_array();
                kept
            }
            "single" => first().read_items(),
            // Of a sequence that `[]` keeps an array, the values are a sequence that nothing
            // keeps: one alone is that value.
            "distinct" => {
                let mut ty = first();
                if ty.kept {
                    let empty = ty.may_be_empty();
                    ty = ty.items();
                    if empty {
                        ty = ty.union(Ty::nothing().into_array(true));
                    }
                    ty.sequence = Some(span);
                }
                ty
            }
            "append" => {
                // An array, undefined only where both arguments are; one argument alone, as it
                // is, where the other is undefined.
                let mut it = types.into_iter();
                let a = it.next().unwrap_or_default();
                let b = it.next().unwrap_or_default();
                let undefined = a.undefined.filter(|_| b.undefined.is_some());
                // Where one argument may be undefined, the other is the result as it is: an
                // array where it always is one (`$append(arr, opt)`).
                let alone = |t: &Ty<'s>, other: &Ty<'s>| {
                    (other.undefined.is_some() || other.partial) && !t.always_array()
                };
                let either = alone(&a, &b) || alone(&b, &a);
                // Each argument adds its items, one level: an array of arrays adds its arrays.
                let empty = a.may_add_nothing() && b.may_add_nothing();
                let items = |t: &Ty<'s>| t.read_items().into_item();
                let mut ty = items(&a).union(items(&b)).into_array(empty);
                if either {
                    ty.form = Form::Either;
                }
                ty.kept = a.kept || b.kept;
                ty.whole = either && (a.whole || b.whole);
                ty.undefined = undefined;
                return ty;
            }
            "split" => Ty::literal(JsonType::String).into_array(true),
            // A sequence of the keys: one alone is a string.
            "keys" => {
                let mut ty = Ty::literal(JsonType::String);
                ty.sequence = Some(span);
                ty
            }
            // One object, which has some of its fields.
            "sift" => Ty {
                sifted: true,
                ..first().read_items()
            },
            _ if PASSTHROUGH.contains(&name) => first(),
            _ if OPAQUE.contains(&name) => Ty {
                function: function || name == "eval",
                ..Ty::data()
            },
            // The type its signature gives.
            _ => match result_symbol(name) {
                Some('n') => {
                    let first = if context == 1 {
                        Some(ctx)
                    } else {
                        types.first()
                    };
                    Ty::number(gives_whole(name, first, types.len()))
                }
                Some('s') => Ty::literal(JsonType::String),
                Some('b') => Ty::literal(JsonType::Boolean),
                _ => Ty::data(),
            },
        };
        ty.undefined = undefined;
        ty.unknown_if(unknown)
    }
}

/// The type of the result of a call to a declared function whose signature is `signature`: the
/// type its result symbol names, where it is `n`, `s`, `b`, `l` or a choice of them (`(sn)`),
/// unknown otherwise and without a signature, though no function: the result is JSON. Never undefined: `jlens-core` does not check a host
/// function's result against its signature, which is the application's promise; a function that
/// may give nothing is declared without a result type.
pub(crate) fn declared_result(signature: Option<&str>) -> Ty<'static> {
    let result = signature
        .and_then(|s| s.strip_suffix('>'))
        .and_then(|s| s.rsplit_once(':'))
        .map(|(_, r)| r);
    let symbols = result.map(|r| {
        r.strip_prefix('(')
            .and_then(|r| r.strip_suffix(')'))
            .unwrap_or(r)
    });
    let Some(symbols) = symbols.filter(|s| !s.is_empty()) else {
        return Ty::data();
    };
    let mut ty: Option<Ty<'static>> = None;
    for c in symbols.chars() {
        let one = match c {
            'n' => JsonType::Number,
            's' => JsonType::String,
            'b' => JsonType::Boolean,
            'l' => JsonType::Null,
            _ => return Ty::data(),
        };
        let one = Ty::literal(one);
        ty = Some(match ty {
            Some(t) => t.union(one),
            None => one,
        });
    }
    ty.unwrap_or_else(Ty::data)
}

/// The symbol of the result type in the signature of the built-in function `name`, `<s-:n>` for
/// `$length`, when it is one letter.
fn result_symbol(name: &str) -> Option<char> {
    let f = built_ins().iter().find(|f| f.name == name)?;
    let result = f.signature.strip_suffix('>')?.rsplit_once(':')?.1;
    let mut chars = result.chars();
    let c = chars.next()?;
    chars.next().is_none().then_some(c)
}

/// Whether the number that a call of the built-in function `name` gives surely has no fraction:
/// `first` is what its first parameter takes, and `args` the number of arguments.
fn gives_whole(name: &str, first: Option<&Ty<'_>>, args: usize) -> bool {
    let whole = || first.is_some_and(Ty::whole_numbers);
    match name {
        "count" | "length" | "floor" | "ceil" | "millis" | "toMillis" | "parseInteger" => true,
        "abs" | "sum" | "max" | "min" => whole(),
        // To the whole number, without a precision.
        "round" => args < 2 || whole(),
        // The number a text writes may have one.
        "number" => {
            let text = |s: &Sh<'_>| s.types.contains(&JsonType::String);
            whole() && !first.is_some_and(|t| t.elements().shapes.iter().any(text))
        }
        _ => false,
    }
}

/// Whether `shape`, an array, may be empty: it has no `minItems` of at least 1.
fn empty_array(shape: &Sh<'_>) -> bool {
    shape.shape.min_items.is_none_or(|n| n == 0)
}

/// Whether a call of the built-in function `name` with `args` arguments passes the context
/// value as the first, as jsonata-js does where the signature's first parameter is marked `-`
/// and the arguments given are too few for the parameters after it that are not optional:
/// `name.$replace('a', note)` and `$string()`, not `$replace(name, 'a', note)`.
fn takes_context(name: &str, args: usize) -> bool {
    let Some(f) = built_ins().iter().find(|f| f.name == name) else {
        return false;
    };
    let Ok(signature) = jlens_core::signature::Signature::parse(&f.signature) else {
        return false;
    };
    let mut params = signature.params.iter();
    params.next().is_some_and(|p| p.context) && args <= params.map(|p| p.repeat().min()).sum()
}

/// When a built-in function gives undefined, as jsonata-js does, short of an error.
#[derive(Debug, Clone, Copy, PartialEq)]
enum GivesUndefined {
    /// Never.
    Never,
    /// Where one of its first `n` arguments is undefined.
    For(usize),
    /// Where its first argument is undefined, and for some values of its arguments too (a key
    /// that is not there, a filter that keeps nothing, an empty array...).
    Maybe,
}

/// When the built-in function `name` gives undefined; `None` for a name this table does not
/// know, which a test keeps from being a built-in. `append` is undefined where both its
/// arguments are, which the walker handles.
fn gives_undefined(name: &str) -> Option<GivesUndefined> {
    use GivesUndefined::*;
    Some(match name {
        "exists" | "count" | "random" | "millis" | "now" | "zip" | "append" => Never,
        "string" | "substring" | "substringBefore" | "substringAfter" | "lowercase"
        | "uppercase" | "length" | "trim" | "pad" | "join" | "formatNumber" | "formatBase"
        | "formatInteger" | "parseInteger" | "number" | "floor" | "ceil" | "round" | "abs"
        | "sqrt" | "power" | "boolean" | "not" | "type" | "clone" | "base64encode"
        | "base64decode" | "encodeUrlComponent" | "encodeUrl" | "decodeUrlComponent"
        | "decodeUrl" | "fromMillis" | "sum" | "sort" | "reverse" | "shuffle" | "distinct"
        | "single" | "merge" => For(1),
        "contains" | "split" | "replace" => For(2),
        "lookup" | "filter" | "sift" | "average" | "max" | "min" | "match" | "map" | "reduce"
        | "keys" | "spread" | "each" | "eval" | "assert" | "error" | "toMillis" => Maybe,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Schema;
    use serde_json::json;

    /// An order: `id` always there, `note` optional, `customer` an object with a required
    /// `name` and an optional `email`, `items` an array of objects with a required `price` and
    /// optional `tags`, `status` a string or null, `meta.sizes` an array.
    fn schema() -> Schema {
        Schema::from_json_schema(&json!({
            "type": "object",
            "required": ["id", "customer", "items", "status", "meta"],
            "properties": {
                "id": {"type": "integer"},
                "note": {"type": "string"},
                "customer": {
                    "type": "object",
                    "required": ["name"],
                    "properties": {
                        "name": {"type": "string"},
                        "email": {"type": "string"},
                        "address": {
                            "type": "object",
                            "required": ["city"],
                            "properties": {"city": {"type": "string"}}
                        }
                    }
                },
                "items": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "required": ["price"],
                        "properties": {
                            "price": {"type": "number"},
                            "tags": {"type": "array", "items": {"type": "string"}}
                        }
                    }
                },
                "codes": {"type": "array", "items": {"type": "string"}},
                "status": {"type": ["string", "null"]},
                "meta": {
                    "type": "object",
                    "required": ["sizes"],
                    "properties": {"sizes": {"type": "array", "items": {"type": "number"}}}
                }
            }
        }))
        .unwrap()
    }

    /// The text of the operand that may make `expr` undefined, `None` when it is always there.
    fn cause(expr: &str) -> Option<String> {
        let schema = schema();
        let ast = jlens_core::parse_recover(expr);
        assert!(ast.diagnostics.is_empty(), "{expr}: {:?}", ast.diagnostics);
        let root = Ty::of(&schema.root, &schema.definitions);
        let mut visit = |_: Event<'_, '_>| {};
        let bound = ("bound".to_string(), Ty::literal(JsonType::Number));
        let (externals, functions) = (Scope::from_iter([bound]), Scope::default());
        let mut walker = Walker::new(root.clone(), &externals, &functions, &mut visit);
        let ty = walker.run(&ast.root, &root, &mut Scope::default());
        ty.undefined.map(|s| expr[s.start..s.end].to_string())
    }

    /// Documents that follow [`schema`]: every optional field there, none of them, and arrays
    /// empty or with several items.
    fn documents() -> [serde_json::Value; 3] {
        [
            json!({
                "id": 1, "note": "n", "status": "s", "codes": ["c"], "meta": {"sizes": [1]},
                "customer": {"name": "Ann", "email": "a@b", "address": {"city": "X"}},
                "items": [{"price": 2, "tags": ["t"]}]
            }),
            json!({
                "id": 1, "status": null, "meta": {"sizes": []},
                "customer": {"name": "Bo"}, "items": []
            }),
            json!({
                "id": 2, "status": null, "codes": [], "meta": {"sizes": []},
                "customer": {"name": "Cy", "address": {"city": "Y"}},
                "items": [{"price": 1, "tags": []}, {"price": 3, "tags": []}]
            }),
        ]
    }

    /// Whether `expr` is defined on each of the [`documents`], as the engine evaluates it.
    fn defined(expr: &str) -> Vec<bool> {
        let compiled = jlens_core::Expression::compile(expr).unwrap();
        let bindings = jlens_core::Bindings::new().var("bound", 1);
        documents()
            .iter()
            .map(|doc| compiled.evaluate(Some(doc), &bindings).unwrap().is_some())
            .collect()
    }

    #[test]
    fn values_always_there() {
        for expr in [
            "id",
            "customer.name",
            "$.customer.name",
            "$$.id",
            // An array field with no step after it is the array, empty or not.
            "items",
            "meta.sizes",
            // Every item of a path has its required fields, as a predicate's context does.
            "$count(items[price > 10])",
            "items[$exists(tags)] ~> $count()",
            "1",
            "'a'",
            "null",
            "true",
            "id + 1",
            "-id",
            "id > 1",
            "customer.name & note",
            "note = 'a'",
            "note in ['a']",
            "note and true",
            "id > 1 ? 'big' : note ?: 'none'",
            "note ?? 'none'",
            "[note]",
            "[note, items.tags]",
            "{'a': note}",
            "($x := id; $x + 1)",
            "$exists(note)",
            "$count(items.tags)",
            "$sort(meta.sizes)",
            "customer.*",
            "$append(note, id)",
            "$uppercase(customer.name)",
            "$substring(customer.name, $length(note))",
            "$string(id)",
            "customer.name ~> $uppercase()",
            "$replace(customer.name, 'a', note)",
            "$bound + 1",
            "$now()",
            // The parent of an item is always there, with its required fields.
            "customer.%.id",
            "customer.name.%.name",
            "customer.name.%.%.id",
            "$count(items[%.id = 1])",
        ] {
            assert_eq!(cause(expr), None, "{expr}");
            assert!(
                !defined(expr).contains(&false),
                "{expr} is undefined on a document"
            );
        }
    }

    #[test]
    fn values_that_may_be_undefined() {
        for (expr, by) in [
            // An optional field, and what is under it.
            ("note", "note"),
            ("customer.email", "email"),
            ("customer.address", "address"),
            ("customer.address.city", "address"),
            ("$.customer.email", "email"),
            // A value that is not always an object has no fields.
            ("status.code", "code"),
            // A step over an array that may be empty gives nothing.
            ("items.price", "items"),
            ("meta.sizes.x", "sizes"),
            // The arrays of several items are flattened into a sequence, empty when they are.
            ("items.tags", "items"),
            ("items[0].tags", "items[0]"),
            ("codes", "codes"),
            // A filter may keep nothing.
            ("customer[name = 'a']", "[name = 'a']"),
            ("$.customer[0].name", "[0]"),
            ("customer.name[0]", "[0]"),
            ("[1, 2][0]", "[0]"),
            ("status.*", "*"),
            ("$sum(items.price)", "items"),
            ("**.name", "**"),
            // Operators that give undefined for an undefined operand.
            ("note > 'a'", "note"),
            ("id + $length(customer.email)", "email"),
            ("-$length(note)", "note"),
            ("customer.name ? 1", "customer.name"),
            ("id > 1 ? 'big' : note", "note"),
            ("note ?: customer.email", "email"),
            ("note ?? customer.email", "email"),
            ("($x := note; $x)", "note"),
            ("()", "()"),
            ("customer.(email)", "email"),
            // A step of no known type may give nothing, and a step after it that does not read
            // its context is then not evaluated.
            ("$unbound.$$", "$unbound"),
            ("$unbound.$$.id", "$unbound"),
            ("$unbound.($$.id)", "$unbound"),
            // The parent is the item, and what is under it may be missing.
            ("customer.%.note", "note"),
            ("customer.address.%.name", "address"),
            ("items.%.id", "items"),
            ("customer.($length(email) + 1)", "email"),
            // Functions.
            ("$uppercase(note)", "note"),
            ("note ~> $uppercase()", "note"),
            ("$contains(customer.name, note)", "note"),
            ("$append(note, customer.email)", "note"),
            ("$sort(codes)", "codes"),
            ("$lookup(customer, 'name')", "$lookup(customer, 'name')"),
            (
                "$filter(items, function($i) { $i.price > 1 })",
                "$filter(items, function($i) { $i.price > 1 })",
            ),
            ("$max(items.price)", "items"),
            ("$keys(customer)", "$keys(customer)"),
            ("customer ~> $keys()", "$keys()"),
        ] {
            assert_eq!(cause(expr).as_deref(), Some(by), "{expr}");
            // The typing does not read the values of a filter or a condition, nor which key a
            // function is given: these may be undefined for all it knows.
            let conservative = [
                "$.customer[0].name",
                "customer.name[0]",
                "[1, 2][0]",
                "**.name",
                "customer.name ? 1",
                "$lookup(customer, 'name')",
                "$keys(customer)",
                "customer ~> $keys()",
            ];
            assert!(
                conservative.contains(&expr) || defined(expr).contains(&false),
                "{expr} is defined on every document"
            );
        }
    }

    #[test]
    fn every_built_in_function_is_classified() {
        for f in jlens_core::function_catalog() {
            assert!(gives_undefined(f.name).is_some(), "${}", f.name);
        }
    }

    /// How many names the scope holds where `$here` is read, at most, and how many can be read
    /// there.
    fn scope_at_here(text: &str) -> (usize, usize) {
        let ast = jlens_core::parse(text).unwrap();
        let mut held = (0, 0);
        let mut visit = |event: Event<'_, '_>| {
            if let Event::Variable { name, scope, .. } = event
                && name == "here"
            {
                let names: HashSet<_> = scope.names().into_iter().map(|(n, _)| n).collect();
                assert!(names.iter().all(|name| scope.has(name)));
                held = held.max((scope.len(), names.len()));
            }
        };
        let (context, none) = (Ty::unknown(), Scope::default());
        let mut walker = Walker::new(Ty::unknown(), &none, &none, &mut visit);
        walker.run(&ast.root, &context, &mut Scope::default());
        held
    }

    /// The parts that see what they assign themselves, or what comes after them, put the names
    /// in the scope once, however deep they nest: not once for each level (0.40 #60).
    #[test]
    fn nested_parts_share_the_names_they_see() {
        let names: Vec<_> = (0..200).map(|i| format!("$v{i} := 1")).collect();
        let names = names.join(", ");
        for (open, close, seen) in [
            ("a[", "]", true),
            ("a#$i[", "]", true),
            ("a{'k': ", "}", true),
            ("(a)[", "]", true),
            ("|a|{'k': ", "}|", true),
            // Those of the innermost block are not assigned yet.
            ("a.(b; ", ")", false),
            ("$map(a, function($v){(", ")})", false),
            ("|a|{'k': (b; ", ")}|", false),
        ] {
            let inside = format!("[$here, {names}]");
            let text = format!("{}{inside}{}", open.repeat(100), close.repeat(100));
            let (held, read) = scope_at_here(&text);
            assert!(
                held < 1000 && (read >= 200) == seen,
                "{open}: {held}, {read}"
            );
            // Assigned after them all.
            let text = format!(
                "({}$here{}; [{names}])",
                open.repeat(100),
                close.repeat(100)
            );
            let (held, _) = scope_at_here(&text);
            assert!(held < 1000, "{open}, then the names: {held}");
        }
    }
}
