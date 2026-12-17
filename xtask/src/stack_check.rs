//! `cargo xtask stack-check`: recursion without the stack's guard.
//!
//! The rule "recursive code over syntax trees or values goes through
//! `jlens_core::stack::{grow, exhausted}`" (AGENTS.md) used to be kept by review alone. This
//! reads the Rust of each crate in `crates/` with `syn`, builds the graph of the calls between
//! its functions, and fails on a cycle of calls none of whose functions calls `stack::grow`,
//! `exhausted` or `above`, or a helper of theirs: a check that takes no argument (`stack_short()`),
//! or a function that takes a closure, does not call itself, and runs the closure under a guard
//! (`nest(depth, step)` calls `stack::grow(step)`) or gives it a check's answer
//! (`nested_drop`). A recursive walk that takes a visitor, as `Node::walk`, guards its own
//! recursion, not its callers'.
//!
//! A call reaches the functions of its crate that bear its name and that its form allows:
//! `f()` the free functions of its module (or of the module it was imported from), `m::f()` those
//! of `m`, `T::f()` the functions of `T`, `x.f()` the methods of `x`'s type when the check can
//! tell it (`self`, a field of it, a typed parameter or `let`, `T::new()`, a value of another
//! crate), else every method named `f`; a method called on a value of unknown type reaches no
//! helper of the guards. A value whose type is a generic parameter reaches only the impls of the
//! crate's own traits, and a type of another crate only the crate's trait impls on it. A clone,
//! `==` or `!=`, hash or serialization of a collection ([`COLLECTIONS`], a slice, an array)
//! reaches that of the types it holds. So a cycle can still be false (a method that calls a
//! method of the same name of a value whose type the check cannot tell); it is listed in
//! [`EXCEPTIONS`] with its reason, as is a true one whose depth is bounded otherwise (a syntax
//! tree the parser caps at 1,000 levels, a recursion of `jlens-regress` kept as upstream's). A
//! listed function counts as guarded; `path::*` lists the functions whose path starts with
//! `path`, such as those of a type or of a crate. A method of the standard library's (`len`,
//! `insert`, `clone`, [`STD_METHODS`]) called on a value whose type the check cannot tell is
//! taken as the standard library's, so a recursion through it is not seen.
//!
//! Three more kinds of recursion show in no call (0.40 #9):
//!
//! - The impls the compiler writes: the drop of a type's fields, and the derived `Clone`,
//!   `PartialEq`, `Hash` and `Serialize` ([`DERIVED`]). Each is a function of the graph, named as
//!   the impl it stands for (`ast::<Node as Clone>::clone`), that calls the same method of the
//!   crate's types its fields hold, through the standard library's containers and type aliases:
//!   a type that holds itself makes a cycle. A drop or a clone does not follow a reference, a
//!   clone not an `Rc`, a serialization not a field `serde` skips or serializes with a function
//!   of its own. A manual impl replaces the derived one, and its body is read as any other.
//!   Types are told apart by name, merged across modules, so a type that holds another of the
//!   same name makes a false cycle.
//! - In the crates built for wasm32 ([`WASM`]), where `grow` does nothing, a cycle that only
//!   `grow` (or a helper of it, such as `value::nest`) guards; `exhausted` and `above` stop one.
//!   Listed as `wasm32: crate::path`, so that the listing leaves the check of the other targets.
//! - In the bindings ([`BINDINGS`]), a `serde_json::Value` cloned, dropped with `drop(..)`, or
//!   made by `serde_json::to_value` in a function that calls neither `drop_json` nor a guard:
//!   `serde_json` clones, drops and builds one by recursion. And `serde_json::from_value`, which
//!   drops by recursion what it does not move, all of the value when it fails:
//!   `jlens_core::deserialize_json` reads it by reference, then drops it with `drop_json`. And a
//!   value the function owns that a `match` arm leaves unbound (`Some(_)`) with no `drop_json`
//!   in the arm, that a `let … else` refuses with none in its `else`, or that an `if let` on a
//!   value it makes does not match (0.40 #33): listed as `refuses: crate::path`, apart from the
//!   rest. A value dropped where it goes out of scope is not seen: the bindings' tests on threads
//!   of 128 KiB keep those.
//!
//! What the check cannot see: calls through closures stored and called later, trait objects and
//! function pointers held in values, code inside macros whose arguments are not expressions,
//! derived `Debug` (for tests and diagnostics), and test code (items under `#[cfg(test)]` are left out of
//! every reading). Nor a manual `Serialize` that hands a field to the serializer by reference
//! (`serialize_field("x", &self.children)`), nor the type of a `for` loop's variable.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{
    Attribute, Expr, FnArg, GenericArgument, Generics, ImplItem, Item, Pat, PathArguments, Token,
    TraitItem, Type, TypeParamBound, UseTree,
};

/// The file of exceptions, beside this one's crate.
const EXCEPTIONS: &str = "xtask/stack-check.txt";

