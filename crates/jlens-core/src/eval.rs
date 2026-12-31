//! The tree-walking evaluator. Ported from jsonata-js `src/jsonata.js` (MIT).
//!
//! The structure mirrors the reference implementation function by function (`evaluatePath`,
//! `evaluateStep`, `evaluateTupleStep`, `evaluateFilter`, ...), because JSONata's semantics
//! around sequences, singleton arrays and tuple streams are defined by that code. Evaluation is
//! synchronous; there is no equivalent of jsonata-js's async functions.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};

use indexmap::IndexMap;
use web_time::{Duration, Instant};

use crate::ast::{
    Ast, BinaryOp, FallbackOp, Node, NodeKind, Param, SortTerm, Span, Stage, TemplatePart,
    TransformDef,
};
use crate::audit::{Branch, EvalInfo, Outcome, Tracer, ValueRef};
use crate::error::{Error, Result};
use crate::functions::{self, Call, Picture, boolean};
use crate::output::Output;
use crate::regex::{self, Pattern, Patterns, Regex};
use crate::signature::Signature;
use crate::value::{
    self, CONS, Function, Held, KEEP_SINGLETON, Lambda, Map, OUTER_WRAPPER, Object, SEQUENCE,
    Shared, TUPLE_STREAM, Text, Value, Visits,
};

/// The variables a frame holds in a list; one more moves them to a table. A list of more
/// arguments counts a visit for each ([`Evaluator::visit_arguments`]).
const FEW_VARS: usize = 8;

/// The frames and the parameters that looking a variable up passes without counting them. An
/// evaluation that may pass more counts each as a visit ([`Evaluator::far`]).
const NEAR: usize = 64;

/// The bytes of the longest name kept in place: a [`Name`] takes 16 bytes.
const SHORT_NAME: usize = 14;

/// The name under which the root frame keeps a host's variable `clone`, for the transforms to
/// copy with. No expression can write it, as the lexer ends a name at a space, so one that binds
/// `$clone` in that frame leaves the copier as it was (jsonata-js#871); a host's variable of
/// that name, which no expression could read, is ignored (0.36 #23). A field of the evaluator
/// holding it put Python's object constructor, with no transform, in a mode 10 to 13% slower in
/// some environments of the process on the M1 (0.36 #21).
const HOST_CLONE: &str = " clone";

/// A name in a frame. Each binding of a block or a tuple, each host variable and each built-in
/// looked up keeps one. Sharing the syntax tree's would count on one cache line for every thread
/// (0.26 #20), so a name is copied, and a short one, as most are, needs no allocation (0.27 #7).
/// At 24 bytes, a `Box<str>` beside 22 of them, [`Vars::One`] fills `Vars`, and `recursion`, which
/// binds no name, takes 3.5% more with `mimalloc`.
enum Name {
    Short(u8, [u8; SHORT_NAME]),
    // One pointer, as `Box<str>` takes two and would make the name 24 bytes.
    #[allow(clippy::box_collection)]
    Long(Box<String>),
}

impl Name {
    fn new(name: &str) -> Name {
        let len = name.len();
        if len > SHORT_NAME {
            return Name::Long(Box::new(name.to_owned()));
        }
        let mut bytes = [0; SHORT_NAME];
        bytes[..len].copy_from_slice(name.as_bytes());
        Name::Short(len as u8, bytes)
    }

    /// Whether this is `name`. Names are short, so a loop takes less than a call of `memcmp`:
    /// up to 7% of a block of nine names, measured.
    #[inline]
    fn is(&self, name: &str) -> bool {
        match self {
            Name::Short(len, bytes) => {
                usize::from(*len) == name.len()
                    && bytes.iter().zip(name.bytes()).all(|(a, b)| *a == b)
            }
            Name::Long(long) => long.as_str() == name,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        match self {
            Name::Short(len, bytes) => &bytes[..usize::from(*len)],
            Name::Long(name) => name.as_bytes(),
        }
    }
}

impl PartialEq for Name {
    fn eq(&self, other: &Name) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for Name {}

// A table looks a name up by its bytes, which `Borrow` requires to hash the same.
impl Hash for Name {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

impl std::borrow::Borrow<[u8]> for Name {
    fn borrow(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// The variables of a frame. A lambda's call makes a frame for its one or two parameters, and a
/// table for so few took a fifth of the time of a recursion under Linux: a seed for its hasher,
/// its control bytes set, each name hashed (ADR 0006, follow-up of 0.26 #18). A list holds them
/// until they are too many to search one by one, as in the root frame of an evaluation with
/// many bindings.
enum Vars<'a> {
    /// The call of a lambda, or of a partial application of one: the arguments, in the list
    /// that carried them, named by the parameters of the function, so that the call allocates
    /// neither a list nor the names (0.26 #20). A parameter past them is undefined.
    Call(Rc<Function<'a>>, Vec<Value<'a>>),
    /// A call whose body bound names of its own, with no block around them.
    Body(Box<Body<'a>>),
    /// A frame that binds nothing yet, or one name, as a block often does: no list (0.27 #7).
    Empty,
    One(Name, Value<'a>),
    Few(Vec<(Name, Value<'a>)>),
    Many(HashMap<Name, Value<'a>, foldhash::fast::RandomState>),
}

/// The variables of a [`Vars::Body`].
struct Body<'a> {
    function: Rc<Function<'a>>,
    values: Vec<Value<'a>>,
    /// The names the body bound that have no place in `values`, which hide the parameters: a
    /// parameter whose argument was left out may be one. Never a `Body` nor a `Call`. The
    /// arguments beside them stay where they are: moved to the table of a frame of many names,
    /// the 33,000 parameters of each call of a function took 2.7 GB within 40,000 steps (0.41
    /// #11).
    named: Vars<'a>,
}

impl<'a> Vars<'a> {
    fn get(&self, name: &str) -> Option<&Value<'a>> {
        match self {
            Vars::Call(function, values) => argument(function, values, name),
            Vars::Body(body) => body.get(name),
            Vars::Empty => None,
            Vars::One(n, value) => n.is(name).then_some(value),
            Vars::Few(vars) => vars.iter().find(|(n, _)| n.is(name)).map(|(_, v)| v),
            Vars::Many(vars) => vars.get(name.as_bytes()),
        }
    }

    fn set(&mut self, name: &str, value: Value<'a>) {
        match self {
            Vars::Call(function, values) => {
                if let Some(slot) = param(function, name).and_then(|i| values.get_mut(i)) {
                    *slot = value;
                } else {
                    *self = Vars::Body(Box::new(Body {
                        function: function.clone(),
                        values: std::mem::take(values),
                        named: Vars::One(Name::new(name), value),
                    }));
                }
            }
            Vars::Body(body) => {
                let place = param(&body.function, name);
                match place.and_then(|i| body.values.get_mut(i)) {
                    Some(slot) => *slot = value,
                    None => body.named.set(name, value),
                }
            }
            Vars::Empty => *self = Vars::One(Name::new(name), value),
            Vars::One(first, slot) if first.is(name) => *slot = value,
            Vars::One(..) => {
                if let Vars::One(first, old) = std::mem::replace(self, Vars::Empty) {
                    *self = Vars::Few(vec![(first, old), (Name::new(name), value)]);
                }
            }
            Vars::Few(vars) => {
                if let Some((_, slot)) = vars.iter_mut().find(|(n, _)| n.is(name)) {
                    *slot = value;
                } else if vars.len() < FEW_VARS {
                    vars.push((Name::new(name), value));
                } else {
                    let mut many: HashMap<_, _, _> = std::mem::take(vars).into_iter().collect();
                    many.insert(Name::new(name), value);
                    *self = Vars::Many(many);
                }
            }
            Vars::Many(vars) => {
                vars.insert(Name::new(name), value);
            }
        }
    }

    /// The parameters that a name looked up here may be compared with.
    fn params(&self) -> usize {
        let function = match self {
            Vars::Call(function, _) => function,
            Vars::Body(body) => &body.function,
            _ => return 0,
        };
        function.lambda().map_or(0, |l| l.def.params.len())
    }

    fn clear(&mut self) {
        match self {
            Vars::Few(vars) => vars.clear(),
            Vars::Many(vars) => vars.clear(),
            Vars::Call(..) | Vars::Body(_) | Vars::Empty | Vars::One(..) => *self = Vars::Empty,
        }
    }
}

impl<'a> Body<'a> {
    #[inline(never)]
    fn get(&self, name: &str) -> Option<&Value<'a>> {
        let named = self.named.get(name);
        named.or_else(|| argument(&self.function, &self.values, name))
    }
}

/// The argument in `values` of the parameter `name` of `function`: undefined when it was left
/// out, which hides an outer variable of that name.
#[inline]
fn argument<'v, 'a>(
    function: &Function<'a>,
    values: &'v [Value<'a>],
    name: &str,
) -> Option<&'v Value<'a>> {
    let place = param(function, name)?;
    Some(values.get(place).unwrap_or(&Value::Undefined))
}

/// The place of a parameter among those of the lambda `function` is, or applies partially. Of
/// two of one name the last holds, as when each was bound in turn.
#[inline]
fn param(function: &Function<'_>, name: &str) -> Option<usize> {
    match function {
        Function::Lambda(lambda) => lambda.def.params.iter().rposition(|n| n == name),
        _ => param_of_partial(function, name),
    }
}

/// [`param`] of a partial application: of two of one name, the last of those its call supplies
/// holds, which jsonata-js binds in a nearer frame than the others.
#[inline(never)]
fn param_of_partial(function: &Function<'_>, name: &str) -> Option<usize> {
    let Function::Partial { args, .. } = function else {
        return None;
    };
    let params = &function.lambda()?.def.params;
    let last = params.iter().rposition(|n| n == name)?;
    let supplied = |&i: &usize| matches!(args.get(i), Some(None)) && params[i] == name;
    Some((0..=last).rev().find(supplied).unwrap_or(last))
}

/// Whether a value can reach a frame, so that a frame holding it may be part of a cycle.
fn may_hold_frame(value: &Value<'_>) -> bool {
    matches!(
        value,
        Value::Function(_) | Value::Array(_) | Value::Object(_)
    )
}

/// A scope of variable bindings.
pub(crate) struct Frame<'a> {
    vars: RefCell<Vars<'a>>,
    parent: Option<Env<'a>>,
    /// In the root frame, the input of the evaluation (`$$`) when no binding of `$` hides it;
    /// keeping it out of `vars` spares every evaluation a binding.
    input: Value<'a>,
    /// In the root frame, the host functions, looked up when no frame holds a name; `None`
    /// when there are none.
    functions: Option<Arc<IndexMap<String, crate::HostFunction>>>,
}

/// A shared reference to a [`Frame`].
pub(crate) type Env<'a> = Rc<Frame<'a>>;

impl<'a> Frame<'a> {
    /// Whether dropping the frame may drop a value or a frame: when it holds alone an array,
    /// object or function, or a parent, or holds two, which may be one held twice. A single
    /// one held elsewhere too is freed, if ever, by the drop of what else holds it, which
    /// counts its own depth: the root frame of most evaluations holds its input so.
    fn holds_any(&mut self) -> bool {
        /// Whether `v` is held alone, or the second array, object or function of the frame.
        fn frees(v: &Value<'_>, holders: &mut u32) -> bool {
            if value::owned(v) {
                return true;
            }
            *holders += u32::from(value::holder(v));
            *holders > 1
        }
        let mut holders = 0;
        let vars = match self.vars.get_mut() {
            Vars::Empty => false,
            Vars::Call(function, values) => {
                holders = 1;
                Rc::strong_count(function) == 1 || values.iter().any(|v| frees(v, &mut holders))
            }
            // Rare: `take_held` tells whether it does.
            Vars::Body(_) => true,
            Vars::One(_, value) => frees(value, &mut holders),
            Vars::Few(vars) => vars.iter().any(|(_, v)| frees(v, &mut holders)),
            Vars::Many(vars) => vars.values().any(|v| frees(v, &mut holders)),
        };
        vars || frees(&self.input, &mut holders)
            || self
                .parent
                .as_ref()
                .is_some_and(|p| Rc::strong_count(p) == 1)
    }

    /// Moves the frame's bindings, input and parent to `pending`, those only it holds, for
    /// [`value::release`].
    pub(crate) fn take_held(&mut self, pending: &mut Vec<Held<'a>>) {
        let mut push = |v: Value<'a>| {
            if value::owned(&v) {
                pending.push(Held::Value(v));
            }
        };
        let mut vars = std::mem::replace(self.vars.get_mut(), Vars::Empty);
        if let Vars::Body(body) = vars {
            let Body {
                function,
                values,
                named,
            } = *body;
            push(Value::Function(function));
            values.into_iter().for_each(&mut push);
            vars = named;
        }
        match vars {
            Vars::Empty | Vars::Body(_) => {}
            Vars::Call(function, values) => {
                push(Value::Function(function));
                values.into_iter().for_each(&mut push);
            }
            Vars::One(_, value) => push(value),
            Vars::Few(vars) => vars.into_iter().for_each(|(_, v)| push(v)),
            Vars::Many(vars) => vars.into_values().for_each(&mut push),
        }
        push(std::mem::take(&mut self.input));
        if let Some(parent) = self.parent.take()
            && Rc::strong_count(&parent) == 1
        {
            pending.push(Held::Frame(parent));
        }
    }
}

// The frames of closures built by tail recursion hold one another, through the closures they
// bind and their parents (0.38 #14): a frame counts in the depth of the drops of arrays and
// objects (`value::nested_drop`), and past it, what it holds is released from a list.
impl Drop for Frame<'_> {
    fn drop(&mut self) {
        if !self.holds_any() {
            return;
        }
        // `take_held` drops in turn what frees nothing, so that a value bound twice is held
        // alone by its second binding.
        let mut held = Vec::new();
        self.take_held(&mut held);
        if held.is_empty() {
            return;
        }
        value::nested_drop(|deep| {
            if deep {
                value::release(held);
            } else {
                drop(held);
            }
        });
    }
}

impl<'a> Frame<'a> {
    pub(crate) fn new(parent: Option<&Env<'a>>) -> Env<'a> {
        Rc::new(Frame {
            vars: RefCell::new(Vars::Empty),
            parent: parent.cloned(),
            input: Value::Undefined,
            functions: None,
        })
    }

    /// Looks a variable up in this frame and its ancestors, then among the host functions and
    /// the built-ins.
    pub fn lookup(&self, name: &str) -> Value<'a> {
        self.lookup_from(name, |_| {})
    }

    /// [`Self::lookup`], which gives `passes` the variables of each frame it looks into.
    #[inline]
    fn lookup_from(&self, name: &str, mut passes: impl FnMut(&Vars<'a>)) -> Value<'a> {
        let mut frame = self;
        loop {
            {
                let vars = frame.vars.borrow();
                passes(&vars);
                if let Some(v) = vars.get(name) {
                    return v.clone();
                }
            }
            match &frame.parent {
                Some(p) => frame = p,
                None if name == "$" => return frame.input.clone(),
                None => return frame.builtin(name),
            }
        }
    }

    /// Whether more than [`NEAR`] frames are around this one. An expression nests its functions
    /// and blocks a thousand deep at most; `$eval`, in a function of the text it was given,
    /// nests as many as the steps make.
    pub fn is_deep(&self) -> bool {
        let mut frame = self;
        for _ in 0..NEAR {
            match &frame.parent {
                Some(parent) => frame = parent,
                None => return false,
            }
        }
        true
    }

    /// The root frame, which holds the evaluation's variables and the host functions, and the
    /// frames passed to reach it.
    fn root(&self) -> (&Frame<'a>, usize) {
        let (mut frame, mut passed) = (self, 0);
        while let Some(parent) = &frame.parent {
            frame = parent;
            passed += 1;
        }
        (frame, passed)
    }

    /// The host function of a name, or else the built-in, as [`Self::builtin`] finds it but
    /// without binding it, so that a variable the expression bound in the root frame stays.
    fn function(&self, name: &str) -> Value<'a> {
        match self.functions.as_ref().and_then(|f| f.get(name)) {
            Some(function) => Value::function(Function::Host(function.clone())),
            None => functions::native_value(name).unwrap_or_default(),
        }
    }

    /// [`Self::lookup`] of a variable read in a lambda's body, which `param` places: when this
    /// frame is a call of that lambda, or of a partial application of it, the parameter's value,
    /// undefined when its argument was left out, or for a name that none of them has, the lookup
    /// from the frame above, without comparing the name with theirs (0.32 #6). A frame of another
    /// kind, another lambda, or a call whose body bound a name of its own, takes the general
    /// lookup.
    #[inline]
    fn lookup_param(&self, name: &str, param: Param, passes: impl FnMut(&Vars<'a>)) -> Value<'a> {
        if param.lambda != 0
            && let Vars::Call(function, values) = &*self.vars.borrow()
            && let Some(lambda) = function.lambda()
            && Arc::as_ptr(&lambda.def) as usize == param.lambda
        {
            if let Some(value) = values.get(param.index as usize) {
                return value.clone();
            }
            return match &self.parent {
                Some(parent) if param.index == Param::NONE => parent.lookup_from(name, passes),
                _ => Value::Undefined,
            };
        }
        self.lookup_from(name, passes)
    }

    /// The value of a host function, or else of a built-in one, kept in the root frame once it
    /// is looked up so that `$sum = $sum` holds as it does in jsonata-js. Looked up on a miss,
    /// a host function costs nothing to an evaluation that does not name it, and the variables,
    /// bound in the root frame, still take the place of the functions of the same name. Values
    /// never outlive their evaluation, so each evaluation has its own.
    #[inline(never)]
    fn builtin(&self, name: &str) -> Value<'a> {
        let value = self.function(name);
        if !value.is_undefined() {
            self.vars.borrow_mut().set(name, value.clone());
        }
        value
    }
}

/// Limits applied to one evaluation, its cancellation token, and its fixed clock and seed.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    pub max_depth: usize,
    pub timeout: Option<Duration>,
    /// The budget of steps (ADR 0018); `None` for no limit.
    pub max_steps: Option<u64>,
    pub max_string_length: usize,
    pub max_array_length: usize,
    pub max_result_size: usize,
    /// The most entries of a regular expression's backtrack stack.
    pub max_backtrack_stack: usize,
    pub cancel_token: Option<crate::CancelToken>,
    /// Milliseconds since the epoch to use instead of the system clock.
    pub now: Option<i64>,
    /// Seed for `$random` and `$shuffle` instead of one taken from the system clock.
    pub seed: Option<u64>,
}

/// Default maximum evaluation depth. jsonata-js has no limit of its own and relies on the
/// JavaScript stack; jlens needs one to fail cleanly instead of overflowing the native stack.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const DEFAULT_MAX_DEPTH: usize = 50_000;
/// In WebAssembly, the frames of the evaluation also take the JavaScript engine's stack (about
/// 1 MiB in V8), which jlens cannot measure. Once V8 has optimized the module (TurboFan, whose
/// frames are about 1.6 times those of its baseline compiler), an audited recursion through an
/// object constructor, a group or an order-by exceeds it near depth 700.
#[cfg(target_arch = "wasm32")]
pub(crate) const DEFAULT_MAX_DEPTH: usize = 500;

/// The keys of an order-by's first term allocated when a comparison first reaches it, 96 KB:
/// past them, they grow with the items the comparisons reach (0.38 #31).
const KEYS_AT_ONCE: usize = 4_096;

/// How many steps a timeout lets pass between two reads of the clock (ADR 0018): reading it
/// costs about as much as a step, more in WebAssembly, and a timeout fires at most this many
/// steps late. What waits for the host reads it too: a host function's call, a source's read.
const CLOCK_EVERY: u64 = 256;

/// The steps an evaluation with `left` of its budget takes before its next checkpoint: all of them
/// without a timeout, but on WebAssembly, where it looks at the memory too ([`crate::memory`]).
fn until_checkpoint(left: u64, timeout: Option<Duration>) -> u64 {
    match timeout.is_some() || cfg!(target_arch = "wasm32") {
        true => left.min(CLOCK_EVERY),
        false => left,
    }
}

/// The length from which a string or regex literal's comparison with the one kept for its node,
/// or its copy, counts its bytes, at the next step: shorter, they cost less than 64 visits.
const LONG_LITERAL: usize = 1024;

/// The node ids below which an evaluation keeps the shared string of each string literal it
/// evaluates: a tree with more nodes makes the strings of the others again each time.
const LITERALS_MAX: usize = 1 << 16;

/// The polls of a walk of its own ([`Visits::new`]) that counts `before` visits and then
/// `visits`: a step for each [`Visits::PER_STEP`] they complete, as [`Visits::add`] polls.
fn walk_polls(before: usize, visits: usize) -> u64 {
    let per_step = Visits::PER_STEP as usize;
    let left = per_step - before;
    if visits < left {
        return 0;
    }
    1 + ((visits - left) / per_step) as u64
}

/// What an evaluation has taken by some moment ([`Evaluator::taken`]).
struct Taken {
    /// Its steps.
    steps: u64,
    /// What counts toward the next poll of its visits, in bytes read: the visits since the last
    /// poll, at the bytes one stands for, and the bytes too few for a visit.
    toward: i64,
    /// The bytes copied on the thread ([`crate::text::copied`]), 0 while it counts none.
    copied: u64,
}

/// The most argument lists an evaluation keeps for its calls to reuse (0.32 #16): a recursion
/// takes one back for each call it starts, and needs few more.
const LISTS: usize = 16;

/// Default maximum length of a built string, in bytes (256 MiB). jsonata-js is limited by the
/// JavaScript engine (about 2^29 UTF-16 units in V8); jlens fails cleanly instead of running
/// out of memory.
pub(crate) const DEFAULT_MAX_STRING_LENGTH: usize = 1 << 28;
/// Default maximum number of items of a built array (above the 10^7 of a range, `D2014`).
pub(crate) const DEFAULT_MAX_ARRAY_LENGTH: usize = 1 << 24;
/// Default maximum size of a result as JSON text, in bytes (256 MiB, like a string): a value
/// nested in itself a few times can stand for far more text than the memory it uses.
pub(crate) const DEFAULT_MAX_RESULT_SIZE: usize = 1 << 28;

/// The bytes a rope's read copies for each visit it counts (0.39 #14).
const ROPE_BYTES_PER_VISIT: u64 = crate::text::BYTES_PER_VISIT as u64;

/// The state of one evaluation.
pub(crate) struct Evaluator<'t, 'a> {
    depth: usize,
    limits: Limits,
    /// The steps left until the next checkpoint (ADR 0018): the end of the budget, or with a
    /// timeout the next read of the clock, every [`CLOCK_EVERY`] steps. `u64::MAX` without a
    /// limit or a timeout, so that counting takes no branch on whether there is one.
    steps: Cell<u64>,
    /// The steps of the budget left after the next checkpoint.
    reserve: Cell<u64>,
    /// The visits left before the next poll of [`Self::visit`], for loops of the evaluator that
    /// call back into it between two: a [`Visits`] borrows it.
    visits_left: Cell<u32>,
    /// When the evaluation started, read only when it has a timeout.
    started: Option<Instant>,
    /// Frames that may be part of reference cycles (a frame binding a closure that captures
    /// it). Their bindings are cleared when the evaluation ends so the memory is reclaimed.
    cyclic: Vec<Weak<Frame<'a>>>,
    /// Objects a transform stored a function into: the function may hold the object, by its
    /// input or a frame, and every cycle such a store closes passes through the object. Their
    /// fields are cleared when the evaluation ends, after its result is written (0.32 #21).
    stored: Vec<Weak<Object<'a>>>,
    /// Frames of calls and blocks that ended unshared, empty and without a parent, for the next
    /// to reuse instead of allocating one (0.32 #4): the last kept, whose parent is the one kept
    /// before it. A list of them on the heap, or in place, cost an evaluation with few calls
    /// more than it saved; these are at most the frames once alive together.
    spare: Option<Env<'a>>,
    /// The argument lists of calls whose frames [`Self::release`] kept, emptied, for the next
    /// call's arguments instead of allocating a list (0.32 #16); at most [`LISTS`], as a
    /// function called back by a built-in one (`$map`) gives a list back for each item without
    /// taking one.
    lists: Vec<Vec<Value<'a>>>,
    /// The regex literals evaluated, by node id, as [`Self::literals`] keeps strings.
    regexes: Vec<Option<Rc<Regex>>>,
    /// The keys of match objects, made the first time a regex literal is evaluated and shared
    /// by them all.
    regex_keys: Option<Rc<regex::Keys>>,
    /// The expression's tree.
    ast: &'t Ast,
    /// Its compiled regex literals, shared by its evaluations; `None` for a tree with no
    /// `Expression` (the language service's).
    patterns: Option<&'t Patterns>,
    /// The pictures `$formatNumber` parsed last, at most `numeric::PICTURES`.
    pictures: Vec<Picture>,
    /// The system clock, read once, the first time the evaluation needs it: for its
    /// timestamp (`$now`, `$millis`) or the seed of `$random` and `$shuffle`.
    clock: Option<Duration>,
    /// State of the xorshift generator behind `$random` and `$shuffle`; 0 until it is seeded
    /// from the clock.
    rng: u64,
    /// Receives evaluation events (auditing, logging). `None` costs one check per hook.
    tracer: Option<&'t mut dyn Tracer>,
    /// The state of an input read from a `Source`, which can fail (ADR 0010, decision 6).
    source: Option<Rc<Shared>>,
    /// Whether each step reads [`Self::source`] or the cancellation token: one test on each
    /// node for both when the evaluation has neither.
    watched: bool,
    /// Whether the evaluation has joined strings with `&` into a rope ([`Text::Joined`]), whose
    /// reads each step then counts: set with [`Self::watched`].
    ropes: bool,
    /// Whether looking a variable up may pass more than [`NEAR`] frames and parameters, which
    /// each lookup then counts ([`Self::look_far`]): set by what can make so many, a function of
    /// more parameters or `$eval` in a deep frame. Reading `$sum` under 100,000 frames took 2 ms,
    /// a step (0.41 #11).
    far: bool,
    /// The bytes copied by reading ropes on this thread ([`crate::text::copied`]) when the
    /// evaluation last counted them, less what was too few for a visit.
    copied: Cell<u64>,
    /// The stack's floor ([`crate::stack::floor`]) for the segment the evaluation runs on:
    /// below it, a node grows the stack (natively) or fails with `D1011` (WebAssembly).
    stack_floor: usize,
    /// The string of each string literal evaluated, by node id, made the first time: an
    /// `Expression` is shared between threads, so its tree cannot hold the `Rc<str>` a value
    /// takes.
    literals: Vec<Option<Rc<str>>>,
    /// Under a tracer, the predicates of the steps that bind their items to a focus variable
    /// (`items@$o[…]`), with its name: a filter tells the tracer of the item that variable
    /// holds, not of the tuple's context. Filled by [`Self::stages`], so that the untraced
    /// filter takes no argument for it: one made `filter + aggregate` 17% slower (0.40 #30).
    focus_of: Vec<(crate::ast::NodeId, Rc<str>)>,
}

/// A walk's poll, as one of the backtracker's: it spends its steps and reads the clock.
impl value::Poll for Evaluator<'_, '_> {
    fn poll(&self, steps: u64) -> Result<()> {
        self.charge(steps)?;
        crate::memory::grow_ahead();
        self.timeout()?;
        self.watch()
    }

