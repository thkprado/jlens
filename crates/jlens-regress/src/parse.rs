//! Parser from regex patterns to IR

use crate::{
    api, charclasses,
    codepointset::{CODE_POINT_MAX, CodePoint, CodePointSet, Interval, interval_contains},
    insn::MAX_CHAR_SET_LENGTH,
    interrupt::Steps,
    ir,
    types::{
        BracketContents, CaptureGroupID, CaptureGroupName, CharacterClassType, MAX_CAPTURE_GROUPS,
        MAX_LOOPS, MAX_NESTING_DEPTH,
    },
    unicode::{
        self, PropertyEscapeKind, unicode_property_from_str, unicode_property_name_from_str,
    },
    unicodetables::{id_continue_ranges, id_start_ranges},
    util::to_char_sat,
};
use core::{fmt, iter::Peekable, mem};
#[cfg(feature = "std")]
use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
};
#[cfg(all(not(feature = "std"), feature = "alloc"))]
use {
    alloc::{
        boxed::Box,
        collections::BTreeMap,
        rc::Rc,
        string::{String, ToString},
        vec::Vec,
    },
    hashbrown::HashMap,
};

/// Represents an error encountered during regex compilation.
///
/// The text contains a human-readable error message.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Error {
    pub text: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}

enum ClassAtom {
    CodePoint(CodePoint),
    CharacterClass {
        class_type: CharacterClassType,
        positive: bool,
    },
    Range {
        iv: CodePointSet,
        negate: bool,
    },
}

/// Represents the result of a class set.
#[derive(Debug, Clone)]
struct ClassSet {
    codepoints: CodePointSet,
    alternatives: ClassSetAlternativeStrings,
    /// Whether this ClassSet "may match strings."
    /// This is required to emit errors when certain string-bearing ClassSets are negated.
    /// This implements the "MayContainStrings" semantics from ECMA-262 - whether
    /// the class always matches one character (false), or may match strings (true).
    /// Note (per the spec) this does NOT interrogate the resulting class, but rather the
    /// flag is flipped to true whenever a string-bearing operand is found in a position
    /// that can contribute strings (e.g. union). Refer to the ECMA-262 spec for the gory details.
    /// Note this can be true EVEN IF the ClassSet only ever matches one character;
    /// the set `[\q{a|ab}--\q{ab}]` leaves only "a" but `may_contain_strings` is still
    /// true because of the contribution of the string-bearing item.
    /// In short, this is used exclusively to report syntax errors per the spec. It does not affect
    /// what the class matches.
    may_contain_strings: bool,
}

impl ClassSet {
    fn new() -> Self {
        ClassSet {
            codepoints: CodePointSet::new(),
            alternatives: ClassSetAlternativeStrings::new(),
            may_contain_strings: false,
        }
    }

    /// Prepare this set to be inverted.
    /// A negated class must not contain strings. The remaining alternatives
    /// are single code points, so move them to the code point set, and clear
    /// the alternatives set.
    fn prepare_negation(&mut self) -> Result<(), Error> {
        if self.may_contain_strings {
            return error("Negated character class may contain strings");
        }
        for alternative in mem::take(&mut self.alternatives.0) {
            // Should not contain an alternative with multiple code points, i.e. a string.
            debug_assert_eq!(alternative.len(), 1, "Should only have single code points");
            self.codepoints.add_one(alternative[0]);
        }
        Ok(())
    }

    /// jlens-regress: `icase` is for the strings: the code points are closed over case already.
    fn node(
        mut self,
        icase: bool,
        negate_set: bool,
        brackets: &mut Brackets,
    ) -> Result<ir::Node, Error> {
        let codepoints_empty = self.codepoints.is_empty();
        let bracket = brackets.node(BracketContents {
            invert: negate_set,
            cps: self.codepoints,
        })?;
        Ok(if self.alternatives.0.is_empty() {
            bracket
        } else if codepoints_empty {
            self.alternatives.into_node(icase)
        } else {
            // The empty string is the shortest alternative, so it must come
            // after the single code points.
            let has_empty = self.alternatives.0.iter().any(|s| s.is_empty());
            self.alternatives.0.retain(|s| !s.is_empty());
            let mut nodes = Vec::new();
            if !self.alternatives.0.is_empty() {
                nodes.push(self.alternatives.into_node(icase));
            }
            nodes.push(bracket);
            if has_empty {
                nodes.push(ir::Node::Empty);
            }
            // jlens-regress: at most three terms, left out of the depth of alternations.
            make_alt_chain(nodes)
        })
    }
}

/// jlens-regress: a bracket of this many intervals or more is shared. A smaller one takes little
/// more than its node.
const MIN_SHARED_INTERVALS: usize = 16;

/// jlens-regress: the most intervals the shared brackets of a pattern may hold, 64 MiB. Each
/// `\p{C}` makes 741 of 5 bytes, so that 25,000 different classes with one, in 300 KB, held
/// 480 MB as they compiled and 143 after. V8 refuses 14,000 of them.
const MAX_SHARED_INTERVALS: usize = 1 << 23;

/// jlens-regress: the brackets of a pattern with many intervals, each held once however often the
/// pattern writes it: 50,000 `\p{C}` held 398 MB until the emitter stored one.
#[derive(Default)]
struct Brackets {
    /// The values say nothing: a map of the emitter's type runs its code, where a set took 0.9 KB
    /// more of the gzipped WebAssembly.
    shared: BTreeMap<Rc<BracketContents>, u32>,
    intervals: usize,
}

impl Brackets {
    fn node(&mut self, mut contents: BracketContents) -> Result<ir::Node, Error> {
        if contents.cps.intervals().len() < MIN_SHARED_INTERVALS {
            // What it merged may have taken the room of many more: each `[\p{C}\P{C}]` kept 12 KB.
            contents.cps.shrink_to_fit();
            return Ok(ir::Node::Bracket(Rc::new(contents)));
        }
        // As the optimizer does, which would make a copy for each node.
        if contents.cps.intervals().len() > contents.cps.inverted_interval_count() {
            contents = contents.inverted();
        }
        if let Some((shared, _)) = self.shared.get_key_value(&contents) {
            return Ok(ir::Node::Bracket(shared.clone()));
        }
        self.intervals += contents.cps.intervals().len();
        if self.intervals > MAX_SHARED_INTERVALS {
            return error("Character class limit exceeded");
        }
        contents.cps.shrink_to_fit();
        let shared = Rc::new(contents);
        self.shared.insert(shared.clone(), 0);
        Ok(ir::Node::Bracket(shared))
    }
}

/// jlens-regress: what a class takes of its characters' cases.
#[derive(Clone, Copy)]
enum Closing {
    /// The variants of `unicode::add_case_variants` without the `u` flag.
    Uppercase,
    /// The same with it.
    Folding,
    /// The case foldings of `unicode::fold_set`, for a class set of the `v` flag.
    Fold,
    /// The complement of these, `unicode::folded_complement`, for `\S` in such a class set.
    Complement,
}

/// jlens-regress: the most intervals the sets of `Closings` hold, 1 MiB. It starts again past them.
const MAX_CLOSED_INTERVALS: usize = 1 << 17;

/// jlens-regress: the sets of a pattern closed over case so far, so that one it writes again is
/// looked up: 50,000 `\p{C}` with `iu` took 8 s, each closed anew.
#[derive(Default)]
struct Closings {
    /// Where the set each one closes to is in `sets`; of the type of `Brackets`' map.
    seen: [BTreeMap<Rc<BracketContents>, u32>; 4],
    sets: Vec<CodePointSet>,
    intervals: usize,
}

impl Closings {
    fn close(&mut self, closing: Closing, cps: CodePointSet, steps: &Steps<'_>) -> CodePointSet {
        let mut contents = BracketContents { invert: false, cps };
        if let Some(&index) = self.seen[closing as usize].get(&contents) {
            let closed = &self.sets[index as usize];
            steps.count_intervals(contents.cps.intervals().len() + closed.intervals().len());
            return closed.clone();
        }
        let cps = contents.cps.clone();
        let closed = match closing {
            Closing::Uppercase => unicode::add_case_variants(cps, false, steps),
            Closing::Folding => unicode::add_case_variants(cps, true, steps),
            Closing::Fold => unicode::fold_set(cps, steps),
            Closing::Complement => unicode::folded_complement(unicode::fold_set(cps, steps), steps),
        };
        // An entry of the map takes the room of a few intervals too.
        self.intervals += contents.cps.intervals().len() + closed.intervals().len() + 16;
        if self.intervals > MAX_CLOSED_INTERVALS {
            *self = Closings::default();
        } else {
            contents.cps.shrink_to_fit();
            self.seen[closing as usize].insert(Rc::new(contents), self.sets.len() as u32);
            self.sets.push(closed.clone());
        }
        closed
    }
}

/// jlens-regress: the operation of a class set expression.
#[derive(Clone, Copy)]
enum ClassSetOperator {
    Union,
    Intersection,
    Subtraction,
}

/// jlens-regress: below this many, the code points an operation gathers wait for more.
const MIN_PENDING_INTERVALS: usize = 1024;

/// jlens-regress: a class set expression as its operands are read. The set and each operand
/// were merged at once, so that each `\d` of `[[10,000 characters]\d×20,000]` merged the 10,000
/// characters again (503 ms), and each `--[b]` of `[[\p{RGI_Emoji}×25]--[b]×2000]` scanned 90,000
/// strings again (174 ms). Now:
///
/// - the operands' code points are gathered, as code points to add (union) or to remove
///   (subtraction, and each operand's complement for intersection), and merged with the set's
///   only when they outnumber its intervals, and at `]`;
/// - the strings to remove are gathered too and removed at `]`; an intersection keeps the set's
///   strings that are among the operand's, which leaves no more than the operand has;
/// - a string of one code point is kept with the code points (it matches what the code point
///   does), so that code points and strings never meet in an operation, and the strings are
///   deduplicated at `]`.
///
/// The intervals merged and the strings compared count toward the interrupt.
struct ClassSetBuilder<'p, 'i> {
    steps: &'p Steps<'i>,
    set: ClassSet,
    op: ClassSetOperator,
    pending: Vec<Interval>,
    removed: Vec<Box<[CodePoint]>>,
}

impl<'p, 'i> ClassSetBuilder<'p, 'i> {
    fn new(op: ClassSetOperator, steps: &'p Steps<'i>) -> Self {
        ClassSetBuilder {
            steps,
            set: ClassSet::new(),
            op,
            pending: Vec::new(),
            removed: Vec::new(),
        }
    }

    /// Start with the first operand.
    fn first(op: ClassSetOperator, operand: ClassSetOperand, steps: &'p Steps<'i>) -> Self {
        let mut builder = ClassSetBuilder::new(op, steps);
        builder.set.may_contain_strings = operand.may_contain_strings();
        let (codepoints, strings) = operand.into_parts();
        builder.set.codepoints = codepoints;
        builder.set.alternatives.0 = strings;
        builder
    }

    /// Add the given code points (a union's characters and ranges).
    fn add_intervals(&mut self, intervals: &[Interval]) {
        debug_assert!(matches!(self.op, ClassSetOperator::Union));
        self.pending.extend_from_slice(intervals);
        self.flush_if_many();
    }

    fn apply(&mut self, operand: ClassSetOperand) {
        let may_contain_strings = operand.may_contain_strings();
        let (codepoints, strings) = operand.into_parts();
        match self.op {
            ClassSetOperator::Union => {
                self.set.may_contain_strings |= may_contain_strings;
                self.pending.extend_from_slice(codepoints.intervals());
                self.set.alternatives.0.extend(strings);
            }
            ClassSetOperator::Intersection => {
                self.set.may_contain_strings &= may_contain_strings;
                self.steps
                    .count_strings(self.set.alternatives.len() + strings.len());
                self.pending
                    .extend_from_slice(codepoints.inverted().intervals());
                self.set.alternatives.intersect(&strings);
            }
            ClassSetOperator::Subtraction => {
                self.pending.extend_from_slice(codepoints.intervals());
                self.removed.extend(strings);
            }
        }
        self.flush_if_many();
    }