/// The functions of `jlens_core::stack` that guard a recursive step.
const GUARDS: [&str; 3] = ["grow", "exhausted", "above"];

/// The crates built for wasm32, where `grow` does nothing: a recursion there stops only by
/// `exhausted` or `above`.
const WASM: [&str; 3] = ["jlens-core", "jlens-schema", "jlens-wasm"];

/// What starts the exceptions of the check for wasm32.
const WASM32: &str = "wasm32: ";

/// What starts the exceptions for a `serde_json::Value` refused in the bindings
/// ([`JsonUse::Refuses`]).
const REFUSES: &str = "refuses: ";

/// The crates that bind jlens to another language, whose `serde_json::Value`s may be as deep as
/// a result (1,000 levels) on a thread of the host's, as small as 128 KiB: there a clone, a
/// `drop` or a `to_value` goes through `drop_json` or a guard.
const BINDINGS: [&str; 3] = ["jlens-capi", "jlens-python", "jlens-wasm"];

/// The traits whose derived impls (and the drop of a type's fields, which the compiler always
/// writes) follow the type's fields by recursion, with the method each calls on a field. A
/// derived `Debug` is left out: it formats values for tests and diagnostics.
const DERIVED: [(&str, &str); 5] = [
    ("Drop", "drop"),
    ("Clone", "clone"),
    ("PartialEq", "eq"),
    ("Hash", "hash"),
    ("Serialize", "serialize"),
];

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

/// Methods of [`DERIVED`] that a collection does through what it holds (`ne` through `eq`).
fn held_method(method: &str) -> Option<&'static str> {
    match method {
        "clone" | "to_owned" | "to_vec" => Some("clone"),
        "eq" | "ne" => Some("eq"),
        "hash" => Some("hash"),
        "serialize" => Some("serialize"),
        _ => None,
    }
}

/// Methods that return the value they are called on, or the value a [`WRAPPERS`] holds.
const TRANSPARENT: [&str; 22] = [
    "clone",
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
        crates.push((name, read_crate(&sources)?));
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
        "recursion without the stack's guard; guard it with jlens_core::stack (grow, exhausted, \
         above), or list it in {EXCEPTIONS} with its reason"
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
    /// Whether it takes `self`, so that a method call can reach it.
    has_self: bool,
    /// Whether it takes no argument, `self` included.
    no_inputs: bool,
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
    /// does nothing.
    stops: bool,
    /// Whether the compiler writes it: a derived impl, or the drop of a type's fields.
    derived: bool,
    /// What it does with a `serde_json::Value` that recurses: [`JsonUse`].
    json: BTreeSet<JsonUse>,
    /// Whether it calls `drop_json`.
    drops_json: bool,
}

/// What a function does with a `serde_json::Value`, whose clone, drop and conversion recurse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum JsonUse {
    /// `value.clone()`.
    Clones,
    /// `drop(value)`.
    Drops,
    /// `serde_json::to_value(..)`, whose result is dropped by recursion unless `drop_json`
    /// drops it.
    Converts,
    /// `serde_json::from_value(..)`, which drops its argument by recursion.
    Reads,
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
    /// A generic parameter.
    Bound,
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

