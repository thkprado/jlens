//! The fields an expression reads ([ADR 0016]).
//!
//! [`Expression::reads`](crate::Expression::reads) analyses an expression without evaluating
//! it and returns its [`Reads`]: what it may read of its input and of each binding, as a tree
//! of field names ([`Read`]). An application can fetch only those fields, or tell which
//! expressions depend on a field.
//!
//! The answer is an upper bound. Evaluated on its input and bindings cut by its `Reads`
//! ([`Read::cut`]), an expression gives the same result, or fails with the same error code, as
//! on the whole ones. Where the analysis cannot follow a value it keeps the value whole: under
//! `*` and `**`, in the values of a constructed object, in the arguments of `$string`, `$keys`
//! and most other functions, and in the result.
//!
//! ```
//! use jlens_core::Expression;
//! use serde_json::json;
//!
//! let expr = Expression::compile(
//!     r#"$sum(items[type = "book"].(price * quantity)) * (1 - $discount)"#,
//! )
//! .unwrap();
//! let reads = expr.reads();
//! assert_eq!(
//!     serde_json::to_value(&reads).unwrap(),
//!     json!({
//!         "input": {"items": {"type": true, "price": true, "quantity": true}},
//!         "bindings": {"discount": true}
//!     })
//! );
//!
//! let input = json!({
//!     "items": [{"type": "book", "price": 10, "quantity": 2, "title": "Dune"}],
//!     "customer": {"name": "Ada"}
//! });
//! let cut = reads.input().unwrap().cut(&input);
//! assert_eq!(cut, json!({"items": [{"type": "book", "price": 10, "quantity": 2}]}));
//! ```
//!
//! Three rules of the analysis concern the application rather than the expression:
//!
//! - A call to a function that is not a built-in reads its context whole, since a host
//!   function can read it ([`HostCall::input`](crate::HostCall::input)). `$tax(price)` at the
//!   top of an expression reads the whole input; `price.$tax()` reads `price`. A host function
//!   marked [`without_input`](crate::HostFunction::without_input) cannot read it, and
//!   [`Expression::reads_with`](crate::Expression::reads_with), given the bindings, counts a
//!   call to it as reading its arguments only.
//! - A binding or host function named after a built-in shadows it during the evaluation, but
//!   the analysis takes the name as the built-in's. Such an application cannot cut its input
//!   by the analysis.
//! - A variable the expression binds may be read before it is bound, and is then the
//!   application's, if it has one of that name. A path binds a label (`@$o`, `#$i`) once it
//!   reaches the step that has it: with no orders, `orders.items@$o{$o.id: $count($)}` ends
//!   before, and its group then runs once, for no item, with the `$o` around the path.
//!   [`Reads::bindings`] lists `o`, and [`Reads::locals`] says that the expression binds it: an
//!   application with no variable of that name can ignore it.
//!
//! [ADR 0016]: https://github.com/thkprado/jlens/blob/main/docs/src/adr/0016-fields-read.md

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value as JsonValue;

use crate::ast::{
    Ast, FallbackOp, LambdaDef, Node, NodeId, NodeKind, Span, Stage, TemplatePart, TransformDef,
};
use crate::functions::{self, Native};
use crate::signature::{Repeat, Signature};
use crate::{Bindings, Document, FromObject};

/// The most field names a [`Read`] nests. The analysis reads a value whole at this depth, and
/// deserializing a deeper `Read` fails.
pub const MAX_DEPTH: usize = 100;

/// The most places an analysed value has before the analysis reads them all whole, so that
/// expressions such as `[a, b].[a, b].[a, b]…` stay linear.
const MAX_PLACES: usize = 256;

/// The most times a body evaluated for each item is analysed while it changes the variables
/// around it, before the analysis gives up (0.40 #25).
const MAX_ROUNDS: usize = 8;

/// What is needed of a value, whatever its type.
///
/// Its JSON form writes `Whole` as `true` and `Fields` as an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// The value as it is.
    Whole,
    /// Of an object, only these fields, each cut by its own `Read`; of an array, its items,
    /// each needing the same `Fields`, at any depth; of a scalar, the scalar. An empty map
    /// needs the value but none of its fields, as `$count`, `$exists` and `$type` do.
    Fields(BTreeMap<String, Read>),
}

impl Read {
    fn needed() -> Read {
        Read::Fields(BTreeMap::new())
    }

    /// Whether the value is needed whole.
    pub fn is_whole(&self) -> bool {
        matches!(self, Read::Whole)
    }

    /// The fields read, unless the value is needed whole.
    pub fn fields(&self) -> Option<&BTreeMap<String, Read>> {
        match self {
            Read::Whole => None,
            Read::Fields(fields) => Some(fields),
        }
    }

    /// What either `Read` needs: `Whole` absorbs everything, and two `Fields` merge their maps,
    /// uniting the `Read`s of a field present in both.
    pub fn union(&self, other: &Read) -> Read {
        let mut read = self.clone();
        read.unite(other);
        read
    }

    fn unite(&mut self, other: &Read) {
        if crate::stack::exhausted() {
            // On WebAssembly, whose stack does not grow: more than either needs.
            *self = Read::Whole;
        }
        crate::stack::grow(|| match (&mut *self, other) {
            (Read::Whole, _) => {}
            (_, Read::Whole) => *self = Read::Whole,
            (Read::Fields(mine), Read::Fields(theirs)) => {
                for (name, read) in theirs {
                    match mine.get_mut(name) {
                        Some(own) => own.unite(read),
                        None => {
                            mine.insert(name.clone(), read.clone());
                        }
                    }
                }
            }
        })
    }

    /// The value cut by this `Read`: `Whole` keeps the value; `Fields` keeps an object's listed
    /// fields, each cut by its own `Read`, cuts each item of an array by the same `Fields`, and
    /// keeps a scalar. Fields keep their order.
    pub fn cut(&self, value: &JsonValue) -> JsonValue {
        crate::stack::grow(|| match (self, value) {
            (Read::Fields(fields), JsonValue::Object(object)) => JsonValue::Object(
                object
                    .iter()
                    .filter_map(|(name, v)| fields.get(name).map(|r| (name.clone(), r.cut(v))))
                    .collect(),
            ),
            (Read::Fields(_), JsonValue::Array(items)) => {
                JsonValue::Array(items.iter().map(|item| self.cut(item)).collect())
            }
            // As deep as the value given.
            (_, value) => crate::json::clone_json(value),
        })
    }
}

impl Serialize for Read {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::stack::serialized()?;
        match self {
            Read::Whole => serializer.serialize_bool(true),
            Read::Fields(fields) => crate::stack::grow(|| fields.serialize(serializer)),
        }
    }
}

impl<'de> Deserialize<'de> for Read {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        ReadSeed(0).deserialize(deserializer)
    }
}

/// Deserializes a [`Read`] nested `.0` field names deep.
struct ReadSeed(usize);

impl<'de> DeserializeSeed<'de> for ReadSeed {
    type Value = Read;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Read, D::Error> {
        crate::stack::grow(|| deserializer.deserialize_any(self))
    }
}

impl<'de> Visitor<'de> for ReadSeed {
    type Value = Read;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("true, or an object of the fields read")
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Read, E> {
        if v {
            Ok(Read::Whole)
        } else {
            Err(E::invalid_value(de::Unexpected::Bool(false), &self))
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Read, A::Error> {
        if self.0 > MAX_DEPTH {
            return Err(de::Error::custom(format_args!(
                "a read nests more than {MAX_DEPTH} field names"
            )));
        }
        if crate::stack::exhausted() {
            return Err(de::Error::custom(
                "the stack is too small for a read nested so deeply",
            ));
        }
        let mut fields = BTreeMap::new();
        while let Some(name) = map.next_key::<String>()? {
            let read = map.next_value_seed(ReadSeed(self.0 + 1))?;
            fields.insert(name, read);
        }
        Ok(Read::Fields(fields))
    }
}

/// The names, put in the set one by one: `collect` and `retain`, which sort a list and take
/// entries out of the tree, made the WebAssembly package 5 KiB larger, compressed.
fn set_of<'a>(names: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for name in names {
        set.insert(name.clone());
    }
    set
}

/// What an expression may read of its input and of each binding, given by
/// [`Expression::reads`](crate::Expression::reads).
///
/// Its JSON form is `{"input": Read, "bindings": {name: Read}, "locals": [name], "everyBinding":
/// true}`, without `input` when the expression does not read it, without `locals` when it is
/// empty and without `everyBinding` when it is false.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reads {
    #[serde(skip_serializing_if = "Option::is_none")]
    input: Option<Read>,
    bindings: BTreeMap<String, Read>,
    /// Each is a name of `bindings`.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    locals: BTreeSet<String>,
    #[serde(skip_serializing_if = "is_false")]
    every_binding: bool,
}

// From an object alone, whoever reads it: a derived `Deserialize` would take an array for the
// fields in their order.
impl<'de> Deserialize<'de> for Reads {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Given {
            #[serde(default)]
            input: Option<Read>,
            #[serde(default)]
            bindings: BTreeMap<String, Read>,
            #[serde(default)]
            locals: Vec<String>,
            #[serde(default)]
            every_binding: bool,
        }
        let FromObject(given) = FromObject::<Given>::deserialize(deserializer)?;
        // An application may have left out the bindings it does not have.
        let known = |name: &String| given.bindings.contains_key(name);
        Ok(Reads {
            locals: set_of(given.locals.iter().filter(|name| known(name))),
            input: given.input,
            bindings: given.bindings,
            every_binding: given.every_binding,
        })
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Reads {
    /// What the expression reads of its input; `None` when it does not read it.
    pub fn input(&self) -> Option<&Read> {
        self.input.as_ref()
    }

    /// What the expression reads of the binding `name` (without the `$`); `None` when it does
    /// not read it, unless [`every_binding`](Reads::every_binding) is set.
    pub fn binding(&self, name: &str) -> Option<&Read> {
        self.bindings.get(name)
    }

    /// The bindings the expression reads, by name, those it may bind itself among them
    /// ([`locals`](Reads::locals)).
    pub fn bindings(&self) -> &BTreeMap<String, Read> {
        &self.bindings
    }

    /// The names of [`bindings`](Reads::bindings) that the expression binds itself wherever it
    /// reads them, though maybe not every time: a label of a path that may end before it, a
    /// variable assigned in a branch, or after a function that reads it. What is read under
    /// one is the expression's own or, where it was not bound, the application's variable of
    /// that name: nothing, for an application that has none.
    ///
    /// The other names are of the application alone. One that refuses an expression for a name
    /// it does not know looks at those:
    ///
    /// ```
    /// use jlens_core::Expression;
    ///
    /// let unknown = |source: &str| -> Vec<String> {
    ///     let reads = Expression::compile(source).unwrap().reads();
    ///     let names = reads.bindings().keys();
    ///     names.filter(|name| !reads.locals().contains(*name)).cloned().collect()
    /// };
    /// assert!(unknown("orders.items@$o{$o.id: $sum($o.price)}").is_empty());
    /// assert!(unknown("(vip ? $rate := 0.9 : $rate := 1; price * $rate)").is_empty());
    /// assert_eq!(unknown("(orders.items@$o.sku; $o.id)"), ["o"]);
    /// ```
    ///
    /// One that keeps a variable of its own from an expression looks at `bindings` alone: a
    /// local's name may still read it.
    pub fn locals(&self) -> &BTreeSet<String> {
        &self.locals
    }

    /// Whether the expression may read any binding whole, as `$eval` can: the application
    /// must then keep all its bindings.
    pub fn every_binding(&self) -> bool {
        self.every_binding
    }

    /// What either `Reads` reads: the input and each binding unite their `Read`s, and the
    /// *every binding* flags are or-ed; where it is set, every binding is read whole, as `$eval`
    /// may read it. A name is [local](Reads::locals) where it is to each that reads it. An input
    /// cut by the union of several expressions' `Reads` gives each of them its result.
    pub fn union(&self, other: &Reads) -> Reads {
        let mut reads = self.clone();
        let local = |reads: &Reads, name: &String| {
            reads.locals.contains(name) || !reads.bindings.contains_key(name)
        };
        let names = self.locals.iter().chain(&other.locals);
        reads.locals = set_of(names.filter(|name| local(self, name) && local(other, name)));
        if let Some(theirs) = &other.input {
            match &mut reads.input {
                Some(mine) => mine.unite(theirs),
                none => *none = Some(theirs.clone()),
            }
        }
        for (name, read) in &other.bindings {
            match reads.bindings.get_mut(name) {
                Some(own) => own.unite(read),
                None => {
                    reads.bindings.insert(name.clone(), read.clone());
                }
            }
        }
        reads.every_binding |= other.every_binding;
        // `$eval` may read any binding whole, one the other expression reads in part too, as
        // an expression's own `Reads` gives it.
        if reads.every_binding {
            for read in reads.bindings.values_mut() {
                *read = Read::Whole;
            }
        }
        reads
    }
}

/// Where in its source an expression reads each field, and where it uses a value whole, given
/// by [`Expression::sites_with`](crate::Expression::sites_with): what an application needs to
/// rewrite the names of the fields an expression reads, as the language service of
/// `jlens-schema` does when fields are renamed.
///
/// It follows the same analysis as [`Reads`]: a step is listed with every place it may read,
/// and a value the analysis cannot follow, a field of which may still be read, is listed where
/// it is used whole. When the analysis gives up on part of the expression (`$eval`, a parent
/// it cannot find, a value with too many places or too deep), `complete` is false and some
/// fields may be read where nothing here says so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sites {
    /// Each name that reads a field: a step of a path, or the string given to `$lookup`.
    pub fields: Vec<FieldSite>,
    /// Each place where a value is used whole: given to a function, an operand, iterated by
    /// `*` or `**`... The result of the expression is not listed.
    pub wholes: Vec<WholeSite>,
    /// The bindings among those read ([`ReadPath::binding`]) that the expression binds itself
    /// wherever it reads them, as [`Reads::locals`] tells them.
    pub locals: BTreeSet<String>,
    /// Whether the analysis followed every value.
    pub complete: bool,
}

