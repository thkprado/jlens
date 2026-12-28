use crate::classicalbacktrack;
use crate::emit;
use crate::exec;
use crate::indexing;
use crate::insn::CompiledRegex;
use crate::interrupt::Steps;
use crate::optimizer;
use crate::parse;
use crate::types::MAX_CAPTURE_GROUPS;

#[cfg(feature = "utf16")]
use crate::{
    classicalbacktrack::MatchAttempter,
    indexing::{InputIndexer, Ucs2Input, Utf16Input},
};

#[cfg(feature = "backend-pikevm")]
use crate::pikevm;
use crate::util::to_char_sat;

#[cfg(not(feature = "std"))]
use alloc::{
    boxed::Box,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use core::{fmt, iter::FusedIterator, str::FromStr};
#[cfg(feature = "std")]
use std::sync::Arc;

pub use parse::Error;

/// Flags used to control regex parsing.
/// The default flags are case-sensitive, not-multiline, and optimizing.
#[derive(Debug, Copy, Clone, Default)]
pub struct Flags {
    /// If set, make the regex case-insensitive.
    /// Equivalent to the 'i' flag in JavaScript.
    pub icase: bool,

    /// If set, ^ and $ match at line separators, not just the input boundaries.
    /// Equivalent to the 'm' flag in JavaScript.
    pub multiline: bool,

    /// If set, . matches at line separators as well as any other character.
    /// Equivalent to the 's' flag in JavaScript.
    pub dot_all: bool,

    /// If set, disable regex IR passes.
    pub no_opt: bool,

    /// If set, the regex is interpreted as a Unicode regex.
    /// Equivalent to the 'u' flag in JavaScript.
    pub unicode: bool,

    /// If set, the regex is interpreted as a UnicodeSets regex.
    /// Equivalent to the 'v' flag in JavaScript.
    pub unicode_sets: bool,
}

impl Flags {
    /// Construct a Flags from a Unicode codepoints iterator, using JavaScript field names.
    /// 'i' means to ignore case, 'm' means multiline, 'u' means unicode.
    /// Note the 'g' flag implies a stateful regex and is not supported.
    /// Other flags are not implemented and are ignored.
    #[inline]
    pub fn new<T: Iterator<Item = u32>>(chars: T) -> Self {
        let mut result = Self::default();
        for c in chars {
            match to_char_sat(c) {
                'm' => {
                    result.multiline = true;
                }
                'i' => {
                    result.icase = true;
                }
                's' => {
                    result.dot_all = true;
                }
                'u' => {
                    result.unicode = true;
                }
                'v' => {
                    result.unicode_sets = true;
                }
                _ => {
                    // Silently skip unsupported flags.
                }
            }
        }
        result
    }
}

impl From<&str> for Flags {
    /// Construct a Flags from a string, using JavaScript field names.
    ///
    /// See also: [`Flags::new`].
    #[inline]
    fn from(s: &str) -> Self {
        Self::new(s.chars().map(u32::from))
    }
}

impl fmt::Display for Flags {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        // Destrucutre so we don't forget to print a field if new ones are added.
        let Self {
            icase,
            multiline,
            dot_all,
            no_opt: _,
            unicode,
            unicode_sets,
        } = *self;
        if multiline {
            f.write_str("m")?;
        }
        if icase {
            f.write_str("i")?;
        }
        if dot_all {
            f.write_str("s")?;
        }
        if unicode {
            f.write_str("u")?;
        }
        if unicode_sets {
            f.write_str("v")?;
        }
        Ok(())
    }
}

/// Range is used to express the extent of a match, as indexes into the input
/// string.
pub type Range = core::ops::Range<usize>;

/// An iterator type which yields `Match`es found in a string.
pub type Matches<'r, 't> = exec::Matches<backends::DefaultExecutor<'r, 't>>;

/// An iterator type which yields `Match`es found in a string, supporting ASCII
/// only.
pub type AsciiMatches<'r, 't> = exec::Matches<backends::DefaultAsciiExecutor<'r, 't>>;

/// A Match represents a portion of a string which was found to match a Regex.
#[derive(Debug, Clone)]
pub struct Match {
    /// The total range of the match. Note this may be empty, if the regex
    /// matched an empty string.
    pub range: Range,

    /// The list of captures. This has length equal to the number of capturing
    /// groups in the regex. For each capture, if the value is None, that group
    /// did not match (for example, it was in a not-taken branch of an
    /// alternation). If the value is Some, the group did match with the
    /// enclosed range.
    pub captures: Vec<Option<Range>>,

    // A list of capture group names. This is either:
    //   - None, if there were no named capture groups.
    //   - A list of names with length `captures.len()`, corresponding to the
    //     capture group names in order. Groups without names have an empty string.
    // jlens-regress: the regex's own, shared by its matches.
    pub(crate) group_names: Option<Arc<[Box<str>]>>,
}

impl Match {
    /// jlens-regress: the names of the groups, none when no group has one.
    #[inline]
    fn names(&self) -> &[Box<str>] {
        self.group_names.as_deref().unwrap_or_default()
    }

    /// Access a group by index, using the convention of Python's group()
    /// function. Index 0 is the total match, index 1 is the first capture
    /// group.
    #[inline]
    pub fn group(&self, idx: usize) -> Option<Range> {
        if idx == 0 {
            Some(self.range.clone())
        } else if idx <= self.captures.len() {
            self.captures[idx - 1].clone()
        } else {
            None
        }
    }

    /// Access a named group by name.
    #[inline]
    pub fn named_group(&self, name: &str) -> Option<Range> {
        // Empty strings are used as sentinels to indicate unnamed group.
        if name.is_empty() {
            return None;
        }
        // jlens-regress: of groups with the same name, the one that took part in the match, as
        // `named_groups` gives it.
        self.names()
            .iter()
            .zip(&self.captures)
            .filter(|(s, _)| s.as_ref() == name)
            .find_map(|(_, r)| r.clone())
    }