    fn room(&self) -> usize {
        self.steps_left()
            .saturating_mul(Visits::PER_STEP as usize)
            .saturating_add(self.visits_left.get() as usize)
    }

    fn result_limit(&self) -> usize {
        self.limits.max_result_size
    }

    fn read(&self, bytes: usize) -> Result<()> {
        self.visit_bytes(bytes)
    }
}

impl Drop for Evaluator<'_, '_> {
    fn drop(&mut self) {
        for frame in self.cyclic.drain(..) {
            if let Some(frame) = frame.upgrade() {
                frame.vars.borrow_mut().clear();
            }
        }
        for object in self.stored.drain(..) {
            if let Some(object) = object.upgrade() {
                let fields = std::mem::take(&mut *object.borrow_mut());
                drop(fields);
            }
        }
        // One by one: dropped through their parents, a recursion's frames would take the
        // stack as deep as it went.
        let mut spare = self.spare.take();
        while let Some(mut frame) = spare {
            spare = Rc::get_mut(&mut frame).and_then(|kept| kept.parent.take());
        }
    }
}

fn err_at(code: &str, node: &Node) -> Error {
    Error::new(code).at(node.span, node.position)
}

/// Adds the value as the `value` detail of an error (omitted for undefined, like jsonata-js).
trait WithValue {
    fn with_value(self, key: &str, v: &Value<'_>, poll: &dyn value::Poll) -> Self;
}

impl WithValue for Error {
    fn with_value(self, key: &str, v: &Value<'_>, poll: &dyn value::Poll) -> Self {
        match v.to_json_detail(poll) {
            Some(json) => self.with(key, json),
            None => self,
        }
    }
}

fn js_truthy<'a>(v: &Value<'a>) -> bool {
    match v {
        Value::Undefined | Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// The item of an array of `len` items that the index `value` picks, as jsonata-js picks it:
/// rounded down, counted from the end when negative.
fn item_index(value: f64, len: usize) -> Option<usize> {
    let len = len as f64;
    let mut index = value.floor();
    if index < 0.0 {
        index += len;
    }
    (index >= 0.0 && index < len).then_some(index as usize)
}

fn tuple_get<'a>(tuple: &Value<'a>, key: &str) -> Value<'a> {
    match tuple {
        Value::Object(o) => o.borrow().get(key).cloned().unwrap_or_default(),
        _ => Value::Undefined,
    }
}

fn tuple_map<'a>(tuple: &Value<'a>) -> Map<'a> {
    tuple_map_with_room(tuple, 0)
}

/// The fields of `tuple`, copied with room for `additional` more.
fn tuple_map_with_room<'a>(tuple: &Value<'a>, additional: usize) -> Map<'a> {
    match tuple {
        Value::Object(o) => o.borrow().cloned_with_room(additional),
        _ => Map::with_capacity(additional),
    }
}

/// `function($f, $g) { function($x){ $g($f($x)) } }`, used for `$f ~> $g` function chaining.
/// Its nodes are not the expression's, so a tracer is told nothing of them, and an error of a
/// call they make is placed by [`COMPOSED_AT`], a third parameter.
fn chain() -> &'static Node {
    static CHAIN: OnceLock<Node> = OnceLock::new();
    CHAIN.get_or_init(|| {
        let text = "function($f, $g) { function($x){ $g($f($x)) } }";
        let mut chain = crate::parse_within(text, &mut Visits::unwatched()).expect("valid chain");
        let named = chain.walk_mut(&mut |node| {
            match &node.kind {
                NodeKind::Variable { name, .. } if name == "f" => node.id = COMPOSED_FIRST,
                NodeKind::Variable { name, .. } if name == "g" => node.id = COMPOSED_SECOND,
                _ => {}
            }
            Ok(())
        });
        named.expect("a small tree");
        if let NodeKind::Lambda(def) = &mut chain.kind
            && let Some(def) = Arc::get_mut(def)
        {
            def.params.push(COMPOSED_AT.to_owned());
        }
        chain
    })
}

/// The ids, in [`chain`], of the variables of the two functions it calls.
const COMPOSED_FIRST: crate::ast::NodeId = crate::ast::NodeId::MAX - 1;
const COMPOSED_SECOND: crate::ast::NodeId = crate::ast::NodeId::MAX;

/// The parameter of [`chain`] that tells the `~>`, for the errors of the calls it makes
/// ([`composition`]). No expression can write its name, so `$eval` cannot read it.
const COMPOSED_AT: &str = " at";

fn transform_signature() -> &'static Signature {
    static SIG: OnceLock<Signature> = OnceLock::new();
    SIG.get_or_init(|| Signature::parse("<(oa):o>").expect("valid signature"))
}

/// The evaluator as a host function's call sees it (ADR 0011): borrowed for the call, so that
/// the function can apply the functions among its arguments.
struct HostCaller<'e, 't, 'a> {
    ev: RefCell<&'e mut Evaluator<'t, 'a>>,
    args: &'e [Value<'a>],
    env: &'e Env<'a>,
}

impl<'e, 't, 'a> HostCaller<'e, 't, 'a> {
    fn new(ev: &'e mut Evaluator<'t, 'a>, args: &'e [Value<'a>], env: &'e Env<'a>) -> Self {
        HostCaller {
            ev: RefCell::new(ev),
            args,
            env,
        }
    }
}

/// A host function cannot reach its own call from a nested evaluation, since its implementation
/// is `'static`; should the evaluator still be busy, the call fails instead of panicking.
fn evaluator_busy() -> Error {
    Error::new("U1001").with(
        "message",
        "A host function called a function it received while the evaluation was busy",
    )
}

/// A regular expression's match failed when its backtrack stack grew past `limit` entries
/// (`Options::max_backtrack_stack`), with or without other limits.
fn regex_stack_exceeded(limit: usize) -> Error {
    Error::new("U1001").with(
        "message",
        format!(
            "A regular expression's match would exceed the limit of {limit} entries in its \
             backtrack stack"
        ),
    )
}

impl value::Poll for HostCaller<'_, '_, '_> {
    fn poll(&self, steps: u64) -> Result<()> {
        let ev = self.ev.try_borrow().map_err(|_| evaluator_busy())?;
        value::Poll::poll(&**ev, steps)
    }

    fn room(&self) -> usize {
        self.ev
            .try_borrow()
            .map_or(usize::MAX, |ev| value::Poll::room(&**ev))
    }

    fn result_limit(&self) -> usize {
        self.ev
            .try_borrow()
            .map_or(0, |ev| value::Poll::result_limit(&**ev))
    }

    fn read(&self, bytes: usize) -> Result<()> {
        let ev = self.ev.try_borrow().map_err(|_| evaluator_busy())?;
        value::Poll::read(&**ev, bytes)
    }
}

impl crate::host::Caller for HostCaller<'_, '_, '_> {
    fn read_failure(&self) -> Result<()> {
        self.ev
            .try_borrow()
            .map_err(|_| evaluator_busy())?
            .read_failure()
    }

    fn arguments(&self, read: &mut dyn FnMut(&[Value<'_>])) -> Result<()> {
        read(self.args);
        self.read_failure()
    }

    fn arity(&self, index: usize) -> Option<usize> {
        match self.args.get(index)? {
            Value::Function(f) => Some(f.arity()),
            _ => None,
        }
    }

    fn apply(
        &self,
        index: usize,
        args: &[Option<serde_json::Value>],
        finish: &mut dyn FnMut(&Value<'_>, usize, &dyn value::Poll) -> Result<()>,
    ) -> Result<()> {
        let mut ev = self.ev.try_borrow_mut().map_err(|_| evaluator_busy())?;
        // The call back may run on another stack than the call did: on the segment
        // `Callable::call` made, or on one the host function moved to. `call_host` puts the floor
        // of the evaluation's back (0.40 #52).
        ev.stack_floor = crate::stack::floor();
        // The host function may have taken any time since its call, or since the last call back.
        ev.timeout()?;
        let func = self.args.get(index).cloned().unwrap_or_default();
        // Room for as many as there are, which `collect` into a `Result` does not know.
        let mut given = Vec::with_capacity(args.len());
        for arg in args {
            given.push(arg.as_ref().map_or(Ok(Value::Undefined), Value::given)?);
        }
        // A host function calls back as jsonata-js's closure would: with no input.
        let result = ev.callback(&func, given, self.env, false)?;
        finish(&result, ev.limits.max_result_size, &**ev)?;
        // Writing the result reads it, as writing the arguments of a host call does.
        ev.read_failure()
    }
}

/// Evaluates a parsed expression, and gives its result to `finish` (ADR 0017), which converts
/// it. This is the entry point used by `Expression::evaluate_with`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn evaluate<'t, 'a, 'v, R>(
    ast: &'t Ast,
    patterns: Option<&'t Patterns>,
    input: Value<'a>,
    variables: impl Iterator<Item = (&'v str, Value<'a>)>,
    bindings: &crate::Bindings,
    limits: Limits,
    tracer: Option<&'t mut dyn Tracer>,
    source: Option<Rc<Shared>>,
    finish: impl FnOnce(Output<'_, 'a>) -> Result<R>,
) -> Result<R> {
    let stack_floor = crate::stack::floor();
    if crate::stack::above(stack_floor) {
        return evaluate_above(
            ast,
            patterns,
            input,
            variables,
            bindings,
            limits,
            tracer,
            source,
            finish,
            stack_floor,
        );
    }
    // Called below the floor, as on a thread of 128 KiB, the evaluation runs on a grown stack,
    // and so does what it does once its last node is left: writing the result, telling the
    // tracer, and dropping the levels of the input it read, which drop a hundred by recursion
    // before the rest go to a list (0.39 #39).
    crate::stack::grow_natively(move || {
        evaluate_above(
            ast,
            patterns,
            input,
            variables,
            bindings,
            limits,
            tracer,
            source,
            finish,
            crate::stack::floor(),
        )
    })
}

/// [`evaluate`] on a stack above `stack_floor`, its floor.
#[allow(clippy::too_many_arguments)]
fn evaluate_above<'t, 'a, 'v, R>(
    ast: &'t Ast,
    patterns: Option<&'t Patterns>,
    input: Value<'a>,
    variables: impl Iterator<Item = (&'v str, Value<'a>)>,
    bindings: &crate::Bindings,
    limits: Limits,
    tracer: Option<&'t mut dyn Tracer>,
    source: Option<Rc<Shared>>,
    finish: impl FnOnce(Output<'_, 'a>) -> Result<R>,
    stack_floor: usize,
) -> Result<R> {
    // Dropped last, after the result is written.
    let _copied = crate::text::CopiedRestored::new();
    if ast.has_errors() {
        return Err(Error::new("S0500").at(Default::default(), 0));
    }
    let budget = limits.max_steps.unwrap_or(u64::MAX);
    let first = until_checkpoint(budget, limits.timeout);
    let limits_cancel = limits.cancel_token.is_some();
    let started = limits.timeout.map(|_| Instant::now());
    if let Some(shared) = &source
        && (started.is_some() || limits_cancel)
    {
        shared.stop_at(value::Stops::new(
            started.zip(limits.timeout),
            limits.cancel_token.clone(),
        ));
    }
    let mut ev = Evaluator {
        depth: 0,
        steps: Cell::new(first),
        reserve: Cell::new(budget - first),
        visits_left: Cell::new(Visits::PER_STEP),
        started,
        rng: limits.seed.map_or(0, |seed| splitmix64(seed) | 1),
        limits,
        cyclic: Vec::new(),
        stored: Vec::new(),
        spare: None,
        lists: Vec::new(),
        regexes: Vec::new(),
        regex_keys: None,
        ast,
        patterns,
        pictures: Vec::new(),
        clock: None,
        tracer,
        watched: source.is_some() || limits_cancel,
        ropes: false,
        far: false,
        copied: Cell::new(0),
        source,
        literals: Vec::new(),
        focus_of: Vec::new(),
        stack_floor,
    };
    let mut input = input;
    // The host functions are looked up on a miss: a variable, bound to a document or in
    // `bindings`, takes the place of a function of the same name. Each value comes from JSON
    // or a document and holds no frame, so the variables are set before the frame is made, and
    // the frame goes on `cyclic` only when the expression binds a function in it (0.35 #9).
    let mut vars = Vars::Empty;
    let set = crate::stack::whole(|| {
        for (name, value) in variables {
            if name == HOST_CLONE {
                continue;
            }
            if name == "clone" {
                vars.set(HOST_CLONE, value.clone());
            }
            // The input takes the place of a variable named `$`, as it did when it was bound.
            if name != "$" {
                vars.set(name, value);
            }
        }
    });
    // A variable nested too deep for the stack was not converted whole ([`Value::from_json`]).
    if set.is_none() {
        return Err(Error::new("D1011"));
    }
    let mut env = Rc::new(Frame {
        vars: RefCell::new(vars),
        parent: None,
        input: input.clone(),
        functions: bindings.shared_functions(),
    });
    if let Value::Array(a) = &input
        && !a.is_sequence()
    {
        // An input array is wrapped so that it counts as a single context value.
        input = Value::array(vec![input.clone()], SEQUENCE | OUTER_WRAPPER);
    }
    if ev.tracer.is_some() {
        let timestamp = ev.timestamp();
        if let Some(t) = ev.tracer.as_deref_mut() {
            t.begin(&EvalInfo {
                source: &ast.source,
                timestamp,
                marks: &ast.marks,
            });
        }
    }
    let mut result = ev.eval(&ast.root, &input, &env).and_then(|v| {
        // A level that could not be read fails the evaluation before its result is written.
        ev.read_failure()?;
        // Ropes read after the last step are counted too, so that an audit, which reads none
        // of them but may move a read to another step, counts the same steps.
        if ev.ropes {
            ev.ropes_read()?;
        }
        let output = Output {
            value: &v,
            limit: ev.limits.max_result_size,
            shared: ev.source.as_deref(),
            poll: &ev,
        };
        let out = finish(output)?;
        if let Some(shared) = &ev.source {
            shared.look_at_last_reads();
        }
        Ok((v, out))
    });
    // What was read after the last step counts where an error ends the evaluation too: a
    // predicate evaluated once counts it at once ([`Evaluator::taken`]) (0.40 #14).
    if ev.ropes
        && let Err(e) = &result
        && let Some(spent) = ev.spent_by(e)
    {
        result = Err(spent);
    }
    // A level of the input that could not be read fails the evaluation, whatever it gave. The
    // result is replaced only then: moved through a `match` at every evaluation, it cost a
    // dozen instructions (0.40 #13).
    if let Err(e) = ev.read_failure() {
        result = Err(e);
    }
    let steps = ev.steps_taken();
    let limit = ev.limits.max_result_size;
    if let Some(t) = ev.tracer.as_deref_mut() {
        t.steps(steps);
        match &result {
            Ok((value, _)) => t.end(Outcome::Value(ValueRef(&value::Finished { value, limit }))),
            Err(e) => t.end(Outcome::Error(e)),
        }
    }
    let out = result?.1;
    // The root frame keeps a fresh function for each built-in the expression called
    // (`Frame::builtin`), which only it holds: its drop took the path of a deep one for them at
    // every evaluation, a list allocated and walked (+2% for `$sum(items.quantity)` against a
    // `Document`, 0.38 #21). Held by nothing else, it drops its bindings here, each of them
    // counting its own depth as a value does. Telling such functions apart in the frame's drop
    // instead cost `recursion` 2%. A frame that binds nothing is left to its drop: the drop of
    // `Vars` is a call of two dozen instructions even for `Empty`, and made twice it was a
    // fifth of what 0.38 and 0.39 added to an evaluation of `1` (0.40 #13).
    if let Some(root) = Rc::get_mut(&mut env)
        && !matches!(root.vars.get_mut(), Vars::Empty)
    {
        drop(std::mem::replace(root.vars.get_mut(), Vars::Empty));
    }
    Ok(out)
}