/// A name that reads a field (see [`Sites`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSite {
    /// The bytes of the name in the source: the name of a step, between its backquotes if it
    /// has them, or the whole string literal given to `$lookup`.
    pub span: Span,
    /// The name of the field.
    pub name: String,
    /// The fields of the input and of bindings it may read, each with the path to it, its own
    /// name last.
    pub reads: Vec<ReadPath>,
    /// It may also read a field of an object the expression builds (`{"a": 1}.a`), or of one
    /// the analysis does not follow: the result of a function that may give an object (a
    /// group-by, `$sift`, a function of the expression's), a value `*` or `**` gives, a
    /// function's parameter.
    pub built: bool,
    /// The name is a string given to `$lookup`, not a step.
    pub string: bool,
}

/// A value used whole (see [`Sites`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WholeSite {
    /// The bytes of the operand that uses it.
    pub span: Span,
    /// The value.
    pub path: ReadPath,
}

/// A value an expression reads: the input or a binding, then field names.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReadPath {
    /// The binding whose value it is, without the `$`; `None` for the input.
    pub binding: Option<String>,
    /// The field names from there.
    pub fields: Vec<String>,
}

/// What an evaluation against a [`Document`] needs of the variables of its bindings (ADR 0016,
/// amendment of 0.27): the analysis of an expression without any bindings, which is an upper
/// bound for all of them, kept with the expression.
#[derive(Debug)]
pub(crate) struct Variables {
    /// The `Read` of each binding, or `None` when the analysis gave up on some of them.
    reads: Option<BTreeMap<String, Read>>,
    /// The built-ins the expression names, sorted, and `clone`, which a transform calls by
    /// name. The analysis takes each as the built-in, which a binding of that name hides.
    builtins: Vec<&'static str>,
}

impl Variables {
    /// The `Read` of each variable, or `None` when they must all be converted whole: the
    /// analysis gave up, or `bindings` or `documents` hide a built-in the expression names.
    pub(crate) fn reads(
        &self,
        bindings: &Bindings,
        documents: &[(&str, &Document)],
    ) -> Option<&BTreeMap<String, Read>> {
        match self.hides(bindings, documents) {
            true => None,
            false => self.reads.as_ref(),
        }
    }

    /// Whether `bindings` or `documents` hide a built-in the expression names.
    pub(crate) fn hides(&self, bindings: &Bindings, documents: &[(&str, &Document)]) -> bool {
        let hides = |name: &str| self.builtins.binary_search(&name).is_ok();
        bindings.iter().any(|(name, _)| hides(name))
            || documents.iter().any(|&(name, _)| hides(name))
            || self
                .builtins
                .iter()
                .any(|name| bindings.get_function(name).is_some())
    }
}

// ---------------------------------------------------------------------------------------------
// The analysis: an abstract evaluation of the processed tree (ADR 0016, decision 3).

/// Where a value comes from: the input or a binding, followed by field names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Place {
    root: Root,
    path: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Root {
    Input,
    Binding(String),
    /// An object the expression builds, or one the analysis does not follow (the result of a
    /// function, a value `*` gives, a parameter), kept only for [`Sites`]: a step over it may
    /// read a field of another object than those of its other places.
    Built,
}

impl Place {
    /// The name of the binding whose value this is, which may be a host function.
    fn binding(&self) -> Option<&str> {
        match &self.root {
            Root::Binding(name) if self.path.is_empty() => Some(name),
            _ => None,
        }
    }
}

/// The places of an analysed value; none for literals and computed values.
type Places = Vec<Place>;

struct Scope {
    parent: Option<usize>,
    vars: HashMap<String, Var>,
    /// Whether what is being analysed here may run in the parent instead
    /// ([`Analysis::in_either`]).
    either: bool,
    /// Whether a transform made here assigns variables, which are then of this scope: any of
    /// those the expression binds, as the analysis does not follow them.
    transformed: bool,
}

/// Where the predicates and the group of a path or block run when it gives no tuples: once, for
/// no item, in the frame around it.
#[derive(Clone, Copy)]
struct Around {
    scope: usize,
    /// The clock before the tuples' variables were bound: one bound from then on may not be.
    start: usize,
}

struct Var {
    /// The union of the places of every value assigned to the variable.
    places: Places,
    /// When the variable was first assigned, or surely assigned once it is `sure`, on the clock
    /// of [`Analysis::seq`].
    seq: usize,
    /// Whether an assignment surely runs. A variable assigned only in a branch may still name
    /// what an outer scope or a binding holds.
    sure: bool,
}

/// A function body analysed once all the code around its definition has been, so that it
/// sees every value its variables can take.
enum Body<'n> {
    Lambda(&'n LambdaDef),
    Transform(&'n TransformDef),
}

impl Body<'_> {
    /// The body's address, which tells it from the others.
    fn key(&self) -> usize {
        match self {
            Body::Lambda(def) => std::ptr::from_ref(*def) as usize,
            Body::Transform(def) => std::ptr::from_ref(*def) as usize,
        }
    }
}

struct Deferred<'n> {
    body: Body<'n>,
    /// The context of the definition.
    context: Places,
    scope: usize,
    /// The frontier of the body, in [`Analysis::frontiers`].
    frontier: usize,
}

/// A scope whose variables may not be bound where the analysis is: those bound from `seq` on, on
/// the clock of [`Analysis::seq`]. A read of one also reaches past the scope.
struct Frontier {
    scope: usize,
    seq: usize,
    /// The frontier around, of the same scope or of one around it, in [`Analysis::frontiers`].
    around: Option<usize>,
}

/// An argument of a call: a node, or the value on the left of `~>`.
enum Arg<'n> {
    Node(&'n Node),
    Value(Places),
}

struct Analysis<'n> {
    /// The host functions marked as not reading their context, with their signatures.
    marked: HashMap<&'n str, Option<&'n Signature>>,
    input: Option<Read>,
    bindings: BTreeMap<String, Read>,
    /// The bindings the expression names, read whole if the analysis gives up.
    named: BTreeSet<String>,
    /// Those of `locals`, but for the names of built-ins, read where nothing the expression binds
    /// has them: only the application can give them.
    unknown: Vec<&'n str>,
    /// The variables some part of the expression binds.
    locals: BTreeSet<&'n str>,
    scopes: Vec<Scope>,
    /// The function bodies to analyse, in order, each taken out when analysed.
    queue: VecDeque<Deferred<'n>>,
    /// The bodies in `queue`, by address, with their index there counted from the first ever
    /// queued: a body queued again, as a repeated run analyses its definition again, joins
    /// the one waiting.
    pending: HashMap<usize, usize>,
    /// How many bodies have been taken out of `queue`.
    taken: usize,
    /// The innermost frontier here, in `frontiers`: of a scope that held the definition of the
    /// function body being analysed, as a function can be called before a variable assigned
    /// after its definition is, and then reads the one of an outer scope; or of the tuples of a
    /// path that may give none ([`Analysis::in_either`]).
    frontier: Option<usize>,
    /// Every frontier so far. A definition keeps its own by its index, so that many of them
    /// under a deep nest copy none.
    frontiers: Vec<Frontier>,
    seq: usize,
    /// The lowest scope with a variable an assignment changed, since a repeated body's run
    /// began: `usize::MAX` for none.
    changed: usize,
    /// Whether the expression assigns a variable anywhere, and whether each node analysed
    /// repeatedly does in the frame around it, by address.
    assigns: bool,
    binds: HashMap<usize, bool>,
    /// How many nodes the analysis has met, and how many it may meet before a repeated body
    /// is no longer analysed again but makes it give up.
    visits: usize,
    budget: usize,
    /// The analysis gave up: everything named is read whole.
    everything: bool,
    every_binding: bool,
    /// The contexts of calls to functions that are neither built-ins nor bindings.
    calls: Vec<(Span, Places)>,
    /// A binding was used as a value, so a host function may be called through a variable or
    /// a computed value, and read the context of the call.
    escaped: bool,
    /// A function that takes its context when an argument is missing (a lambda with `-` in its
    /// signature, or such a built-in) may be called through a variable.
    context_functions: bool,
    /// The call about to be analysed is the thunk of a tail call: the trampoline applies its
    /// function with the context of the lambda's call, which a function reading its context
    /// reads (0.38 #30).
    tail: bool,
    /// The scope where the node about to be analysed, whose tuples the path or block that holds
    /// it takes, binds the variables they carry; `None` where nothing takes them (0.39 #38).
    tuples: Option<usize>,
    /// The scopes from here on were made by the body of [`Analysis::repeated`] being analysed.
    /// It surely binds no variable of those before, which a second run would then take for bound
    /// where the first item's did not find it (0.40 #51).
    floor: usize,
    /// See [`Variables::builtins`]. A field counts too: `name()` looks up a variable `name`.
    builtins: BTreeSet<&'static str>,
    /// How many nodes around the one being analysed, within its scope, may leave it out: all
    /// but blocks and assignments, which run what they hold.
    conditional: usize,
    /// What [`Sites`] gathers; `None` for the reads alone.
    sites: Option<Recorder>,
    /// The node analysed last, where a value used whole is used.
    site: Span,
}

/// The sites of [`Sites`] as the analysis meets them.
#[derive(Default)]
struct Recorder {
    /// Each name that reads a field, by its node: the node's `pos` (the end of the name), its
    /// span, its name, the places it reads, and whether it is a string given to `$lookup`.
    fields: HashMap<NodeId, (usize, Span, String, Vec<Place>, bool)>,
    wholes: Vec<(Span, Place)>,
    seen: HashSet<(Span, Place)>,
    /// A value whole is used where no site stands for it: the result.
    off: bool,
    lost: bool,
}

/// Analyses a processed tree, given the bindings it will be evaluated with.
pub(crate) fn analyse<'n>(ast: &'n Ast, bindings: &'n Bindings) -> Reads {
    run(ast, bindings, None).finish()
}

/// The sites of a processed tree, given the bindings it will be evaluated with.
pub(crate) fn sites(ast: &Ast, bindings: &Bindings) -> Sites {
    let mut analysis = run(ast, bindings, Some(Recorder::default()));
    analysis.finish_calls();
    let everything = analysis.everything;
    let locals = analysis.locals_read();
    let Some(recorder) = analysis.sites.take() else {
        return Sites::default();
    };
    let path = |place: Place| {
        let binding = match place.root {
            Root::Input => None,
            Root::Binding(name) => Some(name),
            Root::Built => return None,
        };
        Some(ReadPath {
            binding,
            fields: place.path,
        })
    };
    let source = ast.source.as_str();
    let mut complete = !everything && !recorder.lost;
    let mut fields = Vec::with_capacity(recorder.fields.len());
    for (pos, span, name, places, string) in recorder.fields.into_values() {
        let span = if string {
            span
        } else {
            // The name ends at `pos`, between backquotes when it is not a plain one, or written
            // as a string (`a."b"`), which may hold escapes. A plain name may end in a
            // backquote too (`` a.b` ``).
            let backquoted = pos.checked_sub(name.len() + 2).filter(|&start| {
                source.get(start..pos).is_some_and(|text| {
                    text.len() >= 2
                        && text.starts_with('`')
                        && text.ends_with('`')
                        && text[1..text.len() - 1] == *name
                })
            });
            let plain = pos
                .checked_sub(name.len())
                .filter(|&start| source.get(start..pos) == Some(name.as_str()));
            let string_step = || {
                let text = source.get(span.start..pos)?;
                let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
                (text.len() >= 2 && text.ends_with(quote)).then_some(span.start)
            };
            // A string first: its name, empty or ending in an escaped quote (`a.""`,
            // `a."\""`), may match the text before `pos`.
            let start = match string_step().or(backquoted).or(plain) {
                Some(start) => start,
                None => {
                    // A step the parser made, with no name of its own in the source.
                    complete = false;
                    continue;
                }
            };
            Span::new(start, pos)
        };
        let count = places.len();
        let mut reads: Vec<ReadPath> = places.into_iter().filter_map(path).collect();
        reads.sort();
        fields.push(FieldSite {
            span,
            name,
            built: reads.len() < count,
            reads,
            string,
        });
    }
    let fields = crate::sorted(fields, |s| (s.span.start as u64, s.span.end as u64));
    let wholes = recorder
        .wholes
        .into_iter()
        .filter_map(|(span, place)| {
            Some(WholeSite {
                span,
                path: path(place)?,
            })
        })
        .collect();
    Sites {
        fields,
        wholes,
        locals,
        complete,
    }
}

/// The built-in functions a processed tree names as variables, sorted and each once (see
/// [`Expression::builtins`](crate::Expression::builtins)). Unlike [`Variables::builtins`], a
/// step's name does not count, as `sum()` never calls `$sum`, nor does the `$clone` a transform
/// copies with, which the expression does not name.
pub(crate) fn builtins(ast: &Ast) -> Vec<&'static str> {
    let mut names = BTreeSet::new();
    ast.root.walk(&mut |node| {
        if let NodeKind::Variable { name, .. } = &node.kind
            && let Some(native) = functions::native(name)
        {
            names.insert(native.name);
        }
    });
    names.into_iter().collect()
}

/// Analyses a processed tree for an evaluation against a [`Document`].
pub(crate) fn variables(ast: &Ast) -> Variables {
    let bindings = Bindings::new();
    let mut analysis = run(ast, &bindings, None);
    let builtins = std::mem::take(&mut analysis.builtins);
    let gave_up = analysis.everything || analysis.every_binding;
    let reads = analysis.finish();
    Variables {
        reads: (!gave_up).then_some(reads.bindings),
        builtins: builtins.into_iter().collect(),
    }
}

