//! `cargo xtask stack-check`: recursion without the stack's guard.
//!
//! The rule "recursive code over syntax trees or values goes through
//! `jlens_core::stack::grow`" (AGENTS.md) used to be kept by review alone. This
//! reads the Rust of each crate in `crates/` with `syn`, builds the graph of the calls between
//! its functions, and fails on a cycle of calls none of whose functions calls `stack::grow` or
//! `above`, or a helper of theirs: a check that takes no argument (`stack_short()`),
//! or a function that takes a closure, does not call itself, and runs the closure under a guard
//! (`nest(depth, step)` calls `stack::grow(step)`) or gives it a check's answer
//! (`nested_drop`). A recursive walk that takes a visitor, as `Node::walk`, guards its own
//! recursion, not its callers'. A guard that answers, as `above`, guards nothing where its answer is
//! not read; and `exhausted`, which is always false where the stack grows, guards in wasm32 alone
//! (0.41 #21).
//!
//! A call reaches the functions of its crate that bear its name and that its form allows:
//! `f()` the free functions of its module (or of the module it was imported from), `m::f()` those
//! of `m`, `T::f()` the functions of `T`, `x.f()` the methods of `x`'s type when the check can
//! tell it (`self`, a field of it, a typed parameter or `let`, `T::new()`, a value of another
//! crate), else every method named `f`; a method called on a value of unknown type reaches no
//! helper of the guards. A value whose type is a generic parameter of the function reaches every
//! impl that has the method, as nothing tells what the parameter stands for; one of a type's
//! parameter, that of the crate's own traits, or of a name that the standard library's methods do
//! not have ([`STD_METHODS`]), as the type holds it where it is named. A type of another crate
//! reaches only the crate's trait impls on it. A clone, comparison, hash, text or serialization
//! of a collection ([`COLLECTIONS`], a slice, an array, a type of the crate with parameters)
//! reaches that of the types it holds. So a cycle can still be false (a method that calls a
//! method of the same name of a value whose type the check cannot tell); it is listed in
//! [`EXCEPTIONS`] with its reason, as is a true one whose depth is bounded otherwise (a syntax
//! tree the parser caps at 1,000 levels, a recursion of `jlens-regress` kept as upstream's). A
//! listed function counts as guarded; `path::*` lists the functions whose path starts with
//! `path`, such as those of a type or of a crate, and `module::<Type as *>` every impl of a type.
//! A listing nothing needs any more fails too. A method of the standard library's (`len`,
//! `insert`, `clone`, [`STD_METHODS`]) called on a value whose type the check cannot tell is
//! taken as the standard library's, so a recursion through it is not seen.
//!
//! Some calls are written as something else (0.41 #21). An operator is the method of its trait
//! ([`operator_method`]), and `Clone::clone(&a)` is `a.clone()`. `s.parse()`, `a.into()` and
//! `i.collect()` call the `from_str`, `from` and `from_iter` of the type that what they give goes to,
//! or of any where the check cannot tell it. A method that a type does not have is that of what it
//! derefs to, and one of an iterator's calls its `next`. `serde` calls the `deserialize` of the type
//! or the seed that a visitor asks it for, and the methods of the visitor it is given ([`VISITS`]).
//! A type alias is the type it names.
//!
//! Three more kinds of recursion show in no call (0.40 #9):
//!
//! - The impls the compiler writes: the drop of a type's fields, and the derived `Clone`,
//!   `PartialEq`, `PartialOrd`, `Ord`, `Hash`, `Debug`, `Default`, `Serialize` and `Deserialize`
//!   ([`DERIVED`]). Each is a function of the graph, named as
//!   the impl it stands for (`ast::<Node as Clone>::clone`), that calls the same method of the
//!   crate's types its fields hold, through the standard library's containers and type aliases:
//!   a type that holds itself makes a cycle. A drop or a clone does not follow a reference, a
//!   clone not an `Rc`, a default not what is empty at first, a serialization not a field `serde`
//!   skips; one serialized with a
//!   function of its own (`serialize_with`) reaches that function. A manual impl replaces the
//!   derived one, and its body is read as any other, but a manual `Drop` leaves the drop of the
//!   fields, which the compiler writes after it (0.40 #57).
//!   Types are told apart by name, merged across modules, so a type that holds another of the
//!   same name makes a false cycle.
//! - In the crates built for wasm32 ([`WASM`]), where `grow` stops nothing, a cycle that only
//!   `grow` (or a helper of it, such as `value::nest`) guards; `exhausted`, `above`, `short_at` and
//!   the others of [`GUARDS`] that stop there stop one, and so does a function that looks at the stack
//!   and by whose answer its callers stop, as `Visits::enter`: the check cannot tell that they do, so
//!   it is listed, as `looks: crate::path`, and must call one of those guards, itself or through what
//!   it calls. A cycle is listed as `wasm32: crate::path`, so that the listing leaves the check of the
//!   other targets: one function at a time, as a whole module listed hid the walks that overflowed the
//!   stack of Safari's workers (0.41 #13).
//! - In the libraries ([`LIBRARIES`]), what `serde_json` does to a `Value` by recursion
//!   ([`JsonUse`]), in a function that calls neither a guard nor what does the same without
//!   recursion: a clone, a comparison, a `drop(..)`, the text of one (`to_string`, `format!`), one
//!   made of another (`json!` around a value, `to_value`), one read to a type of the crate
//!   (`from_value`, which drops by recursion what it does not move, all of the value when it
//!   fails), and the same by a derived impl of a type that holds one (0.40 #57). They go through
//!   `jlens_core::{clone_json, drop_json, format_json, deserialize_json}`, or are listed as
//!   `json: crate::path` with what bounds the value. And a value the function owns that a `match`
//!   arm leaves unbound (`Some(_)`) with no `drop_json` in the arm, that a `let … else` refuses
//!   with none in its `else`, or that an `if let` on a value it makes does not match (0.40 #33):
//!   listed as `refuses: crate::path`, apart from the rest. A function given by its name
//!   (`.map(Value::from)`, `.for_each(drop)`) is read as a call to it.
//!
//! What the check cannot see, which review keeps, and the tests on threads of 128 and 256 KiB:
//!
//! - The drop of a value where it goes out of scope, on an early return (`?`) among others: that of
//!   a type that holds itself is a cycle of its own, that of a `Value` is not told.
//! - Calls through a closure or a function pointer that a value holds.
//! - What a macro of the crate writes, the code inside a macro whose arguments are not expressions,
//!   and the impls that a derive of another crate writes, but for `serde`'s: of its attributes, not
//!   `from`, `try_from`, `into` and `remote`.
//! - What another crate calls back otherwise than told above: the `cmp`, `eq` or `hash` of the key of
//!   a map, among others.
//! - A method of [`STD_METHODS`] on a value whose type the check cannot tell, as one given to a closure
//!   (`sort_by(|a, b| a.cmp(b))`) may be.
//! - Test code: items under `#[cfg(test)]` are left out of every reading, and so is the file of a
//!   module declared under one.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{
    Attribute, Expr, FnArg, GenericArgument, Generics, ImplItem, Item, Pat, PathArguments,
    ReceiverKind, Token, TraitItem, Type, TypeParamBound, UseTree,
};

/// The file of exceptions, beside this one's crate.
const EXCEPTIONS: &str = "xtask/stack-check.txt";

/// A function of `jlens_core::stack` that guards a recursive step.
struct Guard {
    name: &'static str,
    /// On a stack that grows.
    natively: bool,
    /// In wasm32, where a recursion has to stop.
    stops: bool,
}

impl Guard {
    /// Whether it tells of the stack, for its caller to stop by, rather than runs what it is given.
    fn answers(&self) -> bool {
        !matches!(self.name, "grow" | "grow_natively" | "drop_held")
    }
}

/// The functions of `jlens_core::stack` that guard a recursive step. `exhausted` and `serialized`
/// always answer that there is room on a stack that grows.
const GUARDS: [Guard; 8] = {
    const fn guard(name: &'static str, natively: bool, stops: bool) -> Guard {
        Guard {
            name,
            natively,
            stops,
        }
    }
    [
        guard("grow", true, false),
        guard("grow_natively", true, false),
        guard("exhausted", false, true),
        guard("above", true, true),
        guard("serialized", false, true),
        guard("drop_held", true, true),
        guard("short_at", false, true),
        guard("next_look", false, true),
    ]
};

/// The crates built for wasm32, where `grow` stops nothing: a recursion there stops only by a guard
/// that does ([`Guard::stops`]).
const WASM: [&str; 3] = ["jlens-core", "jlens-schema", "jlens-wasm"];

/// What starts the exceptions of the check for wasm32.
const WASM32: &str = "wasm32: ";

/// What starts the lines that name a function that looks at the stack for its callers in wasm32
/// ([`Crate::look`]).
const LOOKS: &str = "looks: ";

/// What starts the exceptions for what a function does with a `serde_json::Value`
/// ([`JsonUse`]), apart from the cycles of calls it is in.
const JSON: &str = "json: ";

/// What starts the exceptions for a `serde_json::Value` refused ([`JsonUse::Refuses`]).
const REFUSES: &str = "refuses: ";

/// The crates that run on their caller's threads, as small as 128 KiB, and whose
/// `serde_json::Value`s may be as deep as a result (1,000 levels): there what `serde_json` does
/// by recursion ([`JsonUse`]) goes through `drop_json` and the like. The CLI and the language
/// server run on threads of their own.
const LIBRARIES: [&str; 5] = [
    "jlens-capi",
    "jlens-core",
    "jlens-python",
    "jlens-schema",
    "jlens-wasm",
];

/// The traits whose derived impls (and the drop of a type's fields, which the compiler always
/// writes) follow the type's fields by recursion, with the method each calls on a field.
const DERIVED: [(&str, &str); 10] = [
    ("Drop", "drop"),
    ("Clone", "clone"),
    ("PartialEq", "eq"),
    ("PartialOrd", "partial_cmp"),
    ("Ord", "cmp"),
    ("Hash", "hash"),
    ("Debug", "fmt"),
    ("Default", "default"),
    ("Serialize", "serialize"),
    ("Deserialize", "deserialize"),
];

/// Those of [`DERIVED`] whose methods take no value of the type: they make one.
const MAKES: [&str; 2] = ["Default", "Deserialize"];

/// Types that hold one value of another and whose methods are reached through them, or after
/// one of [`TRANSPARENT`].
const WRAPPERS: [&str; 17] = [
    "Box",
    "Rc",
    "Arc",
    "Weak",
    "Option",
    "Result",
    "Mutex",
    "RwLock",
    "RefCell",
    "Cell",
    "OnceCell",
    "OnceLock",
    "LazyLock",
    "Cow",
    "Ref",
    "RefMut",
    "MutexGuard",
];

/// Collections of the standard library and of other crates (or of the crate, as `Map`), whose
/// clone, comparison, hash and serialization go through what they hold.
const COLLECTIONS: [&str; 12] = [
    "Vec",
    "VecDeque",
    "LinkedList",
    "BinaryHeap",
    "BTreeMap",
    "BTreeSet",
    "HashMap",
    "HashSet",
    "IndexMap",
    "IndexSet",
    "SmallVec",
    "Map",
];

/// Methods of a collection that move out one of the values it holds.
const TAKES_ONE: [&str; 6] = [
    "remove",
    "swap_remove",
    "shift_remove",
    "pop",
    "pop_front",
    "pop_back",
];

/// Methods of an iterator that give the same items, or some of them.
const SAME_ITEMS: [&str; 14] = [
    "into_iter",
    "by_ref",
    "rev",
    "skip",
    "take",
    "step_by",
    "chain",
    "cloned",
    "copied",
    "filter",
    "skip_while",
    "take_while",
    "inspect",
    "peekable",
];

/// Methods that call the closure they are given with an item of an iterator, or with what an
/// `Option` or a `Result` holds.
const GIVES_ITEM: [&str; 22] = [
    "map",
    "for_each",
    "try_for_each",
    "filter",
    "filter_map",
    "flat_map",
    "map_while",
    "skip_while",
    "take_while",
    "inspect",
    "any",
    "all",
    "find",
    "find_map",
    "position",
    "partition",
    "and_then",
    "is_some_and",
    "is_none_or",
    "is_ok_and",
    "map_or",
    "map_or_else",
];

/// Methods of a serializer that serialize the values they are given.
const SERIALIZES: [&str; 10] = [
    "serialize_element",
    "serialize_entry",
    "serialize_field",
    "serialize_key",
    "serialize_value",
    "serialize_some",
    "serialize_newtype_struct",
    "serialize_newtype_variant",
    "collect_seq",
    "collect_map",
];

/// Methods of `Debug`'s builders that show the values they are given.
const SHOWS: [&str; 5] = ["field", "entry", "entries", "key", "value"];

/// Methods of a visitor that a deserializer calls with what a value holds.
const VISITS: [&str; 5] = [
    "visit_seq",
    "visit_map",
    "visit_some",
    "visit_newtype_struct",
    "visit_enum",
];

/// Methods of what a deserializer gives a visitor that read a value of the type they are asked for.
const ASKS: [&str; 6] = [
    "next_element",
    "next_key",
    "next_value",
    "next_entry",
    "variant",
    "newtype_variant",
];

/// Macros that format their arguments.
const FORMATS: [&str; 9] = [
    "format",
    "format_args",
    "write",
    "writeln",
    "print",
    "println",
    "eprint",
    "eprintln",
    "panic",
];

/// Methods of [`DERIVED`] that a collection does through what it holds (`ne` through `eq`).
fn held_method(method: &str) -> Option<&'static str> {
    match method {
        "clone" | "to_owned" | "to_vec" | "cloned" => Some("clone"),
        "eq" | "ne" => Some("eq"),
        "partial_cmp" | "lt" | "le" | "gt" | "ge" => Some("partial_cmp"),
        "cmp" => Some("cmp"),
        "hash" => Some("hash"),
        "fmt" => Some("fmt"),
        "serialize" => Some("serialize"),
        _ => None,
    }
}

/// The method of what a list or a set holds that one of its own goes through, to find or to order.
fn item_method(method: &str) -> Option<&'static str> {
    match method {
        "contains" | "starts_with" | "ends_with" | "dedup" => Some("eq"),
        "sort" | "sort_unstable" | "binary_search" | "max" | "min" => Some("cmp"),
        _ => None,
    }
}

/// The function of the type a value is turned into that a method of the standard library calls.
fn turned_by(method: &str) -> Option<&'static str> {
    match method {
        "into" => Some("from"),
        "try_into" => Some("try_from"),
        "collect" => Some("from_iter"),
        "parse" => Some("from_str"),
        _ => None,
    }
}

/// The method that an operator calls: `eq` for `!=` too, and `partial_cmp` for the four orders.
fn operator_method(op: &syn::BinOp) -> Option<&'static str> {
    use syn::BinOp;
    Some(match op {
        BinOp::Eq(_) | BinOp::Ne(_) => "eq",
        BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_) => "partial_cmp",
        BinOp::Add(_) => "add",
        BinOp::Sub(_) => "sub",
        BinOp::Mul(_) => "mul",
        BinOp::Div(_) => "div",
        BinOp::Rem(_) => "rem",
        BinOp::BitXor(_) => "bitxor",
        BinOp::BitAnd(_) => "bitand",
        BinOp::BitOr(_) => "bitor",
        BinOp::Shl(_) => "shl",
        BinOp::Shr(_) => "shr",
        BinOp::AddAssign(_) => "add_assign",
        BinOp::SubAssign(_) => "sub_assign",
        BinOp::MulAssign(_) => "mul_assign",
        BinOp::DivAssign(_) => "div_assign",
        BinOp::RemAssign(_) => "rem_assign",
        BinOp::BitXorAssign(_) => "bitxor_assign",
        BinOp::BitAndAssign(_) => "bitand_assign",
        BinOp::BitOrAssign(_) => "bitor_assign",
        BinOp::ShlAssign(_) => "shl_assign",
        BinOp::ShrAssign(_) => "shr_assign",
        // `&&` and `||` are the language's.
        _ => return None,
    })
}

/// Methods that return the value they are called on, or the value a [`WRAPPERS`] holds.
const TRANSPARENT: [&str; 24] = [
    "clone",
    "cloned",
    "copied",
    "to_owned",
    "lock",
    "read",
    "write",
    "borrow",
    "borrow_mut",
    "as_ref",
    "as_mut",
    "as_deref",
    "as_deref_mut",
    "deref",
    "unwrap",
    "expect",
    "unwrap_or_else",
    "unwrap_or_default",
    "map_err",
    "ok_or",
    "ok_or_else",
    "upgrade",
    "try_borrow",
    "try_borrow_mut",
];

/// Methods of the standard library's collections, strings and common traits: called on a value
/// whose type the check cannot tell, they are taken as the standard library's, not as the
/// crate's methods of the same name.
const STD_METHODS: [&str; 50] = [
    "clone",
    "len",
    "is_empty",
    "insert",
    "push",
    "pop",
    "get",
    "get_mut",
    "remove",
    "contains",
    "contains_key",
    "extend",
    "collect",
    "take",
    "iter",
    "iter_mut",
    "into_iter",
    "next",
    "map",
    "hash",
    "eq",
    "cmp",
    "partial_cmp",
    "fmt",
    "into",
    "from",
    "as_str",
    "as_bytes",
    "to_string",
    "clear",
    "set",
    "entry",
    "keys",
    "values",
    "finish",
    "write",
    "filter",
    "filter_map",
    "flat_map",
    "find",
    "find_map",
    "any",
    "all",
    "position",
    "fold",
    "count",
    "sum",
    "for_each",
    "retain",
    "sort_by",
];

/// Runs the check; `explain` adds the calls that link each cycle.
pub fn run(explain: bool) -> Result<()> {
    let root = crate::root();
    let exceptions = read_exceptions(&root.join(EXCEPTIONS))?;
    let mut crates = Vec::new();
    for entry in fs::read_dir(root.join("crates"))? {
        let dir = entry?.path();
        let src = dir.join("src");
        if !src.join("lib.rs").is_file() && !src.join("main.rs").is_file() {
            continue;
        }
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let mut sources = Vec::new();
        for file in rust_files(&src)? {
            sources.push(Source {
                text: fs::read_to_string(&file)?,
                module: module_path(&src, &file),
                file: file.strip_prefix(&root).unwrap_or(&file).to_path_buf(),
            });
        }
        let mut krate = read_crate(sources)?;
        krate.look(&name, &exceptions);
        crates.push((name, krate));
    }
    crates.sort_by(|a, b| a.0.cmp(&b.0));
    let report = check(&crates, &exceptions, explain);
    if report.is_empty() {
        println!(
            "stack-check: no unguarded recursion in {} crates",
            crates.len()
        );
        return Ok(());
    }
    print!("{report}");
    bail!(
        "recursion without the stack's guard; guard it with jlens_core::stack (grow natively, and \
         exhausted, short_at or drop_held in wasm32), or list it in {EXCEPTIONS} with its reason"
    )
}

/// One file of a crate.
struct Source {
    file: PathBuf,
    /// The module it holds, such as `parser::lexer`.
    module: String,
    text: String,
}

/// The functions of a crate and the traits it declares.
#[derive(Debug, Default)]
struct Crate {
    functions: Vec<Function>,
    traits: BTreeSet<String>,
    /// The lines of [`LOOKS`] that name a function of it that does look at the stack.
    looks: BTreeSet<String>,
}

/// One function, method or associated function with a body.
#[derive(Debug)]
struct Function {
    /// Its path in its crate, such as `parser::Parser::expression` or
    /// `value::<Value as Debug>::fmt`.
    path: String,
    /// Its own name, by which calls reach it.
    name: String,
    /// The module it is declared in.
    module: String,
    /// Whether it is declared inside another function's body.
    nested: bool,
    /// The type of its `impl`, or the trait whose default method it is.
    owner: Option<String>,
    /// The trait of its `impl`.
    implements: Option<String>,
    kind: Kind,
    /// Whether its owner is a type of another crate.
    foreign: bool,
    /// The type it returns.
    returns: Ty,
    /// Whether it returns a reference, or a type that holds one.
    returns_ref: bool,
    /// Whether it takes `self`, so that a method call can reach it.
    has_self: bool,
    /// Whether it takes no argument, `self` included.
    no_inputs: bool,
    /// Whether its first parameter is of a generic type, whose methods it calls are those of the
    /// type it is given.
    generic_input: bool,
    /// Whether one of its parameters is a closure (`impl FnOnce`, or a generic `F: Fn`).
    takes_closure: bool,
    /// Whether it names a closure parameter inside the arguments of a guard, as `nest` runs
    /// `stack::grow(step)`; `Some(true)` when that guard is `exhausted` or `above`.
    wraps: Option<bool>,
    /// What the arguments of its calls of a closure parameter call, as `nested_drop` gives its
    /// closure `stack_short()`.
    gives: BTreeSet<Callee>,
    file: PathBuf,
    calls: BTreeSet<Callee>,
    /// Whether it calls one of [`GUARDS`].
    guarded: bool,
    /// Whether it calls `exhausted` or `above`, which stop a recursion in wasm32, where `grow`
    /// stops nothing.
    stops: bool,
    /// Whether the compiler writes it: a derived impl, or the drop of a type's fields.
    derived: bool,
    /// What it does with a `serde_json::Value` that recurses: [`JsonUse`].
    json: BTreeSet<JsonUse>,
    /// Whether it calls `drop_json`.
    drops_json: bool,
}

/// What a function does with a `serde_json::Value`, whose clone, comparison, serialization, drop
/// and conversion recurse. A guard elsewhere in the function, or around the call, does not stop
/// them: `grow` keeps 128 KiB, and a value of 1,000 levels takes more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum JsonUse {
    /// `value.clone()`, or a derived `Clone` of a type that holds one.
    Clones,
    /// `a == b`, or a derived `PartialEq` of a type that holds one.
    Compares,
    /// `value.to_string()`, `format!("{value}")`, `serde_json::to_string(value)`, a serializer
    /// given one, or a derived `Serialize` of a type that holds one.
    Writes,
    /// `json!({"value": value})` or `serde_json::to_value(value)`, which build a copy.
    Copies,
    /// `drop(value)`.
    Drops,
    /// The drop of a type's fields that hold one, with no `Drop` of the type's own that calls
    /// `drop_json`.
    Holds,
    /// `serde_json::to_value(..)`, whose result is dropped by recursion unless `drop_json`
    /// drops it.
    Converts,
    /// `serde_json::from_value(..)`, which drops its argument by recursion.
    Reads,
    /// `Value::deserialize(..)`, or a derived `Deserialize` of a type that holds one, which reads
    /// it by recursion, as deep as what it reads from.
    Takes,
    /// A value it owns, matched by a `_` or `..` of a `match` arm, refused by a `let … else`,
    /// or not matched by an `if let` on a value it makes: dropped by recursion where the match
    /// ends or the value goes out of scope, unless that arm (or the `else`) calls `drop_json`.
    Refuses,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Free,
    Inherent,
    TraitImpl,
    TraitDefault,
}

