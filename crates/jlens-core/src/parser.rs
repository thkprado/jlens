//! The Pratt (top-down operator precedence) parser. Ported from the `parser` function in
//! jsonata-js `src/parser.js` (MIT), which builds on Vaughan Pratt's algorithm
//! and Douglas Crockford's TDOP framework.
//!
//! The parser produces a *raw* tree that mirrors the reference implementation's parse tree;
//! [`crate::process`] then turns it into the [`crate::ast`] the evaluator uses.
//!
//! In *recover* mode, errors are collected instead of aborting and replaced with error nodes,
//! following the reference implementation. jlens additionally recovers from lexer errors (an
//! unterminated string, for instance), which editors hit constantly while the user is typing.
//!
//! The text `$eval` evaluates is parsed within the limits of the evaluation, which can be given
//! hundreds of megabytes of it: the lexer, the parser and the processor count what they read and
//! make as they go, as [`Visits`] that poll the limits (0.40 #71).

use serde::Serialize;

use crate::annotation::{self, Annotation, DocComment};
use crate::ast::Span;
use crate::error::{Diagnostic, Error, Result};
use crate::lexer::{Lexer, Lit, Mark, TokKind};
use crate::offsets::Positions;
use crate::signature::Signature;
use crate::value::Visits;

/// What a text is parsed for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// To be compiled: the first error ends the parse.
    Compile,
    /// For tooling: an error is recorded, with an error node in its place.
    Recover,
    /// For `$eval`: the first error ends the parse, and so does a limit of the evaluation, or its
    /// stack (`D1011`). Its comments are not kept, as nobody reads them: a tracer is told nothing
    /// of its nodes.
    Eval,
}

/// The visits a node counts as when it is made, here and again by the processor, and so does a
/// parameter of a signature: one for each 16 bytes it takes, with its block of memory and the
/// room a list keeps to grow. They do not follow its size, which a target's pointers change: a
/// text counts the same on every platform.
pub(crate) const NODE: usize = 16;

/// What some editors and shells write at the start of a file, to say how it is encoded. It is no
/// character of the text, but one that reads the file may leave it there.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// An annotation covers the expression that follows it, up to an `and` (whose binding power is 30)
/// or a looser operator. One on the right of `??` or `?:` is part of what that operator gives, as
/// their right side takes any operator, and is covered with it.
const ANNOTATION_BP: u8 = 30;

// The drop of a raw node drops the nodes it holds by recursion, as deep as the tree: each but a
// leaf drops its kind on a stack `grow` makes room on, as `Node`'s drop does.
impl Drop for Raw {
    fn drop(&mut self) {
        let leaf = matches!(
            self.kind,
            RawKind::Name { .. }
                | RawKind::Variable { .. }
                | RawKind::String { .. }
                | RawKind::Number { .. }
                | RawKind::Value { .. }
                | RawKind::Regex { .. }
                | RawKind::Wildcard
                | RawKind::Descendant
                | RawKind::Parent
                | RawKind::Placeholder
                | RawKind::End
        );
        if !leaf {
            let kind = std::mem::replace(&mut self.kind, RawKind::Placeholder);
            crate::stack::drop_held(kind);
        }
    }
}

/// A node of the raw parse tree.
#[derive(Serialize)]
pub(crate) struct Raw {
    #[serde(flatten)]
    pub kind: RawKind,
    pub span: Span,
    /// Byte offset just after the node's main token.
    #[serde(skip)]
    pub pos: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_array: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation: Option<Box<Annotation>>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum RawKind {
    Name {
        value: String,
    },
    Variable {
        value: String,
    },
    String {
        value: String,
    },
    Number {
        value: f64,
    },
    Value {
        value: Lit,
    },
    Regex {
        pattern: String,
        flags: String,
    },
    Wildcard,
    Descendant,
    Parent,
    Binary {
        op: &'static str,
        lhs: Box<Raw>,
        rhs: Box<Raw>,
    },
    Sort {
        lhs: Box<Raw>,
        terms: Vec<(bool, Raw)>,
    },
    Group {
        lhs: Box<Raw>,
        pairs: Vec<(Raw, Raw)>,
    },
    Array {
        items: Vec<Raw>,
    },
    Object {
        pairs: Vec<(Raw, Raw)>,
    },
    Negate {
        expr: Box<Raw>,
    },
    Function {
        procedure: Box<Raw>,
        args: Vec<Raw>,
        partial: bool,
    },
    Placeholder,
    Lambda {
        params: Vec<Raw>,
        /// Boxed, as it is large and every node takes as much as the largest.
        signature: Option<Box<Signature>>,
        body: Box<Raw>,
    },
    Condition {
        condition: Box<Raw>,
        then: Box<Raw>,
        otherwise: Option<Box<Raw>>,
    },
    Transform {
        pattern: Box<Raw>,
        update: Box<Raw>,
        delete: Option<Box<Raw>>,
    },
    Block {
        exprs: Vec<Raw>,
    },
    /// A template string: its pieces of literal text and its embedded expressions, in order.
    Template {
        parts: Vec<RawPart>,
    },
    /// `(end)` used as an operand; processing reports S0207.
    End,
    /// An error recorded by the recovering parser, possibly wrapping what was parsed before it.
    Error {
        error: Option<Box<Error>>,
        lhs: Option<Box<Raw>>,
    },
}

/// A part of a template string.
#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum RawPart {
    /// Literal text.
    Text(String),
    /// An embedded expression, with the span of its braces.
    Expr { expression: Raw, span: Span },
}