    /// Return an iterator over the named groups of a Match.
    #[inline]
    pub fn named_groups(&self) -> NamedGroups<'_> {
        NamedGroups::new(self)
    }

    /// Returns the range over the starting and ending byte offsets of the match in the haystack.
    ///
    /// This is a convenience function to work around
    /// the fact that Range does not support Copy.
    #[inline]
    pub fn range(&self) -> Range {
        self.range.clone()
    }

    /// Returns the starting byte offset of the match in the haystack.
    #[inline]
    pub fn start(&self) -> usize {
        self.range.start
    }

    /// Returns the ending byte offset of the match in the haystack.
    #[inline]
    pub fn end(&self) -> usize {
        self.range.end
    }

    /// Returns the matched text as a string slice.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use regress::Regex;
    ///
    /// let re = Regex::new(r"\d+").unwrap();
    /// let text = "Price: $123";
    /// let m = re.find(text).unwrap();
    /// assert_eq!(m.as_str(text), "123");
    /// ```
    #[inline]
    pub fn as_str<'t>(&self, text: &'t str) -> &'t str {
        &text[self.range()]
    }

    /// Return an iterator over a Match. The first returned value is the total
    /// match, and subsequent values represent the capture groups.
    #[inline]
    pub fn groups(&self) -> Groups<'_> {
        Groups::new(self)
    }
}

/// An iterator over the capture groups of a [`Match`]
///
/// This struct is created by the [`groups`] method on [`Match`].
///
/// [`Match`]: ../struct.Match.html
/// [`groups`]: ../struct.Match.html#method.groups
#[derive(Clone)]
pub struct Groups<'m> {
    mat: &'m Match,

    // The next group index to return, where 0 references the total match.
    next_group_idx: usize,

    // The maximum group index to return, with a +1 for the implicit total match.
    // For example, in a regex with 1 capture group, this will be 2.
    max: usize,
}

impl<'m> Groups<'m> {
    #[inline]
    fn new(mat: &'m Match) -> Self {
        Self {
            mat,
            next_group_idx: 0,
            max: mat.captures.len() + 1, // +1 for the total match
        }
    }
}

impl Iterator for Groups<'_> {
    type Item = Option<Range>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let i = self.next_group_idx;
        if i < self.max {
            self.next_group_idx += 1;
            Some(self.mat.group(i))
        } else {
            None
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let size = self.max.saturating_sub(self.next_group_idx);
        (size, Some(size))
    }
}

impl<'m> ExactSizeIterator for Groups<'m> {}
impl<'m> FusedIterator for Groups<'m> {}

/// An iterator over the named capture groups of a [`Match`]
///
/// This struct is created by the [`named_groups`] method on [`Match`].
///
/// [`Match`]: ../struct.Match.html
/// [`named_groups`]: ../struct.Match.html#method.named_groups
#[derive(Clone)]
pub struct NamedGroups<'m> {
    mat: &'m Match,

    // The next group name index to return.
    // Note unlike `Groups` this does NOT include the implicit total match.
    // That is, group 0 is the first capture group, NOT the total match.
    next_group_idx: usize,
}

impl<'m> NamedGroups<'m> {
    #[inline]
    fn new(mat: &'m Match) -> Self {
        Self {
            mat,
            next_group_idx: 0,
        }
    }
}