/// The type of a value, as far as the check can tell.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Ty {
    /// A type of the crate, or of the standard library, by its last name.
    Named(String),
    /// A type of another crate, by its last name.
    External(String),
    /// A generic parameter of a function.
    Bound,
    /// A generic parameter of a type, or of an impl or a trait: where the type is named, it holds what
    /// the parameter stands for ([`Ty::Holds`]).
    Param,
    /// `dyn Trait` or `impl Trait`.
    Trait(String),
    /// `serde_json::Value`, which clones, drops and serializes by recursion.
    Json,
    /// A collection ([`COLLECTIONS`], a slice or an array), the type its methods are of
    /// (`Named` or `External`), with the types it holds: its clone, comparison, hash and
    /// serialization are those of what it holds.
    Holds(Box<Ty>, Vec<Ty>),
    Unknown,
}

impl Callee {
    /// Whether it is of a type that the check cannot tell, or that a parameter stands for: it may
    /// reach any function of its name, so that it reaches no guard for sure.
    fn of_any_type(&self) -> bool {
        match self {
            Callee::Free(..) => false,
            Callee::Method(ty, _) | Callee::Assoc(ty, _) => {
                matches!(ty.base(), Ty::Unknown | Ty::Bound | Ty::Param)
            }
        }
    }
}

impl JsonUse {
    fn told(self) -> &'static str {
        match self {
            JsonUse::Clones => "clones a serde_json::Value by recursion (jlens_core::clone_json)",
            JsonUse::Compares => "compares serde_json::Values by recursion (jlens_core::json_eq)",
            JsonUse::Writes => {
                "writes a serde_json::Value by recursion (jlens_core::format_json, json::Deep)"
            }
            JsonUse::Copies => {
                "copies a serde_json::Value by recursion, with json! or serde_json::to_value \
                 (move it in)"
            }
            JsonUse::Drops => "drops a serde_json::Value by recursion (drop_json)",
            JsonUse::Holds => {
                "holds a serde_json::Value, which the drop of its fields drops by recursion \
                 (drop_json, in a Drop of the type's own)"
            }
            JsonUse::Converts => {
                "converts with serde_json::to_value and drops the result by recursion (drop_json)"
            }
            JsonUse::Takes => {
                "deserializes a serde_json::Value by recursion (a visitor that counts its levels, \
                 with deserialize_with)"
            }
            JsonUse::Reads => {
                "reads with serde_json::from_value, which drops the value by recursion \
                 (jlens_core::deserialize_json)"
            }
            JsonUse::Refuses => {
                "refuses a serde_json::Value it owns in a match arm, a let … else or an if let, \
                 and drops it by recursion (bind it and drop_json it)"
            }
        }
    }
}

impl Ty {
    fn named(name: &str) -> Ty {
        Ty::Named(name.to_owned())
    }

    /// A tuple, whose clone, comparison, hash and serialization are those of its members, as a
    /// collection's are.
    fn tuple(members: Vec<Ty>) -> Ty {
        Ty::Holds(Box::new(Ty::named("()")), members)
    }

    /// An iterator over items of type `item`.
    fn iterator(item: Ty) -> Ty {
        Ty::Holds(Box::new(Ty::named("Iterator")), vec![item])
    }

    /// What an iterator over a value of this type gives.
    fn item(&self) -> Ty {
        match self {
            Ty::Holds(base, held) => match held.as_slice() {
                [key, value] if **base != Ty::named("()") => {
                    Ty::tuple(vec![key.clone(), value.clone()])
                }
                held => held.last().cloned().unwrap_or(Ty::Unknown),
            },
            _ => Ty::Unknown,
        }
    }

    /// Whether it is, or a collection of it holds, a `serde_json::Value`.
    fn holds_json(&self) -> bool {
        let mut held = Vec::new();
        self.held(&mut held);
        *self == Ty::Json || held.contains(&Ty::Json)
    }

    /// The type whose methods a call on a value of this type reaches.
    fn base(&self) -> &Ty {
        match self {
            Ty::Holds(base, _) => base,
            ty => ty,
        }
    }

    /// This type, returned by a function of one that holds `held`, where a parameter of that one
    /// stands for what it holds.
    fn given(&self, held: &[Ty]) -> Ty {
        match (self, held) {
            (Ty::Param, [one]) => one.clone(),
            (Ty::Param, [_, ..]) => Ty::Unknown,
            (Ty::Holds(base, of), _) => {
                Ty::Holds(base.clone(), of.iter().map(|ty| ty.given(held)).collect())
            }
            _ => self.clone(),
        }
    }

    /// The types a collection holds, through the collections it holds; none for another type.
    fn held(&self, out: &mut Vec<Ty>) {
        if let Ty::Holds(_, held) = self {
            for ty in held {
                match ty {
                    Ty::Holds(..) => ty.held(out),
                    ty => out.push(ty.clone()),
                }
            }
        }
    }
}

/// The modules a call of a free function can reach.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Scope {
    /// Any module, from the module of a file that imports with `*`.
    Glob(String),
    Exactly(String),
    /// The module or one inside it, which may re-export it.
    Within(String),
}

impl Scope {
    /// Whether `f` is declared in it. A function declared in another's body is called from its
    /// module only.
    fn covers(&self, f: &Function) -> bool {
        match self {
            Scope::Glob(m) => !f.nested || f.module == *m,
            Scope::Exactly(m) => f.module == *m,
            Scope::Within(m) if f.nested => f.module == *m,
            Scope::Within(m) => {
                m.is_empty() || f.module == *m || f.module.starts_with(&format!("{m}::"))
            }
        }
    }
}

/// What a call can reach.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Callee {
    /// `f()` or `m::f()`: a free function.
    Free(Scope, String),
    /// `x.f()`: a method of `x`'s type.
    Method(Ty, String),
    /// `T::f()`: an associated function of `T`.
    Assoc(Ty, String),
}

impl Crate {
    /// Marks as guarded the functions that call a helper of the guards: those for which
    /// `helper` gives whether a recursion through them stops (in wasm32). A method called on a
    /// value whose type the check cannot tell reaches no helper: a recursive method of the same
    /// name would pass for guarded.
    fn guard_calls(&mut self, helpers: &[Option<bool>]) {
        let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, f) in self.functions.iter().enumerate() {
            if helpers[i].is_some() {
                by_name.entry(&f.name).or_default().push(i);
            }
        }
        // Each function that calls a helper, and whether one it calls stops a recursion.
        let this = &*self;
        let mut calling = Vec::new();
        for (i, f) in this.functions.iter().enumerate() {
            let mut reached = false;
            let mut stops = false;
            for callee in &f.calls {
                let (Callee::Free(_, name) | Callee::Method(_, name) | Callee::Assoc(_, name)) =
                    callee;
                if callee.of_any_type() {
                    continue;
                }
                for &h in by_name.get(name.as_str()).into_iter().flatten() {
                    if h != i && this.reaches(callee, &this.functions[h]) {
                        reached = true;
                        stops |= helpers[h] == Some(true);
                    }
                }
            }
            if reached {
                calling.push((i, stops));
            }
        }
        for (i, stops) in calling {
            self.functions[i].guarded = true;
            self.functions[i].stops |= stops;
        }
    }

    /// Has a recursion through the functions that `exceptions` lists as [`LOOKS`] stop in wasm32,
    /// those that do look at the stack, themselves or through what they call.
    fn look(&mut self, name: &str, exceptions: &BTreeMap<String, String>) {
        let listed: Vec<Option<String>> = self
            .functions
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let key = format!("{LOOKS}{name}::{}", f.path);
                (exceptions.contains_key(&key) && self.reaches_stop(i)).then_some(key)
            })
            .collect();
        let looking: Vec<usize> = (0..self.functions.len())
            .filter(|&i| {
                self.functions[i].calls.iter().any(|callee| {
                    !callee.of_any_type()
                        && (self.functions.iter().zip(&listed))
                            .any(|(f, listed)| listed.is_some() && self.reaches(callee, f))
                })
            })
            .collect();
        for i in looking {
            self.functions[i].stops = true;
        }
        self.looks = listed.into_iter().flatten().collect();
    }

    /// Whether function `from` calls a guard that stops in wasm32, itself or through what it calls.
    fn reaches_stop(&self, from: usize) -> bool {
        let mut seen = BTreeSet::from([from]);
        let mut pending = vec![from];
        while let Some(i) = pending.pop() {
            if self.functions[i].stops {
                return true;
            }
            for callee in &self.functions[i].calls {
                if callee.of_any_type() {
                    continue;
                }
                for (j, f) in self.functions.iter().enumerate() {
                    if self.reaches(callee, f) && seen.insert(j) {
                        pending.push(j);
                    }
                }
            }
        }
        false
    }

    /// The helpers that run a closure under a guard, each with whether a recursion through it
    /// stops: a function that takes a closure and does not call itself, and that names the
    /// closure inside a guard's arguments (`stack::grow(step)`) or gives it what a check of
    /// `checks` answers (`drop(stack_short())`). A recursive walk that takes a visitor, as
    /// `Node::walk`, guards its own recursion, not its callers'.
    fn wrappers(&self, checks: &[Option<bool>]) -> Vec<Option<bool>> {
        self.functions
            .iter()
            .map(|f| {
                if !f.takes_closure || f.calls.iter().any(|c| self.reaches(c, f)) {
                    return None;
                }
                let given = f.gives.iter().find_map(|c| {
                    self.functions
                        .iter()
                        .zip(checks)
                        .filter(|(g, check)| check.is_some() && self.reaches(c, g))
                        .map(|(_, check)| *check == Some(true))
                        .reduce(|a, b| a && b)
                });
                match (f.wraps, given) {
                    (None, None) => None,
                    (a, b) => Some(a.unwrap_or(false) || b.unwrap_or(false)),
                }
            })
            .collect()
    }

    /// Whether `callee` can be a call of `f`.
    fn reaches(&self, callee: &Callee, f: &Function) -> bool {
        let (ty, name, method) = match callee {
            Callee::Free(scope, name) => {
                return f.kind == Kind::Free && f.name == *name && scope.covers(f);
            }
            Callee::Method(ty, name) => (ty, name, true),
            Callee::Assoc(ty, name) => (ty, name, false),
        };
        if f.name != *name || f.kind == Kind::Free || (method && !f.has_self) {
            return false;
        }
        let of_trait = |t: &String| {
            f.implements.as_ref() == Some(t)
                || (f.kind == Kind::TraitDefault && f.owner.as_ref() == Some(t))
        };
        match ty.base() {
            // `base` takes the collection's own type.
            Ty::Holds(..) => false,
            Ty::Unknown => !(method && STD_METHODS.contains(&name.as_str())),
            // Nothing names what a function's parameter stands for where it is called.
            Ty::Bound => f.kind != Kind::Inherent,
            Ty::Param => {
                let t = f.implements.as_ref().or(f.owner.as_ref());
                f.kind != Kind::Inherent
                    && (t.is_some_and(|t| self.traits.contains(t))
                        || !(method && STD_METHODS.contains(&name.as_str())))
            }
            Ty::Trait(t) => of_trait(t),
            Ty::Named(t) if self.traits.contains(t) => of_trait(t),
            Ty::Named(t) => {
                (f.owner.as_ref() == Some(t) && !f.foreign) || f.kind == Kind::TraitDefault
            }
            Ty::External(t) => {
                (f.kind == Kind::TraitImpl && f.foreign && f.owner.as_ref() == Some(t))
                    || f.kind == Kind::TraitDefault
            }
            Ty::Json => {
                (f.kind == Kind::TraitImpl && f.foreign && f.owner.as_deref() == Some("Value"))
                    || f.kind == Kind::TraitDefault
            }
        }
    }
}

/// The cycles of calls left unguarded and the stale exceptions, as text; empty when none.
fn check(
    crates: &[(String, Crate)],
    exceptions: &BTreeMap<String, String>,
    explain: bool,
) -> String {
    let mut report = String::new();
    let mut used = BTreeSet::new();
    for (name, krate) in crates {
        used.extend(krate.looks.iter().cloned());
        let functions = &krate.functions;
        let listed = |f: &Function| exception(exceptions, name, f);
        // Which listed functions are in a cycle at all, for the stale entries.
        for cycle in cycles(krate, |f| f.guarded) {
            used.extend(cycle.into_iter().filter_map(|i| listed(&functions[i])));
        }
        let mut print = |title: &str, cycle: &[usize]| {
            report.push_str(&format!("{name}: {title}:\n"));
            for &i in cycle {
                let f = &functions[i];
                let derived = if f.derived { ", derived" } else { "" };
                report.push_str(&format!("  {} ({}{derived})\n", f.path, f.file.display()));
                if !explain {
                    continue;
                }
                for callee in &f.calls {
                    let to: Vec<&str> = cycle
                        .iter()
                        .filter(|&&j| krate.reaches(callee, &functions[j]))
                        .map(|&j| functions[j].path.as_str())
                        .collect();
                    if !to.is_empty() {
                        report.push_str(&format!("    {callee:?} -> {}\n", to.join(", ")));
                    }
                }
            }
        };
        for cycle in cycles(krate, |f| f.guarded || listed(f).is_some()) {
            print("a cycle of calls without a guard", &cycle);
        }
        if WASM.contains(&name.as_str()) {
            // Listed as `wasm32: path`, so that the listing does not hide the cycle from the
            // check above if its guard goes.
            let listed = |f: &Function| {
                exception(exceptions, &format!("{WASM32}{name}"), f).or_else(|| listed(f))
            };
            for cycle in cycles(krate, |f| f.stops) {
                used.extend(cycle.into_iter().filter_map(|i| listed(&functions[i])));
            }
            // A cycle with no guard at all was told above.
            for cycle in cycles(krate, |f| f.stops || listed(f).is_some()) {
                if cycle.iter().any(|&i| functions[i].guarded) {
                    print(
                        "a cycle of calls that only stack::grow guards, which stops nothing in \
                         wasm32 (stop it with stack::exhausted, short_at or drop_held)",
                        &cycle,
                    );
                }
            }
        }
        if LIBRARIES.contains(&name.as_str()) {
            for f in functions {
                let dropped = |u| f.drops_json && matches!(u, JsonUse::Converts | JsonUse::Holds);
                for &u in f.json.iter().filter(|&&u| !dropped(u)) {
                    // Listed as `json: path`, and a refusal as `refuses: path`: the one does not
                    // hide the other, nor a cycle.
                    let kind = match u {
                        JsonUse::Refuses => REFUSES,
                        _ => JSON,
                    };
                    if let Some(key) = exception(exceptions, &format!("{kind}{name}"), f) {
                        used.insert(key);
                        continue;
                    }
                    report.push_str(&format!(
                        "{name}: {} ({}) {}\n",
                        f.path,
                        f.file.display(),
                        u.told()
                    ));
                }
            }
        }
    }
    for key in exceptions.keys() {
        if !used.contains(key) {
            let why = match key.starts_with(LOOKS) {
                true => "names no function that looks at the stack; correct or remove it",
                false => "is told of no longer (in no unguarded cycle); remove it",
            };
            report.push_str(&format!("{EXCEPTIONS}: {key} {why}\n"));
        }
    }
    report
}

/// The exception that lists `f`: its path, or a prefix of it followed by `::*`.
fn exception(exceptions: &BTreeMap<String, String>, krate: &str, f: &Function) -> Option<String> {
    let own = format!("{krate}::{}", f.path);
    if exceptions.contains_key(&own) {
        return Some(own);
    }
    if let Some((of_type, _)) = own.split_once(" as ") {
        let all = format!("{of_type} as *>");
        if exceptions.contains_key(&all) {
            return Some(all);
        }
    }
    let mut prefix = own.as_str();
    while let Some((shorter, _)) = prefix.rsplit_once("::") {
        let all = format!("{shorter}::*");
        if exceptions.contains_key(&all) {
            return Some(all);
        }
        prefix = shorter;
    }
    None
}

/// The cycles of calls among the functions not `cut`: the strongly connected components of more
/// than one function, and the functions that call themselves. Each is sorted by path.
fn cycles(krate: &Crate, cut: impl Fn(&Function) -> bool) -> Vec<Vec<usize>> {
    let functions = &krate.functions;
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, f) in functions.iter().enumerate() {
        if !cut(f) {
            by_name.entry(&f.name).or_default().push(i);
        }
    }
    let edges: Vec<Vec<usize>> = functions
        .iter()
        .map(|f| {
            if cut(f) {
                return Vec::new();
            }
            let mut to = BTreeSet::new();
            for callee in &f.calls {
                let (Callee::Free(_, name) | Callee::Method(_, name) | Callee::Assoc(_, name)) =
                    callee;
                for &i in by_name.get(name.as_str()).into_iter().flatten() {
                    if krate.reaches(callee, &functions[i]) {
                        to.insert(i);
                    }
                }
            }
            to.into_iter().collect()
        })
        .collect();
    let mut found: Vec<Vec<usize>> = components(&edges)
        .into_iter()
        .filter(|c| c.len() > 1 || edges[c[0]].contains(&c[0]))
        .map(|mut c| {
            c.sort_by(|&a, &b| functions[a].path.cmp(&functions[b].path));
            c
        })
        .collect();
    found.sort_by(|a, b| functions[a[0]].path.cmp(&functions[b[0]].path));
    found
}