impl Ty {
    /// The type whose methods a call on a value of this type reaches.
    fn base(&self) -> &Ty {
        match self {
            Ty::Holds(base, _) => base,
            ty => ty,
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
                if matches!(callee, Callee::Method(Ty::Unknown, _)) {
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
                // A function declared in another's body is called from its module only.
                return f.kind == Kind::Free
                    && f.name == *name
                    && match scope {
                        Scope::Glob(m) => !f.nested || f.module == *m,
                        Scope::Exactly(m) => f.module == *m,
                        Scope::Within(m) if f.nested => f.module == *m,
                        Scope::Within(m) => {
                            m.is_empty()
                                || f.module == *m
                                || f.module.starts_with(&format!("{m}::"))
                        }
                    };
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
            Ty::Bound => {
                let t = f.implements.as_ref().or(f.owner.as_ref());
                f.kind != Kind::Inherent && t.is_some_and(|t| self.traits.contains(t))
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
                        "a cycle of calls that only stack::grow guards, which does nothing in \
                         wasm32 (stop it with stack::exhausted or above)",
                        &cycle,
                    );
                }
            }
        }
        if BINDINGS.contains(&name.as_str()) {
            for f in functions {
                let found: Vec<(JsonUse, &str)> = f
                    .json
                    .iter()
                    .filter(|&&u| u != JsonUse::Converts || !(f.drops_json || f.guarded))
                    .map(|&u| (u, match u {
                        JsonUse::Clones => "clones a serde_json::Value by recursion",
                        JsonUse::Drops => "drops a serde_json::Value by recursion (drop_json)",
                        JsonUse::Converts => {
                            "converts with serde_json::to_value and drops the result by \
                             recursion (drop_json)"
                        }
                        JsonUse::Reads => {
                            "reads with serde_json::from_value, which drops the value by \
                             recursion (jlens_core::deserialize_json)"
                        }
                        JsonUse::Refuses => {
                            "refuses a serde_json::Value it owns in a match arm, a let … else or \
                             an if let, and drops it by recursion (bind it and drop_json it)"
                        }
                    }))
                    .collect();
                for (u, what) in found {
                    // A refusal is listed on its own, as `refuses: path`: a listing of what a
                    // function converts does not hide it.
                    let key = match u {
                        JsonUse::Refuses => exception(exceptions, &format!("{REFUSES}{name}"), f),
                        _ => listed(f),
                    };
                    if let Some(key) = key {
                        used.insert(key);
                        continue;
                    }
                    report.push_str(&format!(
                        "{name}: {} ({}) {what}\n",
                        f.path,
                        f.file.display()
                    ));
                }
            }
        }
    }
    for key in exceptions.keys() {
        if !used.contains(key) {
            report.push_str(&format!(
                "{EXCEPTIONS}: {key} is in no unguarded cycle any longer; remove it\n"
            ));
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

/// What the files of a crate declare, for resolving names.
#[derive(Default)]
struct Declarations {
    /// The paths of its modules, the root's empty.
    modules: BTreeSet<String>,
    traits: BTreeSet<String>,
    /// The fields of each struct, by the struct's name (structs of the same name merged).
    fields: BTreeMap<String, BTreeMap<String, Ty>>,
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
    /// The names it gives `serde_json::Value`.
    json: BTreeSet<String>,
}

/// Reads the functions of a crate.
fn read_crate(sources: &[Source]) -> Result<Crate> {
    let mut files = Vec::new();
    for source in sources {
        files.push(
            syn::parse_file(&source.text)
                .with_context(|| format!("reading {}", source.file.display()))?,
        );
    }
    let mut declared = Declarations::default();
    declared.modules.insert(String::new());
    for (source, file) in sources.iter().zip(&files) {
        let mut module = String::new();
        for segment in source.module.split("::").filter(|s| !s.is_empty()) {
            module = join(&module, segment);
            declared.modules.insert(module.clone());
        }
        modules_and_traits(&file.items, &source.module, &mut declared);
    }
    let imports: Vec<Imports> = sources
        .iter()
        .zip(&files)
        .map(|(source, file)| {
            let mut imports = Imports::default();
            uses(&file.items, &source.module, &declared, &mut imports);
            imports
        })
        .collect();
    for ((source, file), imports) in sources.iter().zip(&files).zip(&imports) {
        let mut fields = BTreeMap::new();
        struct_fields(&file.items, &source.module, &declared, imports, &mut fields);
        for (name, f) in fields {
            declared.fields.entry(name).or_default().extend(f);
        }
    }
    // Twice: the first reading gives the types the functions return, which the second uses.
    let mut krate = Crate::default();
    for pass in 0..2 {
        krate.functions.clear();
        for ((source, file), imports) in sources.iter().zip(&files).zip(&imports) {
            let mut collector = Collector {
                declared: &declared,
                imports,
                file: &source.file,
                out: &mut krate.functions,
            };
            let at = At {
                scope: source.module.clone(),
                module: source.module.clone(),
                nested: false,
            };
            collector.items(&file.items, &at, &BTreeSet::new());
        }
        if pass == 0 {
            for f in krate.functions.iter().filter(|f| !f.foreign) {
                let key = (f.owner.clone(), f.name.clone());
                let returns = declared.returns.entry(key).or_insert(f.returns.clone());
                if *returns != f.returns {
                    *returns = Ty::Unknown;
                }
            }
        }
    }
    derived_impls(sources, &files, &declared, &imports, &mut krate.functions);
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
    /// The types of its fields, each with whether `serde` skips it when serializing.
    fields: Vec<(&'a Type, bool)>,
}

/// A type alias of a crate, followed where a field names it.
struct Alias<'a> {
    ty: &'a Type,
    source: usize,
}

/// Adds the impls the compiler writes, as functions: the drop of each type's fields, and each
/// impl of [`DERIVED`] a type derives. Each calls the same method of the crate's types its fields
/// hold, through the containers of the standard library and of other crates; the drop of a type
/// with a `Drop` impl of its own is that impl's, whose body the check reads.
fn derived_impls<'a>(
    sources: &'a [Source],
    files: &'a [syn::File],
    declared: &Declarations,
    imports: &[Imports],
    functions: &mut Vec<Function>,
) {
    let mut types = Vec::new();
    let mut aliases = BTreeMap::new();
    for (i, (source, file)) in sources.iter().zip(files).enumerate() {
        type_decls(
            &file.items,
            &source.module,
            i,
            &source.file,
            &mut types,
            &mut aliases,
        );
    }
    let own: BTreeSet<&str> = types.iter().map(|t| t.name.as_str()).collect();
    // Names that two types bear, whose impls are told apart by their modules.
    let mut seen = BTreeSet::new();
    let shared: BTreeSet<&str> = types
        .iter()
        .map(|t| t.name.as_str())
        .filter(|&n| !seen.insert(n))
        .collect();
    let held = Held {
        own: &own,
        aliases: &aliases,
        imports,
        sources,
        declared,
    };
    for t in &types {
        for (implements, method) in DERIVED {
            if implements != "Drop" && !t.derives.contains(implements) {
                continue;
            }
            let mut found = BTreeSet::new();
            for &(ty, skipped) in &t.fields {
                if !(implements == "Serialize" && skipped) {
                    held.types(ty, implements, t.source, &mut BTreeSet::new(), &mut found);
                }
            }
            let calls = found
                .into_iter()
                .map(|n| Callee::Method(Ty::Named(n), method.to_owned()));
            // A `Drop` of its own runs first and empties what the fields hold, or not: the check
            // reads its body as any other's.
            let manual = functions.iter().any(|f| {
                f.owner.as_deref() == Some(t.name.as_str())
                    && f.implements.as_deref() == Some(implements)
                    && !f.foreign
                    && (f.module == t.module || !shared.contains(t.name.as_str()))
            });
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
                has_self: true,
                no_inputs: false,
                takes_closure: false,
                wraps: None,
                gives: BTreeSet::new(),
                file: t.file.to_path_buf(),
                calls: calls.collect(),
                guarded: false,
                stops: false,
                derived: true,
                json: BTreeSet::new(),
                drops_json: false,
            });
        }
    }
}

