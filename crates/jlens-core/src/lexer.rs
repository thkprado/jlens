//! The tokenizer. Ported from the `tokenizer` function in jsonata-js `src/parser.js` (MIT).
//!
//! Tokens are produced on demand because `/` is ambiguous: in operand position it starts a
//! regular expression, in operator position it is division. The parser tells the lexer which
//! position it is in (`infix`). Differences from the reference implementation:
//!
//! * every token carries its byte [`Span`] (the reference only records its end);
//! * doc-comments (`/** ... */`) are kept and attached to the following token;
//! * `\uXXXX` escapes forming a UTF-16 surrogate pair are combined into one character, and a
//!   lone surrogate becomes U+FFFD, since Rust strings cannot hold unpaired surrogates.
//!
//! Template strings (`«...»` and `<<...>>`) are tokenized as in jsonata-js 2.3.0: an opening
//! token, then pieces of literal text and the tokens of each `{...}` expression, then a closing
//! token. The lexer keeps a stack with one entry per open template, as they nest inside `{}`,
//! and each entry counts the `{` not yet closed in its current expression: at zero the lexer
//! reads literal text. The parser needs to know nothing of this state.

use crate::annotation::DocComment;
use crate::ast::Span;
use crate::error::{Error, Result};
use crate::value::Visits;

/// Literal values `true`, `false` and `null`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub(crate) enum Lit {
    Bool(bool),
    Null,
}

/// What a token is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TokKind {
    Name(String),
    Variable(String),
    Str(String),
    Number(f64),
    Value(Lit),
    Regex {
        pattern: String,
        flags: String,
    },
    Op(&'static str),
    /// The opening delimiter of a template string: `«` or `<<`.
    TemplateOpen(&'static str),
    /// A piece of a template's literal text, its escapes decoded.
    TemplateText(String),
    /// The closing delimiter of a template string: `»` or `>>`.
    TemplateEnd(&'static str),
}

/// A token with its location and any doc-comments that precede it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub kind: TokKind,
    pub span: Span,
    pub docs: Vec<DocComment>,
}

/// A stretch of the source that an audit does not show as it shows the rest, whose white space it
/// collapses (`audit::source`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mark {
    pub span: Span,
    pub kind: MarkKind,
}

/// What a [`Mark`] is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum MarkKind {
    /// A comment.
    Comment,
    /// A string, or a piece of a template's literal text, whose white space is its own.
    Text,
    /// A backquoted name or a regular expression, whose white space is its own.
    Verbatim,
}

/// Operators known to the tokenizer. `!` and `~` are not operators on their own, but they
/// terminate names (the parser reports them as unknown operators).
const SINGLE_CHAR_OPS: &[&str] = &[
    ".", "[", "]", "{", "}", "(", ")", ",", "@", "#", ";", ":", "?", "+", "-", "*", "/", "%", "|",
    "=", "<", ">", "^", "&", "!", "~",
];

const DOUBLE_CHAR_OPS: &[&str] = &["..", ":=", "!=", ">=", "<=", "**", "~>", "?:", "??"];

/// The characters that a template's text may escape as themselves, besides the JSON escapes.
const TEMPLATE_ESCAPES: &str = "{}<>«»";

/// A template string being read.
struct OpenTemplate {
    /// The closing delimiter.
    close: &'static str,
    /// The `{` not yet closed in the current embedded expression; zero in the literal text.
    depth: usize,
}

pub(crate) fn is_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b)
}

fn is_operator_char(b: u8) -> bool {
    SINGLE_CHAR_OPS.iter().any(|op| op.as_bytes()[0] == b)
}

/// Whether the text of a literal has white space that would not be the same collapsed: anything but
/// single spaces.
fn has_own_space(text: &[u8]) -> bool {
    let mut last = false;
    text.iter().any(|&b| {
        let space = is_whitespace(b);
        let own = space && (last || b != b' ');
        last = space;
        own
    })
}