/// Tarjan's strongly connected components, without recursion.
fn components(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let n = edges.len();
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0; n];
    let mut on_stack = vec![false; n];
    let mut stack = Vec::new();
    let mut next = 0;
    let mut result = Vec::new();
    for start in 0..n {
        if index[start] != UNSEEN {
            continue;
        }
        // (node, the next of its edges to follow)
        let mut work = vec![(start, 0)];
        index[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (v, ref mut edge)) = work.last_mut() {
            if let Some(&w) = edges[v].get(*edge) {
                *edge += 1;
                if index[w] == UNSEEN {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut component = Vec::new();
                loop {
                    let w = stack.pop().unwrap();
                    on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                result.push(component);
            }
        }
    }
    result
}

/// The `.rs` files under `dir`, sorted.
fn rust_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// The module a file of `src` holds, such as `parser::lexer` (empty for the crate's root).
fn module_path(src: &Path, file: &Path) -> String {
    let relative = file.strip_prefix(src).unwrap_or(file).with_extension("");
    let mut parts: Vec<String> = relative
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if matches!(
        parts.last().map(String::as_str),
        Some("mod" | "lib" | "main")
    ) {
        parts.pop();
    }
    parts.join("::")
}

/// The fields of structs or variants, by name: `0`, `1` those of a tuple.
type Fields = BTreeMap<String, BTreeMap<String, Ty>>;

/// What the files of a crate declare, for resolving names.
#[derive(Default)]
struct Declarations {
    /// The paths of its modules, the root's empty.
    modules: BTreeSet<String>,
    traits: BTreeSet<String>,
    /// The modules that declare a struct or an enum of each name.
    types: BTreeMap<String, BTreeSet<String>>,
    /// The type aliases of each name.
    aliases: BTreeMap<String, Vec<Alias>>,
    /// The type that each of its types derefs to: `Deref::Target`.
    targets: BTreeMap<String, Ty>,
    /// The names each of its files imports.
    imports: Vec<Imports>,
    /// The fields of each struct, by the struct's name (structs of the same name merged).
    fields: Fields,
    /// The fields of each variant, by its enum's name, `::` and its own.
    variants: Fields,
    /// The functions that return a reference, as [`Declarations::returns`] names them.
    borrows: BTreeSet<(Option<String>, String)>,
    /// The type each function returns, by its owner of the crate (none for a free function) and
    /// its name; `Unknown` when several differ.
    returns: BTreeMap<(Option<String>, String), Ty>,
}

impl Declarations {
    /// The module a path that starts with `prefix` names, from `current`, if it is the crate's.
    fn module(&self, prefix: &[String], current: &str) -> Option<String> {
        let (first, rest) = prefix.split_first()?;
        let mut module = match first.as_str() {
            "crate" => String::new(),
            "self" => current.to_owned(),
            "super" => parent(current),
            name if self.modules.contains(&join(current, name)) => join(current, name),
            name if self.modules.contains(name) => name.to_owned(),
            _ => return None,
        };
        for segment in rest {
            module = match segment.as_str() {
                "super" => parent(&module),
                name => join(&module, name),
            };
        }
        Some(module)
    }

    /// The alias `name` of `module`; where `imported` from it, which may re-export another's, the only
    /// one of a name that no type of the crate has.
    fn alias(&self, module: &str, name: &str, imported: bool) -> Option<&Alias> {
        let all = self.aliases.get(name)?;
        match (all.iter().find(|a| a.module == module), all.as_slice()) {
            (Some(alias), _) => Some(alias),
            (None, [alias]) if imported && !self.types.contains_key(name) => Some(alias),
            _ => None,
        }
    }

    /// The first of `owner` and the types it derefs to for which `found` gives something.
    fn through<T>(&self, owner: &str, found: impl Fn(&str) -> Option<T>) -> Option<T> {
        let mut owner = owner;
        // More types than any derefs through.
        for _ in 0..8 {
            if let Some(found) = found(owner) {
                return Some(found);
            }
            match self.targets.get(owner)?.base() {
                Ty::Named(target) => owner = target,
                _ => return None,
            }
        }
        None
    }

    /// The type of a field of `owner`, or of what it derefs to.
    fn field(&self, owner: &str, member: &str) -> Ty {
        let found = self.through(owner, |owner| self.fields.get(owner)?.get(member).cloned());
        found.unwrap_or(Ty::Unknown)
    }
}

fn parent(module: &str) -> String {
    module
        .rsplit_once("::")
        .map_or_else(String::new, |(parent, _)| parent.to_owned())
}

/// The names a file imports.
#[derive(Default)]
struct Imports {
    /// From the crate: the name used, and the item's module and own name.
    local: BTreeMap<String, (String, String)>,
    /// From other crates.
    external: BTreeSet<String>,
    /// Whether it imports with `*`.
    globs: bool,
    /// The modules of the crate that it imports so.
    whole: BTreeSet<String>,
    /// The names it gives `serde_json::Value`.
    json: BTreeSet<String>,
}

/// The modules in files of their own that `items`, of the module `scope`, declare as test code.
fn test_modules(items: &[Item], scope: &str, out: &mut Vec<String>) {
    for item in items {
        let Item::Mod(m) = item else { continue };
        let module = join(scope, &m.ident.to_string());
        match &m.content {
            None if is_test(&m.attrs) => out.push(module),
            Some((_, items)) if !is_test(&m.attrs) => test_modules(items, &module, out),
            _ => {}
        }
    }
}

/// Reads the functions of a crate.
fn read_crate(sources: Vec<Source>) -> Result<Crate> {
    let mut read = Vec::new();
    for source in sources {
        let file = syn::parse_file(&source.text)
            .with_context(|| format!("reading {}", source.file.display()))?;
        read.push((source, file));
    }
    let mut tests = Vec::new();
    for (source, file) in &read {
        test_modules(&file.items, &source.module, &mut tests);
    }
    // The files of those modules, and of the modules inside them.
    read.retain(|(source, _)| {
        let mut inside = tests
            .iter()
            .filter_map(|t| source.module.strip_prefix(&**t));
        !inside.any(|rest| rest.is_empty() || rest.starts_with("::"))
    });
    let (sources, files): (Vec<Source>, Vec<syn::File>) = read.into_iter().unzip();
    let mut declared = Declarations::default();
    declared.modules.insert(String::new());
    for (i, (source, file)) in sources.iter().zip(&files).enumerate() {
        let mut module = String::new();
        for segment in source.module.split("::").filter(|s| !s.is_empty()) {
            module = join(&module, segment);
            declared.modules.insert(module.clone());
        }
        declarations(&file.items, &source.module, i, &mut declared);
    }
    declared.imports = sources
        .iter()
        .zip(&files)
        .map(|(source, file)| {
            let mut imports = Imports::default();
            uses(&file.items, &source.module, &declared, &mut imports);
            imports
        })
        .collect();
    let mut targets = BTreeMap::new();
    for (i, (source, file)) in sources.iter().zip(&files).enumerate() {
        deref_targets(&file.items, &source.module, i, &declared, &mut targets);
    }
    declared.targets = targets;
    for (i, (source, file)) in sources.iter().zip(&files).enumerate() {
        let (mut fields, mut variants) = (Fields::new(), Fields::new());
        let mut out = (&mut fields, &mut variants);
        declared_fields(&file.items, &source.module, i, &declared, &mut out);
        for (name, f) in fields {
            declared.fields.entry(name).or_default().extend(f);
        }
        for (name, f) in variants {
            declared.variants.entry(name).or_default().extend(f);
        }
    }
    // Twice: the first reading gives the types the functions return, which the second uses.
    let mut krate = Crate::default();
    for pass in 0..2 {
        krate.functions.clear();
        for (i, (source, file)) in sources.iter().zip(&files).enumerate() {
            let mut collector = Collector {
                declared: &declared,
                source: i,
                file: &source.file,
                out: &mut krate.functions,
            };
            let at = At {
                scope: source.module.clone(),
                module: source.module.clone(),
                nested: false,
            };
            collector.items(&file.items, &at, &BTreeMap::new());
        }
        if pass == 0 {
            for f in krate.functions.iter().filter(|f| !f.foreign) {
                let key = (f.owner.clone(), f.name.clone());
                let returns = declared.returns.entry(key).or_insert(f.returns.clone());
                if *returns != f.returns {
                    *returns = Ty::Unknown;
                }
                if f.returns_ref {
                    declared.borrows.insert((f.owner.clone(), f.name.clone()));
                }
            }
        }
    }
    derived_impls(&sources, &files, &declared, &mut krate.functions);
    krate.traits = declared.traits;
    // Helpers of the guards count as guards: first a check without arguments, such as
    // `stack_short()`, then a function that runs a closure under a guard, such as
    // `nest(depth, || ..)`.
    let checks: Vec<Option<bool>> = krate
        .functions
        .iter()
        .map(|f| (f.guarded && f.no_inputs && !f.takes_closure).then_some(f.stops))
        .collect();
    krate.guard_calls(&checks);
    let wrappers = krate.wrappers(&checks);
    krate.guard_calls(&wrappers);
    Ok(krate)
}

/// A struct or enum of a crate, for the impls the compiler writes for it.
struct TypeDecl<'a> {
    module: String,
    name: String,
    file: &'a Path,
    /// The source whose imports name its fields' types.
    source: usize,
    derives: BTreeSet<String>,
    /// Whether it is an enum, whose derived `Default` makes a variant with no field.
    variants: bool,
    /// The types of its fields, each with how `serde` serializes and deserializes it.
    fields: Vec<(&'a Type, [Serialized; 2])>,
}

/// How a derived `Serialize`, or `Deserialize`, serializes a field, or deserializes it.
#[derive(Debug, Clone, PartialEq)]
enum Serialized {
    /// By its type's impl.
    Itself,
    /// Not at all: `skip`, `skip_serializing`, `skip_deserializing`.
    Skipped,
    /// By this function: `serialize_with` or `deserialize_with`, or that of the module `with`
    /// names.
    By(String),
}

/// A type alias of a crate, which stands for the type it names.
struct Alias {
    module: String,
    /// The source whose imports name what is in its type.
    source: usize,
    /// The names of its type parameters.
    params: Vec<String>,
    ty: Type,
}

/// Adds the impls the compiler writes, as functions: the drop of each type's fields, and each
/// impl of [`DERIVED`] a type derives. Each calls the same method of the crate's types its fields
/// hold, through the containers of the standard library and of other crates. The fields of a type
/// with a `Drop` of its own drop after it, so those calls are added to that impl's. A field that
/// `serde` serializes with a function of the crate is serialized through it: the impl calls the
/// function, and the function, when it is generic over its value, the field's types.
fn derived_impls<'a>(
    sources: &'a [Source],
    files: &'a [syn::File],
    declared: &Declarations,
    functions: &mut Vec<Function>,
) {
    let mut types = Vec::new();
    for (i, (source, file)) in sources.iter().zip(files).enumerate() {
        type_decls(&file.items, &source.module, i, &source.file, &mut types);
    }
    let own: BTreeSet<&str> = types.iter().map(|t| t.name.as_str()).collect();
    // Names that two types bear, whose impls are told apart by their modules.
    let mut seen = BTreeSet::new();
    let shared: BTreeSet<&str> = types
        .iter()
        .map(|t| t.name.as_str())
        .filter(|&n| !seen.insert(n))
        .collect();
    // What the functions named by `serialize_with` serialize.
    let mut by_function: Vec<(Callee, Callee)> = Vec::new();
    for t in &types {
        let names = Names {
            declared,
            source: t.source,
            module: t.module.clone(),
            self_ty: Ty::Named(t.name.clone()),
            generics: BTreeMap::new(),
            given: BTreeMap::new(),
            within: 0,
        };
        for (implements, method) in DERIVED {
            if implements != "Drop" && !t.derives.contains(implements) {
                continue;
            }
            let held = Held {
                own: &own,
                implements,
            };
            let mut found = BTreeSet::new();
            let mut calls = BTreeSet::new();
            let none = implements == "Default" && t.variants;
            for (ty, [serialized, deserialized]) in t.fields.iter().filter(|_| !none) {
                let mut of_field = BTreeSet::new();
                held.types(ty, &names, &mut BTreeSet::new(), &mut of_field);
                let by = match implements {
                    "Serialize" => serialized,
                    "Deserialize" => deserialized,
                    _ => &Serialized::Itself,
                };
                match by {
                    Serialized::Skipped => {}
                    Serialized::By(function) => {
                        let callee = syn::parse_str::<syn::Path>(function)
                            .ok()
                            .and_then(|path| names.callee(&path));
                        if let Some(callee) = callee {
                            // A function that deserializes is generic over what it reads from.
                            if implements == "Serialize" {
                                by_function.extend(
                                    of_field.into_iter().map(|ty| {
                                        (callee.clone(), Callee::Method(ty, method.into()))
                                    }),
                                );
                            }
                            calls.insert(callee);
                        }
                    }
                    Serialized::Itself => found.extend(of_field),
                }
            }
            let mut json = BTreeSet::new();
            if found.contains(&Ty::Json) {
                json.extend(match implements {
                    "Drop" => Some(JsonUse::Holds),
                    "Clone" => Some(JsonUse::Clones),
                    "PartialEq" => Some(JsonUse::Compares),
                    "Serialize" | "Debug" => Some(JsonUse::Writes),
                    "Deserialize" => Some(JsonUse::Takes),
                    _ => None,
                });
            }
            let makes = MAKES.contains(&implements);
            calls.extend(found.into_iter().map(|ty| match makes {
                true => Callee::Assoc(ty, method.to_owned()),
                false => Callee::Method(ty, method.to_owned()),
            }));
            // The check reads the body of an impl of the type's own as any other's.
            let mut manual = false;
            for f in functions.iter_mut().filter(|f| {
                f.owner.as_deref() == Some(t.name.as_str())
                    && f.implements.as_deref() == Some(implements)
                    && !f.foreign
                    && (f.module == t.module || !shared.contains(t.name.as_str()))
            }) {
                manual = true;
                if implements == "Drop" {
                    f.calls.extend(calls.iter().cloned());
                    f.json.extend(json.iter().copied());
                }
            }
            if manual {
                continue;
            }
            functions.push(Function {
                path: join(
                    &t.module,
                    &format!("<{} as {implements}>::{method}", t.name),
                ),
                name: method.to_owned(),
                module: t.module.clone(),
                nested: false,
                owner: Some(t.name.clone()),
                implements: Some(implements.to_owned()),
                kind: Kind::TraitImpl,
                foreign: false,
                returns: Ty::Unknown,
                returns_ref: false,
                has_self: !makes,
                no_inputs: false,
                generic_input: false,
                takes_closure: false,
                wraps: None,
                gives: BTreeSet::new(),
                file: t.file.to_path_buf(),
                calls,
                guarded: false,
                stops: false,
                derived: true,
                json,
                drops_json: false,
            });
        }
    }
    for (function, callee) in by_function {
        for f in functions.iter_mut() {
            // One that names its value's type is read as any other.
            if f.kind == Kind::Free && f.generic_input && names_function(&function, f) {
                f.calls.insert(callee.clone());
            }
        }
    }
}

/// How the attributes of a field, or of a variant, have a derived `Serialize` serialize it, and
/// a derived `Deserialize` deserialize it.
fn serialized(attrs: &[Attribute]) -> [Serialized; 2] {
    ["serialize", "deserialize"].map(|way| by_attributes(attrs, way))
}

fn by_attributes(attrs: &[Attribute], way: &str) -> Serialized {
    // `skip_serializing`, `serialize_with`.
    let skipping = format!("skip_{}ing", way.trim_end_matches('e'));
    let with = format!("{way}_with");
    let mut found = Serialized::Itself;
    for attr in attrs.iter().filter(|a| a.path().is_ident("serde")) {
        // An argument this does not read (`rename(serialize = "…")`) ends the attribute's.
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") || meta.path.is_ident(&skipping) {
                found = Serialized::Skipped;
            } else if meta.input.peek(Token![=]) {
                let value: Expr = meta.value()?.parse()?;
                if let Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(name),
                    ..
                }) = value
                {
                    if meta.path.is_ident(&with) {
                        found = Serialized::By(name.value());
                    } else if meta.path.is_ident("with") {
                        found = Serialized::By(format!("{}::{way}", name.value()));
                    }
                }
            } else if meta.input.peek(syn::token::Paren) {
                let content;
                syn::parenthesized!(content in meta.input);
                while !content.is_empty() {
                    content.step(|cursor| {
                        let rest = cursor.token_tree().map(|(_, rest)| rest);
                        rest.map(|rest| ((), rest))
                            .ok_or_else(|| cursor.error("an argument"))
                    })?;
                }
            }
            Ok(())
        });
    }
    found
}

/// Whether `callee`, a free function an attribute names, is `f`.
fn names_function(callee: &Callee, f: &Function) -> bool {
    matches!(callee, Callee::Free(scope, name) if f.name == *name && scope.covers(f))
}

fn type_decls<'a>(
    items: &'a [Item],
    module: &str,
    source: usize,
    file: &'a Path,
    types: &mut Vec<TypeDecl<'a>>,
) {
    for item in items {
        let (attrs, ident, fields): (_, _, Vec<(&Type, [Serialized; 2])>) = match item {
            Item::Struct(s) if !is_test(&s.attrs) => (
                &s.attrs,
                &s.ident,
                s.fields
                    .iter()
                    .map(|f| (&f.ty, serialized(&f.attrs)))
                    .collect(),
            ),
            Item::Enum(e) if !is_test(&e.attrs) => (
                &e.attrs,
                &e.ident,
                e.variants
                    .iter()
                    .flat_map(|v| {
                        let all = serialized(&v.attrs);
                        v.fields.iter().map(move |f| {
                            let mut own = serialized(&f.attrs);
                            for (own, all) in own.iter_mut().zip(&all) {
                                if *all != Serialized::Itself {
                                    own.clone_from(all);
                                }
                            }
                            (&f.ty, own)
                        })
                    })
                    .collect(),
            ),
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let inner = join(module, &m.ident.to_string());
                    type_decls(items, &inner, source, file, types);
                }
                continue;
            }
            _ => continue,
        };
        let mut derives = BTreeSet::new();
        for attr in attrs.iter().filter(|a| a.path().is_ident("derive")) {
            if let Ok(paths) =
                attr.parse_args_with(Punctuated::<syn::Path, Token![,]>::parse_terminated)
            {
                derives.extend(paths.iter().map(last_segment));
            }
        }
        types.push(TypeDecl {
            module: module.to_owned(),
            name: ident.to_string(),
            file,
            source,
            derives,
            variants: matches!(item, Item::Enum(_)),
            fields,
        });
    }
}

/// Finds the crate's types a field's type holds, for an impl of a trait.
struct Held<'a> {
    own: &'a BTreeSet<&'a str>,
    /// The trait.
    implements: &'a str,
}

impl Held<'_> {
    /// Adds to `found` the crate's types, and `serde_json::Value`, that `ty`, named where `names`
    /// says, holds where the impl follows them: a drop or a clone does not follow a reference, a
    /// clone not an `Rc` or `Arc`, a default nothing that is empty at first, none a `Weak`, a
    /// `PhantomData`, a function or a trait object.
    fn types(
        &self,
        ty: &Type,
        names: &Names,
        seen: &mut BTreeSet<String>,
        found: &mut BTreeSet<Ty>,
    ) {
        match ty {
            Type::Reference(r) if !matches!(self.implements, "Drop" | "Clone" | "Default") => {
                self.types(&r.elem, names, seen, found);
            }
            Type::Paren(p) => self.types(&p.elem, names, seen, found),
            Type::Group(g) => self.types(&g.elem, names, seen, found),
            Type::Slice(s) => self.types(&s.elem, names, seen, found),
            Type::Array(a) => self.types(&a.elem, names, seen, found),
            Type::Tuple(t) => {
                for elem in &t.elems {
                    self.types(elem, names, seen, found);
                }
            }
            Type::Path(p) if p.qself.is_none() => {
                let path = &p.path;
                let segments: Vec<String> =
                    path.segments.iter().map(|s| s.ident.to_string()).collect();
                let name = segments.last().map_or("", String::as_str);
                let empty = |name: &str| {
                    COLLECTIONS.contains(&name)
                        || matches!(name, "Option" | "Result" | "OnceCell" | "OnceLock")
                };
                if matches!(name, "PhantomData" | "Weak")
                    || (self.implements == "Clone" && matches!(name, "Rc" | "Arc"))
                    || (self.implements == "Default" && empty(name))
                {
                    return;
                }
                let imports = names.imports();
                if is_json_path(path)
                    || matches!(segments.as_slice(), [single] if imports.json.contains(single))
                {
                    found.insert(Ty::Json);
                    return;
                }
                if let Some(alias) = names.alias_at(path) {
                    // Once: an alias of one of the same name is of another module.
                    if seen.insert(join(&alias.module, name)) {
                        let names = names.within(alias, Vec::new());
                        self.types(&alias.ty, &names, seen, found);
                    }
                } else {
                    let candidate = match segments.as_slice() {
                        [single] if imports.external.contains(single) => None,
                        [single] => Some(
                            imports
                                .local
                                .get(single)
                                .map_or_else(|| single.clone(), |(_, own)| own.clone()),
                        ),
                        [prefix @ .., _]
                            if path.leading_colon.is_none()
                                && names.module_of(prefix).is_some() =>
                        {
                            Some(name.to_owned())
                        }
                        _ => None,
                    };
                    if let Some(own) = candidate.filter(|name| self.own.contains(name.as_str())) {
                        found.insert(Ty::Named(own));
                    }
                }
                for segment in &path.segments {
                    if let PathArguments::AngleBracketed(args) = &segment.arguments {
                        for arg in &args.args {
                            if let GenericArgument::Type(t) = arg {
                                self.types(t, names, seen, found);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// The parameters of a function that are closures: of type `impl Fn..`, or of a generic type
/// bound by `Fn..` (`_` for one not bound to a single name).
fn closure_params(sig: &syn::Signature) -> BTreeSet<String> {
    let is_fn = |bound: &TypeParamBound| {
        matches!(bound, TypeParamBound::Trait(t)
            if matches!(last_segment(&t.path).as_str(), "Fn" | "FnMut" | "FnOnce"))
    };
    let mut closures: BTreeSet<String> = sig
        .generics
        .type_params()
        .filter(|p| p.bounds.iter().any(is_fn))
        .map(|p| p.ident.to_string())
        .collect();
    if let Some(clause) = &sig.generics.where_clause {
        for predicate in &clause.predicates {
            if let syn::WherePredicate::Type(t) = predicate
                && t.bounds.iter().any(is_fn)
                && let Type::Path(p) = &t.bounded_ty
                && let Some(ident) = p.path.get_ident()
            {
                closures.insert(ident.to_string());
            }
        }
    }
    let closure = |ty: &Type| {
        let mut ty = ty;
        while let Type::Reference(r) = ty {
            ty = &r.elem;
        }
        match ty {
            Type::ImplTrait(t) => t.bounds.iter().any(is_fn),
            Type::Path(p) => p
                .path
                .get_ident()
                .is_some_and(|i| closures.contains(&i.to_string())),
            _ => false,
        }
    };
    sig.inputs
        .iter()
        .filter_map(|input| match input {
            FnArg::Typed(t) if closure(&t.ty) => Some(match &*t.pat {
                Pat::Ident(i) => i.ident.to_string(),
                _ => "_".to_owned(),
            }),
            _ => None,
        })
        .collect()
}

/// Adds the modules, traits, types and aliases that `items`, of the file `source`, declare.
fn declarations(items: &[Item], module: &str, source: usize, declared: &mut Declarations) {
    for item in items {
        match item {
            Item::Mod(m) if !is_test(&m.attrs) => {
                let inner = join(module, &m.ident.to_string());
                declared.modules.insert(inner.clone());
                if let Some((_, items)) = &m.content {
                    declarations(items, &inner, source, declared);
                }
            }
            Item::Trait(t) if !is_test(&t.attrs) => {
                declared.traits.insert(t.ident.to_string());
            }
            Item::Struct(syn::ItemStruct { attrs, ident, .. })
            | Item::Enum(syn::ItemEnum { attrs, ident, .. })
                if !is_test(attrs) =>
            {
                let modules = declared.types.entry(ident.to_string()).or_default();
                modules.insert(module.to_owned());
            }
            Item::Type(t) if !is_test(&t.attrs) => {
                let aliases = declared.aliases.entry(t.ident.to_string()).or_default();
                aliases.push(Alias {
                    module: module.to_owned(),
                    source,
                    params: (t.generics.type_params())
                        .map(|p| p.ident.to_string())
                        .collect(),
                    ty: (*t.ty).clone(),
                });
            }
            _ => {}
        }
    }
}

/// Adds the types that those of `items` deref to.
fn deref_targets(
    items: &[Item],
    module: &str,
    source: usize,
    declared: &Declarations,
    out: &mut BTreeMap<String, Ty>,
) {
    for item in items {
        match item {
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let inner = join(module, &m.ident.to_string());
                    deref_targets(items, &inner, source, declared, out);
                }
            }
            Item::Impl(i) if !is_test(&i.attrs) => {
                if (i.trait_.as_ref()).is_none_or(|(path, _)| last_segment(path) != "Deref") {
                    continue;
                }
                let names = Names {
                    declared,
                    source,
                    module: module.to_owned(),
                    self_ty: Ty::Unknown,
                    generics: generic_names(&i.generics, &BTreeMap::new(), Ty::Param),
                    given: BTreeMap::new(),
                    within: 0,
                };
                for item in &i.items {
                    if let ImplItem::Type(target) = item
                        && let Ty::Named(name) = names.ty(&i.self_ty)
                    {
                        out.insert(name, names.ty(&target.ty));
                    }
                }
            }
            _ => {}
        }
    }
}

fn uses(items: &[Item], module: &str, declared: &Declarations, imports: &mut Imports) {
    for item in items {
        match item {
            Item::Use(u) if is_test(&u.attrs) => {}
            Item::Use(u) if u.leading_colon.is_none() => {
                use_tree(&u.tree, &mut Vec::new(), module, declared, imports);
            }
            Item::Use(u) => {
                use_tree(
                    &u.tree,
                    &mut vec!["::".to_owned()],
                    module,
                    declared,
                    imports,
                );
            }
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let inner = join(module, &m.ident.to_string());
                    uses(items, &inner, declared, imports);
                }
            }
            _ => {}
        }
    }
}

fn use_tree(
    tree: &UseTree,
    prefix: &mut Vec<String>,
    module: &str,
    declared: &Declarations,
    imports: &mut Imports,
) {
    let mut import = |name: String, alias: String, prefix: &[String]| {
        let from = if prefix.is_empty() {
            declared
                .module(std::slice::from_ref(&name), module)
                .map(|_| module.to_owned())
        } else {
            declared.module(prefix, module)
        };
        match from {
            Some(from) => {
                // The first import of a name: a module inside the file that imports it again
                // (`use super::nest`) names the same item.
                imports.local.entry(alias).or_insert((from, name));
            }
            None => {
                if name == "Value" && prefix == ["serde_json"] {
                    imports.json.insert(alias.clone());
                }
                imports.external.insert(alias);
            }
        }
    };
    match tree {
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            use_tree(&p.tree, prefix, module, declared, imports);
            prefix.pop();
        }
        UseTree::Name(n) if n.ident == "self" => {
            if let Some((name, rest)) = prefix.split_last() {
                import(name.clone(), name.clone(), rest);
            }
        }
        UseTree::Name(n) => {
            let name = n.ident.to_string();
            import(name.clone(), name, prefix);
        }
        UseTree::Rename(r) if r.ident == "self" => {
            if let Some((name, rest)) = prefix.split_last() {
                import(name.clone(), r.rename.to_string(), rest);
            }
        }
        UseTree::Rename(r) => import(r.ident.to_string(), r.rename.to_string(), prefix),
        UseTree::Glob(_) => {
            imports.globs = true;
            imports.whole.extend(declared.module(prefix, module));
        }
        UseTree::Group(g) => {
            for tree in &g.items {
                use_tree(tree, prefix, module, declared, imports);
            }
        }
    }
}

/// Adds the fields of the structs to the first of `out`, and those of the variants to the second.
fn declared_fields(
    items: &[Item],
    module: &str,
    source: usize,
    declared: &Declarations,
    out: &mut (&mut Fields, &mut Fields),
) {
    let names = |ident: &syn::Ident, generics: &Generics| Names {
        declared,
        source,
        module: module.to_owned(),
        self_ty: Ty::Named(ident.to_string()),
        generics: generic_names(generics, &BTreeMap::new(), Ty::Param),
        given: BTreeMap::new(),
        within: 0,
    };
    let typed = |fields: &syn::Fields, names: &Names| -> Vec<(String, Ty)> {
        let name = |i: usize, f: &syn::Field| match &f.ident {
            Some(ident) => ident.to_string(),
            None => i.to_string(),
        };
        fields
            .iter()
            .enumerate()
            .map(|(i, f)| (name(i, f), names.ty(&f.ty)))
            .collect()
    };
    for item in items {
        match item {
            Item::Struct(s) if !is_test(&s.attrs) => {
                let fields = typed(&s.fields, &names(&s.ident, &s.generics));
                out.0.entry(s.ident.to_string()).or_default().extend(fields);
            }
            Item::Enum(e) if !is_test(&e.attrs) => {
                let names = names(&e.ident, &e.generics);
                for v in &e.variants {
                    let name = join(&e.ident.to_string(), &v.ident.to_string());
                    let fields = typed(&v.fields, &names);
                    out.1.entry(name).or_default().extend(fields);
                }
            }
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let inner = join(module, &m.ident.to_string());
                    declared_fields(items, &inner, source, declared, out);
                }
            }
            _ => {}
        }
    }
}