/// Spreads a user seed over all 64 bits, so that nearby seeds start the generator far apart.
fn splitmix64(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

impl<'a> Evaluator<'_, 'a> {
    /// The system clock as a duration since the epoch, read once per evaluation.
    fn clock(&mut self) -> Duration {
        *self.clock.get_or_insert_with(|| {
            web_time::SystemTime::now()
                .duration_since(web_time::UNIX_EPOCH)
                .unwrap_or_default()
        })
    }

    /// The evaluation timestamp in milliseconds since the epoch.
    pub(crate) fn timestamp(&mut self) -> f64 {
        match self.limits.now {
            Some(millis) => millis as f64,
            None => self.clock().as_millis() as f64,
        }
    }

    /// The pictures `$formatNumber` parsed last.
    pub(crate) fn pictures(&mut self) -> &mut Vec<Picture> {
        &mut self.pictures
    }

    /// A pseudo-random number in [0, 1).
    pub(crate) fn random(&mut self) -> f64 {
        if self.rng == 0 {
            self.rng = (self.clock().as_nanos() as u64) | 1;
        }
        // xorshift64*
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn bind(&mut self, env: &Env<'a>, name: &str, value: Value<'a>) {
        if may_hold_frame(&value) {
            self.cyclic.push(Rc::downgrade(env));
        }
        env.vars.borrow_mut().set(name, value);
    }

    fn child(&mut self, parent: &Env<'a>) -> Env<'a> {
        Frame::new(Some(parent))
    }

    /// A frame for a call or a block, whose scope ends with it: one kept by [`Self::release`]
    /// when there is one, so that a call allocates no frame (0.32 #4).
    #[inline]
    fn frame(&mut self, parent: &Env<'a>, vars: Vars<'a>) -> Env<'a> {
        if let Some(mut frame) = self.spare.take()
            && let Some(kept) = Rc::get_mut(&mut frame)
        {
            self.spare = kept.parent.replace(parent.clone());
            *kept.vars.get_mut() = vars;
            return frame;
        }
        Rc::new(Frame {
            vars: RefCell::new(vars),
            parent: Some(parent.clone()),
            input: Value::Undefined,
            functions: None,
        })
    }

    /// Keeps a frame made by [`Self::frame`] once its scope has ended, unless something still
    /// holds it (a closure, a thunk, the list of frames that may be cyclic): its bindings and its
    /// parent are dropped now, as they were when the frame was, and its parent links it to the
    /// frames kept before it.
    #[inline]
    fn release(&mut self, mut frame: Env<'a>) {
        if let Some(kept) = Rc::get_mut(&mut frame) {
            match std::mem::replace(kept.vars.get_mut(), Vars::Empty) {
                Vars::Call(_, mut values) if self.lists.len() < LISTS => {
                    values.clear();
                    self.lists.push(values);
                }
                // Emptied, the list stays with the frame for the next tuple's fields (0.32 #20).
                Vars::Few(mut vars) => {
                    vars.clear();
                    *kept.vars.get_mut() = Vars::Few(vars);
                }
                _ => {}
            }
            kept.parent = self.spare.take();
            self.spare = Some(frame);
        }
    }

    /// A frame binding every field of a tuple (`createFrameFromTuple`). Its fields are known, so
    /// the frame's list is made at their number, where binding them in turn grew it (0.27 #14).
    /// The frame is one [`Self::release`] kept, and so is its list when it kept one, so that the
    /// filter, the sort and the group-by of a tuple stream, which give each frame back when its
    /// tuple is done, allocate neither for each tuple (0.32 #20).
    fn frame_from_tuple(&mut self, env: &Env<'a>, tuple: &Value<'a>) -> Env<'a> {
        let Value::Object(o) = tuple else {
            return self.child(env);
        };
        let o = o.borrow();
        let mut fields = o.iter();
        let vars = match (o.len(), fields.next()) {
            (1, Some((k, v))) => Vars::One(Name::new(k), v.clone()),
            (len, Some(first)) if len <= FEW_VARS => {
                let mut vars = match self.spare.as_mut().and_then(Rc::get_mut) {
                    Some(kept) => match std::mem::replace(kept.vars.get_mut(), Vars::Empty) {
                        Vars::Few(vars) => vars,
                        _ => Vec::new(),
                    },
                    None => Vec::new(),
                };
                vars.reserve_exact(len);
                for (k, v) in std::iter::once(first).chain(fields) {
                    vars.push((Name::new(k), v.clone()));
                }
                Vars::Few(vars)
            }
            (_, Some(first)) => Vars::Many(
                std::iter::once(first)
                    .chain(fields)
                    .map(|(k, v)| (Name::new(k), v.clone()))
                    .collect(),
            ),
            (_, None) => Vars::Empty,
        };
        // Not in `cyclic`: see `apply_lambda`.
        self.frame(env, vars)
    }

    /// Checks the evaluation's limits, and spends a step: once for each node the general path
    /// evaluates and each function called back (ADR 0018).
    fn guardrails(&self) -> Result<()> {
        if self.depth > self.limits.max_depth {
            return Err(Error::new("D1011").with("value", self.limits.max_depth));
        }
        self.charge(1)?;
        self.watch()
    }

    /// Fails with `U1004` once the input's source has failed, or with `U1003` once the
    /// evaluation is cancelled; one test when it can do neither.
    #[inline]
    fn watch(&self) -> Result<()> {
        if self.watched {
            self.read_failure()?;
            self.cancelled()?;
            if self.ropes {
                self.ropes_read()?;
            }
        }
        Ok(())
    }

    /// Counts the bytes that reading ropes copied since the last step, a visit for each
    /// [`ROPE_BYTES_PER_VISIT`]: each `$h & '1'` read copied all of a long `$h`, 707 ms of
    /// copies within 500 steps (0.39 #14). A read happens wherever the text is needed, so it
    /// is counted at the next step, after it: one read is within the size limit.
    #[cold]
    #[inline(never)]
    fn ropes_read(&self) -> Result<()> {
        let now = crate::text::copied();
        let bytes = now.wrapping_sub(self.copied.get());
        if bytes < ROPE_BYTES_PER_VISIT {
            return Ok(());
        }
        self.copied
            .set(now.wrapping_sub(bytes % ROPE_BYTES_PER_VISIT));
        self.visit(usize::try_from(bytes / ROPE_BYTES_PER_VISIT).unwrap_or(usize::MAX))
    }

    /// Counts the bytes read after the last step of an evaluation that `error` ended: `U1006`, at
    /// the error's place, when they pass the step limit. An evaluation that a limit or the host
    /// stopped keeps its error.
    #[cold]
    #[inline(never)]
    fn spent_by(&self, error: &Error) -> Option<Error> {
        if matches!(error.code(), "U1003" | "U1006" | "D1012") {
            return None;
        }
        let spent = self.ropes_read().err().filter(|e| e.code() == "U1006")?;
        Some(match (error.span(), error.position()) {
            (Some(span), Some(position)) => spent.at(span, position),
            _ => spent,
        })
    }

    /// Counts `bytes` read where no error can be returned, at the next step, as rope reads are.
    /// Out of line, as `literal` and `regex` are inlined into `eval_inner`, whose code an added
    /// `Result` made 20% slower on paths of arithmetic (0.40 #29).
    #[cold]
    #[inline(never)]
    fn read_later(&mut self, bytes: usize) {
        if !self.ropes {
            self.watch_ropes();
        }
        crate::text::read(bytes);
    }

    /// Readies the evaluation of a text `$eval` was given in the frame `env`: the functions the
    /// text defines nest their frames in it, and one may call `$eval` in turn ([`Self::far`]).
    pub(crate) fn enter_text(&mut self, env: &Env<'a>) {
        self.far = self.far || env.is_deep();
    }

    /// [`variable`] while lookups are counted ([`Self::far`]): the frames looked into and the
    /// parameters of those that are calls, a visit each when they are more than [`NEAR`].
    #[inline(never)]
    fn look_far(
        &self,
        name: &str,
        param: Param,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        if name.is_empty() {
            return Ok(variable(name, param, input, env));
        }
        let mut passed = 0;
        let value = env.lookup_param(name, param, |vars| passed += 1 + vars.params());
        if passed > NEAR {
            self.visit(passed)?;
        }
        Ok(value)
    }

    /// Turns on the count of rope reads: from now on, each step counts those since the last.
    #[cold]
    #[inline(never)]
    fn watch_ropes(&mut self) {
        self.copied.set(crate::text::copied());
        self.ropes = true;
        self.watched = true;
    }

    /// Spends `steps` of the budget, those the general path would take where a fast path skips
    /// evaluating nodes. Past a checkpoint, see [`Self::checkpoint`].
    #[inline]
    fn charge(&self, steps: u64) -> Result<()> {
        let left = self.steps.get();
        if left < steps {
            return self.checkpoint(steps);
        }
        self.steps.set(left - steps);
        Ok(())
    }

    /// Spends `steps` that reach past the next checkpoint. Fails with `U1006` when the budget
    /// has fewer left, leaving none, as the general path would after spending them one by one;
    /// otherwise, with a timeout, reads the clock and sets the next checkpoint
    /// [`CLOCK_EVERY`] steps on.
    #[cold]
    #[inline(never)]
    fn checkpoint(&self, steps: u64) -> Result<()> {
        let Some(left) = (self.steps.get() + self.reserve.get()).checked_sub(steps) else {
            self.steps.set(0);
            self.reserve.set(0);
            return Err(
                Error::new("U1006").with("value", self.limits.max_steps.unwrap_or(u64::MAX))
            );
        };
        let next = until_checkpoint(left, self.limits.timeout);
        self.steps.set(next);
        self.reserve.set(left - next);
        crate::memory::grow_ahead();
        self.timeout()
    }

    /// Whether `steps` are left to spend, without spending them: a fast path that reads the
    /// input before it charges gives way to the general path where they are not, so that it
    /// reads no level the general path would not reach (0.38 #31).
    #[inline]
    fn can_spend(&self, steps: u64) -> bool {
        self.steps.get() >= steps || self.steps.get().saturating_add(self.reserve.get()) >= steps
    }

    /// The steps left to spend, as a bound on the items a loop that spends a step on each can
    /// reach: room for them is allocated up front, not for an input far past the budget
    /// (0.39 #14).
    #[inline]
    pub(crate) fn steps_left(&self) -> usize {
        let left = self.steps.get().saturating_add(self.reserve.get());
        usize::try_from(left).unwrap_or(usize::MAX)
    }

    /// Gives back `steps` spent by a fast path that then gave way to the general path.
    #[cold]
    fn refund(&self, steps: u64) {
        self.steps.set(self.steps.get() + steps);
    }

    /// The steps the evaluation has taken so far.
    fn steps_taken(&self) -> u64 {
        self.limits.max_steps.unwrap_or(u64::MAX) - self.steps.get() - self.reserve.get()
    }

    /// What the evaluation has taken so far, the strings read since the last step counted.
    fn taken(&self) -> Result<Taken> {
        let (mut copied, mut left) = (0, 0);
        if self.ropes {
            self.ropes_read()?;
            copied = crate::text::copied();
            left = copied.wrapping_sub(self.copied.get());
        }
        let visits = u64::from(Visits::PER_STEP - self.visits_left.get());
        Ok(Taken {
            steps: self.steps_taken(),
            toward: (visits * ROPE_BYTES_PER_VISIT + left) as i64,
            copied,
        })
    }

    /// Spends what was taken from `before` to `after`, now, `times` more: a filter evaluates once
    /// a predicate that gives the same value for each item, and evaluating it for each would take
    /// the same each time.
    fn take_again(&self, before: &Taken, after: &Taken, times: usize) -> Result<()> {
        let mut steps = (after.steps - before.steps).saturating_mul(times as u64);
        // What it takes toward the next poll of the visits adds up to polls, and is less than
        // before where it took one: then they are fewer than the steps above count.
        let each = after.toward - before.toward;
        if each != 0 {
            let poll = i64::from(Visits::PER_STEP) * ROPE_BYTES_PER_VISIT as i64;
            let toward = after.toward + each * times as i64;
            steps = steps.saturating_add_signed(toward.div_euclid(poll));
            let toward = toward.rem_euclid(poll) as u64;
            self.visits_left
                .set(Visits::PER_STEP - (toward / ROPE_BYTES_PER_VISIT) as u32);
            if self.ropes {
                let left = toward % ROPE_BYTES_PER_VISIT;
                self.copied.set(crate::text::copied().wrapping_sub(left));
            }
        }
        self.charge(steps)
    }

    /// Fails with `U1004` once a level of the input could not be read from its source.
    #[inline]
    fn read_failure(&self) -> Result<()> {
        match &self.source {
            Some(shared) if shared.failed() => Err(shared.failure()),
            _ => Ok(()),
        }
    }

    /// Fails with `D1012` once the timeout has passed. Steps read the clock only at a
    /// checkpoint; the backtracker at each of its polls.
    fn timeout(&self) -> Result<()> {
        if let (Some(timeout), Some(started)) = (self.limits.timeout, self.started)
            && started.elapsed() > timeout
        {
            return Err(Error::new("D1012").with("value", timeout.as_millis() as u64));
        }
        Ok(())
    }

    /// Fails with `U1003` once the token is cancelled, read at every step.
    fn cancelled(&self) -> Result<()> {
        if let Some(token) = &self.limits.cancel_token
            && token.is_cancelled()
        {
            return Err(Error::new("U1003"));
        }
        Ok(())
    }

    /// A searcher of `text` with `re`, whose backtrack stack holds at most the evaluation's
    /// limit.
    pub(crate) fn searcher<'r, 's>(
        &self,
        re: &'r regress::Regex,
        text: &'s str,
    ) -> regress::Searcher<'r, 's> {
        re.searcher(text)
            .max_backtrack_stack(self.limits.max_backtrack_stack)
    }

    /// Finds the first match of a searcher's regex in its text at or after byte offset `from`.
    /// With a timeout, a cancellation token, a step limit or a tracer, the backtracker polls
    /// them, each poll spending a step (ADR 0018), and the match fails as an evaluation step
    /// would (ADR 0009); without any, it runs the unchecked code path. A pattern with lookarounds
    /// runs with the stack its `headroom` asks ([`crate::stack::regex_match_headroom`]), as
    /// they recurse without a guard (0.40 #26); WebAssembly fails with `D1011` short of it.
    pub(crate) fn find_regex(
        &self,
        searcher: &mut regress::Searcher<'_, '_>,
        from: usize,
        headroom: Option<crate::stack::Headroom>,
    ) -> Result<Option<regress::Match>> {
        let Some(headroom) = headroom else {
            return self.search(searcher, from);
        };
        crate::stack::with_headroom(headroom, || self.search(searcher, from))
            .unwrap_or_else(|| Err(Error::new("D1011")))
    }

    /// [`Evaluator::find_regex`] on the stack it has.
    #[inline(always)]
    fn search(
        &self,
        searcher: &mut regress::Searcher<'_, '_>,
        from: usize,
    ) -> Result<Option<regress::Match>> {
        // A tracer counts the steps too, for the audit to report what a step limit would charge.
        if self.limits.timeout.is_none()
            && self.limits.cancel_token.is_none()
            && self.limits.max_steps.is_none()
            && self.tracer.is_none()
        {
            return searcher.find_from(from, regress::NoInterrupt).map_err(
                |regress::Interrupted| regex_stack_exceeded(self.limits.max_backtrack_stack),
            );
        }
        let mut stopped = None;
        let mut poll = || {
            // Each poll reads the clock: one stands for 1,024 steps of the backtracker.
            stopped = self
                .charge(1)
                .and_then(|()| self.timeout())
                .and_then(|()| self.cancelled())
                .err();
            stopped.is_some()
        };
        // Behind a pointer, as `Regex::find_from_counted` gives its own: a closure would have a
        // backtracker compiled for it alone, 5% of the WebAssembly module (0.41 #13).
        let poll: &mut dyn FnMut() -> bool = &mut poll;
        let found = searcher.find_from(from, poll);
        // A search the closure did not stop outgrew its backtrack stack.
        match found {
            Ok(m) => Ok(m),
            Err(regress::Interrupted) => {
                Err(stopped
                    .unwrap_or_else(|| regex_stack_exceeded(self.limits.max_backtrack_stack)))
            }
        }
    }

    /// Fails with `U1001` when a string of `len` bytes would exceed the size limit.
    pub(crate) fn check_string(&self, len: usize) -> Result<()> {
        let limit = self.limits.max_string_length;
        if len > limit {
            return Err(value::string_too_long(limit));
        }
        Ok(())
    }

    /// Fails with `U1001` when two strings of `a` and `b` bytes, joined, would exceed the size
    /// limit, a sum past `usize::MAX` too: a limit near it lets `&` double a string until the
    /// sum overflows (0.39 #15).
    pub(crate) fn check_joined(&self, a: usize, b: usize) -> Result<()> {
        match a.checked_add(b) {
            Some(len) => self.check_string(len),
            None => Err(value::string_too_long(self.limits.max_string_length)),
        }
    }

    /// The visits of a walk over values in this evaluation, which polls its limits.
    #[inline]
    pub(crate) fn visits(&self) -> Visits<'_> {
        Visits::new(self)
    }

    /// The error of an evaluation that has too little stack left to go on.
    #[cold]
    #[inline(never)]
    pub(crate) fn too_deep(&self) -> Error {
        Error::new("D1011").with("value", self.depth)
    }

    /// Does `work` with visits that go on from the count kept between calls ([`Self::visit`]),
    /// which goes on from theirs: works too short to poll, done many times, add up, as the parses
    /// of the short texts a loop gives `$eval` do (0.40 #71).
    pub(crate) fn with_visits<R>(
        &self,
        work: impl FnOnce(&mut Visits<'_>) -> Result<R>,
    ) -> Result<R> {
        // A poll may count on its own, the reads of ropes (`Self::ropes_read`), while the count is
        // lent: they are added to what the work leaves of it.
        let left = self.visits_left.replace(Visits::PER_STEP);
        let mut visits = Visits::going_on(self, left);
        let result = work(&mut visits);
        self.visit(visits.since_poll())?;
        result
    }

    /// Counts `visits` as [`Visits::add`] does, the count kept from one call to the next, for a
    /// loop that evaluates between two (0.38 #31).
    #[inline]
    pub(crate) fn visit(&self, visits: usize) -> Result<()> {
        let left = self.visits_left.get();
        match u32::try_from(visits) {
            Ok(visits) if visits < left => {
                self.visits_left.set(left - visits);
                Ok(())
            }
            _ => self.visit_polled(visits),
        }
    }

    /// Counts the arguments of a call or a partial application that are copied or left out (`?`),
    /// a visit each when they are more than [`FEW_VARS`]: evaluating the others takes steps, as
    /// evaluating the call does, which pay for a few. A `?` took none: 2,000 applications of
    /// 10,000 of them took 480 MB within 10,000 steps (0.41 #11).
    #[inline]
    fn visit_arguments(&self, arguments: usize) -> Result<()> {
        if arguments > FEW_VARS {
            return self.visit(arguments);
        }
        Ok(())
    }

    /// Counts the visits of reading or copying `bytes` of strings, one for each
    /// [`crate::text::BYTES_PER_VISIT`] (0.39 #41).
    #[inline]
    pub(crate) fn visit_bytes(&self, bytes: usize) -> Result<()> {
        self.visit(bytes / crate::text::BYTES_PER_VISIT)
    }

    /// Counts the bytes of looking `key` up among the fields of an object or the groups of a
    /// group-by, which hashes it and compares it: 2,000 items under one key of 1 MB read 2 GB
    /// within 10,000 steps, and `$merge` hashed 1.2 GB within 116 (0.40 #55).
    #[inline]
    pub(crate) fn visit_key(&self, key: &str) -> Result<()> {
        self.visit_bytes(2 * key.len())
    }

    /// Appends `items` to `out`, each item a visit, counted a chunk at a time as they are copied,
    /// so that a long copy reads the clock while it runs, not only before (0.39 #14).
    #[inline]
    fn extend_counted(&self, out: &mut Vec<Value<'a>>, items: &[Value<'a>]) -> Result<()> {
        out.reserve(self.room(items.len()));
        for chunk in items.chunks(Visits::PER_STEP as usize) {
            self.visit(chunk.len())?;
            out.extend_from_slice(chunk);
        }
        Ok(())
    }

    /// The room for `len` items a loop visits one each, no more than the steps left can pay
    /// for: a copy reserved room for all its items before it counted the first (0.39 #42).
    #[inline]
    pub(crate) fn room(&self, len: usize) -> usize {
        len.min(value::Poll::room(self))
    }

    #[cold]
    #[inline(never)]
    fn visit_polled(&self, visits: usize) -> Result<()> {
        let over = visits as u64 - u64::from(self.visits_left.get());
        let per_step = u64::from(Visits::PER_STEP);
        self.visits_left
            .set(Visits::PER_STEP - (over % per_step) as u32);
        value::Poll::poll(self, 1 + over / per_step)
    }

    /// The size limit of a built string, in bytes.
    pub(crate) fn max_string_length(&self) -> usize {
        self.limits.max_string_length
    }

    /// The size limit of a built array, in items.
    pub(crate) fn max_array_length(&self) -> usize {
        self.limits.max_array_length
    }

    /// Fails with `U1001` when an array of `len` items would exceed the size limit.
    pub(crate) fn check_array(&self, len: usize) -> Result<()> {
        let limit = self.limits.max_array_length;
        if len > limit {
            return Err(array_too_long(limit));
        }
        Ok(())
    }

    /// Counts the bytes of the strings a built-in reads, those its parameters typed `s` take
    /// (`texts`, [`crate::signature::Signature::texts`]): the text, date and number functions
    /// scan, copy or convert them, `$replace` 200 MB under 2,000 steps (0.40 #29).
    #[inline]
    fn read_texts(&self, texts: u64, args: &[Value<'a>]) -> Result<()> {
        for (i, arg) in args.iter().enumerate().take(64) {
            if texts & 1 << i != 0
                && let Value::String(s) = arg
            {
                self.visit_bytes(s.len())?;
            }
        }
        Ok(())
    }

    /// Checks the size of a value returned by a built-in or host function. Only an array the
    /// call made is checked, which nothing else holds, by the length it tells: an array the
    /// input or an earlier step holds was made before, by the input or within the limit, and
    /// reading it whole read a lazy array whole and refused `$lookup($, 'items')` where
    /// `items` passes (0.40 #29).
    fn check_size(&self, v: Value<'a>) -> Result<Value<'a>> {
        match &v {
            Value::String(s) => self.check_string(s.len())?,
            Value::Array(a) if Rc::strong_count(a) == 1 => self.check_array(a.len())?,
            _ => {}
        }
        Ok(v)
    }

    /// Evaluates `expr` against `input` (jsonata-js `evaluate`).
    ///
    /// WebAssembly's `opt-level = "s"` left this a call of its own for every node; inlined, with
    /// [`Self::eval_grow`], it makes `recursion` about 4% faster there (0.32 #16). Natively,
    /// forcing it slowed other cases by up to 9%, so the compiler keeps the choice.
    #[cfg_attr(target_arch = "wasm32", inline(always))]
    #[cfg_attr(not(target_arch = "wasm32"), inline)]
    pub(crate) fn eval(
        &mut self,
        expr: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        if self.tracer.is_some() {
            return self.eval_traced(expr, input, env);
        }
        self.eval_grow(expr, input, env)
    }

    /// Evaluates with stack growth on native targets, and a stack check on WebAssembly. Above
    /// the stack's floor, a node runs with one comparison of addresses.
    #[cfg_attr(target_arch = "wasm32", inline(always))]
    #[cfg_attr(not(target_arch = "wasm32"), inline)]
    fn eval_grow(&mut self, expr: &Node, input: &Value<'a>, env: &Env<'a>) -> Result<Value<'a>> {
        // Only on WebAssembly, whose stack does not grow: what is not exhausted runs as it is.
        if crate::stack::exhausted() {
            return Err(self.too_deep());
        }
        if cfg!(target_arch = "wasm32") || crate::stack::above(self.stack_floor) {
            return self.eval_inner(expr, input, env);
        }
        self.grown(|ev| ev.eval_inner(expr, input, env))
    }

    /// Runs `f` below the stack's floor: through [`crate::stack::grow`], on a new segment when
    /// little of the stack is left, with that segment's floor while `f` runs.
    #[cold]
    #[inline(never)]
    fn grown<R>(&mut self, f: impl FnOnce(&mut Self) -> Result<R>) -> Result<R> {
        crate::stack::grow(|| {
            let saved = self.stack_floor;
            self.stack_floor = crate::stack::floor();
            let result = f(self);
            self.stack_floor = saved;
            result
        })
    }

    /// [`Self::eval`] with `enter`/`exit` events, kept out of the untraced hot path.
    #[cold]
    #[inline(never)]
    fn eval_traced(&mut self, expr: &Node, input: &Value<'a>, env: &Env<'a>) -> Result<Value<'a>> {
        if let Some(t) = self.tracer_at(expr) {
            t.enter(expr, ValueRef(input));
        }
        let result = self.eval_grow(expr, input, env);
        self.trace_exit(expr, &result);
        result
    }

    /// The tracer, for an event of `node`: none for a node that is not the expression's
    /// (`Node::untraced`).
    fn tracer_at(&mut self, node: &Node) -> Option<&mut dyn Tracer> {
        match self.tracer.as_deref_mut() {
            Some(t) if !node.untraced => Some(t),
            _ => None,
        }
    }

    /// Tells the tracer that `node` gave `result`.
    fn trace_exit(&mut self, node: &Node, result: &Result<Value<'a>>) {
        if let Some(t) = self.tracer_at(node) {
            match result {
                Ok(v) => t.exit(node, Outcome::Value(ValueRef(v))),
                Err(e) => t.exit(node, Outcome::Error(e)),
            }
        }
    }

    /// Evaluates a node a level deeper, the level given back on an error too: a host function
    /// that calls a function back can catch its error and go on (0.38 #23).
    fn eval_inner(&mut self, expr: &Node, input: &Value<'a>, env: &Env<'a>) -> Result<Value<'a>> {
        let level = crate::stack::Level::new();
        level.hold();
        self.depth += 1;
        let result = self.eval_node(expr, input, env);
        self.depth -= 1;
        result
    }

    /// The body of [`Self::eval_inner`], inlined into it alone.
    #[inline(always)]
    fn eval_node(&mut self, expr: &Node, input: &Value<'a>, env: &Env<'a>) -> Result<Value<'a>> {
        self.guardrails()?;

        let mut result = match &expr.kind {
            NodeKind::Path {
                steps,
                keep_singleton_array,
            } => self.path(expr, steps, *keep_singleton_array, input, env)?,
            NodeKind::Binary { op, lhs, rhs } => self.binary(expr, *op, lhs, rhs, input, env)?,
            NodeKind::Negate { expr: operand } => {
                let v = self.eval(operand, input, env)?;
                let numeric = v.is_numeric().map_err(|e| e.at(expr.span, expr.position))?;
                match v {
                    Value::Undefined => Value::Undefined,
                    Value::Number(n) if numeric => Value::Number(-n),
                    other => {
                        return Err(err_at("D1002", expr)
                            .with("token", "-")
                            .with_value("value", &other, &*self));
                    }
                }
            }
            NodeKind::Array { items } => self.array_constructor(expr, items, input, env)?,
            NodeKind::Object { pairs } => {
                self.group(pairs, (expr.span, expr.position), input.clone(), env)?
            }
            NodeKind::Name { name } => match input {
                Value::Array(_) => functions::lookup(
                    input,
                    name,
                    self.limits.max_array_length,
                    &mut self.visits(),
                )?,
                other => functions::field(other, name),
            },
            NodeKind::String { value } => Value::string(self.literal(expr, value)),
            NodeKind::Template { parts } => self.template(expr, parts, input, env)?,
            NodeKind::Number { value } => Value::Number(*value),
            NodeKind::Bool { value } => Value::Bool(*value),
            NodeKind::Null => Value::Null,
            NodeKind::Wildcard => {
                wildcard(input, self.limits.max_array_length, &mut self.visits())?
            }
            NodeKind::Descendant => {
                descendants(input, self.limits.max_array_length, &mut self.visits())?
            }
            NodeKind::Parent { label, .. } if self.far => {
                self.look_far(label, Param::default(), input, env)?
            }
            NodeKind::Parent { label, .. } => env.lookup(label),
            NodeKind::Condition {
                condition,
                then,
                otherwise,
            } => {
                let c = self.eval(condition, input, env)?;
                let holds =
                    boolean(&c, self).map_err(|e| e.at(expr.span, expr.position))? == Some(true);
                if let Some(t) = self.tracer_at(expr) {
                    let taken = match (holds, otherwise.is_some()) {
                        (true, _) => Branch::Then,
                        (false, true) => Branch::Else,
                        (false, false) => Branch::None,
                    };
                    t.branch(expr, taken);
                }
                if holds {
                    self.eval(then, input, env)?
                } else if let Some(e) = otherwise {
                    self.eval(e, input, env)?
                } else {
                    Value::Undefined
                }
            }
            NodeKind::Fallback { op, lhs, rhs } => {
                let value = self.eval(lhs, input, env)?;
                let keep = match op {
                    FallbackOp::Default => {
                        boolean(&value, self).map_err(|e| e.at(expr.span, expr.position))?
                            == Some(true)
                    }
                    FallbackOp::Coalesce => !value.is_undefined(),
                };
                if let Some(t) = self.tracer_at(expr) {
                    t.branch(expr, if keep { Branch::Then } else { Branch::Else });
                }
                if keep {
                    value
                } else {
                    self.eval(rhs, input, env)?
                }
            }
            NodeKind::Block { exprs, frame } => {
                let mut result = Value::Undefined;
                if *frame {
                    let child = self.frame(env, Vars::Empty);
                    for e in exprs {
                        result = self.eval(e, input, &child)?;
                    }
                    self.release(child);
                } else {
                    for e in exprs {
                        result = self.eval(e, input, env)?;
                    }
                }
                result
            }
            NodeKind::Bind { lhs, rhs } => {
                let value = self.eval(rhs, input, env)?;
                if let NodeKind::Variable { name, .. } = &lhs.kind {
                    if let Some(t) = self.tracer_at(expr) {
                        t.bind(expr, name, ValueRef(&value));
                    }
                    self.bind(env, name, value.clone());
                }
                value
            }
            NodeKind::Regex { pattern, flags } => {
                Value::function(Function::Regex(self.regex(expr, pattern, flags)?))
            }
            NodeKind::Function { procedure, args } => {
                self.call(expr, procedure, args, input, env, None)?
            }
            NodeKind::Variable { name, param } if self.far => {
                self.look_far(name, *param, input, env)?
            }
            NodeKind::Variable { name, param } => variable(name, *param, input, env),
            NodeKind::Lambda(def) => {
                self.far = self.far || def.params.len() > NEAR;
                Value::function(Function::Lambda(Lambda {
                    def: def.clone(),
                    input: input.clone(),
                    env: env.clone(),
                }))
            }
            NodeKind::Partial { procedure, args } => {
                self.partial(expr, procedure, args, input, env)?
            }
            NodeKind::Apply { lhs, rhs } => self.apply_expression(expr, lhs, rhs, input, env)?,
            NodeKind::Transform(def) => Value::function(Function::Transform {
                def: def.clone(),
                env: env.clone(),
                span: expr.span,
                position: expr.position,
            }),
            NodeKind::Sort { .. } | NodeKind::Placeholder => Value::Undefined,
            NodeKind::Error { .. } => return Err(Error::new("S0500").at(expr.span, 0)),
        };

        // Few nodes hold attributes, so one test passes most of them (0.40 #44).
        if let Some(attrs) = expr.held_attrs() {
            let predicates = &attrs.predicate;
            for (ii, stage) in predicates.iter().enumerate() {
                if let Stage::Filter {
                    expr: predicate,
                    constant,
                    ..
                } = stage
                {
                    let chained = ii + 1 < predicates.len();
                    result = self.filter(predicate, *constant, result, env, chained)?;
                }
            }
            if !matches!(expr.kind, NodeKind::Path { .. })
                && let Some(group) = &attrs.group
            {
                let at = (group.span, expr.group_position());
                result = self.group(&group.pairs, at, result, env)?;
            }
        }

        if let Value::Array(a) = &result
            && a.is_sequence()
            && !a.is_tuple_stream()
        {
            if expr.attrs().keep_array {
                a.set(KEEP_SINGLETON);
            }
            if a.items().is_empty() {
                result = Value::Undefined;
            } else if a.items().len() == 1 && !a.has(KEEP_SINGLETON) {
                result = a.items()[0].clone();
            }
        }

        Ok(result)
    }

    // -----------------------------------------------------------------------------------------
    // Paths

    fn path(
        &mut self,
        expr: &Node,
        steps: &[Node],
        keep_singleton_array: bool,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        // Fields of a single input or variable (`a.b.c`, `$x.a.b`): the general path would wrap
        // the input and each field in sequences, then unwrap the singleton. The last field may
        // hold an array, which the general path returns as it is unless it is a sequence; an
        // array met before the last field takes the general path, which iterates it, and so does
        // a variable whose lookup is counted. The steps' depth is counted as if they were
        // evaluated, and so are their steps (ADR 0018).
        let plain = !keep_singleton_array
            && expr
                .held_attrs()
                .is_none_or(|attrs| !attrs.keep_array && attrs.group.is_none())
            && self.tracer.is_none()
            && self.depth < self.limits.max_depth;
        // A single field, the commonest path, is tested first and on its own.
        if plain
            && let [step] = steps
            && let NodeKind::Name { name } = &step.kind
            && !input.is_array()
            && is_plain_step(step)
        {
            // The step is spent before the field is read, as the general path spends it.
            self.charge(1)?;
            let value = functions::field(input, name);
            if !is_sequence(&value) {
                return Ok(value);
            }
            self.refund(1);
        } else if plain
            && steps.iter().enumerate().all(|(ii, step)| {
                is_plain_step(step)
                    && match step.kind {
                        NodeKind::Name { .. } => true,
                        NodeKind::Variable { .. } => ii == 0 && !self.far,
                        _ => false,
                    }
            })
            && self.can_spend(steps.len() as u64)
            && let Some((value, taken)) = plain_fields(steps, input, env)
        {
            self.charge(taken)?;
            return Ok(value);
        }

        // A path starting with a variable is absolute; otherwise an input array is iterated.
        let mut input_seq =
            if input.is_array() && !matches!(steps[0].kind, NodeKind::Variable { .. }) {
                input.clone()
            } else {
                Value::sequence(vec![input.clone()])
            };

        let mut result_seq = Value::Undefined;
        let mut is_tuple = false;
        let mut tuple_bindings: Option<Value<'a>> = None;
        let last = steps.len() - 1;

        for (ii, step) in steps.iter().enumerate() {
            if step.attrs().tuple {
                is_tuple = true;
            }
            if ii == 0 && step.attrs().cons_array {
                result_seq = self.eval(step, &input_seq, env)?;
            } else if is_tuple {
                tuple_bindings =
                    Some(self.tuple_step(step, &input_seq, tuple_bindings.as_ref(), env)?);
            } else {
                // A sort or a tuple step reads the sequence; any other step only its items.
                let items_only = steps
                    .get(ii + 1)
                    .is_some_and(|n| !n.attrs().tuple && !matches!(n.kind, NodeKind::Sort { .. }));
                result_seq = self.step(step, &input_seq, env, ii == last, items_only)?;
            }
            if !is_tuple
                && (result_seq.is_undefined()
                    || result_seq.as_array().is_some_and(|a| a.items().is_empty()))
            {
                break;
            }
            if step.attrs().focus.is_none() {
                input_seq = result_seq.clone();
            }
        }

        if is_tuple {
            let bindings = tuple_bindings
                .clone()
                .unwrap_or_else(|| Value::array(vec![], SEQUENCE | TUPLE_STREAM));
            if expr.attrs().tuple {
                // The tuple stream carries ancestry information for an enclosing path.
                result_seq = bindings.clone();
            } else {
                // Each tuple read is a visit (0.39 #14).
                let tuples = bindings.as_array().map_or(&[][..], |a| a.items());
                let mut items = Vec::with_capacity(self.room(tuples.len()));
                for tuple in tuples {
                    self.visit(1)?;
                    items.push(tuple_get(tuple, "@"));
                }
                result_seq = Value::sequence(items);
            }
            tuple_bindings = Some(bindings);
        }

        if keep_singleton_array {
            if let Value::Array(a) = &result_seq
                && a.has(CONS)
                && !a.is_sequence()
            {
                result_seq = Value::sequence(vec![result_seq.clone()]);
            }
            if let Value::Array(a) = &result_seq {
                a.set(KEEP_SINGLETON);
            }
        }

        if let Some(group) = &expr.attrs().group {
            let grouped_input = if is_tuple {
                tuple_bindings.unwrap_or_default()
            } else {
                result_seq
            };
            let at = (group.span, expr.group_position());
            result_seq = self.group(&group.pairs, at, grouped_input, env)?;
        }
        Ok(result_seq)
    }

    fn step(
        &mut self,
        step: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
        last: bool,
        items_only: bool,
    ) -> Result<Value<'a>> {
        if let NodeKind::Sort { terms } = &step.kind {
            let sorted = self.sort(step, terms, input, env)?;
            return self.stages(step, sorted, env);
        }
        let items: &[Value<'a>] = input.as_array().map_or(&[], |a| a.items());
        // A plain field is looked up in each item without evaluating the step, unless the item
        // or its field is an array, which the evaluation flattens or unwraps. The guardrails
        // are still checked for each item, and its depth counted as if it were evaluated.
        let field = match &step.kind {
            NodeKind::Name { name }
                if is_plain_step(step)
                    && self.tracer.is_none()
                    && self.depth < self.limits.max_depth =>
            {
                Some(name)
            }
            _ => None,
        };
        // Each item spends a step, so the results take no more room than the steps left.
        let mut results = Vec::with_capacity(items.len().min(self.steps_left()));
        let mut arrays = false;
        for item in items {
            let direct = match field {
                Some(name) if !item.is_array() => {
                    // A field that holds an array is evaluated instead, which spends its step:
                    // the one spent before the field is read is given back.
                    self.guardrails()?;
                    let value = functions::field(item, name);
                    if value.is_array() {
                        self.refund(1);
                        None
                    } else {
                        Some(value)
                    }
                }
                _ => None,
            };
            let mut res = match direct {
                Some(v) => v,
                None => self.eval(step, item, env)?,
            };
            let stages = &step.attrs().stages;
            for (ss, stage) in stages.iter().enumerate() {
                if let Stage::Filter { expr, constant, .. } = stage {
                    res = self.filter(expr, *constant, res, env, ss + 1 < stages.len())?;
                }
            }
            if !res.is_undefined() {
                arrays |= res.is_array();
                results.push(res);
            }
        }

        // A single array is returned as it is by the last step, and by a step whose result only
        // gives its items to the next step when the sequence built from it would hold the same
        // items (it is not empty, which ends the path, nor an array constructor, kept whole).
        if results.len() == 1
            && let Some(a) = results[0].as_array()
            && !a.is_sequence()
            && (last || items_only && !a.has(CONS) && !a.items().is_empty())
        {
            return Ok(results.pop().unwrap_or_default());
        }
        // Without arrays to flatten, the results are the sequence.
        if !arrays {
            self.check_array(results.len())?;
            return Ok(Value::sequence(results));
        }
        let mut out = Vec::with_capacity(results.len());
        for res in results {
            match &res {
                Value::Array(a) if !a.has(CONS) => {
                    // Each item copied is a visit: `[1..8].$a` copied eight times the items of
                    // `$a` in eight steps (0.39 #14).
                    self.check_array(out.len() + a.items().len())?;
                    self.extend_counted(&mut out, a.items())?;
                }
                _ => {
                    self.check_array(out.len() + 1)?;
                    out.push(res);
                }
            }
        }
        Ok(Value::sequence(out))
    }

    /// Applies a step's stages to the tuples it made.
    fn stages(&mut self, step: &Node, input: Value<'a>, env: &Env<'a>) -> Result<Value<'a>> {
        let stages = &step.attrs().stages;
        let mut result = input;
        for (ss, stage) in stages.iter().enumerate() {
            match stage {
                Stage::Filter { expr, constant, .. } => {
                    if self.tracer.is_some() {
                        self.note_focus(step, expr);
                    }
                    let chained = matches!(stages.get(ss + 1), Some(Stage::Filter { .. }));
                    result = self.filter(expr, *constant, result, env, chained)?;
                }
                Stage::Index { var, .. } => {
                    if let Value::Array(a) = &result {
                        let key: Rc<str> = var.as_str().into();
                        for (ee, tuple) in a.items().iter().enumerate() {
                            // Each tuple given its position is a visit (0.39 #14).
                            self.visit(1)?;
                            if let Value::Object(o) = tuple {
                                o.borrow_mut().insert(key.clone(), Value::Number(ee as f64));
                            }
                        }
                    }
                }
            }
        }
        Ok(result)
    }

    fn tuple_step(
        &mut self,
        step: &Node,
        input: &Value<'a>,
        tuple_bindings: Option<&Value<'a>>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        // The keys a step gives its tuples, made once for the step and shared by each tuple,
        // where each tuple allocated its own (0.27 #14).
        let at: Rc<str> = "@".into();
        let index = step.attrs().index.as_deref().map(Rc::<str>::from);
        if let NodeKind::Sort { terms } = &step.kind {
            let result = match tuple_bindings {
                Some(bindings) => {
                    let sorted = self.sort(step, terms, bindings, env)?;
                    // jsonata-js binds no position on a sort that does not start the stream
                    // (`items#$i^(p)#$j`); jlens binds it, as `items^(p)#$j` does
                    // (compatibility.md). The tuples are the path's own, as for an index stage.
                    if let (Some(index), Value::Array(arr)) = (&index, &sorted) {
                        for (ss, tuple) in arr.items().iter().enumerate() {
                            self.visit(1)?;
                            if let Value::Object(o) = tuple {
                                o.borrow_mut()
                                    .insert(index.clone(), Value::Number(ss as f64));
                            }
                        }
                    }
                    sorted
                }
                None => {
                    let sorted = self.sort(step, terms, input, env)?;
                    // Each tuple made is a visit (0.39 #14).
                    let items = sorted.items_or_self();
                    let mut tuples = Vec::with_capacity(self.room(items.len()));
                    for (ss, item) in items.into_iter().enumerate() {
                        self.visit(1)?;
                        let mut tuple = Map::default();
                        tuple.insert(at.clone(), item);
                        if let Some(index) = &index {
                            tuple.insert(index.clone(), Value::Number(ss as f64));
                        }
                        tuples.push(Value::object(tuple));
                    }
                    Value::array(tuples, SEQUENCE | TUPLE_STREAM)
                }
            };
            return self.stages(step, result, env);
        }
        let focus = step.attrs().focus.as_deref().map(Rc::<str>::from);
        let label = step.attrs().ancestor_label.as_deref().map(Rc::<str>::from);
        // The fields a step adds to each tuple that is not a tuple stream.
        let adds = 1
            + usize::from(focus.is_some())
            + usize::from(index.is_some())
            + usize::from(label.is_some());

        // The tuples are read where they are, and each made from the input is a visit (0.39 #14).
        let mut made: Vec<Value<'a>> = Vec::new();
        let bindings: &[Value<'a>] = match tuple_bindings {
            Some(Value::Array(a)) => a.items(),
            Some(b) => std::slice::from_ref(b),
            None => {
                let items = input.as_array().map_or(&[][..], |a| a.items());
                made.reserve(self.room(items.len()));
                for item in items {
                    self.visit(1)?;
                    let mut t = Map::default();
                    t.insert(at.clone(), item.clone());
                    made.push(Value::object(t));
                }
                &made
            }
        };

        let mut out = Vec::new();
        for tuple in bindings {
            let step_env = self.frame_from_tuple(env, tuple);
            let context = tuple_get(tuple, "@");
            let res = self.eval(step, &context, &step_env);
            self.release(step_env);
            let res = res?;
            if res.is_undefined() {
                continue;
            }
            // A value that is not an array is its one item, without a list of its own, and
            // so is an array the step constructs, unless the step filters its items
            // (`orders#$i.[items.sku]`, jsonata-js#841, in 2.3.0).
            let (items, res_is_tuple): (&[Value<'a>], bool) = match &res {
                Value::Array(a) if !(a.has(CONS) && step.attrs().stages.is_empty()) => {
                    (a.items(), a.is_tuple_stream())
                }
                other => (std::slice::from_ref(other), false),
            };
            // Each tuple made is a visit: `$a@$x.$x` made a tuple for each item of `$a` in one
            // step (0.39 #14).
            self.check_array(out.len() + items.len())?;
            for (bb, item) in items.iter().enumerate() {
                self.visit(1)?;
                let room = match (res_is_tuple, item) {
                    (true, Value::Object(o)) => o.borrow().len(),
                    (true, _) => 0,
                    (false, _) => adds,
                };
                let mut t = tuple_map_with_room(tuple, room);
                if res_is_tuple {
                    if let Value::Object(o) = item {
                        for (k, v) in o.borrow().iter() {
                            t.insert(k.clone(), v.clone());
                        }
                    }
                } else {
                    if let Some(focus) = &focus {
                        t.insert(focus.clone(), item.clone());
                        t.insert(at.clone(), context.clone());
                    } else {
                        t.insert(at.clone(), item.clone());
                    }
                    if let Some(index) = &index {
                        t.insert(index.clone(), Value::Number(bb as f64));
                    }
                    if let Some(label) = &label {
                        t.insert(label.clone(), context.clone());
                    }
                }
                out.push(Value::object(t));
            }
        }
        let result = Value::array(out, SEQUENCE | TUPLE_STREAM);
        self.stages(step, result, env)
    }

    /// Notes, for a tracer, the focus variable of the step whose predicate this is
    /// ([`Self::focus_of`]). Only the expression's nodes are noted, whose ids are unique.
    #[cold]
    #[inline(never)]
    fn note_focus(&mut self, step: &Node, predicate: &Node) {
        if let Some(focus) = &step.attrs().focus
            && !predicate.untraced
            && !self.focus_of.iter().any(|(id, _)| *id == predicate.id)
        {
            self.focus_of.push((predicate.id, focus.as_str().into()));
        }
    }

    /// Applies a predicate to a sequence (jsonata-js `evaluateFilter`). It is kept out of
    /// `eval`, which it made 3% slower on `customer.name` when inlined there.
    ///
    /// `chained` says that another predicate follows. A predicate that gives the same number
    /// for every item then selects an array as a literal index does: the array itself, whose
    /// items the next predicate reads, where a sequence that holds it would give the next one
    /// the array as its one item (`$arr[$i][$j]`, jsonata-js#861, in 2.3.0).
    #[inline(never)]
    fn filter(
        &mut self,
        predicate: &Node,
        constant: bool,
        input: Value<'a>,
        env: &Env<'a>,
        chained: bool,
    ) -> Result<Value<'a>> {
        let is_tuple = input.has_flag(TUPLE_STREAM);
        let flags = SEQUENCE | if is_tuple { TUPLE_STREAM } else { 0 };
        let mut results = Vec::new();

        // An index, and a predicate that gives the same value for each item, read the items
        // they pick: an array of the input not read yet reads them alone (ADR 0010, amendment).
        if let NodeKind::Number { value } = predicate.kind {
            let len = match &input {
                Value::Array(a) => a.len(),
                _ => 1,
            };
            let item = match item_index(value, len) {
                Some(i) => match &input {
                    Value::Array(a) => a.item(i),
                    other => other.clone(),
                },
                None => Value::Undefined,
            };
            match item {
                Value::Undefined => {}
                Value::Array(_) => return Ok(item),
                other => results.push(other),
            }
            return Ok(Value::array(results, flags));
        }

        // A tracer is given each item's test, so it sees the predicate evaluated per item. A
        // tuple stream binds variables for each item, so a predicate that reads one is tested
        // against each.
        if constant
            && self.tracer.is_none()
            && (!is_tuple || crate::process::constant_from(predicate, false))
        {
            let position = self.filter_constant(predicate, &input, env, &mut results)?;
            return Ok(selected(results, flags, chained && position && !is_tuple));
        }

        // The items are read where they are: copying them would cost more than an index takes
        // (`items[0]` of 100,000 items, ADR 0021).
        let items: &[Value<'a>] = match &input {
            Value::Array(a) => a.items(),
            other => std::slice::from_ref(other),
        };
        if let Some(t) = self.tracer_at(predicate) {
            t.filter_begin(predicate);
        }
        let tested = self.filter_items(predicate, items, is_tuple, env, &mut results);
        if let Some(t) = self.tracer_at(predicate) {
            t.filter_end(predicate);
        }
        let position = tested?;
        Ok(selected(results, flags, chained && position))
    }

    /// Tests each item against a predicate, collecting those that pass. The answer is whether
    /// the predicate gave one number for each item, and the same position for them all: never
    /// for a tuple stream, whose items are not indexed that way.
    fn filter_items(
        &mut self,
        predicate: &Node,
        items: &[Value<'a>],
        is_tuple: bool,
        env: &Env<'a>,
        results: &mut Vec<Value<'a>>,
    ) -> Result<bool> {
        let len = items.len() as f64;
        let mut same_position = !is_tuple;
        let mut position = f64::NAN;
        for (index, item) in items.iter().enumerate() {
            let before = results.len();
            let (context, frame) = if is_tuple {
                (tuple_get(item, "@"), self.frame_from_tuple(env, item))
            } else {
                (item.clone(), env.clone())
            };
            let res = self.eval(predicate, &context, &frame);
            if is_tuple {
                self.release(frame);
            }
            let mut res = res?;
            if res.is_numeric()? {
                res = Value::array(vec![res], 0);
            } else {
                same_position = false;
            }
            // Several values are a visit each, counted before they are read: 100,000 numbers
            // for each of a hundred items took 461 ms under a step limit of 500 (0.38 #31), and
            // the scan for numbers took none (0.39 #42). One is the predicate's step.
            if let Value::Array(a) = &res
                && a.items().len() > 1
            {
                self.visit(a.items().len())?;
            }
            if res.is_array_of_numbers()? {
                // Read where they are, not copied.
                let numbers = res.as_array().map_or(&[][..], |a| a.items());
                // A position given many times selects its item as many times
                // (`[0..9][($i := $; [1..20].$i)]` is 200 items), so the results can pass the
                // size limit with no array of the size built: they are counted then. One
                // number selects an item at most once, which needs no count.
                let many = numbers.len() > 1;
                for n in numbers {
                    let mut ii = n.as_number().unwrap_or(f64::NAN).floor();
                    if ii < 0.0 {
                        ii += len;
                    }
                    if index > 0 && ii != position {
                        same_position = false;
                    }
                    position = ii;
                    if ii == index as f64 {
                        if many {
                            self.check_array(results.len() + 1)?;
                        }
                        results.push(item.clone());
                    }
                }
            } else if boolean(&res, self)? == Some(true) {
                results.push(item.clone());
            }
            if self.tracer_at(predicate).is_some() {
                self.trace_filter_item(
                    predicate,
                    index,
                    item,
                    &context,
                    is_tuple,
                    results.len() > before,
                );
            }
        }
        Ok(same_position)
    }

    /// Tells the tracer of an item a predicate tested: the item, never the tuple that carries
    /// it (`{"@": …, "i": 0}`, 0.40 #30), which is the context unless a focus variable holds it
    /// ([`Self::focus_of`]).
    #[cold]
    #[inline(never)]
    fn trace_filter_item(
        &mut self,
        predicate: &Node,
        index: usize,
        item: &Value<'a>,
        context: &Value<'a>,
        is_tuple: bool,
        passed: bool,
    ) {
        let focused = match self.focus_of.iter().find(|(id, _)| *id == predicate.id) {
            Some((_, name)) if is_tuple => Some(tuple_get(item, name)),
            _ => None,
        };
        let tested = match (&focused, is_tuple) {
            (Some(value), _) => value,
            (None, true) => context,
            (None, false) => item,
        };
        if let Some(t) = self.tracer_at(predicate) {
            t.filter_item(predicate, index, ValueRef(tested), passed);
        }
    }

    /// Tests the items against a predicate that gives the same value for each: evaluated once,
    /// and not at all when there is no item, as when each item is tested.
    /// The items pass in their order, an item given by several indexes once for each. The
    /// answer is whether the predicate gave one number, the position of the item it selects.
    fn filter_constant(
        &mut self,
        predicate: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
        results: &mut Vec<Value<'a>>,
    ) -> Result<bool> {
        let (len, array) = match input {
            Value::Array(a) => (a.len(), Some(a)),
            _ => (1, None),
        };
        if len == 0 {
            return Ok(false);
        }
        // The predicate reads nothing from the items, so none is read for it. Each further item
        // would take what evaluating it for the first took.
        let mut further = len - 1;
        let mut before = self.taken()?;
        let mut res = self.eval(predicate, &Value::Undefined, env)?;
        let mut after = self.taken()?;
        if further > 0 && after.copied != before.copied {
            // A joined string is copied by its first read alone, so the first item may take more
            // than the others: the second tells what each of those takes.
            before = after;
            res = self.eval(predicate, &Value::Undefined, env)?;
            after = self.taken()?;
            further -= 1;
        }
        self.take_again(&before, &after, further)?;
        // One number, the common case, needs no list of positions.
        if res.is_numeric()? {
            if let Some(index) = item_index(res.as_number().unwrap_or(f64::NAN), len) {
                match array {
                    Some(a) => a.pick(&[index], results),
                    None => results.push(input.clone()),
                }
            }
            return Ok(true);
        }
        // The values each item would read, as `filter_items` counts them, whatever they are:
        // those of the first before they are scanned (0.39 #42).
        let values = res.as_array().map_or(1, |a| a.items().len());
        if values > 1 {
            self.visit(values)?;
        }
        let numbers = res.is_array_of_numbers()?;
        if values > 1 {
            self.visit(values.saturating_mul(len - 1))?;
        }
        if numbers {
            let positions = || {
                res.as_array()
                    .map_or(&[][..], |a| a.items())
                    .iter()
                    .filter_map(|n| item_index(n.as_number().unwrap_or(f64::NAN), len))
            };
            // As `filter_items` counts the items that several positions select (0.38 #31), and
            // before the positions are kept: 2 million of them were copied and sorted under a
            // limit of 10 (0.40 #55).
            let count = positions().count();
            if values > 1 {
                self.check_array(results.len().saturating_add(count))?;
            }
            let mut indexes = Vec::with_capacity(count);
            indexes.extend(positions());
            indexes.sort_unstable();
            match array {
                Some(a) => a.pick(&indexes, results),
                None => results.extend(indexes.iter().map(|_| input.clone())),
            }
        } else {
            // Each item would walk the values again, in a walk of its own.
            let before = self.steps_taken();
            let passes = boolean(&res, self)? == Some(true);
            let walked = self.steps_taken() - before;
            if walked > 0 {
                self.charge(walked.saturating_mul(len as u64 - 1))?;
            }
            if passes {
                match array {
                    Some(a) => results.extend(a.items().iter().cloned()),
                    None => results.push(input.clone()),
                }
            }
        }
        Ok(false)
    }

    // -----------------------------------------------------------------------------------------
    // Operators

    /// `=` or `!=` with a string literal operand, compared without building the literal's
    /// value. `None` when neither operand is one, when it is long, as evaluating it then counts
    /// its bytes ([`Self::literal`]), or when a tracer is attached, which is given both operands
    /// as values.
    fn equals_literal(
        &mut self,
        op: BinaryOp,
        lhs_node: &Node,
        rhs_node: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Option<Value<'a>>> {
        if self.tracer.is_some() {
            return Ok(None);
        }
        let (literal, other, literal_first) =
            match (string_literal(lhs_node), string_literal(rhs_node)) {
                (_, Some(literal)) => (literal, lhs_node, false),
                (Some(literal), None) => (literal, rhs_node, true),
                (None, None) => return Ok(None),
            };
        if literal.len() >= LONG_LITERAL {
            return Ok(None);
        }
        // Evaluating the literal could only fail on its guardrails, checked in its place.
        if literal_first {
            self.literal_guardrails()?;
        }
        let value = self.eval(other, input, env)?;
        if !literal_first {
            self.literal_guardrails()?;
        }
        let result = match &value {
            Value::Undefined => false,
            Value::String(s) => {
                let poll: &dyn value::Poll = self;
                value::equal_strings(s, literal, &mut { poll })? == (op == BinaryOp::Eq)
            }
            _ => op == BinaryOp::Ne,
        };
        Ok(Some(Value::Bool(result)))
    }

    /// A template string: its text, and the value of each embedded expression cast to a string
    /// as `&` casts it (undefined adds nothing, a function the empty string).
    fn template(
        &mut self,
        expr: &Node,
        parts: &[TemplatePart],
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        // One part is taken as it is: the literal's shared string, or the value's string.
        match parts {
            [] => return Ok(Value::string(self.literal(expr, ""))),
            [TemplatePart::Text(text)] => return Ok(Value::string(self.literal(expr, text))),
            [TemplatePart::Expr { .. }] => {
                return self.template_part(&parts[0], input, env).map(Value::String);
            }
            _ => {}
        }
        // The parts are copied into one text until a long value, which is joined to it as `&`
        // joins it, without a copy: copied whole, a template that doubled a string 25 times made
        // 1.5 s of copies within 300 steps (0.39 #41). What is copied, short values and the
        // template's own text, is counted before the text is made.
        let mut out = String::new();
        for (i, part) in parts.iter().enumerate() {
            let at = |e: Error| e.at(expr.span, expr.position);
            match part {
                TemplatePart::Text(text) => {
                    self.check_joined(out.len(), text.len()).map_err(at)?;
                    out.push_str(text);
                }
                TemplatePart::Expr { .. } => {
                    let value = self.template_part(part, input, env)?;
                    self.check_joined(out.len(), value.len()).map_err(at)?;
                    if value.len() >= crate::text::JOIN_MIN {
                        return self.template_joined(expr, out, value, &parts[i + 1..], input, env);
                    }
                    // Short, so never a joined string, whose text reading would make.
                    out.push_str(&value);
                }
            }
        }
        self.visit_bytes(out.len())?;
        Ok(Value::string(out))
    }

    /// The rest of a template string once a part's value is long: `out`, the text before, and
    /// `value` joined, then the `rest` of the parts, each long value joined and the short parts
    /// between copied (0.39 #41). Out of line, as `&`'s joining is out of the common path.
    #[cold]
    #[inline(never)]
    fn template_joined(
        &mut self,
        expr: &Node,
        out: String,
        value: Text,
        rest: &[TemplatePart],
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let mut copied = out.len();
        let mut joined = Text::join(Text::from(out), value);
        let mut out = String::new();
        for part in rest {
            let at = |e: Error| e.at(expr.span, expr.position);
            let before = joined.len() + out.len();
            match part {
                TemplatePart::Text(text) => {
                    self.check_joined(before, text.len()).map_err(at)?;
                    copied += text.len();
                    out.push_str(text);
                }
                TemplatePart::Expr { .. } => {
                    let value = self.template_part(part, input, env)?;
                    self.check_joined(before, value.len()).map_err(at)?;
                    if value.len() >= crate::text::JOIN_MIN {
                        if !out.is_empty() {
                            joined = Text::join(joined, Text::from(std::mem::take(&mut out)));
                        }
                        joined = Text::join(joined, value);
                    } else {
                        copied += value.len();
                        out.push_str(&value);
                    }
                }
            }
        }
        self.visit_bytes(copied)?;
        if !out.is_empty() {
            joined = Text::join(joined, Text::from(out));
        }
        if joined.is_joined() && !self.ropes {
            self.watch_ropes();
        }
        Ok(Value::String(joined))
    }

    /// The value of a template's embedded expression, cast to a string.
    fn template_part(
        &mut self,
        part: &TemplatePart,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Text> {
        let TemplatePart::Expr {
            expression,
            span,
            position,
        } = part
        else {
            return Ok(Text::default());
        };
        Ok(match self.eval(expression, input, env)? {
            Value::String(s) => s,
            v => functions::to_string(&v, false, self.limits.max_string_length, &mut self.visits())
                // As in jsonata-js, an error casting the value points at the `{`.
                .map_err(|e| e.at(*span, *position).with("token", "{"))?
                .map(Text::from)
                .unwrap_or_default(),
        })
    }

    /// The shared string of the string literal `node`, whose text is `text`: made the first time
    /// the evaluation meets it and cloned afterwards. The text is compared on each use, since
    /// node ids are unique only within one tree and `$eval` evaluates others; a long one's
    /// comparison, or copy, counts its bytes ([`Self::read_later`]): 1,000 uses of a literal of
    /// 10 MB in `$eval`'s text compared 10 GB within 7,000 steps (0.40 #29).
    fn literal(&mut self, node: &Node, text: &str) -> Rc<str> {
        let id = node.id as usize;
        if text.len() >= LONG_LITERAL {
            self.read_later(text.len());
        }
        if let Some(Some(shared)) = self.literals.get(id)
            && **shared == *text
        {
            return shared.clone();
        }
        let shared: Rc<str> = Rc::from(text);
        if id < LITERALS_MAX {
            if id >= self.literals.len() {
                self.literals.resize(id + 1, None);
            }
            self.literals[id] = Some(shared.clone());
        }
        shared
    }

    /// The regex literal `node`, `/pattern/flags`: compiled once for the expression
    /// ([`Patterns`]) and made once for the evaluation. As in [`Self::literal`], the literals
    /// of other trees are kept apart, compared on each use.
    ///
    /// Inlined into `eval_inner` on purpose (0.37 #7): out of line, or left to the compiler,
    /// `eval_inner`'s frame shrank from 896 bytes to 368, and evaluations without a regex
    /// (`group-by`, `shipping rule`) became 9-10% slower on the M1, aligned builds too; inlined
    /// (a frame of 720 bytes), they are within 1% of before. See `docs/notes/perf-0.37.md`.
    #[inline(always)]
    fn regex(&mut self, node: &Node, pattern: &str, flags: &str) -> Result<Rc<Regex>> {
        let id = node.id as usize;
        if pattern.len() >= LONG_LITERAL {
            self.read_later(pattern.len());
        }
        if let Some(Some(re)) = self.regexes.get(id)
            && re.pattern.source == pattern
            && re.pattern.flags == flags
        {
            return Ok(re.clone());
        }
        let compiled = self
            .pattern(node, pattern, flags)
            .map_err(|e| e.at(node.span, node.position))?;
        let keys = self
            .regex_keys
            .get_or_insert_with(|| Rc::new(regex::Keys::new()));
        let re = Rc::new(Regex {
            pattern: compiled,
            keys: keys.clone(),
        });
        if id < LITERALS_MAX {
            if id >= self.regexes.len() {
                self.regexes.resize(id + 1, None);
            }
            self.regexes[id] = Some(re.clone());
        }
        Ok(re)
    }

    /// The compiled pattern of a regex literal the evaluation meets, compiled now if no other
    /// evaluation has. Either way it spends the steps compiling it takes, so that the count does
    /// not tell which evaluation came first (ADR 0018); a limit stops the compilation as it does
    /// a match (0.40 #64).
    #[cold]
    #[inline(never)]
    fn pattern(&self, node: &Node, pattern: &str, flags: &str) -> Result<Arc<Pattern>> {
        let slot = self
            .patterns
            .and_then(|patterns| patterns.slot(self.ast, node));
        if let Some(compiled) = slot.and_then(regex::Slot::compiled) {
            self.charge(compiled.steps)?;
            return Ok(compiled);
        }
        let compiled = Pattern::new(pattern, flags, &mut || {
            self.charge(1)?;
            self.timeout()?;
            self.cancelled()
        })?;
        Ok(match slot {
            Some(slot) => slot.keep(compiled),
            None => Arc::new(compiled),
        })
    }

    /// [`Self::guardrails`] of a literal evaluated one level below the current node.
    fn literal_guardrails(&self) -> Result<()> {
        if self.depth >= self.limits.max_depth {
            return Err(Error::new("D1011").with("value", self.limits.max_depth));
        }
        self.charge(1)?;
        self.watch()
    }

    fn binary(
        &mut self,
        expr: &Node,
        op: BinaryOp,
        lhs_node: &Node,
        rhs_node: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let locate = |e: Error| error_of_operator(e, expr, op);
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
            && let Some(result) = self.equals_literal(op, lhs_node, rhs_node, input, env)?
        {
            return Ok(result);
        }
        let lhs = self.eval(lhs_node, input, env)?;

        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            let l = boolean(&lhs, self).map_err(locate)?.unwrap_or(false);
            let decided = match op {
                BinaryOp::And if !l => Some(false),
                BinaryOp::Or if l => Some(true),
                _ => None,
            };
            if decided.is_some()
                && let Some(t) = self.tracer_at(expr)
            {
                t.short_circuit(expr);
            }
            let result = match decided {
                Some(value) => value,
                None => {
                    let rhs = self.eval(rhs_node, input, env).map_err(locate)?;
                    boolean(&rhs, self).map_err(locate)?.unwrap_or(false)
                }
            };
            return Ok(Value::Bool(result));
        }

        let rhs = self.eval(rhs_node, input, env)?;
        if let Some(t) = self.tracer_at(expr)
            && matches!(
                op,
                BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge
                    | BinaryOp::In
            )
        {
            t.operands(expr, ValueRef(&lhs), ValueRef(&rhs));
        }
        let result = match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                numeric(&lhs, &rhs, op, &*self)
            }
            BinaryOp::Eq | BinaryOp::Ne => Ok(if lhs.is_undefined() || rhs.is_undefined() {
                Value::Bool(false)
            } else {
                let equal = lhs.deep_eq_within(&rhs, self).map_err(locate)?;
                Value::Bool(equal == (op == BinaryOp::Eq))
            }),
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                comparison(&lhs, &rhs, op, &*self)
            }
            BinaryOp::Concat => {
                // A string side is taken as it is, so that a long result holds both sides
                // instead of a copy (`Text::join`).
                let limit = self.limits.max_string_length;
                let side = |v: Value<'a>| -> Result<Text> {
                    Ok(match v {
                        Value::String(s) => s,
                        v => functions::to_string(&v, false, limit, &mut self.visits())?
                            .map(Text::from)
                            .unwrap_or_default(),
                    })
                };
                let l = side(lhs).map_err(locate)?;
                let r = side(rhs).map_err(locate)?;
                self.check_joined(l.len(), r.len()).map(|()| {
                    let text = Text::join(l, r);
                    if text.is_joined() && !self.ropes {
                        self.watch_ropes();
                    }
                    Value::String(text)
                })
            }
            BinaryOp::Range => self.range_counted(&lhs, &rhs),
            // The items are compared where they are: a copy of the list, for each item of a
            // predicate such as `items[code in $codes]`, took most of the time of a long list.
            // Each item compared is a visit: 200,000 for each of fifty items took 102 ms under a
            // step limit of 1,000 (0.38 #31).
            BinaryOp::In => self.member(&lhs, &rhs).map(Value::Bool),
            BinaryOp::And | BinaryOp::Or => unreachable!("handled above"),
        };
        result.map_err(locate)
    }

    /// `lhs..rhs`, each item a visit (0.38 #31). Out of line, as `in`: their code in the operators'
    /// match made `recursion` 2-3% slower.
    /// The items are counted before they are made: `[1..10000000]` took 374 ms and 240 MB
    /// under a step limit of 10 (0.39 #14).
    #[inline(never)]
    fn range_counted(&self, lhs: &Value<'a>, rhs: &Value<'a>) -> Result<Value<'a>> {
        let Some((l, r)) = range_bounds(lhs, rhs, self.limits.max_array_length, self)? else {
            return Ok(Value::Undefined);
        };
        self.visit((r - l + 1) as usize)?;
        Ok(Value::sequence(
            (l..=r).map(|n| Value::Number(n as f64)).collect(),
        ))
    }

    /// `lhs in rhs`, each item compared a visit (0.38 #31), counted a chunk at a time: the
    /// count after the whole scan let `0 in $big` scan 2 million items past a step limit of
    /// 200 (0.39 #14). A string of a visit or more is compared item by item, its bytes counted
    /// before each comparison: 1,024 strings of 1 MB were compared in one chunk under 3,000
    /// steps (0.40 #29).
    #[inline(never)]
    fn member(&self, lhs: &Value<'a>, rhs: &Value<'a>) -> Result<bool> {
        if lhs.is_undefined() {
            return Ok(false);
        }
        let poll: &dyn value::Poll = self;
        match rhs {
            Value::Array(a) => {
                let long =
                    matches!(lhs, Value::String(s) if s.len() >= crate::text::BYTES_PER_VISIT);
                for chunk in a.items().chunks(Visits::PER_STEP as usize) {
                    let found = if long {
                        let mut found = None;
                        for (i, item) in chunk.iter().enumerate() {
                            if item.strict_eq_within(lhs, &mut { poll })? {
                                found = Some(i);
                                break;
                            }
                        }
                        found
                    } else {
                        chunk.iter().position(|item| item.strict_eq(lhs))
                    };
                    self.visit(found.map_or(chunk.len(), |i| i + 1))?;
                    if found.is_some() {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            rhs => rhs.strict_eq_within(lhs, &mut { poll }),
        }
    }

    fn array_constructor(
        &mut self,
        expr: &Node,
        items: &[Node],
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let mut out = Vec::new();
        for item in items {
            let value = self.eval(item, input, env)?;
            if value.is_undefined() {
                continue;
            }
            if matches!(item.kind, NodeKind::Array { .. }) {
                self.check_array(out.len() + 1)?;
                out.push(value);
            } else {
                match &value {
                    Value::Array(a) => {
                        // Each item copied is a visit: twenty-one levels of `[$a, $a]` and
                        // four copies took 399 ms past a step limit of 500 (0.39 #14).
                        self.check_array(out.len() + a.items().len())?;
                        self.extend_counted(&mut out, a.items())?;
                    }
                    other => {
                        self.check_array(out.len() + 1)?;
                        out.push(other.clone());
                    }
                }
            }
        }
        Ok(Value::array(
            out,
            if expr.attrs().cons_array { CONS } else { 0 },
        ))
    }

    /// Group-by and object construction (jsonata-js `evaluateGroupExpression`), whose errors are
    /// `at` a place.
    fn group(
        &mut self,
        pairs: &[(Node, Node)],
        at: (Span, usize),
        input: Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let reduce = input.has_flag(TUPLE_STREAM);
        let single = match &input {
            _ if reduce => None,
            Value::Array(a) if a.items().len() > 1 => None,
            Value::Array(a) => Some(a.items().first().cloned().unwrap_or_default()),
            _ => Some(input.clone()),
        };
        if let Some(item) = single {
            return self.object_of_item(pairs, at, item, env);
        }
        // The items are read where they are, each a visit: `$big{}` copied and walked them with
        // no step (0.39 #14).
        let undefined = [Value::Undefined];
        let items = match &input {
            // An empty input still produces a literal object.
            Value::Array(a) if a.items().is_empty() && !reduce => &undefined[..],
            Value::Array(a) => a.items().as_slice(),
            other => std::slice::from_ref(other),
        };

        // key -> (items, index of the key/value pair that produced it, the items they join
        // into); the items are joined once at the end, as jsonata-js's repeated `fn.append`
        // would join them. The size limit `join_group` checks is checked as each item is added:
        // 5,000 items in 200 groups were copied under a limit of 10 (0.40 #29).
        let mut groups: IndexMap<Rc<str>, (Vec<Value<'a>>, usize, usize)> = IndexMap::new();
        let joined = |item: &Value<'a>| item.as_array().map_or(1, |a| a.items().len());
        for item in items {
            self.visit(1)?;
            let frame = if reduce {
                self.frame_from_tuple(env, item)
            } else {
                env.clone()
            };
            let context = if reduce {
                tuple_get(item, "@")
            } else {
                item.clone()
            };
            for (pair_index, (key_expr, _)) in pairs.iter().enumerate() {
                // A literal key is looked up by its text: evaluating it would build a string
                // per item, only to find the group already there.
                let literal = self.literal_key(key_expr);
                let mut evaluated: Option<Rc<str>> = None;
                let key = match literal {
                    Some(text) => {
                        self.literal_guardrails()?;
                        text
                    }
                    None => match self.eval(key_expr, &context, &frame)? {
                        Value::Undefined => continue,
                        Value::String(s) => {
                            evaluated = Some(s.into_rc());
                            evaluated.as_deref().unwrap_or_default()
                        }
                        other => {
                            let e = Error::new("T1003").at(at.0, at.1);
                            return Err(e.with_value("value", &other, &*self));
                        }
                    },
                };
                self.visit_key(key)?;
                match groups.get_mut(key) {
                    Some((data, index, len)) => {
                        if *index != pair_index {
                            return Err(Error::new("D1009").at(at.0, at.1).with("value", key));
                        }
                        *len = len.saturating_add(joined(item));
                        self.check_array(*len)?;
                        data.push(item.clone());
                    }
                    None => {
                        let key = match evaluated.clone() {
                            Some(key) => key,
                            None => self.literal(key_expr, key),
                        };
                        groups.insert(key, (vec![item.clone()], pair_index, joined(item)));
                    }
                }
            }
            if reduce {
                self.release(frame);
            }
        }

        let mut result = Map::default();
        for (key, (data, pair_index, _)) in groups {
            let max = self.limits.max_array_length;
            let data = join_group(data, max, &mut self.visits())?;
            let (context, frame) = if reduce {
                let mut tuple = reduce_tuple_stream(&data, max, &mut self.visits())?;
                let context = tuple.shift_remove("@").unwrap_or_default();
                let tuple = Value::object(tuple);
                (context, self.frame_from_tuple(env, &tuple))
            } else {
                (data, env.clone())
            };
            let value = self.eval(&pairs[pair_index].1, &context, &frame);
            if reduce {
                self.release(frame);
            }
            let value = value?;
            if !value.is_undefined() {
                result.insert(key, value);
            }
        }
        Ok(Value::object(result))
    }

    /// The text of a key that is a literal, taken without evaluating its node: not under a
    /// tracer, which is told of the node, nor for a long one, whose bytes its evaluation counts
    /// ([`Self::literal`]), nor past the depth that evaluating it would fail at.
    #[inline]
    fn literal_key<'n>(&self, key: &'n Node) -> Option<&'n str> {
        string_literal(key).filter(|text| {
            text.len() < LONG_LITERAL && self.tracer.is_none() && self.depth < self.limits.max_depth
        })
    }

    /// An object constructor over a single item, as `group` would build it without its groups:
    /// each key with the item as its context, then each value, in the same order.
    fn object_of_item(
        &mut self,
        pairs: &[(Node, Node)],
        at: (Span, usize),
        item: Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        // Until its value is evaluated, each key holds the index of the pair that produced it.
        let mut result = Map::with_capacity(pairs.len());
        for (pair_index, (key_expr, _)) in pairs.iter().enumerate() {
            let key = match self.literal_key(key_expr) {
                Some(text) => {
                    self.literal_guardrails()?;
                    self.literal(key_expr, text)
                }
                None => match self.eval(key_expr, &item, env)? {
                    Value::Undefined => continue,
                    Value::String(s) => s.into_rc(),
                    other => {
                        let e = Error::new("T1003").at(at.0, at.1);
                        return Err(e.with_value("value", &other, &*self));
                    }
                },
            };
            // The first is compared with no other.
            if pair_index > 0 {
                self.visit_key(&key)?;
            }
            // Each pair gives the item one key, so a key seen before comes from another pair.
            if let Err((key, _)) = result.insert_new(key, Value::Number(pair_index as f64)) {
                return Err(Error::new("D1009").at(at.0, at.1).with("value", &*key));
            }
        }
        let mut undefined = false;
        for slot in 0..result.len() {
            let Value::Number(pair_index) = result[slot] else {
                unreachable!("a key holds the index of its pair")
            };
            let value = self.eval(&pairs[pair_index as usize].1, &item, env)?;
            undefined |= value.is_undefined();
            result[slot] = value;
        }
        if undefined {
            result.retain(|_, value| !value.is_undefined());
        }
        Ok(Value::object(result))
    }

    /// Order-by (jsonata-js `evaluateSortExpression`).
    fn sort(
        &mut self,
        expr: &Node,
        terms: &[SortTerm],
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let Value::Array(arr) = input else {
            return Ok(input.clone());
        };
        if arr.items().len() <= 1 {
            return Ok(input.clone());
        }
        let items = arr.items();
        let is_tuple = arr.is_tuple_stream();
        // The index of each item is a visit, counted before the index is allocated (0.39 #14).
        self.visit(items.len())?;
        // jsonata-js evaluates the keys of both items at every comparison. Each item's key for
        // each term is kept on first use instead: the keys are still evaluated in the order
        // jsonata-js first evaluates them, so the first error is the same. A term's keys grow
        // to the last item a comparison reached in it: a later term breaks ties only, and the
        // merge sort reaches the items in their order, each first through the first term, whose
        // keys take steps. `items × terms` slots up front took gigabytes for many terms, and
        // `items` for each term the first comparison reached, 512 MB under 100 steps for twenty
        // tied terms (0.38 #31). A comparison of cached keys counts as a visit.
        let mut keys: Vec<Vec<Option<Value<'a>>>> = vec![Vec::new(); terms.len()];
        // The comparisons are counted here and given to `visit` a step's worth at a time: a call
        // for each made `sort + map` 2% slower.
        let mut compared = 0;
        let mut swap = |&a: &usize, &b: &usize| -> Result<bool> {
            let mut comp = 0;
            compared += 1;
            if compared == Visits::PER_STEP {
                compared = 0;
                self.visit(Visits::PER_STEP as usize)?;
            }
            for (t, term) in terms.iter().enumerate() {
                if comp != 0 {
                    break;
                }
                let term_keys = &mut keys[t];
                let reached = a.max(b) + 1;
                if term_keys.len() < reached {
                    // Doubled, up to the items: at most twice those reached. The first term
                    // starts at `KEYS_AT_ONCE` slots: growing a few hundred made `sort + map` 2%
                    // slower on the M1. A later term breaks ties only, so it starts at those
                    // reached, and the slots it adds are visits: thousands of tied terms took
                    // 96 KB each at the first comparison, and a tie between the last items
                    // reaches a term at the end (0.39 #15).
                    let least = if t == 0 { KEYS_AT_ONCE } else { 0 };
                    let len = reached.max(2 * term_keys.len()).max(least).min(items.len());
                    if t > 0 {
                        self.visit(len - term_keys.len())?;
                    }
                    term_keys.resize(len, None);
                }
                let mut key = |ev: &mut Self, i: usize| -> Result<Value<'a>> {
                    let slot = &mut term_keys[i];
                    if let Some(k) = slot {
                        return Ok(k.clone());
                    }
                    let v = &items[i];
                    let k = if is_tuple {
                        let frame = ev.frame_from_tuple(env, v);
                        let k = ev.eval(&term.expr, &tuple_get(v, "@"), &frame);
                        ev.release(frame);
                        k?
                    } else {
                        ev.eval(&term.expr, v, env)?
                    };
                    *slot = Some(k.clone());
                    Ok(k)
                };
                let aa = key(self, a)?;
                let bb = key(self, b)?;
                if aa.is_undefined() {
                    comp = if bb.is_undefined() { 0 } else { 1 };
                    continue;
                }
                if bb.is_undefined() {
                    comp = -1;
                    continue;
                }
                let comparable = |v: &Value<'a>| matches!(v, Value::String(_) | Value::Number(_));
                if !comparable(&aa) || !comparable(&bb) {
                    let bad = if comparable(&aa) { &bb } else { &aa };
                    return Err(err_at("T2008", expr).with_value("value", bad, &*self));
                }
                let ordering = match (&aa, &bb) {
                    (Value::Number(x), Value::Number(y)) => x.partial_cmp(y),
                    (Value::String(x), Value::String(y)) => {
                        let poll: &dyn value::Poll = &*self;
                        Some(value::order_strings(x, y, &mut { poll })?)
                    }
                    _ => {
                        return Err(err_at("T2007", expr)
                            .with_value("value", &aa, &*self)
                            .with_value("value2", &bb, &*self));
                    }
                };
                // As jsonata-js (`===`, then `<`): a NaN key is neither equal to nor less than
                // another, so it asks for a swap both ways.
                comp = match ordering {
                    Some(std::cmp::Ordering::Equal) => continue,
                    Some(std::cmp::Ordering::Less) => -1,
                    Some(std::cmp::Ordering::Greater) | None => 1,
                };
                if term.descending {
                    comp = -comp;
                }
            }
            Ok(comp == 1)
        };
        let order = functions::merge_sort((0..items.len()).collect(), &mut swap)?;
        self.visit(compared as usize)?;
        let sorted = order.into_iter().map(|i| items[i].clone()).collect();
        // The tuple stream is kept, so a filter or group-by after the sort sees the bound
        // variables, as in jsonata-js since 2.3.1 (pull request #886).
        let flags = if is_tuple { SEQUENCE | TUPLE_STREAM } else { 0 };
        Ok(Value::array(sorted, flags))
    }

    // -----------------------------------------------------------------------------------------
    // Functions

    /// A function call (jsonata-js `evaluateFunction`). `apply_to` is the left side of `~>`.
    fn call(
        &mut self,
        expr: &Node,
        procedure: &Node,
        args: &[Node],
        input: &Value<'a>,
        env: &Env<'a>,
        apply_to: Option<Value<'a>>,
    ) -> Result<Value<'a>> {
        if apply_to.is_none()
            && let NodeKind::Variable { name, .. } = &procedure.kind
            && let [arg] = args
            && let NodeKind::Path { .. } = arg.kind
            && let Some(value) = self.aggregate(expr, procedure, name, arg, input, env)?
        {
            return Ok(value);
        }
        let proc = self.eval(procedure, input, env)?;
        if proc.is_undefined()
            && let Some(step_name) = first_step_name(procedure)
            && js_truthy(&env.lookup(step_name))
        {
            // The user probably forgot the leading `$`.
            return Err(err_at("T1005", expr).with("token", step_name));
        }
        // A lambda's frame gives its list back when the call ends, so only a lambda takes one,
        // or a partial application of one; the list of a built-in function goes with its
        // arguments.
        let mut evaluated = match &proc {
            Value::Function(f) if f.lambda().is_some() => match self.lists.pop() {
                Some(mut list) => {
                    list.reserve_exact(args.len() + 1);
                    list
                }
                None => Vec::with_capacity(args.len() + 1),
            },
            _ => Vec::with_capacity(args.len() + 1),
        };
        if let Some(context) = apply_to {
            evaluated.push(context);
        }
        for a in args {
            evaluated.push(self.eval(a, input, env)?);
        }
        self.apply(&proc, evaluated, input, env)
            .map_err(|e| error_of_call(e, expr, procedure, env, self.ast))
    }

    /// `$sum`, `$average`, `$max`, `$min` or `$count` of a field of each item of an array
    /// (`items.price`), or `$count` of the items whose field is or is not a string literal
    /// (`items[code = "x"]`), computed from the items without building the array that the
    /// general path passes to the function. The steps are those the general path would take
    /// (ADR 0018), spent at the end. `None`, having spent nothing, where the general path would
    /// do anything else: another function bound to the name, a shape, a value or a limit it
    /// handles differently, a tracer.
    #[inline(never)]
    fn aggregate(
        &mut self,
        expr: &Node,
        procedure: &Node,
        name: &str,
        arg: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Option<Value<'a>>> {
        let kind = match name {
            "sum" => Aggregate::Sum,
            "count" => Aggregate::Count,
            "max" => Aggregate::Max,
            "min" => Aggregate::Min,
            "average" => Aggregate::Average,
            _ => return Ok(None),
        };
        let NodeKind::Path {
            steps,
            keep_singleton_array: false,
        } = &arg.kind
        else {
            return Ok(None);
        };
        // The general path evaluates nodes at most four levels below this one: the predicate's
        // field, in `$count(items[code = "x"])`. It also counts what its lookups pass.
        if self.tracer.is_some()
            || self.far
            || self.depth + 4 > self.limits.max_depth
            || !is_plain_step(procedure)
            || !is_plain_step(arg)
            || arg.attrs().keep_array
        {
            return Ok(None);
        }
        let Some((last, prefix)) = steps.split_last() else {
            return Ok(None);
        };
        let NodeKind::Name { name: field } = &last.kind else {
            return Ok(None);
        };
        if !prefix.iter().enumerate().all(|(ii, step)| {
            is_plain_step(step)
                && match step.kind {
                    NodeKind::Name { .. } => true,
                    NodeKind::Variable { .. } => ii == 0,
                    _ => false,
                }
        }) {
            return Ok(None);
        }
        // Without a prefix, the base is the input: an array for a field of each item, anything
        // else for `$count(items[..])`. Told before the function's lookup, which `$count(items)`
        // against an object would otherwise pay twice.
        if prefix.is_empty()
            && if is_plain_step(last) {
                !input.is_array()
            } else {
                kind != Aggregate::Count || input.is_array() || input.is_undefined()
            }
        {
            return Ok(None);
        }
        let function = env.lookup(name);
        let native = matches!(&function, Value::Function(f)
            if matches!(&**f, Function::Native(native) if native.name == name));
        if !native {
            return Ok(None);
        }
        // Nothing is read past the steps left: a lazy source read for a prefix the general
        // path would not reach, and failed, turned `U1006` into `U1004` (0.40 #29).
        if !self.can_spend(2 + prefix.len() as u64) {
            return Ok(None);
        }
        // The value the last step is evaluated against, and the steps that gave it.
        let (base, taken) = match prefix {
            [] => (input.clone(), 0),
            [
                Node {
                    kind: NodeKind::Variable { name, param },
                    ..
                },
            ] => (variable(name, *param, input, env), 1),
            _ => match plain_fields(prefix, input, env) {
                Some(found) => found,
                None => return Ok(None),
            },
        };
        let reduced = if is_plain_step(last) {
            self.aggregate_field(kind, &base, !prefix.is_empty(), field, taken)?
        } else if kind == Aggregate::Count && !base.is_array() && !base.is_undefined() {
            self.count_equal(last, &base, field, taken)?
        } else {
            None
        };
        reduced
            .map(|r| {
                r.map_err(|e| {
                    e.at_if_missing(expr.span, expr.position)
                        .with_token_if_missing(name)
                })
            })
            .transpose()
    }

    /// [`Self::aggregate`] of a field of each item of `base`, an array that a prefix of the path
    /// gave when `after_prefix`, or else the input. The outer `Result` holds the limits, the
    /// inner one the function's error.
    fn aggregate_field(
        &mut self,
        kind: Aggregate,
        base: &Value<'a>,
        after_prefix: bool,
        field: &str,
        taken: u64,
    ) -> Result<Option<Result<Value<'a>>>> {
        let Value::Array(array) = base else {
            return Ok(None);
        };
        // An array made by a constructor is a single item to the step after it.
        if after_prefix && array.has(CONS) {
            return Ok(None);
        }
        // As in `aggregate`, nothing is read past the steps left.
        if !self.can_spend(2 + taken) {
            return Ok(None);
        }
        let items = array.items();
        // Each value the step gives; any other than a number, or undefined, which the general
        // path leaves out, makes the function fail, except for `$count`, which counts it. An
        // item or a value that is an array is flattened by the general path.
        let mut count = 0usize;
        let mut other = false;
        // The items are read a chunk at a time, the clock and the token read between two, as the
        // steps they spend are charged after them (0.38 #5). A chunk is read only when the steps
        // left pay for it and the items before it, or the general path takes over, which fails
        // where they run out (0.38 #31). The sum and the extremes run on from one chunk to the
        // next in the order `sum` and `reduce` take them.
        let mut reduced = None;
        let mut seen = 2 + taken;
        for (i, chunk) in items.chunks(Visits::PER_STEP as usize).enumerate() {
            if i > 0 {
                self.timeout()?;
                self.watch()?;
            }
            seen += chunk.len() as u64;
            if !self.can_spend(seen) {
                return Ok(None);
            }
            let numbers = chunk.iter().filter_map(|item| {
                if item.is_array() {
                    other = true;
                    return None;
                }
                match functions::field(item, field) {
                    Value::Undefined => None,
                    Value::Number(x) => {
                        count += 1;
                        Some(x)
                    }
                    Value::Array(_) => {
                        other = true;
                        None
                    }
                    _ => {
                        count += 1;
                        other |= kind != Aggregate::Count;
                        None
                    }
                }
            });
            reduced = match (kind, reduced) {
                (Aggregate::Sum | Aggregate::Average, None) => Some(numbers.sum()),
                (Aggregate::Sum | Aggregate::Average, Some(total)) => {
                    Some(numbers.fold(total, |total, x| total + x))
                }
                (Aggregate::Max, _) => reduced.into_iter().chain(numbers).reduce(functions::js_max),
                (Aggregate::Min, _) => reduced.into_iter().chain(numbers).reduce(functions::js_min),
                (Aggregate::Count, _) => {
                    numbers.for_each(drop);
                    None
                }
            };
        }
        let reduced = match kind {
            Aggregate::Sum | Aggregate::Average => reduced.unwrap_or(0.0),
            _ => reduced.unwrap_or(f64::NAN),
        };
        if other || count > self.limits.max_array_length {
            return Ok(None);
        }
        // The procedure, the path, the prefix's steps and one for each item, and the polls of
        // the two walks over the values the general path takes, the signature's check of
        // `a<n>` and the function's scan, each a walk of its own (ADR 0018): the count was two
        // to eight steps short past 1,021 values, which an audit counts (0.40 #29).
        let walks = match kind {
            Aggregate::Count => 0,
            _ => walk_polls(2, count) + walk_polls(0, count),
        };
        self.charge(2 + taken + items.len() as u64)?;
        self.watch()?;
        // The walks run within the call, whose error a limit they reach is.
        if walks > 0
            && let Err(e) = self.charge(walks)
        {
            return Ok(Some(Err(e)));
        }
        // No value is an undefined argument.
        Ok(Some(match (kind, count) {
            (Aggregate::Count, n) => Ok(Value::Number(n as f64)),
            (_, 0) => Ok(Value::Undefined),
            (Aggregate::Sum, _) => value::finite(reduced),
            (Aggregate::Max | Aggregate::Min, _) => Ok(Value::Number(reduced)),
            (Aggregate::Average, n) => functions::mean(reduced, n, || {
                items
                    .iter()
                    .filter_map(|item| functions::field(item, field).as_number())
            }),
        }))
    }

    /// `$count` of the items of `base`'s field `field` that a filter comparing one of their
    /// fields with a string literal lets pass (`items[code = "x"]`), `base` being neither an
    /// array nor undefined. As [`Self::aggregate_field`].
    fn count_equal(
        &mut self,
        step: &Node,
        base: &Value<'a>,
        field: &str,
        taken: u64,
    ) -> Result<Option<Result<Value<'a>>>> {
        let a = step.attrs();
        let [
            Stage::Filter {
                expr: predicate,
                constant: false,
                ..
            },
        ] = &a.stages[..]
        else {
            return Ok(None);
        };
        if !a.predicate.is_empty()
            || a.group.is_some()
            || a.tuple
            || a.cons_array
            || a.focus.is_some()
            || a.index.is_some()
            || a.ancestor_label.is_some()
        {
            return Ok(None);
        }
        let NodeKind::Binary {
            op: op @ (BinaryOp::Eq | BinaryOp::Ne),
            lhs,
            rhs,
        } = &predicate.kind
        else {
            return Ok(None);
        };
        if !is_plain_step(predicate) || predicate.attrs().keep_array {
            return Ok(None);
        }
        // As `equals_literal` picks them.
        let (literal, other) = match (string_literal(lhs), string_literal(rhs)) {
            (_, Some(literal)) => (literal, lhs),
            (Some(literal), None) => (literal, rhs),
            (None, None) => return Ok(None),
        };
        // A long literal counts its bytes each time it is evaluated ([`Self::literal`]).
        if literal.len() >= LONG_LITERAL {
            return Ok(None);
        }
        let NodeKind::Path {
            steps,
            keep_singleton_array: false,
        } = &other.kind
        else {
            return Ok(None);
        };
        let [
            key @ Node {
                kind: NodeKind::Name { name: key_name },
                ..
            },
        ] = &steps[..]
        else {
            return Ok(None);
        };
        if !is_plain_step(other) || other.attrs().keep_array || !is_plain_step(key) {
            return Ok(None);
        }
        // As in `aggregate_field`, nothing is read past the steps left.
        let mut seen = 3 + taken;
        if !self.can_spend(seen) {
            return Ok(None);
        }
        let value = functions::field(base, field);
        if is_sequence(&value) {
            return Ok(None);
        }
        let items: &[Value<'a>] = match &value {
            Value::Array(array) => array.items(),
            other => std::slice::from_ref(other),
        };
        let mut passed = 0usize;
        // The strings as long as the literal, whose bytes are compared ([`value::equal_strings`]).
        let mut compared = 0usize;
        let each = literal.len() / crate::text::BYTES_PER_VISIT;
        for (i, item) in items.iter().enumerate() {
            // As in `aggregate_field`, the clock read once for each chunk, and the chunk read
            // when the steps left pay for it, the most visits its items may take included.
            if i % Visits::PER_STEP as usize == 0 {
                if i > 0 {
                    self.timeout()?;
                    self.watch()?;
                }
                let chunk = (items.len() - i).min(Visits::PER_STEP as usize) as u64;
                seen += 4 * chunk;
                let visits = (i as u64 + chunk) * (1 + each as u64);
                if !self.can_spend(seen + 1 + visits / u64::from(Visits::PER_STEP)) {
                    return Ok(None);
                }
            }
            if item.is_array() {
                return Ok(None);
            }
            let passes = match functions::field(item, key_name) {
                Value::Undefined => false,
                Value::String(s) => {
                    compared += usize::from(s.len() == literal.len());
                    (*s == *literal) == (*op == BinaryOp::Eq)
                }
                v if is_sequence(&v) => return Ok(None),
                _ => *op == BinaryOp::Ne,
            };
            passed += usize::from(passes);
        }
        if passed > self.limits.max_array_length {
            return Ok(None);
        }
        // Each item that passes is a visit, as the general path counts the filter's results
        // (0.40 #29), and the comparisons count the bytes they read, as `=` counts them.
        self.visit(passed.saturating_add(compared.saturating_mul(each)))?;
        // The procedure, the path, the prefix's steps, the step, and for each item the
        // comparison, the literal, the field's path and its step.
        self.charge(3 + taken + 4 * items.len() as u64)?;
        self.watch()?;
        Ok(Some(Ok(Value::Number(passed as f64))))
    }

    /// Applies a function on behalf of a native function (`$map`, `$sort`, `$replace`...). A
    /// recursion through such calls evaluates no expression between two levels when the
    /// lambda's body is a tail call (`function($n){ $map(..., function($v){ $f($v) }) }`), so
    /// each call counts as a level of depth and checks the stack itself.
    ///
    /// The function is applied with no input (null), as jsonata-js's closure around a function
    /// passed to a call, unless it was passed as it is ([`Call::unwrapped`]): a lambda then
    /// takes the input it was made in, which a call in tail position of its body takes as its
    /// context (0.36 #19).
    pub(crate) fn callback(
        &mut self,
        func: &Value<'a>,
        args: Vec<Value<'a>>,
        env: &Env<'a>,
        unwrapped: bool,
    ) -> Result<Value<'a>> {
        let input = match func {
            Value::Function(f) if unwrapped => match f.lambda() {
                Some(lambda) => lambda.input.clone(),
                None => Value::Null,
            },
            _ => Value::Null,
        };
        if crate::stack::exhausted() {
            return Err(self.too_deep());
        }
        let deep = !cfg!(target_arch = "wasm32") && !crate::stack::above(self.stack_floor);
        self.depth += 1;
        let result = if deep {
            self.grown(|ev| {
                ev.guardrails()?;
                ev.apply(func, args, &input, env)
            })
        } else {
            self.guardrails()
                .and_then(|()| self.apply(func, args, &input, env))
        };
        self.depth -= 1;
        result
    }

    /// The checks and the step of a function called back, with no function: for a built-in that
    /// runs a regex literal's matches itself where it would call the matcher back for each
    /// (`regex::Matches`), so that the limits and the step count stay what they were.
    pub(crate) fn callback_step(&mut self) -> Result<()> {
        if crate::stack::exhausted() {
            return Err(self.too_deep());
        }
        self.depth += 1;
        let result = self.guardrails();
        self.depth -= 1;
        result
    }

    /// Applies a function, running tail-call thunks in a loop (the trampoline). The trampoline
    /// passes its arguments as they are ([`Call::unwrapped`]); the first call does not.
    pub(crate) fn apply(
        &mut self,
        proc: &Value<'a>,
        args: Vec<Value<'a>>,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let mut result = self.apply_inner(proc, args, input, env, 0)?;
        if self.tracer.is_some() {
            return self.trampoline_traced(result, input, env);
        }
        while let Some(thunk) = thunk_of(&result) {
            result = self.tail_call(&thunk, input, env)?;
        }
        Ok(result)
    }

    /// Makes the call a thunk holds, from the trampoline.
    fn tail_call(
        &mut self,
        thunk: &Function<'a>,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let Function::Lambda(lambda) = thunk else {
            unreachable!("a thunk is a lambda");
        };
        let NodeKind::Function { procedure, args } = &lambda.def.body.kind else {
            unreachable!("a thunk's body is a call");
        };
        let next = self.eval(procedure, &lambda.input, &lambda.env)?;
        let mut evaluated = Vec::with_capacity(args.len());
        for a in args {
            evaluated.push(self.eval(a, &lambda.input, &lambda.env)?);
        }
        self.apply_inner(&next, evaluated, input, env, u64::MAX)
            .map_err(|e| error_of_call(e, procedure, procedure, &lambda.env, self.ast))
    }

    /// The trampoline under a tracer, which is told of each tail call as of a node evaluated
    /// where the call stands, with its annotation (0.39 #19): it enters the call before making
    /// it and leaves it with the value of the last call, the value that call has, as each is
    /// in tail position of the one before. The calls nest as in a recursion, each a frame of a
    /// tracer that keeps one, as an [`crate::audit::AuditCollector`] does. The calls entered
    /// are kept as runs of one function, so a function that calls itself takes one entry, not
    /// one for each call (0.40 #30).
    #[cold]
    #[inline(never)]
    fn trampoline_traced(
        &mut self,
        mut result: Value<'a>,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let mut entered: Vec<(Arc<crate::ast::LambdaDef>, usize)> = Vec::new();
        let outcome = loop {
            let Some(thunk) = thunk_of(&result) else {
                break Ok(result);
            };
            if let Function::Lambda(lambda) = &*thunk
                && let Some(t) = self.tracer_at(&lambda.def.body)
            {
                t.enter(&lambda.def.body, ValueRef(&lambda.input));
                match entered.last_mut() {
                    Some((def, calls)) if Arc::ptr_eq(def, &lambda.def) => *calls += 1,
                    _ => entered.push((lambda.def.clone(), 1)),
                }
            }
            match self.tail_call(&thunk, input, env) {
                Ok(next) => result = next,
                Err(e) => break Err(e),
            }
        };
        for (def, calls) in entered.iter().rev() {
            for _ in 0..*calls {
                self.trace_exit(&def.body, &outcome);
            }
        }
        outcome
    }

    /// Applies a function once; `unwrapped` is [`Call::unwrapped`] for a built-in one.
    fn apply_inner(
        &mut self,
        proc: &Value<'a>,
        args: Vec<Value<'a>>,
        input: &Value<'a>,
        env: &Env<'a>,
        unwrapped: u64,
    ) -> Result<Value<'a>> {
        let Value::Function(f) = proc else {
            return Err(Error::new("T1006"));
        };
        match &**f {
            Function::Lambda(lambda) => {
                let args = match &lambda.def.signature {
                    Some(sig) => sig.validate(args, input, &mut self.visits())?,
                    None => args,
                };
                self.apply_lambda(f, lambda, args)
            }
            Function::Native(native) => {
                let args = match &native.signature {
                    Some(sig) => sig.validate(args, input, &mut self.visits())?,
                    None => args,
                };
                self.read_texts(native.texts, &args)?;
                let result = (native.imp)(
                    self,
                    args,
                    &Call {
                        input,
                        env,
                        unwrapped,
                    },
                )?;
                self.check_size(result)
            }
            Function::Host(host) => {
                let args = match host.signature() {
                    // A `-` parameter takes the context as `HostCall::input` gives it.
                    Some(sig) => {
                        sig.validate_host(args, crate::host::context(input), &mut self.visits())?
                    }
                    None => args,
                };
                let result = self.call_host(host, &args, input, env)?;
                self.check_size(result)
            }
            Function::Partial {
                target,
                args: bound,
            } => {
                self.visit_arguments(bound.len())?;
                if let Function::Lambda(lambda) = &**target {
                    return self.apply_partial(f, lambda, bound, args);
                }
                let mut supplied = args.into_iter().enumerate();
                // jsonata-js passes the arguments it bound as they are, and the others as the
                // call to the partial application received them.
                let mut as_is = 0u64;
                // The place past the last argument given: the ones after it were left out.
                let mut given = 0;
                let mut full = Vec::with_capacity(bound.len());
                for (i, b) in bound.iter().enumerate() {
                    let (value, kept) = match b {
                        Some(v) => (v.clone(), true),
                        None => match supplied.next() {
                            Some((j, v)) => (v, j < 64 && unwrapped & (1 << j) != 0),
                            None => {
                                full.push(Value::Undefined);
                                continue;
                            }
                        },
                    };
                    if kept && i < 64 {
                        as_is |= 1 << i;
                    }
                    given = i + 1;
                    full.push(value);
                }
                // Like jsonata-js, which wraps the function in a lambda: no context value. Unlike
                // it, the signature of a built-in or a host function is checked, as a call checks
                // it: where JavaScript converts an argument of another type, a function here took
                // it for none, and gave nothing (compatibility.md, 0.41 #12).
                let result = match &**target {
                    Function::Native(native) => {
                        full.truncate(given);
                        let full = self.validate_partial(native, full)?;
                        self.read_texts(native.texts, &full)?;
                        (native.imp)(
                            self,
                            full,
                            &Call {
                                input: &Value::Undefined,
                                env,
                                unwrapped: as_is,
                            },
                        )
                    }
                    Function::Host(host) => {
                        let full = match host.signature() {
                            Some(sig) => {
                                full.truncate(given);
                                sig.validate_places(full, &mut self.visits())?
                            }
                            None => full,
                        };
                        self.call_host(host, &full, &Value::Undefined, env)
                    }
                    // jsonata-js applies the transform's own function, past its signature.
                    Function::Transform {
                        def,
                        env: closure_env,
                        span,
                        position,
                    } => {
                        let closure_env = closure_env.clone();
                        let obj = full.into_iter().next().unwrap_or_default();
                        self.transform(def, obj, &closure_env)
                            .map_err(|e| e.at_if_missing(*span, *position))
                    }
                    Function::Regex(_) | Function::RegexNext { .. } => {
                        let target = Value::Function(target.clone());
                        self.apply_inner(&target, full, &Value::Undefined, env, as_is)
                    }
                    _ => Err(Error::new("T1006")),
                }?;
                self.check_size(result)
            }
            Function::Transform {
                def,
                env: closure_env,
                span,
                position,
            } => {
                let args = transform_signature().validate(args, input, &mut self.visits())?;
                let closure_env = closure_env.clone();
                self.transform(
                    def,
                    args.into_iter().next().unwrap_or_default(),
                    &closure_env,
                )
                .map_err(|e| e.at_if_missing(*span, *position))
            }
            Function::Regex(re) => {
                let mut args = args.into_iter();
                // jsonata-js matches any other value as JavaScript's `String(value)`
                // ("undefined", "[object Object]"); jlens gives undefined (compatibility.md).
                let Value::String(text) = args.next().unwrap_or_default() else {
                    return Ok(Value::Undefined);
                };
                // The text is read, as a built-in's is: up to the offset to start from here, and
                // from there by the search (0.40 #29, #55).
                let from = match args.next() {
                    Some(Value::Number(n)) if n > 0.0 => {
                        let from = crate::regex::Offset::from_utf16(&text, n as usize);
                        self.visit_bytes(from.byte)?;
                        // `RegExp.prototype.exec` finds nothing from a `lastIndex` past the end.
                        if from.utf16 < n as usize {
                            return Ok(Value::Undefined);
                        }
                        from
                    }
                    _ => crate::regex::Offset::START,
                };
                crate::regex::exec(self, re, &text.into_rc(), from)
            }
            Function::RegexNext { re, text, last } => crate::regex::next(self, re, text, *last),
        }
    }

    /// Calls a host function, lending it the evaluator so that it can apply the functions among
    /// its arguments (ADR 0011). Out of line, to keep `apply_inner` small.
    #[inline(never)]
    fn call_host(
        &mut self,
        host: &crate::HostFunction,
        args: &[Value<'a>],
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let limit = self.limits.max_result_size;
        // A call back leaves the floor of the stack it ran on, with which no node after the call
        // would look for room on a stack above it, and a panic in one the depth it had reached.
        // Both are put back here, where every way out of a call back comes, one the host
        // function catches included (0.40 #52).
        let (floor, depth) = (self.stack_floor, self.depth);
        let result = host.call(input, limit, &HostCaller::new(self, args, env));
        (self.stack_floor, self.depth) = (floor, depth);
        let value = result?;
        // The call took as long as the host did and spent a few steps, of the 256 between two
        // reads of the clock: a function of 20 ms ran 83 to 248 times under a timeout of 100
        // ms, and the last few calls of an evaluation passed any (0.41 #11).
        self.timeout()?;
        Ok(value)
    }

    /// The call of `function`, the lambda `lambda` or a partial application of it. In line in
    /// each of its two callers: every call of a lambda goes through one.
    #[inline(always)]
    fn apply_lambda(
        &mut self,
        function: &Rc<Function<'a>>,
        lambda: &Lambda<'a>,
        mut args: Vec<Value<'a>>,
    ) -> Result<Value<'a>> {
        // Those left out are undefined ([`argument`]) and take no place: with one for each
        // parameter, the calls of a function of 33,000 took 2.9 GB within 40,000 steps (0.41
        // #11).
        args.truncate(lambda.def.params.len());
        // The frame is new, or one kept unshared, so no value reaches it, and the arguments
        // cannot: it joins a cycle only by a later binding of a closure, which `bind` records,
        // as it does for a block's frame, or by a transform storing a closure that reaches it
        // into an object it holds, which the transform records (0.32 #21). Recorded here, with
        // its weak reference, a call or a tuple whose values hold an object or a function would
        // never give its frame back (0.32 #20).
        let frame = self.frame(&lambda.env, Vars::Call(function.clone(), args));
        let result = self.eval(&lambda.def.body, &lambda.input, &frame);
        self.release(frame);
        result
    }

    /// The call of `function`, a partial application of `lambda` that keeps the arguments
    /// `bound`: those `args` supplies go in the places left. As in jsonata-js, a partial
    /// application is not checked against the lambda's signature, nor is its call.
    #[inline(never)]
    fn apply_partial(
        &mut self,
        function: &Rc<Function<'a>>,
        lambda: &Lambda<'a>,
        bound: &[Option<Value<'a>>],
        mut args: Vec<Value<'a>>,
    ) -> Result<Value<'a>> {
        // The arguments past the places are left out, and a place past them is undefined. From
        // the last place down, each argument moves up to its own, or is there: what it takes the
        // place of has moved.
        let mut place = bound.iter().filter(|b| b.is_none()).count();
        args.truncate(place);
        let supplied = args.len();
        args.resize_with(bound.len(), Value::default);
        for (i, b) in bound.iter().enumerate().rev() {
            if let Some(value) = b {
                args[i] = value.clone();
                continue;
            }
            place -= 1;
            if place < supplied {
                args.swap(place, i);
            }
        }
        self.apply_lambda(function, lambda, args)
    }

    /// The arguments of a call to a partial application of `native`, checked against its
    /// signature. `$clone(?)` of a text is let through: it reads the text as JSON, as in
    /// jsonata-js, where no value is lost (compatibility.md). `$random` and `$millis`, which
    /// declare no parameter, ignore the argument in the place they have, as there.
    #[inline(never)]
    fn validate_partial(
        &mut self,
        native: &'static functions::Native,
        mut args: Vec<Value<'a>>,
    ) -> Result<Vec<Value<'a>>> {
        let Some(sig) = &native.signature else {
            return Ok(args);
        };
        if native.name == "clone" && matches!(args.first(), Some(Value::String(_))) {
            return Ok(args);
        }
        if sig.params.is_empty() {
            args.clear();
        }
        sig.validate_places(args, &mut self.visits())
            .map_err(|e| e.with_token_if_missing(native.name))
    }

    /// Partial application (jsonata-js `evaluatePartialApplication`).
    fn partial(
        &mut self,
        expr: &Node,
        procedure: &Node,
        args: &[Node],
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        self.visit_arguments(args.len())?;
        let mut evaluated = Vec::with_capacity(args.len());
        for a in args {
            evaluated.push(if matches!(a.kind, NodeKind::Placeholder) {
                None
            } else {
                Some(self.eval(a, input, env)?)
            });
        }
        let proc = self.eval(procedure, input, env)?;
        if proc.is_undefined()
            && let Some(step_name) = first_step_name(procedure)
            && js_truthy(&env.lookup(step_name))
        {
            return Err(err_at("T1007", expr).with("token", step_name));
        }
        let Value::Function(f) = &proc else {
            let e = err_at("T1008", expr);
            return Err(match procedure_token(procedure) {
                Some(token) => e.with("token", token),
                None => e,
            });
        };
        Ok(match &**f {
            // By place, as a built-in's: bound to their names in a frame around the call's, as in
            // jsonata-js, a place and a name for each parameter took 1.3 GB for 2,000
            // applications of a function of 10,000, and a partial application of another chained
            // the frames, which each lookup of an outer variable passed (0.41 #11).
            Function::Lambda(lambda) => {
                evaluated.truncate(lambda.def.params.len());
                Value::function(Function::Partial {
                    target: f.clone(),
                    args: evaluated,
                })
            }
            Function::Native(_)
            | Function::Host(_)
            | Function::Transform { .. }
            | Function::Regex(_)
            | Function::RegexNext { .. } => {
                let params = match &**f {
                    // jsonata-js reads the parameters from the function's source text, and
                    // `''.split(',')` gives one: a function declared with none, such as `$zip`
                    // or a match's `next`, takes the first argument.
                    Function::Native(native) => native.params.len().max(1),
                    Function::RegexNext { .. } => 1,
                    // A host function receives every argument of a call, those past its arity
                    // too (a `+` parameter takes several), so a partial application keeps them
                    // all: `$f(?, 2)(1)` gave a host of arity 1 `[1]` (0.39 #42).
                    Function::Host(_) => f.arity().max(evaluated.len()),
                    _ => f.arity(),
                };
                evaluated.truncate(params);
                if takes_every_place(f) {
                    // A place for each parameter: a host's arity is whatever it declares.
                    self.check_array(params)?;
                    evaluated.resize_with(params, || Some(Value::Undefined));
                }
                Value::function(Function::Partial {
                    target: f.clone(),
                    args: evaluated,
                })
            }
            Function::Partial {
                target,
                args: bound,
            } => {
                self.visit_arguments(bound.len())?;
                let mut supplied = evaluated.into_iter();
                let mut given = 0;
                let mut full = Vec::with_capacity(bound.len());
                for (i, b) in bound.iter().enumerate() {
                    let argument = match b {
                        Some(v) => Some(Some(v.clone())),
                        None => supplied.next(),
                    };
                    if argument.is_some() {
                        given = i + 1;
                    }
                    full.push(argument.unwrap_or(Some(Value::Undefined)));
                }
                if let Function::Lambda(lambda) = &**target {
                    self.hide_namesakes(&lambda.def.params, bound, &mut full)?;
                } else if !takes_every_place(target) {
                    full.truncate(given);
                }
                Value::function(Function::Partial {
                    target: target.clone(),
                    args: full,
                })
            }
        })
    }

    /// Of the parameters of one name, gives the arguments that applications before bound, those
    /// of `bound`, what this one binds in `full`: in jsonata-js each binds its arguments in a
    /// frame inside the one before. `function($a, $a){$a}(?, 1)(2)` is a function that gives 2.
    fn hide_namesakes(
        &self,
        params: &[String],
        bound: &[Option<Value<'a>>],
        full: &mut Vec<Option<Value<'a>>>,
    ) -> Result<()> {
        let mut places = bound.iter().zip(&*full);
        if !places.any(|(before, now)| before.is_none() && now.is_some()) {
            return Ok(());
        }
        self.visit_arguments(params.len())?;
        // Where this application last binds each name, up to the parameter looked at.
        let mut binds: HashMap<&str, usize, foldhash::fast::RandomState> = HashMap::default();
        for (place, name) in params.iter().enumerate() {
            if matches!(bound.get(place), Some(None)) {
                if full[place].is_some() {
                    binds.insert(name, place);
                }
            } else if let Some(&from) = binds.get(&**name) {
                // Past those bound, a parameter was left out, which bound it to undefined.
                if full.len() <= place {
                    full.resize(place + 1, Some(Value::Undefined));
                }
                full[place] = full[from].clone();
            }
        }
        Ok(())
    }

    /// `lhs ~> rhs` (jsonata-js `evaluateApplyExpression`).
    fn apply_expression(
        &mut self,
        expr: &Node,
        lhs: &Node,
        rhs: &Node,
        input: &Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        let value = self.eval(lhs, input, env)?;
        if let NodeKind::Function { procedure, args } = &rhs.kind {
            if self.tracer.is_some() {
                return self.apply_call_traced(rhs, procedure, args, input, env, value);
            }
            return self.call(rhs, procedure, args, input, env, Some(value));
        }
        let func = self.eval(rhs, input, env)?;
        if !func.is_function() {
            return Err(err_at("T2006", expr).with_value("value", &func, &*self));
        }
        if value.is_function() {
            // Function composition: λ($f, $g) { λ($x){ $g($f($x)) } }
            // With no input, null in jsonata-js: a call in tail position of the function's body
            // that takes the context takes null.
            let chain = self.eval(chain(), &Value::Null, env)?;
            let at = composition(expr, lhs, rhs);
            self.apply(&chain, vec![value, func, at], &Value::Null, env)
        } else {
            // jsonata-js leaves an error of the function without a position and a name, or with
            // those of the call around it (compatibility.md, 0.41 #24).
            self.apply(&func, vec![value], &Value::Null, env)
                .map_err(|e| match e.position() {
                    None => e
                        .at(expr.span, expr.position)
                        .with_token_if_missing(function_name(rhs)),
                    Some(_) => e,
                })
        }
    }

    /// The call on the right of `~>`, which is made without evaluating its node, entered and
    /// left under a tracer as an evaluated node is: its annotation was lost (0.40 #30).
    #[cold]
    #[inline(never)]
    fn apply_call_traced(
        &mut self,
        rhs: &Node,
        procedure: &Node,
        args: &[Node],
        input: &Value<'a>,
        env: &Env<'a>,
        value: Value<'a>,
    ) -> Result<Value<'a>> {
        if let Some(t) = self.tracer_at(rhs) {
            t.enter(rhs, ValueRef(input));
        }
        let result = self.call(rhs, procedure, args, input, env, Some(value));
        self.trace_exit(rhs, &result);
        result
    }

    /// Applies a transform expression to a value (jsonata-js `evaluateTransformExpression`).
    fn transform(
        &mut self,
        def: &Arc<TransformDef>,
        obj: Value<'a>,
        env: &Env<'a>,
    ) -> Result<Value<'a>> {
        if obj.is_undefined() {
            return Ok(Value::Undefined);
        }
        // The `$clone` a transform copies with: a variable of the host's, or else its function
        // or the built-in. Never one the expression binds (jsonata-js#871), so no transform
        // changes the input.
        let (root, passed) = env.root();
        if passed > NEAR {
            self.visit(passed)?;
        }
        let host = root.vars.borrow().get(HOST_CLONE).cloned();
        let clone = host.unwrap_or_else(|| root.function("clone"));
        if !clone.is_function() {
            return Err(Error::new("T2013"));
        }
        let result = self.apply(&clone, vec![obj], &Value::Undefined, env)?;
        let matches = self.eval(&def.pattern, &result, env)?;
        if matches.is_undefined() {
            return Ok(result);
        }
        // The matches are read where they are, each a visit counted before they are checked or
        // updated: 200,000 were copied and indexed under 10 steps (0.40 #29).
        let matches = match &matches {
            Value::Array(a) => a.items().as_slice(),
            other => std::slice::from_ref(other),
        };
        self.visit(matches.len())?;
        // Only the copy can change: every match is checked before any is (jsonata-js#870).
        if !reads_copy_alone(&def.pattern) && outside_copy(&result, matches, &mut self.visits())? {
            return Err(Error::new("D1014"));
        }
        for m in matches {
            let update = self.eval(&def.update, m, env)?;
            if !update.is_undefined() {
                let Value::Object(update) = &update else {
                    return Err(err_at("T2011", &def.update).with_value("value", &update, &*self));
                };
                // Each field merged is a visit, counted before the fields are copied: 500 merges
                // of 20,000 fields took 10 million insertions under 50,000 steps (0.39 #42).
                self.visit(update.borrow().len())?;
                let mut keys = 0;
                let entries: Vec<(Rc<str>, Value<'a>)> = update
                    .borrow()
                    .iter()
                    .map(|(k, v)| {
                        keys += k.len();
                        (k.clone(), v.clone())
                    })
                    .collect();
                // Each key is looked up, as in `visit_key`, their bytes counted together: one by
                // one, they made a transform 3% slower.
                self.visit_bytes(2 * keys)?;
                if let Value::Object(target) = m {
                    match reaches(entries.iter().map(|(_, v)| v), target, &mut self.visits())? {
                        // jsonata-js would build a circular object here, which cannot be
                        // converted to JSON; jlens reports it instead.
                        Reach::Itself => {
                            return Err(Error::new("U1001")
                                .with(
                                    "message",
                                    "The transform would make an object contain itself",
                                )
                                .at(def.update.span, def.update.position));
                        }
                        // A closure may hold the target, by its input or a frame (0.32 #21).
                        Reach::Function => self.stored.push(Rc::downgrade(target)),
                        Reach::Nothing => {}
                    }
                    let mut target = target.borrow_mut();
                    for (k, v) in entries {
                        target.insert(k, v);
                    }
                }
            }
            if let Some(delete) = &def.delete {
                let deletions = self.eval(delete, m, env)?;
                if deletions.is_undefined() {
                    continue;
                }
                // The keys are read where they are, each a visit, counted before they are
                // checked.
                let list = match &deletions {
                    Value::Array(a) => a.items().as_slice(),
                    other => std::slice::from_ref(other),
                };
                self.visit(list.len())?;
                if !list.iter().all(|d| matches!(d, Value::String(_))) {
                    return Err(err_at("T2012", delete).with_value("value", &deletions, &*self));
                }
                if let Value::Object(target) = m {
                    let mut target = target.borrow_mut();
                    // Each field removed by its own shift took the fields times the keys, with
                    // no visit (0.38 #31): several keys are removed in one pass, each key and
                    // field a visit. One key's shift moves the fields after it, so each field
                    // is a visit too: forty removals from 50,000 fields took none (0.39 #42).
                    self.visit(target.len())?;
                    match list {
                        [Value::String(key)] => {
                            target.shift_remove(key.as_ref());
                        }
                        _ => {
                            let keys: std::collections::HashSet<&str, foldhash::fast::RandomState> =
                                list.iter().filter_map(Value::as_str).collect();
                            // Each key removed is hashed, and each field's, to be looked up.
                            let removed = keys.iter().map(|k| k.len());
                            let fields = target.iter().map(|(k, _)| k.len());
                            self.visit_bytes(2 * removed.chain(fields).sum::<usize>())?;
                            target.retain(|k, _| !keys.contains(k.as_ref()));
                        }
                    }
                }
            }
        }
        Ok(result)
    }
}

