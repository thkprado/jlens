//! The strings of an evaluation: a text, or two strings joined by `&` and not yet read.
//!
//! A loop that grows a string with `&`, such as `$reduce(strs, function($a, $b){ $a & $b })`,
//! copied the whole string at each step, so that its time grew with the square of its length. A
//! long result of `&` is now a [`Joined`] node, which holds both sides and makes their text the
//! first time something reads it, once. Nothing appends in place: the left side of `&` in such a
//! loop is never the only reference to its string, since the lambda's frame still holds `$a`
//! while its body reads it.

use std::cell::{Cell, OnceCell, RefCell};
use std::fmt;
use std::ops::Deref;
use std::rc::Rc;

/// Below this length, `&` copies both sides into one text, as a node would cost more than the
/// copy it saves. A joined string is never shorter.
pub(crate) const JOIN_MIN: usize = 256;

/// The bytes of a string read or copied that an evaluation counts as one visit (0.39 #14, #41),
/// about as long as a visit of an item takes.
pub(crate) const BYTES_PER_VISIT: usize = 16;

thread_local! {
    /// The bytes copied on this thread by the joined strings read, since it started, wrapping.
    /// A string is read wherever its text is needed, out of an evaluation's sight, so the
    /// evaluation counts these as visits at its next step (0.39 #14).
    static COPIED: Cell<u64> = const { Cell::new(0) };
}

/// The bytes the joined strings read on this thread have copied, wrapping: the difference of
/// two readings is what was copied between them.
pub(crate) fn copied() -> u64 {
    COPIED.with(Cell::get)
}

/// Adds `bytes` read outside a step, out of an evaluation's sight, to those the evaluation
/// counts at its next step, as a joined string's read.
pub(crate) fn read(bytes: usize) {
    COPIED.with(|copied| copied.set(copied.get().wrapping_add(bytes as u64)));
}

/// A string value.
#[derive(Clone)]
pub(crate) enum Text {
    /// A text.
    Flat(Rc<str>),
    /// Two strings joined by `&`, made into a text when read.
    Joined(Rc<Joined>),
}

/// Two strings joined by `&`.
pub(crate) struct Joined {
    /// The length of the text in bytes.
    len: usize,
    /// Both sides, until the text is made.
    parts: RefCell<Option<(Text, Text)>>,
    /// The text, once read.
    text: OnceCell<Rc<str>>,
    /// The first characters, once an audit has captured them: the next string a loop appends
    /// to holds this one on its left, and reading its prefix walked down every string the loop
    /// made before, which made an audit of the loop quadratic (0.39 #43).
    head: OnceCell<Box<Head>>,
}

/// The first characters of a string joined by `&`, as [`Text::prefix`] read them.
struct Head {
    /// The characters asked for.
    max: usize,
    /// The first `max` characters, or the whole text when it is shorter.
    text: Rc<str>,
    /// Whether more characters follow.
    more: bool,
}

impl Text {
    /// The two strings one after the other: `left` and `right` themselves, without a copy, when
    /// the result is long.
    pub(crate) fn join(left: Text, right: Text) -> Text {
        let len = left.len() + right.len();
        if right.is_empty() {
            return left;
        }
        if left.is_empty() {
            return right;
        }
        if len < JOIN_MIN {
            return Text::Flat(concat(&left, &right).into());
        }
        // A short side goes into the short text next to it, which a loop that adds short pieces
        // to one side meets at each step, so that it keeps a node for each `JOIN_MIN` bytes
        // instead of one for each piece: (a & b) & c is a & (b & c).
        if right.len() < JOIN_MIN
            && let Text::Joined(j) = &left
            && let Some((a, Text::Flat(b))) = &*j.parts.borrow()
            && b.len() + right.len() < JOIN_MIN
        {
            return Joined::node(len, a.clone(), Text::Flat(concat(b, &right).into()));
        }
        if left.len() < JOIN_MIN
            && let Text::Joined(j) = &right
            && let Some((Text::Flat(c), d)) = &*j.parts.borrow()
            && left.len() + c.len() < JOIN_MIN
        {
            return Joined::node(len, Text::Flat(concat(&left, c).into()), d.clone());
        }
        Joined::node(len, left, right)
    }

    /// The length in bytes, without making the text.
    pub(crate) fn len(&self) -> usize {
        match self {
            Text::Flat(s) => s.len(),
            Text::Joined(j) => j.len,
        }
    }

    /// Whether the string is empty, without making the text.
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The text, as a shared string of its own.
    pub(crate) fn into_rc(self) -> Rc<str> {
        match self {
            Text::Flat(s) => s,
            Text::Joined(j) => j.text().clone(),
        }
    }