fn type_decls<'a>(
    items: &'a [Item],
    module: &str,
    source: usize,
    file: &'a Path,
    types: &mut Vec<TypeDecl<'a>>,
    aliases: &mut BTreeMap<String, Alias<'a>>,
) {
    let skipped = |attrs: &[Attribute]| {
        attrs.iter().any(|a| {
            a.path().is_ident("serde")
                && a.meta.require_list().is_ok_and(|list| {
                    list.tokens.to_string().split(',').any(|arg| {
                        let arg = arg.trim();
                        arg == "skip"
                            || arg == "skip_serializing"
                            || arg.starts_with("serialize_with")
                            || arg.starts_with("with ")
                    })
                })
        })
    };
    for item in items {
        let (attrs, ident, fields): (_, _, Vec<(&Type, bool)>) = match item {
            Item::Struct(s) if !is_test(&s.attrs) => (
                &s.attrs,
                &s.ident,
                s.fields
                    .iter()
                    .map(|f| (&f.ty, skipped(&f.attrs)))
                    .collect(),
            ),
            Item::Enum(e) if !is_test(&e.attrs) => (
                &e.attrs,
                &e.ident,
                e.variants
                    .iter()
                    .flat_map(|v| {
                        let all = skipped(&v.attrs);
                        v.fields
                            .iter()
                            .map(move |f| (&f.ty, all || skipped(&f.attrs)))
                    })
                    .collect(),
            ),
            Item::Type(t) if !is_test(&t.attrs) => {
                aliases.insert(t.ident.to_string(), Alias { ty: &t.ty, source });
                continue;
            }
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let inner = join(module, &m.ident.to_string());
                    type_decls(items, &inner, source, file, types, aliases);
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
            fields,
        });
    }
}

/// Finds the crate's types a field's type holds, for an impl of a trait.
struct Held<'a> {
    own: &'a BTreeSet<&'a str>,
    aliases: &'a BTreeMap<String, Alias<'a>>,
    imports: &'a [Imports],
    sources: &'a [Source],
    declared: &'a Declarations,
}

