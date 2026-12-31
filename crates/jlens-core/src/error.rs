//! Errors, error codes and diagnostics.
//!
//! Error codes and message templates follow jsonata-js (`src/jsonata.js`, MIT) so
//! that callers can rely on the same stable codes as other JSONata implementations.

use std::fmt;
use std::io::{self, Write};

use serde::Serialize;
use serde_json::{Map, Value as JsonValue};

use crate::ast::Span;
use crate::value::json_number;

/// Result type used throughout jlens-core.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error raised while compiling or evaluating a JSONata expression.
///
/// Every error carries a stable JSONata error code (for example `S0201` for a syntax error or
/// `T2001` for a type error), so callers can match on codes rather than on messages. Extra
/// details (such as `token` or `value`) fill in the code's message template.
#[derive(Clone, PartialEq, thiserror::Error)]
pub struct Error(Box<ErrorInner>);

struct ErrorInner {
    code: String,
    position: Option<usize>,
    span: Option<Span>,
    details: Map<String, JsonValue>,
}

// A detail can be a value as deep as a result (`T2001` on an array 990 levels deep), which
// `serde_json` would show, clone, compare and drop by recursion, overflowing a small stack, such as
// a thread of 128 KiB (0.39 #39).
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ErrorInner {
            code,
            position,
            span,
            details,
        } = &*self.0;
        f.debug_struct("Error")
            .field("code", code)
            .field("position", position)
            .field("span", span)
            .field("details", &crate::json::ShownFields(details))
            .finish()
    }
}

impl Clone for ErrorInner {
    fn clone(&self) -> Self {
        ErrorInner {
            code: self.code.clone(),
            position: self.position,
            span: self.span,
            details: self
                .details
                .iter()
                .map(|(k, v)| (k.clone(), crate::json::clone_json(v)))
                .collect(),
        }
    }
}

impl PartialEq for ErrorInner {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
            && self.position == other.position
            && self.span == other.span
            && self.details.len() == other.details.len()
            && self.details.iter().all(|(k, v)| {
                other
                    .details
                    .get(k)
                    .is_some_and(|w| crate::json::json_eq(v, w))
            })
    }
}

impl Drop for ErrorInner {
    fn drop(&mut self) {
        if self.details.values().any(|v| v.is_array() || v.is_object()) {
            std::mem::take(&mut self.details)
                .into_iter()
                .for_each(|(_, v)| crate::drop_json(v));
        }
    }
}

impl Serialize for Error {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        // The code, the position and the span when there are, the details, and the message. A
        // detail serializes as `json::Deep` does, growing the stack: `serde_json` would recurse
        // a few frames per level (0.40 #32).
        use serde::ser::SerializeMap;
        let inner = &*self.0;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("code", &inner.code)?;
        if let Some(position) = inner.position {
            map.serialize_entry("position", &position)?;
        }
        if let Some(span) = &inner.span {
            map.serialize_entry("span", span)?;
        }
        for (key, value) in &inner.details {
            map.serialize_entry(key, &crate::json::Deep(value, 0))?;
        }
        map.serialize_entry("message", &self.message())?;
        map.end()
    }
}

/// The position of a node of a text that is not the expression's: `$eval`'s, whose functions
/// outlive its call, or the composition's that `~>` builds. An offset into it says nothing of the
/// expression (0.41 #24).
pub(crate) const UNPLACED: usize = usize::MAX;

impl Error {
    /// Creates an error with the given code and no details.
    pub fn new(code: impl Into<String>) -> Self {
        Error(Box::new(ErrorInner {
            code: code.into(),
            position: None,
            span: None,
            details: Map::new(),
        }))
    }

    /// Adds a detail used by the message template (for example `token` or `value`). A whole
    /// number is an integer, as in a result, whatever its type here: 2, not 2.0.
    pub fn with(mut self, key: &str, value: impl Into<JsonValue>) -> Self {
        let value = match value.into() {
            JsonValue::Number(n) if n.is_f64() => json_number(n.as_f64().unwrap_or_default()),
            value => value,
        };
        if let Some(replaced) = self.0.details.insert(key.to_owned(), value) {
            crate::drop_json(replaced);
        }
        self
    }