/// Whether two characters that a comment alone separates would read as something else without it:
/// as one word, as the flags of a regular expression, as an operator, or as the start of a comment
/// or of a template.
pub(crate) fn join(last: u8, first: u8) -> bool {
    let word = |b| !is_whitespace(b) && !is_operator_char(b);
    let pair = [last, first];
    (word(last) || last == b'/') && word(first)
        || pair == *b"/*"
        || pair == *b"<<"
        || DOUBLE_CHAR_OPS.iter().any(|op| op.as_bytes() == pair)
}

pub(crate) struct Lexer<'a> {
    src: &'a str,
    pos: usize,
    /// Where the bytes counted so far end ([`Lexer::count`]).
    counted: usize,
    /// Whether the comments are kept, in `docs` and `marks`.
    keep_comments: bool,
    docs: Vec<DocComment>,
    /// The comments read so far, and the literals whose white space is their own, in order: only
    /// the lexer, told by the parser where a `/` starts a regular expression, knows a comment from
    /// a `/*` in a string or a pattern.
    pub marks: Vec<Mark>,
    /// The template strings open at this point, innermost last.
    templates: Vec<OpenTemplate>,
}

impl<'a> Lexer<'a> {
    /// The bytes a token may read before they are counted: a string can be as long as the text.
    const UNCOUNTED: usize = 1_024;

    pub fn new(src: &'a str, keep_comments: bool) -> Self {
        Lexer {
            src,
            pos: 0,
            counted: 0,
            keep_comments,
            docs: Vec::new(),
            marks: Vec::new(),
            templates: Vec::new(),
        }
    }

    /// Starts past the first `length` bytes of the text, in which there is no token.
    pub fn skip(&mut self, length: usize) {
        self.pos = length;
    }

    /// Skips the rest of the input.
    pub fn finish(&mut self) {
        self.pos = self.src.len();
        self.docs.clear();
        self.templates.clear();
    }

    /// Doc-comments seen after the last token (they have nothing to attach to).
    pub fn take_trailing_docs(&mut self) -> Vec<DocComment> {
        std::mem::take(&mut self.docs)
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.src.as_bytes().get(at).copied()
    }

    fn error(&self, code: &str, start: usize, pos: usize) -> Error {
        Error::new(code).located(self.src, Span::new(start, pos.max(start)), pos)
    }

    fn token(&mut self, kind: TokKind, start: usize) -> Option<Token> {
        Some(Token {
            kind,
            span: Span::new(start, self.pos),
            docs: std::mem::take(&mut self.docs),
        })
    }

    /// The [`token`](Lexer::token) of a literal, noted in `marks` when its white space is its own.
    fn literal(&mut self, kind: TokKind, start: usize) -> Option<Token> {
        if self.keep_comments && has_own_space(&self.src.as_bytes()[start..self.pos]) {
            let span = Span::new(start, self.pos);
            let kind = match kind {
                TokKind::Str(_) | TokKind::TemplateText(_) => MarkKind::Text,
                _ => MarkKind::Verbatim,
            };
            self.marks.push(Mark { span, kind });
        }
        self.token(kind, start)
    }

    /// Counts the bytes read since the last count, a visit each.
    fn count(&mut self, visits: &mut Visits<'_>) -> Result<()> {
        let read = self.pos - self.counted;
        self.counted = self.pos;
        visits.add(read)
    }

    /// [`Lexer::count`] within a token, once it has read [`Lexer::UNCOUNTED`] bytes.
    #[inline]
    fn count_long(&mut self, visits: &mut Visits<'_>) -> Result<()> {
        if self.pos - self.counted < Lexer::UNCOUNTED {
            return Ok(());
        }
        self.count(visits)
    }

    /// Returns the next token, or `None` at the end of the input. Each byte read is one of
    /// `visits`.
    ///
    /// `infix` is true when the parser expects an operator, in which case `/` means division.
    pub fn next(&mut self, infix: bool, visits: &mut Visits<'_>) -> Result<Option<Token>> {
        let token = self.read(infix, visits);
        // Those an error read too, up to the end for what nothing closes.
        self.count(visits)?;
        token
    }