impl Raw {
    fn new(kind: RawKind, span: Span, pos: usize) -> Self {
        Raw {
            kind,
            span,
            pos,
            keep_array: false,
            annotation: None,
        }
    }

    /// The value jsonata-js would report as the `token` of an error about this node of `src`: its
    /// main token's.
    fn token_value(&self, src: &str) -> serde_json::Value {
        let start = match &self.kind {
            RawKind::Name { value } | RawKind::Variable { value } | RawKind::String { value } => {
                return value.clone().into();
            }
            RawKind::Number { value } => return (*value).into(),
            RawKind::Value { value } => return lit_json(*value),
            // jsonata-js gives the RegExp, `{}` as JSON.
            RawKind::Regex { pattern, .. } => return pattern.clone().into(),
            RawKind::Binary { op, .. } => return (*op).into(),
            RawKind::End => return "(end)".into(),
            // An operator of one character.
            RawKind::Sort { .. }
            | RawKind::Group { .. }
            | RawKind::Function { .. }
            | RawKind::Lambda { .. }
            | RawKind::Condition { .. } => self.pos.saturating_sub(1),
            // The node starts with it.
            _ => self.span.start,
        };
        src.get(start..self.pos).into()
    }
}

fn lit_json(lit: Lit) -> serde_json::Value {
    match lit {
        Lit::Bool(b) => b.into(),
        Lit::Null => serde_json::Value::Null,
    }
}

/// The current symbol: a token, the end of input, or the error marker of recover mode.
#[derive(Debug, Clone)]
enum SymKind {
    Tok(TokKind),
    End,
    Error,
}

#[derive(Debug, Clone)]
struct Sym {
    kind: SymKind,
    span: Span,
    docs: Vec<DocComment>,
}

impl Sym {
    fn id(&self) -> &'static str {
        match &self.kind {
            SymKind::Tok(TokKind::Name(_) | TokKind::Variable(_)) => "(name)",
            SymKind::Tok(TokKind::Str(_) | TokKind::Number(_) | TokKind::Value(_)) => "(literal)",
            SymKind::Tok(TokKind::Regex { .. }) => "(regex)",
            SymKind::Tok(TokKind::Op(op)) => op,
            SymKind::Tok(TokKind::TemplateOpen(_)) => "(template)",
            SymKind::Tok(TokKind::TemplateText(_)) => "(template-text)",
            SymKind::Tok(TokKind::TemplateEnd(_)) => "(template-end)",
            SymKind::End => "(end)",
            SymKind::Error => "(error)",
        }
    }

    /// Left binding power, from the reference implementation's symbol table.
    fn lbp(&self) -> u8 {
        match self.id() {
            "." => 75,
            "[" | "(" | "@" | "#" => 80,
            "{" => 70,
            "*" | "/" | "%" => 60,
            "+" | "-" | "&" => 50,
            "=" | "<" | ">" | "^" | "!=" | "<=" | ">=" | "~>" | "?:" | "??" | "in" => 40,
            "and" => 30,
            "or" => 25,
            "?" => 20,
            ":=" | "(error)" => 10,
            _ => 0,
        }
    }

    /// The value jsonata-js reports as the `token` of an error at this symbol.
    fn value(&self) -> Option<serde_json::Value> {
        Some(match &self.kind {
            SymKind::Tok(TokKind::Name(s) | TokKind::Variable(s) | TokKind::Str(s)) => {
                s.clone().into()
            }
            SymKind::Tok(TokKind::Number(n)) => (*n).into(),
            SymKind::Tok(TokKind::Value(lit)) => lit_json(*lit),
            SymKind::Tok(TokKind::Regex { pattern, .. }) => pattern.clone().into(),
            SymKind::Tok(
                TokKind::Op(op) | TokKind::TemplateOpen(op) | TokKind::TemplateEnd(op),
            ) => (*op).into(),
            SymKind::Tok(TokKind::TemplateText(text)) => text.clone().into(),
            SymKind::End => "(end)".into(),
            SymKind::Error => return None,
        })
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(&self.kind, SymKind::Tok(TokKind::Op(o)) if *o == op)
    }
}