impl Held<'_> {
    /// Adds to `found` the crate's types that `ty`, named in the file of `source`, holds where
    /// the impl of `implements` follows them: a drop or a clone does not follow a reference, a
    /// clone not an `Rc` or `Arc`, none a `Weak`, a `PhantomData`, a function or a trait object.
    fn types(
        &self,
        ty: &Type,
        implements: &str,
        source: usize,
        seen: &mut BTreeSet<String>,
        found: &mut BTreeSet<String>,
    ) {
        match ty {
            Type::Reference(r) if !matches!(implements, "Drop" | "Clone") => {
                self.types(&r.elem, implements, source, seen, found);
            }
            Type::Paren(p) => self.types(&p.elem, implements, source, seen, found),
            Type::Group(g) => self.types(&g.elem, implements, source, seen, found),
            Type::Slice(s) => self.types(&s.elem, implements, source, seen, found),
            Type::Array(a) => self.types(&a.elem, implements, source, seen, found),
            Type::Tuple(t) => {
                for elem in &t.elems {
                    self.types(elem, implements, source, seen, found);
                }
            }
            Type::Path(p) if p.qself.is_none() => {
                let path = &p.path;
                let names: Vec<String> =
                    path.segments.iter().map(|s| s.ident.to_string()).collect();
                let name = names.last().map_or("", String::as_str);
                if matches!(name, "PhantomData" | "Weak")
                    || (implements == "Clone" && matches!(name, "Rc" | "Arc"))
                {
                    return;
                }
                let imports = &self.imports[source];
                let candidate = match names.as_slice() {
                    [single] if imports.external.contains(single) => None,
                    [single] => Some(
                        imports
                            .local
                            .get(single)
                            .map_or_else(|| single.clone(), |(_, own)| own.clone()),
                    ),
                    [prefix @ .., _]
                        if path.leading_colon.is_none()
                            && self
                                .declared
                                .module(prefix, &self.sources[source].module)
                                .is_some() =>
                    {
                        Some(name.to_owned())
                    }
                    _ => None,
                };
                if let Some(candidate) = candidate {
                    if self.own.contains(candidate.as_str()) {
                        found.insert(candidate.clone());
                    }
                    if let Some(alias) = self.aliases.get(&candidate)
                        && seen.insert(candidate)
                    {
                        self.types(alias.ty, implements, alias.source, seen, found);
                    }
                }
                for segment in &path.segments {
                    if let PathArguments::AngleBracketed(args) = &segment.arguments {
                        for arg in &args.args {
                            if let GenericArgument::Type(t) = arg {
                                self.types(t, implements, source, seen, found);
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

fn modules_and_traits(items: &[Item], module: &str, declared: &mut Declarations) {
    for item in items {
        match item {
            Item::Mod(m) if !is_test(&m.attrs) => {
                let inner = join(module, &m.ident.to_string());
                declared.modules.insert(inner.clone());
                if let Some((_, items)) = &m.content {
                    modules_and_traits(items, &inner, declared);
                }
            }
            Item::Trait(t) if !is_test(&t.attrs) => {
                declared.traits.insert(t.ident.to_string());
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
        UseTree::Glob(_) => imports.globs = true,
        UseTree::Group(g) => {
            for tree in &g.items {
                use_tree(tree, prefix, module, declared, imports);
            }
        }
    }
}

fn struct_fields(
    items: &[Item],
    module: &str,
    declared: &Declarations,
    imports: &Imports,
    out: &mut BTreeMap<String, BTreeMap<String, Ty>>,
) {
    for item in items {
        match item {
            Item::Struct(s) if !is_test(&s.attrs) => {
                let names = Names {
                    declared,
                    imports,
                    module: module.to_owned(),
                    self_ty: Ty::Named(s.ident.to_string()),
                    generics: generic_names(&s.generics, &BTreeSet::new()),
                };
                let fields = out.entry(s.ident.to_string()).or_default();
                for (i, field) in s.fields.iter().enumerate() {
                    let name = field
                        .ident
                        .as_ref()
                        .map_or_else(|| i.to_string(), ToString::to_string);
                    fields.insert(name, names.ty(&field.ty));
                }
            }
            Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, items)) = &m.content {
                    let inner = join(module, &m.ident.to_string());
                    struct_fields(items, &inner, declared, imports, out);
                }
            }
            _ => {}
        }
    }
}

fn generic_names(generics: &Generics, outer: &BTreeSet<String>) -> BTreeSet<String> {
    let mut names = outer.clone();
    names.extend(generics.type_params().map(|p| p.ident.to_string()));
    names
}

fn starts_upper(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// Resolves the names of types and calls in one function (or struct) of a file.
struct Names<'a> {
    declared: &'a Declarations,
    imports: &'a Imports,
    module: String,
    self_ty: Ty,
    generics: BTreeSet<String>,
}

impl Names<'_> {
    /// The type a single name stands for.
    fn type_name(&self, name: &str) -> Ty {
        if self.generics.contains(name) {
            Ty::Bound
        } else if name == "Self" {
            self.self_ty.clone()
        } else if self.imports.json.contains(name) {
            Ty::Json
        } else if self.imports.external.contains(name) {
            Ty::External(name.to_owned())
        } else if let Some((_, own)) = self.imports.local.get(name) {
            Ty::Named(own.clone())
        } else {
            Ty::Named(name.to_owned())
        }
    }

    /// The module of the crate a path that starts with `prefix` names.
    fn module_of(&self, prefix: &[String]) -> Option<String> {
        let (first, rest) = prefix.split_first()?;
        if let Some((module, name)) = self.imports.local.get(first) {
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
        if self.imports.external.contains(first) {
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
        if WRAPPERS.contains(&name.as_str()) {
            if let PathArguments::AngleBracketed(args) = &last.arguments
                && let Some(inner) = args.args.iter().find_map(|a| match a {
                    GenericArgument::Type(t) => Some(t),
                    _ => None,
                })
            {
                return self.ty(inner);
            }
            return Ty::Unknown;
        }
        let segments: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let ty = match segments.split_last() {
            _ if path.leading_colon.is_some() => Ty::External(name.clone()),
            Some((_, [])) => self.type_name(&name),
            Some((_, prefix)) if starts_upper(&prefix[0]) => Ty::Unknown,
            Some((_, prefix)) if self.module_of(prefix).is_some() => Ty::Named(name.clone()),
            _ => Ty::External(name.clone()),
        };
        match (&ty, &last.arguments) {
            (Ty::Named(_) | Ty::External(_), PathArguments::AngleBracketed(args))
                if COLLECTIONS.contains(&name.as_str()) =>
            {
                let held = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        GenericArgument::Type(t) => Some(self.ty(t)),
                        _ => None,
                    })
                    .collect();
                Ty::Holds(Box::new(ty), held)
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
        let Some(first) = prefix.first() else {
            if self.imports.external.contains(name) {
                return None;
            }
            if let Some((module, own)) = self.imports.local.get(name) {
                return Some(Callee::Free(Scope::Within(module.clone()), own.clone()));
            }
            let scope = match self.imports.globs {
                true => Scope::Glob(self.module.clone()),
                false => Scope::Exactly(self.module.clone()),
            };
            return Some(Callee::Free(scope, name.clone()));
        };
        if starts_upper(first) {
            let ty = match prefix.len() {
                1 => self.type_name(first),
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
    imports: &'a Imports,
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
    generics: &'a BTreeSet<String>,
}

impl Collector<'_> {
    fn items(&mut self, items: &[Item], at: &At, outer: &BTreeSet<String>) {
        for item in items {
            self.item(item, at, outer);
        }
    }

    fn item(&mut self, item: &Item, at: &At, outer: &BTreeSet<String>) {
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
                    self.items(items, &inner, &BTreeSet::new());
                }
            }
            Item::Impl(i) if !is_test(&i.attrs) => {
                let generics = generic_names(&i.generics, outer);
                let names = Names {
                    declared: self.declared,
                    imports: self.imports,
                    module: at.module.clone(),
                    self_ty: Ty::Unknown,
                    generics: generics.clone(),
                };
                let self_ty = names.ty(&i.self_ty);
                let ty = match self_ty.base() {
                    Ty::Named(n) | Ty::External(n) | Ty::Trait(n) => n.clone(),
                    Ty::Json => "Value".to_owned(),
                    Ty::Bound | Ty::Unknown | Ty::Holds(..) => "_".to_owned(),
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
                let generics = generic_names(&t.generics, outer);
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
                imports: self.imports,
                module: at.module.clone(),
                self_ty: owner.self_ty.clone(),
                generics: generic_names(&sig.generics, owner.generics),
            },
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
            if let FnArg::Typed(t) = input
                && let Pat::Ident(i) = &*t.pat
            {
                let ty = body.names.ty(&t.ty);
                if holds_reference(&t.ty) {
                    body.borrowed.insert(i.ident.to_string());
                }
                body.locals.insert(i.ident.to_string(), ty);
            }
        }
        let returns = match &sig.output {
            syn::ReturnType::Default => Ty::Named("()".to_owned()),
            syn::ReturnType::Type(_, ty) => body.names.ty(ty),
        };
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
            has_self: sig.receiver().is_some(),
            no_inputs: sig.inputs.is_empty(),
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
        self.items(&nested, &inner, &BTreeSet::new());
    }
}

/// What a function's body calls.
struct Body<'a> {
    names: Names<'a>,
    /// The types of its parameters and `let`s, by name (shadowing not followed).
    locals: BTreeMap<String, Ty>,
    calls: BTreeSet<Callee>,
    guarded: bool,
    stops: bool,
    json: BTreeSet<JsonUse>,
    drops_json: bool,
    nested: Vec<Item>,
    /// The names of its closure parameters.
    closures: BTreeSet<String>,
    /// The parameters and `let`s that hold a reference, not a value they own.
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
                match self.type_of(&f.base).base() {
                    Ty::Named(t) => self
                        .names
                        .declared
                        .fields
                        .get(t)
                        .and_then(|fields| fields.get(&member))
                        .cloned()
                        .unwrap_or(Ty::Unknown),
                    _ => Ty::Unknown,
                }
            }
            Expr::Reference(r) => self.type_of(&r.expr),
            Expr::Paren(p) => self.type_of(&p.expr),
            Expr::Group(g) => self.type_of(&g.expr),
            Expr::Try(t) => self.type_of(&t.expr),
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => self.type_of(&u.expr),
            Expr::MethodCall(m) if TRANSPARENT.contains(&m.method.to_string().as_str()) => {
                self.type_of(&m.receiver)
            }
            Expr::MethodCall(m) => match self.type_of(&m.receiver) {
                // A map's value, or a list's item.
                Ty::Holds(_, held) if TAKES_ONE.contains(&m.method.to_string().as_str()) => {
                    held.last().cloned().unwrap_or(Ty::Unknown)
                }
                ty => match ty.base() {
                    Ty::Named(t) => self.returns(Some(t.clone()), &m.method.to_string()),
                    _ => Ty::Unknown,
                },
            },
            Expr::Struct(s) if s.qself.is_none() => self.names.path_type(&s.path),
            Expr::Call(c) => self.call_type(c),
            Expr::Lit(_) => Ty::Named("literal".to_owned()),
            Expr::Macro(m) if m.mac.path.is_ident("vec") || m.mac.path.is_ident("format") => {
                Ty::Named("Vec".to_owned())
            }
            Expr::Macro(m) if last_segment(&m.mac.path) == "json" => Ty::Json,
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
            Some(Callee::Assoc(Ty::Named(t), f)) => match self.returns(Some(t.clone()), &f) {
                Ty::Unknown
                    if starts_upper(&f) || matches!(f.as_str(), "new" | "default" | "from") =>
                {
                    Ty::Named(t)
                }
                ty => ty,
            },
            Some(Callee::Free(_, f)) => self.returns(None, &f),
            Some(_) => Ty::Unknown,
        }
    }

    /// The type the functions of `owner` named `name` return, if they agree.
    fn returns(&self, owner: Option<String>, name: &str) -> Ty {
        self.names
            .declared
            .returns
            .get(&(owner, name.to_owned()))
            .cloned()
            .unwrap_or(Ty::Unknown)
    }

    fn path(&mut self, path: &syn::ExprPath) {
        if path.qself.is_some() {
            if let Some(last) = path.path.segments.last() {
                self.call(Callee::Assoc(Ty::Unknown, last.ident.to_string()));
            }
        } else if let Some(callee) = self.names.callee(&path.path) {
            self.call(callee);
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
        if let Some(held_method) = held_method(method) {
            let mut held = Vec::new();
            ty.held(&mut held);
            for t in held {
                if t == Ty::Json && held_method == "clone" {
                    self.json.insert(JsonUse::Clones);
                }
                self.call(Callee::Method(t, held_method.to_owned()));
            }
        }
        self.call(Callee::Method(ty, method.to_owned()));
    }

    /// Whether `expr` is a `serde_json::Value` (or an `Option` of one) that the function owns:
    /// one it makes, or a parameter or `let` that holds no reference.
    fn owns_json(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Paren(p) => self.owns_json(&p.expr),
            Expr::Group(g) => self.owns_json(&g.expr),
            Expr::Try(t) => self.owns_json(&t.expr),
            Expr::Path(p) => {
                p.path
                    .get_ident()
                    .is_some_and(|i| !self.borrowed.contains(&i.to_string()))
                    && self.type_of(expr) == Ty::Json
            }
            Expr::MethodCall(m) => {
                let method = m.method.to_string();
                let by_value = if TRANSPARENT.contains(&method.as_str()) {
                    matches!(
                        method.as_str(),
                        "unwrap"
                            | "expect"
                            | "unwrap_or_else"
                            | "unwrap_or_default"
                            | "map_err"
                            | "ok_or"
                            | "ok_or_else"
                    ) && self.owns_json(&m.receiver)
                } else {
                    TAKES_ONE.contains(&method.as_str()) || method == "take"
                };
                by_value && self.type_of(expr) == Ty::Json
            }
            Expr::Call(_) | Expr::Macro(_) => self.type_of(expr) == Ty::Json,
            _ => false,
        }
    }
}

/// Whether a pattern leaves a part of the value it matches unbound: `_`, `..`, or a struct
/// pattern with `..`.
fn refuses(pat: &Pat) -> bool {
    match pat {
        Pat::Wild(_) | Pat::Rest(_) => true,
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

/// Whether code calls `drop_json`.
fn calls_drop_json(visit: impl FnOnce(&mut DropsJson)) -> bool {
    let mut found = DropsJson(false);
    visit(&mut found);
    found.0
}

/// Finds a call of `drop_json`.
struct DropsJson(bool);

impl<'ast> Visit<'ast> for DropsJson {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(p) = &*call.func
            && p.path
                .segments
                .last()
                .is_some_and(|s| s.ident == "drop_json")
        {
            self.0 = true;
        }
        syn::visit::visit_expr_call(self, call);
    }
}

impl<'ast> Visit<'ast> for Body<'_> {
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let mut guard = None;
        let mut closure = false;
        if let Expr::Path(p) = &*call.func {
            let segments = &p.path.segments;
            let name = segments.last().unwrap().ident.to_string();
            // `stack::grow(..)`, or `grow(..)` imported from it.
            if GUARDS.contains(&name.as_str())
                && (segments.len() == 1 || segments.iter().any(|s| s.ident == "stack"))
            {
                self.guarded = true;
                self.stops |= name != "grow";
                guard = Some(name != "grow");
            }
            closure = segments.len() == 1 && self.closures.contains(&name);
            match name.as_str() {
                "drop_json" => self.drops_json = true,
                "to_value" if segments.len() == 1 || segments[0].ident == "serde_json" => {
                    self.json.insert(JsonUse::Converts);
                }
                "from_value" if segments.len() == 1 || segments[0].ident == "serde_json" => {
                    self.json.insert(JsonUse::Reads);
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
            if segments.len() == 1 && !closure {
                self.path(p);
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
        if ty == Ty::Json && matches!(call.method.to_string().as_str(), "clone" | "to_owned") {
            self.json.insert(JsonUse::Clones);
        }
        self.method(ty, &call.method.to_string());
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_binary(&mut self, binary: &'ast syn::ExprBinary) {
        // `a == b` and `a != b` call `PartialEq::eq`.
        if matches!(binary.op, syn::BinOp::Eq(_) | syn::BinOp::Ne(_)) {
            let ty = match self.type_of(&binary.left) {
                Ty::Unknown => self.type_of(&binary.right),
                ty => ty,
            };
            self.method(ty, "eq");
        }
        syn::visit::visit_expr_binary(self, binary);
    }

    fn visit_expr_path(&mut self, path: &'ast syn::ExprPath) {
        // A call by a path, or a function passed by its path, as in `.map(Self::walk)`; a single
        // name is more often a local than a function, and is taken only when called.
        if path.qself.is_some() || path.path.segments.len() > 1 {
            self.path(path);
        }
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
        if self.owns_json(&m.expr)
            && m.arms
                .iter()
                .any(|arm| refuses(&arm.pat) && !calls_drop_json(|v| v.visit_expr(&arm.body)))
        {
            self.json.insert(JsonUse::Refuses);
        }
        syn::visit::visit_expr_match(self, m);
    }

    fn visit_expr_let(&mut self, l: &'ast syn::ExprLet) {
        // An `if let` or `while let`: a value it makes is dropped when it does not match; one a
        // `let` holds stays there, for the code after it.
        if !matches!(&*l.expr, Expr::Path(_)) && !binds_whole(&l.pat) && self.owns_json(&l.expr) {
            self.json.insert(JsonUse::Refuses);
        }
        syn::visit::visit_expr_let(self, l);
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        syn::visit::visit_local(self, local);
        if let Some(init) = &local.init
            && let Some((_, diverge)) = &init.diverge
            && !binds_whole(&local.pat)
            && self.owns_json(&init.expr)
            && !calls_drop_json(|v| v.visit_expr(diverge))
        {
            self.json.insert(JsonUse::Refuses);
        }
        let (pat, ty) = match &local.pat {
            Pat::Type(t) => (&*t.pat, self.names.ty(&t.ty)),
            pat => (
                pat,
                local
                    .init
                    .as_ref()
                    .map_or(Ty::Unknown, |init| self.type_of(&init.expr)),
            ),
        };
        if let Pat::Ident(i) = pat {
            let name = i.ident.to_string();
            let borrowed = match &local.pat {
                Pat::Type(t) => holds_reference(&t.ty),
                _ => local
                    .init
                    .as_ref()
                    .is_some_and(|init| !self.owns_json(&init.expr)),
            };
            if borrowed {
                self.borrowed.insert(name.clone());
            } else {
                self.borrowed.remove(&name);
            }
            self.locals.insert(name, ty);
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // The arguments of `write!`, `assert!`, `vec!` and the like, when they are expressions.
        if let Ok(args) = mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
    }

    fn visit_item(&mut self, item: &'ast Item) {
        self.nested.push(item.clone());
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
        let krate = read_crate(&sources).unwrap();
        let exceptions = exceptions
            .iter()
            .map(|k| ((*k).to_owned(), "reason".to_owned()))
            .collect();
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
        let guarded = MUTUAL.replace("odd(n - 1)", "stack::grow(|| odd(n - 1))");
        assert_eq!(report(&guarded, &[]), "");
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
            stale.contains("fixture::leaf is in no unguarded cycle"),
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
        assert_eq!(
            report,
            "jlens-wasm: copy (lib.rs) clones a serde_json::Value by recursion\n\
             jlens-wasm: convert (lib.rs) converts with serde_json::to_value and drops the result \
             by recursion (drop_json)\n\
             jlens-wasm: gone (lib.rs) drops a serde_json::Value by recursion (drop_json)\n\
             jlens-wasm: read (lib.rs) reads with serde_json::from_value, which drops the value \
             by recursion (jlens_core::deserialize_json)\n"
        );
        assert_eq!(report_in("jlens-core", &[("", source)], &[]), "");
        let listed = report_in("jlens-wasm", &[("", source)], &["jlens-wasm::copy"]);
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
            "jlens-core: a cycle of calls that only stack::grow guards, which does nothing in \
             wasm32 (stop it with stack::exhausted or above):\n  grown (lib.rs)\n"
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
        assert_eq!(found, ["arm", "made", "tried"], "{report}");
        assert_eq!(report_in("jlens-core", &[("", source)], &[]), "");
    }
}