    /// Sets the location of the error. `position` is the JSONata-compatible position (a UTF-16
    /// offset into the source); `span` is the byte range of the offending text.
    pub(crate) fn located(mut self, source: &str, span: Span, position_byte: usize) -> Self {
        self.0.position = Some(utf16_offset(source, position_byte));
        self.0.span = Some(span);
        self
    }

    /// Sets the location of the error, whose UTF-16 position is known: that of a node, or one that
    /// [`Positions`](crate::offsets::Positions) gives.
    ///
    /// At a node of another text ([`UNPLACED`]) it stays without one, for the call or the `~>` of
    /// the expression that runs that text to place it.
    pub(crate) fn at(mut self, span: Span, position: usize) -> Self {
        if position == UNPLACED {
            return self;
        }
        self.0.position = Some(position);
        self.0.span = Some(span);
        self
    }

    /// Drops the location and the token, for an error that leaves the source it was located in
    /// (the text of `$eval`), so that the caller locates it in its own.
    pub(crate) fn unlocated(mut self) -> Self {
        self.0.position = None;
        self.0.span = None;
        if let Some(token) = self.0.details.remove("token") {
            crate::drop_json(token);
        }
        self
    }

    pub(crate) fn at_if_missing(self, span: Span, position: usize) -> Self {
        if self.0.position.is_none() {
            self.at(span, position)
        } else {
            self
        }
    }

    pub(crate) fn with_token_if_missing(self, token: impl Into<JsonValue>) -> Self {
        if self.0.details.contains_key("token") {
            self
        } else {
            self.with("token", token)
        }
    }

    /// The JSONata error code, such as `S0201`.
    pub fn code(&self) -> &str {
        &self.0.code
    }

    /// The human-readable message, built from the code's template and the error details.
    pub fn message(&self) -> String {
        written(|out| self.write_message(out))
    }

    /// The [`message`](Error::message) when it takes at most `limit` bytes; past them, what they
    /// hold of it, and `false`. No more of it is written: a message that quotes another's as
    /// JSON text can take twice its bytes, and six times (0.40 #71).
    pub(crate) fn message_within(&self, limit: usize) -> (String, bool) {
        written_within(limit, |out| self.write_message(out))
    }

    fn write_message(&self, out: &mut impl Write) -> io::Result<()> {
        let detail = |key| self.0.details.get(key).and_then(JsonValue::as_str);
        let given = detail("message");
        // The lexer's S0302 is an unterminated literal; the regex engine's carries the pattern
        // and its own reason, as JavaScript's SyntaxError does (0.36 #23).
        if let ("S0302", Some(reason), Some(pattern)) =
            (self.0.code.as_str(), given, detail("value"))
        {
            return write!(
                out,
                "Invalid regular expression: /{pattern}/{}: {reason}",
                detail("flags").unwrap_or_default()
            );
        }
        // A `message` the template does not take is the message: that of a host function's
        // error, which may carry a code of the catalog without its template's details
        // (0.38 #8).
        match template(&self.0.code) {
            Some(template) if given.is_none() || template.contains("message}}") => {
                populate(out, template, &self.0.details)
            }
            _ => out.write_all(given.unwrap_or("Unknown error").as_bytes()),
        }
    }

    /// Position in the expression source where the error was detected, if known.
    ///
    /// Like jsonata-js, this is an offset in UTF-16 code units, usually pointing just after the
    /// offending token. Use [`Error::span`] for byte ranges.
    pub fn position(&self) -> Option<usize> {
        self.0.position
    }

    /// Byte range of the offending source text, if known.
    pub fn span(&self) -> Option<Span> {
        self.0.span
    }