/// Operators the lexer recognises but the grammar does not (`!` and `~` alone).
fn is_unknown_operator(op: &str) -> bool {
    matches!(op, "!" | "~")
}

type PResult<T> = Result<T>;

/// Maximum depth of the syntax tree: nested subexpressions plus the operands of operator chains
/// such as `1 + 2 + 3`. Deeper expressions fail with `U1001` instead of exhausting the stack in
/// the passes that walk, clone or drop the tree.
pub(crate) const MAX_NESTING: usize = 1000;

/// The message of the `U1001` of an expression within [`MAX_NESTING`] that the stack left does not
/// hold.
pub(crate) const TOO_DEEP_FOR_STACK: &str =
    "The expression is nested too deeply for the stack that is left";

pub(crate) struct Parser<'a, 'p> {
    src: &'a str,
    positions: Positions<'a>,
    lexer: Lexer<'a>,
    node: Sym,
    prev_end: usize,
    purpose: Purpose,
    /// What the parse counts: the bytes it reads and the nodes it makes.
    visits: &'a mut Visits<'p>,
    /// Depth of the tree being built (nested `expression` calls and the operators applied in
    /// each), bounded by [`MAX_NESTING`].
    depth: usize,
    pub errors: Vec<Error>,
    pub warnings: Vec<Diagnostic>,
}

/// What [`parse`] gives.
pub(crate) struct Parsed {
    pub raw: Result<Raw>,
    /// The errors recovered from.
    pub errors: Vec<Error>,
    pub warnings: Vec<Diagnostic>,
    /// The comments, and the literals whose white space is their own, in order.
    pub marks: Vec<Mark>,
}

/// Parses `src` into a raw tree, counting `visits`: one for each byte it reads, and
/// [`NODE`] for each node it makes.
pub(crate) fn parse<'a>(src: &'a str, purpose: Purpose, visits: &'a mut Visits<'_>) -> Parsed {
    let mut parser = Parser {
        src,
        positions: Positions::new(src),
        lexer: Lexer::new(src, purpose != Purpose::Eval),
        node: Sym {
            kind: SymKind::End,
            span: Span::new(0, 0),
            docs: Vec::new(),
        },
        prev_end: 0,
        purpose,
        visits,
        depth: 0,
        errors: Vec::new(),
        warnings: Vec::new(),
    };
    // An evaluation reads the mark as jsonata-js does, as part of the first name, so that `a` is
    // the field `\u{feff}a`. Tooling is told of the mark, and of the rest as it was meant.
    if purpose != Purpose::Eval && src.starts_with(BYTE_ORDER_MARK) {
        let mark = Span::new(0, BYTE_ORDER_MARK.len_utf8());
        parser
            .warnings
            .push(Diagnostic::warning("W0104", mark, &[]));
        if purpose == Purpose::Recover {
            parser.lexer.skip(mark.end);
        }
    }
    let raw = parser.parse_root();
    for doc in parser.lexer.take_trailing_docs() {
        parser
            .warnings
            .push(Diagnostic::warning("W0101", doc.span, &[]));
    }
    Parsed {
        raw,
        errors: parser.errors,
        warnings: parser.warnings,
        marks: parser.lexer.marks,
    }
}

impl Parser<'_, '_> {
    fn parse_root(&mut self) -> PResult<Raw> {
        self.advance(None, false)?;
        let expr = self.expression(0)?;
        if !matches!(self.node.kind, SymKind::End) {
            let err = self.error_at_node("S0201");
            self.handle_error(err)?;
        }
        Ok(expr)
    }