/// The type parameters of an item, each a `ty`, with those of what it is in.
fn generic_names(
    generics: &Generics,
    outer: &BTreeMap<String, Ty>,
    ty: Ty,
) -> BTreeMap<String, Ty> {
    let mut names = outer.clone();
    names.extend((generics.type_params()).map(|p| (p.ident.to_string(), ty.clone())));
    names
}

fn starts_upper(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// Resolves the names of types and calls in one function (or struct) of a file.
struct Names<'a> {
    declared: &'a Declarations,
    /// The source, whose imports name them.
    source: usize,
    module: String,
    self_ty: Ty,
    /// The type parameters in scope, each [`Ty::Bound`] or [`Ty::Param`].
    generics: BTreeMap<String, Ty>,
    /// The types that the parameters of an alias stand for, where it is named.
    given: BTreeMap<String, Ty>,
    /// The aliases these are the names of the type of, each named by the one before.
    within: usize,
}

/// The most aliases followed one from another: one that names a re-export may lead to itself.
const MAX_ALIASES: usize = 8;

impl<'a> Names<'a> {
    fn imports(&self) -> &'a Imports {
        &self.declared.imports[self.source]
    }

    /// The type a single name stands for.
    fn type_name(&self, name: &str) -> Ty {
        let imports = self.imports();
        if let Some(given) = self.given.get(name) {
            given.clone()
        } else if let Some(parameter) = self.generics.get(name) {
            parameter.clone()
        } else if name == "Self" {
            self.self_ty.clone()
        } else if imports.json.contains(name) {
            Ty::Json
        } else if imports.external.contains(name) {
            Ty::External(name.to_owned())
        } else if let Some(alias) = self.alias(name) {
            self.within(alias, Vec::new()).ty(&alias.ty)
        } else if let Some((_, own)) = imports.local.get(name) {
            Ty::Named(own.clone())
        } else {
            Ty::Named(name.to_owned())
        }
    }

    /// The alias a single name stands for.
    fn alias(&self, name: &str) -> Option<&'a Alias> {
        let imports = self.imports();
        if self.within == MAX_ALIASES
            || self.given.contains_key(name)
            || self.generics.contains_key(name)
            || imports.external.contains(name)
        {
            return None;
        }
        match imports.local.get(name) {
            Some((module, own)) => self.declared.alias(module, own, true),
            None => {
                let whole =
                    || (imports.whole.iter()).find_map(|m| self.declared.alias(m, name, true));
                self.declared
                    .alias(&self.module, name, false)
                    .or_else(whole)
            }
        }
    }

    /// The alias a path names.
    fn alias_at(&self, path: &syn::Path) -> Option<&'a Alias> {
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        match segments.split_last()? {
            _ if path.leading_colon.is_some() || self.within == MAX_ALIASES => None,
            (name, []) => self.alias(name),
            (name, prefix) => self.declared.alias(&self.module_of(prefix)?, name, true),
        }
    }

    /// The names of the type of `alias`, whose parameters stand for `args`.
    fn within(&self, alias: &Alias, args: Vec<Ty>) -> Names<'a> {
        let args = args.into_iter().chain(std::iter::repeat(Ty::Unknown));
        Names {
            declared: self.declared,
            source: alias.source,
            module: alias.module.clone(),
            self_ty: Ty::Unknown,
            generics: BTreeMap::new(),
            given: alias.params.iter().cloned().zip(args).collect(),
            within: self.within + 1,
        }
    }

    /// The module of the crate a path that starts with `prefix` names.
    fn module_of(&self, prefix: &[String]) -> Option<String> {
        let (first, rest) = prefix.split_first()?;
        if let Some((module, name)) = self.imports().local.get(first) {
            let mut path = vec!["crate".to_owned()];
            path.extend(
                module
                    .split("::")
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            );
            path.push(name.clone());
            path.extend(rest.iter().cloned());
            return self.declared.module(&path, "");
        }
        if self.imports().external.contains(first) {
            return None;
        }
        self.declared.module(prefix, &self.module)
    }

    fn ty(&self, ty: &Type) -> Ty {
        match ty {
            Type::Reference(r) => self.ty(&r.elem),
            Type::Paren(p) => self.ty(&p.elem),
            Type::Group(g) => self.ty(&g.elem),
            Type::Path(p) if p.qself.is_none() => self.path_type(&p.path),
            Type::Slice(s) => {
                Ty::Holds(Box::new(Ty::Named("[]".to_owned())), vec![self.ty(&s.elem)])
            }
            Type::Array(a) => {
                Ty::Holds(Box::new(Ty::Named("[]".to_owned())), vec![self.ty(&a.elem)])
            }
            Type::Tuple(t) => Ty::tuple(t.elems.iter().map(|t| self.ty(t)).collect()),
            Type::TraitObject(t) => Self::bounds(&t.bounds),
            Type::ImplTrait(t) => Self::bounds(&t.bounds),
            _ => Ty::Unknown,
        }
    }

    fn bounds(bounds: &Punctuated<TypeParamBound, Token![+]>) -> Ty {
        bounds
            .iter()
            .find_map(|b| match b {
                TypeParamBound::Trait(t) => Some(Ty::Trait(last_segment(&t.path))),
                _ => None,
            })
            .unwrap_or(Ty::Unknown)
    }

    fn path_type(&self, path: &syn::Path) -> Ty {
        let Some(last) = path.segments.last() else {
            return Ty::Unknown;
        };
        let name = last.ident.to_string();
        if is_json_path(path) {
            return Ty::Json;
        }
        let args = || -> Vec<Ty> {
            match &last.arguments {
                PathArguments::AngleBracketed(args) => (args.args.iter())
                    .filter_map(|a| match a {
                        GenericArgument::Type(t) => Some(self.ty(t)),
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            }
        };
        if WRAPPERS.contains(&name.as_str()) {
            return args().into_iter().next().unwrap_or(Ty::Unknown);
        }
        if let Some(alias) = self.alias_at(path) {
            return self.within(alias, args()).ty(&alias.ty);
        }
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let ty = match segments.split_last() {
            _ if path.leading_colon.is_some() => Ty::External(name.clone()),
            Some((_, [])) => self.type_name(&name),
            Some((_, prefix)) if starts_upper(&prefix[0]) => Ty::Unknown,
            Some((_, prefix)) if self.module_of(prefix).is_some() => Ty::Named(name.clone()),
            _ => Ty::External(name.clone()),
        };
        let args = args();
        let own = matches!(&ty, Ty::Named(own) if self.declared.types.contains_key(own));
        match &ty {
            Ty::Named(_) | Ty::External(_)
                if !args.is_empty() && (own || COLLECTIONS.contains(&name.as_str())) =>
            {
                Ty::Holds(Box::new(ty), args)
            }
            _ => ty,
        }
    }

    /// What a call (or a function passed) by this path reaches; `None` for a function of
    /// another crate.
    fn callee(&self, path: &syn::Path) -> Option<Callee> {
        if path.leading_colon.is_some() {
            return None;
        }
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let (name, prefix) = segments.split_last()?;
        let imports = self.imports();
        let Some(first) = prefix.first() else {
            if imports.external.contains(name) {
                return None;
            }
            if let Some((module, own)) = imports.local.get(name) {
                return Some(Callee::Free(Scope::Within(module.clone()), own.clone()));
            }
            let scope = match imports.globs {
                true => Scope::Glob(self.module.clone()),
                false => Scope::Exactly(self.module.clone()),
            };
            return Some(Callee::Free(scope, name.clone()));
        };
        if starts_upper(first) {
            let ty = match prefix.len() {
                1 => {
                    let mut of = path.clone();
                    of.segments.pop();
                    of.segments.pop_punct();
                    match self.path_type(&of) {
                        // `Vec::from(..)`, whose items the call tells.
                        Ty::Unknown => self.type_name(first),
                        ty => ty,
                    }
                }
                _ => Ty::Unknown,
            };
            return Some(Callee::Assoc(ty, name.clone()));
        }
        match prefix.iter().rposition(|s| starts_upper(s)) {
            Some(i) => {
                self.module_of(&prefix[..i])?;
                Some(Callee::Assoc(Ty::Named(prefix[i].clone()), name.clone()))
            }
            None => Some(Callee::Free(
                Scope::Within(self.module_of(prefix)?),
                name.clone(),
            )),
        }
    }
}

/// Reads the functions of one file into `out`.
struct Collector<'a> {
    declared: &'a Declarations,
    source: usize,
    file: &'a Path,
    out: &'a mut Vec<Function>,
}

/// Where items are declared.
#[derive(Clone)]
struct At {
    /// What their paths start with.
    scope: String,
    module: String,
    /// Whether inside a function's body.
    nested: bool,
}

/// What a function is a member of.
struct Owner<'a> {
    name: Option<String>,
    implements: Option<String>,
    kind: Kind,
    self_ty: Ty,
    generics: &'a BTreeMap<String, Ty>,
}

impl Collector<'_> {
    fn items(&mut self, items: &[Item], at: &At, outer: &BTreeMap<String, Ty>) {
        for item in items {
            self.item(item, at, outer);
        }
    }

    fn item(&mut self, item: &Item, at: &At, outer: &BTreeMap<String, Ty>) {
        match item {
            Item::Fn(f) if !is_test(&f.attrs) => {
                let owner = Owner {
                    name: None,
                    implements: None,
                    kind: Kind::Free,
                    self_ty: Ty::Unknown,
                    generics: outer,
                };
                self.function(at, &owner, &f.sig, &f.block);
            }
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let name = m.ident.to_string();
                    let inner = At {
                        scope: join(&at.scope, &name),
                        module: join(&at.module, &name),
                        nested: at.nested,
                    };
                    self.items(items, &inner, &BTreeMap::new());
                }
            }
            Item::Impl(i) if !is_test(&i.attrs) => {
                let generics = generic_names(&i.generics, outer, Ty::Param);
                let names = Names {
                    declared: self.declared,
                    source: self.source,
                    module: at.module.clone(),
                    self_ty: Ty::Unknown,
                    generics: generics.clone(),
                    given: BTreeMap::new(),
                    within: 0,
                };
                let self_ty = names.ty(&i.self_ty);
                let ty = match self_ty.base() {
                    Ty::Named(n) | Ty::External(n) | Ty::Trait(n) => n.clone(),
                    Ty::Json => "Value".to_owned(),
                    Ty::Bound | Ty::Param | Ty::Unknown | Ty::Holds(..) => "_".to_owned(),
                };
                let implements = i.trait_.as_ref().map(|(path, _)| last_segment(path));
                let (shown, kind) = match &implements {
                    Some(t) => (format!("<{ty} as {t}>"), Kind::TraitImpl),
                    None => (ty.clone(), Kind::Inherent),
                };
                let inner = At {
                    scope: join(&at.scope, &shown),
                    ..at.clone()
                };
                let owner = Owner {
                    name: Some(ty),
                    implements,
                    kind,
                    self_ty,
                    generics: &generics,
                };
                for item in &i.items {
                    if let ImplItem::Fn(f) = item
                        && !is_test(&f.attrs)
                    {
                        self.function(&inner, &owner, &f.sig, &f.block);
                    }
                }
            }
            Item::Trait(t) if !is_test(&t.attrs) => {
                let name = t.ident.to_string();
                let inner = At {
                    scope: join(&at.scope, &name),
                    ..at.clone()
                };
                let generics = generic_names(&t.generics, outer, Ty::Param);
                let owner = Owner {
                    name: Some(name.clone()),
                    implements: None,
                    kind: Kind::TraitDefault,
                    self_ty: Ty::Trait(name),
                    generics: &generics,
                };
                for item in &t.items {
                    if let TraitItem::Fn(f) = item
                        && let Some(block) = &f.default
                    {
                        self.function(&inner, &owner, &f.sig, block);
                    }
                }
            }
            _ => {}
        }
    }

    fn function(&mut self, at: &At, owner: &Owner, sig: &syn::Signature, block: &syn::Block) {
        let name = sig.ident.to_string();
        let path = join(&at.scope, &name);
        let mut body = Body {
            names: Names {
                declared: self.declared,
                source: self.source,
                module: at.module.clone(),
                self_ty: owner.self_ty.clone(),
                generics: generic_names(&sig.generics, owner.generics, Ty::Bound),
                given: BTreeMap::new(),
                within: 0,
            },
            shows: name == "fmt",
            asked: BTreeMap::new(),
            locals: BTreeMap::new(),
            calls: BTreeSet::new(),
            guarded: false,
            stops: false,
            json: BTreeSet::new(),
            drops_json: false,
            nested: Vec::new(),
            closures: closure_params(sig),
            borrowed: BTreeSet::new(),
            in_guard: Vec::new(),
            in_closure_call: 0,
            wraps: None,
            gives: BTreeSet::new(),
        };
        for input in &sig.inputs {
            match input {
                FnArg::Typed(t) => {
                    let ty = body.names.ty(&t.ty);
                    body.bind(&t.pat, &ty, !holds_reference(&t.ty));
                }
                FnArg::Receiver(r) => {
                    let owned = match &r.kind {
                        ReceiverKind::Value => true,
                        ReceiverKind::Typed(_, ty) => !holds_reference(ty),
                        _ => false,
                    };
                    if !owned {
                        body.borrowed.insert("self".to_owned());
                    }
                }
            }
        }
        let returns = match &sig.output {
            syn::ReturnType::Default => Ty::named("()"),
            syn::ReturnType::Type(_, ty) => body.names.ty(ty),
        };
        let generic_input = matches!(sig.inputs.first(),
            Some(FnArg::Typed(t)) if matches!(body.names.ty(&t.ty), Ty::Bound | Ty::Param));
        let returns_ref =
            matches!(&sig.output, syn::ReturnType::Type(_, ty) if holds_reference(ty));
        if let Some(result) = tail(block) {
            body.ask(result, &returns);
        }
        body.visit_block(block);
        let Body {
            calls,
            guarded,
            stops,
            json,
            drops_json,
            nested,
            closures,
            wraps,
            gives,
            ..
        } = body;
        self.out.push(Function {
            path: path.clone(),
            name,
            module: at.module.clone(),
            nested: at.nested,
            owner: owner.name.clone(),
            implements: owner.implements.clone(),
            kind: owner.kind,
            foreign: matches!(owner.self_ty.base(), Ty::External(_) | Ty::Json),
            returns,
            returns_ref,
            has_self: sig.receiver().is_some(),
            no_inputs: sig.inputs.is_empty(),
            generic_input,
            takes_closure: !closures.is_empty(),
            wraps,
            gives,
            file: self.file.to_path_buf(),
            calls,
            guarded,
            stops,
            derived: false,
            json,
            drops_json,
        });
        // Items declared inside the body are functions of their own.
        let inner = At {
            scope: path,
            module: at.module.clone(),
            nested: true,
        };
        self.items(&nested, &inner, &BTreeMap::new());
    }
}

/// What a function's body calls.
struct Body<'a> {
    names: Names<'a>,
    /// Whether it is a `fmt`, whose calls of [`SHOWS`] are those of `Debug`'s builders.
    shows: bool,
    /// The method calls whose type what their value goes to tells ([`Body::ask`]), with that type.
    asked: BTreeMap<*const syn::ExprMethodCall, Ty>,
    /// The types of the names its parameters, `let`s and patterns bind, where it is read.
    locals: BTreeMap<String, Ty>,
    calls: BTreeSet<Callee>,
    guarded: bool,
    stops: bool,
    json: BTreeSet<JsonUse>,
    drops_json: bool,
    nested: Vec<Item>,
    /// The names of its closure parameters.
    closures: BTreeSet<String>,
    /// Those of `locals`, and `self`, that hold a reference, not a value they own.
    borrowed: BTreeSet<String>,
    /// The guards whose arguments are being read, each with whether it stops a recursion.
    in_guard: Vec<bool>,
    /// How many calls of a closure parameter's arguments are being read.
    in_closure_call: usize,
    wraps: Option<bool>,
    gives: BTreeSet<Callee>,
}