/// Whether a call of a partial application of `function` gives it an argument for each parameter
/// it declares, undefined for one left out, as in jsonata-js: a host function without a
/// signature, which sees how many it is given. For the others the list ends with the last
/// argument given, so that a signature tells a parameter left out from one given undefined.
fn takes_every_place(function: &Function<'_>) -> bool {
    matches!(function, Function::Host(host) if host.signature().is_none())
}

/// The functions [`Evaluator::aggregate`] computes from the items of an array.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Aggregate {
    Sum,
    Count,
    Max,
    Min,
    Average,
}

/// The name used as the `token` of errors raised by a call: `$name` → `name`.
/// The thunk a function gave for a call in tail position of its body, for the trampoline.
fn thunk_of<'a>(result: &Value<'a>) -> Option<Rc<Function<'a>>> {
    match result {
        Value::Function(f) if f.is_thunk() => Some(f.clone()),
        _ => None,
    }
}

/// `e`, an error of the operator `op` that `node` is: placed there and named by it, unless what it
/// holds did. Out of line, as [`Evaluator::binary`] has it in many places.
#[cold]
#[inline(never)]
fn error_of_operator(e: Error, node: &Node, op: BinaryOp) -> Error {
    e.at_if_missing(node.span, node.position)
        .with_token_if_missing(op.symbol())
}