    fn read(&mut self, infix: bool, visits: &mut Visits<'_>) -> Result<Option<Token>> {
        if let Some(template) = self.templates.last()
            && template.depth == 0
            && self.byte(self.pos) != Some(b'{')
        {
            // A `{` falls through, lexed as an operator: it starts an embedded expression.
            let close = template.close;
            return self.template_text(close, visits);
        }
        let len = self.src.len();
        loop {
            while self.byte(self.pos).is_some_and(is_whitespace) {
                self.pos += 1;
                self.count_long(visits)?;
            }
            if self.byte(self.pos) == Some(b'/') && self.byte(self.pos + 1) == Some(b'*') {
                let start = self.pos;
                let Some(close) = self.src[start + 2..].find("*/") else {
                    self.pos = len;
                    return Err(self.error("S0106", start, start));
                };
                let end = start + 2 + close + 2;
                if self.keep_comments {
                    self.marks.push(Mark {
                        span: Span::new(start, end),
                        kind: MarkKind::Comment,
                    });
                    let text = &self.src[start..end];
                    if text.starts_with("/**") && text != "/**/" {
                        self.docs.push(DocComment {
                            span: Span::new(start, end),
                            body_start: start + 3,
                            body: self.src[start + 3..end - 2].to_owned(),
                        });
                    }
                }
                self.pos = end;
                self.count_long(visits)?;
                continue;
            }
            break;
        }
        if self.pos >= len {
            return Ok(None);
        }
        let start = self.pos;
        let c = self.src.as_bytes()[start];

        if !infix && c == b'/' {
            self.pos += 1;
            let (pattern, flags) = self.scan_regex(start, visits)?;
            return Ok(self.literal(TokKind::Regex { pattern, flags }, start));
        }

        let rest = &self.src[start..];
        // `<<` opens a template only in operand position: after an operand, `"a"<<<b>>` is
        // `"a" < <<b>>`.
        let template = if rest.starts_with('«') {
            Some(("«", "»"))
        } else if !infix && rest.starts_with("<<") {
            Some(("<<", ">>"))
        } else {
            None
        };
        if let Some((open, close)) = template {
            self.pos += open.len();
            self.templates.push(OpenTemplate { close, depth: 0 });
            return Ok(self.token(TokKind::TemplateOpen(open), start));
        }
        if let Some(op) = DOUBLE_CHAR_OPS.iter().find(|op| rest.starts_with(**op)) {
            self.pos += 2;
            return Ok(self.token(TokKind::Op(op), start));
        }
        if let Some(op) = SINGLE_CHAR_OPS.iter().find(|op| op.as_bytes()[0] == c) {
            self.pos += 1;
            // Inside an embedded expression, the `}` that closes its first `{` resumes the text.
            if let Some(template) = self.templates.last_mut() {
                match c {
                    b'{' => template.depth += 1,
                    b'}' => template.depth = template.depth.saturating_sub(1),
                    _ => {}
                }
            }
            return Ok(self.token(TokKind::Op(op), start));
        }

        if c == b'"' || c == b'\'' {
            let value = self.scan_string(c, visits)?;
            return Ok(self.literal(TokKind::Str(value), start));
        }

        if c.is_ascii_digit() {
            // Consumed even when it is refused, so that a recovering parser moves past it.
            self.pos = scan_number(self.src.as_bytes(), start);
            self.count(visits)?;
            let text = &self.src[start..self.pos];
            let value: f64 = text.parse().unwrap_or(f64::INFINITY);
            if !value.is_finite() {
                return Err(self.error("S0102", start, start).with("token", text));
            }
            return Ok(self.token(TokKind::Number(value), start));
        }

        if c == b'`' {
            return match self.src[start + 1..].find('`') {
                Some(close) => {
                    let name = self.src[start + 1..start + 1 + close].to_owned();
                    self.pos = start + 1 + close + 1;
                    Ok(self.literal(TokKind::Name(name), start))
                }
                None => {
                    self.pos = len;
                    Err(self.error("S0105", start, len))
                }
            };
        }

        while let Some(b) = self.byte(self.pos) {
            if is_whitespace(b) || is_operator_char(b) {
                break;
            }
            self.pos += 1;
            self.count_long(visits)?;
        }
        let word = &self.src[start..self.pos];
        let kind = if let Some(var) = word.strip_prefix('$') {
            TokKind::Variable(var.to_owned())
        } else {
            match word {
                "or" => TokKind::Op("or"),
                "in" => TokKind::Op("in"),
                "and" => TokKind::Op("and"),
                "true" => TokKind::Value(Lit::Bool(true)),
                "false" => TokKind::Value(Lit::Bool(false)),
                "null" => TokKind::Value(Lit::Null),
                _ => TokKind::Name(word.to_owned()),
            }
        };
        Ok(self.token(kind, start))
    }

