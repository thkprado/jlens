//! The text of an expression as an audit shows it.

use super::cut;
use crate::ast::Span;
use crate::lexer::{self, Mark, MarkKind};

/// An expression's source without its comments and with its white space collapsed, but for that of
/// its literals, which is their own. Read as an expression, it says what the source says (0.41
/// #18), on one line but for a name or a regular expression that holds a line break.
///
/// It is made once an evaluation, and the text of a node is a slice of it: made from the node's
/// source, a text of 200 characters read the node whole, at each level of the tree (1 MB under
/// 250 parentheses took 280 ms more at `full`, 0.40 #58).
#[derive(Default)]
pub(super) struct SourceText {
    text: String,
    /// The runs of the source that `text` holds as they are, in order: where each starts in the
    /// source, and in `text`. The next run starts where something was left out, or written as an
    /// escape.
    runs: Vec<(usize, usize)>,
}

/// What was left out since the last text added.
#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
enum Gap {
    #[default]
    Nothing,
    /// Comments alone: a space takes their place where the text around them would join.
    Comment,
    /// White space, which a space takes the place of.
    Space,
}

impl SourceText {
    /// The text of `source`, whose comments, and literals that hold white space of their own, are
    /// at `marks`, in order.
    pub(super) fn new(source: &str, marks: &[Mark]) -> Self {
        let mut shown = SourceText {
            text: String::with_capacity(source.len()),
            runs: Vec::new(),
        };
        let mut gap = Gap::Nothing;
        let mut at = 0;
        for Mark { span, kind } in marks {
            shown.code(source, at, span.start, &mut gap);
            match kind {
                MarkKind::Comment if gap == Gap::Nothing => gap = Gap::Comment,
                MarkKind::Comment => {}
                MarkKind::Text => shown.literal(source, *span, &mut gap),
                MarkKind::Verbatim => shown.add(source, *span, &mut gap),
            }
            at = span.end;
        }
        shown.code(source, at, source.len(), &mut gap);
        shown
    }

    /// Adds the source from `at` to `end`, which holds no mark, its white space collapsed.
    fn code(&mut self, source: &str, mut at: usize, end: usize, gap: &mut Gap) {
        let bytes = source.as_bytes();
        while at < end {
            let space = |b: &u8| lexer::is_whitespace(*b);
            let word = bytes[at..end].iter().position(space).unwrap_or(end - at);
            if word == 0 {
                *gap = Gap::Space;
                at += 1;
                continue;
            }
            self.add(source, Span::new(at, at + word), gap);
            at += word;
        }
    }

    /// Adds a string, or a piece of a template's text, at `span`: as it is, but for the line breaks
    /// and the tabs in it, each written as the escape that stands for it.
    fn literal(&mut self, source: &str, span: Span, gap: &mut Gap) {
        let mut from = span.start;
        for at in span.start..span.end {
            let escape = match source.as_bytes()[at] {
                b'\n' => "\\n",
                b'\r' => "\\r",
                b'\t' => "\\t",
                0x0b => "\\u000b",
                _ => continue,
            };
            self.add(source, Span::new(from, at), gap);
            self.text.push_str(escape);
            from = at + 1;
        }
        self.add(source, Span::new(from, span.end), gap);
    }