/// `e`, an error of the call of `procedure` that `node` makes in the frame `env`: placed there and
/// named by it, unless the function called did. A call that a composition makes is the `~>`'s, a
/// node of `ast` or of a text of `$eval`'s, which has the names alone.
#[cold]
#[inline(never)]
fn error_of_call(e: Error, node: &Node, procedure: &Node, env: &Env<'_>, ast: &Ast) -> Error {
    if node.untraced && matches!(procedure.id, COMPOSED_FIRST | COMPOSED_SECOND) {
        let first = procedure.id == COMPOSED_FIRST;
        let name = |e: Error, name: &str| match e.position() {
            None => e.with_token_if_missing(name),
            Some(_) => e,
        };
        return match env.lookup(COMPOSED_AT) {
            Value::String(names) => {
                let (lhs, rhs) = names.split_once('\0').unwrap_or_default();
                name(e, if first { lhs } else { rhs })
            }
            Value::Number(id) => {
                let mut apply = None;
                ast.root.walk(&mut |node| {
                    if f64::from(node.id) == id {
                        apply = Some(node);
                    }
                });
                match apply.map(|node| (node, &node.kind)) {
                    Some((node, NodeKind::Apply { lhs, rhs })) => {
                        name(e, function_name(if first { lhs } else { rhs }))
                            .at_if_missing(node.span, node.position)
                    }
                    _ => e,
                }
            }
            _ => e,
        };
    }
    let e = e.at_if_missing(node.span, node.position);
    match procedure_token(procedure) {
        Some(token) => e.with_token_if_missing(token),
        None => e,
    }
}