    /// Scans a regex after its opening `/`, which has already been consumed.
    fn scan_regex(
        &mut self,
        token_start: usize,
        visits: &mut Visits<'_>,
    ) -> Result<(String, String)> {
        let src = self.src;
        let bytes = src.as_bytes();
        let start = self.pos;
        let mut depth: i32 = 0;
        while self.pos < bytes.len() {
            self.count_long(visits)?;
            let c = bytes[self.pos];
            if c == b'/' && depth == 0 {
                let mut backslashes = 0;
                while self.pos > backslashes && bytes[self.pos - backslashes - 1] == b'\\' {
                    backslashes += 1;
                }
                if backslashes % 2 == 0 {
                    let pattern = &self.src[start..self.pos];
                    if pattern.is_empty() {
                        return Err(self.error("S0301", token_start, self.pos));
                    }
                    self.pos += 1;
                    let flags_start = self.pos;
                    while matches!(self.byte(self.pos), Some(b'i' | b'm' | b'u' | b'v')) {
                        self.pos += 1;
                    }
                    return Ok((
                        pattern.to_owned(),
                        self.src[flags_start..self.pos].to_owned(),
                    ));
                }
            }
            let escaped = self.pos > 0 && bytes[self.pos - 1] == b'\\';
            if matches!(c, b'(' | b'[' | b'{') && !escaped {
                depth += 1;
            }
            if matches!(c, b')' | b']' | b'}') && !escaped {
                depth -= 1;
            }
            self.pos += 1;
        }
        Err(self.error("S0302", token_start, self.pos))
    }

    /// Scans a string literal; the opening quote is at `self.pos`.
    fn scan_string(&mut self, quote: u8, visits: &mut Visits<'_>) -> Result<String> {
        let token_start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        let src = self.src;
        while self.pos < src.len() {
            self.count_long(visits)?;
            let c = src[self.pos..].chars().next().expect("in bounds");
            if c == '\\' {
                self.pos += 1;
                out.push(self.escape(token_start, "")?);
            } else if c as u32 == quote as u32 {
                self.pos += 1;
                return Ok(out);
            } else {
                out.push(c);
                self.pos += c.len_utf8();
            }
        }
        self.pos = src.len();
        Err(self.error("S0101", token_start, src.len()))
    }

