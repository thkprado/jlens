//! How deep a pattern nests (jlens-regress; not in regress 0.12.0), which is how deep compiling
//! it recurses.

use crate::api::Flags;
use crate::parse::alternation_depth;
use crate::types::MAX_NESTING_DEPTH;
#[cfg(not(feature = "std"))]
use alloc::{vec, vec::Vec};

/// How deep compiling a pattern recurses, read from its text without compiling it, for a caller
/// that gives the compilation a stack large enough.
///
/// The parser recurses for each group and lookaround, and for each class within a class, and the
/// walks over the tree it makes for each of those and for each alternation. What stands side by
/// side, is escaped (`\(`) or is in a class (`[(]`) nests nothing.
///
/// jlens-regress only; not in regress 0.12.0.
///
///  ```rust
///   use regress::Nesting;
///   assert_eq!(Nesting::of(r"(a)(b)[(]\(", "").levels, 1);
///   assert_eq!(Nesting::of("((a)(b(?=c)))", "").levels, 3);
///   // Only the `v` flag has classes within classes.
///   assert_eq!(Nesting::of("[[a]", "").levels, 0);
///   assert_eq!(Nesting::of("[[a]]", "v").levels, 1);
///   ```
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct Nesting {
    /// The most groups, lookarounds and classes within a class open at once. The parser refuses a
    /// pattern past 255 of them, before it recurses any deeper; 256 stands for as many or more.
    pub levels: usize,

    /// No term is below more alternations than this in the tree of the pattern, where the terms of a
    /// long disjunction make a tree that grows with the logarithm of their number.
    pub alternations: usize,
}

/// A group open as the pattern is read, or the pattern itself.
#[derive(Copy, Clone)]
struct Open {
    /// The terms of its disjunction so far.
    terms: usize,
    /// The most alternations in a term of it.
    alternations: usize,
}

impl Open {
    const NEW: Open = Open {
        terms: 1,
        alternations: 0,
    };

    fn alternations(self) -> usize {
        alternation_depth(self.terms, self.alternations)
    }
}

impl Nesting {
    /// The nesting of `pattern` with `flags`. A pattern with a syntax error nests at least as deep
    /// as compiling it goes before the error.
    pub fn of<F: Into<Flags>>(pattern: &str, flags: F) -> Nesting {
        let nested_classes = flags.into().unicode_sets;
        let mut levels = 0;
        let mut classes = 0usize;
        // The groups open, the pattern itself first.
        let mut open: Vec<Open> = vec![Open::NEW];
        // Every character that nests is ASCII, and no byte of another is.
        let mut bytes = pattern.bytes();
        while let Some(b) = bytes.next() {
            match b {
                b'\\' => {
                    bytes.next();
                }
                b'[' if classes == 0 || nested_classes => classes += 1,
                b']' if classes > 0 => classes -= 1,
                _ if classes > 0 => continue,
                b'(' => open.push(Open::NEW),
                b')' if open.len() > 1 => close(&mut open),
                b'|' => open.last_mut().expect("the pattern is open").terms += 1,
                _ => continue,
            }
            levels = levels.max(open.len() - 1 + classes.saturating_sub(1));
            // The parser finds groups this deep in a pass that does not recurse, and stops there.
            if open.len() > MAX_NESTING_DEPTH as usize {
                break;
            }
        }
        while open.len() > 1 {
            close(&mut open);
        }
        Nesting {
            levels: levels.min(MAX_NESTING_DEPTH as usize),
            alternations: open[0].alternations(),
        }
    }
}