/// What tells the composition `expr`, `lhs ~> rhs`, to [`error_of_call`]: its id, so that making one
/// costs little. The nodes of a text of `$eval`'s are gone by then, and of them it has the names.
fn composition<'a>(expr: &Node, lhs: &Node, rhs: &Node) -> Value<'a> {
    match expr.untraced {
        false => Value::Number(f64::from(expr.id)),
        true => Value::string([function_name(lhs), "\0", function_name(rhs)].concat()),
    }
}

/// The name of the function that `node`, a side of a `~>`, gives, as the `token` of an error of
/// its call: `~>` for one that has none, such as a transform.
fn function_name(mut node: &Node) -> &str {
    loop {
        node = match &node.kind {
            NodeKind::Variable { name, .. } | NodeKind::Name { name } if !name.is_empty() => {
                return name;
            }
            NodeKind::Path { steps: nodes, .. } | NodeKind::Block { exprs: nodes, .. }
                if !nodes.is_empty() =>
            {
                &nodes[nodes.len() - 1]
            }
            NodeKind::Partial { procedure, .. } => procedure,
            _ => return "~>",
        }
    }
}

/// The `token` jsonata-js gives an error of a call of `procedure`, which it keeps for some kinds
/// of expression: the main token of the function's, or of its first step.
#[cold]
fn procedure_token(procedure: &Node) -> Option<serde_json::Value> {
    let node = match &procedure.kind {
        NodeKind::Path { steps, .. } => &steps[0],
        _ => procedure,
    };
    Some(match &node.kind {
        NodeKind::Name { name } | NodeKind::Variable { name, .. } => name.as_str().into(),
        NodeKind::String { value } => value.as_str().into(),
        NodeKind::Number { value } => (*value).into(),
        NodeKind::Bool { value } => (*value).into(),
        NodeKind::Null => serde_json::Value::Null,
        NodeKind::Function { .. } | NodeKind::Partial { .. } => "(".into(),
        NodeKind::Array { .. } => "[".into(),
        NodeKind::Object { .. } => "{".into(),
        NodeKind::Wildcard => "*".into(),
        NodeKind::Descendant => "**".into(),
        _ => return None,
    })
}