    fn flush_if_many(&mut self) {
        if self.pending.len()
            > self
                .set
                .codepoints
                .intervals()
                .len()
                .max(MIN_PENDING_INTERVALS)
        {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let set = self.set.codepoints.intervals().len();
        self.steps.count_intervals(set + self.pending.len());
        let pending = CodePointSet::from_intervals(mem::take(&mut self.pending));
        match self.op {
            ClassSetOperator::Union => self.set.codepoints.add_set(pending),
            ClassSetOperator::Intersection | ClassSetOperator::Subtraction => {
                self.set.codepoints.remove(pending.intervals())
            }
        }
    }

    /// The set, at `]`.
    fn finish(mut self) -> ClassSet {
        self.flush();
        self.steps
            .count_strings(self.set.alternatives.len() + self.removed.len());
        if !self.removed.is_empty() {
            self.set.alternatives.remove(&self.removed);
        }
        let strings = &mut self.set.alternatives.0;
        strings.sort_unstable();
        strings.dedup();
        self.set
    }
}

/// Represents all different types of class set operands.
#[derive(Debug, Clone)]
enum ClassSetOperand {
    ClassSetCharacter(CodePoint),
    CharacterClassEscape(CodePointSet),
    Class(ClassSet),
    /// The flag is the MayContainStrings static semantics of the operand.
    ClassStringDisjunction(ClassSetAlternativeStrings, bool),
}

impl ClassSetOperand {
    fn may_contain_strings(&self) -> bool {
        match self {
            ClassSetOperand::ClassSetCharacter(_) | ClassSetOperand::CharacterClassEscape(_) => {
                false
            }
            ClassSetOperand::Class(class) => class.may_contain_strings,
            ClassSetOperand::ClassStringDisjunction(_, may_contain_strings) => *may_contain_strings,
        }
    }

    /// jlens-regress: the operand's code points, with its strings of one code point, and its
    /// other strings.
    fn into_parts(self) -> (CodePointSet, Vec<Box<[CodePoint]>>) {
        match self {
            ClassSetOperand::ClassSetCharacter(c) => (
                CodePointSet::from_sorted_disjoint_intervals(Vec::from([Interval {
                    first: c,
                    last: c,
                }])),
                Vec::new(),
            ),
            ClassSetOperand::CharacterClassEscape(cps) => (cps, Vec::new()),
            // A class's strings of one code point are among its code points already.
            ClassSetOperand::Class(class) => (class.codepoints, class.alternatives.0),
            ClassSetOperand::ClassStringDisjunction(strings, _) => {
                let mut singles = Vec::new();
                let mut others = Vec::new();
                for string in strings {
                    match *string {
                        [c] => singles.push(Interval { first: c, last: c }),
                        _ => others.push(string),
                    }
                }
                (CodePointSet::from_intervals(singles), others)
            }
        }
    }
}

/// A list of strings matching some property, for use in 'v' regular expressions.
#[derive(Debug, Clone)]
struct ClassSetAlternativeStrings(Vec<Box<[CodePoint]>>);

impl ClassSetAlternativeStrings {
    fn new() -> Self {
        ClassSetAlternativeStrings(Vec::new())
    }

    // jlens-regress: `other` sorted, so that each string is looked up in logarithmic time; it
    // was compared with each of `other`'s.
    fn sorted(other: &[Box<[CodePoint]>]) -> Vec<&[CodePoint]> {
        let mut sorted: Vec<&[CodePoint]> = other.iter().map(|string| &**string).collect();
        sorted.sort_unstable();
        sorted
    }

    fn intersect(&mut self, other: &[Box<[CodePoint]>]) {
        let other = Self::sorted(other);
        self.0
            .retain(|string| other.binary_search(&&**string).is_ok());
    }

    fn remove(&mut self, other: &[Box<[CodePoint]>]) {
        let other = Self::sorted(other);
        self.0
            .retain(|string| other.binary_search(&&**string).is_err());
    }