/// Closes the last group open, a part of a term of the one around it.
fn close(open: &mut Vec<Open>) {
    if let Some(group) = open.pop()
        && let Some(outer) = open.last_mut()
    {
        outer.alternations = outer.alternations.max(group.alternations());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(feature = "std"))]
    use alloc::string::String;

    fn nesting(pattern: &str, flags: &str) -> (usize, usize) {
        let nesting = Nesting::of(pattern, flags);
        (nesting.levels, nesting.alternations)
    }

    #[test]
    fn what_stands_side_by_side_or_escaped_does_not_nest() {
        let cases = [
            ("", "", 0),
            ("abc", "", 0),
            (r"\(\[\(\[", "", 0),
            (r"\\(a)", "", 1),
            (r"\\\(a\)", "", 0),
            ("[(((]", "", 0),
            ("[(((]", "v", 0),
            (r"[\](((]", "", 0),
            ("[[[[]", "", 0),
            ("[[[[a]]]]", "v", 3),
            (r"[[\[\[a]]", "v", 1),
            ("(a))))((b", "", 2),
            ("]]](a)", "", 1),
            ("(é[é(]é(é))", "", 2),
            (r"\é(a)", "", 1),
            ("(?=(?!(?<=(?<!a))))", "", 4),
            ("(?:(?<n>(?i:a)))", "", 3),
            ("([[a]([b])]([c]))", "v", 2),
            ("(", "", 1),
            (r"(\", "", 1),
        ];
        for (pattern, flags, levels) in cases {
            assert_eq!(nesting(pattern, flags).0, levels, "/{pattern}/{flags}");
        }
        for piece in ["(a)", "[a]", r"\(", r"\[", "(?=a)", "(?<n>a)|", "[[a]"] {
            let levels = nesting(&piece.repeat(5_000), "").0;
            assert!(levels <= 1, "{piece}: {levels}");
        }
        let nested = |n: usize| "(".repeat(n) + &")".repeat(n);
        assert_eq!(nesting(&nested(255), "").0, 255);
        assert_eq!(nesting(&nested(256), "").0, 256);
        assert_eq!(nesting(&nested(100_000), "").0, 256);
        assert_eq!(nesting(&"[".repeat(100_000), "v").0, 256);
    }

    #[test]
    fn alternations_follow_the_tree() {
        use crate::ir::Node;
        // The most alternations above a node of the tree.
        fn alternations(node: &Node) -> usize {
            match node {
                Node::Alt(left, right) => 1 + alternations(left).max(alternations(right)),
                Node::Cat(nodes) => nodes.iter().map(alternations).max().unwrap_or(0),
                Node::CaptureGroup { contents, .. }
                | Node::LookaroundAssertion { contents, .. } => alternations(contents),
                Node::Loop { loopee, .. } | Node::Loop1CharBody { loopee, .. } => {
                    alternations(loopee)
                }
                _ => 0,
            }
        }
        // `n` levels of `terms` alternatives, the level within at the `at`th of them.
        let nested = |n: usize, terms: usize, at: usize| {
            let before = "b|".repeat(at);
            let after = "|c".repeat(terms - 1 - at);
            format!("(?:{before}").repeat(n) + "a" + &format!("{after})").repeat(n)
        };
        // Each with whether the deepest term is the last of every disjunction, as it is counted.
        let mut cases: Vec<(String, bool)> = [1, 2, 3, 63, 64, 65, 128, 129, 1_000, 4_097]
            .iter()
            .map(|n| ("a|".repeat(n - 1) + "a", true))
            .collect();
        for terms in [2, 3, 5, 64, 65, 200] {
            for n in [1, 2, 4, 5, 60, 200] {
                for at in [0, terms / 2, terms - 1] {
                    cases.push((nested(n, terms, at), at == terms - 1));
                }
            }
        }
        let mixed = nested(3, 64, 63) + "|" + &nested(4, 64, 0) + "|(a|(b|c)|d)";
        // A chain whose terms are of different depths.
        let uneven = format!("(?:{}|{}y)", nested(4, 60, 0), "x|".repeat(40));
        cases.extend([(mixed, false), (uneven, false)]);
        for (pattern, exact) in cases {
            let tree = crate::parse::try_parse(pattern.chars().map(u32::from), Flags::default());
            let made = alternations(&tree.unwrap().node);
            let read = nesting(&pattern, "").1;
            let name: String = pattern.chars().take(40).collect();
            assert!(read >= made, "{name}…: {read} read, {made} made");
            // Short of the depth that chains are made to, a chain counts as if of 64 terms.
            assert!(
                !exact || read <= made.max(256) * 9 / 8,
                "{name}…: {read} read, {made} made"
            );
        }
    }
}