/// A path step without filters, grouping or bindings, whose value is its result as is.
fn is_plain_step(step: &Node) -> bool {
    // Most steps hold no attributes.
    if !step.has_attrs() {
        return true;
    }
    let a = step.attrs();
    a.stages.is_empty()
        && a.predicate.is_empty()
        && a.group.is_none()
        && !a.tuple
        && !a.cons_array
        && a.focus.is_none()
        && a.index.is_none()
        && a.ancestor_label.is_none()
}

/// The value of a variable; `$` alone is the context value.
fn variable<'a>(name: &str, param: Param, input: &Value<'a>, env: &Env<'a>) -> Value<'a> {
    if name.is_empty() {
        match input {
            Value::Array(a) if a.has(OUTER_WRAPPER) => {
                a.items().first().cloned().unwrap_or_default()
            }
            other => other.clone(),
        }
    } else {
        env.lookup_param(name, param, |_| {})
    }
}

/// The value of a path of field names on a single input, or on a variable when the path starts
/// with one; `None` when the input, the variable or a field holds an array (which the general
/// path iterates, flattens or keeps). An undefined field ends the path, as it does in the
/// general path. With the value, the steps the general path would evaluate (ADR 0018).
fn plain_fields<'a>(steps: &[Node], input: &Value<'a>, env: &Env<'a>) -> Option<(Value<'a>, u64)> {
    let (mut value, names, mut taken) = match &steps[0].kind {
        NodeKind::Variable { name, param } => (variable(name, *param, input, env), &steps[1..], 1),
        _ => (input.clone(), steps, 0),
    };
    if value.is_array() {
        return None;
    }
    let last = names.len().checked_sub(1);
    for (ii, step) in names.iter().enumerate() {
        // The general path evaluates the first step even against nothing, and each further
        // step only against what the one before gave.
        if value.is_undefined() && taken > 0 {
            break;
        }
        taken += 1;
        let NodeKind::Name { name } = &step.kind else {
            return None;
        };
        value = functions::field(&value, name);
        if value.is_array() && (Some(ii) != last || is_sequence(&value)) {
            return None;
        }
    }
    Some((value, taken))
}