    fn into_node(self, icase: bool) -> ir::Node {
        // ClassSetAlternativeStrings are matched longest first.
        // "iterating in descending order of length" per ES2027
        let mut alternatives = self.0;
        // jlens-regress: a string given twice is tried once. Strings of one length match no text
        // in common, so that their order among themselves does not change what matches.
        alternatives.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        alternatives.dedup();
        ir::Node::StringSet {
            alternatives,
            icase,
        }
    }
}

impl core::ops::Deref for ClassSetAlternativeStrings {
    type Target = [Box<[CodePoint]>];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl IntoIterator for ClassSetAlternativeStrings {
    type Item = Box<[CodePoint]>;
    type IntoIter = <Vec<Box<[CodePoint]>> as IntoIterator>::IntoIter;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

fn error<S, T>(text: S) -> Result<T, Error>
where
    S: ToString,
{
    Err(Error {
        text: text.to_string(),
    })
}

/// jlens-regress: the value of the hexadecimal digits of an escape, or `None` if anything else
/// is among them. `from_str_radix` alone takes a leading `+`, which read `\u{+41}` as `A`.
fn hex_value(digits: &str) -> Option<u32> {
    if digits.starts_with('+') {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// jlens-regress: the most backreferences a pattern's backreferences to names that several
/// groups share may become, one for each group of the name.
const MAX_SHARED_NAME_BACKREFS: usize = 10_000;

fn make_cat(nodes: ir::NodeList) -> ir::Node {
    match nodes.len() {
        0 => ir::Node::Empty,
        1 => nodes.into_iter().next().unwrap(),
        _ => ir::Node::Cat(nodes),
    }
}

/// jlens-regress: the most strings the properties of strings and the `\q{...}` of a pattern may
/// make. Each `\p{RGI_Emoji}` makes 3,600, so that a few hundred bytes of them made millions,
/// and the class sets they were in took seconds to compute.
const MAX_CLASS_STRINGS: usize = 100_000;

/// jlens-regress: the most groups the lookarounds of a pattern may save at once. A lookaround
/// saves the groups it holds, while those it is in hold theirs: 250 lookarounds nested around
/// 65,000 groups saved 16 million, 520 MB, on an empty text.
const MAX_LOOKAROUND_SAVED_GROUPS: usize = 1 << 20;

/// jlens-regress: the deepest a chain of alternations may leave the alternations of a tree.
const MAX_CHAINED_ALT_DEPTH: u32 = 256;

/// jlens-regress: the most terms `make_alt` chains.
const CHAIN: usize = 64;

/// jlens-regress: the alternation of `nodes`, whose own alternations are `depths` deep, and the
/// depth of alternations it makes.
///
/// A long disjunction becomes a balanced tree of alternations, so that its depth grows with the
/// logarithm of its terms. A chain as deep as the terms overflowed the stack of the recursive
/// walks, and of dropping it, at a few thousand terms, and `contains_capture_groups` at each of
/// its nodes made optimizing it quadratic. Alternation is associative, so that the terms are
/// tried in the same order. Shorter disjunctions keep upstream's chain, unless the chains of the
/// disjunctions it nests in would pass `MAX_CHAINED_ALT_DEPTH`: 254 disjunctions of 64 terms,
/// nested, made a tree 16,000 alternations deep.
///
/// Takes `depths.len()` of `nodes`, each moved once: splitting their list in two at each level of
/// the tree moved them again.
fn make_alt(
    nodes: &mut impl Iterator<Item = ir::Node>,
    depths: &[u32],
    steps: &Steps<'_>,
) -> (ir::Node, u32) {
    let last = depths.len().saturating_sub(1);
    // A chain puts its `i`th term below `i + 1` alternations, and its last below `last`.
    let chained = depths
        .iter()
        .enumerate()
        .map(|(i, depth)| depth + (i + 1).min(last) as u32)
        .max()
        .unwrap_or(0);
    if steps.count(depths.len()) {
        return (ir::Node::Empty, 0);
    }
    if depths.len() > 1 && (depths.len() > CHAIN || chained > MAX_CHAINED_ALT_DEPTH) {
        let (first, second) = depths.split_at(depths.len() / 2);
        let (left, left_depth) = make_alt(nodes, first, steps);
        let (right, right_depth) = make_alt(nodes, second, steps);
        return (
            ir::Node::Alt(Box::new(left), Box::new(right)),
            1 + left_depth.max(right_depth),
        );
    }
    (make_alt_chain(nodes.take(depths.len()).collect()), chained)
}

/// jlens-regress: at least the depth of alternations of the tree `make_alt` makes of `terms`, of
/// which the deepest holds `inner`: a few more at most, when that one is the last.
pub(crate) fn alternation_depth(terms: usize, inner: usize) -> usize {
    // How many times the terms halve until each is alone, and until each part may be chained.
    let halvings = (usize::BITS - (terms - 1).leading_zeros()) as usize;
    let to_chains = halvings.saturating_sub(CHAIN.ilog2() as usize);
    let chained = inner + terms.min(CHAIN) - 1;
    let most = MAX_CHAINED_ALT_DEPTH as usize;
    if chained <= most {
        to_chains + chained
    } else {
        // Terms are chained while their tree is no deeper than `most`.
        halvings + inner.max(most)
    }
}

fn make_alt_chain(nodes: ir::NodeList) -> ir::Node {
    let mut mright = None;
    for node in nodes.into_iter().rev() {
        match mright {
            None => mright = Some(node),
            Some(right) => mright = Some(ir::Node::Alt(Box::new(node), Box::new(right))),
        }
    }
    mright.unwrap_or(ir::Node::Empty)
}

/// \return a CodePointSet for a given character escape (positive or negative).
/// See ES9 21.2.2.12.
/// Returns the positive (non-inverted) code point set for a character class.
fn codepoints_from_class_positive(ct: CharacterClassType) -> CodePointSet {
    let mut cps;
    match ct {
        CharacterClassType::Digits => {
            cps = CodePointSet::from_sorted_disjoint_intervals(charclasses::DIGITS.to_vec())
        }
        CharacterClassType::Words => {
            cps = CodePointSet::from_sorted_disjoint_intervals(charclasses::WORD_CHARS.to_vec())
        }
        CharacterClassType::Spaces => {
            cps = CodePointSet::from_sorted_disjoint_intervals(charclasses::WHITESPACE.to_vec());
            for &iv in charclasses::LINE_TERMINATOR.iter() {
                cps.add(iv)
            }
        }
    }
    cps
}

/// Returns code points for a character class, optionally inverted.
fn codepoints_from_class(ct: CharacterClassType, positive: bool) -> CodePointSet {
    let cps = codepoints_from_class_positive(ct);
    if positive { cps } else { cps.inverted() }
}

/// \return a Bracket for a given character escape (positive or negative).
/// For icase mode, we expand the positive set first, then invert if needed.
fn make_bracket_class(
    ct: CharacterClassType,
    positive: bool,
    close: impl FnOnce(CodePointSet) -> CodePointSet,
) -> BracketContents {
    // Get the positive (non-inverted) set, perform any icase expansion, then maybe invert.
    // jlens-regress: `close` performs it.
    let mut cps = close(codepoints_from_class_positive(ct));
    if !positive {
        cps = cps.inverted();
    }
    BracketContents { invert: false, cps }
}

/// jlens-regress: the intervals of a class's atoms are collected, and merged when they are many
/// and at the class's end, as a class set's are.
fn add_class_atom(ivs: &mut ClassSetBuilder<'_, '_>, atom: ClassAtom) {
    match atom {
        ClassAtom::CodePoint(c) => ivs.add_intervals(&[Interval { first: c, last: c }]),
        ClassAtom::CharacterClass {
            class_type,
            positive,
        } => {
            ivs.add_intervals(codepoints_from_class(class_type, positive).intervals());
        }
        ClassAtom::Range { iv, negate } => {
            if negate {
                ivs.add_intervals(iv.inverted().intervals());
            } else {
                ivs.add_intervals(iv.intervals());
            }
        }
    }
}

struct LookaroundParams {
    negate: bool,
    backwards: bool,
}

/// Represents an alternative path in a regex pattern, from the pattern itself to an alternative
/// of a group.
/// For example, in `/(?<a>x)|(?<a>y)/`, the two occurrences of 'a' are in different
/// alternative paths (separated by |), so they don't conflict.
///
/// jlens-regress: the last step of the path, below the path to the group in `AlternativePaths`.
/// A vector for each named group, of every alternative around it, took 268 MB for 65,000 names
/// below 254 groups.
struct AlternativePath {
    parent: u32,
    depth: u32,
    /// Which group the disjunction belongs to, numbered in the order the groups open (0 = the
    /// pattern itself); jlens-regress: not the nesting depth, which two sibling groups share.
    group: u32,
}

/// jlens-regress: a group open as the named groups are collected, and the path to its current
/// alternative, once a named group in it asks for it.
struct OpenGroup {
    group: u32,
    path: Option<u32>,
}

/// jlens-regress: the paths of a pattern that hold a named group, each once. The first is around
/// the pattern itself, so that any two paths meet.
struct AlternativePaths(Vec<AlternativePath>);

impl AlternativePaths {
    fn new() -> Self {
        AlternativePaths(Vec::from([AlternativePath {
            parent: 0,
            depth: 0,
            group: 0,
        }]))
    }

    /// The path to the innermost of the groups open.
    fn innermost(&mut self, open: &mut [OpenGroup]) -> u32 {
        let mut parent = 0;
        for (around, open) in open.iter_mut().enumerate() {
            parent = *open.path.get_or_insert_with(|| {
                self.0.push(AlternativePath {
                    parent,
                    depth: around as u32 + 1,
                    group: open.group,
                });
                self.0.len() as u32 - 1
            });
        }
        parent
    }

    /// Check if two alternative paths conflict (i.e., are in the same alternative branch).
    /// Two paths conflict unless, where they first part, they are in different alternatives of
    /// the same group.
    /// Example, each path as its (group, alternative) pairs:
    ///   - [(0, 0)] and [(0, 0), (1, 0)] conflict (second is nested within first)
    ///   - [(0, 0)] and [(0, 1)] don't conflict (different alternatives of the pattern)
    ///   - [(0, 0), (1, 0)] and [(0, 0), (2, 1)] conflict (groups 1 and 2 follow each other)
    fn conflict(&self, mut a: u32, mut b: u32) -> bool {
        let mut conflict = true;
        while a != b {
            let (x, y) = (&self.0[a as usize], &self.0[b as usize]);
            if x.depth == y.depth {
                // Until the paths meet: the last answer is where they first part.
                conflict = x.group != y.group;
            }
            if x.depth >= y.depth {
                a = x.parent;
            }
            if y.depth >= x.depth {
                b = y.parent;
            }
        }
        conflict
    }
}

/// jlens-regress: a pattern whose characters count toward the interrupt, each time one is read.
/// It ends where the interrupt stops the compilation, for good.
#[derive(Clone)]
struct Counted<'p, 'i, I> {
    pattern: I,
    steps: &'p Steps<'i>,
}

impl<I: Iterator<Item = u32>> Iterator for Counted<'_, '_, I> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<u32> {
        if self.steps.count(1) {
            return None;
        }
        self.pattern.next()
    }
}

/// Represents the state used to parse a regex.
struct Parser<'p, 'i, I>
where
    I: Iterator<Item = u32>,
{
    /// The remaining input.
    input: Peekable<I>,

    /// Flags used.
    flags: api::Flags,

    /// Number of loops.
    loop_count: u32,

    /// Number of capturing groups.
    group_count: CaptureGroupID,

    /// Maximum number of capturing groups.
    group_count_max: u32,

    /// A map each from capture group name to corresponding group indices in order.
    /// Note duplicate names may appear in distinct alternations, per the TC39 proposal.
    /// See <https://github.com/tc39/proposal-duplicate-named-capturing-groups>
    named_group_indices: HashMap<CaptureGroupName, Vec<u32>>,

    /// jlens-regress: the backreferences made so far for names that several groups share.
    shared_name_backrefs: usize,

    /// Whether a lookbehind was encountered.
    has_lookbehind: bool,

    /// Current recursion nesting depth.
    depth: u32,

    /// jlens-regress: the depth of the alternations in the term being parsed, so far.
    alt_depth: u32,

    /// jlens-regress: the most groups the lookarounds parsed so far, in the innermost lookaround,
    /// save at once while they run.
    lookaround_saved_groups: usize,

    /// jlens-regress: the strings of properties of strings and `\q{...}` made so far.
    class_strings: usize,

    /// jlens-regress: the brackets made so far that others may share.
    brackets: Brackets,

    /// jlens-regress: the sets closed over case so far.
    closings: Closings,

    /// jlens-regress: the steps of the compilation.
    steps: &'p Steps<'i>,
}

impl<I> Parser<'_, '_, I>
where
    I: Iterator<Item = u32> + Clone,
{
    /// Consume a character, returning it.
    fn consume<C: Into<u32>>(&mut self, c: C) -> u32 {
        let nc = self.input.next();
        core::debug_assert!(nc == Some(c.into()), "char was not next");
        nc.unwrap()
    }

    /// If our contents begin with the char c, consume it from our contents
    /// and return true. Otherwise return false.
    fn try_consume<C: Into<u32>>(&mut self, c: C) -> bool {
        self.input.next_if_eq(&c.into()).is_some()
    }

    /// If our contents begin with the string \p s, consume it from our contents
    /// and return true. Otherwise return false.
    fn try_consume_str(&mut self, s: &str) -> bool {
        let mut cursor = self.input.clone();
        for c1 in s.chars() {
            if cursor.next() != Some(c1 as u32) {
                return false;
            }
        }
        self.input = cursor;
        true
    }

    /// Build a node matching a code point `c`, optionally with case-insensitivity.
    fn char_node(&self, c: u32) -> ir::Node {
        if !self.flags.icase {
            return ir::Node::Char { c };
        }
        let class = unicode::expand_code_point(c, self.flags.icase, self.flags.unicode);
        match class.len() {
            1 => ir::Node::Char { c: class[0] },
            2..=MAX_CHAR_SET_LENGTH => ir::Node::CharSet(class),
            _ => panic!("Unicode case fold exceeded maximum expansion"),
        }
    }

    /// jlens-regress: a class's characters with the `i` flag, those it matches in every case.
    fn close_class(&mut self, cps: CodePointSet) -> CodePointSet {
        if !self.flags.icase {
            return cps;
        }
        let closing = if self.flags.unicode {
            Closing::Folding
        } else {
            Closing::Uppercase
        };
        self.closings.close(closing, cps, self.steps)
    }

    /// jlens-regress: the node of a class escape, such as `\d`.
    fn class_escape(&mut self, ct: CharacterClassType, positive: bool) -> Result<ir::Node, Error> {
        let contents = make_bracket_class(ct, positive, |cps| self.close_class(cps));
        self.brackets.node(contents)
    }

    /// jlens-regress: the node of a class, whose intervals are compared with those of the brackets
    /// made so far.
    fn bracket(&mut self, contents: BracketContents) -> Result<ir::Node, Error> {
        self.steps.count_intervals(contents.cps.intervals().len());
        self.brackets.node(contents)
    }

    /// jlens-regress: an operand of a class set with the `v` flag, with the `i` flag folded
    /// (MaybeSimpleCaseFolding), so that unions, intersections and subtractions compare characters
    /// by their case folding. A nested class and the complement of an escape are folded already.
    fn fold_operand(&mut self, operand: ClassSetOperand) -> ClassSetOperand {
        if !self.flags.icase {
            return operand;
        }
        match operand {
            ClassSetOperand::ClassSetCharacter(c) => {
                ClassSetOperand::ClassSetCharacter(unicode::fold(c))
            }
            ClassSetOperand::CharacterClassEscape(cps) => ClassSetOperand::CharacterClassEscape(
                self.closings.close(Closing::Fold, cps, self.steps),
            ),
            ClassSetOperand::Class(class) => ClassSetOperand::Class(class),
            ClassSetOperand::ClassStringDisjunction(strings, may_contain_strings) => {
                let folded = strings
                    .0
                    .into_iter()
                    .map(|s| s.iter().map(|&c| unicode::fold(c)).collect())
                    .collect();
                ClassSetOperand::ClassStringDisjunction(
                    ClassSetAlternativeStrings(folded),
                    may_contain_strings,
                )
            }
        }
    }

    /// jlens-regress: the range `first-last` of a class set, folded with the `i` flag.
    fn fold_range(&mut self, first: CodePoint, last: CodePoint) -> CodePointSet {
        let range = Vec::from([Interval { first, last }]);
        let range = CodePointSet::from_sorted_disjoint_intervals(range);
        if self.flags.icase {
            self.closings.close(Closing::Fold, range, self.steps)
        } else {
            range
        }
    }

    /// jlens-regress: count `n` more strings of a class, failing past `MAX_CLASS_STRINGS`.
    fn count_class_strings(&mut self, n: usize) -> Result<(), Error> {
        self.class_strings += n;
        if self.class_strings > MAX_CLASS_STRINGS {
            return error("Class string limit exceeded");
        }
        Ok(())
    }

    /// Peek at the next character.
    fn peek(&mut self) -> Option<u32> {
        self.input.peek().copied()
    }

    /// \return the next character.
    fn next(&mut self) -> Option<u32> {
        self.input.next()
    }

    fn try_parse(&mut self) -> Result<ir::Regex, Error> {
        self.parse_capture_groups()?;

        // Parse a catenation. If we consume everything, it's success. If there's
        // something left, it's an error (for example, an excess closing paren).
        let body = self.consume_disjunction()?;
        match self.input.peek().copied() {
            Some(c) if c == ')' as u32 => error("Unbalanced parenthesis"),
            Some(c) => error(format!(
                "Unexpected char: {}",
                char::from_u32(c)
                    .map(String::from)
                    .unwrap_or_else(|| format!("\\u{c:04X}"))
            )),
            None => self.finalize(ir::Regex {
                node: make_cat(vec![body, ir::Node::Goal]),
                flags: self.flags,
            }),
        }
    }

    /// ES6 21.2.2.3 Disjunction.
    fn consume_disjunction(&mut self) -> Result<ir::Node, Error> {
        self.depth += 1;
        if self.depth > MAX_NESTING_DEPTH {
            return error("Regular expression is too deeply nested");
        }
        // jlens-regress: the depth of alternations of the term that encloses this disjunction, so
        // far, and of each of its own terms.
        let outer = core::mem::take(&mut self.alt_depth);
        let mut terms = vec![self.consume_term()?];
        let mut depths = vec![core::mem::take(&mut self.alt_depth)];
        while self.try_consume('|') {
            terms.push(self.consume_term()?);
            depths.push(core::mem::take(&mut self.alt_depth));
        }
        self.depth -= 1;
        let (node, depth) = if terms.len() == 1 {
            (terms.remove(0), depths[0])
        } else {
            make_alt(&mut terms.into_iter(), &depths, self.steps)
        };
        self.alt_depth = outer.max(depth);
        Ok(node)
    }

    /// ES6 21.2.2.5 Term.
    fn consume_term(&mut self) -> Result<ir::Node, Error> {
        let mut result: Vec<ir::Node> = Vec::new();
        loop {
            let start_group = self.group_count;
            let mut start_offset = result.len();
            let mut quantifier_allowed = true;

            let nc = self.peek();
            if nc.is_none() {
                return Ok(make_cat(result));
            }
            let c = nc.unwrap();
            match to_char_sat(c) {
                // A concatenation is terminated by closing parens or vertical bar (alternations).
                ')' | '|' => break,
                // Term :: Assertion :: ^
                '^' => {
                    self.consume('^');
                    result.push(ir::Node::Anchor {
                        anchor_type: ir::AnchorType::StartOfLine,
                        multiline: self.flags.multiline,
                    });
                    quantifier_allowed = false;
                }
                // Term :: Assertion :: $
                '$' => {
                    self.consume('$');
                    result.push(ir::Node::Anchor {
                        anchor_type: ir::AnchorType::EndOfLine,
                        multiline: self.flags.multiline,
                    });
                    quantifier_allowed = false;
                }

                '\\' => {
                    self.consume('\\');
                    let Some(c) = self.peek() else {
                        return error("Incomplete escape");
                    };
                    match to_char_sat(c) {
                        // Term :: Assertion :: \b
                        'b' => {
                            self.consume('b');
                            result.push(ir::Node::WordBoundary {
                                invert: false,
                                unicode_icase: self.flags.unicode && self.flags.icase,
                            });
                            // jlens-regress: an assertion takes no quantifier, in any mode.
                            quantifier_allowed = false;
                        }
                        // Term :: Assertion :: \B
                        'B' => {
                            self.consume('B');
                            result.push(ir::Node::WordBoundary {
                                invert: true,
                                unicode_icase: self.flags.unicode && self.flags.icase,
                            });
                            quantifier_allowed = false;
                        }
                        // Term :: Atom :: \ AtomEscape :: CharacterEscape :: c AsciiLetter
                        // Term :: ExtendedAtom :: \ [lookahead = c]
                        'c' if !self.flags.unicode => {
                            self.consume('c');
                            if self
                                .peek()
                                .and_then(char::from_u32)
                                .map(|c| c.is_ascii_alphabetic())
                                == Some(true)
                            {
                                let cp = self.next().expect("char was not next") % 32;
                                result.push(self.char_node(cp));
                            } else {
                                start_offset += 1;
                                result.push(self.char_node(u32::from('\\')));
                                result.push(self.char_node(u32::from('c')));
                            }
                        }
                        // Term :: Atom :: \ AtomEscape
                        _ => {
                            result.push(self.consume_atom_escape()?);
                        }
                    }
                }

                // Term :: Atom :: .
                '.' => {
                    self.consume('.');
                    result.push(if self.flags.dot_all {
                        ir::Node::MatchAny
                    } else {
                        ir::Node::MatchAnyExceptLineTerminator
                    });
                }

                '(' => {
                    if self.try_consume_str("(?=") {
                        // Positive lookahead.
                        quantifier_allowed = !self.flags.unicode;
                        result.push(self.consume_lookaround_assertion(LookaroundParams {
                            negate: false,
                            backwards: false,
                        })?);
                    } else if self.try_consume_str("(?!") {
                        // Negative lookahead.
                        quantifier_allowed = !self.flags.unicode;
                        result.push(self.consume_lookaround_assertion(LookaroundParams {
                            negate: true,
                            backwards: false,
                        })?);
                    } else if self.try_consume_str("(?<=") {
                        // Positive lookbehind.
                        quantifier_allowed = false;
                        self.has_lookbehind = true;
                        result.push(self.consume_lookaround_assertion(LookaroundParams {
                            negate: false,
                            backwards: true,
                        })?);
                    } else if self.try_consume_str("(?<!") {
                        // Negative lookbehind.
                        quantifier_allowed = false;
                        self.has_lookbehind = true;
                        result.push(self.consume_lookaround_assertion(LookaroundParams {
                            negate: true,
                            backwards: true,
                        })?);
                    } else if self.try_consume_str("(?:") {
                        // Non-capturing group.
                        result.push(self.consume_disjunction()?);
                    } else if let Some(group) = self.try_consume_modifier_group()? {
                        result.push(group);
                    } else {
                        // Capturing group.
                        self.consume('(');
                        let group = self.group_count;
                        if self.group_count as usize >= MAX_CAPTURE_GROUPS {
                            return error("Capture group count limit exceeded");
                        }
                        self.group_count += 1;

                        // Maybe the capture group has a name!
                        let mut group_name = None;
                        if self.try_consume_str("?") {
                            group_name = self.try_consume_named_capture_group_name();
                            if group_name.is_none() {
                                return error("Invalid token at named capture group identifier");
                            };
                        }
                        let contents = Box::new(self.consume_disjunction()?);
                        result.push(ir::Node::CaptureGroup {
                            id: group,
                            contents,
                            name: group_name,
                        })
                    }
                    if !self.try_consume(')') {
                        return error("Unbalanced parenthesis");
                    }
                }

                // CharacterClass :: ClassContents :: ClassSetExpression
                '[' if self.flags.unicode_sets => {
                    self.consume('[');
                    let negate_set = self.try_consume('^');
                    let mut class_set = self.consume_class_set_expression()?;
                    if negate_set {
                        class_set.prepare_negation()?;
                    }
                    // jlens-regress: `class_set.node` closed the code points.
                    class_set.codepoints = self.close_class(class_set.codepoints);
                    let intervals = class_set.codepoints.intervals().len();
                    self.steps.count_intervals(intervals);
                    let icase = self.flags.icase;
                    result.push(class_set.node(icase, negate_set, &mut self.brackets)?);
                }

                '[' => {
                    result.push(self.consume_bracket()?);
                }

                // Term :: ExtendedAtom :: InvalidBracedQuantifier
                '{' if !self.flags.unicode => {
                    if self.try_consume_braced_quantifier().is_some() {
                        return error("Invalid braced quantifier");
                    }

                    // Term :: ExtendedAtom :: ExtendedPatternCharacter
                    let cp = self.consume(c);
                    result.push(self.char_node(cp))
                }

                // Term :: Atom :: PatternCharacter :: SourceCharacter but not ^ $ \ . * + ? ( ) [ ] { } |
                '*' | '+' | '?' | ']' | '{' | '}' if self.flags.unicode => {
                    return error("Invalid atom character");
                }

                // Term :: ExtendedAtom :: SourceCharacter but not ^ $ \ . * + ? ( ) [ |
                '*' | '+' | '?' => {
                    return error("Invalid atom character");
                }

                // Term :: Atom :: PatternCharacter
                // Term :: ExtendedAtom :: ExtendedPatternCharacter
                _ => {
                    self.consume(c);
                    result.push(self.char_node(c))
                }
            }

            // We just parsed a term; try parsing a quantifier.
            if let Some(quant) = self.try_consume_quantifier()? {
                if !quantifier_allowed {
                    return error("Quantifier not allowed here");
                }
                // Validate the quantifier.
                // Note we don't want to do this as part of parsing the quantiifer in some cases
                // an incomplete quantifier is not recognized as a quantifier, e.g. `/{3/` is
                // valid.
                if matches!(quant.max, Some(max) if quant.min > max) {
                    return error("Invalid quantifier");
                }
                let quantifee = result.split_off(start_offset);
                if self.loop_count as usize >= MAX_LOOPS {
                    return error("Loop count limit exceeded");
                }
                self.loop_count += 1;
                result.push(ir::Node::Loop {
                    loopee: Box::new(make_cat(quantifee)),
                    quant,
                    enclosed_groups: start_group..self.group_count,
                });
            }
        }
        Ok(make_cat(result))
    }

    fn try_consume_modifier_group(&mut self) -> Result<Option<ir::Node>, Error> {
        let mut cursor = self.input.clone();
        if cursor.next() != Some('(' as u32) {
            return Ok(None);
        }
        if cursor.next() != Some('?' as u32) {
            return Ok(None);
        }
        let Some(mut current) = cursor.next() else {
            return Ok(None);
        };

        if to_char_sat(current) == '<' {
            return Ok(None);
        }

        let mut seen_hyphen = false;
        let mut saw_flag = false;
        let mut icase_override: Option<bool> = None;
        let mut multiline_override: Option<bool> = None;
        let mut dot_all_override: Option<bool> = None;

        loop {
            let ch = to_char_sat(current);
            match ch {
                'i' | 'm' | 's' => {
                    let value = !seen_hyphen;
                    let target = match ch {
                        'i' => &mut icase_override,
                        'm' => &mut multiline_override,
                        's' => &mut dot_all_override,
                        _ => unreachable!(),
                    };
                    if target.is_some() {
                        return error("Invalid group modifier");
                    }
                    *target = Some(value);
                    saw_flag = true;
                }
                '-' => {
                    if seen_hyphen {
                        return error("Invalid group modifier");
                    }
                    seen_hyphen = true;
                }
                ':' => {
                    if !saw_flag {
                        return error("Invalid group modifier");
                    }
                    self.input = cursor;
                    let mut new_flags = self.flags;
                    if let Some(value) = icase_override {
                        new_flags.icase = value;
                    }
                    if let Some(value) = multiline_override {
                        new_flags.multiline = value;
                    }
                    if let Some(value) = dot_all_override {
                        new_flags.dot_all = value;
                    }
                    let saved_flags = self.flags;
                    self.flags = new_flags;
                    let contents = match self.consume_disjunction() {
                        Ok(node) => node,
                        Err(err) => {
                            self.flags = saved_flags;
                            return Err(err);
                        }
                    };
                    self.flags = saved_flags;
                    return Ok(Some(contents));
                }
                _ => {
                    return error("Invalid group modifier");
                }
            }

            current = match cursor.next() {
                Some(next) => next,
                None => return error("Invalid group modifier"),
            };
        }
    }

    /// ES6 21.2.2.13 CharacterClass.
    fn consume_bracket(&mut self) -> Result<ir::Node, Error> {
        self.consume('[');
        let invert = self.try_consume('^');
        let mut result = BracketContents {
            invert,
            cps: CodePointSet::default(),
        };
        // jlens-regress: the intervals of the atoms.
        let mut atoms = ClassSetBuilder::new(ClassSetOperator::Union, self.steps);

        loop {
            match self.peek().map(to_char_sat) {
                None => {
                    return error("Unbalanced bracket");
                }
                Some(']') => {
                    self.consume(']');
                    atoms.flush();
                    result.cps = atoms.set.codepoints;
                    result.cps = self.close_class(result.cps);
                    return self.bracket(result);
                }
                _ => {}
            }

            // Parse a code point or character class.
            let Some(first) = self.try_consume_bracket_class_atom()? else {
                continue;
            };

            // Check for a dash; we may have a range.
            if !self.try_consume('-') {
                add_class_atom(&mut atoms, first);
                continue;
            }

            let Some(second) = self.try_consume_bracket_class_atom()? else {
                // No second atom. For example: [a-].
                add_class_atom(&mut atoms, first);
                add_class_atom(&mut atoms, ClassAtom::CodePoint(u32::from('-')));
                continue;
            };

            // Ranges must also be in order: z-a is invalid.
            // ES6 21.2.2.15.1 "If i > j, throw a SyntaxError exception"
            if let (ClassAtom::CodePoint(c1), ClassAtom::CodePoint(c2)) = (&first, &second) {
                if c1 > c2 {
                    return error(
                        "Range values reversed, start char code is greater than end char code.",
                    );
                }
                atoms.add_intervals(&[Interval {
                    first: *c1,
                    last: *c2,
                }]);

                continue;
            }

            if self.flags.unicode {
                return error("Invalid character range");
            }

            // If it does not match a range treat as any match single characters.
            add_class_atom(&mut atoms, first);
            add_class_atom(&mut atoms, ClassAtom::CodePoint(u32::from('-')));
            add_class_atom(&mut atoms, second);
        }
    }

    fn try_consume_bracket_class_atom(&mut self) -> Result<Option<ClassAtom>, Error> {
        let c = self.peek();
        if c.is_none() {
            return Ok(None);
        }
        let c = c.unwrap();
        match to_char_sat(c) {
            // End of bracket.
            ']' => Ok(None),

            // ClassEscape
            '\\' => {
                self.consume('\\');
                let ec = if let Some(ec) = self.peek() {
                    ec
                } else {
                    return error("Unterminated escape");
                };
                match to_char_sat(ec) {
                    // ClassEscape :: b
                    'b' => {
                        self.consume('b');
                        Ok(Some(ClassAtom::CodePoint(u32::from('\x08'))))
                    }
                    // ClassEscape :: [+UnicodeMode] -
                    '-' if self.flags.unicode => {
                        self.consume('-');
                        Ok(Some(ClassAtom::CodePoint(u32::from('-'))))
                    }
                    'c' if !self.flags.unicode => {
                        let input = self.input.clone();
                        self.consume('c');
                        match self.peek().map(to_char_sat) {
                            // ClassEscape :: [~UnicodeMode] c ClassControlLetter
                            Some('0'..='9' | '_') => {
                                let next = self.next().expect("char was not next");
                                Ok(Some(ClassAtom::CodePoint(next & 0x1F)))
                            }
                            // CharacterEscape :: c AsciiLetter
                            Some('a'..='z' | 'A'..='Z') => {
                                let next = self.next().expect("char was not next");
                                Ok(Some(ClassAtom::CodePoint(next % 32)))
                            }
                            // ClassAtomNoDash :: \ [lookahead = c]
                            _ => {
                                self.input = input;
                                Ok(Some(ClassAtom::CodePoint(u32::from('\\'))))
                            }
                        }
                    }
                    // ClassEscape :: CharacterClassEscape :: d
                    'd' => {
                        self.consume('d');
                        Ok(Some(ClassAtom::CharacterClass {
                            class_type: CharacterClassType::Digits,
                            positive: true,
                        }))
                    }
                    // ClassEscape :: CharacterClassEscape :: D
                    'D' => {
                        self.consume('D');
                        Ok(Some(ClassAtom::CharacterClass {
                            class_type: CharacterClassType::Digits,
                            positive: false,
                        }))
                    }
                    // ClassEscape :: CharacterClassEscape :: s
                    's' => {
                        self.consume('s');
                        Ok(Some(ClassAtom::CharacterClass {
                            class_type: CharacterClassType::Spaces,
                            positive: true,
                        }))
                    }
                    // ClassEscape :: CharacterClassEscape :: S
                    'S' => {
                        self.consume('S');
                        Ok(Some(ClassAtom::CharacterClass {
                            class_type: CharacterClassType::Spaces,
                            positive: false,
                        }))
                    }
                    // ClassEscape :: CharacterClassEscape :: w
                    'w' => {
                        self.consume('w');
                        Ok(Some(ClassAtom::CharacterClass {
                            class_type: CharacterClassType::Words,
                            positive: true,
                        }))
                    }
                    // ClassEscape :: CharacterClassEscape :: W
                    'W' => {
                        self.consume('W');
                        // jlens-regress: with `u` and `i`, the word characters include the
                        // Kelvin sign and the long s (WordCharacters), so `\W` leaves them out.
                        if self.flags.unicode && self.flags.icase {
                            return Ok(Some(ClassAtom::Range {
                                iv: self.close_class(codepoints_from_class_positive(
                                    CharacterClassType::Words,
                                )),
                                negate: true,
                            }));
                        }
                        Ok(Some(ClassAtom::CharacterClass {
                            class_type: CharacterClassType::Words,
                            positive: false,
                        }))
                    }
                    // ClassEscape :: CharacterClassEscape :: [+UnicodeMode] p{ UnicodePropertyValueExpression }
                    // ClassEscape :: CharacterClassEscape :: [+UnicodeMode] P{ UnicodePropertyValueExpression }
                    'p' | 'P' if self.flags.unicode => {
                        self.consume(ec);
                        let negate = ec == 'P' as u32;
                        match self.try_consume_unicode_property_escape()? {
                            PropertyEscapeKind::CharacterClass(s) => Ok(Some(ClassAtom::Range {
                                iv: CodePointSet::from_sorted_disjoint_intervals(s.to_vec()),
                                negate,
                            })),
                            PropertyEscapeKind::StringSet(_) => error("Invalid property escape"),
                        }
                    }
                    // ClassEscape :: CharacterEscape
                    _ => {
                        let cc = self.consume_character_escape()?;
                        Ok(Some(ClassAtom::CodePoint(cc)))
                    }
                }
            }

            _ => Ok(Some(ClassAtom::CodePoint(self.consume(c)))),
        }
    }

    // CharacterClass :: ClassContents :: ClassSetExpression
    fn consume_class_set_expression(&mut self) -> Result<ClassSet, Error> {
        let first = match self.peek() {
            Some(0x5D /* ] */) => {
                self.consume(']');
                return Ok(ClassSet::new());
            }
            Some(_) => self.consume_class_set_operand()?,
            None => {
                return error("Unbalanced class set bracket");
            }
        };

        // jlens-regress: the operations go through `ClassSetBuilder`.
        let mut result = match self.peek() {
            Some(0x5D /* ] */) => {
                self.consume(']');
                return Ok(ClassSetBuilder::first(
                    ClassSetOperator::Union,
                    self.fold_operand(first),
                    self.steps,
                )
                .finish());
            }
            Some(0x26 /* & */) if self.try_consume_str("&&") => ClassSetBuilder::first(
                ClassSetOperator::Intersection,
                self.fold_operand(first),
                self.steps,
            ),
            Some(0x2D /* - */) => {
                self.consume('-');
                if self.peek() == Some(0x2D /* - */) {
                    self.consume('-');
                    ClassSetBuilder::first(
                        ClassSetOperator::Subtraction,
                        self.fold_operand(first),
                        self.steps,
                    )
                } else {
                    let mut result = ClassSetBuilder::new(ClassSetOperator::Union, self.steps);
                    match first {
                        ClassSetOperand::ClassSetCharacter(first) => {
                            let ClassSetOperand::ClassSetCharacter(last) =
                                self.consume_class_set_operand()?
                            else {
                                return error("Invalid class set range");
                            };
                            if first > last {
                                return error("Invalid class set range");
                            }
                            result.add_intervals(self.fold_range(first, last).intervals());
                        }
                        _ => {
                            return error("Invalid class set range");
                        }
                    };
                    result
                }
            }
            Some(_) => ClassSetBuilder::first(
                ClassSetOperator::Union,
                self.fold_operand(first),
                self.steps,
            ),
            None => {
                return error("Unbalanced class set bracket");
            }
        };

        match result.op {
            ClassSetOperator::Union => loop {
                let operand = match self.peek() {
                    Some(0x5D /* ] */) => {
                        self.consume(']');
                        return Ok(result.finish());
                    }
                    Some(_) => self.consume_class_set_operand()?,
                    None => return error("Unbalanced class set bracket"),
                };
                if self.peek() == Some(0x2D /* - */) {
                    self.consume('-');
                    match operand {
                        ClassSetOperand::ClassSetCharacter(first) => {
                            let ClassSetOperand::ClassSetCharacter(last) =
                                self.consume_class_set_operand()?
                            else {
                                return error("Invalid class set range");
                            };
                            if first > last {
                                return error("Invalid class set range");
                            }
                            result.add_intervals(self.fold_range(first, last).intervals());
                        }
                        _ => {
                            return error("Invalid class set range");
                        }
                    };
                } else {
                    match self.fold_operand(operand) {
                        ClassSetOperand::ClassSetCharacter(c) => {
                            result.add_intervals(&[Interval { first: c, last: c }])
                        }
                        operand => result.apply(operand),
                    }
                }
            },
            // ClassIntersection :: ClassSetOperand && [lookahead ≠ &]
            ClassSetOperator::Intersection => {
                loop {
                    // jlens-regress: the lookahead.
                    if self.peek() == Some(0x26 /* & */) {
                        return error("Unexpected character in class set intersection");
                    }
                    let operand = self.consume_class_set_operand()?;
                    result.apply(self.fold_operand(operand));
                    match self.next() {
                        Some(0x5D /* ] */) => return Ok(result.finish()),
                        Some(0x26 /* & */) => {}
                        Some(_) => return error("Unexpected character in class set intersection"),
                        _ => return error("Unbalanced class set bracket"),
                    }
                    if self.next() != Some(0x26 /* & */) {
                        return error("Unbalanced class set bracket");
                    }
                }
            }
            // ClassSubtraction :: ClassSubtraction -- ClassSetOperand
            ClassSetOperator::Subtraction => {
                loop {
                    let operand = self.consume_class_set_operand()?;
                    result.apply(self.fold_operand(operand));
                    match self.next() {
                        Some(0x5D /* ] */) => return Ok(result.finish()),
                        Some(0x2D /* - */) => {}
                        Some(_) => return error("Unexpected character in class set subtraction"),
                        _ => return error("Unbalanced class set bracket"),
                    }
                    if self.next() != Some(0x2D /* - */) {
                        return error("Unbalanced class set bracket");
                    }
                }
            }
        }
    }

    fn consume_class_set_operand(&mut self) -> Result<ClassSetOperand, Error> {
        use ClassSetOperand::*;
        let Some(cp) = self.peek() else {
            return error("Empty class set operand");
        };
        match cp {
            // ClassSetOperand :: NestedClass :: [ [lookahead ≠ ^] ClassContents[+UnicodeMode, +UnicodeSetsMode] ]
            // ClassSetOperand :: NestedClass :: [^ ClassContents[+UnicodeMode, +UnicodeSetsMode] ]
            0x5B /* [ */ => {
                self.depth += 1;
                if self.depth > MAX_NESTING_DEPTH {
                    return error("Regular expression is too deeply nested");
                }
                self.consume('[');
                let negate_set = self.try_consume('^');
                let mut result = self.consume_class_set_expression()?;
                if negate_set {
                    result.prepare_negation()?;
                    // With the i flag, the complement is computed after case
                    // folding. jlens-regress: the set is folded already, and its complement is
                    // taken among the characters that fold to themselves.
                    result.codepoints = if self.flags.icase {
                        unicode::folded_complement(result.codepoints, self.steps)
                    } else {
                        result.codepoints.inverted()
                    };
                }
                self.depth -= 1;
                Ok(Class(result))
            }
            // ClassSetOperand :: NestedClass :: \ CharacterClassEscape
            // ClassSetOperand :: ClassStringDisjunction
            // ClassSetOperand :: ClassSetCharacter :: \...
            // ClassSetRange :: ClassSetCharacter :: \...
            0x5C /* \ */ => {
                self.consume('\\');
                let Some(cp) = self.peek() else {
                    return error("Incomplete class set escape");
                };
                match cp {
                    // ClassStringDisjunction  \q{ ClassStringDisjunctionContents }
                    0x71 /* q */ => {
                        self.consume('q');
                        if !self.try_consume('{') {
                            return error("Invalid class set escape: expected {");
                        }
                        let mut alternatives = Vec::new();
                        let mut alternative = Vec::new();
                        // ClassString :: [empty] is a string, so it may contain strings too.
                        let mut may_contain_strings = false;
                        loop {
                            match self.peek() {
                                Some(0x7D /* } */) => {
                                    self.consume('}');
                                    may_contain_strings |= alternative.len() != 1;
                                    alternatives.push(alternative.into_boxed_slice());
                                    break;
                                }
                                Some(0x7C /* | */) => {
                                    self.consume('|');
                                    may_contain_strings |= alternative.len() != 1;
                                    alternatives.push(mem::take(&mut alternative).into_boxed_slice());
                                }
                                Some(_) => {
                                    alternative.push(self.consume_class_set_character()?);
                                }
                                None => {
                                    return error("Unbalanced class set string disjunction");
                                }
                            }
                        }
                        self.count_class_strings(alternatives.len())?;
                        Ok(ClassStringDisjunction(ClassSetAlternativeStrings(alternatives), may_contain_strings))
                    }
                    // CharacterClassEscape :: d
                    0x64 /* d */ => {
                        self.consume('d');
                        Ok(CharacterClassEscape(codepoints_from_class(CharacterClassType::Digits, true)))
                    }
                    // CharacterClassEscape :: D
                    0x44 /* D */ => {
                        self.consume('D');
                        Ok(CharacterClassEscape(self.class_set_complement(codepoints_from_class_positive(CharacterClassType::Digits))))
                    }
                    // CharacterClassEscape :: s
                    0x73 /* s */ => {
                        self.consume('s');
                        Ok(CharacterClassEscape(codepoints_from_class(CharacterClassType::Spaces, true)))
                    }
                    // CharacterClassEscape :: S
                    0x53 /* S */ => {
                        self.consume('S');
                        Ok(CharacterClassEscape(self.class_set_complement(codepoints_from_class_positive(CharacterClassType::Spaces))))
                    }
                    // CharacterClassEscape :: w
                    0x77 /* w */ => {
                        self.consume('w');
                        Ok(CharacterClassEscape(codepoints_from_class(CharacterClassType::Words, true)))
                    }
                    // CharacterClassEscape :: W
                    0x57 /* W */ => {
                        self.consume('W');
                        Ok(CharacterClassEscape(self.class_set_complement(codepoints_from_class_positive(CharacterClassType::Words))))
                    }
                    // CharacterClassEscape :: [+UnicodeMode] p{ UnicodePropertyValueExpression }
                    0x70 /* p */ => {
                        self.consume('p');
                        match self.try_consume_unicode_property_escape()? {
                            PropertyEscapeKind::CharacterClass(intervals) => {
                                Ok(CharacterClassEscape(CodePointSet::from_sorted_disjoint_intervals(
                                    intervals.to_vec(),
                                )))
                            }
                            PropertyEscapeKind::StringSet(strings) => {
                                self.count_class_strings(strings.len())?;
                                Ok(ClassStringDisjunction(ClassSetAlternativeStrings(strings.iter().map(|s| Box::from(*s)).collect()), true))
                            }
                        }
                    }
                    // CharacterClassEscape :: [+UnicodeMode] P{ UnicodePropertyValueExpression }
                    0x50 /* P */ => {
                        self.consume('P');
                        match self.try_consume_unicode_property_escape()? {
                            PropertyEscapeKind::CharacterClass(s) => {
                                Ok(CharacterClassEscape(self.class_set_complement(
                                    CodePointSet::from_sorted_disjoint_intervals(s.to_vec()),
                                )))
                            }
                            PropertyEscapeKind::StringSet(_) => error("Invalid character escape"),
                        }
                    }
                    // ClassSetCharacter:: \b
                    0x62 /* b */ => {
                        // jlens-regress: `\b` is the backspace, U+0008.
                        self.consume(cp);
                        Ok(ClassSetCharacter(0x08))
                    }
                    // ClassSetCharacter:: \ ClassSetReservedPunctuator
                    _ if Self::is_class_set_reserved_punctuator(cp) => Ok(ClassSetCharacter(self.consume(cp))),
                    // ClassSetCharacter:: \ CharacterEscape[+UnicodeMode]
                    _ => Ok(ClassSetCharacter(self.consume_character_escape()?))
                }
            }
            // ClassSetOperand :: ClassSetCharacter
            // ClassSetRange :: ClassSetCharacter
            _ => Ok(ClassSetCharacter(self.consume_class_set_character()?)),
        }
    }

    // ClassSetCharacter
    fn consume_class_set_character(&mut self) -> Result<u32, Error> {
        let Some(cp) = self.next() else {
            return error("Incomplete class set character");
        };
        match cp {
            0x5C /* \ */ => {
                let Some(cp) = self.peek() else {
                    return error("Incomplete class set escape");
                };
                match cp {
                    // \b
                    0x62 /* b */ => {
                        self.consume(cp);
                        Ok(0x08)
                    }
                    // \ ClassSetReservedPunctuator
                    _ if Self::is_class_set_reserved_punctuator(cp) => Ok(self.consume(cp)),
                    // \ CharacterEscape[+UnicodeMode]
                    _ => Ok(self.consume_character_escape()?)
                }
            }
            // [lookahead ∉ ClassSetReservedDoublePunctuator] SourceCharacter but not ClassSetSyntaxCharacter
            // jlens-regress: `[` and `]` too, which reach here in `\q{...}`.
            0x28 /* ( */ | 0x29 /* ) */ | 0x5B /* [ */ | 0x5D /* ] */ | 0x7B /* { */
            | 0x7D /* } */ | 0x2F /* / */ | 0x2D /* - */ | 0x7C /* | */ => {
                error("Invalid class set character")
            }
            _ => {
                // jlens-regress: a reserved double punctuator is the same character twice.
                if Self::is_class_set_reserved_double_punctuator(cp) && self.peek() == Some(cp) {
                    return error("Invalid class set character");
                }
                Ok(cp)
            }
        }
    }

    /// jlens-regress: the complement of a class escape (`\D`, `\S`, `\W`, `\P{...}`) in a class
    /// set. With the `i` flag, it is computed after case folding (CharacterComplement of
    /// MaybeSimpleCaseFolding), among the characters that fold to themselves.
    fn class_set_complement(&mut self, cps: CodePointSet) -> CodePointSet {
        if self.flags.icase {
            self.closings.close(Closing::Complement, cps, self.steps)
        } else {
            cps.inverted()
        }
    }

    // ClassSetReservedPunctuator
    fn is_class_set_reserved_punctuator(cp: u32) -> bool {
        match cp {
            0x26 /* & */ | 0x2D /* - */ | 0x21 /* ! */ | 0x23 /* # */ | 0x25 /* % */
            | 0x2C /* , */ | 0x3A /* : */ | 0x3B /* ; */ | 0x3C /* < */ | 0x3D /* = */
            | 0x3E /* > */ | 0x40 /* @ */ | 0x60 /* ` */ | 0x7E /* ~ */ => true,
            _ => false,
        }
    }

    fn is_class_set_reserved_double_punctuator(cp: u32) -> bool {
        match cp {
            0x26 /* & */ | 0x21 /* ! */ | 0x23 /* # */ | 0x24 /* $ */ | 0x25 /* % */
            | 0x2A /* * */ | 0x2B /* + */ | 0x2C /* , */ | 0x2E /* . */ | 0x3A /* : */
            | 0x3B /* ; */ | 0x3C /* < */ | 0x3D /* = */ | 0x3E /* > */ | 0x3F /* ? */
            | 0x40 /* @ */ | 0x5E /* ^ */ | 0x60 /* ` */ | 0x7E /* ~ */ => true,
            _ => false,
        }
    }

    fn try_consume_quantifier(&mut self) -> Result<Option<ir::Quantifier>, Error> {
        if let Some(mut quant) = self.try_consume_quantifier_prefix()? {
            quant.greedy = !self.try_consume('?');
            Ok(Some(quant))
        } else {
            Ok(None)
        }
    }

    fn try_consume_quantifier_prefix(&mut self) -> Result<Option<ir::Quantifier>, Error> {
        let nc = self.peek();
        if nc.is_none() {
            return Ok(None);
        }
        let c = nc.unwrap();
        match char::from_u32(c) {
            Some('+') => {
                self.consume('+');
                Ok(Some(ir::Quantifier {
                    min: 1,
                    max: None,
                    greedy: true,
                }))
            }
            Some('*') => {
                self.consume('*');
                Ok(Some(ir::Quantifier {
                    min: 0,
                    max: None,
                    greedy: true,
                }))
            }
            Some('?') => {
                self.consume('?');
                Ok(Some(ir::Quantifier {
                    min: 0,
                    max: Some(1),
                    greedy: true,
                }))
            }
            Some('{') => {
                if let Some(quantifier) = self.try_consume_braced_quantifier() {
                    Ok(Some(quantifier))
                } else if self.flags.unicode {
                    // if there was a brace '{' that doesn't parse into a valid quantifier,
                    // it's not valid with the unicode flag
                    error("Invalid quantifier")
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    fn try_consume_braced_quantifier(&mut self) -> Option<ir::Quantifier> {
        // if parsed input is actually invalid, keep the previous one for rollback
        let pre_input = self.input.clone();
        self.consume('{');
        let Some(n) = self.try_consume_decimal_integer_literal() else {
            // not a valid quantifier, rollback consumption
            self.input = pre_input;
            return None;
        };
        // A count too large for a usize is out of reach of any input. As a min
        // it saturates; as a max it is unbounded (None).
        let mut quant = ir::Quantifier {
            min: n.unwrap_or(usize::MAX),
            max: n,
            greedy: true,
        };
        if self.try_consume(',') {
            // Either like {3,4} in which case we want to set the max;
            // or like {3,} in which case the max should be None to indicate unbounded.
            quant.max = self.try_consume_decimal_integer_literal().flatten();
        } else {
            // Like {3}.
        }
        if !self.try_consume('}') {
            // not a valid quantifier, rollback consumption
            self.input = pre_input;
            return None;
        }
        Some(quant)
    }

    /// ES6 11.8.3 DecimalIntegerLiteral.
    /// None if there are no digits; Some(None) if the value does not fit in a
    /// usize. All decimal digits are consumed regardless.
    fn try_consume_decimal_integer_literal(&mut self) -> Option<Option<usize>> {
        let mut result = Some(0usize);
        let mut char_count = 0;
        while let Some(c) = self.peek() {
            if let Some(digit) = char::from_u32(c).and_then(|c| char::to_digit(c, 10)) {
                self.consume(c);
                char_count += 1;
                result = result.and_then(|r| r.checked_mul(10)?.checked_add(digit as usize));
            } else {
                break;
            }
        }
        if char_count > 0 { Some(result) } else { None }
    }

    fn consume_lookaround_assertion(
        &mut self,
        params: LookaroundParams,
    ) -> Result<ir::Node, Error> {
        let start_group = self.group_count;
        // jlens-regress: the groups the lookarounds in this one save while it runs.
        let outer = core::mem::take(&mut self.lookaround_saved_groups);
        let contents = self.consume_disjunction()?;
        let end_group = self.group_count;
        let saved = (end_group - start_group) as usize + self.lookaround_saved_groups;
        if saved > MAX_LOOKAROUND_SAVED_GROUPS {
            return error("Lookaround group limit exceeded");
        }
        self.lookaround_saved_groups = outer.max(saved);
        Ok(ir::Node::LookaroundAssertion {
            negate: params.negate,
            backwards: params.backwards,
            start_group,
            end_group,
            contents: Box::new(contents),
        })
    }

    fn consume_character_escape(&mut self) -> Result<u32, Error> {
        let c = self.next().expect("Should have a character");
        let ch = to_char_sat(c);
        match ch {
            // CharacterEscape :: ControlEscape :: f
            'f' => Ok(0xC),
            // CharacterEscape :: ControlEscape :: n
            'n' => Ok(0xA),
            // CharacterEscape :: ControlEscape :: r
            'r' => Ok(0xD),
            // CharacterEscape :: ControlEscape :: t
            't' => Ok(0x9),
            // CharacterEscape :: ControlEscape :: v
            'v' => Ok(0xB),
            // CharacterEscape :: c AsciiLetter
            'c' => {
                if let Some(nc) = self.next().and_then(char::from_u32)
                    && (nc.is_ascii_lowercase() || nc.is_ascii_uppercase())
                {
                    return Ok((nc as u32) % 32);
                }
                error("Invalid character escape")
            }
            // CharacterEscape :: 0 [lookahead ∉ DecimalDigit]
            '0' if self
                .peek()
                .and_then(char::from_u32)
                .map(|c: char| c.is_ascii_digit())
                != Some(true) =>
            {
                Ok(0x0)
            }
            // CharacterEscape :: HexEscapeSequence :: x HexDigit HexDigit
            'x' => {
                let orig_input = self.input.clone();
                let hex_to_digit = |c: char| c.to_digit(16);
                let x1 = self.next().and_then(char::from_u32).and_then(hex_to_digit);
                let x2 = self.next().and_then(char::from_u32).and_then(hex_to_digit);
                match (x1, x2) {
                    (Some(x1), Some(x2)) => Ok(x1 * 16 + x2),
                    // CharacterEscape :: IdentityEscape :: SourceCharacterIdentityEscape
                    // Not a valid HexEscapeSequence. Restore the input.
                    _ if !self.flags.unicode => {
                        self.input = orig_input;
                        Ok(c)
                    }
                    _ => error("Invalid character escape"),
                }
            }
            // CharacterEscape :: RegExpUnicodeEscapeSequence
            'u' => {
                // jlens-regress: `\u{...}` only in Unicode mode; without it, `\u` is `u` and
                // `{...}` a quantifier or literal braces, as in JavaScript (Annex B).
                let braces = self.flags.unicode || self.flags.unicode_sets;
                if let Some(c) = self.try_escape_unicode_sequence(braces) {
                    Ok(c)
                } else if !self.flags.unicode {
                    // CharacterEscape :: IdentityEscape :: SourceCharacterIdentityEscape
                    Ok(c)
                } else {
                    error("Invalid unicode escape")
                }
            }
            // CharacterEscape :: [~UnicodeMode] LegacyOctalEscapeSequence
            '0'..='7' if !self.flags.unicode => {
                let Some(c1) = self.peek() else {
                    return Ok(c - '0' as u32);
                };
                let ch1 = to_char_sat(c1);

                match ch {
                    // 0 [lookahead ∈ { 8, 9 }]
                    '0' if ('8'..='9').contains(&ch1) => Ok(0x0),
                    // NonZeroOctalDigit [lookahead ∉ OctalDigit]
                    _ if !('0'..='7').contains(&ch1) => Ok(c - '0' as u32),
                    // FourToSeven OctalDigit
                    '4'..='7' => {
                        self.consume(c1);
                        Ok((c - '0' as u32) * 8 + c1 - '0' as u32)
                    }
                    // ZeroToThree OctalDigit [lookahead ∉ OctalDigit]
                    // ZeroToThree OctalDigit OctalDigit
                    '0'..='3' => {
                        self.consume(c1);
                        if self.peek().map(|c2| ('0'..='7').contains(&to_char_sat(c2)))
                            == Some(true)
                        {
                            let c2 = self.next().expect("char was not next");
                            Ok((c - '0' as u32) * 64 + (c1 - '0' as u32) * 8 + c2 - '0' as u32)
                        } else {
                            Ok((c - '0' as u32) * 8 + c1 - '0' as u32)
                        }
                    }
                    _ => unreachable!(),
                }
            }
            // CharacterEscape :: IdentityEscape :: [+UnicodeMode] SyntaxCharacter
            // CharacterEscape :: IdentityEscape :: [+UnicodeMode] /
            '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|'
            | '/' => Ok(c),
            // jlens-regress: SourceCharacterIdentityEscape[+NamedCaptureGroups] is not `k`: in a
            // pattern with named groups, `[\k]` is an error, as `\k` outside a class is.
            'k' if !self.named_group_indices.is_empty() => error("Invalid character escape"),
            // CharacterEscape :: IdentityEscape :: SourceCharacterIdentityEscape
            _ if !self.flags.unicode => Ok(c),
            _ => error("Invalid character escape"),
        }
    }

    // AtomEscape
    fn consume_atom_escape(&mut self) -> Result<ir::Node, Error> {
        let Some(c) = self.peek() else {
            return error("Incomplete escape");
        };
        match to_char_sat(c) {
            'd' | 'D' => {
                self.consume(c);
                self.class_escape(CharacterClassType::Digits, c == 'd' as u32)
            }

            's' | 'S' => {
                self.consume(c);
                self.class_escape(CharacterClassType::Spaces, c == 's' as u32)
            }

            'w' | 'W' => {
                self.consume(c);
                self.class_escape(CharacterClassType::Words, c == 'w' as u32)
            }

            // ClassEscape :: CharacterClassEscape :: [+UnicodeMode] p{ UnicodePropertyValueExpression }
            // ClassEscape :: CharacterClassEscape :: [+UnicodeMode] P{ UnicodePropertyValueExpression }
            'p' | 'P' if self.flags.unicode || self.flags.unicode_sets => {
                self.consume(c);
                let negate = c == 'P' as u32;
                let property_escape = self.try_consume_unicode_property_escape()?;
                match property_escape {
                    PropertyEscapeKind::CharacterClass(s) => {
                        let mut cps = CodePointSet::from_sorted_disjoint_intervals(s.to_vec());
                        if self.flags.icase {
                            // Per ES2024: apply SimpleCaseFolding to the property set first.
                            // For \P (inverted): complement before expansion so that case
                            // variants of the complement are included (existential quantifier).
                            // jlens-regress: with `v`, the complement comes after case folding.
                            if negate && self.flags.unicode_sets {
                                cps = self.close_class(cps).inverted();
                            } else if negate {
                                cps = self.close_class(cps.inverted());
                            } else {
                                cps = self.close_class(cps);
                            }
                            self.bracket(BracketContents { invert: false, cps })
                        } else {
                            self.bracket(BracketContents {
                                invert: negate,
                                cps,
                            })
                        }
                    }
                    PropertyEscapeKind::StringSet(_) if negate => error("Invalid character escape"),
                    // jlens-regress: longest first, as in a class; the table's order matched
                    // the `👍` of `👍🏽` alone.
                    PropertyEscapeKind::StringSet(strings) => {
                        self.count_class_strings(strings.len())?;
                        Ok(ClassSetAlternativeStrings(
                            strings.iter().map(|s| Box::from(*s)).collect(),
                        )
                        .into_node(self.flags.icase))
                    }
                }
            }

            // [+UnicodeMode] DecimalEscape
            // Note: This is a backreference.
            '1'..='9' if self.flags.unicode => {
                match self.try_consume_decimal_integer_literal().unwrap() {
                    Some(group) if group <= self.group_count_max as usize => {
                        Ok(ir::Node::BackRef {
                            group: group as u32,
                            icase: self.flags.icase,
                        })
                    }
                    _ => error("Invalid character escape"),
                }
            }

            // [~UnicodeMode] DecimalEscape but only if the CapturingGroupNumber of DecimalEscape
            //    is ≤ CountLeftCapturingParensWithin(the Pattern containing DecimalEscape)
            // Note: This could be either a backreference, a legacy octal escape or an identity escape.
            '1'..='9' => {
                let input = self.input.clone();
                match self.try_consume_decimal_integer_literal().unwrap() {
                    Some(group) if group <= self.group_count_max as usize => {
                        Ok(ir::Node::BackRef {
                            group: group as u32,
                            icase: self.flags.icase,
                        })
                    }
                    _ => {
                        self.input = input;
                        let c = self.consume_character_escape()?;
                        Ok(self.char_node(c))
                    }
                }
            }

            // [+NamedCaptureGroups] k GroupName
            'k' if self.flags.unicode || !self.named_group_indices.is_empty() => {
                // The sequence `\k` must be the start of a backreference to a named capture group.
                // Note multiple capture groups may have the same name; we must map all of them to their indices.
                self.consume('k');
                // Must have a valid group name.
                let Some(group_name) = self.try_consume_named_capture_group_name() else {
                    return error("Invalid named backreference syntax");
                };
                // The group name must be the name of a previously defined capture group.
                let Some(group_indices) = self.named_group_indices.get(&group_name) else {
                    return error(format!(
                        "Backreference to invalid named capture group: {}",
                        group_name
                    ));
                };
                // Note backreferences are 1-based.
                let node = match group_indices.len() {
                    0 => unreachable!("Should not have empty indices for group name"),
                    1 => {
                        // Common case of a backref matching a single group.
                        ir::Node::BackRef {
                            group: group_indices[0] + 1,
                            icase: self.flags.icase,
                        }
                    }
                    n => {
                        // Unusual case of multiple groups sharing a name. These groups are in
                        // different alternatives, so at most one of them can participate. A
                        // backreference to a group that did not participate matches the empty
                        // string, so a concatenation of the backreferences matches exactly the
                        // group that participated.
                        // jlens-regress: their number is capped, as it grows as the product of
                        // the groups and the backreferences.
                        self.shared_name_backrefs += n;
                        if self.shared_name_backrefs > MAX_SHARED_NAME_BACKREFS {
                            return error("Named backreference limit exceeded");
                        }
                        let icase = self.flags.icase;
                        make_cat(
                            group_indices
                                .iter()
                                .map(|group_index| ir::Node::BackRef {
                                    group: *group_index + 1,
                                    icase,
                                })
                                .collect(),
                        )
                    }
                };
                Ok(node)
            }

            // [~NamedCaptureGroups] k GroupName
            'k' => {
                self.consume('k');
                Ok(self.char_node(c))
            }

            _ => {
                let c = self.consume_character_escape()?;
                Ok(self.char_node(c))
            }
        }
    }

    #[allow(clippy::branches_sharing_code)]
    fn try_escape_unicode_sequence(&mut self, braces: bool) -> Option<u32> {
        let mut orig_input = self.input.clone();

        // Support \u{X..X} (Unicode CodePoint)
        // jlens-regress: only where `braces` says so. Group names take it in any mode.
        if braces && self.try_consume('{') {
            let mut s = String::new();
            loop {
                match self.next().and_then(char::from_u32) {
                    Some('}') => break,
                    // jlens-regress: only hexadecimal digits, so that a `\u{` with no `}`
                    // fails at the first other character, not at the pattern's end.
                    Some(c) if c.is_ascii_hexdigit() => s.push(c),
                    _ => {
                        // Surrogates not supported in code point escapes.
                        self.input = orig_input;
                        return None;
                    }
                }
            }

            match hex_value(&s) {
                Some(u) => {
                    if u > 0x10_FFFF {
                        self.input = orig_input;
                        None
                    } else {
                        Some(u)
                    }
                }
                _ => {
                    self.input = orig_input;
                    None
                }
            }
        } else {
            // Hex4Digits
            let mut s = String::new();
            for _ in 0..4 {
                if let Some(c) = self.next().and_then(char::from_u32) {
                    s.push(c);
                } else {
                    // Surrogates are not hex digits.
                    self.input = orig_input;
                    return None;
                }
            }
            match hex_value(&s).map(|u| u as u16) {
                Some(u) => {
                    if (0xD800..=0xDBFF).contains(&u) {
                        // Found a high surrogate. Try to parse a low surrogate next
                        // to see if we can rebuild the original `char`

                        // jlens-regress: back to before the `\u`, which may start another
                        // escape (`\u{...}`) when no low surrogate follows.
                        orig_input = self.input.clone();
                        if !self.try_consume_str("\\u") {
                            return Some(u as u32);
                        }

                        // A poor man's try block to handle the backtracking
                        // in a single place instead of every time we want to return.
                        // This allows us to use `?` within the inner block without returning
                        // from the entire parent function.
                        let result = (|| {
                            let mut s = String::new();
                            for _ in 0..4 {
                                let c = self.next().and_then(char::from_u32)?;
                                s.push(c);
                            }

                            let uu = hex_value(&s)? as u16;
                            let ch = char::decode_utf16([u, uu]).next()?.ok()?;
                            Some(u32::from(ch))
                        })();

                        result.or_else(|| {
                            self.input = orig_input;
                            Some(u as u32)
                        })
                    } else {
                        // If `u` is not a surrogate or is a low surrogate we can directly return it,
                        // since all paired low surrogates should have been handled above.
                        Some(u as u32)
                    }
                }
                _ => {
                    self.input = orig_input;
                    None
                }
            }
        }
    }

    fn try_consume_named_capture_group_name(&mut self) -> Option<String> {
        if !self.try_consume('<') {
            return None;
        }

        let orig_input = self.input.clone();
        let mut group_name = String::new();

        if let Some(mut c) = self.next().and_then(char::from_u32) {
            if c == '\\' && self.try_consume('u') {
                if let Some(escaped) = self
                    .try_escape_unicode_sequence(true)
                    .and_then(char::from_u32)
                {
                    c = escaped;
                } else {
                    self.input = orig_input;
                    return None;
                }
            }

            if interval_contains(id_start_ranges(), c.into()) || c == '$' || c == '_' {
                group_name.push(c);
            } else {
                self.input = orig_input;
                return None;
            }
        } else {
            self.input = orig_input;
            return None;
        }

        loop {
            if let Some(mut c) = self.next().and_then(char::from_u32) {
                if c == '\\' && self.try_consume('u') {
                    if let Some(escaped) = self
                        .try_escape_unicode_sequence(true)
                        .and_then(char::from_u32)
                    {
                        c = escaped;
                    } else {
                        self.input = orig_input;
                        return None;
                    }
                }

                if c == '>' {
                    break;
                }

                if interval_contains(id_continue_ranges(), c.into()) || c == '$' || c == '_' || c == '\u{200C}' /* <ZWNJ> */ || c == '\u{200D}'
                /* <ZWJ> */
                {
                    group_name.push(c);
                } else {
                    self.input = orig_input;
                    return None;
                }
            } else {
                self.input = orig_input;
                return None;
            }
        }

        Some(group_name)
    }

    // Quickly parse all capture groups.
    // Per TC39 proposal, duplicate named groups are allowed in different alternatives.
    fn parse_capture_groups(&mut self) -> Result<(), Error> {
        let orig_input = self.input.clone();

        // jlens-regress: one pass collects the named groups and checks them for conflicts.
        self.collect_named_group_locations()?;

        self.input = orig_input;

        Ok(())
    }

    /// Collects all named capture groups, and fails when two with the same name are in the same
    /// alternative path, or when the groups nest past `MAX_NESTING_DEPTH`.
    /// Per TC39 proposal, `/(?<a>x)|(?<a>y)/` is valid (different alternatives),
    /// but `/(?<a>x)(?<a>y)/` is invalid (same alternative).
    ///
    /// jlens-regress: each group is checked against the last one of its name only, and the depth
    /// as the groups open, so that the pass takes time linear in the pattern's length times its
    /// depth, at most 256. Checking every pair took time quadratic in the number of groups, before
    /// the parser met the nesting limit (2,000 groups in a pattern of 16 KB took most of a
    /// second). The last group is enough: the earlier ones are in other alternatives than it, and
    /// a group in the same path as an earlier one is in the same path as every later one too.
    fn collect_named_group_locations(&mut self) -> Result<(), Error> {
        // jlens-regress: the group open at each depth, the pattern itself first, and the number of
        // the next one.
        let mut open: Vec<OpenGroup> = Vec::from([OpenGroup {
            group: 0,
            path: None,
        }]);
        let mut next_group = 1;
        let mut paths = AlternativePaths::new();

        // Map from group name to the alternative path where it last appears (jlens-regress).
        let mut named_group_locations: HashMap<String, u32> = HashMap::new();

        loop {
            match self.next().map(to_char_sat) {
                Some('\\') => {
                    self.next();
                    continue;
                }
                Some('[') if self.flags.unicode_sets => {
                    // In unicode_sets (`v`) mode character classes can nest,
                    // e.g. `[[a][b]]`, so track bracket depth and stop only at
                    // the matching `]`.
                    let mut depth = 1usize;
                    loop {
                        match self.next().map(to_char_sat) {
                            Some('\\') => {
                                self.next();
                                continue;
                            }
                            Some('[') => depth += 1,
                            Some(']') => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            Some(_) => continue,
                            None => break,
                        }
                    }
                }
                Some('[') => loop {
                    match self.next().map(to_char_sat) {
                        Some('\\') => {
                            self.next();
                            continue;
                        }
                        Some(']') => break,
                        Some(_) => continue,
                        None => break,
                    }
                },
                Some('(') => {
                    // Determine whether we're a capturing group, and optionally the name.
                    let is_capturing;
                    let group_name;
                    if self.try_consume_str("?") {
                        group_name = self.try_consume_named_capture_group_name();
                        is_capturing = group_name.is_some(); // (?:, (?=, (?!, etc. are non-capturing.
                    } else {
                        is_capturing = true;
                        group_name = None; // Unnamed capture group
                    }

                    // jlens-regress: as the parser counts them, so that the rest of the pattern
                    // is not collected in vain.
                    if is_capturing && self.group_count_max as usize >= MAX_CAPTURE_GROUPS {
                        return error("Capture group count limit exceeded");
                    }

                    if let Some(name) = group_name {
                        // Check this location against the last one, and record it (jlens-regress).
                        let path = paths.innermost(&mut open);
                        if named_group_locations
                            .get(&name)
                            .is_some_and(|&last| paths.conflict(last, path))
                        {
                            return error("Duplicate capture group name");
                        }
                        named_group_locations.insert(name.clone(), path);

                        // Store all occurrences in named_group_indices.
                        self.named_group_indices
                            .entry(name)
                            .or_default()
                            .push(self.group_count_max);
                    }

                    if is_capturing {
                        self.group_count_max += 1;
                    }

                    // Entering a new group, nested as deep as the parser allows (jlens-regress:
                    // each group is a disjunction, one level below the pattern's).
                    if open.len() >= MAX_NESTING_DEPTH as usize {
                        return error("Regular expression is too deeply nested");
                    }
                    open.push(OpenGroup {
                        group: next_group,
                        path: None,
                    });
                    next_group += 1;
                }
                Some(')') => {
                    // Exiting a group
                    if open.len() > 1 {
                        open.pop();
                    }
                }
                Some('|') => {
                    // Moving to next alternative at current depth
                    if let Some(group) = open.last_mut() {
                        group.path = None;
                    }
                }
                Some(_) => continue,
                None => break,
            }
        }

        Ok(())
    }

    fn try_consume_unicode_property_escape(&mut self) -> Result<PropertyEscapeKind, Error> {
        if !self.try_consume('{') {
            return error("Invalid character at property escape start");
        }

        let mut buffer = String::new();
        let mut name = None;

        while let Some(c) = self.peek().and_then(char::from_u32) {
            match c {
                '}' => {
                    self.consume(c);
                    let Some(value) =
                        unicode_property_from_str(&buffer, name, self.flags.unicode_sets)
                    else {
                        break;
                    };
                    // jlens-regress: a few characters give hundreds of intervals, or thousands
                    // of strings, each copied.
                    match value {
                        PropertyEscapeKind::CharacterClass(intervals) => {
                            self.steps.count_intervals(intervals.len())
                        }
                        PropertyEscapeKind::StringSet(strings) => {
                            self.steps.count_strings(strings.len())
                        }
                    };
                    return Ok(value);
                }
                '=' if name.is_none() => {
                    self.consume(c);
                    let Some(n) = unicode_property_name_from_str(&buffer) else {
                        break;
                    };
                    name = Some(n);
                    buffer.clear();
                }
                c if c.is_ascii_alphanumeric() || c == '_' => {
                    self.consume(c);
                    buffer.push(c);
                }
                _ => break,
            }
        }

        error("Invalid property name")
    }

    fn finalize(&self, mut re: ir::Regex) -> Result<ir::Regex, Error> {
        debug_assert!(self.loop_count <= MAX_LOOPS as u32);
        debug_assert!(self.group_count as usize <= MAX_CAPTURE_GROUPS);
        if self.has_lookbehind {
            ir::walk_mut(
                false,
                re.flags.unicode,
                &mut re.node,
                // jlens-regress: each node counts.
                &mut |n: &mut ir::Node, walk: &mut ir::Walk| {
                    walk.stopped = self.steps.count(1);
                    if !walk.stopped {
                        n.reverse_cats(walk);
                    }
                },
            );
        }
        Ok(re)
    }
}

/// Try parsing a given pattern.
/// Return the resulting IR regex, or an error.
pub fn try_parse<I>(pattern: I, flags: api::Flags) -> Result<ir::Regex, Error>
where
    I: Iterator<Item = u32> + Clone,
{
    try_parse_counting(pattern, flags, &Steps::new(&mut || false))
}

/// jlens-regress: `try_parse`, whose result means nothing once `steps` has stopped.
pub(crate) fn try_parse_counting<I>(
    pattern: I,
    flags: api::Flags,
    steps: &Steps<'_>,
) -> Result<ir::Regex, Error>
where
    I: Iterator<Item = u32> + Clone,
{
    // jlens-regress: `Regex::from_unicode` takes any `u32`, and a value past U+10FFFF broke the
    // invariants of a code point set (`[^` and `u32::MAX` wrapped around) and of a packed
    // instruction.
    if let Some(c) = pattern.clone().find(|&c| c > CODE_POINT_MAX) {
        return error(format!("Invalid code point: {c:#X}"));
    }
    let mut p = Parser {
        input: Counted { pattern, steps }.peekable(),
        flags,
        loop_count: 0,
        group_count: 0,
        named_group_indices: HashMap::new(),
        shared_name_backrefs: 0,
        group_count_max: 0,
        has_lookbehind: false,
        depth: 0,
        alt_depth: 0,
        lookaround_saved_groups: 0,
        class_strings: 0,
        brackets: Brackets::default(),
        closings: Closings::default(),
        steps,
    };
    p.try_parse()
}

#[cfg(test)]
mod bracket_tests {
    use super::*;

    /// A bracket of every second character, `n` of them.
    fn bracket(n: u32) -> BracketContents {
        let characters = (0..n).map(|i| Interval::new(2 * i, 2 * i));
        BracketContents {
            invert: false,
            cps: CodePointSet::from_sorted_disjoint_intervals(characters.collect()),
        }
    }

    #[test]
    fn different_brackets_have_a_limit() {
        let mut brackets = Brackets {
            intervals: MAX_SHARED_INTERVALS - 50,
            ..Default::default()
        };
        // One held already takes nothing more, and a small one is not counted.
        assert!(brackets.node(bracket(30)).is_ok());
        assert!(brackets.node(bracket(30)).is_ok());
        assert!(brackets.node(bracket(15)).is_ok());
        assert_eq!(brackets.intervals, MAX_SHARED_INTERVALS - 20);
        assert_eq!(
            brackets.node(bracket(31)).unwrap_err().text,
            "Character class limit exceeded"
        );
    }
}