    fn error_at_node(&self, code: &str) -> Error {
        let mut err = Error::new(code);
        if let Some(value) = self.node.value() {
            err = err.with("token", value);
        }
        self.located(err, self.node.span, self.node.span.end)
    }

    /// `err` at `span`, with the position of a byte offset into the text.
    fn located(&self, err: Error, span: Span, position_byte: usize) -> Error {
        err.at(span, self.positions.at(position_byte))
    }

    fn end_span(&self) -> Span {
        Span::new(self.src.len(), self.src.len())
    }

    /// Records an error. In recover mode the rest of the input is skipped and parsing carries
    /// on from an error marker; otherwise the error aborts parsing.
    fn handle_error(&mut self, err: Error) -> PResult<Raw> {
        if self.purpose != Purpose::Recover {
            return Err(err);
        }
        self.drain();
        let span = err.span().unwrap_or(self.end_span());
        self.errors.push(err.clone());
        self.node = Sym {
            kind: SymKind::Error,
            span,
            docs: Vec::new(),
        };
        Ok(Raw::new(
            RawKind::Error {
                error: Some(Box::new(err)),
                lhs: None,
            },
            span,
            span.end,
        ))
    }

    /// Consumes the remaining tokens (the reference implementation attaches them to errors).
    /// Lexer errors in the rest of the input are ignored: the input ends here either way.
    fn drain(&mut self) {
        self.lexer.finish();
    }

    fn advance(&mut self, expect: Option<&str>, infix: bool) -> PResult<()> {
        if let Some(id) = expect
            && self.node.id() != id
        {
            let code = if matches!(self.node.kind, SymKind::End) {
                "S0203"
            } else {
                "S0202"
            };
            let err = self.error_at_node(code).with("value", id);
            self.handle_error(err)?;
            return Ok(());
        }
        for doc in std::mem::take(&mut self.node.docs) {
            self.warnings
                .push(Diagnostic::warning("W0101", doc.span, &[]));
        }
        if !matches!(self.node.kind, SymKind::Error) {
            self.prev_end = self.prev_end.max(self.node.span.end);
        }
        match self.lexer.next(infix, self.visits) {
            Ok(None) => {
                self.node = Sym {
                    kind: SymKind::End,
                    span: self.end_span(),
                    docs: Vec::new(),
                };
            }
            Ok(Some(tok)) => {
                if let TokKind::Op(op) = tok.kind
                    && is_unknown_operator(op)
                {
                    let err = Error::new("S0204").with("token", op);
                    let err = self.located(err, tok.span, tok.span.end);
                    self.handle_error(err)?;
                    return Ok(());
                }
                self.node = Sym {
                    kind: SymKind::Tok(tok.kind),
                    span: tok.span,
                    docs: tok.docs,
                };
            }
            Err(err) => {
                // jlens extension: lexer errors are recoverable too.
                self.handle_error(err)?;
            }
        }
        Ok(())
    }

    fn annotation(&mut self, docs: &[DocComment]) -> Option<Box<Annotation>> {
        let mut merged: Option<Annotation> = None;
        for doc in docs {
            let a = annotation::parse_doc(doc, &mut self.warnings);
            match &mut merged {
                Some(m) => m.merge(a),
                None => merged = Some(a),
            }
        }
        merged.map(Box::new)
    }

    /// Pratt's algorithm.
    fn expression(&mut self, rbp: u8) -> PResult<Raw> {
        let depth = self.depth;
        self.deeper()?;
        let result = crate::stack::grow_natively(|| self.expression_inner(rbp));
        // Also undoes the levels added by the operators of this expression.
        self.depth = depth;
        result
    }

    /// [`expression`](Parser::expression), in a box made first: `Box::new` would copy the tree
    /// it is given in the frame of the function that calls it, which every level of a nested
    /// expression passes (0.40 #40).
    #[inline(never)]
    fn expression_boxed(&mut self, rbp: u8) -> PResult<Box<Raw>> {
        let slot = Box::new_uninit();
        match self.expression(rbp) {
            Ok(raw) => Ok(Box::write(slot, raw)),
            Err(err) => Err(err),
        }
    }