impl<'m> Iterator for NamedGroups<'m> {
    type Item = (&'m str, Option<Range>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        // Increment next_group_idx until we find a non-empty name that we haven't seen yet.
        let names = self.mat.names();
        debug_assert!(self.next_group_idx <= names.len());
        let end = names.len();

        loop {
            let mut idx = self.next_group_idx;
            // Skip empty names
            while idx < end && names[idx].is_empty() {
                idx += 1;
            }
            if idx == end {
                return None;
            }

            let name = names[idx].as_ref();

            // Check if we've already returned this name (by looking backwards)
            let already_seen = names[..idx].iter().any(|n| n.as_ref() == name);

            if already_seen {
                // Skip this duplicate and continue to next
                self.next_group_idx = idx + 1;
                continue;
            }

            // This is the first occurrence of this name. Find the best range value.
            // Prefer a Some value over None when there are duplicate names.
            let mut best_range = self.mat.captures[idx].clone();
            for check_idx in (idx + 1)..end {
                if names[check_idx].as_ref() == name {
                    // Found a duplicate name. Prefer a Some value over None.
                    if best_range.is_none() && self.mat.captures[check_idx].is_some() {
                        best_range = self.mat.captures[check_idx].clone();
                        break; // Stop once we find a Some value
                    }
                }
            }

            self.next_group_idx = idx + 1;
            return Some((name, best_range));
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        // jlens-regress: a name given to several groups is returned once, and counted once.
        let size = self.clone().count();

        (size, Some(size))
    }
}

impl<'m> ExactSizeIterator for NamedGroups<'m> {}
impl<'m> FusedIterator for NamedGroups<'m> {}

/// A Regex is the compiled version of a pattern.
#[derive(Debug, Clone)]
pub struct Regex {
    cr: CompiledRegex,
}

impl From<CompiledRegex> for Regex {
    fn from(cr: CompiledRegex) -> Self {
        Self { cr }
    }
}

/// jlens-regress: the regex of `pattern`, or its error; neither means anything once `steps` has
/// stopped.
fn compile<I>(pattern: I, mut flags: Flags, steps: &Steps<'_>) -> Result<Regex, Error>
where
    I: Iterator<Item = u32> + Clone,
{
    // jlens-regress: `v` is Unicode mode too, with `u`'s syntax and matching (code points,
    // simple case folding), and its own classes on top.
    flags.unicode |= flags.unicode_sets;
    let mut ire = parse::try_parse_counting(pattern, flags, steps)?;
    if !flags.no_opt {
        optimizer::optimize_counting(&mut ire, steps);
    }
    let cr = emit::emit_counting(&ire, steps)?;
    Ok(Regex { cr })
}

impl Regex {
    /// Construct a regex by parsing `pattern` using the default flags.
    /// An Error may be returned if the syntax is invalid.
    /// Note that this is rather expensive; prefer to cache a Regex which is
    /// intended to be used more than once.
    pub fn new(pattern: &str) -> Result<Regex, Error> {
        Self::with_flags(pattern, Flags::default())
    }

    /// Construct a regex by parsing `pattern` with `flags`.
    /// An Error may be returned if the syntax is invalid.
    //
    /// Note it is preferable to cache a Regex which is intended to be used more
    /// than once, as the parse may be expensive.
    #[inline]
    pub fn with_flags<F>(pattern: &str, flags: F) -> Result<Regex, Error>
    where
        F: Into<Flags>,
    {
        Self::from_unicode(pattern.chars().map(u32::from), flags)
    }

    /// Construct a regex by parsing `pattern` with `flags`, where
    /// `pattern` is an iterator of `u32` Unicode codepoints.
    /// An Error may be returned if the syntax is invalid, or (jlens-regress) if a
    /// value is past U+10FFFF.
    /// This allows parsing regular expressions from exotic strings in
    /// other encodings, such as UTF-16 or UTF-32.
    pub fn from_unicode<I, F>(pattern: I, flags: F) -> Result<Regex, Error>
    where
        I: Iterator<Item = u32> + Clone,
        F: Into<Flags>,
    {
        compile(pattern, flags.into(), &Steps::new(&mut || false))
    }

    /// Compiles `pattern` with `flags`, as [`with_flags`](Regex::with_flags) does, and calls
    /// `interrupt` while it does, once for each
    /// [`INTERRUPT_INTERVAL`](crate::INTERRUPT_INTERVAL) steps: the characters it reads, the nodes
    /// it visits and the intervals of the classes it merges. When `interrupt` returns `true`, the
    /// compilation stops and returns [`Interrupted`](crate::Interrupted). How many times it is
    /// called depends on the pattern and the flags alone: never for most short patterns, a few times
    /// for one with a property closed over case (`/\p{L}/iu`).
    ///
    /// jlens-regress only; not in regress 0.12.0.
    ///
    ///  ```rust
    ///   use regress::Regex;
    ///   let pattern = r"\p{L}".repeat(10_000);
    ///   assert!(Regex::with_flags_interruptible(&pattern, "iu", || true).is_err());
    ///   let re = Regex::with_flags_interruptible(&pattern, "iu", || false).unwrap().unwrap();
    ///   assert!(re.find(&"é".repeat(10_000)).is_some());
    ///   // The syntax error of a pattern that compiles to its end.
    ///   assert!(Regex::with_flags_interruptible("(", "", || true).unwrap().is_err());
    ///   ```
    pub fn with_flags_interruptible<F, I>(
        pattern: &str,
        flags: F,
        mut interrupt: I,
    ) -> Result<Result<Regex, Error>, crate::Interrupted>
    where
        F: Into<Flags>,
        I: crate::Interrupt,
    {
        let mut interrupt = || interrupt.should_stop();
        let steps = Steps::new(&mut interrupt);
        let compiled = compile(pattern.chars().map(u32::from), flags.into(), &steps);
        if steps.stopped() {
            Err(crate::Interrupted)
        } else {
            Ok(compiled)
        }
    }

    /// Searches `text` to find the first match.
    pub fn find(&self, text: &str) -> Option<Match> {
        self.find_iter(text).next()
    }

    /// Searches `text`, returning an iterator over non-overlapping matches.
    /// Note that the resulting Iterator borrows both the regex `'r` and the
    /// input string as `'t`.
    #[inline]
    pub fn find_iter<'r, 't>(&'r self, text: &'t str) -> Matches<'r, 't> {
        self.find_from(text, 0)
    }

    /// Returns an iterator for matches found in 'text' starting at byte index
    /// `start`. Note this may be different from passing a sliced `text` in
    /// the case of lookbehind assertions.
    /// Example:
    ///
    ///  ```rust
    ///   use regress::Regex;
    ///   let text = "xyxy";
    ///   let re = Regex::new(r"(?<=x)y").unwrap();
    ///   let t1 = re.find(&text[1..]).unwrap().range();
    ///   assert!(t1 == (2..3));
    ///   let t2 = re.find_from(text, 1).next().unwrap().range();
    ///   assert!(t2 == (1..2));
    ///   ```
    ///
    /// # Panics
    ///
    /// Panics if `start` is not on a UTF-8 character boundary of `text`. An
    /// out-of-range `start` (`start > text.len()`) is not an error and yields an
    /// empty iterator, mirroring JavaScript's `lastIndex` semantics.
    #[inline]
    pub fn find_from<'r, 't>(&'r self, text: &'t str, start: usize) -> Matches<'r, 't> {
        assert!(
            start >= text.len() || text.is_char_boundary(start),
            "start index is not on a char boundary"
        );
        backends::find(self, text, start)
    }

    /// Searches `text` for the first match at or after byte index `start`, like
    /// `find_from(text, start).next()`, and calls `interrupt` while it backtracks (see
    /// [`INTERRUPT_INTERVAL`](crate::INTERRUPT_INTERVAL)). When `interrupt` returns `true`,
    /// the search stops and returns [`Interrupted`](crate::Interrupted).
    ///
    /// jlens-regress only; not in regress 0.12.0.
    ///
    /// # Panics
    ///
    /// Panics if `start` is not on a UTF-8 character boundary of `text`, as `find_from` does.
    ///
    ///  ```rust
    ///   use regress::Regex;
    ///   let re = Regex::new(r"^(a+)+$").unwrap();
    ///   let text = format!("{}!", "a".repeat(40));
    ///   assert!(re.find_from_interruptible(&text, 0, || true).is_err());
    ///   let m = re.find_from_interruptible("aaa", 0, || false).unwrap().unwrap();
    ///   assert_eq!(m.range(), 0..3);
    ///   ```
    pub fn find_from_interruptible<I: crate::Interrupt>(
        &self,
        text: &str,
        start: usize,
        interrupt: I,
    ) -> Result<Option<Match>, crate::Interrupted> {
        assert!(
            start >= text.len() || text.is_char_boundary(start),
            "start index is not on a char boundary"
        );
        let mut executor = classicalbacktrack::BacktrackExecutor::with_interrupt(
            &self.cr,
            text,
            crate::interrupt::Callback(interrupt),
        );
        first_match(&mut executor, start)
    }

    /// Searches `text` as [`find_from_interruptible`](Regex::find_from_interruptible) does, and
    /// returns as well the steps the search took, those after the last call of `interrupt`
    /// included. A search that ends within
    /// [`INTERRUPT_INTERVAL`](crate::INTERRUPT_INTERVAL) steps calls no interrupt, so a caller
    /// that makes many of them learns here what they take together.
    ///
    /// jlens-regress only; not in regress 0.12.0.
    ///
    /// # Panics
    ///
    /// Panics if `start` is not on a UTF-8 character boundary of `text`, as `find_from` does.
    ///
    ///  ```rust
    ///   use regress::Regex;
    ///   let re = Regex::new(r"^(a+)+$").unwrap();
    ///   let (found, few) = re.find_from_counted("a!", 0, || false);
    ///   assert!(found.unwrap().is_none());
    ///   let (_, many) = re.find_from_counted("aaaaaa!", 0, || false);
    ///   assert!(many > 10 * few);
    ///   ```
    pub fn find_from_counted<I: crate::Interrupt>(
        &self,
        text: &str,
        start: usize,
        mut interrupt: I,
    ) -> (Result<Option<Match>, crate::Interrupted>, u64) {
        assert!(
            start >= text.len() || text.is_char_boundary(start),
            "start index is not on a char boundary"
        );
        let asked = core::cell::Cell::new(0_u64);
        let mut counting = || {
            asked.set(asked.get() + 1);
            interrupt.should_stop()
        };
        // Behind a pointer: each type of interrupt has a backtracker of its own, some 60 KB of
        // WebAssembly, which these searches share with any other that gives one as they do.
        let counting: &mut dyn FnMut() -> bool = &mut counting;
        let mut executor = classicalbacktrack::BacktrackExecutor::with_interrupt(
            &self.cr,
            text,
            crate::interrupt::Callback(counting),
        );
        let found = first_match(&mut executor, start);
        let since = u64::from(executor.steps_since_asked());
        let steps = asked.get() * u64::from(crate::INTERRUPT_INTERVAL) + since;
        (found, steps)
    }

    /// The most lookarounds of the pattern one within another. A match recurses for each, and for
    /// nothing else: 0 for a pattern without lookarounds.
    ///
    /// jlens-regress only; not in regress 0.12.0.
    ///
    ///  ```rust
    ///   use regress::Regex;
    ///   assert_eq!(Regex::new(r"(?<year>\d+)(?=a)(?!b)").unwrap().lookaround_depth(), 1);
    ///   assert_eq!(Regex::new("(?=a(?<!b))").unwrap().lookaround_depth(), 2);
    ///   ```
    pub fn lookaround_depth(&self) -> usize {
        self.cr.lookaround_depth as usize
    }

    /// Returns a [`Searcher`] of `text`, which searches it as
    /// [`find_from_interruptible`](Regex::find_from_interruptible) does and keeps the
    /// backtracker's storage from one search to the next.
    ///
    /// jlens-regress only; not in regress 0.12.0.
    pub fn searcher<'r, 't>(&'r self, text: &'t str) -> Searcher<'r, 't> {
        Searcher {
            re: self,
            text,
            storage: None,
            max_stack: crate::MAX_BACKTRACK_STACK,
        }
    }
}

/// The searches of one text with one regex, which keep the backtracker's storage from one
/// search to the next instead of allocating it for each, as an iterator over the matches does,
/// while each search starts where its caller says and takes an interrupt of its own.
///
/// jlens-regress only; not in regress 0.12.0.
///
///  ```rust
///   use regress::{NoInterrupt, Regex};
///   let re = Regex::new(r"\w+").unwrap();
///   let mut searcher = re.searcher("one two");
///   let first = searcher.find_from(0, NoInterrupt).unwrap().unwrap();
///   assert_eq!(first.range(), 0..3);
///   let second = searcher.find_from(first.end(), || false).unwrap().unwrap();
///   assert_eq!(second.range(), 4..7);
///   ```
#[derive(Debug)]
pub struct Searcher<'r, 't> {
    re: &'r Regex,
    text: &'t str,
    storage: Option<classicalbacktrack::Storage<'t>>,
    max_stack: usize,
}

impl Searcher<'_, '_> {
    /// Sets the most entries the backtrack stack of each search holds: a search whose stack
    /// grows past it returns [`Interrupted`](crate::Interrupted) without asking its interrupt.
    /// The default is [`MAX_BACKTRACK_STACK`](crate::MAX_BACKTRACK_STACK), which the other
    /// searches keep. The stack takes 16 bytes an entry, 24 with `index-positions`, and grows
    /// as a loop iterates: `^(a|b)*$` takes about 5 entries for each character it matches.
    ///
    ///  ```rust
    ///   use regress::{Interrupted, NoInterrupt, Regex};
    ///   let re = Regex::new(r"^(a|b)*$").unwrap();
    ///   let text = "ab".repeat(1000);
    ///   let mut searcher = re.searcher(&text).max_backtrack_stack(1000);
    ///   assert_eq!(searcher.find_from(0, NoInterrupt).unwrap_err(), Interrupted);
    ///   let mut searcher = re.searcher(&text).max_backtrack_stack(100_000);
    ///   assert!(searcher.find_from(0, NoInterrupt).unwrap().is_some());
    ///   ```
    pub fn max_backtrack_stack(mut self, entries: usize) -> Self {
        self.max_stack = entries;
        self
    }

    /// Searches the text for the first match at or after byte index `start`, like
    /// [`Regex::find_from_interruptible`].
    ///
    /// # Panics
    ///
    /// Panics if `start` is not on a UTF-8 character boundary of the text, as `find_from` does.
    pub fn find_from<I: crate::Interrupt>(
        &mut self,
        start: usize,
        interrupt: I,
    ) -> Result<Option<Match>, crate::Interrupted> {
        use exec::MatchProducer;
        assert!(
            start >= self.text.len() || self.text.is_char_boundary(start),
            "start index is not on a char boundary"
        );
        let interrupt = crate::interrupt::Callback(interrupt);
        let mut executor = match self.storage.take() {
            Some(storage) => classicalbacktrack::BacktrackExecutor::with_storage(
                &self.re.cr,
                self.text,
                interrupt,
                storage,
            ),
            None => classicalbacktrack::BacktrackExecutor::with_interrupt(
                &self.re.cr,
                self.text,
                interrupt,
            ),
        };
        executor.set_max_stack(self.max_stack);
        let Some(pos) = executor.initial_position(start) else {
            self.storage = Some(executor.into_storage());
            return Ok(None);
        };
        let found = executor.next_match(pos, &mut None);
        if executor.interrupted() {
            return Err(crate::Interrupted);
        }
        self.storage = Some(executor.into_storage());
        Ok(found)
    }
}

/// jlens-regress: the first match of an interruptible search from offset `start`.
fn first_match<Input: indexing::InputIndexer, I: crate::Interrupt>(
    executor: &mut classicalbacktrack::BacktrackExecutor<'_, Input, crate::interrupt::Callback<I>>,
    start: usize,
) -> Result<Option<Match>, crate::Interrupted> {
    use exec::MatchProducer;
    let Some(pos) = executor.initial_position(start) else {
        return Ok(None);
    };
    let found = executor.next_match(pos, &mut None);
    if executor.interrupted() {
        Err(crate::Interrupted)
    } else {
        Ok(found)
    }
}

impl Regex {
    /// Searches `text` to find the first match.
    /// The input text is expected to be ascii-only: only ASCII case-folding is
    /// supported.
    pub fn find_ascii(&self, text: &str) -> Option<Match> {
        self.find_iter_ascii(text).next()
    }

    /// Searches `text`, returning an iterator over non-overlapping matches.
    /// The input text is expected to be ascii-only: only ASCII case-folding is
    /// supported.
    #[inline]
    pub fn find_iter_ascii<'r, 't>(&'r self, text: &'t str) -> AsciiMatches<'r, 't> {
        self.find_from_ascii(text, 0)
    }

    /// Returns an iterator for matches found in 'text' starting at byte index
    /// `start`. An out-of-range `start` yields an empty iterator.
    #[inline]
    pub fn find_from_ascii<'r, 't>(&'r self, text: &'t str, start: usize) -> AsciiMatches<'r, 't> {
        backends::find(self, text, start)
    }

    /// Returns an iterator for matches found in 'text' starting at index `start`.
    ///
    /// If `start` is the low surrogate of a surrogate pair, searching begins
    /// at the pair's high surrogate. A match found there is reported as
    /// starting at that high surrogate, which is one code unit before `start`.
    /// This follows established JavaScript engine behavior and the proposed
    /// correction to RegExpBuiltinExec in [TC39 issue #128].
    ///
    /// [TC39 issue #128]: https://github.com/tc39/ecma262/issues/128
    #[cfg(feature = "utf16")]
    pub fn find_from_utf16<'r, 't>(
        &'r self,
        text: &'t [u16],
        start: usize,
    ) -> exec::Matches<super::classicalbacktrack::BacktrackExecutor<'r, indexing::Utf16Input<'t>>>
    {
        let input = Utf16Input::new(text, self.cr.flags.unicode);
        exec::Matches::new(
            super::classicalbacktrack::BacktrackExecutor::new(
                input,
                MatchAttempter::new(&self.cr, input.left_end()),
            ),
            input.match_start(start),
        )
    }

    /// Returns an iterator for matches found in 'text' starting at index `start`.
    #[cfg(feature = "utf16")]
    pub fn find_from_ucs2<'r, 't>(
        &'r self,
        text: &'t [u16],
        start: usize,
    ) -> exec::Matches<super::classicalbacktrack::BacktrackExecutor<'r, indexing::Ucs2Input<'t>>>
    {
        let input = Ucs2Input::new(text, self.cr.flags.unicode);
        exec::Matches::new(
            super::classicalbacktrack::BacktrackExecutor::new(
                input,
                MatchAttempter::new(&self.cr, input.left_end()),
            ),
            start,
        )
    }

    /// Searches UTF-16 `text` for the first match at or after code unit index `start`, like
    /// `find_from_utf16(text, start).next()`, and calls `interrupt` while it backtracks, as
    /// [`find_from_interruptible`](Regex::find_from_interruptible) does. When `interrupt`
    /// returns `true`, the search stops and returns [`Interrupted`](crate::Interrupted).
    ///
    /// If `start` is the low surrogate of a surrogate pair, the search begins at the pair's
    /// high surrogate, as in `find_from_utf16`. An out-of-range `start` finds no match.
    ///
    /// jlens-regress only; not in regress 0.12.0.
    ///
    ///  ```rust
    ///   use regress::Regex;
    ///   let re = Regex::new(r"^(a+)+$").unwrap();
    ///   let text: Vec<u16> = format!("{}!", "a".repeat(40)).encode_utf16().collect();
    ///   assert!(re.find_from_utf16_interruptible(&text, 0, || true).is_err());
    ///   let text: Vec<u16> = "aaa".encode_utf16().collect();
    ///   let m = re.find_from_utf16_interruptible(&text, 0, || false).unwrap().unwrap();
    ///   assert_eq!(m.range(), 0..3);
    ///   ```
    #[cfg(feature = "utf16")]
    pub fn find_from_utf16_interruptible<I: crate::Interrupt>(
        &self,
        text: &[u16],
        start: usize,
        interrupt: I,
    ) -> Result<Option<Match>, crate::Interrupted> {
        let input = Utf16Input::new(text, self.cr.flags.unicode);
        let mut executor = classicalbacktrack::BacktrackExecutor::new(
            input,
            MatchAttempter::with_interrupt(
                &self.cr,
                input.left_end(),
                crate::interrupt::Callback(interrupt),
            ),
        );
        first_match(&mut executor, input.match_start(start))
    }

    /// Searches UCS-2 `text` for the first match at or after code unit index `start`, like
    /// `find_from_ucs2(text, start).next()`, and calls `interrupt` while it backtracks, as
    /// [`find_from_interruptible`](Regex::find_from_interruptible) does. When `interrupt`
    /// returns `true`, the search stops and returns [`Interrupted`](crate::Interrupted). An
    /// out-of-range `start` finds no match.
    ///
    /// jlens-regress only; not in regress 0.12.0.
    #[cfg(feature = "utf16")]
    pub fn find_from_ucs2_interruptible<I: crate::Interrupt>(
        &self,
        text: &[u16],
        start: usize,
        interrupt: I,
    ) -> Result<Option<Match>, crate::Interrupted> {
        let input = Ucs2Input::new(text, self.cr.flags.unicode);
        let mut executor = classicalbacktrack::BacktrackExecutor::new(
            input,
            MatchAttempter::with_interrupt(
                &self.cr,
                input.left_end(),
                crate::interrupt::Callback(interrupt),
            ),
        );
        first_match(&mut executor, start)
    }

    /// Replaces the first match of the regex in `text` with the replacement string.
    ///
    /// The replacement string may contain capture group references in the form `$1`, `$2`, etc.,
    /// where `$1` refers to the first capture group, `$2` to the second, and so on.
    /// `$0` refers to the entire match. Use `$$` to insert a literal `$`.
    ///
    /// If no match is found, the original text is returned unchanged.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use regress::Regex;
    ///
    /// let re = Regex::new(r"(\w+)\s+(\w+)").unwrap();
    /// let result = re.replace("hello world", "$2 $1");
    /// assert_eq!(result, "world hello");
    ///
    /// let re = Regex::new(r"(\d{4})-(\d{2})-(\d{2})").unwrap();
    /// let result = re.replace("2023-12-25", "$2/$3/$1");
    /// assert_eq!(result, "12/25/2023");
    /// ```
    pub fn replace(&self, text: &str, replacement: &str) -> String {
        match self.find(text) {
            Some(m) => {
                let mut result = String::with_capacity(text.len());
                result.push_str(&text[..m.start()]);
                self.expand_replacement(&m, text, replacement, &mut result);
                result.push_str(&text[m.end()..]);
                result
            }
            None => text.to_string(),
        }
    }

    /// Replaces all matches of the regex in `text` with the replacement string.
    ///
    /// The replacement string may contain capture group references in the form `$1`, `$2`, etc.,
    /// where `$1` refers to the first capture group, `$2` to the second, and so on.
    /// `$0` refers to the entire match. Use `$$` to insert a literal `$`.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use regress::Regex;
    ///
    /// let re = Regex::new(r"(\w+)\s+(\w+)").unwrap();
    /// let result = re.replace_all("hello world foo bar", "$2-$1");
    /// assert_eq!(result, "world-hello bar-foo");
    ///
    /// let re = Regex::new(r"\b(\w)(\w+)").unwrap();
    /// let result = re.replace_all("hello world", "$1.$2");
    /// assert_eq!(result, "h.ello w.orld");
    /// ```
    pub fn replace_all(&self, text: &str, replacement: &str) -> String {
        let mut result = String::with_capacity(text.len());
        let mut last_end = 0;

        for m in self.find_iter(text) {
            result.push_str(&text[last_end..m.start()]);
            self.expand_replacement(&m, text, replacement, &mut result);
            last_end = m.end();
        }

        result.push_str(&text[last_end..]);
        result
    }

    /// Replaces the first match of the regex in `text` using a closure.
    ///
    /// The closure receives a `&Match` and should return the replacement string.
    /// This is useful for dynamic replacements that depend on the match details.
    ///
    /// If no match is found, the original text is returned unchanged.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use regress::Regex;
    ///
    /// let re = Regex::new(r"\d+").unwrap();
    /// let text = "Price: $123";
    /// let result = re.replace_with(text, |m| {
    ///     let num: i32 = m.as_str(text).parse().unwrap();
    ///     format!("{}", num * 2)
    /// });
    /// assert_eq!(result, "Price: $246");
    /// ```
    pub fn replace_with<F>(&self, text: &str, replacement: F) -> String
    where
        F: FnOnce(&Match) -> String,
    {
        match self.find(text) {
            Some(m) => {
                let mut result = String::with_capacity(text.len());
                result.push_str(&text[..m.start()]);
                result.push_str(&replacement(&m));
                result.push_str(&text[m.end()..]);
                result
            }
            None => text.to_string(),
        }
    }

    /// Replaces all matches of the regex in `text` using a closure.
    ///
    /// The closure receives a `&Match` and should return the replacement string.
    /// This is useful for dynamic replacements that depend on the match details.
    ///
    /// # Examples
    ///
    /// ```rust
    /// use regress::Regex;
    ///
    /// let re = Regex::new(r"\d+").unwrap();
    /// let text = "Items: 5, 10, 15";
    /// let result = re.replace_all_with(text, |m| {
    ///     let num: i32 = m.as_str(text).parse().unwrap();
    ///     format!("[{}]", num * 10)
    /// });
    /// assert_eq!(result, "Items: [50], [100], [150]");
    /// ```
    pub fn replace_all_with<F>(&self, text: &str, replacement: F) -> String
    where
        F: Fn(&Match) -> String,
    {
        let mut result = String::with_capacity(text.len());
        let mut last_end = 0;

        for m in self.find_iter(text) {
            result.push_str(&text[last_end..m.start()]);
            result.push_str(&replacement(&m));
            last_end = m.end();
        }

        result.push_str(&text[last_end..]);
        result
    }

    /// Helper method to expand replacement strings with capture group substitutions.
    fn expand_replacement(&self, m: &Match, text: &str, replacement: &str, output: &mut String) {
        let mut chars = replacement.chars().peekable();

        while let Some(ch) = chars.next() {
            if ch == '$' {
                match chars.peek() {
                    Some('$') => {
                        // $$ -> literal $
                        chars.next();
                        output.push('$');
                    }
                    Some(&digit) if digit.is_ascii_digit() => {
                        // Parse the group number
                        let mut group_num = 0;
                        while let Some(&digit) = chars.peek() {
                            if digit.is_ascii_digit() {
                                chars.next();
                                group_num = group_num * 10 + (digit as u32 - '0' as u32) as usize;
                                // Limit to reasonable group numbers to avoid overflow
                                if group_num > MAX_CAPTURE_GROUPS {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }

                        // Get the matched text for this group
                        if let Some(range) = m.group(group_num) {
                            output.push_str(&text[range]);
                        }
                        // If group doesn't exist or didn't match, add nothing
                    }
                    Some('{') => {
                        // Handle ${name} syntax for named groups
                        chars.next(); // consume '{'
                        let mut name = String::new();
                        let mut found_closing_brace = false;

                        for ch in chars.by_ref() {
                            if ch == '}' {
                                found_closing_brace = true;
                                break;
                            }
                            name.push(ch);
                        }

                        if found_closing_brace {
                            if let Some(range) = m.named_group(&name) {
                                output.push_str(&text[range]);
                            }
                        } else {
                            // Malformed ${...}, treat as literal
                            output.push_str("${");
                            output.push_str(&name);
                        }
                    }
                    _ => {
                        // Just a $ at end or followed by non-digit
                        output.push('$');
                    }
                }
            } else {
                output.push(ch);
            }
        }
    }
}

impl FromStr for Regex {
    type Err = Error;

    /// Attempts to parse a string into a regular expression
    #[inline]
    fn from_str(s: &str) -> Result<Self, Error> {
        Self::new(s)
    }
}

// Pattern trait implementation for str::find, str::contains, etc.
#[cfg(feature = "pattern")]
mod pattern_impl {
    use super::*;
    use core::str::pattern::{Pattern, SearchStep, Searcher};

    /// A forward searcher for a regex pattern.
    ///
    /// Only forward searching is supported: methods like `rsplit` or
    /// `ends_with`, which need a `ReverseSearcher`, do not accept a `&Regex`.
    #[derive(Debug)]
    pub struct RegexSearcher<'r, 't> {
        haystack: &'t str,
        it: Matches<'r, 't>,
        // End of the last step returned; the next step starts here.
        last_step_end: usize,
        // A match found after a gap, returned on the step after the gap's Reject.
        next_match: Option<(usize, usize)>,
    }

    // SAFETY: every step is adjacent to the previous one, starting at 0 and
    // ending at haystack.len(), so the steps tile the haystack in order.
    // Every endpoint is 0, haystack.len(), or a bound of a match from `it`,
    // which searches this haystack and so returns char-boundary positions.
    // next_match and next_reject are the provided methods.
    unsafe impl<'r, 't> Searcher<'t> for RegexSearcher<'r, 't> {
        fn haystack(&self) -> &'t str {
            self.haystack
        }

        fn next(&mut self) -> SearchStep {
            if let Some((s, e)) = self.next_match.take() {
                self.last_step_end = e;
                return SearchStep::Match(s, e);
            }
            match self.it.next() {
                None => {
                    let len = self.haystack.len();
                    if self.last_step_end < len {
                        let last = self.last_step_end;
                        self.last_step_end = len;
                        SearchStep::Reject(last, len)
                    } else {
                        SearchStep::Done
                    }
                }
                Some(m) => {
                    let (s, e) = (m.start(), m.end());
                    if s == self.last_step_end {
                        self.last_step_end = e;
                        SearchStep::Match(s, e)
                    } else {
                        self.next_match = Some((s, e));
                        let last = self.last_step_end;
                        self.last_step_end = s;
                        SearchStep::Reject(last, s)
                    }
                }
            }
        }
    }

    // SAFETY: the searcher stores `haystack` unchanged and
    // `Searcher::haystack` returns it, as `into_searcher` requires.
    unsafe impl<'r> Pattern for &'r Regex {
        type Searcher<'a> = RegexSearcher<'r, 'a>;

        fn into_searcher(self, haystack: &str) -> Self::Searcher<'_> {
            RegexSearcher {
                haystack,
                it: self.find_iter(haystack),
                last_step_end: 0,
                next_match: None,
            }
        }
    }
}

#[cfg(feature = "pattern")]
pub use pattern_impl::*;

// Support for using regress with different regex backends.
// Currently there is only the classical backtracking, and PikeVM.
#[doc(hidden)]
pub mod backends {
    use super::Regex;
    use super::exec;
    use super::indexing;
    pub use crate::emit::emit;
    pub use crate::optimizer::optimize;
    pub use crate::parse::try_parse;