fn run<'n>(ast: &'n Ast, bindings: &'n Bindings, sites: Option<Recorder>) -> Analysis<'n> {
    let mut analysis = Analysis {
        marked: bindings
            .functions()
            .filter(|(_, function)| !function.reads_input())
            .map(|(name, function)| (name, function.signature()))
            .collect(),
        input: None,
        bindings: BTreeMap::new(),
        named: BTreeSet::new(),
        unknown: Vec::new(),
        locals: BTreeSet::new(),
        scopes: vec![Scope {
            parent: None,
            vars: HashMap::new(),
            either: false,
            transformed: false,
        }],
        queue: VecDeque::new(),
        pending: HashMap::new(),
        taken: 0,
        frontier: None,
        frontiers: Vec::new(),
        seq: 0,
        changed: usize::MAX,
        assigns: false,
        binds: HashMap::new(),
        visits: 0,
        budget: 0,
        everything: false,
        every_binding: false,
        calls: Vec::new(),
        escaped: false,
        context_functions: false,
        tail: false,
        tuples: None,
        floor: 0,
        builtins: BTreeSet::new(),
        conditional: 0,
        sites,
        site: ast.root.span,
    };
    analysis.survey(&ast.root);
    let input = vec![Place {
        root: Root::Input,
        path: Vec::new(),
    }];
    let result = analysis.eval(&ast.root, &input, 0);
    if let Some(recorder) = &mut analysis.sites {
        recorder.off = true;
    }
    analysis.use_whole(&result);
    if let Some(recorder) = &mut analysis.sites {
        recorder.off = false;
    }
    while let Some(deferred) = analysis.queue.pop_front() {
        let index = analysis.taken;
        analysis.taken += 1;
        let key = deferred.body.key();
        if analysis.pending.get(&key) == Some(&index) {
            analysis.pending.remove(&key);
        }
        analysis.body(deferred);
    }
    analysis
}

impl<'n> Analysis<'n> {
    /// Notes the variables the expression binds and the built-ins it names, and gives up on
    /// `$eval`, which can read any variable of the environment where it is called (decision 7).
    fn survey(&mut self, root: &'n Node) {
        let mut nodes = 0usize;
        root.walk(&mut |node| {
            nodes += 1;
            match &node.kind {
                NodeKind::Variable { name, .. } if name == "eval" => {
                    self.everything = true;
                    self.every_binding = true;
                }
                NodeKind::Bind { lhs, .. } => {
                    self.assigns = true;
                    if let NodeKind::Variable { name, .. } = &lhs.kind {
                        self.locals.insert(name.as_str());
                    }
                }
                NodeKind::Lambda(def) => self.locals.extend(def.params.iter().map(String::as_str)),
                NodeKind::Transform(_) => {
                    self.builtins.insert("clone");
                }
                _ => {}
            }
            if let NodeKind::Variable { name, .. } | NodeKind::Name { name } = &node.kind
                && let Some(native) = functions::native(name)
            {
                self.builtins.insert(native.name);
            }
            let attrs = node.attrs();
            for name in [&attrs.focus, &attrs.index, &attrs.ancestor_label]
                .into_iter()
                .flatten()
            {
                self.locals.insert(name.as_str());
            }
            for stage in &attrs.stages {
                if let Stage::Index { var, .. } = stage {
                    self.locals.insert(var.as_str());
                }
            }
        });
        // Each node is analysed about once, without repeated bodies; they may make it 16 times.
        self.budget = nodes.saturating_mul(16).saturating_add(1024);
    }

    fn body(&mut self, deferred: Deferred<'n>) {
        self.frontier = Some(deferred.frontier);
        let scope = self.new_scope(deferred.scope);
        match deferred.body {
            Body::Lambda(def) => {
                if def.signature.as_ref().is_some_and(takes_context) {
                    self.context_functions = true;
                    // A higher-order built-in calls it with the context of its definition,
                    // which its context parameter may take.
                    self.site = def.body.span;
                    self.use_whole(&deferred.context);
                }
                let seq = self.next_seq();
                // An argument is used whole where the function is called; here it is an object
                // the analysis does not follow.
                for param in &def.params {
                    let places = self.built();
                    self.bind(scope, param, places, seq);
                }
                self.used(&def.body, &deferred.context, scope);
            }
            Body::Transform(def) => {
                self.used(&def.pattern, &[], scope);
                self.used(&def.update, &[], scope);
                if let Some(delete) = &def.delete {
                    self.used(delete, &[], scope);
                }
            }
        }
    }

    fn finish(mut self) -> Reads {
        self.finish_calls();
        if self.everything {
            self.input = Some(Read::Whole);
            for name in &self.named {
                self.bindings.insert(name.clone(), Read::Whole);
            }
        }
        Reads {
            locals: self.locals_read(),
            input: self.input,
            bindings: self.bindings,
            every_binding: self.every_binding,
        }
    }

    /// The bindings read that some part of the expression binds wherever they are read.
    fn locals_read(&self) -> BTreeSet<String> {
        let mut unknown = BTreeSet::new();
        for name in &self.unknown {
            unknown.insert(*name);
        }
        let local = |name: &str| self.locals.contains(name) && !unknown.contains(name);
        set_of(self.bindings.keys().filter(|name| local(name)))
    }