    /// Adds a node, and a level, to the tree being built, failing with `U1001` past
    /// [`MAX_NESTING`].
    fn deeper(&mut self) -> PResult<()> {
        if self.depth >= MAX_NESTING || crate::stack::exhausted() {
            return Err(self.too_deep());
        }
        self.depth += 1;
        self.visits.add(NODE)
    }

    #[cold]
    fn too_deep(&self) -> Error {
        if self.purpose == Purpose::Eval && self.depth < MAX_NESTING {
            return Error::new("D1011");
        }
        // On WebAssembly the stack may end before the levels do.
        let message = match self.depth < MAX_NESTING {
            true => TOO_DEEP_FOR_STACK.to_owned(),
            false => {
                format!("The expression is nested too deeply (the limit is {MAX_NESTING} levels)")
            }
        };
        let err = Error::new("U1001").with("message", message);
        self.located(err, self.node.span, self.node.span.end)
    }

    fn expression_inner(&mut self, rbp: u8) -> PResult<Raw> {
        let docs = std::mem::take(&mut self.node.docs);
        let t = self.node.clone();
        // After a prefix operator that parses an operand, the next token is in prefix position,
        // so `/` starts a regular expression: `(/ab/)`, `[/a/, /b/]` (jsonata-js main, #860).
        let infix = !matches!(
            t.kind,
            SymKind::Tok(TokKind::Op("-" | "(" | "[" | "{" | "|"))
        );
        self.advance(None, infix)?;
        let mut left = self.nud(t)?;
        let annotation = self.annotation(&docs);
        let inner = if annotation.is_some() {
            rbp.max(ANNOTATION_BP)
        } else {
            rbp
        };
        while inner < self.node.lbp() {
            left = self.led_step(left)?;
        }
        if let Some(a) = annotation {
            match &mut left.annotation {
                Some(existing) => {
                    let mut outer = *a;
                    outer.merge(*existing.clone());
                    **existing = outer;
                }
                None => left.annotation = Some(a),
            }
            while rbp < self.node.lbp() {
                left = self.led_step(left)?;
            }
        }
        Ok(left)
    }

    /// Applies the operator at the current symbol to `left`: one more level of the tree, so that
    /// a long chain such as `1 + 2 + … + 5000` cannot build a tree deeper than the limit.
    fn led_step(&mut self, left: Raw) -> PResult<Raw> {
        self.deeper()?;
        let t = self.node.clone();
        self.advance(None, false)?;
        self.led(t, left)
    }

    fn span_from(&self, start: usize) -> Span {
        Span::new(start, self.prev_end.max(start))
    }

    /// The node a symbol in prefix position starts. Out of line, as `led`, with the arms that
    /// nest in functions of their own, so that the frame each level of a nested expression
    /// passes stays small (0.40 #40).
    #[inline(never)]
    fn nud(&mut self, t: Sym) -> PResult<Raw> {
        let start = t.span.start;
        let pos = t.span.end;
        let kind = match t.kind {
            SymKind::Tok(TokKind::Name(value)) => RawKind::Name { value },
            SymKind::Tok(TokKind::Variable(value)) => RawKind::Variable { value },
            SymKind::Tok(TokKind::Str(value)) => RawKind::String { value },
            SymKind::Tok(TokKind::Number(value)) => RawKind::Number { value },
            SymKind::Tok(TokKind::Value(value)) => RawKind::Value { value },
            SymKind::Tok(TokKind::Regex { pattern, flags }) => RawKind::Regex { pattern, flags },
            SymKind::End => return Ok(Raw::new(RawKind::End, t.span, t.span.end)),
            SymKind::Tok(TokKind::TemplateOpen(open)) => RawKind::Template {
                parts: self.template_parts(open)?,
            },
            // Only valid inside a template string, which `template_parts` reads.
            SymKind::Tok(TokKind::TemplateText(_) | TokKind::TemplateEnd(_)) => {
                return self.prefix_error(&t);
            }
            SymKind::Tok(TokKind::Op(op)) => match op {
                // keywords used as field names
                "and" | "or" | "in" => RawKind::Name {
                    value: op.to_owned(),
                },
                "-" => RawKind::Negate {
                    expr: self.expression_boxed(70)?,
                },
                "*" => RawKind::Wildcard,
                "**" => RawKind::Descendant,
                "%" => RawKind::Parent,
                "(" => self.block()?,
                "[" => self.array()?,
                "{" => RawKind::Object {
                    pairs: self.object_pairs()?,
                },
                "|" => self.transform()?,
                _ => return self.prefix_error(&t),
            },
            // An expression starting at the error marker: reuse the error already recorded
            // instead of reporting a spurious S0211 as jsonata-js does.
            SymKind::Error => RawKind::Error {
                error: self.errors.last().cloned().map(Box::new),
                lhs: None,
            },
        };
        Ok(Raw::new(kind, self.span_from(start), pos))
    }