impl Body<'_> {
    /// The type of an expression, when the check can tell.
    fn type_of(&self, expr: &Expr) -> Ty {
        match expr {
            Expr::Path(p) if p.qself.is_none() => match p.path.get_ident() {
                Some(i) if i == "self" => self.names.self_ty.clone(),
                Some(i) => self
                    .locals
                    .get(&i.to_string())
                    .cloned()
                    .unwrap_or(Ty::Unknown),
                None => Ty::Unknown,
            },
            Expr::Field(f) => {
                let member = match &f.member {
                    syn::Member::Named(i) => i.to_string(),
                    syn::Member::Unnamed(i) => i.index.to_string(),
                };
                let of = self.type_of(&f.base);
                match (of.base(), &of) {
                    (Ty::Named(t), Ty::Holds(_, held)) => {
                        self.names.declared.field(t, &member).given(held)
                    }
                    (Ty::Named(t), _) => self.names.declared.field(t, &member),
                    _ => Ty::Unknown,
                }
            }
            Expr::Reference(r) => self.type_of(&r.expr),
            Expr::Paren(p) => self.type_of(&p.expr),
            Expr::Group(g) => self.type_of(&g.expr),
            Expr::Try(t) => self.type_of(&t.expr),
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => {
                let ty = self.type_of(&u.expr);
                match (&*u.expr, &ty) {
                    // `self` is a reference at most: `**self` is what the type derefs to.
                    (Expr::Unary(inner), Ty::Named(own)) if matches!(&*inner.expr, Expr::Path(p) if p.path.is_ident("self")) =>
                    {
                        let target = self.names.declared.targets.get(own);
                        target.cloned().unwrap_or(ty)
                    }
                    _ => ty,
                }
            }
            Expr::MethodCall(m) if TRANSPARENT.contains(&m.method.to_string().as_str()) => {
                self.type_of(&m.receiver)
            }
            Expr::MethodCall(m) => {
                let method = m.method.to_string();
                let ty = self.type_of(&m.receiver);
                if let Some(returned) = self.returned_by_own(&ty, &method) {
                    return returned;
                }
                match (&ty, method.as_str()) {
                    // A map's value, or a list's item.
                    (Ty::Holds(_, held), m) if TAKES_ONE.contains(&m) => {
                        held.last().cloned().unwrap_or(Ty::Unknown)
                    }
                    (Ty::Holds(base, _), m)
                        if **base == Ty::named("Iterator") && SAME_ITEMS.contains(&m) =>
                    {
                        ty
                    }
                    (Ty::Holds(..), "iter" | "iter_mut" | "into_iter" | "drain") => {
                        Ty::iterator(ty.item())
                    }
                    (Ty::Holds(_, held), "values" | "values_mut" | "into_values") => {
                        Ty::iterator(held.last().cloned().unwrap_or(Ty::Unknown))
                    }
                    (Ty::Holds(base, _), "enumerate") if **base == Ty::named("Iterator") => {
                        Ty::iterator(Ty::tuple(vec![Ty::Unknown, ty.item()]))
                    }
                    (Ty::Holds(base, _), "zip") if **base == Ty::named("Iterator") => {
                        let with = m.args.first().map_or(Ty::Unknown, |a| self.type_of(a));
                        Ty::iterator(Ty::tuple(vec![ty.item(), with.item()]))
                    }
                    (Ty::Holds(base, _), "next" | "last" | "nth" | "peek" | "find")
                        if **base == Ty::named("Iterator") =>
                    {
                        ty.item()
                    }
                    // What a closure, or a constructor, makes of each item.
                    (_, "map" | "and_then" | "filter_map" | "flat_map") if m.args.len() == 1 => {
                        let made = match &m.args[0] {
                            Expr::Closure(c) => self.type_of(&c.body),
                            Expr::Path(p) => match p.path.get_ident() {
                                Some(name) => self.constructed(&name.to_string()),
                                None => Ty::Unknown,
                            },
                            _ => Ty::Unknown,
                        };
                        match &ty {
                            Ty::Holds(base, _) if **base == Ty::named("Iterator") => {
                                Ty::iterator(made)
                            }
                            _ => made,
                        }
                    }
                    // One that borrows it.
                    (Ty::Holds(_, held), "get" | "get_mut" | "first" | "last") => {
                        held.last().cloned().unwrap_or(Ty::Unknown)
                    }
                    _ => match ty.base() {
                        Ty::Named(t) => self.returns(Some(t.clone()), &method),
                        _ => Ty::Unknown,
                    },
                }
            }
            Expr::Index(i) => match self.type_of(&i.expr) {
                // `value["key"]` is a value too; a slice of a list is a list.
                ty @ Ty::Holds(..) if matches!(&*i.index, Expr::Range(_)) => ty,
                Ty::Holds(_, held) => held.last().cloned().unwrap_or(Ty::Unknown),
                Ty::Json => Ty::Json,
                _ => Ty::Unknown,
            },
            Expr::Array(a) => Ty::Holds(
                Box::new(Ty::named("[]")),
                a.elems
                    .first()
                    .map(|e| self.type_of(e))
                    .into_iter()
                    .collect(),
            ),
            Expr::Block(b) => match b.block.stmts.last() {
                Some(syn::Stmt::Expr(e, None)) => self.type_of(e),
                _ => Ty::Unknown,
            },
            Expr::Tuple(t) => Ty::tuple(t.elems.iter().map(|e| self.type_of(e)).collect()),
            Expr::Struct(s) if s.qself.is_none() => self.names.path_type(&s.path),
            Expr::Call(c) => self.call_type(c),
            Expr::Lit(_) => Ty::named("literal"),
            Expr::Macro(m) if m.mac.path.is_ident("vec") || m.mac.path.is_ident("format") => {
                Ty::named("Vec")
            }
            Expr::Macro(m) if last_segment(&m.mac.path) == "json" => Ty::Json,
            _ => Ty::Unknown,
        }
    }

    /// What `method` of one of the crate's types, or of what it derefs to, returns; `None` where it
    /// is not the crate's.
    fn returned_by_own(&self, ty: &Ty, method: &str) -> Option<Ty> {
        let declared = self.names.declared;
        let Ty::Named(own) = ty.base() else {
            return None;
        };
        if !declared.types.contains_key(own) {
            return None;
        }
        let returned = declared.through(own, |owner| {
            let key = (Some(owner.to_owned()), method.to_owned());
            declared.returns.get(&key).cloned()
        })?;
        Some(match ty {
            Ty::Holds(_, held) => returned.given(held),
            _ => returned,
        })
    }

    /// The type a tuple struct's name constructs, as `Deep` in `Deep(value, 0)`.
    fn constructed(&self, name: &str) -> Ty {
        match self.names.type_name(name) {
            Ty::Named(own) if self.names.declared.fields.contains_key(&own) => Ty::Named(own),
            _ => Ty::Unknown,
        }
    }

    /// The type a call returns, when the check can tell.
    fn call_type(&self, call: &syn::ExprCall) -> Ty {
        let Expr::Path(p) = &*call.func else {
            return Ty::Unknown;
        };
        if p.qself.is_some() {
            return Ty::Unknown;
        }
        let segments = &p.path.segments;
        let last = segments.last().map(|s| s.ident.to_string());
        let first_arg = || call.args.first().map_or(Ty::Unknown, |a| self.type_of(a));
        if last.as_deref() == Some("to_value") && segments[0].ident == "serde_json" {
            return Ty::Json;
        }
        // `serde_json::from_str::<T>(..)`.
        if segments[0].ident == "serde_json"
            && last.as_deref().is_some_and(|f| f.starts_with("from_"))
            && let Some(PathArguments::AngleBracketed(args)) = segments.last().map(|s| &s.arguments)
            && let Some(GenericArgument::Type(ty)) = args.args.first()
        {
            return self.names.ty(ty);
        }
        // `Seed(..)` and `Seed::<T>(..)`.
        if segments.len() == 1
            && let ty @ Ty::Named(_) = self.constructed(&segments[0].ident.to_string())
        {
            return ty;
        }
        // `Some(x)`, `Ok(x)`, `Box::new(x)`: the value they wrap.
        if matches!(last.as_deref(), Some("Some" | "Ok"))
            || (segments.len() == 2
                && WRAPPERS.contains(&segments[0].ident.to_string().as_str())
                && last.as_deref() == Some("new"))
        {
            return first_arg();
        }
        match self.names.callee(&p.path) {
            // A function of another crate returns a value of another crate.
            None => Ty::External(
                segments
                    .iter()
                    .rev()
                    .skip(1)
                    .map(|s| s.ident.to_string())
                    .find(|s| starts_upper(s))
                    .unwrap_or_default(),
            ),
            Some(Callee::Assoc(ty @ (Ty::External(_) | Ty::Json), _)) => ty,
            Some(Callee::Assoc(ty, f)) => {
                let Ty::Named(t) = ty.base() else {
                    return Ty::Unknown;
                };
                match (self.returns(Some(t.clone()), &f), &ty) {
                    (Ty::Unknown, _)
                        if starts_upper(&f) || matches!(f.as_str(), "new" | "default" | "from") =>
                    {
                        ty
                    }
                    (returned, Ty::Holds(_, held)) => returned.given(held),
                    (returned, _) => returned,
                }
            }
            Some(Callee::Free(_, f)) => self.returns(None, &f),
            Some(_) => Ty::Unknown,
        }
    }

    /// The type the functions of `owner`, or of what it derefs to, named `name` return, if they
    /// agree.
    fn returns(&self, owner: Option<String>, name: &str) -> Ty {
        let declared = self.names.declared;
        let returned = |owner| declared.returns.get(&(owner, name.to_owned())).cloned();
        let found = match owner {
            Some(owner) => declared.through(&owner, |owner| returned(Some(owner.to_owned()))),
            None => returned(None),
        };
        found.unwrap_or(Ty::Unknown)
    }

    fn path(&mut self, path: &syn::ExprPath) {
        let last = path.path.segments.last();
        let callee = match (&path.qself, last) {
            (Some(qself), Some(last)) => {
                let ty = self.names.ty(&qself.ty);
                Some(Callee::Assoc(ty, last.ident.to_string()))
            }
            _ => self.names.callee(&path.path),
        };
        // `Vec::<Node>::deserialize(d)` deserializes nodes.
        if let Some(Callee::Assoc(ty, name)) = &callee {
            let mut held = Vec::new();
            ty.held(&mut held);
            for ty in held {
                self.call(Callee::Assoc(ty, name.clone()));
            }
            if ty.holds_json() && name == "deserialize" {
                self.json.insert(JsonUse::Takes);
            }
        }
        // `Into::into`.
        if let Some(from) = last.and_then(|last| turned_by(&last.ident.to_string())) {
            self.call(Callee::Assoc(Ty::Unknown, from.to_owned()));
        }
        self.calls.extend(callee.clone());
        if self.in_closure_call > 0 {
            self.gives.extend(callee);
        }
    }

    /// The type whose method a call by a path of a trait's, or of a type's of another crate, is,
    /// where its first argument is `first`: `Clone::clone(&self.0)`, `<Node as Clone>::clone(n)`.
    /// `None` for one that the crate declares, which the path reaches, and for a pointer's own
    /// (`Rc::clone(&x)`), but for those that clone what it holds.
    fn by_path(&self, path: &syn::ExprPath, first: &Expr) -> Option<(Ty, String)> {
        let method = path.path.segments.last()?.ident.to_string();
        if let Some(qself) = &path.qself {
            return Some((self.names.ty(&qself.ty), method));
        }
        let owner = path.path.segments.iter().rev().nth(1)?.ident.to_string();
        let declared = self.names.declared;
        if !starts_upper(&owner)
            || owner == "Self"
            || self.names.generics.contains_key(&owner)
            || declared.traits.contains(&owner)
            || declared.types.contains_key(&owner)
            || declared.aliases.contains_key(&owner)
        {
            return None;
        }
        let ty = self.type_of(first);
        match (owner.as_str(), method.as_str()) {
            ("Rc" | "Arc", "make_mut" | "unwrap_or_clone") => Some((ty, "clone".to_owned())),
            ("Rc" | "Arc" | "Weak", _) => None,
            _ => Some((ty, method)),
        }
    }

    /// Tells the method call that gives the value of `expr` that it goes to what is of type `ty`: a
    /// `let` that says it (`let left: Node = text.parse()?`), a field, the result of the function.
    fn ask(&mut self, expr: &Expr, ty: &Ty) {
        match expr {
            Expr::Block(b) => {
                if let Some(result) = tail(&b.block) {
                    self.ask(result, ty);
                }
            }
            Expr::If(i) => {
                if let Some(result) = tail(&i.then_branch) {
                    self.ask(result, ty);
                }
                if let Some((_, other)) = &i.else_branch {
                    self.ask(other, ty);
                }
            }
            Expr::Match(m) => m.arms.iter().for_each(|arm| self.ask(&arm.body, ty)),
            expr => {
                if let Some(call) = value_of(expr) {
                    self.asked.insert(std::ptr::from_ref(call), ty.clone());
                }
            }
        }
    }

    /// The type a method call is asked for: by its own argument (`parse::<Node>()`), or by what its
    /// value goes to.
    fn asked_for(&self, call: &syn::ExprMethodCall) -> Ty {
        if let Some(turbofish) = &call.turbofish
            && let Some(GenericArgument::Type(ty)) = turbofish.args.first()
        {
            return self.names.ty(ty);
        }
        let asked = self.asked.get(&std::ptr::from_ref(call));
        asked.cloned().unwrap_or(Ty::Unknown)
    }

    /// A value of type `ty` deserialized.
    fn deserializes(&mut self, ty: &Ty) {
        if ty.holds_json() {
            self.json.insert(JsonUse::Takes);
        }
        let mut held = Vec::new();
        ty.held(&mut held);
        for ty in held.into_iter().chain([ty.clone()]) {
            self.call(Callee::Assoc(ty, "deserialize".to_owned()));
        }
    }

    fn call(&mut self, callee: Callee) {
        if self.in_closure_call > 0 {
            self.gives.insert(callee.clone());
        }
        self.calls.insert(callee);
    }

    /// A call of `method` on a value of type `ty`: on a collection, the clone, comparison, hash
    /// or serialization of what it holds too.
    fn method(&mut self, ty: Ty, method: &str) {
        if ty.holds_json() {
            let used = match held_method(method) {
                Some("clone") => Some(JsonUse::Clones),
                Some("eq") => Some(JsonUse::Compares),
                Some("serialize") => Some(JsonUse::Writes),
                _ if ty == Ty::Json && method == "to_string" => Some(JsonUse::Writes),
                _ if method == "fmt" => Some(JsonUse::Writes),
                _ => None,
            };
            self.json.extend(used);
        }
        let mut held = Vec::new();
        ty.held(&mut held);
        if let Some(held_method) = held_method(method) {
            for t in held {
                self.call(Callee::Method(t, held_method.to_owned()));
            }
            // `cloned`, `to_owned` and `ne` go through the type's own.
            if held_method != method {
                self.call(Callee::Method(ty.clone(), held_method.to_owned()));
            }
        } else if let Some(item_method) = item_method(method) {
            for t in held {
                if t == Ty::Json && item_method == "eq" {
                    self.json.insert(JsonUse::Compares);
                }
                self.call(Callee::Method(t, item_method.to_owned()));
            }
        }
        if let Some(calls) = self.provided(&ty, method) {
            self.call(Callee::Method(ty.clone(), calls.to_owned()));
        }
        // One that the type does not have is that of what it derefs to.
        if let Ty::Named(own) = ty.base()
            && let Some(target) = self.names.declared.targets.get(own)
            && held_method(method).is_none()
            && !(self.names.declared.returns).contains_key(&(Some(own.clone()), method.to_owned()))
        {
            self.method(target.clone(), method);
        }
        self.call(Callee::Method(ty, method.to_owned()));
    }

    /// The method that one its trait provides calls, on a value of one of the crate's types that does
    /// not have it: `to_string` calls `fmt`, and the methods of an iterator `next`.
    fn provided(&self, ty: &Ty, method: &str) -> Option<&'static str> {
        let Ty::Named(own) = ty.base() else {
            return None;
        };
        let has = |method: &str| {
            let key = (Some(own.clone()), method.to_owned());
            self.names.declared.returns.contains_key(&key)
        };
        match method {
            _ if has(method) => None,
            "to_string" => Some("fmt"),
            _ if has("next") => Some("next"),
            _ => None,
        }
    }

    /// Binds the names of a pattern to the types of the parts they match of a value of type
    /// `ty`, which the pattern takes when `owned`. A name whose part the check cannot tell hides
    /// one of the same name around it.
    fn bind(&mut self, pat: &Pat, ty: &Ty, owned: bool) {
        match pat {
            Pat::Ident(i) => {
                let name = i.ident.to_string();
                // `None`, a constant or a unit variant, not a name.
                if i.subpat.is_none() && i.by_ref.is_none() && starts_upper(&name) {
                    return;
                }
                // A value of unknown type may be a reference.
                if owned && i.by_ref.is_none() && *ty != Ty::Unknown {
                    self.borrowed.remove(&name);
                } else {
                    self.borrowed.insert(name.clone());
                }
                self.locals.insert(name, ty.clone());
                if let Some((_, pat)) = &i.subpat {
                    self.bind(pat, ty, false);
                }
            }
            Pat::Type(t) => {
                let ty = self.names.ty(&t.ty);
                self.bind(&t.pat, &ty, !holds_reference(&t.ty));
            }
            Pat::Paren(p) => self.bind(&p.pat, ty, owned),
            // The pattern of an arm with an `if`, which is read with the arm.
            Pat::Guard(g) => self.bind(&g.pat, ty, owned),
            Pat::Reference(r) => self.bind(&r.pat, ty, false),
            Pat::Or(o) => o.cases.iter().for_each(|p| self.bind(p, ty, owned)),
            Pat::Tuple(t) => {
                let members = match ty {
                    Ty::Holds(base, members) if **base == Ty::named("()") => members.as_slice(),
                    _ => &[],
                };
                self.bind_all(&t.elems, members, owned);
            }
            Pat::Slice(s) => {
                for pat in &s.elems {
                    match pat {
                        // `rest @ ..` binds a slice.
                        Pat::Ident(i) if i.subpat.is_some() => self.bind(pat, ty, owned),
                        pat => self.bind(pat, &ty.item(), owned),
                    }
                }
            }
            Pat::TupleStruct(t) => match last_segment(&t.path).as_str() {
                "Some" | "Ok" if t.path.segments.len() == 1 => {
                    t.elems.iter().for_each(|p| self.bind(p, ty, owned));
                }
                _ => {
                    let fields = self.fields_of(&t.path);
                    let members: Vec<Ty> = (0..t.elems.len())
                        .map(|i| fields.get(&i.to_string()).cloned().unwrap_or(Ty::Unknown))
                        .collect();
                    self.bind_all(&t.elems, &members, owned);
                }
            },
            Pat::Struct(s) => {
                let fields = self.fields_of(&s.path);
                for f in &s.fields {
                    let member = match &f.member {
                        syn::Member::Named(i) => i.to_string(),
                        syn::Member::Unnamed(i) => i.index.to_string(),
                    };
                    let ty = fields.get(&member).unwrap_or(&Ty::Unknown);
                    self.bind(&f.pat, ty, owned);
                }
            }
            _ => {}
        }
    }

    /// Binds the patterns of a tuple, whose `..` skips the members the others do not name.
    fn bind_all(&mut self, pats: &Punctuated<Pat, Token![,]>, members: &[Ty], owned: bool) {
        let rest = pats.iter().position(|p| matches!(p, Pat::Rest(_)));
        for (i, pat) in pats.iter().enumerate() {
            let at = match rest {
                // The last patterns name the last members.
                Some(rest) if i > rest => (members.len() + i).checked_sub(pats.len()),
                _ => Some(i),
            };
            let ty = at.and_then(|at| members.get(at)).unwrap_or(&Ty::Unknown);
            self.bind(pat, ty, owned);
        }
    }

    /// The fields of the struct or the variant a pattern's path names; those of
    /// `serde_json::Value`'s variants too.
    fn fields_of(&self, path: &syn::Path) -> BTreeMap<String, Ty> {
        let declared = self.names.declared;
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let found = match segments.as_slice() {
            [.., owner, variant] if starts_upper(owner) => {
                let ty = match segments.len() {
                    2 => self.names.type_name(owner),
                    _ if is_json_variant(path) => Ty::Json,
                    _ => Ty::Named(owner.clone()),
                };
                match ty.base() {
                    Ty::Json => {
                        let held = match variant.as_str() {
                            "Array" => {
                                Ty::Holds(Box::new(Ty::External("Vec".into())), vec![Ty::Json])
                            }
                            "Object" => Ty::Holds(
                                Box::new(Ty::External("Map".into())),
                                vec![Ty::named("String"), Ty::Json],
                            ),
                            _ => Ty::External(variant.clone()),
                        };
                        return BTreeMap::from([("0".to_owned(), held)]);
                    }
                    Ty::Named(owner) => declared.variants.get(&join(owner, variant)),
                    _ => None,
                }
            }
            [.., name] => match self.names.type_name(name) {
                Ty::Named(own) => declared.fields.get(&own),
                _ => None,
            },
            [] => None,
        };
        found.cloned().unwrap_or_default()
    }

    /// Reads code whose names end with it: a block, an arm, a closure.
    fn scoped(&mut self, read: impl FnOnce(&mut Self)) {
        let outer = (self.locals.clone(), self.borrowed.clone());
        read(self);
        (self.locals, self.borrowed) = outer;
    }

    /// Whether a pattern matches a `serde_json::Value`, by the variants it names.
    fn matches_json(&self, pat: &Pat) -> bool {
        match pat {
            Pat::Paren(p) => self.matches_json(&p.pat),
            Pat::Guard(g) => self.matches_json(&g.pat),
            Pat::Ident(i) => i.subpat.as_ref().is_some_and(|(_, p)| self.matches_json(p)),
            Pat::Or(o) => o.cases.iter().any(|p| self.matches_json(p)),
            Pat::TupleStruct(t) => {
                matches!(last_segment(&t.path).as_str(), "Some" | "Ok")
                    && t.elems.iter().any(|p| self.matches_json(p))
                    || self.names_json(&t.path)
            }
            Pat::Path(p) => self.names_json(&p.path),
            _ => false,
        }
    }

    /// Whether a path names a variant of `serde_json::Value`.
    fn names_json(&self, path: &syn::Path) -> bool {
        is_json_variant(path)
            || path.segments.len() == 2
                && self.names.type_name(&path.segments[0].ident.to_string()) == Ty::Json
    }

    /// Whether the function owns the value of `expr`: one it makes, or a name that holds no
    /// reference.
    fn owns(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Paren(p) => self.owns(&p.expr),
            Expr::Group(g) => self.owns(&g.expr),
            Expr::Try(t) => self.owns(&t.expr),
            Expr::Tuple(t) => t.elems.iter().all(|e| self.owns(e)),
            Expr::Path(p) => p
                .path
                .get_ident()
                .is_some_and(|i| !self.borrowed.contains(&i.to_string())),
            Expr::MethodCall(m) => {
                let method = m.method.to_string();
                if TRANSPARENT.contains(&method.as_str()) {
                    match method.as_str() {
                        "clone" | "cloned" | "copied" | "to_owned" => true,
                        "unwrap" | "expect" | "unwrap_or_else" | "unwrap_or_default"
                        | "map_err" | "ok_or" | "ok_or_else" => self.owns(&m.receiver),
                        _ => false,
                    }
                } else if TAKES_ONE.contains(&method.as_str()) || method == "take" {
                    true
                } else if matches!(method.as_str(), "into_iter" | "into_values") {
                    self.owns(&m.receiver)
                } else {
                    // A method of the crate that returns no reference.
                    match self.type_of(&m.receiver).base() {
                        Ty::Named(t) => {
                            let key = (Some(t.clone()), method);
                            let declared = self.names.declared;
                            declared.returns.contains_key(&key) && !declared.borrows.contains(&key)
                        }
                        _ => false,
                    }
                }
            }
            Expr::Call(c) => {
                let Expr::Path(p) = &*c.func else {
                    return true;
                };
                if matches!(last_segment(&p.path).as_str(), "Some" | "Ok") {
                    return c.args.iter().all(|a| self.owns(a));
                }
                let key = match self.names.callee(&p.path) {
                    Some(Callee::Free(_, f)) => (None, f),
                    Some(Callee::Assoc(Ty::Named(t), f)) => (Some(t), f),
                    _ => return true,
                };
                !self.names.declared.borrows.contains(&key)
            }
            Expr::Macro(_) | Expr::Struct(_) => true,
            _ => false,
        }
    }

    /// Whether the function owns `expr`, a `serde_json::Value` by its type or by what `pats`
    /// match, as `serde_json::from_slice(..)` is.
    fn owns_matched<'p>(&self, expr: &Expr, pats: impl IntoIterator<Item = &'p Pat>) -> bool {
        self.owns(expr)
            && (self.type_of(expr) == Ty::Json || pats.into_iter().any(|p| self.matches_json(p)))
    }

    /// What a method of another crate calls back: `parse` and `into` the `from_str` and the `from` of
    /// the type they are asked for ([`turned_by`]), and what `serde` deserializes from the
    /// `deserialize` of a type or of a seed, and the methods of a visitor.
    fn calls_back(&mut self, call: &syn::ExprMethodCall, on: &Ty, method: &str) {
        if self.returned_by_own(on, method).is_some() {
            return;
        }
        if let Some(from) = turned_by(method) {
            let asked = self.asked_for(call);
            self.call(Callee::Assoc(asked, from.to_owned()));
        } else if ASKS.contains(&method) {
            let asked = self.asked_for(call);
            self.deserializes(&asked);
        } else if method.ends_with("_seed") {
            for seed in &call.args {
                let seed = self.type_of(seed);
                self.call(Callee::Method(seed, "deserialize".to_owned()));
            }
        } else if (method.starts_with("deserialize_")
            || matches!(method, "tuple_variant" | "struct_variant"))
            && let Some(visitor) = call.args.last()
        {
            let visitor = self.type_of(visitor);
            for visits in VISITS {
                self.call(Callee::Method(visitor.clone(), visits.to_owned()));
            }
        }
    }

    /// A value given to what serializes it: by the type the check can tell, or not at all.
    fn serializes(&mut self, value: &Expr) {
        match self.type_of(value) {
            Ty::Unknown => {}
            ty => self.method(ty, "serialize"),
        }
    }
}

/// Whether a path names a variant of `serde_json::Value` in full.
fn is_json_variant(path: &syn::Path) -> bool {
    let names: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    matches!(names.as_slice(), [a, b, _] if a == "serde_json" && b == "Value")
}

/// The expressions `json!` is given: its value, or the members of its arrays and objects.
fn json_values(input: syn::parse::ParseStream, out: &mut Vec<Expr>) -> syn::Result<()> {
    let content;
    if input.peek(syn::token::Brace) {
        syn::braced!(content in input);
        while !content.is_empty() {
            // A key is an expression too.
            out.push(content.parse()?);
            content.parse::<Token![:]>()?;
            json_values(&content, out)?;
            content.parse::<Option<Token![,]>>()?;
        }
    } else if input.peek(syn::token::Bracket) {
        syn::bracketed!(content in input);
        while !content.is_empty() {
            json_values(&content, out)?;
            content.parse::<Option<Token![,]>>()?;
        }
    } else {
        out.push(input.parse()?);
    }
    Ok(())
}

/// The names a format string captures: `{name}`, `{name:?}`.
fn captured(format: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = format;
    while let Some(at) = rest.find('{') {
        rest = &rest[at + 1..];
        if let Some(escaped) = rest.strip_prefix('{') {
            rest = escaped;
            continue;
        }
        let end = rest.find(['}', ':']).unwrap_or(rest.len());
        names.push(rest[..end].to_owned());
    }
    names
}

