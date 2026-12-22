//! The text of an expression as an audit shows it.

use super::cut;
use crate::ast::Span;

/// An expression's source without its comments and with its white space collapsed. It is made
/// once an evaluation, and the text of a node is a slice of it: made from the node's source, a
/// text of 200 characters read the node whole, at each level of the tree (1 MB under 250
/// parentheses took 280 ms more at `full`, 0.40 #58).
#[derive(Default)]
pub(super) struct SourceText {
    text: String,
    /// The runs of the source that `text` holds as they are, in order: where each starts in the
    /// source, and in `text`. The next run starts where something was left out.
    runs: Vec<(usize, usize)>,
}

impl SourceText {
    /// The text of `source`, whose comments are at `comments`, in order.
    pub(super) fn new(source: &str, comments: &[Span]) -> Self {
        let mut shown = SourceText {
            text: String::with_capacity(source.len()),
            runs: Vec::new(),
        };
        let mut space = false;
        let mut at = 0;
        for comment in comments {
            shown.push(source, at, comment.start, &mut space);
            at = comment.end;
        }
        shown.push(source, at, source.len(), &mut space);
        shown
    }

    /// Adds the source from `at` to `end`, which holds no comment; `space` tells whether white
    /// space was left out since the last character added.
    fn push(&mut self, source: &str, mut at: usize, end: usize, space: &mut bool) {
        while let Some(rest) = source.get(at..end).filter(|rest| !rest.is_empty()) {
            let word = rest.trim_start();
            if word.len() < rest.len() {
                *space = true;
                at += rest.len() - word.len();
                continue;
            }
            let word = &word[..word.find(char::is_whitespace).unwrap_or(word.len())];
            if std::mem::take(space) && !self.text.is_empty() {
                self.text.push(' ');
            }
            let to = self.text.len();
            if self.runs.last().is_none_or(|run| run.0 - run.1 != at - to) {
                self.runs.push((at, to));
            }
            self.text.push_str(word);
            at += word.len();
        }
    }

    /// Where the source's byte `offset` is in the text; what was left out is where the text
    /// goes on after it.
    fn position(&self, offset: usize) -> usize {
        let next = self.runs.partition_point(|run| run.0 <= offset);
        let end = self.runs.get(next).map_or(self.text.len(), |run| run.1);
        match next.checked_sub(1) {
            Some(run) => (self.runs[run].1 + (offset - self.runs[run].0)).min(end),
            None => 0,
        }
    }

    /// The text at `span` of the source, shortened to `max` characters.
    pub(super) fn at(&self, span: Span, max: usize) -> String {
        let (start, end) = (self.position(span.start), self.position(span.end));
        cut(self.text.get(start..end).unwrap_or_default().trim(), max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(source: &str) -> SourceText {
        let ast = crate::parse(source).unwrap();
        SourceText::new(source, &ast.comments)
    }

    /// Each stretch of the source reads as it did when it was made from the stretch alone: its
    /// comments removed, then its white space collapsed.
    #[test]
    fn a_slice_is_the_text_of_its_source() {
        for source in [
            "a",
            "  a  +\n\tb  ",
            "/* x */ a /* y */ + /*z*/b/* w */",
            "a/* x */+/* y */b",
            "/** @label \"é\" */ `é  ã` & /* ü */ 'ö\u{a0}\u{2003}x' ",
            "(a;/**/ /**/b ; c)",
            "a + b + c /*1*/ /*2*/ + d",
        ] {
            let shown = text_of(source);
            let comments = crate::parse(source).unwrap().comments;
            let starts: Vec<usize> = (0..=source.len())
                .filter(|&at| source.is_char_boundary(at))
                .filter(|&at| comments.iter().all(|c| at <= c.start || at >= c.end))
                .collect();
            for &start in &starts {
                for &end in starts.iter().filter(|&&end| end >= start) {
                    let mut bare = String::new();
                    let mut at = start;
                    for c in comments.iter().filter(|c| c.start >= start && c.end <= end) {
                        bare.push_str(&source[at..c.start]);
                        at = c.end;
                    }
                    bare.push_str(&source[at..end]);
                    let expected = bare.split_whitespace().collect::<Vec<_>>().join(" ");
                    let span = Span::new(start, end);
                    assert_eq!(
                        shown.at(span, usize::MAX),
                        expected,
                        "{start}..{end} of {source:?}"
                    );
                }
            }
        }
    }

    /// A `/*` in a string, a quoted name, a template or a regular expression starts no comment:
    /// it cut the text there, or up to the next `*/`.
    #[test]
    fn only_comments_are_left_out() {
        for source in [
            r#"type = "image/*" and size > 1"#,
            r#"$f("/*", 1, "*/")"#,
            "`/*` = 1",
            "$match(a, /x[/*]y/) and b",
            "$match(a, /\\/*/) and b",
            "«/* {a} */»",
        ] {
            let text = text_of(source).at(Span::new(0, source.len()), usize::MAX);
            assert_eq!(text, source);
        }
        let shown = text_of(r#""/*" /* one */ & a.* /* two */ / 2"#);
        assert_eq!(shown.at(Span::new(0, 100), usize::MAX), r#""/*" & a.* / 2"#);
        assert_eq!(shown.at(Span::new(0, 100), 6), r#""/*" &…"#);
    }
}