    /// An Executor using the classical backtracking algorithm.
    pub type BacktrackExecutor<'r, 't> =
        super::classicalbacktrack::BacktrackExecutor<'r, indexing::Utf8Input<'t>>;

    /// A Executor using the PikeVM executor.
    #[cfg(feature = "backend-pikevm")]
    pub type PikeVMExecutor<'r, 't> = super::pikevm::PikeVMExecutor<'r, indexing::Utf8Input<'t>>;

    /// An alias type to the default Executor.
    pub type DefaultExecutor<'r, 't> = BacktrackExecutor<'r, 't>;

    /// An alias type to the default executor's ASCII form.
    pub type DefaultAsciiExecutor<'r, 't> =
        <DefaultExecutor<'r, 't> as exec::Executor<'r, 't>>::AsAscii;

    /// Searches `text`, returning an iterator over non-overlapping matches.
    pub fn find<'r, 't, Executor: exec::Executor<'r, 't>>(
        re: &'r Regex,
        text: &'t str,
        start: usize,
    ) -> exec::Matches<Executor> {
        exec::Matches::new(Executor::new(&re.cr, text), start)
    }

    /// Searches `text`, returning an iterator over non-overlapping matches.
    /// This is a convenience method to avoid E0223.
    pub fn find_ascii<'r, 't, Executor: exec::Executor<'r, 't>>(
        re: &'r Regex,
        text: &'t str,
        start: usize,
    ) -> exec::Matches<Executor::AsAscii> {
        find::<Executor::AsAscii>(re, text, start)
    }
}

/// Escapes all special regex characters in a string to make it a literal match.
///
/// This function takes a string and returns a new string with all special
/// regex characters escaped with backslashes, so the resulting string can be
/// used as a literal pattern in a regular expression.
///
/// # Example
///
/// ```
/// use regress::escape;
///
/// let escaped = escape("Hello. How are you?");
/// assert_eq!(escaped, "Hello\\. How are you\\?");
///
/// let escaped = escape("$100 + tax (15%)");
/// assert_eq!(escaped, "\\$100 \\+ tax \\(15%\\)");
/// ```
pub fn escape(text: &str) -> String {
    let mut result = String::with_capacity(text.len());

    for c in text.chars() {
        match c {
            // Characters that have special meaning in regex and need escaping
            '\\' | '^' | '$' | '.' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}' => {
                result.push('\\');
                result.push(c);
            }
            // All other characters are literal
            _ => result.push(c),
        }
    }

    result
}