    /// The token involved in the error, if any.
    pub fn token(&self) -> Option<String> {
        self.0.details.get("token").map(|t| match t {
            JsonValue::String(s) => s.clone(),
            other => crate::json::json_text(other),
        })
    }

    /// The value involved in the error, if any.
    pub fn value(&self) -> Option<&JsonValue> {
        self.0.details.get("value")
    }

    /// Any other detail of the error, by name (for example `index` or `functionName`).
    pub fn detail(&self, key: &str) -> Option<&JsonValue> {
        self.0.details.get(key)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.0.code, self.message())?;
        if let Some(pos) = self.0.position {
            write!(f, " (at position {pos})")?;
        }
        Ok(())
    }
}

/// Converts a byte offset into a UTF-16 code unit offset, by reading the text up to it: for more
/// than one offset into a text, [`Positions`](crate::offsets::Positions).
pub(crate) fn utf16_offset(source: &str, byte: usize) -> usize {
    let byte = byte.min(source.len());
    let mut end = byte;
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    #[cfg(test)]
    COUNTED.with(|counted| counted.set(counted.get() + end));
    source[..end].encode_utf16().count()
}

#[cfg(test)]
thread_local! {
    static COUNTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The bytes that [`utf16_offset`] has read in this thread.
#[cfg(test)]
pub(crate) fn counted_bytes() -> usize {
    COUNTED.with(std::cell::Cell::get)
}

/// The text `write` writes. A vector takes all it is given, so only the text can fail to be
/// UTF-8, and it is made of strings.
fn written(write: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> String {
    let mut out = Vec::new();
    let _ = write(&mut out);
    String::from_utf8(out).unwrap_or_default()
}

/// The text `write` writes when it takes at most `limit` bytes; past them, what they hold of it,
/// and `false`.
pub(crate) fn written_within(
    limit: usize,
    write: impl FnOnce(&mut Within) -> io::Result<()>,
) -> (String, bool) {
    let mut out = Within {
        text: Vec::new(),
        limit,
    };
    let whole = write(&mut out).is_ok();
    // The limit may fall inside a character.
    let end = match std::str::from_utf8(&out.text) {
        Ok(text) => text.len(),
        Err(e) => e.valid_up_to(),
    };
    out.text.truncate(end);
    (String::from_utf8(out.text).unwrap_or_default(), whole)
}

/// Text that takes at most `limit` bytes: a write of more takes what fits, and `write_all` fails.
pub(crate) struct Within {
    text: Vec<u8>,
    limit: usize,
}

impl Write for Within {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let fits = bytes.len().min(self.limit - self.text.len());
        self.text.extend_from_slice(&bytes[..fits]);
        Ok(fits)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Fills a message template: `{{{key}}}` inserts the raw detail, `{{key}}` its JSON form
/// (`undefined` when the detail is absent), exactly like jsonata-js.
fn populate(
    out: &mut impl Write,
    template: &str,
    details: &Map<String, JsonValue>,
) -> io::Result<()> {
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.write_all(&rest.as_bytes()[..start])?;
        let triple = rest[start..].starts_with("{{{");
        let (open, close) = if triple { (3, "}}}") } else { (2, "}}") };
        let Some(len) = rest[start + open..].find(close) else {
            return out.write_all(&rest.as_bytes()[start..]);
        };
        let key = &rest[start + open..start + open + len];
        match (details.get(key), triple) {
            (Some(JsonValue::String(s)), true) => out.write_all(s.as_bytes())?,
            (Some(v), _) => crate::json::write_json_text(out, v)?,
            (None, _) => out.write_all(b"undefined")?,
        }
        rest = &rest[start + open + len + close.len()..];
    }
    out.write_all(rest.as_bytes())
}

/// Severity of a [`Diagnostic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// The expression cannot be evaluated.
    Error,
    /// The expression can be evaluated, but something looks wrong (for example a misplaced
    /// annotation).
    Warning,
}

/// A problem found while parsing, with its location in the source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Diagnostic {
    /// How serious the problem is.
    pub severity: Severity,
    /// Stable code: a JSONata error code (`S0xxx`) or a jlens warning code (`W0xxx`).
    pub code: String,
    /// Human-readable description.
    pub message: String,
    /// Byte range of the offending source text.
    pub span: Span,
}