/// Whether a pattern leaves a part of the value it matches unbound: `_`, `..`, or a struct
/// pattern with `..`.
fn refuses(pat: &Pat) -> bool {
    match pat {
        Pat::Wild(_) | Pat::Rest(_) => true,
        // A scalar holds nothing to drop by recursion.
        Pat::TupleStruct(t)
            if matches!(last_segment(&t.path).as_str(), "Bool" | "Number" | "String") =>
        {
            false
        }
        Pat::Guard(g) => refuses(&g.pat),
        Pat::Or(o) => o.cases.iter().any(refuses),
        Pat::Paren(p) => refuses(&p.pat),
        Pat::Reference(r) => refuses(&r.pat),
        Pat::Tuple(t) => t.elems.iter().any(refuses),
        Pat::TupleStruct(t) => t.elems.iter().any(refuses),
        Pat::Slice(s) => s.elems.iter().any(refuses),
        Pat::Struct(s) => s.rest.is_some() || s.fields.iter().any(|f| refuses(&f.pat)),
        Pat::Type(t) => refuses(&t.pat),
        _ => false,
    }
}

/// Whether a pattern of an `if let` or a `let … else` binds the whole value but for a `None`
/// or an `Err`, which leave no `serde_json::Value` unmatched: `x`, `Some(x)`, `Ok(x)`.
fn binds_whole(pat: &Pat) -> bool {
    match pat {
        Pat::Ident(i) => i.subpat.is_none(),
        Pat::Guard(g) => binds_whole(&g.pat),
        Pat::Type(t) => binds_whole(&t.pat),
        Pat::Paren(p) => binds_whole(&p.pat),
        Pat::TupleStruct(t) => {
            matches!(last_segment(&t.path).as_str(), "Some" | "Ok")
                && t.elems.len() == 1
                && binds_whole(&t.elems[0])
        }
        _ => false,
    }
}

/// Whether a type holds a reference, as `&Value` or `Option<&mut Value>` do.
fn holds_reference(ty: &Type) -> bool {
    match ty {
        Type::Reference(_) => true,
        Type::Paren(p) => holds_reference(&p.elem),
        Type::Group(g) => holds_reference(&g.elem),
        Type::Tuple(t) => t.elems.iter().any(holds_reference),
        Type::Path(p) => p.path.segments.iter().any(|s| match &s.arguments {
            PathArguments::AngleBracketed(args) => args
                .args
                .iter()
                .any(|a| matches!(a, GenericArgument::Type(t) if holds_reference(t))),
            _ => false,
        }),
        _ => false,
    }
}

/// Whether code calls `drop_json`, or gives it to what calls it (`for_each(drop_json)`).
fn calls_drop_json(visit: impl FnOnce(&mut DropsJson)) -> bool {
    let mut found = DropsJson(false);
    visit(&mut found);
    found.0
}

/// Finds the name of `drop_json`.
struct DropsJson(bool);

impl<'ast> Visit<'ast> for DropsJson {
    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        self.0 |= last_segment(&path.path) == "drop_json";
    }
}

impl Body<'_> {
    /// Whether `path` is a function of `serde_json::Value`, or of a type that holds one:
    /// `Map::<String, Value>::deserialize`.
    fn names_json_type(&self, path: &syn::Path) -> bool {
        let mut segments = path.segments.clone();
        segments.pop();
        // `Map::<..>::f` as the type `Map::<..>`.
        segments.pop_punct();
        !segments.is_empty() && {
            let ty = Type::Path(syn::TypePath {
                attrs: Vec::new(),
                qself: None,
                path: syn::Path {
                    leading_colon: path.leading_colon,
                    segments,
                },
            });
            self.names.ty(&ty).holds_json()
        }
    }
}

/// The guard that `call` calls: `stack::grow(..)`, or `grow(..)` imported from it.
fn guard_of(call: &syn::ExprCall) -> Option<&'static Guard> {
    let Expr::Path(p) = &*call.func else {
        return None;
    };
    let segments = &p.path.segments;
    let name = &segments.last()?.ident;
    let of_stack = segments.len() == 1 || segments.iter().any(|s| s.ident == "stack");
    GUARDS.iter().find(|guard| of_stack && name == guard.name)
}

/// The call of a guard whose answer nobody reads, where nobody reads the value of `expr`.
fn unread_answer(expr: &Expr) -> Option<&syn::ExprCall> {
    match expr {
        Expr::Paren(p) => unread_answer(&p.expr),
        Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if p.path.is_ident("drop")) => {
            c.args.first().and_then(unread_answer)
        }
        Expr::Call(c) => guard_of(c).filter(|guard| guard.answers()).map(|_| c),
        _ => None,
    }
}

/// The expression that gives the value of a block.
fn tail(block: &syn::Block) -> Option<&Expr> {
    match block.stmts.last() {
        Some(syn::Stmt::Expr(expr, None)) => Some(expr),
        _ => None,
    }
}

/// The method call that gives the value of `expr`, through what puts it in an `Option` or a `Result`
/// and takes it out.
fn value_of(expr: &Expr) -> Option<&syn::ExprMethodCall> {
    match expr {
        Expr::Try(t) => value_of(&t.expr),
        Expr::Paren(p) => value_of(&p.expr),
        Expr::Call(c)
            if matches!(&*c.func, Expr::Path(p)
                if p.path.is_ident("Some") || p.path.is_ident("Ok")) =>
        {
            c.args.first().and_then(value_of)
        }
        Expr::MethodCall(m)
            if m.method == "ok" || TRANSPARENT.contains(&m.method.to_string().as_str()) =>
        {
            value_of(&m.receiver)
        }
        Expr::MethodCall(m) => Some(m),
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Body<'_> {
    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let unread = match stmt {
            syn::Stmt::Expr(expr, Some(_)) => unread_answer(expr),
            syn::Stmt::Local(l) if matches!(l.pat, Pat::Wild(_)) => {
                (l.init.as_ref()).and_then(|init| unread_answer(&init.expr))
            }
            _ => None,
        };
        // What the guard is given is read; that it was called tells nothing.
        match unread {
            Some(call) => call.args.iter().for_each(|arg| self.visit_expr(arg)),
            None => syn::visit::visit_stmt(self, stmt),
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let guard = guard_of(call).map(|called| {
            self.guarded |= called.natively;
            self.stops |= called.stops;
            called.stops
        });
        let mut closure = false;
        if let Expr::Path(p) = &*call.func {
            let segments = &p.path.segments;
            let name = segments.last().unwrap().ident.to_string();
            closure = segments.len() == 1 && self.closures.contains(&name);
            if let Some(first) = call.args.first()
                && let Some((ty, method)) = self.by_path(p, first)
            {
                self.method(ty, &method);
            }
            // `Text(s.into())`, `Tree::Pair(s.parse()?)`.
            if starts_upper(&name) {
                let fields = self.fields_of(&p.path);
                for (i, arg) in call.args.iter().enumerate() {
                    if let Some(ty) = fields.get(&i.to_string()) {
                        self.ask(arg, ty);
                    }
                }
            }
            // `serde_json::to_value(..)`, or `to_value(..)` imported from it.
            let of_serde_json = match segments.len() {
                1 => self.names.imports().external.contains(&name),
                _ => segments[0].ident == "serde_json",
            };
            match name.as_str() {
                "to_value" if of_serde_json => {
                    self.json.insert(JsonUse::Converts);
                    for arg in &call.args {
                        if self.type_of(arg).holds_json() {
                            self.json.insert(JsonUse::Copies);
                        } else {
                            self.serializes(arg);
                        }
                    }
                }
                "to_string" | "to_string_pretty" | "to_vec" | "to_vec_pretty" | "to_writer"
                | "to_writer_pretty"
                    if of_serde_json =>
                {
                    call.args.iter().for_each(|arg| self.serializes(arg));
                }
                "from_value" if of_serde_json => {
                    self.json.insert(JsonUse::Reads);
                }
                "deserialize" if self.names_json_type(&p.path) => {
                    self.json.insert(JsonUse::Takes);
                }
                "drop"
                    if (segments.len() == 1 || segments.iter().any(|s| s.ident == "mem"))
                        && call
                            .args
                            .first()
                            .is_some_and(|a| self.type_of(a) == Ty::Json) =>
                {
                    self.json.insert(JsonUse::Drops);
                }
                _ => {}
            }
        }
        self.visit_expr(&call.func);
        self.in_guard.extend(guard);
        self.in_closure_call += usize::from(closure);
        for arg in &call.args {
            self.visit_expr(arg);
        }
        self.in_closure_call -= usize::from(closure);
        if guard.is_some() {
            self.in_guard.pop();
        }
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let ty = self.type_of(&call.receiver);
        let method = call.method.to_string();
        // Nothing to go down where a value is looked for that is a scalar.
        if !(item_method(&method) == Some("eq") && call.args.first().is_some_and(is_scalar)) {
            self.method(ty.clone(), &method);
        }
        if SERIALIZES.contains(&method.as_str()) {
            call.args.iter().for_each(|arg| self.serializes(arg));
        }
        if self.shows && SHOWS.contains(&method.as_str()) {
            for arg in &call.args {
                let shown = match (method.as_str(), self.type_of(arg)) {
                    (_, Ty::Unknown) => continue,
                    ("entries", list) => list.item(),
                    (_, shown) => shown,
                };
                self.method(shown, "fmt");
            }
        }
        self.calls_back(call, &ty, &method);
        self.visit_expr(&call.receiver);
        for arg in &call.args {
            match arg {
                // `items.iter().map(|item| ..)`, `option.map(|held| ..)`.
                Expr::Closure(c)
                    if c.inputs.len() == 1 && GIVES_ITEM.contains(&method.as_str()) =>
                {
                    let given = match &ty {
                        Ty::Holds(base, _) if **base == Ty::named("Iterator") => ty.item(),
                        ty => ty.clone(),
                    };
                    let owned = self.owns(&call.receiver);
                    self.scoped(|body| {
                        body.bind(&c.inputs[0], &given, owned);
                        body.visit_expr(&c.body);
                    });
                }
                arg => self.visit_expr(arg),
            }
        }
    }

    fn visit_expr_closure(&mut self, closure: &'ast syn::ExprClosure) {
        self.scoped(|body| {
            for pat in &closure.inputs {
                body.bind(pat, &Ty::Unknown, false);
            }
            body.visit_expr(&closure.body);
        });
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        self.scoped(|body| syn::visit::visit_block(body, block));
    }

    fn visit_expr_for_loop(&mut self, f: &'ast syn::ExprForLoop) {
        self.visit_expr(&f.expr);
        let ty = self.type_of(&f.expr);
        if ty != Ty::Unknown {
            self.method(ty.clone(), "into_iter");
        }
        let (item, owned) = (ty.item(), self.owns(&f.expr));
        self.scoped(|body| {
            body.bind(&f.pat, &item, owned);
            body.visit_block(&f.body);
        });
    }

    fn visit_expr_if(&mut self, i: &'ast syn::ExprIf) {
        self.scoped(|body| {
            // An `if let` binds its names here.
            body.visit_expr(&i.cond);
            body.visit_block(&i.then_branch);
        });
        if let Some((_, other)) = &i.else_branch {
            self.visit_expr(other);
        }
    }

    fn visit_expr_while(&mut self, w: &'ast syn::ExprWhile) {
        self.scoped(|body| {
            body.visit_expr(&w.cond);
            body.visit_block(&w.body);
        });
    }

    fn visit_expr_binary(&mut self, binary: &'ast syn::ExprBinary) {
        if let Some(method) = operator_method(&binary.op) {
            let ty = match self.type_of(&binary.left) {
                Ty::Unknown => self.type_of(&binary.right),
                ty => ty,
            };
            // Nothing to go down in a comparison with a scalar. An operator on values whose type the
            // check cannot tell is taken as the language's, as a method of the same name is taken as
            // the standard library's.
            let scalar = is_scalar(&binary.left) || is_scalar(&binary.right);
            if ty != Ty::Unknown && !(ty == Ty::Json && scalar) {
                self.method(ty, method);
            }
        }
        syn::visit::visit_expr_binary(self, binary);
    }

    fn visit_expr_struct(&mut self, s: &'ast syn::ExprStruct) {
        let fields = self.fields_of(&s.path);
        for field in &s.fields {
            if let syn::Member::Named(name) = &field.member
                && let Some(ty) = fields.get(&name.to_string())
            {
                self.ask(&field.expr, ty);
            }
        }
        syn::visit::visit_expr_struct(self, s);
    }

    fn visit_expr_assign(&mut self, assign: &'ast syn::ExprAssign) {
        let ty = self.type_of(&assign.left);
        self.ask(&assign.right, &ty);
        syn::visit::visit_expr_assign(self, assign);
    }

    fn visit_expr_unary(&mut self, unary: &'ast syn::ExprUnary) {
        let method = match unary.op {
            syn::UnOp::Neg(_) => "neg",
            syn::UnOp::Not(_) => "not",
            _ => "deref",
        };
        match self.type_of(&unary.expr) {
            Ty::Unknown => {}
            ty => self.method(ty, method),
        }
        syn::visit::visit_expr_unary(self, unary);
    }

    fn visit_expr_index(&mut self, index: &'ast syn::ExprIndex) {
        let ty = self.type_of(&index.expr);
        if ty != Ty::Unknown {
            self.method(ty.clone(), "index");
            self.method(ty, "index_mut");
        }
        syn::visit::visit_expr_index(self, index);
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        // A call by a path, or a function given by its path, as in `.map(Self::walk)` or
        // `.map(walk)`, but for a name bound here.
        let bound = path
            .path
            .get_ident()
            .map(ToString::to_string)
            .is_some_and(|name| {
                name == "self" || self.closures.contains(&name) || self.locals.contains_key(&name)
            });
        if !bound {
            self.path(path);
        }
        self.drops_json |= last_segment(&path.path) == "drop_json";
        // A closure parameter named inside a guard's arguments.
        if let Some(i) = path.path.get_ident()
            && self.closures.contains(&i.to_string())
            && !self.in_guard.is_empty()
        {
            let stops = self.in_guard.iter().any(|&s| s);
            self.wraps = Some(self.wraps.unwrap_or(false) || stops);
        }
        syn::visit::visit_expr_path(self, path);
    }

    fn visit_expr_match(&mut self, m: &'ast syn::ExprMatch) {
        if self.owns_matched(&m.expr, m.arms.iter().map(|arm| &arm.pat))
            && m.arms
                .iter()
                .any(|arm| refuses(&arm.pat) && !calls_drop_json(|v| v.visit_expr(&arm.body)))
        {
            self.json.insert(JsonUse::Refuses);
        }
        self.visit_expr(&m.expr);
        let (ty, owned) = (self.type_of(&m.expr), self.owns(&m.expr));
        for arm in &m.arms {
            self.scoped(|body| {
                body.bind(&arm.pat, &ty, owned);
                body.visit_arm(arm);
            });
        }
    }

    fn visit_expr_let(&mut self, l: &'ast syn::ExprLet) {
        // An `if let` or `while let`: a value it makes is dropped when it does not match; one a
        // `let` holds stays there, for the code after it.
        if !matches!(&*l.expr, Expr::Path(_))
            && !binds_whole(&l.pat)
            && self.owns_matched(&l.expr, [&*l.pat])
        {
            self.json.insert(JsonUse::Refuses);
        }
        self.visit_expr(&l.expr);
        let (ty, owned) = (self.type_of(&l.expr), self.owns(&l.expr));
        self.bind(&l.pat, &ty, owned);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if let (Pat::Type(t), Some(init)) = (&local.pat, &local.init) {
            let ty = self.names.ty(&t.ty);
            self.ask(&init.expr, &ty);
        }
        syn::visit::visit_local(self, local);
        let mut given = (Ty::Unknown, true);
        if let Some(init) = &local.init {
            if let Some((_, diverge)) = &init.diverge
                && !binds_whole(&local.pat)
                && self.owns_matched(&init.expr, [&local.pat])
                && !calls_drop_json(|v| v.visit_expr(diverge))
            {
                self.json.insert(JsonUse::Refuses);
            }
            given = (self.type_of(&init.expr), self.owns(&init.expr));
        }
        self.bind(&local.pat, &given.0, given.1);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let name = last_segment(&mac.path);
        if name == "json" {
            let mut values = Vec::new();
            let read = mac
                .parse_body_with(|input: syn::parse::ParseStream| json_values(input, &mut values));
            // Not in the form it documents: only its first values are read.
            let _ = read;
            for value in &values {
                if self.type_of(value).holds_json() {
                    self.json.insert(JsonUse::Copies);
                } else {
                    self.serializes(value);
                }
                self.visit_expr(value);
            }
            return;
        }
        // The arguments of `write!`, `assert!`, `vec!` and the like, when they are expressions.
        let Ok(args) = mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) else {
            return;
        };
        let formats = FORMATS.contains(&name.as_str());
        for arg in &args {
            self.visit_expr(arg);
            if !formats {
                continue;
            }
            match arg {
                Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(format),
                    ..
                }) => {
                    for name in captured(&format.value()) {
                        if let Some(ty) = self.locals.get(&name) {
                            self.method(ty.clone(), "fmt");
                        }
                    }
                }
                arg => {
                    let ty = self.type_of(arg);
                    self.method(ty, "fmt");
                }
            }
        }
    }

    fn visit_item(&mut self, item: &'ast Item) {
        self.nested.push(item.clone());
    }
}

/// Whether an expression is a scalar, or a `serde_json::Value` of one: `"a"`, `Value::Null`,
/// `Value::Bool(b)`.
fn is_scalar(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(_) => true,
        Expr::Paren(p) => is_scalar(&p.expr),
        Expr::Reference(r) => is_scalar(&r.expr),
        Expr::Unary(u) => is_scalar(&u.expr),
        Expr::Path(p) => p.path.segments.len() > 1,
        Expr::Call(c) => matches!(&*c.func, Expr::Path(p)
            if matches!(last_segment(&p.path).as_str(), "Bool" | "Number" | "String")),
        _ => false,
    }
}

/// Whether an item is test code: `#[cfg(test)]` or `#[test]`.
fn is_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test"))
    })
}

/// Whether a path names `serde_json::Value`.
fn is_json_path(path: &syn::Path) -> bool {
    let names: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
    names == ["serde_json", "Value"]
}

fn last_segment(path: &syn::Path) -> String {
    path.segments
        .last()
        .map_or_else(|| "_".to_owned(), |s| s.ident.to_string())
}

fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