    /// Adds the source at `span` as it is, after a space where what was left out before it,
    /// `gap`, stands for one.
    fn add(&mut self, source: &str, span: Span, gap: &mut Gap) {
        let Some(piece) = source.get(span.start..span.end).filter(|p| !p.is_empty()) else {
            return;
        };
        let apart = match (std::mem::take(gap), self.text.as_bytes().last()) {
            (Gap::Nothing, _) | (_, None) => false,
            (Gap::Comment, Some(&last)) => lexer::join(last, piece.as_bytes()[0]),
            (Gap::Space, _) => true,
        };
        if apart {
            self.text.push(' ');
        }
        let to = self.text.len();
        // Compared as wholes: an escape is longer than what it stands for.
        let goes_on = |run: &(usize, usize)| run.0 + to == run.1 + span.start;
        if !self.runs.last().is_some_and(goes_on) {
            self.runs.push((span.start, to));
        }
        self.text.push_str(piece);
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
        let text = self.text.get(start..end).unwrap_or_default();
        cut(text.trim_matches(' '), max)
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::lexer::{Lexer, TokKind, Token};
    use crate::value::Visits;

    fn text_of(source: &str) -> SourceText {
        SourceText::new(source, &crate::parse(source).unwrap().marks)
    }

    fn shown(source: &str) -> String {
        text_of(source).at(Span::new(0, source.len()), usize::MAX)
    }

    /// Comments are left out, and the white space around what is kept is one space.
    #[test]
    fn comments_go_and_white_space_is_collapsed() {
        for (source, text) in [
            ("a", "a"),
            ("  a  +\n\tb  ", "a + b"),
            ("/* x */ a /* y */ + /*z*/b/* w */", "a + b"),
            ("a/* x */+/* y */b", "a+b"),
            ("(a;/**/ /**/b ; c)", "(a; b ; c)"),
            ("a + b + c /*1*/ /*2*/ + d", "a + b + c + d"),
            (r#"/** @label "é" */ `é ã` & /* ü */ 'ö'"#, "`é ã` & 'ö'"),
            // A `/*` in a string, a quoted name, a template or a regular expression starts no
            // comment: it cut the text there, or up to the next `*/`.
            (
                r#"type = "image/*" and size > 1"#,
                r#"type = "image/*" and size > 1"#,
            ),
            (r#"$f("/*", 1, "*/")"#, r#"$f("/*", 1, "*/")"#),
            ("`/*` = 1", "`/*` = 1"),
            ("$match(a, /x[/*]y/) and b", "$match(a, /x[/*]y/) and b"),
            (r"$match(a, /\/*/) and b", r"$match(a, /\/*/) and b"),
            ("«/* {a} */»", "«/* {a} */»"),
            (r#""/*" /* one */ & a.* /* two */ / 2"#, r#""/*" & a.* / 2"#),
        ] {
            assert_eq!(shown(source), text, "{source:?}");
        }
        let text = text_of(r#""/*" /* one */ & a"#);
        assert_eq!(text.at(Span::new(0, 100), 6), r#""/*" &…"#);
    }

    /// The white space of a literal is its own: collapsed, `"a  b" = "a b"` was shown as a false
    /// comparison of two texts that are the same (0.41 #18). A line break or a tab in a string is
    /// the escape that reads as it.
    #[test]
    fn literals_keep_their_white_space() {
        for (source, text) in [
            (r#""a  b"  =  "a b""#, r#""a  b" = "a b""#),
            ("`a  b`  = 2", "`a  b` = 2"),
            ("$match(x,  /a  b/i)", "$match(x, /a  b/i)"),
            ("«a  {x  +  1}  b» = 1", "«a  {x + 1}  b» = 1"),
            ("<<  {x}\n\n  y>>  & z", r"<<  {x}\n\n  y>> & z"),
            ("'a\n\tb\r\nc\u{b}'  & d", r"'a\n\tb\r\nc\u000b' & d"),
            ("`a\n  b`  = 2", "`a\n  b` = 2"),
            ("$match(x, /a\n  b/)", "$match(x, /a\n  b/)"),
            // These are no white space for the language: the first two are one name each.
            ("a\u{a0}b  + 1", "a\u{a0}b + 1"),
            ("\u{a0}a\u{2003} + 1", "\u{a0}a\u{2003} + 1"),
            ("'ö\u{a0}\u{2003}x' ", "'ö\u{a0}\u{2003}x'"),
        ] {
            assert_eq!(shown(source), text, "{source:?}");
        }
        // A node after an escape, longer than what it stands for, is where it is.
        let source = "'a\n\nb' = `c  d`";
        let text = text_of(source);
        for part in ["'a\n\nb'", "`c  d`", "="] {
            let start = source.find(part).unwrap();
            let shown = text.at(Span::new(start, start + part.len()), usize::MAX);
            assert_eq!(shown, part.replace('\n', r"\n"));
        }
    }

    /// A comment alone between two words, or two operators, leaves a space where they would read
    /// as one: `$x/* the total */in [1]` was shown as `$xin [1]` (0.41 #18).
    #[test]
    fn a_comment_leaves_a_space_where_words_would_join() {
        for (source, text) in [
            ("$x/* the total */in [1]", "$x in [1]"),
            ("a/**/and/**/b", "a and b"),
            ("a/**/in/**/\"b\"", "a in \"b\""),
            ("\"a\"/**/in b", "\"a\" in b"),
            ("a.*/**/*2", "a.* *2"),
            ("a //**/*", "a / *"),
            ("$f(a, /x//**/)[0]", "$f(a, /x/)[0]"),
            ("/x//**/in b", "/x/ in b"),
            ("$f(/**/a/**/,/**/b/**/)", "$f(a,b)"),
            ("a/**/./**/b/**/[/**/0/**/]", "a.b[0]"),
        ] {
            assert_eq!(shown(source), text, "{source:?}");
        }
    }

    /// Tokens, each with whether it is where an operator may be.
    type Tokens = Vec<(Token, bool)>;

    /// The tokens of `source` and its marks, or `None` for one that is not made of tokens.
    fn tokens(source: &str, mut infix: bool) -> Option<(Tokens, Vec<Mark>)> {
        let mut lexer = Lexer::new(source, true);
        let mut tokens = Vec::new();
        while let Some(token) = lexer.next(infix, &mut Visits::unwatched()).ok()? {
            let after = !matches!(token.kind,
                TokKind::Op(op) | TokKind::TemplateOpen(op) if !matches!(op, ")" | "]" | "}"));
            tokens.push((token, std::mem::replace(&mut infix, after)));
        }
        Some((tokens, lexer.marks))
    }

    proptest! {
        /// The text of any stretch of a source, from the start of a token to the end of one, reads
        /// as the tokens of that stretch: whatever its literals hold, and whatever a comment
        /// stands between.
        #[test]
        fn the_text_reads_as_the_source(
            parts in prop::collection::vec((
                // No whole number: one, a comment and `.1` are no expression, a path having no step
                // that is a number.
                prop::sample::select(vec![
                    "a", "in", "and", "b1", "i", "$v", "$", "1e3", "2.5", "`x  y`", "`p`", "`q\tr`",
                    "\"s\"", "'t  u'", "\"v\n w\"", "'é \u{a0} \u{2003}ã'", "'\\\\  '", "/r  e/",
                    "/x/i", "/\\/\\*  y/", "«a  b»", "<<q>>", "«x\n{ $v }  y»", "«{«  z»}»", ".",
                    "[", "]", "{", "}", "(", ")", ",", "@", "#", ";", ":", "?", "+", "-", "*",
                    "/", "%", "|", "=", "<", ">", "^", "&", "!", "~", "..", ":=", "!=", ">=",
                    "<=", "**", "~>", "?:", "??",
                ]),
                prop::sample::select(vec![
                    "", " ", " ", "  ", "\n\t ", "/**/", "/* c */", "/* c  */ ", " /**/", "/***//**/",
                    "\u{a0}", "\u{b}",
                ]),
            ), 1..12),
            from in 0usize..12,
            to in 0usize..12,
        ) {
            let mut source = String::new();
            let mut spans = Vec::new();
            for (part, apart) in &parts {
                spans.push((source.len(), source.len() + part.len()));
                source.push_str(part);
                source.push_str(apart);
            }
            // `(from, to)`, and the whole.
            let last = parts.len() - 1;
            for (from, to) in [(from % (last + 1), to % (last + 1)), (0, last)] {
                let (start, end) = (spans[from].0, spans[to].1);
                let Some((all, marks)) = tokens(&source, false) else { continue };
                let inside = |(token, _): &&(Token, bool)| {
                    token.span.start >= start && token.span.end <= end
                };
                let expected: Vec<_> = all.iter().filter(inside).collect();
                // Parts that read as one token with those beside them are no stretch.
                let (Some((first, infix)), Some((last, _))) = (expected.first(), expected.last())
                else { continue };
                if first.span.start != start || last.span.end != end {
                    continue;
                }
                let text = SourceText::new(&source, &marks).at(Span::new(start, end), usize::MAX);
                let kinds = |tokens: Vec<(Token, bool)>| -> Vec<TokKind> {
                    tokens.into_iter().map(|(token, _)| token.kind).collect()
                };
                let read = tokens(&text, *infix).map(|(read, _)| kinds(read));
                let expected = kinds(expected.into_iter().cloned().collect());
                prop_assert_eq!(read, Some(expected), "{:?} of {:?}", text, source);
                // It is on one line, but for a name or a pattern that holds the line break.
                let verbatim = |mark: &&Mark| mark.kind == MarkKind::Verbatim;
                let breaks = |mark: &Mark| source[mark.span.start..mark.span.end].contains('\n');
                let holds = marks.iter().filter(verbatim).any(breaks);
                prop_assert!(holds || !text.contains('\n'), "{:?}", text);
            }
        }
    }
}