/// jlens-regress: a compilation that stops at each of its steps.
#[cfg(test)]
mod interrupted_compilations {
    use super::{Flags, compile};
    use crate::interrupt::Steps;

    #[test]
    fn any_step_stops_the_compilation() {
        let patterns = [
            (r"^\w+@(\d{2,3}|[^a-c]*?)\.\u{2}[\]\x41-z]$", ""),
            (r"(?<y>\d{4})-(?<m>\d\d)|(?<y>b)\k<y>\1", "i"),
            (r"(?<=(a)b|c)(?<!d)(?=e(?!f))(?i:g|(?-i:h))", "m"),
            (r"(?:(?:(?:ab)c){3}x{0}[a-z]{2}){5}", ""),
            (
                r"[\W\s][^\S\D]\p{Lu}\P{sc=Greek}\u{1F600}\uD83D\uDE00",
                "iu",
            ),
            (r"[[\p{L}--[a-z]]&&[^\P{Lu}x]][\q{ab|c|}\d]", "iv"),
            (
                r"\p{Emoji_Keycap_Sequence}[\p{Emoji_Keycap_Sequence}--\q{0}]",
                "v",
            ),
            ("a|b|c|(d|e|f)|", ""),
            (r"(a", ""),
            (r"[a-", "u"),
            (r"\p{Nothing}", "u"),
            (r"(?<n>a)(?<n>b)", ""),
        ];
        for (pattern, flags) in patterns {
            let compile = |stop_at: u32| {
                let mut asked = 0;
                let mut interrupt = || {
                    asked += 1;
                    asked == stop_at
                };
                let steps = Steps::every(1, &mut interrupt);
                let compiled = compile(pattern.chars().map(u32::from), Flags::from(flags), &steps);
                let stopped = steps.stopped();
                (compiled.map(|re| format!("{re:?}")), stopped, asked)
            };
            let (whole, stopped, all) = compile(0);
            assert!(!stopped);
            assert_eq!(compile(0), (whole, false, all), "/{pattern}/{flags}");
            // Every step while they are few, then some of them: a property has hundreds.
            let mut stop_at = 1;
            while stop_at <= all {
                let (_, stopped, asked) = compile(stop_at);
                assert!(stopped, "/{pattern}/{flags} at {stop_at} of {all}");
                assert_eq!(asked, stop_at, "/{pattern}/{flags}: asked after it stopped");
                stop_at += 1 + stop_at / 500;
            }
        }
    }
}