    /// Decodes the escape sequence whose `\` has just been consumed: `self.pos` is on the
    /// escaped character, and is left after the sequence. `extra` lists the characters that may
    /// also be escaped as themselves. As in jsonata-js 2.3.0, a `\` at the end of the input is
    /// `S0103`, and `\u` needs four hex digits even there.
    fn escape(&mut self, token_start: usize, extra: &str) -> Result<char> {
        let src = self.src;
        let Some(esc) = src[self.pos..].chars().next() else {
            return Err(self.error("S0103", token_start, self.pos).with("token", ""));
        };
        let ch = match esc {
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let Some(unit) = hex4(&src[self.pos + 1..]) else {
                    return Err(self.error("S0104", token_start, self.pos));
                };
                self.pos += 4;
                if (0xD800..0xDC00).contains(&unit) {
                    // High surrogate: combine with a following \uDC00-\uDFFF escape.
                    let next = &src[(self.pos + 1).min(src.len())..];
                    match next.strip_prefix("\\u").and_then(hex4) {
                        Some(low) if (0xDC00..0xE000).contains(&low) => {
                            self.pos += 6;
                            let cp = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                            char::from_u32(cp).unwrap_or('\u{FFFD}')
                        }
                        _ => '\u{FFFD}',
                    }
                } else {
                    char::from_u32(unit).unwrap_or('\u{FFFD}')
                }
            }
            other if extra.contains(other) => other,
            other => {
                return Err(self
                    .error("S0103", token_start, self.pos)
                    .with("token", other.to_string()));
            }
        };
        self.pos += esc.len_utf8();
        Ok(ch)
    }

    /// Reads a template's literal text up to the next `{` or its closing delimiter `close`, or
    /// that delimiter. The end of the input inside the text gives `None`, as at the end of any
    /// expression: the parser reports the unterminated template (`S0107`).
    fn template_text(
        &mut self,
        close: &'static str,
        visits: &mut Visits<'_>,
    ) -> Result<Option<Token>> {
        let src = self.src;
        let start = self.pos;
        if start >= src.len() {
            return Ok(None);
        }
        // The first `>>` closes a `<<...>>` template, so `<<a>>>b` is `<<a>>` and then `>`.
        if src[start..].starts_with(close) {
            self.pos += close.len();
            self.templates.pop();
            return Ok(self.token(TokKind::TemplateEnd(close), start));
        }
        let mut text = String::new();
        while let Some(c) = src[self.pos..].chars().next() {
            if c == '{' || src[self.pos..].starts_with(close) {
                break;
            }
            self.count_long(visits)?;
            match c {
                '\\' => {
                    self.pos += 1;
                    text.push(self.escape(start, TEMPLATE_ESCAPES)?);
                }
                // A `}` in the text must be escaped, so that a stray brace is reported.
                '}' => {
                    return Err(self
                        .error("S0108", self.pos, self.pos + 1)
                        .with("token", "}"));
                }
                c => {
                    text.push(c);
                    self.pos += c.len_utf8();
                }
            }
        }
        Ok(self.literal(TokKind::TemplateText(text), start))
    }
}