    /// The first `max` characters, and whether more follow, read without making the text of a
    /// rope: an audit's capture keeps only a prefix, and making the text would count a read
    /// that the evaluation without the audit may never make (0.39 #14).
    ///
    /// The ropes it walks down to the first characters keep them, so that a loop that appends
    /// to a string, whose next string holds this one on its left, is audited in linear time
    /// (0.39 #43). A prefix costs what it keeps and the nodes on the way to it, those down to
    /// the first characters only the first time.
    pub(crate) fn prefix(&self, max: usize) -> (String, bool) {
        if let Text::Flat(s) = self
            && s.len() <= max
        {
            return (s.to_string(), false);
        }
        let mut out = String::new();
        let mut taken = 0;
        let mut stack = vec![self.clone()];
        // The ropes entered before any character was taken: they begin with the prefix too.
        let mut first: Vec<Rc<Joined>> = Vec::new();
        // The prefix kept by the first of them that kept one, when it is the whole prefix: those
        // entered share it rather than each keeping a copy.
        let mut kept: Option<Rc<str>> = None;
        let more = 'walk: loop {
            let Some(part) = stack.pop() else {
                break false;
            };
            let (text, cut): (&str, bool) = match &part {
                Text::Flat(s) => (s, false),
                Text::Joined(j) => match (j.text.get(), j.head(max)) {
                    (Some(text), _) => (text, false),
                    // Exactly `max` characters when more follow, all of which are taken.
                    (None, Some(head)) => {
                        if head.more && out.is_empty() {
                            kept = Some(head.text.clone());
                        }
                        (&head.text, head.more)
                    }
                    (None, None) => {
                        if out.is_empty() {
                            first.push(j.clone());
                        }
                        if let Some((left, right)) = &*j.parts.borrow() {
                            stack.push(right.clone());
                            stack.push(left.clone());
                        }
                        continue;
                    }
                },
            };
            for (at, _) in text.char_indices() {
                if taken == max {
                    out.push_str(&text[..at]);
                    break 'walk true;
                }
                taken += 1;
            }
            out.push_str(text);
            if cut {
                break true;
            }
        };
        if !first.is_empty() {
            let text = kept.unwrap_or_else(|| out.as_str().into());
            // One that ended before the prefix did holds less than it: it is read again.
            for j in first.into_iter().filter(|j| j.len >= out.len()) {
                let _ = j.head.set(Box::new(Head {
                    max,
                    text: text.clone(),
                    more: j.len > out.len(),
                }));
            }
        }
        (out, more)
    }

    /// Whether the string is two joined by `&`, whose text is made when it is read.
    pub(crate) fn is_joined(&self) -> bool {
        matches!(self, Text::Joined(_))
    }

    /// Whether the string is two joined by `&` whose text is not made yet, which reading it
    /// copies.
    #[cfg(test)]
    pub(crate) fn is_unmade(&self) -> bool {
        matches!(self, Text::Joined(j) if j.text.get().is_none())
    }

    /// Appends the text to `out` without making the text of a rope, whose parts are copied
    /// where they are: a copy, where making it and then appending it took two (0.39 #41).
    pub(crate) fn push_to(&self, out: &mut String) {
        match self {
            Text::Flat(s) => out.push_str(s),
            Text::Joined(j) => match j.text.get() {
                Some(text) => out.push_str(text),
                None => j.push_parts(out),
            },
        }
    }

    /// Whether both are the same text in memory.
    pub(crate) fn ptr_eq(&self, other: &Text) -> bool {
        match (self, other) {
            (Text::Flat(a), Text::Flat(b)) => Rc::ptr_eq(a, b),
            (Text::Joined(a), Text::Joined(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

fn concat(left: &str, right: &str) -> String {
    let mut text = String::with_capacity(left.len() + right.len());
    text.push_str(left);
    text.push_str(right);
    text
}

impl Joined {
    fn node(len: usize, left: Text, right: Text) -> Text {
        Text::Joined(Rc::new(Joined {
            len,
            parts: RefCell::new(Some((left, right))),
            text: OnceCell::new(),
            head: OnceCell::new(),
        }))
    }

    /// The first `max` characters kept for this string, if an audit asked for that many.
    fn head(&self, max: usize) -> Option<&Head> {
        self.head
            .get()
            .map(|head| &**head)
            .filter(|head| head.max == max)
    }

    #[inline(never)]
    fn text(&self) -> &Rc<str> {
        if let Some(text) = self.text.get() {
            return text;
        }
        let mut out = String::with_capacity(self.len);
        self.push_parts(&mut out);
        // The parts are no longer needed: a loop that reads each string it grows would
        // otherwise keep every one of them.
        drop(self.parts.borrow_mut().take());
        COPIED.with(|copied| copied.set(copied.get().wrapping_add(self.len as u64)));
        self.text.get_or_init(|| out.into())
    }

    /// Appends the text of both parts to `out`, reading the text of those made.
    fn push_parts(&self, out: &mut String) {
        // Joined strings nest as deep as the loop that made them ran, so the walk keeps its own
        // stack, right side below the left.
        let mut stack: Vec<Text> = Vec::new();
        if let Some((left, right)) = &*self.parts.borrow() {
            stack.push(right.clone());
            stack.push(left.clone());
        }
        while let Some(part) = stack.pop() {
            match part {
                Text::Flat(s) => out.push_str(&s),
                Text::Joined(j) => {
                    if let Some(text) = j.text.get() {
                        out.push_str(text);
                    } else if let Some((left, right)) = &*j.parts.borrow() {
                        stack.push(right.clone());
                        stack.push(left.clone());
                    }
                }
            }
        }
    }
}

/// Puts back the count of bytes copied on this thread when dropped: an evaluation that a host
/// function runs counts its own reads, which the evaluation that called the function would
/// otherwise count again at its next step (0.39 #41).
pub(crate) struct CopiedRestored(u64);

impl CopiedRestored {
    /// Keeps the count as it is now.
    pub(crate) fn new() -> CopiedRestored {
        CopiedRestored(copied())
    }
}

impl Drop for CopiedRestored {
    fn drop(&mut self) {
        COPIED.with(|copied| copied.set(self.0));
    }
}

impl Drop for Joined {
    /// Without a recursion as deep as the nodes, which a long loop would make overflow the stack.
    #[inline(never)]
    fn drop(&mut self) {
        let Some((left, right)) = self.parts.get_mut().take() else {
            return;
        };
        let mut stack = vec![left, right];
        while let Some(part) = stack.pop() {
            if let Text::Joined(j) = part
                && let Ok(mut j) = Rc::try_unwrap(j)
                && let Some((left, right)) = j.parts.get_mut().take()
            {
                stack.push(left);
                stack.push(right);
            }
        }
    }
}

impl Deref for Text {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        match self {
            Text::Flat(s) => s,
            Text::Joined(j) => j.text(),
        }
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        self
    }
}

impl std::borrow::Borrow<str> for Text {
    fn borrow(&self) -> &str {
        self
    }
}

impl PartialEq for Text {
    // With `#[inline]` it stayed a call where `$distinct` compares strings: 1.75 ms, not 0.81,
    // for the 100,000 strings of `bytes_eq`.
    #[inline(always)]
    fn eq(&self, other: &Text) -> bool {
        match (self, other) {
            (Text::Flat(a), Text::Flat(b)) => bytes_eq(a.as_bytes(), b.as_bytes()),
            _ => {
                self.len() == other.len()
                    && (self.ptr_eq(other) || bytes_eq(self.as_bytes(), other.as_bytes()))
            }
        }
    }
}

/// Up to this length, two strings are compared byte by byte in place.
const SHORT: usize = 16;

/// Whether two strings hold the same bytes. `==` on slices calls `memcmp`, which costs more than
/// the comparison itself on short strings: `$distinct` over 100,000 strings of two bytes, eight
/// values, took 2.73 ms through it against a `Document`, and takes 0.81 ms with short strings
/// compared here.
#[inline]
fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len()
        && if a.len() <= SHORT {
            a.iter().zip(b).all(|(x, y)| x == y)
        } else {
            a == b
        }
}

impl Eq for Text {}

impl fmt::Debug for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&**self, f)
    }
}

