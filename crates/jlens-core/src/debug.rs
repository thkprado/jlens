//! Inspection helpers for the parsing pipeline, used by `jlens ast` and in tests.
//!
//! Modelled on the `Dump` tool from the jsonata-java walkthrough: they show the token stream,
//! the raw parse tree before post-processing, and the processed tree.

use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::ast::Span;
use crate::error::{Error, Result};
use crate::lexer::{Lexer, TokKind};
use crate::parser::Purpose;
use crate::value::Visits;

/// A token as shown by [`tokens`].
#[derive(Debug, Clone, Serialize)]
pub struct TokenInfo {
    /// `name`, `variable`, `string`, `number`, `value`, `regex`, `operator`, or `template`,
    /// `template-text` and `template-end` for the parts of a template string.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// The token's value.
    pub value: JsonValue,
    /// Byte range in the source.
    pub span: Span,
}

/// Tokenizes `source`.
///
/// The parser tells the lexer whether `/` may start a regular expression. This function
/// approximates that context: `/` is a division after an operand or a closing bracket, and a
/// regex anywhere else.
pub fn tokens(source: &str) -> Result<Vec<TokenInfo>> {
    let mut lexer = Lexer::new(source, true);
    let mut out = Vec::new();
    let mut infix = false;
    while let Some(tok) = lexer.next(infix, &mut Visits::unwatched())? {
        let (kind, value, operand) = match tok.kind {
            TokKind::Name(n) => ("name", n.into(), true),
            TokKind::Variable(v) => ("variable", v.into(), true),
            TokKind::Str(s) => ("string", s.into(), true),
            TokKind::Number(n) => ("number", n.into(), true),
            TokKind::Value(lit) => ("value", serde_json::to_value(lit).unwrap_or_default(), true),
            TokKind::Regex { pattern, flags } => {
                ("regex", format!("/{pattern}/{flags}").into(), true)
            }
            TokKind::Op(op) => ("operator", op.into(), matches!(op, ")" | "]" | "}")),
            TokKind::TemplateOpen(open) => ("template", open.into(), false),
            TokKind::TemplateText(text) => ("template-text", text.into(), false),
            TokKind::TemplateEnd(close) => ("template-end", close.into(), true),
        };
        infix = operand;
        out.push(TokenInfo {
            kind,
            value,
            span: tok.span,
        });
    }
    Ok(out)
}

/// The raw parse tree (before post-processing) as JSON, together with any recovered errors.
pub fn raw_tree(source: &str, recover: bool) -> Result<(JsonValue, Vec<Error>)> {
    let purpose = if recover {
        Purpose::Recover
    } else {
        Purpose::Compile
    };
    let parsed = crate::parser::parse(source, purpose, &mut Visits::unwatched());
    let raw = parsed.raw?;
    Ok((
        serde_json::to_value(&raw).unwrap_or_default(),
        parsed.errors,
    ))
}