impl Diagnostic {
    /// A diagnostic with a catalog code; `details` fill the code's message template (string
    /// details are inserted as JSON strings by `{{name}}` and as raw text by `{{{name}}}`).
    pub fn new(severity: Severity, code: &str, span: Span, details: &[(&str, &str)]) -> Self {
        let mut d = Diagnostic::warning(code, span, details);
        d.severity = severity;
        d
    }

    pub(crate) fn warning(code: &str, span: Span, details: &[(&str, &str)]) -> Self {
        let mut map = Map::new();
        for (k, v) in details {
            map.insert((*k).to_owned(), JsonValue::String((*v).to_owned()));
        }
        Diagnostic {
            severity: Severity::Warning,
            code: code.to_owned(),
            message: written(|out| populate(out, template(code).unwrap_or("{{{message}}}"), &map)),
            span,
        }
    }
}

impl From<&Error> for Diagnostic {
    fn from(error: &Error) -> Self {
        Diagnostic {
            severity: Severity::Error,
            code: error.code().to_owned(),
            message: error.message(),
            span: error.span().unwrap_or_default(),
        }
    }
}

/// Error category, derived from the first letter of the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Category {
    /// `S` — static (syntax) errors, raised while compiling.
    Static,
    /// `T` — type errors, raised while evaluating.
    Type,
    /// `D` — dynamic errors, raised while evaluating.
    Dynamic,
    /// `U` — errors raised by user-defined guardrails (limits, cancellation), by the `jlens`
    /// command-line interface for input that is not valid JSON (`U2001`), and by the C API of
    /// the Java package (`U2001` to `U2005`).
    Guardrail,
    /// `W` — jlens warnings; they never stop evaluation.
    Warning,
}

/// One entry of the error catalog.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct CatalogEntry {
    /// The stable code, such as `S0201`.
    pub code: &'static str,
    /// The message template; `{{name}}` placeholders are filled from the error details.
    pub template: &'static str,
}

impl CatalogEntry {
    /// The category of this code.
    pub fn category(&self) -> Category {
        match self.code.as_bytes()[0] {
            b'S' => Category::Static,
            b'T' => Category::Type,
            b'D' => Category::Dynamic,
            b'U' => Category::Guardrail,
            _ => Category::Warning,
        }
    }
}

/// Every error and warning code jlens can report, with its message template.
pub fn catalog() -> &'static [CatalogEntry] {
    CATALOG
}

fn template(code: &str) -> Option<&'static str> {
    CATALOG.iter().find(|e| e.code == code).map(|e| e.template)
}

macro_rules! catalog {
    ($($code:literal => $template:literal,)*) => {
        static CATALOG: &[CatalogEntry] = &[$(CatalogEntry { code: $code, template: $template },)*];
    };
}