/// The exceptions: each line `crate::path`, two spaces and the reason; `#` starts a comment
/// line.
fn read_exceptions(path: &Path) -> Result<BTreeMap<String, String>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut exceptions = BTreeMap::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Two spaces end the path, which may hold one, as in `<Value as Debug>::fmt`.
        let Some((key, reason)) = line.split_once("  ") else {
            bail!("{EXCEPTIONS}:{}: an exception needs its reason", number + 1);
        };
        if exceptions
            .insert(key.to_owned(), reason.trim().to_owned())
            .is_some()
        {
            bail!("{EXCEPTIONS}:{}: {key} is listed twice", number + 1);
        }
    }
    Ok(exceptions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report_of(sources: &[(&str, &str)], exceptions: &[&str]) -> String {
        report_in("fixture", sources, exceptions)
    }

    /// The report on a crate named `name`, such as one of [`WASM`] or [`BINDINGS`].
    fn report_in(name: &str, sources: &[(&str, &str)], exceptions: &[&str]) -> String {
        let sources: Vec<Source> = sources
            .iter()
            .map(|(module, text)| Source {
                file: PathBuf::from(if module.is_empty() { "lib.rs" } else { module }),
                module: (*module).to_owned(),
                text: (*text).to_owned(),
            })
            .collect();
        let mut krate = read_crate(sources).unwrap();
        let exceptions = exceptions
            .iter()
            .map(|k| ((*k).to_owned(), "reason".to_owned()))
            .collect();
        krate.look(name, &exceptions);
        check(&[(name.to_owned(), krate)], &exceptions, false)
    }

    fn report(source: &str, exceptions: &[&str]) -> String {
        report_of(&[("", source)], exceptions)
    }

    const MUTUAL: &str = "
        fn even(n: u32) -> bool { if n == 0 { true } else { odd(n - 1) } }
        fn odd(n: u32) -> bool { n != 0 && even(n - 1) }
        fn leaf() {}
    ";

    #[test]
    fn a_mutual_recursion_fails() {
        let report = report(MUTUAL, &[]);
        assert!(
            report.contains("  even (lib.rs)\n  odd (lib.rs)\n"),
            "{report}"
        );
        assert!(!report.contains("leaf"), "{report}");
    }

    #[test]
    fn one_guard_in_the_cycle_passes() {
        for guard in ["grow", "grow_natively"] {
            let guarded = MUTUAL.replace("odd(n - 1)", &format!("stack::{guard}(|| odd(n - 1))"));
            assert_eq!(report(&guarded, &[]), "", "{guard}");
        }
    }

    #[test]
    fn helpers_of_the_guards_guard() {
        let source = "
            fn nest<R>(depth: usize, step: impl FnOnce() -> R) -> R { stack::grow(step) }
            fn walk(n: u32) { if n > 0 { nest(0, || walk(n - 1)) } }
            fn short() -> bool { !stack::above(stack::floor()) }
            fn drop_it(n: u32) { if !short() { drop_it(n - 1) } }
            fn run<F: FnOnce()>(f: F) { f() }
            fn unguarded(n: u32) { run(|| unguarded(n - 1)) }
        ";
        assert_eq!(
            report(source, &[]),
            "fixture: a cycle of calls without a guard:\n  unguarded (lib.rs)\n"
        );
    }

    #[test]
    fn methods_through_macros_and_paths() {
        let source = "
            struct Node(Vec<Node>);
            impl std::fmt::Debug for Node {
                fn fmt(&self, f: &mut Formatter) -> fmt::Result {
                    for n in &self.0 { write!(f, \"{:?}\", n.depth())?; }
                    Ok(())
                }
            }
            impl Node {
                fn depth(&self) -> usize { self.0.iter().map(Self::size).sum() }
                fn size(&self) -> usize { self.fmt(&mut Formatter::new()); 1 }
            }
            #[cfg(test)]
            mod tests { fn size() { size() } }
        ";
        let report = report(source, &[]);
        assert!(
            report.contains(
                "  <Node as Debug>::fmt (lib.rs)\n  Node::depth (lib.rs)\n  Node::size (lib.rs)\n"
            ),
            "{report}"
        );
        assert!(!report.contains("tests"), "{report}");
    }

    /// The attribute of a module in a file of its own is on the `mod` that declares it (0.41 #16).
    #[test]
    fn the_file_of_a_test_module_is_left_out() {
        let report = report_of(
            &[
                (
                    "",
                    "#[cfg(test)] mod said; mod saids; mod inner { #[cfg(test)] mod said; }",
                ),
                ("said", "fn walk() { walk() }"),
                ("said::deeper", "fn walk() { walk() }"),
                ("inner::said", "fn walk() { walk() }"),
                ("saids", "fn walk() { walk() }"),
            ],
            &[],
        );
        assert_eq!(
            report,
            "fixture: a cycle of calls without a guard:\n  saids::walk (saids)\n"
        );
    }

    #[test]
    fn calls_reach_what_their_types_allow() {
        let source = "
            use other::Service;
            use std::sync::Mutex;
            struct Slots { entries: Vec<u8> }
            struct Wrapper<T> {
                inner: Service,
                slots: Mutex<Slots>,
                child: Option<Box<Wrapper<T>>>,
                held: T,
            }
            impl<T: Clone> Wrapper<T> {
                fn hover(&self) { self.inner.hover() }
                fn get(&self, i: usize) { self.slots.lock().unwrap().entries.get(i); }
                fn new() -> Self { Self { inner: Service::new(), slots: Mutex::new(Slots::new()) } }
                fn evaluate(&self) { other::compile().unwrap().evaluate() }
                fn walk(&self) { self.child.as_ref().unwrap().walk() }
            }
            impl<T: Clone> Clone for Wrapper<T> {
                fn clone(&self) -> Self { self.held.clone(); todo!() }
            }
        ";
        let report = report(source, &[]);
        assert_eq!(
            report,
            "fixture: a cycle of calls without a guard:\n  \
             <Wrapper as Drop>::drop (lib.rs, derived)\n\
             fixture: a cycle of calls without a guard:\n  Wrapper::walk (lib.rs)\n"
        );
    }

    #[test]
    fn free_functions_by_module() {
        let sources = [
            ("", "mod eval; fn run() { eval::run() }"),
            (
                "eval",
                "use crate::tree::walk; pub fn run() { walk() } fn same() { super::run() }",
            ),
            ("tree", "pub fn walk() { crate::eval::run() }"),
        ];
        let report = report_of(&sources, &[]);
        assert_eq!(
            report,
            "fixture: a cycle of calls without a guard:\n  eval::run (eval)\n  tree::walk (tree)\n"
        );
    }

    #[test]
    fn trait_objects_and_generic_values() {
        let source = "
            trait Tracer { fn begin(&mut self); }
            struct Tee<'a>(&'a mut dyn Tracer);
            impl Tracer for Tee<'_> { fn begin(&mut self) { self.0.begin() } }
            struct Found<T>(T);
            impl<T: Clone> Clone for Found<T> { fn clone(&self) -> Self { Found(self.0.clone()) } }
        ";
        let report = report(source, &["fixture::<Tee as Tracer>::*"]);
        assert_eq!(report, "");
        let report = report_of(&[("", source)], &[]);
        assert_eq!(
            report,
            "fixture: a cycle of calls without a guard:\n  <Tee as Tracer>::begin (lib.rs)\n"
        );
    }

    #[test]
    fn exceptions_cut_cycles_and_go_stale() {
        assert_eq!(report(MUTUAL, &["fixture::odd"]), "");
        let stale = report(MUTUAL, &["fixture::odd", "fixture::leaf"]);
        assert!(
            stale.contains("fixture::leaf is told of no longer"),
            "{stale}"
        );
        assert!(!stale.contains("fixture::odd is"), "{stale}");
    }

    #[test]
    fn nested_functions_are_their_own() {
        let source = "fn outer() { fn inner(n: u32) { if n > 0 { inner(n - 1) } } inner(3) }";
        let report = report(source, &[]);
        assert!(report.contains("  outer::inner (lib.rs)\n"), "{report}");
        assert!(!report.contains("  outer (lib.rs)"), "{report}");
    }

    #[test]
    fn derived_impls_of_a_type_that_holds_itself_fail() {
        let source = "
            use std::rc::Rc;
            type Children = Vec<Tree>;
            #[derive(Clone, PartialEq, Serialize)]
            struct Tree { children: Children, label: Label }
            #[derive(Clone, PartialEq, Serialize)]
            struct Label(String);
            #[derive(Clone, PartialEq)]
            struct Shared { next: Option<Rc<Shared>> }
            #[derive(Serialize)]
            struct Up { #[serde(skip)] up: Option<Box<Up>> }
            struct Borrowed<'a> { parent: Option<&'a Borrowed<'a>> }
        ";
        let found = report(source, &[]);
        for derived in [
            "<Tree as Clone>::clone",
            "<Tree as Drop>::drop",
            "<Tree as PartialEq>::eq",
            "<Tree as Serialize>::serialize",
            // An `Rc` clones by its count, but drops and compares what it holds.
            "<Shared as Drop>::drop",
            "<Shared as PartialEq>::eq",
            // A field `serde` skips is dropped all the same.
            "<Up as Drop>::drop",
        ] {
            assert!(
                found.contains(&format!("  {derived} (lib.rs, derived)\n")),
                "{derived}: {found}"
            );
        }
        for clean in [
            "Label",
            "<Shared as Clone>",
            "<Up as Serialize>",
            "Borrowed",
        ] {
            assert!(!found.contains(clean), "{clean}: {found}");
        }
        // A manual impl of the trait is read as any function: here, guarded.
        let guarded = format!(
            "{source} impl Drop for Tree {{ fn drop(&mut self) {{ stack::grow(|| ()) }} }}"
        );
        assert!(!report_of(&[("", &guarded)], &[]).contains("<Tree as Drop>"));
        // Listed by the path of the impl it stands for.
        let listed = report(source, &["fixture::<Tree as Clone>::clone"]);
        assert!(!listed.contains("<Tree as Clone>"), "{listed}");
        // Or with every other of its type's.
        let listed = report(source, &["fixture::<Tree as *>"]);
        assert!(!listed.contains("Tree"), "{listed}");
        assert!(listed.contains("<Shared as Drop>"), "{listed}");
    }

    #[test]
    fn types_of_other_crates_and_modules_are_told_apart() {
        let sources = [
            (
                "",
                "mod source; struct Input { inner: source::Input, other: other::Input }",
            ),
            ("source", "pub struct Input { text: String }"),
        ];
        // `source::Input` is another type of the same name: the check, which matches by name,
        // takes it for the first, and the cycle is listed as false.
        let report = report_of(&sources, &[]);
        assert!(report.contains("<Input as Drop>::drop"), "{report}");
        let external = "struct Expression { inner: jlens_core::Expression }";
        assert_eq!(report_of(&[("", external)], &[]), "");
    }

    #[test]
    fn json_values_in_the_bindings() {
        let source = "
            use serde_json::Value as Json;
            fn copy(v: &Json) -> Json { v.clone() }
            fn convert<T: Serialize>(t: &T) -> String { serde_json::to_value(t).unwrap().to_string() }
            fn converted<T: Serialize>(t: &T) {
                let v = serde_json::to_value(t).unwrap();
                jlens_core::drop_json(v)
            }
            fn gone(v: Json) { drop(v) }
            fn other(v: &serde_json::Value, n: &String) { n.clone(); let w = v.as_str(); }
            fn read(v: Json) -> u8 { let n = serde_json::from_value(v).unwrap(); jlens_core::drop_json(Json::Null); n }
            fn read_safely(v: Json) -> u8 { jlens_core::deserialize_json(v).unwrap() }
        ";
        let report = report_in("jlens-wasm", &[("", source)], &[]);
        // `convert` writes the value it makes, and drops it.
        assert_eq!(
            told(&report),
            ["copy", "convert", "convert", "gone", "read"],
            "{report}"
        );
        for what in ["clones", "writes", "converts", "drops", "reads"] {
            assert!(report.contains(&format!("(lib.rs) {what} ")), "{report}");
        }
        assert_eq!(report_in("jlens-cli", &[("", source)], &[]), "");
        let listed = report_in("jlens-wasm", &[("", source)], &["json: jlens-wasm::copy"]);
        assert!(!listed.contains("copy"), "{listed}");
    }

    #[test]
    fn only_a_stop_guards_in_wasm32() {
        let source = "
            fn nest<R>(depth: usize, step: impl FnOnce() -> R) -> R { stack::grow(step) }
            fn grown(n: u32) { if n > 0 { nest(0, || grown(n - 1)) } }
            fn stopped(n: u32) { if n > 0 && !stack::exhausted() { stack::grow(|| stopped(n - 1)) } }
        ";
        assert_eq!(report(source, &[]), "");
        let report = report_in("jlens-core", &[("", source)], &[]);
        assert_eq!(
            report,
            "jlens-core: a cycle of calls that only stack::grow guards, which stops nothing in \
             wasm32 (stop it with stack::exhausted, short_at or drop_held):\n  grown (lib.rs)\n"
        );
        assert_eq!(
            report_in(
                "jlens-core",
                &[("", source)],
                &["wasm32: jlens-core::grown"]
            ),
            ""
        );
        // Listed for wasm32 only, an unguarded cycle still fails.
        let unguarded = source.replace("nest(0, || grown(n - 1))", "grown(n - 1)");
        let report = report_in(
            "jlens-core",
            &[("", &unguarded)],
            &["wasm32: jlens-core::grown"],
        );
        assert!(report.contains("without a guard:\n  grown"), "{report}");
    }

    #[test]
    fn what_looks_at_the_stack_for_its_callers_stops_them_in_wasm32_once_listed() {
        let source = "
            fn enter(n: u32) -> Result<(), ()> { if stack::next_look(n) { room() } else { Ok(()) } }
            fn room() -> Result<(), ()> { if stack::exhausted() { Err(()) } else { Ok(()) } }
            fn walk(n: u32) -> Result<(), ()> { enter(n)?; stack::grow(|| walk(n + 1)) }
            fn idle(n: u32) -> Result<(), ()> { Ok(()) }
        ";
        let listed = |exceptions: &[&str]| report_in("jlens-core", &[("", source)], exceptions);
        assert!(listed(&[]).contains("only stack::grow guards"));
        assert_eq!(listed(&["looks: jlens-core::enter"]), "");
        // One that does not look stops nothing, and neither does a name of none.
        for key in ["looks: jlens-core::idle", "looks: jlens-core::gone"] {
            let report = listed(&[key]);
            assert!(report.contains("only stack::grow guards"), "{report}");
            assert!(
                report.contains(&format!("{key} names no function")),
                "{report}"
            );
        }
        assert_eq!(
            listed(&["looks: jlens-core::enter", "looks: jlens-core::idle"]),
            "xtask/stack-check.txt: looks: jlens-core::idle names no function that looks at the \
             stack; correct or remove it\n"
        );
    }

    #[test]
    fn a_guard_of_wasm32_alone_guards_nothing_natively() {
        let source = "
            fn looked(n: usize) { if !stack::short_at(n) { looked(n + 1) } }
            fn both(n: usize) { if !stack::short_at(n) { stack::grow(|| both(n + 1)) } }
            fn held(n: usize) { stack::drop_held(n); held(n) }
        ";
        assert_eq!(
            report_in("jlens-core", &[("", source)], &[]),
            "jlens-core: a cycle of calls without a guard:\n  looked (lib.rs)\n"
        );
    }

    #[test]
    fn a_constructor_with_type_arguments_tells_the_type() {
        // `Whole::<T>(..).read()` calls `Whole`'s method, not every `read`.
        let source = "
            struct Whole<T>(T);
            impl<T> Whole<T> { fn read(self) {} }
            struct Part<T>(T);
            impl<T> Part<T> { fn read(self) { Whole::<T>(self.0).read() } }
        ";
        assert_eq!(report(source, &[]), "");
    }

    #[test]
    fn only_a_helper_that_runs_its_closure_under_a_guard_guards_its_callers() {
        // A recursive walk that takes a visitor guards its own recursion, not a method of the
        // same name on a value whose type the check cannot tell (0.40 #33).
        let source = "
            struct Node(Vec<Node>);
            impl Node {
                fn walk(&self, f: &mut impl FnMut(&Node)) {
                    f(self);
                    for c in &self.0 { stack::grow(|| c.walk(f)) }
                }
            }
            struct Bad(Vec<Bad>);
            impl Bad { fn walk(&self) { for c in &self.0 { c.walk(); } } }
            fn evaluate<R>(finish: impl FnOnce() -> R) -> R {
                if stack::above(0) { finish() } else { stack::grow(move || finish()) }
            }
            fn eval(n: u32) { if n > 0 { evaluate(|| eval(n - 1)) } }
            fn nested_drop(drop: impl FnOnce(bool)) { drop(short()) }
            fn short() -> bool { !stack::above(stack::floor()) }
            fn drops(n: u32) { nested_drop(|stop| if !stop { drops(n - 1) }) }
        ";
        let drops = [
            "fixture::<Bad as Drop>::drop",
            "fixture::<Node as Drop>::drop",
        ];
        assert_eq!(
            report(source, &drops),
            "fixture: a cycle of calls without a guard:\n  Bad::walk (lib.rs)\n"
        );
        // `evaluate` runs its closure under `grow` alone: in wasm32, nothing stops `eval`.
        let report = report_in("jlens-core", &[("", source)], &[]);
        assert!(report.contains("only stack::grow guards"), "{report}");
        assert!(report.contains("  eval (lib.rs)\n"), "{report}");
        assert!(!report.contains("drops"), "{report}");
    }

    #[test]
    fn test_modules_leave_the_production_code_alone() {
        let source = "
            struct Tree(Vec<Tree>);
            #[cfg(test)]
            mod tests { use ext::Tree; use super::*; struct Tree; trait Walk {} }
        ";
        assert_eq!(
            report(source, &[]),
            "fixture: a cycle of calls without a guard:\n  <Tree as Drop>::drop (lib.rs, derived)\n"
        );
    }

    #[test]
    fn manual_impls_reach_what_their_collections_hold() {
        let source = "
            struct Tree { children: Vec<Tree>, names: BTreeMap<String, Tree> }
            impl PartialEq for Tree {
                fn eq(&self, other: &Self) -> bool { let Tree { children, .. } = self; *children == other.children }
            }
            impl Clone for Tree {
                fn clone(&self) -> Self { Tree { children: self.children.clone(), names: todo!() } }
            }
            impl Hash for Tree {
                fn hash<H: Hasher>(&self, state: &mut H) { self.names.hash(state) }
            }
            impl Tree {
                fn first(&mut self) -> usize { self.children.len() + self.names.remove(\"a\").map_or(0, |t| t.size()) }
                fn size(&self) -> usize { 1 }
            }
        ";
        let found = report(source, &["fixture::<Tree as Drop>::drop"]);
        assert_eq!(
            found,
            "fixture: a cycle of calls without a guard:\n  <Tree as Clone>::clone (lib.rs)\n\
             fixture: a cycle of calls without a guard:\n  <Tree as Hash>::hash (lib.rs)\n\
             fixture: a cycle of calls without a guard:\n  <Tree as PartialEq>::eq (lib.rs)\n"
        );
    }

    #[test]
    fn json_values_refused_in_the_bindings() {
        let source = "
            use serde_json::Value;
            fn from_js(v: u8) -> Result<Option<Value>, String> { todo!() }
            fn arm(v: Option<Value>) -> Result<(), String> {
                match v { None => Ok(()), Some(Value::Object(_)) => Ok(()), Some(_) => Err(todo!()) }
            }
            fn made() -> Result<(), String> {
                let Some(Value::Object(table)) = from_js(1)? else { return Err(todo!()) };
                Ok(())
            }
            fn tried() { if let Some(Value::Array(items)) = from_js(1).unwrap() {} }
            fn bound(v: Option<Value>) {
                match v { Some(other @ Value::Array(_)) => {}, other => jlens_core::drop_json(other) }
            }
            fn guarded(v: Value) { match v { Value::Array(_) if later() => {} other => jlens_core::drop_json(other) } }
            fn scalars(v: Value) { match v { Value::Bool(_) | Value::Null => {} other => jlens_core::drop_json(other) } }
            fn dropped(v: Value) { match v { Value::Null => {} _ => jlens_core::drop_json(v) } }
            fn whole() { if let Some(v) = from_js(1).unwrap() { jlens_core::drop_json(v) } }
            fn borrowed(v: Option<&mut Value>, w: &Value) {
                let Some(Value::Object(m)) = v else { return };
                match w { Value::Array(_) => {} _ => {} }
            }
        ";
        let report = report_in("jlens-wasm", &[("", source)], &[]);
        let found: Vec<&str> = report
            .lines()
            .map(|l| l.split(' ').nth(1).unwrap())
            .collect();
        assert_eq!(found, ["arm", "made", "tried", "guarded"], "{report}");
        assert_eq!(report_in("jlens-cli", &[("", source)], &[]), "");
    }

    /// The paths a report names, one for each function of a cycle or use of JSON it tells.
    fn told(report: &str) -> Vec<&str> {
        report
            .lines()
            .filter(|l| !l.ends_with(':'))
            .map(|l| match l.strip_prefix("  ") {
                Some(member) => member.split(" (").next().unwrap(),
                None => l.split_once(": ").unwrap().1.split(" (").next().unwrap(),
            })
            .collect()
    }

    #[test]
    fn a_drop_of_its_own_still_drops_the_fields() {
        let source = "
            struct Tree { children: Vec<Tree> }
            impl Drop for Tree { fn drop(&mut self) { count(); } }
            struct Safe { children: Vec<Safe> }
            impl Drop for Safe { fn drop(&mut self) { stack::grow(|| self.children.clear()) } }
            struct Flat { name: String }
            impl Drop for Flat { fn drop(&mut self) { count(); } }
            fn count() {}
        ";
        assert_eq!(told(&report(source, &[])), ["<Tree as Drop>::drop"]);
    }

    #[test]
    fn the_names_of_a_pattern_have_the_types_of_its_fields() {
        let source = "
            struct N { c: Vec<N>, n: u32 }
            impl Clone for N {
                fn clone(&self) -> Self { let N { c, .. } = self; N { c: c.clone(), n: 0 } }
            }
            enum E { L, N(Vec<E>), F { inner: Box<E> } }
            impl PartialEq for E {
                fn eq(&self, other: &Self) -> bool {
                    match (self, other) { (E::N(a), E::N(b)) => a == b, _ => false }
                }
            }
            impl Clone for E {
                fn clone(&self) -> Self {
                    if let Self::F { inner: held } = self { return held.clone(); }
                    E::L
                }
            }
            struct P(Vec<P>, u32);
            impl Hash for P {
                fn hash<H: Hasher>(&self, state: &mut H) { let P(items, _) = self; items.hash(state) }
            }
            struct Q { c: Vec<Q> }
            impl Clone for Q {
                fn clone(&self) -> Self { for q in &self.c { q.clone(); } todo!() }
            }
            struct R { c: Vec<R>, name: String }
            impl Clone for R {
                fn clone(&self) -> Self {
                    match self { R { name: c, .. } => { c.clone(); } }
                    { let c = self.name.len(); }
                    todo!()
                }
            }
        ";
        let drops: Vec<String> = ["N", "E", "P", "Q", "R"]
            .iter()
            .map(|t| format!("fixture::<{t} as Drop>::drop"))
            .collect();
        let drops: Vec<&str> = drops.iter().map(String::as_str).collect();
        assert_eq!(
            told(&report(source, &drops)),
            [
                "<E as Clone>::clone",
                "<E as PartialEq>::eq",
                "<N as Clone>::clone",
                "<P as Hash>::hash",
                "<Q as Clone>::clone",
            ]
        );
    }

    #[test]
    fn a_field_serialized_by_a_function_recurses_through_it() {
        let source = "
            #[derive(Serialize)]
            struct T { #[serde(serialize_with = \"plain\", default)] c: Vec<T> }
            fn plain<V: Serialize, S: Serializer>(v: &V, s: S) -> Result<S::Ok, S::Error> { v.serialize(s) }
            #[derive(Serialize)]
            struct G { #[serde(serialize_with = \"grown\")] c: Vec<G> }
            fn grown<V: Serialize, S: Serializer>(v: &V, s: S) -> Result<S::Ok, S::Error> {
                stack::grow(|| v.serialize(s))
            }
            #[derive(Serialize)]
            struct W { #[serde(with = \"inner\")] c: Vec<W> }
            mod inner { pub fn serialize<S: Serializer>(v: &Vec<super::W>, s: S) { v.serialize(s) } }
            struct M { c: Vec<M> }
            impl Serialize for M {
                fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                    let mut map = s.serialize_map(None)?;
                    map.serialize_entry(\"c\", &self.c)?;
                    map.end()
                }
            }
        ";
        let drops: Vec<String> = ["T", "G", "W", "M"]
            .iter()
            .map(|t| format!("fixture::<{t} as Drop>::drop"))
            .collect();
        let drops: Vec<&str> = drops.iter().map(String::as_str).collect();
        assert_eq!(
            told(&report(source, &drops)),
            [
                "<M as Serialize>::serialize",
                "<T as Serialize>::serialize",
                "plain",
                "<W as Serialize>::serialize",
                "inner::serialize",
            ]
        );
    }

    #[test]
    fn what_deserializes_a_json_value_recurses() {
        let source = "
            use serde_json::{Map, Value};
            #[derive(Deserialize)]
            struct Held { listed: Option<Vec<Value>> }
            #[derive(Deserialize)]
            struct Kept { #[serde(default, deserialize_with = \"kept\")] listed: Option<Vec<Value>> }
            #[derive(Deserialize)]
            struct Tree { below: Vec<Tree> }
            fn kept<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<Value>>, D::Error> { level(d) }
            fn whole<'de, D: Deserializer<'de>>(d: D) -> Result<Value, D::Error> { Value::deserialize(d) }
            fn members<'de, D: Deserializer<'de>>(d: D) { Map::<String, Value>::deserialize(d); }
            fn other<'de, D: Deserializer<'de>>(d: D) -> Result<Held, D::Error> { Held::deserialize(d) }
        ";
        let report = report_in("jlens-schema", &[("", source)], &[]);
        let cycle = "without a guard:\n  <Tree as Deserialize>::deserialize (lib.rs, derived)";
        assert!(report.contains(cycle), "{report}");
        let read: Vec<&str> = report
            .lines()
            .filter(|line| line.contains(" deserializes "))
            .map(|line| line.split_once(": ").unwrap().1.split_once(" (").unwrap().0)
            .collect();
        assert_eq!(
            read,
            ["whole", "members", "<Held as Deserialize>::deserialize"],
            "{report}"
        );
    }

    #[test]
    fn a_function_given_by_its_name_is_called() {
        let source = "
            struct N(Vec<N>);
            fn walk(n: &N) -> usize { n.0.iter().map(walk).sum() }
            fn size(n: &N) -> usize { let size = n.0.len(); n.0.iter().map(|walk| other(walk)).sum::<usize>() + size }
            fn other(n: &N) -> usize { let walk = 1; walk }
            fn items(n: Option<&N>) -> usize { match n { Some(items) if items.0.len() > 1 => items.0.len(), _ => 0 } }
        ";
        assert_eq!(
            told(&report(source, &["fixture::<N as Drop>::drop"])),
            ["walk"]
        );
    }

    #[test]
    fn json_values_bound_read_or_converted_in_the_bindings() {
        let source = "
            use serde_json::Value;
            fn get(raw: u8) -> Result<Option<Value>, String> { todo!() }
            fn bound(raw: u8) -> Result<(), ()> {
                if let Some(limits) = get(raw)? {
                    let Value::Object(g) = limits else { return Err(()); };
                }
                Ok(())
            }
            fn kept(raw: u8) -> Result<(), ()> {
                if let Some(limits) = get(raw)? {
                    let Value::Object(g) = limits else { jlens_core::drop_json(limits); return Err(()); };
                }
                Ok(())
            }
            fn read(bytes: &[u8]) -> Result<(), ()> {
                let Value::Object(g) = serde_json::from_slice(bytes).map_err(|_| ())? else { return Err(()); };
                Ok(())
            }
            fn text(bytes: &str) { match serde_json::from_str::<Value>(bytes).unwrap() { Value::Null => {} _ => {} } }
            fn hidden(x: &X) { jlens_core::stack::grow(|| ()); let v = serde_json::to_value(x).unwrap(); }
            fn looked(v: &Value) { if let Value::Object(g) = v {} }
        ";
        let report = report_in("jlens-wasm", &[("", source)], &[]);
        assert_eq!(
            told(&report),
            ["bound", "read", "text", "hidden"],
            "{report}"
        );
    }

    /// The report on `source`, a crate of one file, has cycles of these functions, and no other but
    /// the drops of its types.
    #[track_caller]
    fn cycles_of(source: &str, paths: &[&str]) {
        let report = report(source, &[]);
        let told: Vec<&str> = report
            .lines()
            .filter_map(|line| line.strip_prefix("  ")?.split_once(" ("))
            .map(|(path, _)| path)
            .filter(|path| !path.ends_with(" as Drop>::drop"))
            .collect();
        assert_eq!(told, paths, "{source}\n{report}");
    }

    /// A method called by the path of its trait is a method of its first argument (0.41 #21).
    #[test]
    fn a_method_called_by_the_path_of_its_trait_is_seen() {
        for (implements, name, body) in [
            ("Clone", "clone", "Tree(Clone::clone(&self.0))"),
            ("Clone", "clone", "Tree(Vec::clone(&self.0))"),
            (
                "Clone",
                "clone",
                "Tree(<Vec<Tree> as Clone>::clone(&self.0))",
            ),
            (
                "fmt::Display",
                "fmt",
                "for t in &self.0 { fmt::Display::fmt(t, f)?; } Ok(())",
            ),
            (
                "fmt::Display",
                "fmt",
                "for t in &self.0 { <Tree as fmt::Display>::fmt(t, f)?; } Ok(())",
            ),
            ("Serialize", "serialize", "Serialize::serialize(&self.0, s)"),
            (
                "Serialize",
                "serialize",
                "serde::Serialize::serialize(&self.0, s)",
            ),
        ] {
            let source = format!(
                "use serde::Serialize; use std::fmt; struct Tree(Vec<Tree>);
                 impl {implements} for Tree {{ fn {name}(&self) {{ {body} }} }}"
            );
            let implements = implements.rsplit("::").next().unwrap();
            cycles_of(&source, &[&format!("<Tree as {implements}>::{name}")]);
            // What it is given is of another type.
            cycles_of(
                &source
                    .replace(
                        "struct Tree(Vec<Tree>)",
                        "struct Leaf; struct Tree(Vec<Leaf>)",
                    )
                    .replace("Vec<Tree>", "Vec<Leaf>")
                    .replace("<Tree as fmt", "<Leaf as fmt"),
                &[],
            );
        }
        // A clone of a pointer clones nothing else, but for what makes one of its own.
        let shared =
            "struct Tree(Rc<Tree>); impl Clone for Tree { fn clone(&self) -> Tree { BODY } }";
        cycles_of(&shared.replace("BODY", "Tree(Rc::clone(&self.0))"), &[]);
        cycles_of(
            &shared.replace("BODY", "Rc::make_mut(&mut self.0); todo!()"),
            &["<Tree as Clone>::clone"],
        );
        cycles_of(
            &shared.replace("BODY", "Rc::unwrap_or_clone(self.0)"),
            &["<Tree as Clone>::clone"],
        );
    }

    /// An operator is a call of its trait's method, `parse` of `from_str` (0.41 #21).
    #[test]
    fn operators_and_parse_are_calls() {
        for (implements, name, body) in [
            ("Add", "add", "self.left + other.left"),
            ("Mul", "mul", "&self.left * &other.left"),
            ("AddAssign", "add_assign", "self.left += other.left"),
            ("Shl", "shl", "self.left << 1"),
            (
                "PartialOrd",
                "partial_cmp",
                "if self.left < other.left { None } else { None }",
            ),
            (
                "PartialOrd",
                "partial_cmp",
                "if self.left >= other.left { None } else { None }",
            ),
            ("PartialEq", "eq", "self.left == other.left"),
            ("PartialEq", "eq", "self.all.contains(&other.all[0])"),
            ("Neg", "neg", "-self.left"),
            ("Not", "not", "!self.left"),
            ("Index", "index", "&self.left[i]"),
            (
                "FromStr",
                "from_str",
                "let left = s.parse::<Sum>()?; todo!()",
            ),
            ("FromStr", "from_str", "let left: Sum = s.parse()?; todo!()"),
        ] {
            let source = format!(
                "struct Sum {{ left: Box<Sum>, all: Vec<Sum>, value: f64 }}
                 impl {implements} for Sum {{ fn {name}(self, other: Sum, s: &str) {{ {body} }} }}"
            );
            cycles_of(&source, &[&format!("<Sum as {implements}>::{name}")]);
            // Those of a number are the language's.
            let number =
                source.replace("left: Box<Sum>, all: Vec<Sum>", "left: f64, all: Vec<f64>");
            cycles_of(
                &number
                    .replace("::<Sum>", "::<f64>")
                    .replace(": Sum = s", ": f64 = s"),
                &[],
            );
        }
    }

    /// The impls the compiler derives of the traits that compare, show and make a value (0.41 #21).
    #[test]
    fn derived_orders_and_debug_of_a_type_that_holds_itself_fail() {
        let source = "
            #[derive(Debug, PartialOrd, Ord, Default)]
            enum Tree { #[default] Leaf, Pair(Box<Tree>, u32), Many { all: Vec<(u32, Tree)> } }
        ";
        // Neither a `Vec` nor a `Box` that a variant other than the default one holds is made.
        let paths = [
            "<Tree as Debug>::fmt",
            "<Tree as Ord>::cmp",
            "<Tree as PartialOrd>::partial_cmp",
        ];
        cycles_of(source, &paths);
        // Through a type whose impl is its own.
        let source = "
            #[derive(Debug, Default)] struct Tree { held: Held, none: Option<Tree>, all: Vec<Tree> }
            struct Held(*const Tree);
            impl fmt::Debug for Held { fn fmt(&self, f: F) -> R { write!(f, \"{:?}\", self.tree()) } }
            impl Default for Held { fn default() -> Held { Tree::default(); todo!() } }
            impl Held { fn tree(&self) -> &Tree { todo!() } }
        ";
        let paths = [
            "<Held as Debug>::fmt",
            "<Tree as Debug>::fmt",
            "<Held as Default>::default",
            "<Tree as Default>::default",
        ];
        cycles_of(source, &paths);
    }

    /// What `Debug`'s builders are given is shown (0.41 #21).
    #[test]
    fn what_a_builder_of_debug_is_given_is_shown() {
        for shown in [
            "f.debug_struct(\"T\").field(\"all\", &self.0).finish()",
            "f.debug_list().entries(&self.0).finish()",
            "f.debug_list().entries(self.0.iter()).finish()",
            "f.debug_map().entry(&1, &self.0[0]).finish()",
        ] {
            let source = format!(
                "struct Tree(Vec<Tree>);
                 impl fmt::Debug for Tree {{ fn fmt(&self, f: &mut Formatter) -> R {{ {shown} }} }}"
            );
            cycles_of(&source, &["<Tree as Debug>::fmt"]);
            cycles_of(&source.replace("Tree(Vec<Tree>)", "Tree(Vec<u8>)"), &[]);
        }
    }

    /// The methods of what an alias names, and of what a type derefs to (0.41 #21).
    #[test]
    fn aliases_and_deref_are_followed() {
        for (held, held_twice) in [
            ("type Children = Vec<Node>;", "Children"),
            (
                "type Children<'a> = std::collections::BTreeMap<&'a str, Node>;",
                "Children<'a>",
            ),
            (
                "type Many<T> = Vec<T>; type Children = Many<Node>;",
                "Children",
            ),
            ("type Many<T> = Vec<T>;", "Many<Node>"),
        ] {
            let source = format!(
                "{held} struct Node {{ children: {held_twice} }}
                 impl Node {{ fn copy(&self) -> usize {{ self.children.clone() }} }}
                 impl Clone for Node {{ fn clone(&self) -> Node {{ self.copy() }} }}"
            );
            cycles_of(&source, &["<Node as Clone>::clone", "Node::copy"]);
        }
        // An alias of another module, imported, by its path, and one of the same name elsewhere.
        for (import, name) in [
            ("use crate::tree::Env;", "Env"),
            ("use crate::tree::Env as Around;", "Around"),
            ("use crate::tree;", "tree::Env"),
            ("use crate::tree::*;", "Env"),
        ] {
            let report = report_of(
                &[
                    (
                        "tree",
                        "use std::rc::Rc; pub type Env = Rc<Frame>; pub struct Frame;",
                    ),
                    ("other", "pub struct Leaf; type Env = Leaf;"),
                    (
                        "eval",
                        &format!("{import} fn walk(env: &{name}) {{ env.look() }}"),
                    ),
                    (
                        "frame",
                        "use crate::tree::Frame; use crate::eval::walk;
                         impl Frame { fn look(&self) { walk(todo!()) } }",
                    ),
                ],
                &[],
            );
            assert_eq!(
                report,
                "fixture: a cycle of calls without a guard:\n  eval::walk (eval)\n  \
                 frame::Frame::look (frame)\n",
                "{import}"
            );
        }
        // One that names a type of the same name, by a path or through a re-export of another crate's.
        let shadow = "pub type Node = crate::tree::Node; pub type Told = crate::tree::Told;
                      fn walk(node: &Node, told: &Told) { node.walk(); told.walk() }";
        let tree = "pub use elsewhere::Told; pub struct Node(Vec<Node>);
                    impl Node { fn walk(&self) { self.0[0].walk() } }";
        let report = report_of(&[("tree", tree), ("api", shadow)], &[]);
        assert!(report.contains("  tree::Node::walk (tree)\n"), "{report}");
        // A function that returns one, and an alias that is not of the module.
        let source = "
            type R<'a> = Result<Value<'a>, Error>;
            struct Value<'a>(Vec<Value<'a>>);
            fn made<'a>() -> R<'a> { todo!() }
            impl Value<'_> { fn walk(&self) { made().unwrap().walk() } }
        ";
        cycles_of(source, &["Value::walk"]);

        let source = "
            struct Shape { items: Option<Box<Shape>>, name: Name }
            struct Name;
            impl Name { fn shown(&self, of: &Sh) { of.told() } }
            struct Sh<'s> { shape: &'s Shape }
            impl std::ops::Deref for Sh<'_> { type Target = Shape; fn deref(&self) -> &Shape { self.shape } }
            impl Shape {
                fn told(&self) { let sh = Sh { shape: self }; sh.name.shown(&sh) }
                fn own(&self, sh: &Sh) { sh.own(self) }
            }
            impl Sh<'_> { fn own(&self, s: &Shape) {} }
        ";
        cycles_of(source, &["Name::shown", "Shape::told"]);
    }

    /// A type of the crate with parameters holds what they stand for, as a collection does, and a
    /// value whose type is a parameter reaches the impls of the traits of other crates too (0.41 #21).
    #[test]
    fn generic_types_and_functions_of_the_crate_are_followed() {
        for (held, body) in [
            ("Map<Tree>", "Tree { all: self.all.clone() }"),
            (
                "Option<Box<Map<Vec<Tree>>>>",
                "Tree { all: self.all.clone() }",
            ),
            ("Map<Tree>", "Tree { all: Clone::clone(&self.all) }"),
        ] {
            let source = format!(
                "#[derive(Clone)] struct Map<V> {{ slots: Vec<V> }} struct Tree {{ all: {held} }}
                 impl Clone for Tree {{ fn clone(&self) -> Tree {{ {body} }} }}"
            );
            cycles_of(&source, &["<Tree as Clone>::clone"]);
            cycles_of(&source.replace("Tree>", "u8>"), &[]);
        }
        // Its own methods are those it declares, not a collection's.
        let source = "
            struct Map<V> { slots: Vec<V> } struct Tree { all: Map<Tree> } struct Leaf;
            impl<V> Map<V> { fn get(&self) -> Leaf { Leaf } }
            impl Leaf { fn depth(&self) -> usize { 0 } }
            impl Tree { fn depth(&self) -> usize { self.all.get().depth() } }
        ";
        cycles_of(source, &[]);
        // A standard method of a value whose type a parameter of the function stands for, which nothing
        // names where the function is called; one of a type's, which is named there, is its own.
        for (implements, name, one) in [
            ("Clone", "clone", "t.clone()"),
            ("fmt::Display", "fmt", "write!(f, \"{t}\")"),
            ("PartialEq", "eq", "t == t"),
            ("PartialOrd", "partial_cmp", "t < t"),
        ] {
            let source = format!(
                "struct Tree(Vec<Tree>); fn one<T>(t: &T) {{ {one} }} struct Map<T>(T);
                 impl {implements} for Tree {{ fn {name}(&self) {{ one(&self.0[0]) }} }}
                 impl<T: {implements}> {implements} for Map<T> {{ fn {name}(&self) {{ let t = &self.0; {one} }} }}"
            );
            let implements = implements.rsplit("::").next().unwrap();
            cycles_of(
                &source,
                &[&format!("<Tree as {implements}>::{name}"), "one"],
            );
        }
        // What a function of a type is called for.
        let source = "
            struct Members<T>(T); struct Tree;
            impl<T: Deserialize> Members<T> { fn read<D>(d: D) -> T { T::deserialize(d) } }
            impl Deserialize for Tree { fn deserialize<D>(d: D) -> Tree { Members::<Tree>::read(d) } }
        ";
        cycles_of(
            source,
            &["<Tree as Deserialize>::deserialize", "Members::read"],
        );
        let source = "
            struct Tree(Vec<Tree>);
            impl Deserialize for Tree {
                fn deserialize<D>(d: D) -> Tree { Tree(Vec::<Tree>::deserialize(d)) }
            }
        ";
        cycles_of(source, &["<Tree as Deserialize>::deserialize"]);
    }

    /// What the methods that a trait provides call of those that its impl has, and what `into` and
    /// `to_string` do (0.41 #21).
    #[test]
    fn what_a_provided_method_calls_is_seen() {
        for walk in [
            "for one in self.inner { } None",
            "self.inner.count(); None",
            "self.inner.map(|one| one).last(); None",
            "self.inner.collect::<Vec<u8>>(); None",
        ] {
            let source = format!(
                "struct Walk {{ inner: Box<Walk> }}
                 impl Iterator for Walk {{ fn next(&mut self) -> Option<u8> {{ {walk} }} }}"
            );
            cycles_of(&source, &["<Walk as Iterator>::next"]);
        }
        let source = "
            struct Tree(Vec<Tree>);
            impl fmt::Display for Tree { fn fmt(&self, f: F) -> R { f.write_str(&self.0[0].to_string()) } }
        ";
        cycles_of(source, &["<Tree as Display>::fmt"]);
        let source = "
            struct Text(Rc<str>, Named); struct Named { name: String } struct Tree(Vec<Text>);
            impl From<String> for Text { fn from(s: String) -> Text { Text(s.into(), Named { name: s.into() }) } }
            impl From<&str> for Named { fn from(s: &str) -> Named { let n: Named; n.name = s.into(); n } }
            fn text(s: &str) -> Result<String, E> { match s { \"\" => Ok(s.into()), s => { s.try_into()? } } }
            impl TryFrom<&str> for Named { fn try_from(s: &str) -> Named { text(s) } }
        ";
        cycles_of(source, &[]);
        cycles_of(
            &source.replace("Rc<str>", "Box<Text>"),
            &["<Text as From>::from"],
        );
        cycles_of(
            &source.replace("name: String", "name: Box<Named>"),
            &["<Named as From>::from"],
        );
        cycles_of(
            &source.replace("Result<String, E>", "Named"),
            &["<Named as TryFrom>::try_from", "text"],
        );
        for turned in [
            "let one: Copy = t.0[0].into(); todo!()",
            "Copy(t.0.iter().map(|one| one.into()).collect())",
            "Copy(t.0.iter().map(Into::into).collect())",
            "Copy(t.0.iter().map(Copy::from).collect())",
        ] {
            let source = format!(
                "struct Tree(Vec<Tree>); struct Copy(Vec<Copy>);
                 impl From<&Tree> for Copy {{ fn from(t: &Tree) -> Copy {{ {turned} }} }}"
            );
            cycles_of(&source, &["<Copy as From>::from"]);
        }
    }

    /// What `serde` calls back: the visitor given to a deserializer, the seed or the type of what
    /// is next (0.41 #21).
    #[test]
    fn what_serde_calls_back_is_seen() {
        let source = "
            struct Node(Vec<Node>); struct Seen;
            impl<'de> Deserialize<'de> for Node {
                fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Node, D::Error> { d.deserialize_any(Seen) }
            }
            impl<'de> Visitor<'de> for Seen {
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> { NEXT }
            }
        ";
        for next in [
            "while let Some(node) = seq.next_element::<Node>()? {} todo!()",
            "let node: Option<Node> = seq.next_element()?; todo!()",
            "let node: Node = seq.next_value()?; todo!()",
            "seq.next_element_seed(Seed)",
        ] {
            let source = source.replace("NEXT", next)
                + "struct Seed; impl DeserializeSeed for Seed {
                       fn deserialize<D>(self, d: D) { Node::deserialize(d) } }";
            let mut paths = vec![
                "<Node as Deserialize>::deserialize",
                "<Seen as Visitor>::visit_seq",
            ];
            if next.contains("Seed") {
                paths.insert(1, "<Seed as DeserializeSeed>::deserialize");
            }
            cycles_of(&source, &paths);
        }
        cycles_of(&source.replace("NEXT", "seq.next_element::<u8>()"), &[]);
        // A derived impl reads by those of its fields' types, which take no `self`.
        let source = "
            #[derive(Deserialize)] struct Outer { inner: Inner }
            impl Deserialize for Inner {
                fn deserialize<D>(d: D) -> Result<Inner, E> { Outer::deserialize(d) }
            }
            struct Inner(Vec<u8>);
        ";
        let paths = [
            "<Inner as Deserialize>::deserialize",
            "<Outer as Deserialize>::deserialize",
        ];
        cycles_of(source, &paths);
        // A `serde_json::Value` asked for by its type.
        let source = "
            fn typed<A: MapAccess>(mut map: A) { map.next_value::<serde_json::Value>() }
            fn told<A: MapAccess>(mut map: A) { let v: serde_json::Value = map.next_value()?; }
            fn text<A: MapAccess>(mut map: A) { map.next_value::<String>() }
            fn by_reference<S>(v: &Held, s: S) { s.serialize_field(\"x\", &v.json) }
            struct Held { json: Box<serde_json::Value> }
            impl Drop for Held { fn drop(&mut self) { drop_json(self.json) } }
        ";
        let report = report_in("jlens-core", &[("", source)], &[]);
        assert_eq!(told(&report), ["typed", "told", "by_reference"], "{report}");
    }

    /// A guard that answers guards nothing where nobody reads its answer, and those that tell
    /// something of WebAssembly alone guard nothing natively (0.41 #21).
    #[test]
    fn a_guard_whose_answer_is_not_read_does_not_guard() {
        let walk = "fn walk(n: u32) { GUARD walk(n - 1) }";
        for ignored in [
            "stack::above(0);",
            "let _ = stack::above(0);",
            "drop(stack::above(0));",
            "(stack::above(0));",
            "stack::exhausted();",
            // Always false natively.
            "if stack::exhausted() { return }",
            "stack::serialized()?;",
        ] {
            cycles_of(&walk.replace("GUARD", ignored), &["walk"]);
        }
        for read in [
            "if !stack::above(0) { return }",
            "let room = stack::above(0); if !room { return }",
            "match stack::above(0) { true => {} false => return }",
            "stack::drop_held(n);",
        ] {
            cycles_of(&walk.replace("GUARD", read), &[]);
        }
        // In wasm32, those that look at its stack stop, and `grow` does not.
        for (guard, stops) in [
            ("if stack::exhausted() { return }", true),
            ("stack::serialized()?;", true),
            ("stack::exhausted();", false),
            ("let _ = stack::exhausted();", false),
        ] {
            let source = walk
                .replace("GUARD", guard)
                .replace("walk(n - 1)", "stack::grow(|| walk(n - 1))");
            let report = report_in("jlens-core", &[("", &source)], &[]);
            assert_eq!(report.is_empty(), stops, "{guard}: {report}");
        }
    }

    #[test]
    fn json_values_copied_compared_and_written_in_the_libraries() {
        let source = "
            use serde_json::{Map, Value as Json, json};
            struct Seen(u8);
            impl Seen { fn capture(&self) -> Option<Json> { todo!() } fn code(&self) -> u8 { self.0 } }
            enum Outcome { Value(Seen), Error(Seen) }
            fn outcome(o: Outcome) -> Json {
                match o {
                    Outcome::Value(v) => json!({\"value\": v.capture()}),
                    Outcome::Error(e) => json!({\"error\": {\"code\": e.code(), \"list\": [1, null]}}),
                }
            }
            fn again(v: &Json) { let w = serde_json::to_value(v).unwrap(); jlens_core::drop_json(w); }
            fn same(a: &Json, b: &Json) -> bool { a == b }
            fn text(v: &Json) -> String { v.to_string() }
            fn shown(v: &Json) -> String { format!(\"`{v}`\") }
            fn listed(v: &[Json]) -> String { serde_json::to_string(v).unwrap() }
            fn scalar(v: &str) -> String { format!(\"`{v}` {}\", v.len()) }
            #[derive(Clone, PartialEq, Serialize)]
            struct Held { fields: Map<String, Json> }
            struct Emptied { value: Json }
            impl Drop for Emptied { fn drop(&mut self) { jlens_core::drop_json(self.value.take()) } }
            struct Kept { value: Json }
            impl Drop for Kept { fn drop(&mut self) { drop_it() } }
        ";
        for library in ["jlens-core", "jlens-schema"] {
            let report = report_in(library, &[("", source)], &[]);
            let mut told = told(&report);
            told.sort_unstable();
            assert_eq!(
                told,
                [
                    "<Held as Clone>::clone",
                    "<Held as Drop>::drop",
                    "<Held as PartialEq>::eq",
                    "<Held as Serialize>::serialize",
                    "<Kept as Drop>::drop",
                    "again",
                    "listed",
                    "outcome",
                    "same",
                    "shown",
                    "text",
                ],
                "{report}"
            );
        }
        // Not a library: it runs on threads of its own.
        assert_eq!(report_in("jlens-cli", &[("", source)], &[]), "");
    }
}
