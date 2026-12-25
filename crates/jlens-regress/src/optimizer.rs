//! Optimizations on regex IR

use crate::insn::MAX_CHAR_SET_LENGTH;
use crate::interrupt::Steps;
use crate::ir::*;
use crate::types::BracketContents;
#[cfg(not(feature = "std"))]
use alloc::{boxed::Box, rc::Rc, vec::Vec};
#[cfg(feature = "std")]
use std::rc::Rc;

/// When unrolling a loop, the largest minimum count we will unroll.
const LOOP_UNROLL_THRESHOLD: usize = 5;

/// How many nodes we will inspect in a loop body before refusing to unroll it.
const UNROLL_BODY_BUDGET: usize = 256;

/// jlens-regress: how many nodes unrolling copies for a whole pattern, past which its loops stay
/// loops, which match the same. Each body was limited alone, and loops one within another copy the
/// copies of those within: 30 characters, `(?:(?:(?:.........){5}){5}){5}`, made 1,281 nodes, and
/// 655 KB of them took 2.2 GB. The copies take some 5 MB at most, and a pattern no more memory
/// than another as long; one of 20,000 alternatives with two loops each is searched as fast.
const UNROLL_PATTERN_BUDGET: usize = 1 << 16;

/// Check whether the body of a loop can be unrolled.
/// The 'budget' indicates the numbers of nodes remaining before we give up.
/// We also skip loops with nested loops.
/// jlens-regress: a node counts as many as the intervals of a bracket, the bytes of a sequence or
/// the characters of a set. A bracket counted as one, so that four loops `{5}` nested around a
/// bracket of 30,720 characters copied it 625 times, 274 MiB.
/// `nested` tells whether a loop was found, which another pass may remove.
fn is_unrollable(node: &Node, budget: &mut usize, nested: &mut bool) -> bool {
    let weight = match node {
        Node::Bracket(contents) => contents.cps.intervals().len(),
        Node::ByteSequence(bytes) | Node::ByteSet(bytes) => bytes.len(),
        Node::CharSet(chars) => chars.len(),
        _ => 1,
    }
    .max(1);
    if *budget < weight {
        return false;
    }
    *budget -= weight;
    match node {
        Node::Loop { .. } | Node::Loop1CharBody { .. } => {
            *nested = true;
            false
        }
        Node::Cat(nodes) => nodes.iter().all(|n| is_unrollable(n, budget, nested)),
        Node::Alt(left, right) => {
            is_unrollable(left, budget, nested) && is_unrollable(right, budget, nested)
        }
        Node::CaptureGroup { contents, .. } => is_unrollable(contents, budget, nested),
        Node::LookaroundAssertion { contents, .. } => is_unrollable(contents, budget, nested),
        _ => true,
    }
}

/// Things that a Pass may do.
pub enum PassAction {
    // Do nothing to the given node.
    Keep,

    // Notes that we modified the node in-place.
    Modified,

    // Remove the given node outright, effectively replacing it with empty.
    Remove,

    /// Replace the given node with a new Node.
    Replace(Node),
}

struct Pass<'a, 'i, F>
where
    F: FnMut(&mut Node, &Walk) -> PassAction,
{
    // The function.
    func: &'a mut F,

    // Whether this pass has changed anything.
    changed: bool,

    // If the regex is in unicode mode.
    unicode: bool,

    // jlens-regress: whether the children of a node come before it.
    postorder: bool,

    // jlens-regress: the steps of the compilation, one for each node visited.
    steps: &'a Steps<'i>,
}

impl<F> Pass<'_, '_, F>
where
    F: FnMut(&mut Node, &Walk) -> PassAction,
{
    fn run(&mut self, start: &mut Node) {
        walk_mut(
            self.postorder,
            self.unicode,
            start,
            &mut |n: &mut Node, walk: &mut Walk| {
                if self.steps.count(1) {
                    walk.stopped = true;
                    return;
                }
                match (self.func)(n, walk) {
                    PassAction::Keep => {}
                    PassAction::Modified => {
                        self.changed = true;
                    }
                    PassAction::Remove => {
                        *n = Node::Empty;
                        self.changed = true;
                    }
                    PassAction::Replace(newnode) => {
                        *n = newnode;
                        self.changed = true;
                    }
                }
            },
        )
    }

    /// jlens-regress: \return whether any round changed something. The last round, which
    /// changes nothing, was what `run_pass` returned, so that `optimize` never ran a second
    /// round of its passes.
    fn run_to_fixpoint(&mut self, n: &mut Node) -> bool {
        debug_assert!(!self.changed, "Pass has already been run");
        let mut changed = false;
        loop {
            self.changed = false;
            self.run(n);
            if !self.changed {
                break;
            }
            changed = true;
        }
        changed
    }
}