/// What a predicate gives of the items it kept, `results`: a sequence with `flags`, or the one
/// array it selected by its position when `unwrap` says that another predicate reads it.
fn selected<'a>(mut results: Vec<Value<'a>>, flags: u8, unwrap: bool) -> Value<'a> {
    if unwrap && results.len() == 1 && results[0].is_array() {
        return results.pop().unwrap_or_default();
    }
    Value::array(results, flags)
}

fn is_sequence(value: &Value) -> bool {
    value.as_array().is_some_and(|a| a.is_sequence())
}

/// The value of a string literal whose evaluation is the value alone.
fn string_literal(node: &Node) -> Option<&str> {
    match &node.kind {
        NodeKind::String { value } if is_plain_step(node) => Some(value),
        _ => None,
    }
}

fn first_step_name(procedure: &Node) -> Option<&str> {
    match &procedure.kind {
        NodeKind::Path { steps, .. } => match &steps[0].kind {
            NodeKind::Name { name } => Some(name),
            _ => None,
        },
        _ => None,
    }
}

fn numeric<'a>(
    lhs: &Value<'a>,
    rhs: &Value<'a>,
    op: BinaryOp,
    poll: &dyn value::Poll,
) -> Result<Value<'a>> {
    if !lhs.is_undefined() && !lhs.is_numeric()? {
        return Err(Error::new("T2001").with_value("value", lhs, poll));
    }
    if !rhs.is_undefined() && !rhs.is_numeric()? {
        return Err(Error::new("T2002").with_value("value", rhs, poll));
    }
    let (Some(l), Some(r)) = (lhs.as_number(), rhs.as_number()) else {
        return Ok(Value::Undefined);
    };
    let n = match op {
        BinaryOp::Add => l + r,
        BinaryOp::Sub => l - r,
        BinaryOp::Mul => l * r,
        BinaryOp::Div => l / r,
        _ => l % r,
    };
    // jsonata-js returns the infinity of an overflow (`1e308 * 10`, `1 / 0`) and raises D1001
    // only where it becomes an operand; JSON has no infinity, so jlens fails here.
    value::finite(n)
}

fn comparison<'a>(
    lhs: &Value<'a>,
    rhs: &Value<'a>,
    op: BinaryOp,
    poll: &dyn value::Poll,
) -> Result<Value<'a>> {
    let comparable =
        |v: &Value<'a>| matches!(v, Value::Undefined | Value::String(_) | Value::Number(_));
    if !comparable(lhs) || !comparable(rhs) {
        let bad = if matches!(lhs, Value::String(_) | Value::Number(_)) {
            rhs
        } else {
            lhs
        };
        return Err(Error::new("T2010").with_value("value", bad, poll));
    }
    if lhs.is_undefined() || rhs.is_undefined() {
        return Ok(Value::Undefined);
    }
    let result = match (lhs, rhs) {
        (Value::Number(l), Value::Number(r)) => match op {
            BinaryOp::Lt => l < r,
            BinaryOp::Le => l <= r,
            BinaryOp::Gt => l > r,
            _ => l >= r,
        },
        (Value::String(l), Value::String(r)) => {
            let ord = value::order_strings(l, r, &mut { poll })?;
            match op {
                BinaryOp::Lt => ord.is_lt(),
                BinaryOp::Le => ord.is_le(),
                BinaryOp::Gt => ord.is_gt(),
                _ => ord.is_ge(),
            }
        }
        _ => {
            return Err(Error::new("T2009")
                .with_value("value", lhs, poll)
                .with_value("value2", rhs, poll));
        }
    };
    Ok(Value::Bool(result))
}

/// The first and last items of `lhs..rhs`, which holds at most `max` items; `None` when it is
/// undefined.
///
/// A range that passes the checks of jsonata-js still fails as one whose ends are not integers
/// unless it can be counted, from −2^53 to 2^53 − 1: beyond them a number and the next one are
/// not both exact, and jsonata-js skips numbers or never ends.
fn range_bounds<'a>(
    lhs: &Value<'a>,
    rhs: &Value<'a>,
    max: usize,
    poll: &dyn value::Poll,
) -> Result<Option<(i64, i64)>> {
    const EXACT: f64 = 9_007_199_254_740_992.0;
    let integer = |v: &Value<'a>| {
        v.is_undefined() || matches!(v, Value::Number(n) if n.fract() == 0.0 && n.is_finite())
    };
    let bad_end = |code, end| Err(Error::new(code).with_value("value", end, poll));
    if !integer(lhs) {
        return bad_end("T2003", lhs);
    }
    if !integer(rhs) {
        return bad_end("T2004", rhs);
    }
    let (Some(l), Some(r)) = (lhs.as_number(), rhs.as_number()) else {
        return Ok(None);
    };
    if l > r {
        return Ok(None);
    }
    let size = r - l + 1.0;
    if size > 1e7 {
        return Err(Error::new("D2014").with("value", value::json_number(size)));
    }
    if size > max as f64 {
        return Err(array_too_long(max));
    }
    if !(-EXACT..EXACT).contains(&l) {
        return bad_end("T2003", lhs);
    }
    if r >= EXACT {
        return bad_end("T2004", rhs);
    }
    Ok(Some((l as i64, r as i64)))
}

/// The error of an array that would exceed the size limit of `limit` items.
pub(crate) fn array_too_long(limit: usize) -> Error {
    Error::new("U1001").with(
        "message",
        format!("An array would exceed the size limit of {limit} items"),
    )
}

/// `*`, whose result holds at most `max` items.
fn wildcard<'a>(input: &Value<'a>, max: usize, visits: &mut Visits<'_>) -> Result<Value<'a>> {
    let input = match input {
        Value::Array(a) if a.has(OUTER_WRAPPER) && !a.items().is_empty() => &a.items()[0],
        other => other,
    };
    // jsonata-js appends array values with `$append`, which turns the result into a plain
    // array; the flags are reproduced here.
    let mut items = Vec::new();
    let mut plain = false;
    // Each value is a visit, read where it is: a copy of them all came first, and a value that
    // is not an array counted nothing (0.39 #14).
    let mut each = |value: &Value<'a>| -> Result<()> {
        visits.visit()?;
        match value {
            Value::Array(_) => {
                plain = true;
                flatten(value, &mut items, max, visits)
            }
            other => push_within(&mut items, other.clone(), max),
        }
    };
    // In JavaScript an array is an object whose keys are its indices, so `*` also yields the
    // items of an array.
    match input {
        Value::Object(o) => o.borrow().values().try_for_each(&mut each)?,
        Value::Array(a) => a.items().iter().try_for_each(&mut each)?,
        _ => {}
    }
    Ok(Value::array(items, if plain { 0 } else { SEQUENCE }))
}

/// Appends the items of nested arrays to `out`, failing beyond `max` items: an array nested in
/// itself flattens to far more items than it holds, and one of empty arrays to none, each a
/// visit.
fn flatten<'a>(
    v: &Value<'a>,
    out: &mut Vec<Value<'a>>,
    max: usize,
    visits: &mut Visits<'_>,
) -> Result<()> {
    match v {
        Value::Array(a) => value::for_each_leaf(a.items(), visits, |item, _| {
            push_within(out, item.clone(), max)
        }),
        other => push_within(out, other.clone(), max),
    }
}

fn push_within<'a>(out: &mut Vec<Value<'a>>, v: Value<'a>, max: usize) -> Result<()> {
    if out.len() >= max {
        return Err(array_too_long(max));
    }
    out.push(v);
    Ok(())
}

/// `**`, whose result holds at most `max` items, each value below `input` a visit.
fn descendants<'a>(input: &Value<'a>, max: usize, visits: &mut Visits<'_>) -> Result<Value<'a>> {
    if input.is_undefined() {
        return Ok(Value::Undefined);
    }
    let mut out = Vec::new();
    recurse_descendants(input, &mut out, max, 0, visits)?;
    Ok(if out.len() == 1 {
        out.pop().unwrap_or_default()
    } else {
        Value::sequence(out)
    })
}

/// The descendants of a value nested in `depth` arrays and objects, failing beyond the nesting
/// limit.
fn recurse_descendants<'a>(
    input: &Value<'a>,
    out: &mut Vec<Value<'a>>,
    max: usize,
    depth: usize,
    visits: &mut Visits<'_>,
) -> Result<()> {
    if matches!(input, Value::Array(_) | Value::Object(_)) {
        visits.enter(depth)?;
    }
    let nested = |v: &Value<'a>, out: &mut Vec<Value<'a>>, visits: &mut Visits<'_>| {
        visits.visit()?;
        value::nest(depth + 1, || {
            recurse_descendants(v, out, max, depth + 1, visits)
        })
    };
    match input {
        Value::Array(a) => a.items().iter().try_for_each(|i| nested(i, out, visits)),
        Value::Object(o) => {
            push_within(out, input.clone(), max)?;
            o.borrow().values().try_for_each(|v| nested(v, out, visits))
        }
        // A function is no descendant (jsonata-js#873); `*` still gives those an object holds.
        Value::Function(_) => Ok(()),
        other => push_within(out, other.clone(), max),
    }
}

/// Merges a sequence of tuples into one, appending the values of each field into at most `max`
/// items.
fn reduce_tuple_stream<'a>(
    stream: &Value<'a>,
    max: usize,
    visits: &mut Visits<'_>,
) -> Result<Map<'a>> {
    let Value::Array(a) = stream else {
        return Ok(tuple_map(stream));
    };
    let mut fields: IndexMap<Rc<str>, Vec<Value<'a>>> = IndexMap::new();
    for tuple in a.items() {
        // Read in place: a copy of the tuple's fields would be dropped once read (0.32 #20).
        // Each tuple and each of its fields is a visit (0.39 #14).
        visits.visit()?;
        let Value::Object(o) = tuple else { continue };
        visits.add(o.borrow().len())?;
        for (k, v) in o.borrow().iter() {
            match fields.get_mut(k) {
                Some(values) => values.push(v.clone()),
                None => {
                    fields.insert(k.clone(), vec![v.clone()]);
                }
            }
        }
    }
    fields
        .into_iter()
        .map(|(k, v)| Ok((k, join_group(v, max, visits)?)))
        .collect()
}

/// Joins values as successive `$append` calls would, without copying the sequence
/// at each step: undefined values are skipped, a single value is kept as it is, and arrays are
/// flattened one level, into at most `max` items, each a visit. An array's items are read
/// before they are counted, and the count stops at `max`, which a sum could wrap past on a
/// 32-bit target (0.38 #31).
fn join_group<'a>(
    values: Vec<Value<'a>>,
    max: usize,
    visits: &mut Visits<'_>,
) -> Result<Value<'a>> {
    let mut values: Vec<Value<'a>> = values.into_iter().filter(|v| !v.is_undefined()).collect();
    Ok(match values.len() {
        0 => Value::Undefined,
        1 => values.pop().unwrap_or_default(),
        _ => {
            let mut len = 0usize;
            for v in &values {
                let n = v.as_array().map_or(1, |a| a.items().len());
                len = len
                    .checked_add(n)
                    .filter(|&len| len <= max)
                    .ok_or_else(|| array_too_long(max))?;
                visits.add(n)?;
            }
            let mut items = Vec::with_capacity(len);
            for v in values {
                match v {
                    Value::Array(arr) => items.extend(arr.items().iter().cloned()),
                    other => items.push(other),
                }
            }
            Value::array(items, 0)
        }
    })
}

/// What a transform's update stores into `object`, seen through its arrays and objects.
enum Reach {
    /// It is `object` or holds it: storing it would make the object contain itself.
    Itself,
    /// It holds a function, which may reach `object` through its frames or its input.
    Function,
    /// Neither: storing it closes no cycle.
    Nothing,
}

/// Whether a transform's location is a path of names, `$`, `*` or `**` alone, with no binding
/// or grouping, whose steps may filter (`items`, `a.b[c > 1]`): such a path gives only values of
/// the copy it reads, which holds no function, as the built-in `$clone` and the host's give none,
/// so [`outside_copy`] would walk the copy to find each match for nothing. A filter only selects.
fn reads_copy_alone(pattern: &Node) -> bool {
    let filters = |stages: &[Stage]| stages.iter().all(|s| matches!(s, Stage::Filter { .. }));
    let plain = |node: &Node| {
        let a = node.attrs();
        filters(&a.stages)
            && filters(&a.predicate)
            && a.group.is_none()
            && !a.tuple
            && !a.cons_array
            && a.focus.is_none()
            && a.index.is_none()
            && a.ancestor_label.is_none()
    };
    let simple = |step: &Node| {
        plain(step)
            && match &step.kind {
                NodeKind::Name { .. } | NodeKind::Wildcard | NodeKind::Descendant => true,
                NodeKind::Variable { name, .. } => name.is_empty(),
                _ => false,
            }
    };
    match &pattern.kind {
        NodeKind::Path { steps, .. } => plain(pattern) && steps.iter().all(simple),
        _ => simple(pattern),
    }
}

/// Whether one of a transform's `matches` is a function, or an array or object that is neither
/// `copy` nor reached from it through arrays and objects (jsonata-js's `objectsWithin`). The walk
/// stops once every match is found; matching the copy itself needs none. Each array or object
/// walked, and each of its items or fields, is a visit (0.38 #31).
fn outside_copy<'a>(
    copy: &Value<'a>,
    matches: &[Value<'a>],
    visits: &mut Visits<'_>,
) -> Result<bool> {
    fn address(value: &Value<'_>) -> Option<*const ()> {
        match value {
            Value::Array(a) => Some(Rc::as_ptr(a) as *const ()),
            Value::Object(o) => Some(Rc::as_ptr(o) as *const ()),
            _ => None,
        }
    }
    type Set = std::collections::HashSet<*const (), foldhash::fast::RandomState>;
    let mut pending = Set::default();
    for m in matches {
        if m.is_function() {
            return Ok(true);
        }
        pending.extend(address(m));
    }
    let mut seen = Set::default();
    let mut stack = vec![copy.clone()];
    while !pending.is_empty()
        && let Some(v) = stack.pop()
    {
        let Some(at) = address(&v) else { continue };
        pending.remove(&at);
        if !seen.insert(at) {
            continue;
        }
        // The copy was made whole: it holds no level of the input, read or not.
        match &v {
            Value::Object(o) => {
                let o = o.borrow();
                visits.add(1 + o.len())?;
                stack.extend(o.values().cloned());
            }
            Value::Array(a) => {
                visits.add(1 + a.items().len())?;
                stack.extend(a.items().iter().cloned());
            }
            _ => {}
        }
    }
    Ok(!pending.is_empty())
}

/// Whether `object` can be reached from `values` (or is one of them) through arrays and
/// objects, or else whether a function can be. Shared substructures are visited once, so this is
/// linear in the size of `values`, each array or object and each of its items or fields a visit:
/// a list of 200,000 stored in each of twenty matches was walked with none (0.38 #31).
///
/// A value of the input holds only others, neither `object`, which is part of a copy, nor a
/// function. None is walked, whether something read it before or not: an audit reads those it
/// records, and counted a step more for each 1,024 of their items (0.40 #14).
fn reaches<'v, 'a: 'v>(
    values: impl Iterator<Item = &'v Value<'a>>,
    object: &Rc<Object<'a>>,
    visits: &mut Visits<'_>,
) -> Result<Reach> {
    let mut seen: std::collections::HashSet<*const ()> = std::collections::HashSet::new();
    let mut stack: Vec<Value<'a>> = values.cloned().collect();
    let mut function = false;
    while let Some(v) = stack.pop() {
        match &v {
            Value::Object(o) if Rc::ptr_eq(o, object) => return Ok(Reach::Itself),
            Value::Function(_) => function = true,
            Value::Object(o) if o.is_input() => {}
            Value::Array(a) if a.is_input() => {}
            Value::Object(o) if seen.insert(Rc::as_ptr(o) as *const ()) => {
                let o = o.borrow();
                visits.add(1 + o.len())?;
                stack.extend(o.values().cloned());
            }
            Value::Array(a) if seen.insert(Rc::as_ptr(a) as *const ()) => {
                visits.add(1 + a.items().len())?;
                stack.extend(a.items().iter().cloned());
            }
            _ => {}
        }
    }
    Ok(match function {
        true => Reach::Function,
        false => Reach::Nothing,
    })
}