/// Parses the four hex digits after `\u`.
fn hex4(s: &str) -> Option<u32> {
    let digits = s.get(..4)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// Matches `(0|[1-9][0-9]*)(\.[0-9]+)?([Ee][-+]?[0-9]+)?` starting at `start` (which is a digit)
/// and returns the end offset.
fn scan_number(bytes: &[u8], start: usize) -> usize {
    let digit = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_digit);
    let mut i = start;
    if bytes[i] == b'0' {
        i += 1;
    } else {
        while digit(i) {
            i += 1;
        }
    }
    if bytes.get(i) == Some(&b'.') && digit(i + 1) {
        i += 1;
        while digit(i) {
            i += 1;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(bytes.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        if digit(j) {
            while digit(j) {
                j += 1;
            }
            i = j;
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<TokKind> {
        let mut lexer = Lexer::new(src, true);
        let mut out = Vec::new();
        let mut infix = false;
        while let Some(tok) = lexer.next(infix, &mut Visits::unwatched()).unwrap() {
            infix = !matches!(tok.kind, TokKind::Op(op) if op != ")" && op != "]" && op != "}");
            out.push(tok.kind);
        }
        out
    }

    #[test]
    fn operators_names_and_literals() {
        assert_eq!(
            kinds("Account.Order[0].`Product Name` != $x and true"),
            vec![
                TokKind::Name("Account".into()),
                TokKind::Op("."),
                TokKind::Name("Order".into()),
                TokKind::Op("["),
                TokKind::Number(0.0),
                TokKind::Op("]"),
                TokKind::Op("."),
                TokKind::Name("Product Name".into()),
                TokKind::Op("!="),
                TokKind::Variable("x".into()),
                TokKind::Op("and"),
                TokKind::Value(Lit::Bool(true)),
            ]
        );
    }

    #[test]
    fn numbers_and_ranges() {
        assert_eq!(
            kinds("[1..10, 2.5e3, 0.5]"),
            vec![
                TokKind::Op("["),
                TokKind::Number(1.0),
                TokKind::Op(".."),
                TokKind::Number(10.0),
                TokKind::Op(","),
                TokKind::Number(2500.0),
                TokKind::Op(","),
                TokKind::Number(0.5),
                TokKind::Op("]"),
            ]
        );
    }

    #[test]
    fn regex_versus_division() {
        assert_eq!(
            kinds("a / /b[/]c/i"),
            vec![
                TokKind::Name("a".into()),
                TokKind::Op("/"),
                TokKind::Regex {
                    pattern: "b[/]c".into(),
                    flags: "i".into()
                },
            ]
        );
    }

    #[test]
    fn string_escapes_and_surrogates() {
        assert_eq!(
            kinds(r#""a\"bé𝄞\uD800""#),
            vec![TokKind::Str("a\"bé𝄞\u{FFFD}".into())]
        );
    }

    #[test]
    fn template_strings() {
        assert_eq!(
            kinds(r"«a \{ {x}/* t */{ {} }»"),
            vec![
                TokKind::TemplateOpen("«"),
                TokKind::TemplateText("a { ".into()),
                TokKind::Op("{"),
                TokKind::Name("x".into()),
                TokKind::Op("}"),
                TokKind::TemplateText("/* t */".into()),
                TokKind::Op("{"),
                TokKind::Op("{"),
                TokKind::Op("}"),
                TokKind::Op("}"),
                TokKind::TemplateEnd("»"),
            ]
        );
        // The first `>>` closes; a `»` inside `<<...>>` is text.
        assert_eq!(
            kinds("<<»>>>"),
            vec![
                TokKind::TemplateOpen("<<"),
                TokKind::TemplateText("»".into()),
                TokKind::TemplateEnd(">>"),
                TokKind::Op(">"),
            ]
        );
    }

    #[test]
    fn doc_comments_attach_to_next_token() {
        let source = "/* plain */ /** @label \"x\" */ a /**/ b";
        let visits = &mut Visits::unwatched();
        let mut lexer = Lexer::new(source, true);
        let a = lexer.next(false, visits).unwrap().unwrap();
        assert_eq!(a.docs.len(), 1);
        assert_eq!(a.docs[0].body, " @label \"x\" ");
        let b = lexer.next(true, visits).unwrap().unwrap();
        assert!(b.docs.is_empty());
        assert_eq!(lexer.marks.len(), 3);
        // The text of `$eval` keeps none.
        let mut lexer = Lexer::new(source, false);
        let alone = lexer.next(false, visits).unwrap().unwrap();
        assert_eq!((alone.kind, alone.span), (a.kind, a.span));
        assert!(alone.docs.is_empty() && lexer.marks.is_empty());
    }

    #[test]
    fn lexer_errors() {
        let code = |src: &str| {
            let mut lexer = Lexer::new(src, true);
            loop {
                match lexer.next(false, &mut Visits::unwatched()) {
                    Ok(Some(_)) => {}
                    Ok(None) => return String::new(),
                    Err(e) => return e.code().to_owned(),
                }
            }
        };
        assert_eq!(code("'abc"), "S0101");
        assert_eq!(code("1e999"), "S0102");
        assert_eq!(code(r#""\q""#), "S0103");
        assert_eq!(code(r#""\u12x4""#), "S0104");
        assert_eq!(code("`abc"), "S0105");
        assert_eq!(code("/* abc"), "S0106");
        assert_eq!(code("//"), "S0301");
        assert_eq!(code("/abc"), "S0302");
    }
}