    /// `(a; b)`, past its `(`.
    #[inline(never)]
    fn block(&mut self) -> PResult<RawKind> {
        let mut exprs = Vec::new();
        while self.node.id() != ")" {
            self.push_expression(&mut exprs)?;
            if self.node.id() != ";" {
                break;
            }
            self.advance(Some(";"), false)?;
        }
        self.advance(Some(")"), true)?;
        Ok(RawKind::Block { exprs })
    }

    /// `[a, b..c]`, past its `[`.
    #[inline(never)]
    fn array(&mut self) -> PResult<RawKind> {
        let mut items = Vec::new();
        if self.node.id() != "]" {
            loop {
                self.push_expression(&mut items)?;
                if self.node.id() == ".." {
                    let range_pos = self.node.span.end;
                    self.advance(Some(".."), false)?;
                    let rhs = self.expression_boxed(0)?;
                    let lhs = Box::new(items.pop().expect("an item"));
                    self.visits.add(NODE)?;
                    items.push(range(lhs, rhs, range_pos));
                }
                if self.node.id() != "," {
                    break;
                }
                self.advance(Some(","), false)?;
            }
        }
        self.advance(Some("]"), true)?;
        Ok(RawKind::Array { items })
    }

    /// `|pattern|update, delete|`, past its first `|`.
    #[inline(never)]
    fn transform(&mut self) -> PResult<RawKind> {
        let pattern = self.expression_boxed(0)?;
        self.advance(Some("|"), false)?;
        let update = self.expression_boxed(0)?;
        let mut delete = None;
        if self.node.id() == "," {
            self.advance(Some(","), false)?;
            delete = Some(self.expression_boxed(0)?);
        }
        self.advance(Some("|"), false)?;
        Ok(RawKind::Transform {
            pattern,
            update,
            delete,
        })
    }

    /// Parses an expression onto the end of `list`: out of line, so that the expression is not
    /// in the frame of the function that keeps the list.
    #[inline(never)]
    fn push_expression(&mut self, list: &mut Vec<Raw>) -> PResult<()> {
        let raw = self.expression(0)?;
        list.push(raw);
        Ok(())
    }

    /// The parts of a template string, up to and past its closing delimiter: the lexer gives its
    /// pieces of text, and the tokens of each `{...}` between them.
    fn template_parts(&mut self, open: &'static str) -> PResult<Vec<RawPart>> {
        let errors = self.errors.len();
        let mut parts = Vec::new();
        loop {
            match &self.node.kind {
                SymKind::Tok(TokKind::TemplateText(text)) => {
                    self.visits.add(NODE)?;
                    parts.push(RawPart::Text(text.clone()));
                    self.advance(None, false)?;
                }
                SymKind::Tok(TokKind::Op("{")) => {
                    let start = self.node.span.start;
                    self.advance(None, false)?;
                    // `{}` adds nothing.
                    let expression = if self.node.id() == "}" {
                        None
                    } else {
                        Some(self.expression(0)?)
                    };
                    self.advance(Some("}"), false)?;
                    if let Some(expression) = expression {
                        let span = self.span_from(start);
                        parts.push(RawPart::Expr { expression, span });
                    }
                }
                SymKind::Tok(TokKind::TemplateEnd(_)) => {
                    self.advance(None, true)?;
                    return Ok(parts);
                }
                SymKind::End if self.errors.len() == errors => {
                    // The input ended inside the text.
                    let close = if open == "«" { "»" } else { ">>" };
                    let err = Error::new("S0107").with("value", close);
                    let err = self.located(err, self.node.span, self.node.span.end);
                    self.handle_error(err)?;
                    return Ok(parts);
                }
                // Recover mode only: an error inside `{}` has been recorded and the rest of the
                // input skipped, so the parts read so far are kept.
                _ => return Ok(parts),
            }
        }
    }