/// Run a "pass" on a regex, which is a function that takes a Node and maybe
/// returns a new node. \return true if something changed, false if nothing did.
fn run_pass<F>(r: &mut Regex, steps: &Steps<'_>, func: &mut F) -> bool
where
    F: FnMut(&mut Node, &Walk) -> PassAction,
{
    run_pass_in(r, steps, true, func)
}

/// jlens-regress: `run_pass`, which visits a node after its children, or before them.
fn run_pass_in<F>(r: &mut Regex, steps: &Steps<'_>, postorder: bool, func: &mut F) -> bool
where
    F: FnMut(&mut Node, &Walk) -> PassAction,
{
    let mut p = Pass {
        func,
        changed: false,
        unicode: r.flags.unicode,
        postorder,
        steps,
    };
    p.run_to_fixpoint(&mut r.node)
}

// Here are some optimizations we support.

// Remove empty Nodes.
fn remove_empties(n: &mut Node, _w: &Walk) -> PassAction {
    match n {
        Node::Empty | Node::Goal | Node::Char { .. } => PassAction::Keep,
        Node::ByteSequence(v) => {
            if v.is_empty() {
                PassAction::Remove
            } else {
                PassAction::Keep
            }
        }

        // Note: do not remove empty sets. These always match against one character; an empty set
        // should just fail.
        Node::ByteSet(..) | Node::CharSet(..) | Node::StringSet { .. } => PassAction::Keep,
        Node::Cat(nodes) => {
            let blen = nodes.len();
            nodes.retain(|nn| !nn.is_empty());
            if nodes.len() == blen {
                // Nothing was removed.
                PassAction::Keep
            } else {
                match nodes.len() {
                    0 => PassAction::Remove,
                    1 => PassAction::Replace(nodes.pop().unwrap()),
                    _ => PassAction::Modified,
                }
            }
        }
        Node::Alt(left, right) => {
            // Empty alt may match the empty string.
            // Remove it only if both sides are empty.
            if left.is_empty() && right.is_empty() {
                PassAction::Remove
            } else {
                PassAction::Keep
            }
        }
        Node::MatchAny | Node::MatchAnyExceptLineTerminator | Node::Anchor { .. } => {
            PassAction::Keep
        }
        Node::Loop {
            quant,
            loopee,
            enclosed_groups,
        } => {
            // A loop is empty if it has an empty body, or 0 max iters.
            // But do not remove contained capture groups.
            if loopee.is_empty()
                || (quant.max == Some(0) && enclosed_groups.start == enclosed_groups.end)
            {
                PassAction::Remove
            } else {
                PassAction::Keep
            }
        }
        Node::Loop1CharBody { .. } => PassAction::Keep,
        Node::CaptureGroup { .. } => {
            // Capture groups could in principle be optimized if they only match empties.
            PassAction::Keep
        }
        Node::WordBoundary { .. } | Node::BackRef { .. } | Node::Bracket { .. } => PassAction::Keep,
        Node::LookaroundAssertion {
            negate, contents, ..
        } => {
            // Negative arounds that match empties could in principle be optimized to always
            // fail. Here we only optimize positive ones.
            if !*negate && contents.is_empty() {
                PassAction::Remove
            } else {
                PassAction::Keep
            }
        }
    }
}

/// jlens-regress: whether a node contains capture groups (direct or nested), told from what its
/// children told in the same postorder walk, which `groups` holds, one entry for each child
/// walked whose parent is not yet. Asking each node walked its subtree again, so that a tree as
/// deep as its nodes took time quadratic in them.
fn contains_capture_groups(node: &Node, w: &Walk, groups: &mut Vec<bool>) -> bool {
    let children = match node {
        Node::Cat(nodes) => nodes.len(),
        Node::Alt(..) => 2,
        Node::Loop { .. }
        | Node::Loop1CharBody { .. }
        | Node::CaptureGroup { .. }
        | Node::LookaroundAssertion { .. } => 1,
        _ => 0,
    };
    debug_assert!(groups.len() >= children);
    let first = groups.len().saturating_sub(children);
    let contains =
        matches!(node, Node::CaptureGroup { .. }) || groups[first..].iter().any(|&below| below);
    groups.truncate(first);
    if w.depth > 0 {
        groups.push(contains);
    }
    contains
}

// If a node can never match, replace it with an always fails node.
fn propagate_early_fails(n: &mut Node, w: &Walk, groups: &mut Vec<bool>) -> PassAction {
    // Don't optimize nodes containing capture groups to preserve user-visible group numbers.
    // jlens-regress: a node replaced contains none, as told to its parent.
    if contains_capture_groups(n, w, groups) {
        return PassAction::Keep;
    }

    match n {
        Node::Cat(nodes) => {
            // If any child is an early fail, we are an early fail.
            // Note this assumes that there is no node after a Goal node.
            if nodes.iter().any(|nn| nn.match_always_fails()) {
                PassAction::Replace(Node::make_always_fails())
            } else {
                PassAction::Keep
            }
        }
        Node::Alt(left, right) => {
            // If both sides are early fails, we are an early fail.
            let left_fails = left.match_always_fails();
            let right_fails = right.match_always_fails();
            match (left_fails, right_fails) {
                (true, true) => PassAction::Replace(Node::make_always_fails()),
                (false, false) => PassAction::Keep,
                (true, false) | (false, true) => {
                    // Here either our left or right node always fails.
                    // "Steal" the other and return it, replacing us.
                    let mut new_node = Node::Empty;
                    core::mem::swap(
                        &mut new_node,
                        if left_fails { &mut *right } else { &mut *left },
                    );
                    PassAction::Replace(new_node)
                }
            }
        }
        Node::Loop {
            loopee,
            quant,
            enclosed_groups,
        } => {
            if enclosed_groups.start < enclosed_groups.end {
                return PassAction::Keep;
            }
            // If the loop body always fails, we always fail.
            if quant.min > 0 && loopee.match_always_fails() {
                PassAction::Replace(Node::make_always_fails())
            } else {
                PassAction::Keep
            }
        }
        _ => PassAction::Keep,
    }
}

/// jlens-regress: move the nodes of a cat to `decatted`, and those of the cats among them, which
/// nest no deeper than the parser's groups.
fn append_decatted(nodes: NodeList, decatted: &mut NodeList, steps: &Steps<'_>) {
    if steps.count(nodes.len()) {
        return;
    }
    for node in nodes {
        match node {
            Node::Cat(nodes) => append_decatted(nodes, decatted, steps),
            node => decatted.push(node),
        }
    }
}

// Remove excess cats.
// jlens-regress: a cat takes the nodes of all the cats below it at once, so that the pass visits a
// node before its children. From the innermost cat, each of 250 nested groups moved the nodes of
// those in it: 5 s for a pattern of 1 MB.
fn decat(n: &mut Node, steps: &Steps<'_>) -> PassAction {
    let Node::Cat(nodes) = n else {
        return PassAction::Keep;
    };
    if nodes.len() > 1 && !nodes.iter().any(|nn| nn.is_cat()) {
        return PassAction::Keep;
    }
    let room = nodes.iter().map(|nn| match nn {
        Node::Cat(nodes) => nodes.len(),
        _ => 1,
    });
    let mut decatted = Vec::with_capacity(room.sum());
    append_decatted(core::mem::take(nodes), &mut decatted, steps);
    match decatted.len() {
        0 => PassAction::Remove,
        1 => PassAction::Replace(decatted.pop().unwrap()),
        _ => PassAction::Replace(Node::Cat(decatted)),
    }
}

// Perform simple unrolling of loops that have a minimum.
// jlens-regress: `refused` tells whether a body was found holding a loop, which another pass may
// remove, and `left` how many nodes the pattern may still copy.
fn unroll_loops(
    n: &mut Node,
    refused: &mut bool,
    left: &mut usize,
    steps: &Steps<'_>,
) -> PassAction {
    match n {
        Node::Loop {
            loopee,
            quant,
            enclosed_groups,
        } => {
            // Do not unroll loops with enclosed groups.
            if enclosed_groups.start < enclosed_groups.end {
                return PassAction::Keep;
            }
            // Do not unroll large loops, or loops which may execute zero times.
            if quant.min == 0 || quant.min > LOOP_UNROLL_THRESHOLD {
                return PassAction::Keep;
            }
            // Refuse to unroll a body containing nested loops or one too large to
            // be worth duplicating; both would multiply loops (issue #141).
            let mut budget = UNROLL_BODY_BUDGET;
            if !is_unrollable(loopee, &mut budget, refused) {
                return PassAction::Keep;
            }

            // jlens-regress: the body is copied `min` times.
            let copied = quant.min * (UNROLL_BODY_BUDGET - budget);
            if copied > *left || steps.count(copied) {
                return PassAction::Keep;
            }
            *left -= copied;

            // We made it through. Replace us with a cat.
            let mut unrolled = Vec::new();
            for _ in 0..quant.min {
                let Some(node) = loopee.try_duplicate(0) else {
                    return PassAction::Keep;
                };
                unrolled.push(node);
            }

            // We unrolled 'min' elements.
            // Maybe our loop is now empty.
            quant.max = quant.max.map(|v| v - quant.min);
            quant.min = 0;
            if quant.max != Some(0) {
                // Move the loop to the end of unrolled.
                let mut loop_node = Node::Empty;
                core::mem::swap(&mut loop_node, n);
                unrolled.push(loop_node);
            }
            *n = Node::Cat(unrolled);
            PassAction::Modified
        }
        _ => PassAction::Keep,
    }
}

/// Replace Loops with 1Char loops whenever possible.
fn promote_1char_loops(n: &mut Node, _w: &Walk) -> PassAction {
    match n {
        Node::Loop {
            loopee,
            quant,
            enclosed_groups,
        } => {
            // Must be 1Char.
            if !loopee.matches_exactly_one_char() {
                return PassAction::Keep;
            }

            // The above check should be sufficient to ensure we have no enclosed groups.
            assert!(
                enclosed_groups.start >= enclosed_groups.end,
                "Should have no enclosed groups"
            );

            // The backtracker counts how many more iterations a non-greedy 1Char
            // loop allows in a u32. Leave the absurd bounded loops that allow
            // more as ordinary loops.
            if !quant.greedy
                && quant
                    .max
                    .is_some_and(|max| max - quant.min > u32::MAX as usize)
            {
                return PassAction::Keep;
            }

            // This feels hackish?
            let mut new_loopee = Box::new(Node::Empty);
            core::mem::swap(&mut new_loopee, loopee);

            *n = Node::Loop1CharBody {
                loopee: new_loopee,
                quant: *quant,
            };
            PassAction::Modified
        }
        _ => PassAction::Keep,
    }
}

/// Replace Cat(Char) with ByteSeq.
/// Also replace chars with literal bytes.
/// Don't do this in utf16 mode because UTF-16 should never match against bytes.
/// TODO: this seems to do too much; consider breaking this up.
#[cfg(not(feature = "utf16"))]
fn form_literal_bytes(n: &mut Node, walk: &Walk) -> PassAction {
    // Helper to return a mutable reference to the nodes of a literal bytes.
    fn get_literal_bytes(n: &mut Node) -> Option<&mut Vec<u8>> {
        match n {
            Node::ByteSequence(v) => Some(v),
            _ => None,
        }
    }
    match n {
        Node::Char { c } => {
            if let Some(c) = char::from_u32(*c) {
                let mut buff = [0; 4];
                PassAction::Replace(Node::ByteSequence(
                    c.encode_utf8(&mut buff).as_bytes().to_vec(),
                ))
            } else {
                PassAction::Keep
            }
        }
        Node::CharSet(chars) if chars.iter().all(|&c| c <= 0x7F) => {
            // All of our chars are ASCII; use a byte set instead.
            PassAction::Replace(Node::ByteSet(chars.iter().map(|&c| c as u8).collect()))
        }
        Node::Cat(nodes) => {
            // Find and merge adjacent ByteSeq.
            let mut modified = false;
            // jlens-regress: in a lookbehind, from the end, so that each merge appends a node's
            // bytes to those merged so far; from the start, it copied those merged so far after
            // each node's, so that `(?<=a{20000})` written out took 90 ms.
            let len = nodes.len();
            for step in 1..len {
                let idx = if walk.in_lookbehind { len - step } else { step };
                let (prev_slice, curr_slice) = nodes.split_at_mut(idx);
                match (
                    get_literal_bytes(prev_slice.last_mut().unwrap()),
                    get_literal_bytes(curr_slice.first_mut().unwrap()),
                ) {
                    (Some(prev_bytes), Some(curr_bytes))
                        if !prev_bytes.is_empty() && !curr_bytes.is_empty() =>
                    {
                        if walk.in_lookbehind {
                            // Our characters were already reversed; we need to reverse them again
                            // as literal bytes are always forwards. For
                            // example, if we have (<=ab), then we will get Cat(b, a) but we want
                            // literal bytes "ab".
                            curr_bytes.append(prev_bytes);
                            core::mem::swap(prev_bytes, curr_bytes);
                        } else {
                            prev_bytes.append(curr_bytes);
                            core::mem::swap(prev_bytes, curr_bytes);
                        }
                        modified = true;
                    }
                    _ => (),
                }
            }
            if modified {
                PassAction::Modified
            } else {
                PassAction::Keep
            }
        }
        _ => PassAction::Keep,
    }
}

/// Try to reduce a bracket to something simpler.
fn try_reduce_bracket(bc: &BracketContents) -> Option<Node> {
    if bc.invert {
        // Give up.
        return None;
    }

    // Count the number of code points.
    let mut cps_count = 0;
    for iv in bc.cps.intervals() {
        cps_count += iv.count_codepoints();
    }
    if cps_count > MAX_CHAR_SET_LENGTH {
        // Too many code points.
        return None;
    }
    // Ok, we want to make a char set.
    // Note we cannot make a char out of surrogates; should char conversion fail we
    // just give up.
    let mut res = Vec::new();
    for iv in bc.cps.intervals() {
        for cp in iv.codepoints() {
            res.push(cp);
        }
    }
    debug_assert!(res.len() <= MAX_CHAR_SET_LENGTH, "Unexpectedly many chars");
    Some(Node::CharSet(res))
}

/// Optimize brackets like [a-b].
/// Optimize certain stupid brackets like `[a]` to a single char.
/// Invert a bracket if it would *reduce* the number of ranges.
/// Note we only run this once.
/// jlens-regress: the parser inverts the brackets it shares.
fn simplify_brackets(n: &mut Node, steps: &Steps<'_>) -> PassAction {
    match n {
        Node::Bracket(bc) => {
            steps.count_intervals(bc.cps.intervals().len());
            if let Some(new_node) = try_reduce_bracket(bc) {
                return PassAction::Replace(new_node);
            }

            // TODO: does this ever help anything?
            if bc.cps.intervals().len() > bc.cps.inverted_interval_count() {
                *bc = Rc::new(bc.inverted());
                PassAction::Modified
            } else {
                PassAction::Keep
            }
        }
        _ => PassAction::Keep,
    }
}

pub fn optimize(r: &mut Regex) {
    optimize_counting(r, &Steps::new(&mut || false));
}

/// jlens-regress: `optimize`, whose passes visit no node once `steps` has stopped.
pub(crate) fn optimize_counting(r: &mut Regex, steps: &Steps<'_>) {
    run_pass(r, steps, &mut |n: &mut Node, _w: &Walk| {
        simplify_brackets(n, steps)
    });
    let mut unrolling = UNROLL_PATTERN_BUDGET;
    loop {
        let mut changed = false;
        changed |= run_pass_in(r, steps, false, &mut |n: &mut Node, _w: &Walk| {
            decat(n, steps)
        });
        let mut refused = false;
        changed |= run_pass(r, steps, &mut |n: &mut Node, _w: &Walk| {
            unroll_loops(n, &mut refused, &mut unrolling, steps)
        });
        changed |= run_pass(r, steps, &mut promote_1char_loops);
        #[cfg(not(feature = "utf16"))]
        {
            changed |= run_pass(r, steps, &mut form_literal_bytes);
        }
        changed |= run_pass(r, steps, &mut remove_empties);
        let mut groups = Vec::new();
        changed |= run_pass(r, steps, &mut |n: &mut Node, w: &Walk| {
            propagate_early_fails(n, w, &mut groups)
        });
        // jlens-regress: another round only if it may unroll a loop this one did not. Nearly
        // every first round changes something, as a character made bytes; a second round for
        // that made compiling a plain pattern 40% slower.
        if !changed || !refused {
            break;
        }
    }
}