    /// A host function may be called where the analysis does not see it: every call to a
    /// function that is not a built-in reads its context whole.
    fn finish_calls(&mut self) {
        if self.escaped || self.context_functions {
            for (span, context) in std::mem::take(&mut self.calls) {
                self.site = span;
                self.use_whole(&context);
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Reads, scopes and places

    fn next_seq(&mut self) -> usize {
        self.seq += 1;
        self.seq
    }

    /// The frame around a node about to be analysed, whose value may have no tuples.
    fn around(&self, scope: usize) -> Around {
        Around {
            scope,
            start: self.seq + 1,
        }
    }

    /// Records that a place is needed, or needed whole.
    fn mark(&mut self, place: &Place, whole: bool) {
        let mut read = match &place.root {
            Root::Built => return,
            Root::Input => self.input.get_or_insert_with(Read::needed),
            Root::Binding(name) => self
                .bindings
                .entry(name.clone())
                .or_insert_with(Read::needed),
        };
        for name in &place.path {
            match read {
                Read::Whole => return,
                Read::Fields(fields) => {
                    read = fields.entry(name.clone()).or_insert_with(Read::needed);
                }
            }
        }
        if whole {
            *read = Read::Whole;
        }
    }

    fn need(&mut self, places: &[Place]) {
        for place in places {
            self.mark(place, false);
        }
    }

    /// Uses a value: its places are read whole.
    fn use_whole(&mut self, places: &[Place]) {
        for place in places {
            if let Some(name) = place.binding() {
                match self.marked.get(name) {
                    // A marked host function reads the context of a call only through its
                    // signature, as a lambda does.
                    Some(signature) => {
                        self.context_functions |= signature.is_some_and(takes_context)
                    }
                    None => self.escaped = true,
                }
            }
            self.mark(place, true);
        }
        if let Some(recorder) = &mut self.sites
            && !recorder.off
        {
            for place in places {
                let key = (self.site, place.clone());
                if !recorder.seen.contains(&key) {
                    recorder.wholes.push(key.clone());
                    recorder.seen.insert(key);
                }
            }
        }
    }

    /// Adds `from` to `into`; past [`MAX_PLACES`], uses them all. It stops looking for
    /// duplicates there, so that a long `from` costs in proportion to its length.
    fn join(&mut self, into: &mut Places, from: Places) {
        let mut from = from.into_iter();
        for place in from.by_ref() {
            if !into.contains(&place) {
                into.push(place);
                if into.len() > MAX_PLACES {
                    break;
                }
            }
        }
        if into.len() > MAX_PLACES {
            if let Some(recorder) = &mut self.sites {
                recorder.lost = true;
            }
            let mut all = std::mem::take(into);
            all.extend(from);
            self.use_whole(&all);
        }
    }

    /// The places of a field of a value, each needed.
    fn field(&mut self, context: &[Place], name: &str) -> Places {
        let mut out = Vec::with_capacity(context.len());
        for place in context {
            if place.path.len() >= MAX_DEPTH {
                if let Some(recorder) = &mut self.sites {
                    recorder.lost = true;
                }
                self.mark(place, true);
                continue;
            }
            let mut place = place.clone();
            place.path.push(name.to_owned());
            self.mark(&place, false);
            out.push(place);
        }
        out
    }

    /// The places of an object the expression builds: one for [`Sites`], none for the reads.
    fn built(&self) -> Places {
        match self.sites {
            Some(_) => vec![Place {
                root: Root::Built,
                path: Vec::new(),
            }],
            None => Vec::new(),
        }
    }

    /// Records a name that reads the fields at `places`.
    fn record_field(
        &mut self,
        node: &Node,
        pos: usize,
        name: &str,
        places: &[Place],
        string: bool,
    ) {
        if let Some(recorder) = &mut self.sites {
            let site = recorder
                .fields
                .entry(node.id)
                .or_insert_with(|| (pos, node.span, name.to_owned(), Vec::new(), string));
            for place in places {
                if !site.3.contains(place) {
                    site.3.push(place.clone());
                }
            }
        }
    }

    fn new_scope(&mut self, parent: usize) -> usize {
        self.scopes.push(Scope {
            parent: Some(parent),
            vars: HashMap::new(),
            either: false,
            transformed: false,
        });
        self.scopes.len() - 1
    }

    /// Analyses what runs in `scope`, for each tuple a path gives or, where it gives none, once
    /// in the frame `around` it (0.40 #74). What the tuples carry may then be bound or not, so a
    /// read of it also reaches what is outside, from a function defined there too; and what is
    /// assigned may be assigned in either frame, so it is in both.
    fn in_either<T>(
        &mut self,
        scope: usize,
        around: Option<Around>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let Some(around) = around else {
            return run(self);
        };
        debug_assert!(scope == around.scope || self.scopes[scope].parent == Some(around.scope));
        let inside = self.frontier_of(scope, around.start);
        let outside = self.frontier.replace(inside);
        let either = self.scopes[scope].either;
        self.scopes[scope].either |= scope != around.scope;
        let value = run(self);
        self.scopes[scope].either = either;
        self.frontier = outside;
        value
    }

    /// A frontier of `scope`, where the analysis is, inside the one here.
    fn frontier_of(&mut self, scope: usize, seq: usize) -> usize {
        self.frontiers.push(Frontier {
            scope,
            seq,
            around: self.frontier,
        });
        self.frontiers.len() - 1
    }

    fn bind(&mut self, scope: usize, name: &str, places: Places, seq: usize) {
        self.assign(scope, name, places, seq, true);
    }

    fn assign(&mut self, scope: usize, name: &str, places: Places, seq: usize, sure: bool) {
        debug_assert!(
            !sure || scope >= self.floor,
            "a repeated body binds `{name}`"
        );
        let var = self.scopes[scope].vars.remove(name);
        let (var, changed) = match var {
            Some(mut var) => {
                let before = (var.places.len(), var.sure);
                // Sure from this assignment on, when the ones before may not have run.
                if sure && !var.sure {
                    var.seq = seq;
                    var.sure = true;
                }
                self.join(&mut var.places, places);
                let changed = (var.places.len(), var.sure) != before;
                (var, changed)
            }
            None => {
                let mut var = Var {
                    places: Vec::new(),
                    seq,
                    sure,
                };
                self.join(&mut var.places, places);
                (var, true)
            }
        };
        if changed {
            self.changed = self.changed.min(scope);
        }
        self.scopes[scope].vars.insert(name.to_owned(), var);
    }

    /// The places a variable of the expression may hold, and whether it was found in a scope,
    /// and whether it is surely bound there. A function body analysed after its definition
    /// also reaches past a variable assigned after the definition, which a call may precede.
    /// Past [`MAX_PLACES`] it keeps duplicates, which [`Analysis::join`] then uses whole.
    fn lookup(&self, name: &str, scope: usize) -> (Places, bool, bool) {
        let mut out: Places = Vec::new();
        let mut found = false;
        let mut threshold: Option<usize> = None;
        let mut frontier = self.frontier;
        let mut current = Some(scope);
        while let Some(id) = current {
            // The scopes of the frontiers are among these, and a scope's number is higher than
            // its parent's: both are followed outwards together.
            while let Some(at) = frontier.map(|at| &self.frontiers[at])
                && at.scope >= id
            {
                debug_assert_eq!(at.scope, id, "a frontier of a scope not around this one");
                threshold = Some(threshold.map_or(at.seq, |t| t.min(at.seq)));
                frontier = at.around;
            }
            if let Some(var) = self.scopes[id].vars.get(name) {
                found = true;
                for place in &var.places {
                    if out.len() > MAX_PLACES || !out.contains(place) {
                        out.push(place.clone());
                    }
                }
                if var.sure && threshold.is_none_or(|t| var.seq < t) {
                    return (out, true, true);
                }
            }
            found |= self.scopes[id].transformed && self.locals.contains(name);
            current = self.scopes[id].parent;
        }
        (out, found, false)
    }

    /// The built-in a call names, unless a variable of the expression hides it here, or may.
    fn builtin(&self, procedure: &Node, scope: usize) -> Option<&'static Native> {
        match &procedure.kind {
            NodeKind::Variable { name, .. } if is_plain(procedure) => {
                let native = functions::native(name)?;
                let hidden = self.locals.contains(name.as_str()) && self.lookup(name, scope).1;
                (!hidden).then_some(native)
            }
            _ => None,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Nodes

    fn eval(&mut self, node: &'n Node, context: &[Place], scope: usize) -> Places {
        let around = self.conditional;
        self.conditional = match &node.kind {
            NodeKind::Block { frame: true, .. } => 0,
            NodeKind::Block { .. } | NodeKind::Bind { .. } => around,
            _ => around + 1,
        };
        self.site = node.span;
        self.visits += 1;
        let value = match crate::stack::exhausted() {
            true => {
                self.give_up();
                Places::new()
            }
            false => crate::stack::grow(|| {
                let level = crate::stack::Level::new();
                level.hold();
                self.node(node, context, scope)
            }),
        };
        self.conditional = around;
        self.site = node.span;
        value
    }

    /// Gives up where the stack is short, on WebAssembly, whose stack cannot grow: what the analysis
    /// does not see may read any binding (0.41 #13).
    #[cold]
    fn give_up(&mut self) {
        self.everything = true;
        self.every_binding = true;
    }

    /// Analyses a node whose value is used.
    fn used(&mut self, node: &'n Node, context: &[Place], scope: usize) {
        let value = self.eval(node, context, scope);
        self.use_whole(&value);
    }

    /// Analyses a body evaluated for each item of a value, which `binds` says assigns a
    /// variable in the frame around it: an item's run reads what the run of an item before
    /// assigned, after the read in the source. It is analysed again while a run changes a
    /// variable of a scope around it, until none changes; past [`MAX_ROUNDS`] runs, or past
    /// the analysis's budget, the analysis gives up (0.40 #25).
    fn repeated<T>(&mut self, binds: bool, mut run: impl FnMut(&mut Self) -> T) -> T {
        if !binds {
            return run(self);
        }
        let floor = self.scopes.len();
        let around_floor = std::mem::replace(&mut self.floor, floor);
        let around = self.changed;
        let unknown = self.unknown.len();
        let mut lowest = usize::MAX;
        let mut rounds = 0;
        let value = loop {
            self.changed = usize::MAX;
            // What the first item's run does not find, a later one may.
            self.unknown.truncate(unknown);
            let value = run(self);
            lowest = lowest.min(self.changed);
            rounds += 1;
            if self.changed >= floor {
                break value;
            }
            if rounds == MAX_ROUNDS || self.visits > self.budget {
                self.everything = true;
                break value;
            }
        };
        self.changed = around.min(lowest);
        self.floor = around_floor;
        value
    }

    /// Whether evaluating a node assigns a variable in the frame it is evaluated in: not in a
    /// lambda's body or in a block with a frame of its own, whose predicates and group still
    /// run there. Kept by the node's address, so that nested bodies cost their size once.
    fn binds(&mut self, node: &Node) -> bool {
        if !self.assigns {
            return false;
        }
        let key = std::ptr::from_ref(node) as usize;
        if let Some(&binds) = self.binds.get(&key) {
            return binds;
        }
        if crate::stack::exhausted() {
            self.give_up();
            return true;
        }
        let binds = crate::stack::grow(|| {
            let mut binds = matches!(node.kind, NodeKind::Bind { .. });
            let mut visit = |child: &Node| binds |= self.binds(child);
            match node.kind {
                NodeKind::Lambda(_) | NodeKind::Block { frame: true, .. } => {
                    node.for_each_attr_child(&mut visit)
                }
                _ => node.for_each_child(&mut visit),
            }
            binds
        });
        self.binds.insert(key, binds);
        binds
    }

    fn node(&mut self, node: &'n Node, context: &[Place], scope: usize) -> Places {
        // A node that gives tuples, a path that binds `@`, `#` or `%` labels or a block around
        // one, binds their variables in the path or block that holds it. Held by neither, or
        // grouped, as what it gives then has no tuples, it binds them in a scope of its own,
        // which its predicates and its group see (0.39 #38). Any other node gives none, whatever
        // labels it has (`$@$x[…]`).
        let grouped = node.attrs().group.is_some();
        let given = self.tuples.take();
        let holds = matches!(node.kind, NodeKind::Path { .. } | NodeKind::Block { .. });
        let tuples = match given {
            _ if !holds || !node.attrs().tuple => None,
            Some(tuples) if !grouped => Some(tuples),
            _ => Some(self.new_scope(scope)),
        };
        let around = self.around(scope);
        // Tuples nothing takes are the value (`function() { (a@$x.b)[%.k] }`): what they carry
        // may be read as their fields, or bound by a path the value reaches (0.40 #51).
        if given.is_none() && gives_tuple_stream(node) {
            self.everything = true;
        }
        let mut value = match &node.kind {
            NodeKind::Path { steps, .. } => self.path(node, steps, context, scope, tuples),
            NodeKind::Binary { lhs, rhs, .. } => {
                self.used(lhs, context, scope);
                self.used(rhs, context, scope);
                Vec::new()
            }
            NodeKind::Negate { expr } => {
                self.used(expr, context, scope);
                Vec::new()
            }
            // Each value is cast to a string, which reads all of it.
            NodeKind::Template { parts } => {
                for part in parts {
                    if let TemplatePart::Expr { expression, .. } = part {
                        self.used(expression, context, scope);
                    }
                }
                Vec::new()
            }
            NodeKind::Array { items } => {
                let mut value = Vec::new();
                for item in items {
                    let places = self.eval(item, context, scope);
                    // The items of an array are copied, which the limits count though nothing
                    // reads the array it makes: `([$x]; 1)` (0.41 #11).
                    self.need(&places);
                    self.join(&mut value, places);
                }
                value
            }
            NodeKind::Object { pairs } => {
                self.group(pairs, context, scope, None);
                self.built()
            }
            NodeKind::Name { name } => {
                let places = self.field(context, name);
                self.record_field(node, node.pos, name, &places, false);
                places
            }
            NodeKind::Wildcard | NodeKind::Descendant => {
                self.use_whole(context);
                self.built()
            }
            NodeKind::Parent { label, .. } => {
                let (places, found, _) = self.lookup(label, scope);
                if !found {
                    self.everything = true;
                }
                let mut value = Vec::new();
                self.join(&mut value, places);
                value
            }
            NodeKind::Condition {
                condition,
                then,
                otherwise,
            } => {
                self.used(condition, context, scope);
                let mut value = self.eval(then, context, scope);
                if let Some(otherwise) = otherwise {
                    let places = self.eval(otherwise, context, scope);
                    self.join(&mut value, places);
                }
                value
            }
            NodeKind::Fallback { op, lhs, rhs } => {
                let mut value = self.eval(lhs, context, scope);
                match op {
                    FallbackOp::Default => self.use_whole(&value),
                    FallbackOp::Coalesce => self.need(&value),
                }
                let places = self.eval(rhs, context, scope);
                self.join(&mut value, places);
                value
            }
            NodeKind::Block { exprs, frame } => {
                // The tuples of a block with a frame carry their variables in it: a `%` after the
                // block, which finds none, makes the analysis give up.
                let (scope, tuples) = if *frame {
                    let scope = self.new_scope(scope);
                    (scope, tuples.map(|_| scope))
                } else {
                    (scope, tuples)
                };
                let mut value = Vec::new();
                for (ii, expr) in exprs.iter().enumerate() {
                    self.tuples = tuples.filter(|_| ii + 1 == exprs.len());
                    value = self.eval(expr, context, scope);
                }
                value
            }
            NodeKind::Bind { lhs, rhs } => {
                // A function assigned as it is defined sees its own variable; with a predicate
                // or a group, which may call it, it is assigned once they have run.
                let early =
                    matches!(&rhs.kind, NodeKind::Lambda(def) if !def.thunk) && is_plain(rhs);
                let mut seq = self.next_seq();
                let value = self.eval(rhs, context, scope);
                if !early {
                    seq = self.next_seq();
                }
                if let NodeKind::Variable { name, .. } = &lhs.kind {
                    let sure = self.conditional == 0;
                    self.assign(scope, name, value.clone(), seq, sure);
                    let mut scope = scope;
                    while self.scopes[scope].either
                        && let Some(around) = self.scopes[scope].parent
                    {
                        scope = around;
                        self.assign(scope, name, value.clone(), seq, false);
                    }
                }
                value
            }
            NodeKind::Function { procedure, args } => {
                let tail = std::mem::take(&mut self.tail);
                let args = args.iter().map(Arg::Node).collect();
                self.call(procedure, args, context, scope, tail)
            }
            // Its arguments are evaluated before its procedure (0.40 #25).
            NodeKind::Partial { procedure, args } => {
                for arg in args {
                    self.used(arg, context, scope);
                }
                self.used(procedure, context, scope);
                self.step_variable(procedure, context, scope);
                Vec::new()
            }
            NodeKind::Variable { name, .. } => self.variable(name, context, scope),
            // A tail call, evaluated where it stands. A call with a predicate, a group-by or `[]`,
            // or inside an expression with one, is not one (`tail_call_optimize`), so the
            // trampoline runs what the node says.
            // Its body, always a call, reads its arguments with this context, and its function
            // the context of the lambda's call.
            NodeKind::Lambda(def) if def.thunk => {
                self.tail = true;
                self.eval(&def.body, context, scope)
            }
            NodeKind::Lambda(def) => {
                self.defer(Body::Lambda(def), context, scope);
                Vec::new()
            }
            NodeKind::Transform(def) => {
                // Its pattern, update and delete run in the frame of its definition, where
                // the variables they bind are seen once it has been called: the analysis does
                // not follow them there (0.38 #30).
                if [Some(&def.pattern), Some(&def.update), def.delete.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|part| self.binds(part))
                {
                    self.everything = true;
                    if !std::mem::replace(&mut self.scopes[scope].transformed, true) {
                        self.changed = self.changed.min(scope);
                    }
                }
                self.defer(Body::Transform(def), &[], scope);
                Vec::new()
            }
            NodeKind::Apply { lhs, rhs } => self.apply(lhs, rhs, context, scope),
            NodeKind::String { .. }
            | NodeKind::Number { .. }
            | NodeKind::Bool { .. }
            | NodeKind::Null
            | NodeKind::Regex { .. }
            | NodeKind::Sort { .. }
            | NodeKind::Placeholder
            | NodeKind::Error { .. } => Vec::new(),
        };
        // A predicate or a group runs for each item of the value, maybe none, though the node
        // is a block, which runs what it holds (0.38 #23).
        let scope = tuples.unwrap_or(scope);
        let around = tuples.and(match &node.kind {
            NodeKind::Block { exprs, .. } if exprs.last().is_some_and(always_gives_tuples) => None,
            _ => Some(around),
        });
        self.conditional += 1;
        for stage in &node.attrs().predicate {
            if let Stage::Filter { expr, .. } = stage {
                self.in_either(scope, around, |this| this.filter(expr, &value, scope));
            }
        }
        if !matches!(node.kind, NodeKind::Path { .. })
            && let Some(group) = &node.attrs().group
        {
            self.group(&group.pairs, &value, scope, around);
            value = self.built();
        }
        self.conditional -= 1;
        value
    }

    /// A path, whose steps run in the frame around it up to the first that binds an `@`, `#` or
    /// `%` label. The path then goes on with tuples, one for each item, which carry those
    /// variables, and what runs for a tuple runs in a frame of its own that binds them. They are
    /// bound in `tuples`, for the node that takes the path's tuples, or in a scope of the path's.
    /// A step that gives nothing before them ends the path, whose group then runs for no item in
    /// the frame around it.
    fn path(
        &mut self,
        node: &'n Node,
        steps: &'n [Node],
        context: &[Place],
        scope: usize,
        tuples: Option<usize>,
    ) -> Places {
        let around = self.around(scope);
        // The scope of the tuples' variables, from the first step that binds one.
        let mut carried = None;
        // Whether a step has made the tuples.
        let mut made = false;
        let mut context = context.to_vec();
        for (ii, step) in steps.iter().enumerate() {
            let first = ii == 0;
            // An array constructor that starts the path is evaluated once, in the frame around
            // it, for no tuple, and binds nothing.
            let constructed = first && step.attrs().cons_array;
            let binds = !constructed && self.binds(step);
            if carried.is_none() && step.attrs().tuple {
                carried = Some(tuples.unwrap_or_else(|| self.new_scope(scope)));
            }
            let Some(carried) = carried else {
                // Evaluated for each item of the context, in the one frame.
                context = self.repeated(binds, |this| {
                    let value = this.step(step, first, &context, scope, None);
                    this.stages(step, &value, scope, true);
                    value
                });
                continue;
            };
            // A sort that makes the tuples compares in the frame around the path.
            let around = constructed || !made && matches!(step.kind, NodeKind::Sort { .. });
            made |= !constructed;
            let value = if around {
                self.repeated(binds, |this| this.step(step, first, &context, scope, None))
            } else {
                // Once: no tuple sees what the step assigned for another, and the step does not
                // see the variables it binds, which a second run would take for bound (0.40 #51).
                self.step(step, first, &context, carried, Some(carried))
            };
            context = self.labels(step, &context, value, carried, constructed);
            self.stages(step, &context, carried, !constructed);
        }
        if let Some(group) = &node.attrs().group {
            let around = carried.and((!starts_with_tuples(steps)).then_some(around));
            self.group(&group.pairs, &context, carried.unwrap_or(scope), around);
            return self.built();
        }
        // The items its last step gives for each of its context are copied, as an array
        // constructor's are: `(a.$x; 1)`.
        self.need(&context);
        context
    }

    /// The value of a step of a path, given the places of its context. One that gives tuples
    /// binds their variables in `tuples`.
    fn step(
        &mut self,
        step: &'n Node,
        first: bool,
        context: &[Place],
        scope: usize,
        tuples: Option<usize>,
    ) -> Places {
        // A step is evaluated for each item of its context, except a variable that starts the
        // path, evaluated once.
        if !first || !matches!(step.kind, NodeKind::Variable { .. }) {
            self.need(context);
        }
        match &step.kind {
            NodeKind::Sort { terms } => {
                for term in terms {
                    self.used(&term.expr, context, scope);
                }
                context.to_vec()
            }
            _ => {
                self.tuples = tuples.filter(|_| step.attrs().tuple);
                self.eval(step, context, scope)
            }
        }
    }

    /// Binds in `carried` what a step adds to each tuple, given the places of its context and of
    /// its value; gives those of the context of the next step.
    fn labels(
        &mut self,
        step: &'n Node,
        context: &[Place],
        value: Places,
        carried: usize,
        constructed: bool,
    ) -> Places {
        // A step that gives tuples binds no focus, index or ancestor of its own: its items
        // are the context of the next step (0.40 #25). Should it give none, it binds them
        // and keeps its context; both are kept.
        let tuples = gives_tuple_stream(step);
        let sure = !tuples && !constructed;
        let mut next = context.to_vec();
        if let Some(label) = &step.attrs().ancestor_label {
            let seq = self.next_seq();
            self.assign(carried, label, next.clone(), seq, sure);
        }
        match &step.attrs().focus {
            Some(focus) => {
                // A tuple for each item of the value, whether its variable is used or not.
                self.need(&value);
                let seq = self.next_seq();
                self.assign(carried, focus, value.clone(), seq, sure);
                if tuples {
                    self.join(&mut next, value);
                }
            }
            None => next = value,
        }
        if let Some(index) = &step.attrs().index {
            let seq = self.next_seq();
            self.assign(carried, index, Vec::new(), seq, sure);
        }
        next
    }

    /// The stages of a step, over the items it gives; `sure` when they surely run.
    fn stages(&mut self, step: &'n Node, items: &[Place], scope: usize, sure: bool) {
        for stage in &step.attrs().stages {
            match stage {
                Stage::Filter { expr, .. } => self.filter(expr, items, scope),
                Stage::Index { var, .. } => {
                    let seq = self.next_seq();
                    self.assign(scope, var, Vec::new(), seq, sure);
                }
            }
        }
    }

    /// A predicate, evaluated with each item of `value` as its context. A number selects
    /// items by position.
    fn filter(&mut self, predicate: &'n Node, value: &[Place], scope: usize) {
        self.need(value);
        if !matches!(predicate.kind, NodeKind::Number { .. }) {
            let binds = self.binds(predicate);
            self.repeated(binds, |this| this.used(predicate, value, scope));
        }
    }

    /// An object constructor or a group-by: keys with each item as their context, then values
    /// with each group, every key before any value (0.40 #25). A group-by of a value that may
    /// have no tuples runs in the frame `around` it then, for no item.
    fn group(
        &mut self,
        pairs: &'n [(Node, Node)],
        context: &[Place],
        scope: usize,
        around: Option<Around>,
    ) {
        self.need(context);
        let binds = pairs.iter().any(|(key, _)| self.binds(key));
        self.in_either(scope, around, |this| {
            this.repeated(binds, |this| {
                for (key, _) in pairs {
                    this.used(key, context, scope);
                }
            });
        });
        let binds = pairs.iter().any(|(_, value)| self.binds(value));
        self.repeated(binds, |this| {
            for (key, value) in pairs {
                let around = around.filter(|_| !this.reads_the_item(key, scope));
                this.in_either(scope, around, |this| this.used(value, context, scope));
            }
        });
    }

    /// Whether a key of a group-by gives nothing for no item, so that its value is not evaluated
    /// then: the item itself or a field of it, or `$string` of one, which a number takes to be a
    /// key. It keeps `$o` in `orders@$o.items{sku: $o.id}` from reading a binding `o` as well.
    fn reads_the_item(&self, key: &Node, scope: usize) -> bool {
        let key = match &key.kind {
            NodeKind::Function { procedure, args } if is_plain(key) => match args.as_slice() {
                [arg] if (self.builtin(procedure, scope)).is_some_and(|f| f.name == "string") => {
                    arg
                }
                _ => return false,
            },
            _ => key,
        };
        let item = |node: &Node| {
            is_plain(node)
                && matches!(&node.kind, NodeKind::Variable { name, .. } if name.is_empty())
        };
        match &key.kind {
            NodeKind::Path { steps, .. } => {
                key.attrs().group.is_none()
                    && steps.first().is_some_and(|step| {
                        item(step) || is_plain(step) && matches!(step.kind, NodeKind::Name { .. })
                    })
            }
            _ => item(key),
        }
    }

    /// The value of a variable: every value the expression may have bound to the name here and,
    /// unless it surely has bound one, what the name is otherwise: the input for `$$`, a built-in
    /// or a variable of the application's. The analysis runs in the order of the evaluation, so a
    /// name it does not find is not bound yet, though the expression may bind it elsewhere:
    /// `$x := $x + 1`, `$count := $count(items)`. It gave up on such a name until 0.40 #78.
    fn variable(&mut self, name: &'n str, context: &[Place], scope: usize) -> Places {
        if name.is_empty() {
            return context.to_vec();
        }
        let (mut places, found, bound) = self.lookup(name, scope);
        if !bound {
            let unbound = if name == "$" {
                Some(Root::Input)
            } else if let Some(native) = functions::native(name) {
                // A built-in taken as a value may be called with its context.
                if has_context_param(native) {
                    self.context_functions = true;
                }
                None
            } else {
                if !found && self.locals.contains(name) {
                    self.unknown.push(name);
                }
                self.named.insert(name.to_owned());
                Some(Root::Binding(name.to_owned()))
            };
            if let Some(root) = unbound {
                let place = Place {
                    root,
                    path: Vec::new(),
                };
                self.join(&mut places, vec![place]);
            }
        }
        let mut value = Vec::new();
        self.join(&mut value, places);
        value
    }

    fn defer(&mut self, body: Body<'n>, context: &[Place], scope: usize) {
        let seq = self.next_seq();
        let frontier = self.frontier_of(scope, seq);
        let key = body.key();
        // A definition analysed again by a repeated body: its scopes hold at least what they
        // held the run before, so this body replaces the one waiting, with both contexts.
        if let Some(&index) = self.pending.get(&key)
            && let Some(waiting) = index
                .checked_sub(self.taken)
                .and_then(|at| self.queue.get_mut(at))
        {
            let mut joined = std::mem::take(&mut waiting.context);
            waiting.scope = scope;
            waiting.frontier = frontier;
            self.join(&mut joined, context.to_vec());
            if let Some(waiting) = index
                .checked_sub(self.taken)
                .and_then(|at| self.queue.get_mut(at))
            {
                waiting.context = joined;
            }
            return;
        }
        self.pending.insert(key, self.taken + self.queue.len());
        self.queue.push_back(Deferred {
            body,
            context: context.to_vec(),
            scope,
            frontier,
        });
    }

    // -----------------------------------------------------------------------------------------
    // Calls (decision 5)

    fn arg(&mut self, arg: &Arg<'n>, context: &[Place], scope: usize) -> Places {
        match arg {
            Arg::Node(node) => self.eval(node, context, scope),
            Arg::Value(places) => places.clone(),
        }
    }

    fn apply(&mut self, lhs: &'n Node, rhs: &'n Node, context: &[Place], scope: usize) -> Places {
        let value = self.eval(lhs, context, scope);
        if let NodeKind::Function { procedure, args } = &rhs.kind {
            let mut all = vec![Arg::Value(value)];
            all.extend(args.iter().map(Arg::Node));
            return self.call(procedure, all, context, scope, false);
        }
        // `x ~> $f` applies `$f` without a context, or composes it after a function `x`, and
        // the composition, called through a variable, gives `$f` the context of the call.
        if let Some(native) = self.builtin(rhs, scope) {
            if has_context_param(native) && may_give_function(lhs) {
                self.context_functions = true;
            }
            return self.native(native, vec![Arg::Value(value)], &[], scope, false);
        }
        let function = self.eval(rhs, context, scope);
        self.use_whole(&function);
        self.site = lhs.span;
        self.use_whole(&value);
        self.built()
    }

    fn call(
        &mut self,
        procedure: &'n Node,
        args: Vec<Arg<'n>>,
        context: &[Place],
        scope: usize,
        tail: bool,
    ) -> Places {
        if let Some(native) = self.builtin(procedure, scope) {
            return self.native(native, args, context, scope, tail);
        }
        let function = self.eval(procedure, context, scope);
        self.step_variable(procedure, context, scope);
        self.mark_all(&function);
        // A host function can read the context of its call, unless it is marked.
        let mut reads_context = false;
        for name in function.iter().filter_map(Place::binding) {
            match self.marked.get(name) {
                Some(Some(signature)) => {
                    self.signature_context(signature, args.len(), context, tail)
                }
                Some(None) => {}
                None => reads_context = true,
            }
        }
        // `$name(...)`, naming a marked function that no variable hides, cannot call an escaped
        // binding.
        let direct = matches!(&procedure.kind, NodeKind::Variable { name, .. }
            if is_plain(procedure)
                && self.marked.contains_key(name.as_str())
                && !self.lookup(name, scope).1);
        if reads_context {
            self.read_context(context, true, tail);
        } else if !direct {
            self.calls.push((procedure.span, context.to_vec()));
        }
        for arg in &args {
            let places = self.arg(arg, context, scope);
            self.use_whole(&places);
        }
        self.built()
    }

    /// `name()` for `$name()` fails with `T1005` when a variable `name` is true, and `name(?)`
    /// with `T1007`: the variable is read, once `name` has been evaluated.
    fn step_variable(&mut self, procedure: &'n Node, context: &[Place], scope: usize) {
        if let NodeKind::Path { steps, .. } = &procedure.kind
            && let Some(NodeKind::Name { name }) = steps.first().map(|s| &s.kind)
        {
            let variable = self.variable(name, context, scope);
            self.mark_all(&variable);
        }
    }

    /// Reads places whole without letting a binding escape: a function called where it is
    /// named.
    fn mark_all(&mut self, places: &[Place]) {
        for place in places {
            self.mark(place, true);
        }
    }

    fn native(
        &mut self,
        native: &'static Native,
        args: Vec<Arg<'n>>,
        context: &[Place],
        scope: usize,
        tail: bool,
    ) -> Places {
        if let Some(signature) = &native.signature {
            self.signature_context(signature, args.len(), context, tail);
        }
        let name = native.name;
        if let [array, Arg::Node(function), rest @ ..] = args.as_slice()
            && matches!(name, "map" | "filter" | "single" | "sort" | "reduce")
            && let Some(def) = inline_lambda(function)
            // A context parameter moves the arguments where the signature places them.
            && !def.signature.as_ref().is_some_and(takes_context)
        {
            return self.higher_order(name, array, def, rest, context, scope);
        }
        if let ("lookup", [object, Arg::Node(key)]) = (name, args.as_slice())
            && let Some(key) = string_literal(key)
        {
            let places = self.arg(object, context, scope);
            let places = self.field(&places, key);
            if let Arg::Node(node) = &args[1] {
                self.record_field(node, node.span.end, key, &places, true);
            }
            return places;
        }
        match (name, args.as_slice()) {
            ("count" | "exists" | "type", [first, rest @ ..]) => {
                let places = self.arg(first, context, scope);
                self.need(&places);
                self.use_args(rest, context, scope);
                Vec::new()
            }
            ("append" | "reverse" | "shuffle" | "zip" | "merge", _) => {
                let mut value = Vec::new();
                for (index, arg) in args.iter().enumerate() {
                    let places = self.arg(arg, context, scope);
                    // `$merge` fails on an item that is not an object, used or not, and its
                    // `T0412` gives the whole argument as its `value`; so does `T0410` for an
                    // argument past the function's parameters (`$zip` takes any number).
                    if name == "merge" || (name != "zip" && index >= native.params.len()) {
                        self.use_whole(&places);
                    }
                    // It copies the items, as an array constructor does.
                    self.need(&places);
                    self.join(&mut value, places);
                }
                value
            }
            ("single", [array]) => {
                let places = self.arg(array, context, scope);
                self.need(&places);
                places
            }
            _ => {
                self.use_args(&args, context, scope);
                if may_give_object(native) {
                    self.built()
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn use_args(&mut self, args: &[Arg<'n>], context: &[Place], scope: usize) {
        for arg in args {
            let places = self.arg(arg, context, scope);
            self.use_whole(&places);
        }
    }

    /// A function reads the context of its call, whole or as a scalar; for the thunk of a tail
    /// call, the context of the lambda's call, which may be that of any call of a function, or
    /// `context`, the input the lambda was made in, which a built-in calling it back gives it
    /// when it was passed as it is (0.36 #19).
    fn read_context(&mut self, context: &[Place], whole: bool, tail: bool) {
        if tail {
            self.context_functions = true;
        }
        if whole {
            self.use_whole(context);
        } else {
            self.need(context);
        }
    }

    /// A function whose first parameter takes the context (`-`) reads it when the arguments
    /// can leave that parameter empty: whole if it accepts objects or arrays, else as a scalar,
    /// which a cut keeps. A later parameter that takes it reads it whole.
    fn signature_context(
        &mut self,
        signature: &Signature,
        count: usize,
        context: &[Place],
        tail: bool,
    ) {
        let Some((first, rest)) = signature.params.split_first() else {
            return;
        };
        if rest.iter().any(|param| param.context) {
            self.read_context(context, true, tail);
            return;
        }
        if !first.context {
            return;
        }
        let (min, max) = rest.iter().fold((0, Some(0)), |(min, max), param| {
            let repeat = param.repeat();
            let max = max.zip(repeat.max()).map(|(max, most)| max + most);
            (min + repeat.min(), max)
        });
        let fits = max.is_none_or(|max| count <= max);
        // A parameter that accepts any value takes the first argument, unless the others
        // cannot match the rest, or it is lazy.
        let symbols = first.symbols();
        let any = "asnblfom".chars().all(|c| symbols.contains(c));
        let skipped = if any && first.repeat() == Repeat::Optional {
            count < 1 + min || (count >= 2 && fits)
        } else {
            fits
        };
        if skipped {
            let whole = ['a', 'o'].into_iter().any(|c| first.takes_context(c));
            self.read_context(context, whole, tail);
        }
    }

    /// `$map`, `$filter`, `$single`, `$sort` and `$reduce` with a lambda written as their
    /// argument: its body is analysed at the call, its parameters given the array's places.
    fn higher_order(
        &mut self,
        name: &str,
        array: &Arg<'n>,
        def: &'n LambdaDef,
        rest: &[Arg<'n>],
        context: &[Place],
        scope: usize,
    ) -> Places {
        let items = self.arg(array, context, scope);
        self.need(&items);
        // `$reduce`'s accumulator: its initial value, or the first item when that is
        // undefined (left out, or an argument that may give nothing), then what the body
        // gives, which it reads whole as the next call's accumulator may be any of them.
        let mut acc = Vec::new();
        if name == "reduce" {
            let (init, others) = match rest.split_first() {
                Some((init, others)) => (Some(init), others),
                None => (None, rest),
            };
            if let Some(init) = init {
                acc = self.arg(init, context, scope);
                // Whether it is undefined tells which items the function is called for, though
                // it does not use its accumulator (0.40 #74).
                self.need(&acc);
            }
            if init.is_none_or(|init| !matches!(init, Arg::Node(node) if never_undefined(node))) {
                self.join(&mut acc, items.clone());
            }
            let built = self.built();
            self.join(&mut acc, built);
            self.use_args(others, context, scope);
        } else {
            self.use_args(rest, context, scope);
        }
        let lambda = self.new_scope(scope);
        let seq = self.next_seq();
        for (ii, param) in def.params.iter().enumerate() {
            let places = match (name, ii) {
                ("map" | "filter" | "single", 0 | 2) | ("sort", 0 | 1) | ("reduce", 1 | 3) => {
                    items.clone()
                }
                ("reduce", 0) => acc.clone(),
                _ => Vec::new(),
            };
            self.bind(lambda, param, places, seq);
        }
        let body = self.eval(&def.body, context, lambda);
        match name {
            "map" => {
                // Whether the body gives nothing tells which items the result has.
                self.need(&body);
                body
            }
            "reduce" => {
                self.use_whole(&body);
                self.join(&mut acc, body);
                acc
            }
            _ => {
                self.use_whole(&body);
                items
            }
        }
    }
}

/// Whether a built-in may give an object or an array of them, as its signature's result says
/// (`$sift`, `$spread`, `$match`, `$lookup`...): not one that gives a string, a number, a
/// boolean or an array of strings or numbers, nor `$error` and `$assert`, which give nothing.
fn may_give_object(native: &Native) -> bool {
    if matches!(native.name, "error" | "assert") {
        return false;
    }
    let Some(signature) = &native.signature else {
        return true;
    };
    // The result follows the last `:` outside a parameter's own `<...>`.
    let definition = signature.definition.as_str();
    let mut depth = 0usize;
    let mut result = None;
    for (i, c) in definition.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ':' if depth == 1 => result = Some(&definition[i + 1..definition.len() - 1]),
            _ => {}
        }
    }
    !matches!(result, Some("s" | "n" | "b" | "a<s>" | "a<n>"))
}

/// The steps of the path whose items a node gives as they are, tuples if a step makes them: a
/// path that binds `@`, `#` or `%` labels for a path around it, or a block whose last expression
/// is one.
fn tuple_path(node: &Node) -> Option<&[Node]> {
    let mut node = node;
    loop {
        // A group makes one object of them.
        if !node.attrs().tuple || node.attrs().group.is_some() {
            return None;
        }
        match &node.kind {
            NodeKind::Block { exprs, .. } => node = exprs.last()?,
            NodeKind::Path { steps, .. } => return Some(steps),
            _ => return None,
        }
    }
}

/// Whether a step gives a stream of tuples, whose items carry their own `@` and variables.
fn gives_tuple_stream(step: &Node) -> bool {
    tuple_path(step).is_some_and(|steps| steps.iter().any(|s| s.attrs().tuple))
}

/// Whether a node always gives a stream of tuples, though it may be empty.
fn always_gives_tuples(node: &Node) -> bool {
    tuple_path(node).is_some_and(starts_with_tuples)
}

/// Whether a path makes its tuples at its first step, so that none before it can end the path.
fn starts_with_tuples(steps: &[Node]) -> bool {
    steps.first().is_some_and(|step| step.attrs().tuple)
}

/// A node evaluated as it is, without predicates, stages or a group.
fn is_plain(node: &Node) -> bool {
    node.attrs().predicate.is_empty()
        && node.attrs().stages.is_empty()
        && node.attrs().group.is_none()
}

/// A lambda written as an argument.
fn inline_lambda(node: &Node) -> Option<&LambdaDef> {
    match &node.kind {
        NodeKind::Lambda(def) if !def.thunk && is_plain(node) => Some(def),
        _ => None,
    }
}

/// Whether a node always gives a value: a literal, an object constructor or a lambda, with
/// no stage that could filter it out.
fn never_undefined(node: &Node) -> bool {
    is_plain(node)
        && matches!(
            node.kind,
            NodeKind::String { .. }
                | NodeKind::Number { .. }
                | NodeKind::Bool { .. }
                | NodeKind::Null
                | NodeKind::Object { .. }
                | NodeKind::Lambda(_)
        )
}

/// A string written as an argument.
fn string_literal(node: &Node) -> Option<&str> {
    match &node.kind {
        NodeKind::String { value } if is_plain(node) => Some(value),
        _ => None,
    }
}

fn has_context_param(native: &Native) -> bool {
    native.signature.as_ref().is_some_and(takes_context)
}

fn takes_context(signature: &Signature) -> bool {
    signature.params.iter().any(|p| p.context)
}

/// Whether a node may give a function, which `~>` composes: not a literal other than a regex,
/// nor what an operator or an object constructor gives.
fn may_give_function(node: &Node) -> bool {
    !matches!(
        node.kind,
        NodeKind::String { .. }
            | NodeKind::Number { .. }
            | NodeKind::Bool { .. }
            | NodeKind::Null
            | NodeKind::Binary { .. }
            | NodeKind::Negate { .. }
            | NodeKind::Template { .. }
            | NodeKind::Object { .. }
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Expression;

    fn reads(source: &str) -> JsonValue {
        let expr = Expression::compile(source).unwrap();
        serde_json::to_value(expr.reads()).unwrap()
    }

    #[test]
    fn paths_and_filters_read_their_fields() {
        assert_eq!(
            reads(r#"$sum(items[type = "book"].(price * quantity)) * (1 - $discount)"#),
            json!({
                "input": {"items": {"type": true, "price": true, "quantity": true}},
                "bindings": {"discount": true}
            })
        );
        assert_eq!(reads("1 + 2"), json!({"bindings": {}}));
        assert_eq!(reads("$"), json!({"input": true, "bindings": {}}));
    }

    /// One expression for each row of the tables of ADR 0016, with the input it reads.
    #[test]
    fn each_construct_reads_what_its_row_says() {
        let cases = [
            ("'s' & 1 & true & null & /re/", json!(null)),
            ("$$.a", json!({"a": true})),
            ("a.($x := b; $x.c)", json!({"a": {"b": {"c": true}}})),
            ("a.*", json!({"a": true})),
            ("a.**.b", json!({"a": true})),
            ("-a + b * c", json!({"a": true, "b": true, "c": true})),
            (
                "c ? t.x : e.y",
                json!({"c": true, "t": {"x": true}, "e": {"y": true}}),
            ),
            ("(a ?: b).x", json!({"a": true, "b": {"x": true}})),
            ("(a ?? b).x", json!({"a": {"x": true}, "b": {"x": true}})),
            ("[a, b].x", json!({"a": {"x": true}, "b": {"x": true}})),
            ("{'k': a.b}", json!({"a": {"b": true}})),
            (
                "items{type: $sum(price)}",
                json!({"items": {"type": true, "price": true}}),
            ),
            (
                "items^(>price).name",
                json!({"items": {"price": true, "name": true}}),
            ),
            ("items#$i[$i < 2].name", json!({"items": {"name": true}})),
            ("items[0].name", json!({"items": {"name": true}})),
            ("$lookup(a, 'b').c", json!({"a": {"b": {"c": true}}})),
            ("$lookup(a, k)", json!({"a": true, "k": true})),
            (
                "$append(a, b).c",
                json!({"a": {"c": true}, "b": {"c": true}}),
            ),
            (
                "$filter(items, function($v) { $v.ok }).name",
                json!({"items": {"ok": true, "name": true}}),
            ),
            (
                "$sort(items, function($l, $r) { $l.n > $r.n }).m",
                json!({"items": {"n": true, "m": true}}),
            ),
            ("$single(items).name", json!({"items": {"name": true}})),
            (
                "$reduce(items, function($a, $v) { $a + $v.n }, 0)",
                json!({"items": {"n": true}}),
            ),
            ("$map(items, $string)", json!({"items": true})),
            ("$keys(a)", json!({"a": true})),
            ("name.$uppercase()", json!({"name": {}})),
            ("a.$string()", json!({"a": true})),
            ("a ~> $count", json!({"a": {}})),
            ("($f := function($v) { $v.x }; $f(a))", json!({"a": true})),
            (
                "($f := function() { b }; a.$f())",
                json!({"a": {}, "b": true}),
            ),
            // A partial application of a built-in that takes its context.
            ("$substring(?, 1)(a)", json!(true)),
            ("$join(?, ',')(a)", json!({"a": true})),
            ("a ~> |b|{'c': 1}|", json!({"a": true})),
        ];
        for (source, input) in cases {
            let expected = match input {
                JsonValue::Null => json!({"bindings": {}}),
                input => json!({"input": input, "bindings": {}}),
            };
            assert_eq!(reads(source), expected, "{source}");
        }
    }

    #[test]
    fn counting_needs_no_fields() {
        assert_eq!(
            reads("$count(items) + $exists(a.b)"),
            json!({"input": {"items": {}, "a": {"b": {}}}, "bindings": {}})
        );
    }

    #[test]
    fn parents_and_focus_follow_their_places() {
        assert_eq!(
            reads(r#"Order.Product.{"order": %.OrderID}"#),
            json!({"input": {"Order": {"OrderID": true, "Product": {}}}, "bindings": {}})
        );
        assert_eq!(
            reads("library.loans@$l.books[$l.isbn = isbn].title"),
            json!({
                "input": {"library": {
                    "loans": {"isbn": true},
                    "books": {"isbn": true, "title": true}
                }},
                "bindings": {}
            })
        );
    }

    #[test]
    fn inline_lambdas_are_followed() {
        assert_eq!(
            reads("$map(items, function($v) { $v.price * 2 })"),
            json!({"input": {"items": {"price": true}}, "bindings": {}})
        );
        assert_eq!(
            reads("$reduce(items, function($a, $v) { $a + $v.n }).m"),
            json!({"input": {"items": true}, "bindings": {}})
        );
        // Without an initial value, the accumulator starts as the first item.
        assert_eq!(
            reads("$reduce(items, function($a, $v) { {'k': $a.k + $v.k} }).k"),
            json!({"input": {"items": {"k": true}}, "bindings": {}})
        );
        // An initial value that may be undefined lets it start so too, and give the first item
        // whole; a literal does not.
        assert_eq!(
            reads("$reduce(items, function($acc, $v) { $acc.a }, missing)"),
            json!({"input": {"items": true, "missing": true}, "bindings": {}})
        );
        assert_eq!(
            reads("$reduce(items, function($acc, $v) { $acc.a + $v.b }, {'a': 0})"),
            json!({"input": {"items": {"b": true}}, "bindings": {}})
        );
    }

    #[test]
    fn a_call_reads_the_variable_its_error_names() {
        // `T1005` and `T1007` name `$foo` when `foo` is undefined and `$foo` true; a step's
        // call names its own.
        for (source, name) in [("foo()", "foo"), ("foo(?)", "foo"), ("a.foo(?, 1)", "foo")] {
            assert_eq!(reads(source)["bindings"], json!({name: true}), "{source}");
        }
    }

    #[test]
    fn host_functions_read_their_context() {
        assert_eq!(
            reads("$tax(price)"),
            json!({"input": true, "bindings": {"tax": true}})
        );
        assert_eq!(
            reads("order.price.$tax()"),
            json!({"input": {"order": {"price": true}}, "bindings": {"tax": true}})
        );
        // A local function reads its context only if a binding could have become it.
        assert_eq!(
            reads("($f := function($x) { $x * 2 }; $f(price))"),
            json!({"input": {"price": true}, "bindings": {}})
        );
        assert_eq!(
            reads("($f := $sum($g); $h := $g; $h(price))")["input"],
            json!(true)
        );
    }

    #[test]
    fn marked_host_functions_read_their_arguments() {
        use crate::{Bindings, HostFunction};
        let bindings = Bindings::new()
            .function(
                "rate",
                HostFunction::new(1, |_, _| Ok(None)).without_input(),
            )
            .function(
                "tax",
                HostFunction::with_signature("<n-n?:n>", |_, _| Ok(None))
                    .unwrap()
                    .without_input(),
            )
            .function("plain", HostFunction::new(1, |_, _| Ok(None)));
        let input = |source: &str| {
            let expr = Expression::compile(source).unwrap();
            serde_json::to_value(expr.reads_with(&bindings).input()).unwrap()
        };
        assert_eq!(input("$rate(country)"), json!({"country": true}));
        assert_eq!(reads("$rate(country)")["input"], json!(true));
        assert_eq!(input("$rate(country) + $plain(1)"), json!(true));
        // A binding used as a value may be a host function, called through a variable.
        assert_eq!(input("$rate(country) + $kind"), json!({"country": true}));
        assert_eq!(input("($f := $kind; $rate(country) + $f())"), json!(true));
        // Taken as a value, a marked function still reads only its arguments.
        assert_eq!(input("($f := $rate; $f(price))"), json!({"price": true}));
        // The context a signature may take: a scalar here.
        assert_eq!(input("$tax(price)"), json!({"price": true}));
        assert_eq!(
            input("$tax(price, rate)"),
            json!({"price": true, "rate": true})
        );
        assert_eq!(input("order.$tax()"), json!({"order": {}}));
        assert_eq!(input("($f := $tax; $f(price))"), json!({"price": true}));
        // Passed on, a function that takes its context may be called with any context.
        assert_eq!(
            input("($g := function($h) { $h() }; a.$g($tax))"),
            json!(true)
        );
        assert_eq!(
            input("($g := function($h) { $h() }; a.$g($rate))"),
            json!({"a": {}})
        );
    }

    #[test]
    fn variables_are_read_as_the_expression_reads_them() {
        let bindings = Bindings::new().var("x", 1).var("y", 2);
        let reads_of = |source: &str| {
            let ast = crate::parse(source).unwrap();
            let variables = variables(&ast);
            variables.reads(&bindings, &[]).cloned()
        };
        let x = |read: Read| Some(BTreeMap::from([("x".to_owned(), read)]));
        assert_eq!(reads_of("$x"), x(Read::Whole));
        let a = BTreeMap::from([("a".to_owned(), Read::Whole)]);
        assert_eq!(reads_of("$x.a"), x(Read::Fields(a)));
        assert_eq!(reads_of("$count($x)"), x(Read::needed()));
        assert_eq!(reads_of("1"), Some(BTreeMap::new()));
        // The analysis gave up, or a binding hides a built-in the expression names.
        assert_eq!(reads_of("$eval('$x')"), None);
        let hiding = Bindings::new().var("x", 1).var("count", 2);
        let ast = crate::parse("$count($x)").unwrap();
        assert!(variables(&ast).reads(&hiding, &[]).is_none());
        let hiding =
            Bindings::new().function("count", crate::HostFunction::new(1, |_, _| Ok(None)));
        assert!(variables(&ast).reads(&hiding, &[]).is_none());
        let document = Document::undefined();
        assert!(
            variables(&ast)
                .reads(&bindings, &[("count", &document)])
                .is_none()
        );
        let ast = crate::parse("$x ~> |a|{}|").unwrap();
        let hiding = Bindings::new().var("clone", 1);
        assert!(variables(&ast).reads(&hiding, &[]).is_none());
        // A field counts: `count()` for `$count()` fails on a variable that is true.
        let ast = crate::parse("count()").unwrap();
        let hiding = Bindings::new().var("count", true);
        assert!(variables(&ast).reads(&hiding, &[]).is_none());
    }

    /// What works on a value needs it, though nothing reads what that gives: its items are
    /// copied, which the limits count (0.41 #11). Reading a variable, or giving another its
    /// value, is no work.
    #[test]
    fn a_value_worked_on_and_discarded_is_needed() {
        let one = json!({"bindings": {"p": {}}});
        for source in [
            "([$p]; 1)",
            "($q := [$p, $p]; 1)",
            "([[$p]]; 1)",
            "([true ? $p : 2]; 1)",
            "($append($p, 1); 1)",
            "($reverse($p); 1)",
            "($shuffle($p); 1)",
            "($zip($p); 1)",
            "($p[0]; 1)",
            "($p#$i; 1)",
            "($p.(1); 1)",
        ] {
            assert_eq!(reads(source), one, "{source}");
        }
        let both = json!({"input": {"a": {}}, "bindings": {"p": {}}});
        for source in [
            "(a.$p; 1)",
            "(a@$o.$p; 1)",
            "($map(a, function() { $p }); 1)",
            "([a, $p]; 1)",
        ] {
            assert_eq!(reads(source), both, "{source}");
        }
        assert_eq!(reads("([$]; 1)")["input"], json!({}));
        let none = json!({"bindings": {}});
        for source in [
            "($p; 1)",
            "(($p); 1)",
            "($q := $p; 1)",
            "($q := (1; $p); 1)",
            "(true ? $p : 1; 1)",
            "($; 1)",
        ] {
            assert_eq!(reads(source), none, "{source}");
        }
    }

    #[test]
    fn a_variable_assigned_in_a_branch_may_be_a_binding() {
        for source in [
            "a ? $x := 1 : $x",
            "(a ? $x := 1 : 0; $x)",
            "(a ?: $x := 1; $x)",
            "(a ?? ($x := 1); a ?? $x := 1; $x)",
            "($f := function(){ a ? $x := 1 : $x }; $f())",
            "(a[$x := 1]; $x)",
            // A predicate or a group on a block runs for each item of its value, maybe none,
            // though a block runs what it holds (0.38 #23).
            "(($z := [])[$x := 1]; $x)",
            "(($z := []){'k': $x := 1}; $x)",
        ] {
            assert_eq!(reads(source)["bindings"], json!({"x": true}), "{source}");
        }
        for source in ["($x := 1; $x)", "a ? ($x := 1; $x) : 2"] {
            assert_eq!(reads(source)["bindings"].get("x"), None, "{source}");
        }
    }

    /// A path that binds `@` inside parentheses and is filtered by `%` gives its tuples to the
    /// block's predicate alone: its variables are bound in a scope that covers the path and the
    /// predicate, not in the enclosing block's (0.39 #38). The results are jsonata-js 2.3.2's.
    #[test]
    fn a_tuple_path_in_parentheses_binds_in_a_scope_of_its_own() {
        let input = json!({
            "other": {"secret": 42},
            "root": {"a": {"id": 7, "k": 1}, "b": {"v": 3}, "k": 1}
        });
        let bindings = Bindings::new().var("x", json!({"secret": 5}));
        let options = crate::Options::new();
        for (source, expected) in [
            (
                "($x := other; root.($y := 1; (a@$x.b)[%.k]; $x.secret))",
                json!(42),
            ),
            ("root.((a@$x.b)[%.k]; $x.secret)", json!(5)),
            ("root.((a@$x.b)[%.k = $x.k].v)", json!(3)),
            ("root.((a@$x.b)[%.k = $x.id - 6]; $x.secret)", json!(5)),
            ("root.(($z := 1; a@$x.b)[%.k]; $x.secret)", json!(5)),
            ("root.(($z := 1; a@$x.b)[%.k = $x.k].v)", json!(3)),
            ("root.(((a@$x.b))[%.k = $x.k].v)", json!(3)),
            // Given to a path, the tuples bring their variables to its next steps, but not
            // those of a block's frame.
            ("root.(a@$x.b)[%.k = 1].{'i': $x.id}", json!({"i": 7})),
            ("root.((a@$x.b))[%.k = 1].[$x.id]", json!([7])),
            ("root.(($z := 1; a@$x.b))[%.k = 1].[$x.id, $z]", json!([7])),
            // `[%.k]` is `[1]`, a position.
            ("root.(a@$x.b)[%.k].$x.id", JsonValue::Null),
        ] {
            let expected = (!expected.is_null()).then_some(expected);
            let expr = Expression::compile(source).unwrap();
            let reads = expr.reads();
            let whole = expr.evaluate_with(Some(&input), &bindings, &options);
            assert_eq!(whole.unwrap(), expected, "{source}");
            let cut_input = reads.input().map(|read| read.cut(&input));
            let mut cut_bindings = Bindings::new();
            if let Some(read) = reads.binding("x") {
                cut_bindings = cut_bindings.var("x", read.cut(&json!({"secret": 5})));
            }
            let cut = expr.evaluate_with(cut_input.as_ref(), &cut_bindings, &options);
            assert_eq!(cut.unwrap(), expected, "{source} reads {reads:?}");
            let document = expr.evaluate_document(&Document::new(&input), &bindings, &options);
            assert_eq!(document.unwrap(), expected, "{source} against a document");
        }
    }

    #[test]
    fn eval_reads_everything() {
        assert_eq!(
            reads("$eval($e) + $x.y"),
            json!({"input": true, "bindings": {"e": true, "x": true}, "everyBinding": true})
        );
    }

    /// A path that may end before the step that binds a label reads what the name is outside,
    /// where its group or a predicate can run then, and only there (0.40 #74).
    #[test]
    fn a_label_is_read_outside_only_where_the_path_may_end_before_it() {
        let none = json!({});
        let o = json!({"o": {"id": true}});
        let cases = [
            // A key that is there for no item: a literal, one that reads the label.
            ("orders.items@$o{'k': $o.id}", &o),
            ("orders.items@$o{$string($o.id): 1}", &o),
            ("orders.items@$o{sku & '': $o.id}", &o),
            // A key read from the item gives nothing for none, so its value is not evaluated.
            ("orders.items@$o{sku: $o.id}", &none),
            ("orders.items@$o{sku.code: $o.id}", &none),
            ("orders.items@$o{$string(sku): $o.id}", &none),
            ("orders.items@$o{$: $o.id}", &none),
            ("orders.items@$o{$string($): $o.id}", &none),
            // The first step makes the tuples: no step before it can end the path.
            ("orders@$o.items{'k': $o.id}", &none),
            ("orders#$i@$o.items{'k': $o.id}", &none),
            ("$x.((a@$o.b)[$exists(%.k)]{'k': $o.id})", &none),
            // A step runs for a tuple, or not at all.
            ("orders.items@$o.[$o.id]", &none),
            ("orders.items@$o[$o.id = 1].sku", &none),
            // The predicate and the group of a block.
            ("(a.b@$o.c)[$exists(%.k) and $o.id = 1].d", &o),
            ("r.((a.b@$o.c)[$exists(%.k)]{'k': $o.id})", &o),
            ("r.((a.b@$o.c)[$exists(%.k)]{sku: $o.id})", &none),
        ];
        for (source, bindings) in cases {
            let json = reads(source);
            let found = json.get("bindings").cloned().unwrap_or_default();
            let mut found = found.as_object().cloned().unwrap();
            found.remove("x");
            assert_eq!(&JsonValue::Object(found), bindings, "{source}");
            assert_ne!(json["input"], json!(true), "{source}");
        }
        // The fields a label's item is read by stay the only ones read of the input.
        assert_eq!(
            reads("orders.items@$o{'k': $o.id}"),
            json!({
                "input": {"orders": {"items": {"id": true}}},
                "bindings": {"o": {"id": true}},
                "locals": ["o"]
            })
        );
        assert_eq!(
            reads("(a.b)[%.k = 1].c"),
            json!({"input": {"a": {"b": {"c": true}, "k": true}}, "bindings": {}})
        );
        // Of the initial value of `$reduce`, whether it is there.
        assert_eq!(
            reads("$reduce(a, function($v, $w) { $w.q }, $start)"),
            json!({"input": {"a": true}, "bindings": {"start": true}})
        );
        assert_eq!(
            reads("($reduce(a, function($v, $w) { $assert($w.q) }, $start); 1)"),
            json!({"input": {"a": {"q": true}}, "bindings": {"start": {}}})
        );
    }

    /// A name the expression binds wherever it reads it is a local, though a read may come
    /// before it is bound; one read where nothing of the expression's can have bound it is the
    /// application's alone (0.40 #76).
    #[test]
    fn locals_are_the_names_the_expression_binds_wherever_it_reads_them() {
        for (source, locals, others) in [
            // A label of a path that may end before it, of an array constructor that starts the
            // path, of a step that may give tuples.
            ("orders.items@$o{$o.id: $sum($o.price)}", "o", ""),
            ("orders.items#$i{'k': $i}", "i", ""),
            ("(orders.items@$o{'k': $o.id}; $o.id)", "", "o"),
            ("[1, 2]#$i.$i", "i", ""),
            ("(a.b)@$v.%.c[$v = 1]", "v", ""),
            // A variable assigned in a branch, or for each item of a value.
            ("a ? $x := 1 : $x", "x", ""),
            ("a ? $x : $x := 1", "", "x"),
            ("(a ? $x := 1; $x * $y)", "x", "y"),
            ("(items[$last := price]; $last)", "last", ""),
            // After a function that reads it, in a scope that the function sees.
            ("($f := function() { $x }; $x := 1; $f())", "x", ""),
            (
                "($f := function() { $g() }; $g := function() { $f() }; $f())",
                "g",
                "",
            ),
            ("($f := function() { $x }; ($x := 1; $f()))", "", "x"),
            // For the item before, in the frame around the items; with tuples, each has its own.
            ("items.[$last, $last := price]", "last", ""),
            ("items@$i.[$last, $last := price]", "", "last"),
            ("(items@$i.[$x := $i]; $x)", "", "x"),
            // An array constructor that starts a path is evaluated once.
            ("[$last, $last := price].id", "", "last"),
            ("([$last, $last := price]#$i.id; $last)", "", "last"),
            // In a transform, once it has run.
            ("(a ~> |b|{'c': $x := 1}|; $x)", "x", ""),
            ("items.[$x, $ ~> |b|{'c': $x := 1}|]", "x", ""),
            ("[$x, a ~> |b|{'c': $x := 1}|]", "", "x"),
            // The value of a variable is evaluated before it is bound.
            ("($x := $x + 1; $x)", "", "x"),
            // A name of a built-in, which gives what the expression has not bound.
            ("($count := $count(items); $count > 3)", "", ""),
            // The name that the error of a call looks up, once what it calls is evaluated.
            ("foo[$exists($foo := 1)]()", "foo", ""),
            // The application's: variables, host functions, `$foo` in the error of `foo()`.
            ("$tax(price) * $rate", "", "rate tax"),
            ("foo()", "", "foo"),
            ("$eval($e)", "", "e"),
        ] {
            let expr = Expression::compile(source).unwrap();
            let reads = expr.reads();
            let (own, rest): (Vec<_>, Vec<_>) = (reads.bindings().keys())
                .map(String::as_str)
                .partition(|name| reads.locals().contains(*name));
            assert_eq!(
                (&*own.join(" "), &*rest.join(" ")),
                (locals, others),
                "{source}"
            );
            assert_eq!(own.len(), reads.locals().len(), "{source}");
            // The sites have those of the bindings they name.
            let sites = expr.sites_with(&Bindings::new());
            assert!(sites.locals.is_subset(reads.locals()), "{source}");
            for path in (sites.fields.iter().flat_map(|site| &site.reads))
                .chain(sites.wholes.iter().map(|site| &site.path))
            {
                let local = |name: &String| sites.locals.contains(name) == own.contains(&&**name);
                assert!(path.binding.iter().all(local), "{source}");
            }
        }
    }

    /// A name read where the expression has not bound it is what it was: the built-in, which reads
    /// what it reads in any other expression, or the application's variable. The analysis gave up
    /// on both (0.40 #78).
    #[test]
    fn a_name_read_before_it_is_bound_is_what_it_was() {
        let none = json!({});
        let cases = [
            // A variable named after the built-in that gives its value.
            (
                "($count := $count(items); $count > 3)",
                json!({"items": {}}),
                &none,
            ),
            (
                "($max := $max(items.p); items[p = $max].name)",
                json!({"items": {"p": true, "name": true}}),
                &none,
            ),
            (
                "items.{'n': ($sum := $sum(lines.p); $sum)}",
                json!({"items": {"lines": {"p": true}}}),
                &none,
            ),
            (
                "($map := $map(items, function($v) { $v.p }); $map)",
                json!({"items": {"p": true}}),
                &none,
            ),
            (
                "($lookup := $lookup(a, 'b'); $lookup.c)",
                json!({"a": {"b": {"c": true}}}),
                &none,
            ),
            ("[a ~> $count, $count := 1]", json!({"a": {}}), &none),
            // A function's parameter, and a variable of another block, of a tuple.
            (
                "($f := function($string) { $string & '!' }; $f($string(a.b)))",
                json!({"a": {"b": true}}),
                &none,
            ),
            (
                "(($count := 5); $count(items))",
                json!({"items": {}}),
                &none,
            ),
            (
                "(items@$i.[$count := 1]; $count(items))",
                json!({"items": {}}),
                &none,
            ),
            // The key of a group that gives nothing for no item: `$string` is the built-in here,
            // and not in the next.
            (
                "[orders.items@$o{$string(sku): $o.id}, $string := 1]",
                json!({"orders": {"items": {"id": true}, "sku": true}}),
                &none,
            ),
            (
                "($string := 1; orders.items@$o{$string(sku): $o.id})",
                json!({"orders": {"items": {"id": true}, "sku": true}}),
                &json!({"o": {"id": true}}),
            ),
            // The function that a call names may be the built-in or the variable: one that the
            // expression defines takes its arguments whole.
            (
                "[1, 2].[$count($$.a), $exists($count := function($v) { $v.p })]",
                json!({"a": true}),
                &none,
            ),
            (
                "($f := function() { $count(a) }; $f(); $count := function($v) { $v.p }; $f())",
                json!({"a": true}),
                &none,
            ),
            // The application's variables.
            ("($x := $x + 1; $x)", json!(null), &json!({"x": true})),
            (
                "($x := $x.a; $x.b)",
                json!(null),
                &json!({"x": {"a": {"b": true}}}),
            ),
            (
                "($f := function($rate) { $rate * 2 }; $f(price) * $rate.eu)",
                json!({"price": true}),
                &json!({"rate": {"eu": true}}),
            ),
            (
                "(orders@$o.items; $o.id)",
                json!({"orders": {}, "items": {}}),
                &json!({"o": {"id": true}}),
            ),
        ];
        for (source, input, bindings) in cases {
            let json = reads(source);
            assert_eq!(json["input"], input, "{source}");
            assert_eq!(&json["bindings"], bindings, "{source}");
            let sites = Expression::compile(source)
                .unwrap()
                .sites_with(&Bindings::new());
            assert!(sites.complete, "{source}");
        }
    }

    #[test]
    fn a_function_sees_variables_assigned_after_it() {
        // `$f` may run before `$y` is assigned, and then reads the binding `y`.
        assert_eq!(
            reads("($f := function() { $y.c }; $f(); $y := a; $f())"),
            json!({"input": {"a": {"c": true}}, "bindings": {"y": {"c": true}}, "locals": ["y"]})
        );
    }

    #[test]
    fn a_body_run_for_each_item_reads_what_the_item_before_assigned() {
        // The second item reads `a.c`, which the first assigned to `$x` (0.40 #25).
        assert_eq!(
            reads("($x := b; [1, 2].[$x.c, $exists($x := $$.a)])"),
            json!({"input": {"a": {"c": true}, "b": {"c": true}}, "bindings": {}})
        );
        // Each run moves `a` one variable down the chain: one longer than the runs analysed
        // makes the analysis give up.
        let chain = |length: usize| {
            let first: Vec<String> = (0..=length).map(|i| format!("$v{i} := b;")).collect();
            let mut assigns: Vec<String> = (0..length)
                .map(|i| format!("$exists($v{i} := $v{})", i + 1))
                .collect();
            assigns.push(format!("$exists($v{length} := $$.a)"));
            format!(
                "({} [1, 2].[$v0.c, {}])",
                first.join(" "),
                assigns.join(", ")
            )
        };
        assert_eq!(
            reads(&chain(MAX_ROUNDS - 2))["input"],
            json!({"a": {"c": true}, "b": {"c": true}})
        );
        assert_eq!(reads(&chain(MAX_ROUNDS))["input"], json!(true));
        // Nested bodies cost their runs, not their runs' product: the budget stops them.
        let mut nested = String::from("$exists($x := $$.a)");
        for _ in 0..200 {
            nested = format!("[1, 2].[$x.c, {nested}]");
        }
        let started = std::time::Instant::now();
        let nested = format!("($x := b; {nested})");
        assert_eq!(reads(&nested)["input"], json!(true));
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn deep_paths_are_read_whole_at_the_cap() {
        let source = vec!["a"; MAX_DEPTH + 10].join(".");
        let json = reads(&source);
        let mut read = &json["input"];
        for _ in 0..MAX_DEPTH {
            read = &read["a"];
        }
        assert_eq!(read, &json!(true));
        let text = serde_json::to_string(&json).unwrap();
        let back: Reads = serde_json::from_str(&text).unwrap();
        assert_eq!(serde_json::to_value(back).unwrap(), json);
    }

    /// A variable assigned in many nested conditionals may hold more places than
    /// [`MAX_PLACES`]: they are read whole, in proportion to their number (0.39 #10; 100 levels
    /// of 128 fields took ~270 ms when each place was compared with all the others).
    #[test]
    fn many_places_of_a_variable_are_read_whole_at_the_cap() {
        let fields: Vec<String> = (0..128).map(|i| format!("a{i}")).collect();
        let levels = |n: usize| {
            let level = |i| format!("(c ? $x := $b.f{i} : 0; ");
            let levels: String = (0..n).map(level).collect();
            let close = ")".repeat(n + 1);
            Expression::compile(&format!(
                "($b := [{}]; {levels}$x{close}",
                fields.join(", ")
            ))
            .unwrap()
        };
        let exprs = [(levels(10), 10), (levels(100), 1)];
        // Ten analyses of 10 levels have the places of one of 100, and take as long; a seventh of
        // it, when each place is compared with all the others. The shortest of five tries of
        // each, in turns, as other tests take the machine too.
        let mut times = [std::time::Duration::MAX; 2];
        for _ in 0..5 {
            for ((expr, analyses), shortest) in exprs.iter().zip(&mut times) {
                let started = std::time::Instant::now();
                (0..*analyses).for_each(|_| drop(expr.reads()));
                *shortest = started.elapsed().min(*shortest);
            }
        }
        let [few, many] = times;
        assert!(
            many < few * 3,
            "{many:?} for 100 levels, {few:?} for 10 of 10"
        );
        let [_, (expr, _)] = &exprs;
        let json = serde_json::to_value(expr.reads()).unwrap();
        assert_eq!(json["input"]["a0"]["f0"], json!(true));
        assert_eq!(json["input"]["a127"]["f99"], json!(true));
        assert!(!expr.sites_with(&Bindings::new()).complete);
    }

    /// A read looks once at each scope around it and at each function being defined around it
    /// (0.40 #74); it compared each of the scopes with each of the functions.
    #[test]
    fn a_read_under_a_deep_nest_walks_it_once() {
        let nest = |open: &str, close: &str| {
            let reads = vec!["$x"; 1_500].join(", ");
            let (open, close) = (open.repeat(240), close.repeat(240));
            Expression::compile(&format!("($x := a; {open}[{reads}]{close})")).unwrap()
        };
        let nests = [
            // A block has a scope, and neither a function nor a path that may end.
            nest("($y := 1; ", ")"),
            nest("(function(){ ", " })()"),
            nest("a.b@$y{'k': ", "}"),
        ];
        // The shortest of five analyses of each, in turns, as other tests take the machine too.
        let mut times = [std::time::Duration::MAX; 3];
        for _ in 0..5 {
            for (expr, shortest) in nests.iter().zip(&mut times) {
                let started = std::time::Instant::now();
                let reads = expr.reads();
                *shortest = started.elapsed().min(*shortest);
                assert!(matches!(reads.input(), Some(Read::Fields(f)) if f["a"].is_whole()));
            }
        }
        let [blocks, functions, groups] = times;
        assert!(
            functions < blocks * 3 && groups < blocks * 3,
            "{functions:?} under functions, {groups:?} under groups, {blocks:?} under blocks"
        );
    }

    /// A plain name may end in a backquote, which `sites` takes as written (0.39 #10).
    #[test]
    fn a_plain_name_ending_in_a_backquote_is_a_site() {
        for (source, name, span) in [("x.a`", "a`", 2..4), ("x.`a`", "a", 2..5)] {
            let expr = Expression::compile(source).unwrap();
            let sites = expr.sites_with(&Bindings::new());
            assert!(sites.complete, "{source}");
            let site = sites.fields.iter().find(|site| site.name == name).unwrap();
            assert_eq!(site.span.start..site.span.end, span, "{source}");
        }
    }

    #[test]
    fn the_json_form_round_trips_and_is_checked() {
        let reads: Reads = serde_json::from_str(
            r#"{"input": {"a": {"b": true, "c": {}}}, "bindings": {"x": true}}"#,
        )
        .unwrap();
        assert_eq!(reads.binding("x"), Some(&Read::Whole));
        assert!(!reads.every_binding() && reads.locals().is_empty());
        // The locals are names of the bindings: an application may leave some of these out.
        let json = json!({"bindings": {"o": {}, "x": true}, "locals": ["o"]});
        let reads: Reads = serde_json::from_value(json.clone()).unwrap();
        assert!(reads.locals().iter().eq(["o"]));
        assert_eq!(serde_json::to_value(&reads).unwrap(), json);
        let given = r#"{"locals": ["y", "o", "o"], "bindings": {"o": {}, "x": true}}"#;
        assert_eq!(serde_json::from_str::<Reads>(given).unwrap(), reads);
        assert!(serde_json::from_str::<Reads>(r#"{"locals": {"o": true}}"#).is_err());
        assert!(serde_json::from_str::<Reads>(r#"{"input": false}"#).is_err());
        assert!(serde_json::from_str::<Reads>(r#"{"inputs": true}"#).is_err());
        // An array was taken for the fields in their order (0.40 #62).
        for refused in [json!([true, {"x": true}, true]), json!([]), json!(null)] {
            assert!(serde_json::from_str::<Reads>(&refused.to_string()).is_err());
            assert!(serde_json::from_value::<Reads>(refused).is_err());
        }
        let deep = format!(
            "{}{}",
            "{\"a\":".repeat(MAX_DEPTH + 2),
            "}".repeat(MAX_DEPTH + 2)
        );
        assert!(serde_json::from_str::<Read>(&deep).is_err());
    }

    #[test]
    fn cutting_keeps_what_is_read() {
        let read: Read = serde_json::from_value(json!({"a": {"b": true}, "c": {}})).unwrap();
        assert_eq!(
            read.cut(
                &json!({"z": 1, "a": [{"b": {"x": 1}, "y": 2}, [{"b": 3}], 4], "c": {"d": 1}})
            ),
            json!({"a": [{"b": {"x": 1}}, [{"b": 3}], 4], "c": {}})
        );
        assert_eq!(read.cut(&json!("s")), json!("s"));
    }

    #[test]
    fn union_merges_and_whole_absorbs() {
        let a: Reads =
            serde_json::from_value(json!({"input": {"a": {"b": true}}, "bindings": {"x": {}}}))
                .unwrap();
        let b: Reads = serde_json::from_value(
            json!({"input": {"a": {"c": true}, "d": true}, "bindings": {"x": true}, "everyBinding": true}),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(a.union(&b)).unwrap(),
            json!({
                "input": {"a": {"b": true, "c": true}, "d": true},
                "bindings": {"x": true},
                "everyBinding": true
            })
        );
        assert_eq!(a.union(&b), b.union(&a));
        assert_eq!(a.union(&a), a);

        // A local is one of the union where it is to each that reads it.
        let given = |bindings: JsonValue, locals: JsonValue| -> Reads {
            serde_json::from_value(json!({"bindings": bindings, "locals": locals})).unwrap()
        };
        let a = given(json!({"o": {}, "p": {}, "x": {}}), json!(["o", "p"]));
        let b = given(json!({"o": {}, "p": {}, "i": {}}), json!(["o", "i"]));
        assert!(a.union(&b).locals().iter().eq(["i", "o"]));
        assert_eq!(a.union(&b), b.union(&a));

        // A binding read in part by one is read whole where the other may read any binding.
        let c: Reads = serde_json::from_value(json!({"bindings": {"y": {}}})).unwrap();
        let eval = crate::Expression::compile("$eval('1')").unwrap().reads();
        assert_eq!(
            serde_json::to_value(c.union(&eval)).unwrap(),
            json!({"input": true, "bindings": {"y": true}, "everyBinding": true})
        );
        assert_eq!(c.union(&eval), eval.union(&c));
    }
}