    /// S0211: a symbol that cannot start an expression.
    fn prefix_error(&mut self, t: &Sym) -> PResult<Raw> {
        let mut err = Error::new("S0211");
        if let Some(value) = t.value() {
            err = err.with("token", value);
        }
        let err = self.located(err, t.span, t.span.end);
        if self.purpose != Purpose::Recover {
            return Err(err);
        }
        self.drain();
        self.errors.push(err.clone());
        Ok(Raw::new(
            RawKind::Error {
                error: Some(Box::new(err)),
                lhs: None,
            },
            t.span,
            t.span.end,
        ))
    }

    #[inline(never)]
    fn object_pairs(&mut self) -> PResult<Vec<(Raw, Raw)>> {
        let mut pairs = Vec::new();
        if self.node.id() != "}" {
            loop {
                let name = self.expression(0)?;
                self.advance(Some(":"), false)?;
                let value = self.expression(0)?;
                pairs.push((name, value));
                if self.node.id() != "," {
                    break;
                }
                self.advance(Some(","), false)?;
            }
        }
        self.advance(Some("}"), true)?;
        Ok(pairs)
    }

    /// The node an operator makes of `left` and what follows it.
    #[inline(never)]
    fn led(&mut self, t: Sym, left: Raw) -> PResult<Raw> {
        let start = left.span.start;
        let pos = t.span.end;
        let op = t.id();
        let kind = match op {
            "(error)" => {
                let (span, pos) = (left.span, left.pos);
                return Ok(Raw::new(
                    RawKind::Error {
                        error: None,
                        lhs: Some(Box::new(left)),
                    },
                    span,
                    pos,
                ));
            }
            "??" | "?:" => {
                // The right side extends as far as possible, like jsonata-js. The left side is
                // not copied into a condition, as jsonata-js does: nesting would double the tree.
                let rhs = self.expression_boxed(0)?;
                RawKind::Binary {
                    op,
                    lhs: Box::new(left),
                    rhs,
                }
            }
            "(" => return self.call(t, left),
            "[" => {
                if self.node.id() == "]" {
                    // `[]`: keep singleton arrays in the output.
                    let mut left = left;
                    self.visits.add(mark_keep_array(&mut left))?;
                    self.advance(Some("]"), false)?;
                    left.span = self.span_from(start);
                    return Ok(left);
                }
                let rhs = self.expression_boxed(0)?;
                self.advance(Some("]"), true)?;
                RawKind::Binary {
                    op: "[",
                    lhs: Box::new(left),
                    rhs,
                }
            }
            "^" => {
                self.advance(Some("("), false)?;
                let mut terms = Vec::new();
                loop {
                    let mut descending = false;
                    if self.node.id() == "<" {
                        self.advance(Some("<"), false)?;
                    } else if self.node.id() == ">" {
                        descending = true;
                        self.advance(Some(">"), false)?;
                    }
                    terms.push((descending, self.expression(0)?));
                    if self.node.id() != "," {
                        break;
                    }
                    self.advance(Some(","), false)?;
                }
                self.advance(Some(")"), false)?;
                RawKind::Sort {
                    lhs: Box::new(left),
                    terms,
                }
            }
            "{" => RawKind::Group {
                lhs: Box::new(left),
                pairs: self.object_pairs()?,
            },
            ":=" => {
                if !matches!(left.kind, RawKind::Variable { .. }) {
                    let err = Error::new("S0212").with("token", left.token_value(self.src));
                    let err = self.located(err, left.span, left.pos);
                    return self.handle_error(err);
                }
                let rhs = self.expression_boxed(t.lbp() - 1)?;
                RawKind::Binary {
                    op: ":=",
                    lhs: Box::new(left),
                    rhs,
                }
            }
            "@" | "#" => {
                let rhs = self.expression_boxed(80)?;
                if !matches!(rhs.kind, RawKind::Variable { .. }) {
                    let err = Error::new("S0214").with("token", op);
                    let err = self.located(err, rhs.span, rhs.pos);
                    return self.handle_error(err);
                }
                RawKind::Binary {
                    op,
                    lhs: Box::new(left),
                    rhs,
                }
            }
            "?" => {
                let then = self.expression_boxed(0)?;
                let mut otherwise = None;
                if self.node.id() == ":" {
                    self.advance(Some(":"), false)?;
                    otherwise = Some(self.expression_boxed(0)?);
                }
                RawKind::Condition {
                    condition: Box::new(left),
                    then,
                    otherwise,
                }
            }
            _ => {
                // `.`, arithmetic, comparison, `and`/`or`/`in`, `&`, `~>`
                let rhs = self.expression_boxed(t.lbp())?;
                RawKind::Binary {
                    op,
                    lhs: Box::new(left),
                    rhs,
                }
            }
        };
        Ok(Raw::new(kind, self.span_from(start), pos))
    }