catalog! {
    "S0101" => "String literal must be terminated by a matching quote",
    "S0102" => "Number out of range: {{token}}",
    "S0103" => "Unsupported escape sequence: \\{{token}}",
    "S0104" => "The escape sequence \\u must be followed by 4 hex digits",
    "S0105" => "Quoted property name must be terminated with a backquote (`)",
    "S0106" => "Comment has no closing tag",
    "S0107" => "Template string must be terminated with {{value}}",
    "S0108" => "A } in template string text must be escaped as \\}",
    "S0201" => "Syntax error: {{token}}",
    "S0202" => "Expected {{value}}, got {{token}}",
    "S0203" => "Expected {{value}} before end of expression",
    "S0204" => "Unknown operator: {{token}}",
    "S0205" => "Unexpected token: {{token}}",
    "S0206" => "Unknown expression type: {{token}}",
    "S0207" => "Unexpected end of expression",
    "S0208" => "Parameter {{value}} of function definition must be a variable name (start with $)",
    "S0209" => "A predicate cannot follow a grouping expression in a step",
    "S0210" => "Each step can only have one grouping expression",
    "S0211" => "The symbol {{token}} cannot be used as a unary operator",
    "S0212" => "The left side of := must be a variable name (start with $)",
    "S0213" => "The literal value {{value}} cannot be used as a step within a path expression",
    "S0214" => "The right side of {{token}} must be a variable name (start with $)",
    "S0215" => "A context variable binding must precede any predicates on a step",
    "S0216" => "A context variable binding must precede the 'order-by' clause on a step",
    "S0217" => "The object representing the 'parent' cannot be derived from this expression",
    "S0301" => "Empty regular expressions are not allowed",
    "S0302" => "No terminating / in regular expression",
    "S0402" => "Choice groups containing parameterized types are not supported",
    "S0401" => "Type parameters can only be applied to functions and arrays",
    "S0500" => "Attempted to evaluate an expression containing syntax error(s)",
    "T0410" => "Argument {{index}} of function {{token}} does not match function signature",
    "T0411" => "Context value is not a compatible type with argument {{index}} of function {{token}}",
    "T0412" => "Argument {{index}} of function {{token}} must be an array of {{type}}",
    "D1001" => "Number out of range: {{value}}",
    "D1002" => "Cannot negate a non-numeric value: {{value}}",
    "T1003" => "Key in object structure must evaluate to a string; got: {{value}}",
    "D1004" => "Regular expression matches zero length string",
    "T1005" => "Attempted to invoke a non-function. Did you mean ${{{token}}}?",
    "T1006" => "Attempted to invoke a non-function",
    "T1007" => "Attempted to partially apply a non-function. Did you mean ${{{token}}}?",
    "T1008" => "Attempted to partially apply a non-function",
    "D1009" => "Multiple key definitions evaluate to same key: {{value}}",
    "T1010" => "The matcher function argument passed to function {{token}} does not return the correct object structure",
    "D1011" => "Stack overflow. Check for non-terminating recursive function.  Consider rewriting as tail-recursive",
    "D1012" => "Evaluation timeout after {{value}} milliseconds. Check for infinite loop",
    "D1013" => "Object property names starting with _jsonata_ are reserved for internal use: {{value}}",
    "D1014" => "The location in a transform expression can only match objects in the copy that is being transformed",
    "T2001" => "The left side of the {{token}} operator must evaluate to a number",
    "T2002" => "The right side of the {{token}} operator must evaluate to a number",
    "T2003" => "The left side of the range operator (..) must evaluate to an integer",
    "T2004" => "The right side of the range operator (..) must evaluate to an integer",
    "D2005" => "The left side of := must be a variable name (start with $)",
    "T2006" => "The right side of the function application operator ~> must be a function",
    "T2007" => "Type mismatch when comparing values {{value}} and {{value2}} in order-by clause",
    "T2008" => "The expressions within an order-by clause must evaluate to numeric or string values",
    "T2009" => "The values {{value}} and {{value2}} either side of operator {{token}} must be of the same data type",
    "T2010" => "The expressions either side of operator {{token}} must evaluate to numeric or string values",
    "T2011" => "The insert/update clause of the transform expression must evaluate to an object: {{value}}",
    "T2012" => "The delete clause of the transform expression must evaluate to a string or array of strings: {{value}}",
    "T2013" => "The transform expression clones the input object using the $clone() function.  This has been overridden in the current scope by a non-function.",
    "D2014" => "The size of the sequence allocated by the range operator (..) must not exceed 1e7.  Attempted to allocate {{value}}.",
    "D2015" => "The maximum sequence length of {{value}} was exceeded.",
    "D2016" => "The size of the string requested by the $pad function must not exceed 1e7.  Attempted to allocate {{value}}.",
    "D3001" => "Attempting to invoke string function on Infinity or NaN",
    "D3010" => "Second argument of replace function cannot be an empty string",
    "D3011" => "Fourth argument of replace function must evaluate to a positive number",
    "D3012" => "Attempted to replace a matched string with a non-string value",
    "D3020" => "Third argument of split function must evaluate to a positive number",
    "D3030" => "Unable to cast value to a number: {{value}}",
    "D3040" => "Third argument of match function must evaluate to a positive number",
    "D3050" => "The second argument of reduce function must be a function with at least two arguments",
    "D3060" => "The sqrt function cannot be applied to a negative number: {{value}}",
    "D3061" => "The power function has resulted in a value that cannot be represented as a JSON number: base={{value}}, exponent={{exp}}",
    "D3070" => "The single argument form of the sort function can only be applied to an array of strings or an array of numbers.  Use the second argument to specify a comparison function",
    "D3080" => "The picture string must only contain a maximum of two sub-pictures",
    "D3081" => "The sub-picture must not contain more than one instance of the 'decimal-separator' character",
    "D3082" => "The sub-picture must not contain more than one instance of the 'percent' character",
    "D3083" => "The sub-picture must not contain more than one instance of the 'per-mille' character",
    "D3084" => "The sub-picture must not contain both a 'percent' and a 'per-mille' character",
    "D3085" => "The mantissa part of a sub-picture must contain at least one character that is either an 'optional digit character' or a member of the 'decimal digit family'",
    "D3086" => "The sub-picture must not contain a passive character that is preceded by an active character and that is followed by another active character",
    "D3087" => "The sub-picture must not contain a 'grouping-separator' character that appears adjacent to a 'decimal-separator' character",
    "D3088" => "The sub-picture must not contain a 'grouping-separator' at the end of the integer part",
    "D3089" => "The sub-picture must not contain two adjacent instances of the 'grouping-separator' character",
    "D3090" => "The integer part of the sub-picture must not contain a member of the 'decimal digit family' that is followed by an instance of the 'optional digit character'",
    "D3091" => "The fractional part of the sub-picture must not contain an instance of the 'optional digit character' that is followed by a member of the 'decimal digit family'",
    "D3092" => "A sub-picture that contains a 'percent' or 'per-mille' character must not contain a character treated as an 'exponent-separator'",
    "D3093" => "The exponent part of the sub-picture must comprise only of one or more characters that are members of the 'decimal digit family'",
    "D3100" => "The radix of the formatBase function must be between 2 and 36.  It was given {{value}}",
    "D3110" => "The argument of the toMillis function must be an ISO 8601 formatted timestamp. Given {{value}}",
    "D3120" => "Syntax error in expression passed to function eval: {{value}}",
    "D3121" => "Dynamic error evaluating the expression passed to function eval: {{value}}",
    "D3130" => "Formatting or parsing an integer as a sequence starting with {{value}} is not supported by this implementation",
    "D3131" => "In a decimal digit pattern, all digits must be from the same decimal group",
    "D3132" => "Unknown component specifier {{value}} in date/time picture string",
    "D3133" => "The 'name' modifier can only be applied to months and days in the date/time picture string, not {{value}}",
    "D3134" => "The timezone integer format specifier cannot have more than four digits",
    "D3135" => "No matching closing bracket ']' in date/time picture string",
    "D3136" => "The date/time picture string is missing specifiers required to parse the timestamp",
    "D3137" => "{{{message}}}",
    "D3138" => "The $single() function expected exactly 1 matching result.  Instead it matched more.",
    "D3139" => "The $single() function expected exactly 1 matching result.  Instead it matched 0.",
    "D3140" => "Malformed URL passed to ${{{functionName}}}(): {{value}}",
    "D3141" => "{{{message}}}",
    "D3142" => "A width modifier in a date/time picture string cannot be greater than 100: {{value}}",
    "D3150" => "The timezone must be a number of hours and minutes, such as +0530: {{value}}",
    "U1001" => "{{{message}}}",
    "U1002" => "The function ${{{token}}} returned a promise: asynchronous functions are not supported",
    "U1003" => "The evaluation was cancelled",
    "U1004" => "The input could not be read: {{{message}}}",
    "U1005" => "A function passed to ${{{token}}} was called after ${{{token}}} returned",
    "U1006" => "The evaluation exceeded its budget of {{value}} steps",
    "U2001" => "The input is not valid JSON: {{{message}}}",
    "U2002" => "The {{{token}}} handle {{value}} is unknown: it was never created, or it was freed",
    "U2003" => "The expression is not valid UTF-8: {{{message}}}",
    "U2004" => "Internal error in jlens, please report it: {{{message}}}",
    "U2005" => "Invalid {{{token}}}: {{{message}}}",
    "W0101" => "This annotation is not attached to an expression and will be ignored",
    "W0102" => "Unknown annotation tag @{{{tag}}}; expected @label, @message or @id",
    "W0103" => "The value of annotation tag @{{{tag}}} should be a JSON string literal",
    "W0104" => "The text starts with a byte order mark (U+FEFF), which is read as part of a name unless taken out: save it without one",
    "W0201" => "Field {{token}} is not in the schema{{{hint}}}",
    "W0202" => "Unknown function ${{{token}}}{{{hint}}}",
    "W0203" => "Function ${{{token}}} takes {{{expected}}} but is given {{{count}}}",
    "W0204" => "Variable ${{{token}}} is not declared{{{hint}}}",
    "W0205" => "Argument {{{index}}} of ${{{token}}} is {{{type}}}, which does not match the signature {{{signature}}}",
    "W0206" => "The value {{{value}}} is not one of the allowed values{{{hint}}}",
    "W0207" => "The {{{side}}} side of {{{token}}} is {{{type}}}, which has no order",
    "W0208" => "The sides of {{{token}}} are {{{lhs}}} and {{{rhs}}}, which cannot be compared",
    "W0209" => "The {{{side}}} side of {{{token}}} is {{{type}}}, not a number",
    "W0210" => "The value {{{value}}} never equals {{{type}}}",
    "W0211" => "The operand of - is {{{type}}}, not a number",
    "W0212" => "The result is {{{type}}}, never {{{expected}}}",
    "W0213" => "The result may be {{{type}}}, not {{{expected}}}",
    "W0214" => "The result may be undefined, not {{{expected}}}, because of {{{token}}}",
    "W0215" => "The {{{side}}} of {{{token}}} {{{reason}}}; {{{hint}}}",
    "W0216" => "{{{token}}} is never evaluated: ~> calls the function before it, and gives what that returns; {{{hint}}}",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_follow_jsonata_templates() {
        let err = Error::new("S0202").with("token", ";").with("value", "]");
        assert_eq!(err.message(), r#"Expected "]", got ";""#);
        let err = Error::new("T1005").with("token", "sum");
        assert_eq!(
            err.message(),
            "Attempted to invoke a non-function. Did you mean $sum?"
        );
        assert_eq!(
            Error::new("S0211").message(),
            "The symbol undefined cannot be used as a unary operator"
        );
        // The regex engine's S0302 gives its reason, the lexer's the template.
        let err = Error::new("S0302")
            .with("value", "a")
            .with("flags", "uv")
            .with("message", "the flags 'u' and 'v' cannot be given together");
        assert_eq!(
            err.message(),
            "Invalid regular expression: /a/uv: the flags 'u' and 'v' cannot be given together"
        );
        assert_eq!(
            Error::new("S0302").message(),
            "No terminating / in regular expression"
        );
    }

    #[test]
    fn positions_are_utf16_offsets() {
        assert_eq!(utf16_offset("aé𝄞b", 1), 1);
        assert_eq!(utf16_offset("aé𝄞b", 3), 2);
        assert_eq!(utf16_offset("aé𝄞b", 7), 4);
    }

    #[test]
    fn catalog_codes_are_unique() {
        let mut codes: Vec<_> = catalog().iter().map(|e| e.code).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), catalog().len());
    }
}