impl From<Rc<str>> for Text {
    fn from(s: Rc<str>) -> Text {
        Text::Flat(s)
    }
}

impl From<&Rc<str>> for Text {
    fn from(s: &Rc<str>) -> Text {
        Text::Flat(s.clone())
    }
}

impl From<&str> for Text {
    fn from(s: &str) -> Text {
        Text::Flat(s.into())
    }
}

impl From<String> for Text {
    fn from(s: String) -> Text {
        Text::Flat(s.into())
    }
}

impl From<&String> for Text {
    fn from(s: &String) -> Text {
        Text::Flat(s.as_str().into())
    }
}

impl From<Box<str>> for Text {
    fn from(s: Box<str>) -> Text {
        Text::Flat(s.into())
    }
}

impl From<std::borrow::Cow<'_, str>> for Text {
    fn from(s: std::borrow::Cow<'_, str>) -> Text {
        Text::Flat(s.into())
    }
}

impl Default for Text {
    fn default() -> Text {
        Text::Flat(Rc::default())
    }
}

impl From<char> for Text {
    fn from(c: char) -> Text {
        Text::Flat(c.to_string().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(s: &str) -> Text {
        Text::from(s)
    }

    #[test]
    fn a_string_stays_two_words() {
        assert_eq!(size_of::<Text>(), size_of::<Rc<str>>());
        assert_eq!(size_of::<crate::value::Value<'_>>(), 3 * size_of::<usize>());
        // The word-wide tag keeps its niche: neither wraps the value in a word more.
        assert_eq!(
            size_of::<Option<crate::value::Value<'_>>>(),
            3 * size_of::<usize>()
        );
        assert_eq!(
            size_of::<crate::error::Result<crate::value::Value<'_>>>(),
            3 * size_of::<usize>()
        );
    }

    #[test]
    fn joined_strings_read_as_their_text() {
        let long = "é".repeat(200);
        let joined = Text::join(flat(&long), flat("ab"));
        assert!(matches!(joined, Text::Joined(_)));
        assert_eq!(joined.len(), 402);
        assert_eq!(&*joined, format!("{long}ab"));
        let short = Text::join(flat("ab"), flat("cd"));
        assert!(matches!(short, Text::Flat(_)));
        assert_eq!(&*short, "abcd");
        assert!(Text::join(flat(""), joined.clone()).ptr_eq(&joined));
        assert!(Text::join(joined.clone(), flat("")).ptr_eq(&joined));
    }

    #[test]
    fn strings_equal_by_their_bytes_on_both_sides_of_short() {
        for len in [0, 1, SHORT - 1, SHORT, SHORT + 1, 300] {
            let s = "a".repeat(len);
            assert_eq!(flat(&s), flat(&s.clone()), "{len}");
            for at in [0, len / 2, len.saturating_sub(1)]
                .into_iter()
                .filter(|_| len > 0)
            {
                let mut other = s.clone().into_bytes();
                other[at] = b'b';
                let other = String::from_utf8(other).unwrap();
                assert_ne!(flat(&s), flat(&other), "{len} at {at}");
            }
            assert_ne!(flat(&s), flat(&format!("{s}a")), "{len}");
        }
        let long = "x".repeat(JOIN_MIN);
        let joined = Text::join(flat(&long), flat("ab"));
        assert_eq!(joined, flat(&format!("{long}ab")));
        assert_eq!(flat(&format!("{long}ab")), joined);
        assert_ne!(joined, flat(&format!("{long}ac")));
    }

    /// The nodes of a string, and the length of its longest flat part.
    fn nodes(text: &Text) -> (usize, usize) {
        let (mut nodes, mut longest) = (0, 0);
        let mut stack = vec![text.clone()];
        while let Some(part) = stack.pop() {
            match part {
                Text::Flat(s) => longest = longest.max(s.len()),
                Text::Joined(j) => {
                    nodes += 1;
                    if let Some((left, right)) = &*j.parts.borrow() {
                        stack.push(left.clone());
                        stack.push(right.clone());
                    }
                }
            }
        }
        (nodes, longest)
    }

    #[test]
    fn short_pieces_take_a_node_for_each_few_hundred_bytes() {
        let start = Text::from("x".repeat(JOIN_MIN));
        let (mut left, mut right) = (start.clone(), start.clone());
        let mut model = String::new();
        for i in 0..10_000 {
            let piece = Text::from(["a", "é", "😀"][i % 3]);
            model.push_str(&piece);
            left = Text::join(left, piece.clone());
            right = Text::join(piece, right);
        }
        for text in [&left, &right] {
            let (nodes, longest) = nodes(text);
            assert!(nodes <= 2 * model.len() / JOIN_MIN + 2, "{nodes}");
            assert!(longest <= JOIN_MIN);
        }
        assert_eq!(&*left, format!("{start}{model}"));
        let reversed: String = model.chars().rev().collect();
        assert_eq!(&*right, format!("{reversed}{start}"));
    }

    #[test]
    fn a_prefix_is_read_without_making_the_text() {
        let long = "é".repeat(200);
        let joined = Text::join(Text::join(flat(&long), flat("ab")), flat(&long));
        let model = format!("{long}ab{long}");
        let chars = model.chars().count();
        for max in [0, 1, 199, 200, 201, 202, 300, chars - 1, chars, chars + 1] {
            let (prefix, more) = joined.prefix(max);
            let expected: String = model.chars().take(max).collect();
            assert_eq!(prefix, expected, "{max}");
            assert_eq!(more, max < chars, "{max}");
        }
        let Text::Joined(j) = &joined else {
            panic!("a rope")
        };
        assert!(j.text.get().is_none());
        let before = copied();
        assert_eq!(&*joined, model);
        assert_eq!(copied() - before, model.len() as u64);
        // Once made, the text is read as it is.
        assert_eq!(joined.prefix(2), ("éé".to_owned(), true));
    }

    /// The first characters of a string that a loop appends to are read once (0.39 #43).
    #[test]
    fn a_prefix_is_kept_by_the_ropes_it_starts() {
        let pieces = ["a", "é", "b", "😀", "c", "d"].map(|c| c.repeat(JOIN_MIN));
        let all = pieces.iter().map(|p| p.chars().count()).sum::<usize>();
        let maxes = [
            0,
            1,
            JOIN_MIN - 1,
            JOIN_MIN,
            JOIN_MIN + 1,
            3 * JOIN_MIN,
            all - 1,
            all,
            all + 1,
        ];
        for max in maxes {
            let mut model = String::new();
            let mut text = Text::default();
            for piece in &pieces {
                model.push_str(piece);
                text = Text::join(text, Text::from(piece.as_str()));
                let chars = model.chars().count();
                let expected = (model.chars().take(max).collect::<String>(), max < chars);
                // The second time from what the first kept.
                assert_eq!(text.prefix(max), expected, "{max} {chars}");
                assert_eq!(text.prefix(max), expected, "{max} {chars}");
            }
            // Each string on the left side keeps the prefix it begins with, and those that hold
            // more than it share one copy.
            let mut node = text.clone();
            let mut shared: Option<Rc<str>> = None;
            while let Text::Joined(j) = node {
                let head = j.head(max).expect("a head");
                if head.more {
                    assert!(shared.as_ref().is_none_or(|s| Rc::ptr_eq(s, &head.text)));
                    shared = Some(head.text.clone());
                }
                node = j.parts.borrow().as_ref().unwrap().0.clone();
            }
            assert!(text.is_unmade());
        }
        // Read for the first time, a rope keeps the prefix where its left side begins with all
        // of it; one that ends before it does not.
        let text = pieces.iter().fold(Text::default(), |text, piece| {
            Text::join(text, Text::from(piece.as_str()))
        });
        let max = 3 * JOIN_MIN;
        let expected: String = pieces[..3].concat();
        assert_eq!(text.prefix(max), (expected.clone(), true));
        let mut lefts = Vec::new();
        let mut node = text.clone();
        while let Text::Joined(j) = node {
            node = j.parts.borrow().as_ref().unwrap().0.clone();
            lefts.push(j);
        }
        let heads: Vec<_> = lefts
            .iter()
            .map(|j| j.head(max).map(|h| (h.text.len(), h.more)))
            .collect();
        let len = expected.len();
        assert_eq!(
            heads,
            [
                Some((len, true)),
                Some((len, true)),
                Some((len, true)),
                Some((len, false)),
                None
            ]
        );
        assert_eq!(text.prefix(max), (expected, true));
        // A head kept for another `max` is not read for this one.
        assert_eq!(text.prefix(1), ("a".to_owned(), true));
    }

    #[test]
    fn a_deep_chain_is_read_and_dropped_without_recursion() {
        // Pieces too long to fold, both ways round, and read halfway, which drops the parts
        // read.
        let piece = Text::from("x".repeat(JOIN_MIN));
        let mark = Text::from("y".repeat(JOIN_MIN));
        let mut left = piece.clone();
        let mut right = piece.clone();
        let mut middle = None;
        for i in 0..100_000 {
            let piece = if i % 10 == 0 { &mark } else { &piece };
            left = Text::join(left, piece.clone());
            right = Text::join(piece.clone(), right);
            if i == 50_000 {
                assert_eq!(left.len(), JOIN_MIN * 50_002);
                assert!(left.ends_with('y'));
                middle = Some(left.clone());
            }
        }
        assert_eq!(nodes(&left).0, 100_000 - 50_000);
        assert_eq!(nodes(&right).0, 100_000);
        assert_eq!(left.len(), JOIN_MIN * 100_001);
        assert_eq!(left.len(), right.len());
        assert!(left[JOIN_MIN * 99_991..].starts_with('y'));
        assert!(right[..JOIN_MIN * 10].ends_with('y'));
        assert!(middle.unwrap().ends_with('y'));
    }
}