    /// Function call, partial application or lambda definition: `left(args)`.
    #[inline(never)]
    fn call(&mut self, t: Sym, left: Raw) -> PResult<Raw> {
        let start = left.span.start;
        let mut args = Vec::new();
        let mut partial = false;
        if self.node.id() != ")" {
            loop {
                if self.node.is_op("?") {
                    partial = true;
                    self.visits.add(NODE)?;
                    args.push(Raw::new(
                        RawKind::Placeholder,
                        self.node.span,
                        self.node.span.end,
                    ));
                    self.advance(Some("?"), false)?;
                } else {
                    self.push_expression(&mut args)?;
                }
                if self.node.id() != "," {
                    break;
                }
                self.advance(Some(","), false)?;
            }
        }
        self.advance(Some(")"), true)?;

        let is_lambda =
            matches!(&left.kind, RawKind::Name { value } if value == "function" || value == "λ");
        if !is_lambda {
            return Ok(Raw::new(
                RawKind::Function {
                    procedure: Box::new(left),
                    args,
                    partial,
                },
                self.span_from(start),
                t.span.end,
            ));
        }

        for (index, arg) in args.iter().enumerate() {
            if !matches!(arg.kind, RawKind::Variable { .. }) {
                let err = Error::new("S0208")
                    .with("token", arg.token_value(self.src))
                    .with("value", index + 1);
                let err = self.located(err, arg.span, arg.pos);
                self.handle_error(err)?;
            }
        }
        let mut signature = None;
        if self.node.id() == "<" {
            let sig_start = self.node.span.start;
            let mut depth = 1;
            let mut text = String::from("<");
            while depth > 0 && self.node.id() != "{" && self.node.id() != "(end)" {
                self.advance(None, false)?;
                match self.node.id() {
                    ">" => depth -= 1,
                    "<" => depth += 1,
                    _ => {}
                }
                if !matches!(self.node.kind, SymKind::End | SymKind::Error) {
                    text.push_str(&self.src[self.node.span.start..self.node.span.end]);
                }
            }
            self.advance(Some(">"), false)?;
            match Signature::parse_within(&text, self.visits)? {
                Ok(sig) => signature = Some(Box::new(sig)),
                Err(err) => {
                    let offset = err
                        .detail("offset")
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0) as usize;
                    // As jsonata-js: the end of `<` plus the UTF-16 offset in the signature's
                    // tokens, put together without the white space between them.
                    let into: usize = text.chars().take(offset).map(char::len_utf16).sum();
                    let at = self.positions.at(sig_start + 1) + into;
                    let err = err.at(Span::new(sig_start, self.prev_end), at);
                    return self.handle_error(err);
                }
            }
        }
        self.advance(Some("{"), false)?;
        let body = self.expression_boxed(0)?;
        self.advance(Some("}"), false)?;
        Ok(Raw::new(
            RawKind::Lambda {
                params: args,
                signature,
                body,
            },
            self.span_from(start),
            t.span.end,
        ))
    }
}

/// Applies the `[]` modifier to the step that the predicates in `raw` filter, and returns how
/// many they are.
fn mark_keep_array(mut raw: &mut Raw) -> usize {
    let mut predicates = 0;
    while let RawKind::Binary { op: "[", lhs, .. } = &mut raw.kind {
        raw = lhs;
        predicates += 1;
    }
    raw.keep_array = true;
    predicates
}

/// `lhs..rhs`, an item of an array constructor.
#[inline(never)]
fn range(lhs: Box<Raw>, rhs: Box<Raw>, pos: usize) -> Raw {
    let span = lhs.span.to(rhs.span);
    Raw::new(RawKind::Binary { op: "..", lhs, rhs }, span, pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole raw tree is held while it is processed, and the list of an array's items keeps
    /// up to three times theirs as it grows: a node was 128 bytes with the signature of a lambda
    /// in it (0.40 #71).
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_raw_node_is_small() {
        assert!(size_of::<Raw>() <= 96, "{} bytes", size_of::<Raw>());
    }
}
