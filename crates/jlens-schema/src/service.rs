//! The language service: completion, diagnostics, hover and signature help for JSONata
//! expressions, driven by a [`Schema`].
//!
//! Offsets and spans are byte offsets into the expression text. Editors that count in UTF-16
//! (browsers) convert at the boundary; the Wasm package does that.

use jlens_core::ast::{BinaryOp, Node, NodeKind, Span, Stage};
use jlens_core::signature::{Repeat, Signature, match_arguments};
use jlens_core::{Ast, Diagnostic, FromObject, Severity, parse_recover_as_body};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use indexmap::IndexMap;

use crate::counted::looked;
use crate::room::{Limits, Room, Said, Source, listed};
use crate::shape::{
    Definitions, Field, Gathered, JsonType, Schema, Sh, Shape, Summaries, first_referred, hidden,
    in_order, members_of, offered, single, some_of,
};
use crate::typing::{Event, Form, Scope, Symbols, Ty, Walker, built_ins, declared_result};
use crate::values::{Values, distinct};

/// The identifier substituted for the word under the cursor before parsing.
const PLACEHOLDER: &str = "__jlens_cursor__";

const OPERATOR_CHARS: &str = ".[]{}(),@#;:?+-*/%|=<>^&!~\"'`";

/// What a completion item inserts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CompletionKind {
    /// A field of the context value.
    Field,
    /// A variable in scope.
    Variable,
    /// A built-in function, or a host function declared with
    /// [`LanguageService::with_function`].
    Function,
    /// `true`, `false`, `null`.
    Keyword,
    /// An operator (`and`, `or`, `in`, ...).
    Operator,
    /// A value of the enumeration (`enum` or `const`) of the left-hand side of `=`, `!=` or
    /// `in`, inserted as a JSONata literal.
    Value,
}

/// One completion suggestion.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionItem {
    /// The text shown in the list.
    pub label: String,
    /// What is suggested.
    pub kind: CompletionKind,
    /// A short description: the type of a field or variable, the signature of a function.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Longer documentation (Markdown).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<String>,
    /// The text to insert in place of the replaced range.
    pub insert_text: String,
}

/// Completion results.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Completions {
    /// The byte range the chosen item replaces (the word under the cursor).
    pub range: Span,
    /// The suggestions, best first.
    pub items: Vec<CompletionItem>,
    /// Where the values of an open domain ([`Shape::domain`]) would complete the expression:
    /// the application fetches them and offers them beside `items`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_request: Option<ValueRequest>,
}

/// A request for the values of an open domain, at a position where [`CompletionKind::Value`]
/// items are completed: the right of `=`, `!=` or `in` whose left-hand side has a
/// [`Shape::domain`]. The service stays synchronous; the application fetches the values
/// (filtered by `prefix`, cached as it sees fit) and writes each with [`ValueRequest::literal`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ValueRequest {
    /// The domain's identifier, as the schema declares it.
    pub domain: String,
    /// The path of the left-hand side in the schema (as [`Schema::shape_at`] reads it, such as
    /// `items[].type`), or `None` when it is not a field of the schema (a variable's shape).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What is typed so far: the word under the cursor, or, inside a string literal, its text
    /// between the opening quote and the cursor (as written, escapes included).
    pub prefix: String,
    /// The byte range a value replaces: the same as [`Completions::range`].
    pub range: Span,
    /// The quote a string value is written with: that of the literal being edited, or `"`.
    pub quote: char,
    /// The fields fixed to literals beside the value, in the order written: the comparisons
    /// joined to this one by `and` (through `or` and parentheses too), within the same predicate
    /// or, outside any, the whole expression. A domain whose values depend on another value
    /// reads it here, such as the group of `categories[group = 'X' and subgroup = '|']`.
    pub conditions: Vec<ValueCondition>,
    /// Whether the value is an element of the array on the right of `in`, where several values
    /// may be inserted, separated by commas.
    pub in_array: bool,
    /// The literals already in that array, which the application need not offer again, as the
    /// service leaves them out of the declared values it completes. Empty outside an array.
    pub listed: Vec<JsonValue>,
}

/// A field compared with literals beside the value a [`ValueRequest`] completes: by `=` (one
/// value) or `in` (the values of its array). Comparisons by `!=`, with a value that is not a
/// literal, or of something that is not a field of the schema are left out.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ValueCondition {
    /// The field's path in the schema, as [`ValueRequest::path`] writes it.
    pub path: String,
    /// The literal it is compared with, or those of the array it is in.
    pub values: Vec<JsonValue>,
}

impl ValueRequest {
    /// `value` as a JSONata literal, to insert in place of `range`: a string in `quote` when it
    /// can be (JSONata has no `\'` escape, so a string holding `'` keeps double quotes), other
    /// values as JSON.
    ///
    /// ```
    /// use jlens_schema::{LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "properties": {"country": {"type": "string", "x-jlens-domain": "countries"}}
    /// }))
    /// .unwrap();
    /// let service = LanguageService::new(Some(schema));
    /// let request = service.complete("country = 'Br", 13).value_request.unwrap();
    /// assert_eq!(request.domain, "countries");
    /// assert_eq!(request.path.as_deref(), Some("country"));
    /// assert_eq!(request.prefix, "Br");
    /// assert_eq!(request.literal(&json!("Brazil")), "'Brazil'");
    /// ```
    pub fn literal(&self, value: &JsonValue) -> String {
        value_literal(value, self.quote)
    }
}

/// What the typing knows of the result of an expression, from
/// [`LanguageService::result_type`].
///
/// ```
/// use jlens_schema::{JsonType, LanguageService, ResultCheck, Schema};
/// use serde_json::json;
///
/// let schema = Schema::from_json_schema(&json!({
///     "type": "object",
///     "required": ["total"],
///     "properties": {"total": {"type": "number"}, "notes": {"type": "string"}}
/// })).unwrap();
/// let service = LanguageService::new(Some(schema));
///
/// let result = service.result_type("total > 1000 and $contains(notes, 'urgent')");
/// assert_eq!(result.check(&[JsonType::Boolean]), ResultCheck::Always);
///
/// // Undefined for the document without `notes`, which the span points at:
/// let text = "$contains(notes, 'urgent')";
/// let result = service.result_type(text);
/// assert_eq!(result.check(&[JsonType::Boolean]), ResultCheck::Maybe);
/// let cause = result.undefined.unwrap();
/// assert_eq!(&text[cause.start..cause.end], "notes");
/// ```
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultType {
    /// The JSON types the result may have when it is defined, `None` when they are not known
    /// (a function the expression defines, an object constructor, no schema...). An integer is
    /// also a number. Several values gathered in an array, as a path over several items gives
    /// them, count as an array.
    pub types: Option<Vec<JsonType>>,
    /// The result may be undefined: the operand that makes it so (a field that may be absent, a
    /// filter, an array that may be empty, a function that may give nothing, a condition without
    /// `else`...). `None` when it is always defined, as far as the typing knows: with `types`
    /// unknown, it may be undefined too.
    pub undefined: Option<Span>,
    /// The result may be several values gathered in an array, and one value alone: the operand
    /// that makes it so (a step over an array, a filter...).
    pub sequence: Option<Span>,
}

/// How the result of an expression compares with the type expected of it, from
/// [`ResultType::check`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ResultCheck {
    /// Always one of the expected types, and never undefined.
    Always,
    /// Never one of them, when it is defined.
    Never,
    /// It may be another type, or undefined.
    Maybe,
    /// The typing does not know.
    Unknown,
}

impl ResultType {
    /// How the result compares with `expected`, a list of JSON types: `Number` accepts an
    /// integer too, and a number may be one where `Integer` is expected.
    pub fn check(&self, expected: &[JsonType]) -> ResultCheck {
        let Some(types) = &self.types else {
            return match self.undefined {
                Some(_) => ResultCheck::Maybe,
                None => ResultCheck::Unknown,
            };
        };
        if !types.iter().any(|t| may_be(expected, *t)) {
            ResultCheck::Never
        } else if types.iter().all(|t| accepts(expected, *t)) && self.undefined.is_none() {
            ResultCheck::Always
        } else {
            ResultCheck::Maybe
        }
    }

    /// The type of a result typed as `ty`.
    fn of(ty: &Ty<'_>) -> Self {
        ResultType {
            types: result_types(ty),
            undefined: ty.undefined,
            sequence: ty.sequence,
        }
    }
}

/// Whether a value of type `t` is one of `expected`.
fn accepts(expected: &[JsonType], t: JsonType) -> bool {
    expected.contains(&t) || (t == JsonType::Integer && expected.contains(&JsonType::Number))
}

/// Whether a value of type `t` may be one of `expected`: a number may be an integer.
fn may_be(expected: &[JsonType], t: JsonType) -> bool {
    accepts(expected, t) || (t == JsonType::Number && expected.contains(&JsonType::Integer))
}

/// The JSON types a value of `ty` may have, when it is defined, `None` when they are not known.
fn result_types(ty: &Ty<'_>) -> Option<Vec<JsonType>> {
    if ty.partial || ty.may_be_function() || ty.never_there() {
        return None;
    }
    let mut out: Vec<JsonType> = Vec::new();
    let mut add = |t: JsonType| {
        if !out.contains(&t) {
            out.push(t);
        }
    };
    if ty.form != Form::Array {
        for s in &ty.shapes {
            s.types.iter().for_each(|t| add(*t));
        }
    }
    if ty.form != Form::Value || ty.sequence.is_some() {
        add(JsonType::Array);
    }
    if ty.sequence.is_some() {
        let elements = ty.elements();
        if elements.partial {
            return None;
        }
        for s in &elements.shapes {
            s.types
                .iter()
                .filter(|t| **t != JsonType::Array)
                .for_each(|t| add(*t));
        }
    }
    // An integer is a number.
    if out.contains(&JsonType::Number) {
        out.retain(|t| *t != JsonType::Integer);
    }
    in_order(&mut out);
    Some(out)
}

/// `W0212`, `W0213` and `W0214` for a result `ty` of the expression `root` that never has one of
/// the `expected` types, may have another, or may be undefined.
fn result_diagnostics(
    text: &str,
    root: &Node,
    ty: &Ty<'_>,
    expected: &[JsonType],
    out: &mut Vec<Diagnostic>,
) {
    let result = ResultType::of(ty);
    let wanted = describe_types(expected);
    if let Some(types) = &result.types {
        let other: Vec<JsonType> = types
            .iter()
            .copied()
            .filter(|t| !accepts(expected, *t))
            .collect();
        if !types.iter().any(|t| may_be(expected, *t)) {
            out.push(Diagnostic::new(
                Severity::Warning,
                "W0212",
                root.span,
                &[("type", &describe_types(types)), ("expected", &wanted)],
            ));
            return;
        }
        if !other.is_empty() {
            // An array that a sequence gives, of the values or of their arrays flattened, is
            // caused by its operand.
            let span = match result.sequence {
                Some(span) if other == [JsonType::Array] && ty.form == Form::Value => span,
                _ => root.span,
            };
            let given = (other.iter()).map(|t| match t {
                JsonType::Number if expected.contains(&JsonType::Integer) => {
                    "a number with a fraction"
                }
                t => describe_type(*t),
            });
            let given = given.collect::<Vec<_>>().join(" or ");
            out.push(Diagnostic::new(
                Severity::Warning,
                "W0213",
                span,
                &[("type", &given), ("expected", &wanted)],
            ));
        }
    }
    if let Some(span) = result.undefined {
        out.push(Diagnostic::new(
            Severity::Warning,
            "W0214",
            span,
            &[("token", &quoted(text, span)), ("expected", &wanted)],
        ));
    }
}

/// The source of `span` as a message quotes it in its prose: whole when it takes one line, else
/// its first line and `…`, so that the message keeps to one line, where the CLI prints it and a
/// CI's problem matcher reads it.
fn quoted(text: &str, span: Span) -> Cow<'_, str> {
    let source = text.get(span.start..span.end).unwrap_or_default().trim();
    match source.find(['\n', '\r']) {
        Some(end) => Cow::Owned(format!("{}…", source[..end].trim_end())),
        None => Cow::Borrowed(source),
    }
}

/// `a boolean`, `a number or a string`, `null`...
fn describe_types(types: &[JsonType]) -> String {
    let parts: Vec<&str> = types.iter().map(|t| describe_type(*t)).collect();
    parts.join(" or ")
}

fn describe_type(ty: JsonType) -> &'static str {
    match ty {
        JsonType::Null => "null",
        JsonType::Boolean => "a boolean",
        JsonType::Integer => "an integer",
        JsonType::Number => "a number",
        JsonType::String => "a string",
        JsonType::Array => "an array",
        JsonType::Object => "an object",
    }
}

/// Hover information.
#[derive(Debug, Clone, Serialize)]
pub struct Hover {
    /// The byte range the information is about.
    pub range: Span,
    /// Markdown text.
    pub contents: String,
}

/// Help for the function call around the cursor.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureHelp {
    /// The function name, with `$`.
    pub name: String,
    /// The signature, such as `<s-nn?:s>`.
    pub signature: String,
    /// Parameter names, with `$`.
    pub params: Vec<String>,
    /// The parameter being edited (0-based).
    pub active_param: usize,
    /// What the function does.
    pub summary: String,
}

/// A function the host application provides (a `jlens_core::HostFunction`), declared to the
/// language service so that it is completed and documented like a built-in function.
///
/// It deserializes from an object, `{"name", "signature", "params", "summary"}`; all but `name`
/// are optional, and a name that is empty, or `$` alone, is refused.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FunctionDecl {
    /// The name, without the leading `$`.
    pub name: String,
    /// The signature, such as `<n-n?:n>`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// Parameter names, without `$`, shown by signature help.
    pub params: Vec<String>,
    /// One-line description.
    pub summary: String,
}

// From an object alone, whoever reads it: a derived `Deserialize` would take an array for the
// fields in their order.
impl<'de> Deserialize<'de> for FunctionDecl {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Given {
            name: String,
            #[serde(default)]
            signature: Option<String>,
            #[serde(default)]
            params: Vec<String>,
            #[serde(default)]
            summary: String,
        }
        let FromObject(given) = FromObject::<Given>::deserialize(deserializer)?;
        // An empty one would be completed as `$`, which is the context value.
        if matches!(given.name.as_str(), "" | "$") {
            return Err(serde::de::Error::custom(
                "the `name` of a function is empty",
            ));
        }
        Ok(FunctionDecl {
            name: given.name,
            signature: given.signature,
            params: given.params,
            summary: given.summary,
        })
    }
}

impl FunctionDecl {
    /// A declaration with a name and a summary.
    pub fn new(name: impl Into<String>, summary: impl Into<String>) -> Self {
        FunctionDecl {
            name: name.into(),
            summary: summary.into(),
            ..Self::default()
        }
    }

    /// Sets the signature.
    pub fn signature(mut self, signature: impl Into<String>) -> Self {
        self.signature = Some(signature.into());
        self
    }

    /// Sets the parameter names (without `$`).
    pub fn params<S: Into<String>>(mut self, params: impl IntoIterator<Item = S>) -> Self {
        self.params = params.into_iter().map(Into::into).collect();
        self
    }
}

/// A function as the service presents it: declared or built-in.
struct FunctionView {
    name: String,
    signature: String,
    params: Vec<String>,
    summary: String,
}

impl FunctionView {
    fn declared(f: &FunctionDecl) -> Self {
        FunctionView {
            name: f.name.clone(),
            signature: f.signature.clone().unwrap_or_default(),
            params: f.params.clone(),
            summary: f.summary.clone(),
        }
    }

    fn built_in(b: &jlens_core::FunctionInfo) -> Self {
        FunctionView {
            name: b.name.to_owned(),
            signature: b.signature.clone(),
            params: b.params.iter().map(|p| (*p).to_owned()).collect(),
            summary: b.summary.to_owned(),
        }
    }
}

/// A name found by the walk that nothing declares or binds where it is, checked once every
/// binding of the expression is known.
struct Unknown {
    /// The span of the `$name`.
    span: Span,
    name: String,
    /// `W0202` for a call, `W0204` for a variable.
    code: &'static str,
    /// `; did you mean ...?`, or nothing.
    hint: String,
}

/// Completion, diagnostics, hover and signature help for expressions over a schema.
///
/// ```
/// use jlens_schema::{LanguageService, Schema};
/// use serde_json::json;
///
/// let schema = Schema::infer(&[json!({"items": [{"type": "x", "price": 1}]})]);
/// let service = LanguageService::new(Some(schema));
/// let text = "items[type = 'x'].";
/// let completions = service.complete(text, text.len());
/// let labels: Vec<_> = completions.items.iter().map(|i| i.label.as_str()).collect();
/// assert_eq!(labels, ["type", "price"]);
/// ```
#[derive(Debug, Clone, Default)]
pub struct LanguageService {
    /// Shared with the other services of the same schema ([`LanguageService::with_schema`]).
    pub(crate) schema: Option<Arc<Schema>>,
    pub(crate) variables: IndexMap<String, Option<Arc<Schema>>>,
    /// The declared functions, by name.
    pub(crate) functions: IndexMap<String, FunctionDecl>,
    /// The types the result of an expression is expected to have.
    pub(crate) result: Option<Vec<JsonType>>,
    /// What an expression is evaluated against: the document, or an item of a path.
    context: Context,
    /// The verdicts on the regular expressions of the last text checked.
    regexes: RegexVerdicts,
}

/// What an expression is evaluated against, as [`LanguageService::with_context_path`] declares it.
#[derive(Debug, Clone)]
pub(crate) enum Context {
    /// The steps of a path whose body the expression is, each a field's name (`None` for `[]` at
    /// the root) and the number of its `[]`: none for the document.
    Path(Vec<(Option<String>, usize)>),
    /// A path that is not written as one: nothing is known of the context, nor of its parents.
    Unknown,
}

impl Default for Context {
    fn default() -> Self {
        Context::Path(Vec::new())
    }
}

/// The verdicts of [`jlens_core::check_regex`] on the regular expression literals of the last
/// text [`LanguageService::diagnostics`] checked, by pattern and flags: the error's message, or
/// `None` for a valid literal. A text checked at each keystroke then compiles only the literals
/// that changed, and the cache holds no more than one text's literals. A clone starts empty.
#[derive(Default)]
struct RegexVerdicts(Mutex<HashMap<(String, String), Option<String>>>);

impl Clone for RegexVerdicts {
    fn clone(&self) -> Self {
        RegexVerdicts::default()
    }
}

impl std::fmt::Debug for RegexVerdicts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RegexVerdicts")
    }
}

impl RegexVerdicts {
    /// `S0302` for each literal of `ast` whose pattern or flags the engine refuses, at the
    /// literal's span.
    fn diagnostics(&self, ast: &Ast) -> Vec<Diagnostic> {
        let mut literals = Vec::new();
        regex_literals(&ast.root, &mut literals);
        if literals.is_empty() {
            return Vec::new();
        }
        // Taken out while the literals are checked, so that no lock is held while they compile;
        // a text checked at the same time on another thread only misses the cache.
        let mut last = std::mem::take(&mut *self.lock());
        let mut verdicts = HashMap::with_capacity(literals.len());
        let mut out = Vec::new();
        for (node, pattern, flags) in literals {
            let key = (pattern.to_owned(), flags.to_owned());
            let verdict = match verdicts.get(&key) {
                Some(verdict) => Option::clone(verdict),
                None => {
                    let verdict = match last.remove(&key) {
                        Some(verdict) => verdict,
                        None => match jlens_core::check_regex(pattern, flags) {
                            Ok(()) => None,
                            Err(e) if e.code() == "S0302" => Some(e.message()),
                            // No room on WebAssembly's stack to compile it: nothing is known.
                            Err(_) => continue,
                        },
                    };
                    verdicts.insert(key, verdict.clone());
                    verdict
                }
            };
            if let Some(message) = verdict {
                out.push(Diagnostic {
                    severity: Severity::Error,
                    code: "S0302".to_owned(),
                    message,
                    span: node.span,
                });
            }
        }
        *self.lock() = verdicts;
        out
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Option<String>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The regular expression literals of the tree under `node`, with their patterns and flags.
fn regex_literals<'a>(node: &'a Node, out: &mut Vec<(&'a Node, &'a str, &'a str)>) {
    node.walk(&mut |node| {
        if let NodeKind::Regex { pattern, flags } = &node.kind {
            out.push((node, pattern, flags));
        }
    });
}

/// Lexical situation at an offset.
#[derive(Debug, PartialEq)]
enum Lexical {
    Code,
    /// Inside a comment.
    Comment,
    /// Inside a string literal: where it starts (its opening quote) and where it ends (past its
    /// closing quote, or `None` when it is not closed).
    String(usize, Option<usize>),
    /// Inside a backquoted name: where it starts (its opening backquote) and where it ends (past
    /// its closing backquote, or `None` when it is not closed).
    Backquote(usize, Option<usize>),
    /// Inside a regular expression literal, its flags included.
    Regex,
    /// In the literal text of a template string, outside its `{...}` expressions.
    TemplateText,
}

fn lexical_state(text: &str, offset: usize) -> Lexical {
    situation(text, offset).0
}

/// Whether an operand ends at `offset` in the code of `text`, as [`scan`] tells it: an
/// operator is expected there.
fn ends_operand(text: &str, offset: usize) -> bool {
    situation(text, offset) == (Lexical::Code, true)
}

/// What [`scan`] answers at `offset`.
fn situation(text: &str, offset: usize) -> (Lexical, bool) {
    scan(text, offset, |_, _| {}, |_, _| {})
}

/// Reads `text` up to `offset` as the lexer reads it, and gives the lexical situation at
/// `offset`. `code` is given each operator character of the code before `offset`, with its
/// position: outside strings, comments, backquoted names, regular expressions and the text of
/// templates. The `{` that opens a template's expression is code, as the `}` that closes it is.
/// `comment` is given where each comment closed before `offset` starts and ends.
///
/// Whether `/` starts a regular expression and `<<` a template depends on whether an operand
/// ends before them, which the lexer learns from the parser. The scan tells it from the token
/// before: a name or a literal, a closing bracket or delimiter, a wildcard or a parent operator
/// ends an operand; comments are skipped. `and`, `or` and `in` are names where no operand ends
/// before them, as the parser reads them, and operators after one. The scan is linear in
/// `offset`. With the situation, it answers whether an operand ends at `offset`.
fn scan(
    text: &str,
    offset: usize,
    mut code: impl FnMut(usize, u8),
    mut comment: impl FnMut(usize, usize),
) -> (Lexical, bool) {
    let bytes = text.as_bytes();
    let offset = offset.min(bytes.len());
    // The template strings open, innermost last: the closing delimiter, and the `{` not yet
    // closed in the current embedded expression (zero in the text), as the lexer counts.
    let mut templates: Vec<(&[u8], usize)> = Vec::new();
    // Whether the last token read ended an operand.
    let mut operand = false;
    let mut i = 0;
    while i < offset {
        if let Some((close, depth)) = templates.last_mut()
            && *depth == 0
        {
            if bytes[i..].starts_with(close) {
                i += close.len();
                templates.pop();
                operand = true;
            } else {
                match bytes[i] {
                    b'\\' => i += 2,
                    b'{' => {
                        *depth = 1;
                        code(i, b'{');
                        operand = false;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        let rest = &bytes[i..];
        if rest.starts_with("«".as_bytes()) {
            templates.push(("»".as_bytes(), 0));
            i += "«".len();
            continue;
        }
        if !operand && rest.starts_with(b"<<") {
            templates.push((b">>", 0));
            i += 2;
            continue;
        }
        match bytes[i] {
            q @ (b'"' | b'\'') => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i >= offset {
                    let end = (i < bytes.len()).then_some(i + 1);
                    return (Lexical::String(start, end), false);
                }
                i += 1;
                operand = true;
            }
            b'`' => {
                let start = i;
                match text[i + 1..].find('`').map(|j| i + 1 + j) {
                    Some(close) if close < offset => {
                        i = close + 1;
                        operand = true;
                    }
                    close => return (Lexical::Backquote(start, close.map(|c| c + 1)), false),
                }
            }
            b'/' if rest.get(1) == Some(&b'*') => match text[i + 2..].find("*/") {
                Some(end) if i + 2 + end + 2 <= offset => {
                    comment(i, i + 2 + end + 2);
                    i += 2 + end + 2;
                }
                _ => return (Lexical::Comment, false),
            },
            b'/' if !operand => {
                // As the lexer's `scan_regex` reads it: up to a `/` outside brackets and not
                // escaped, then its flags.
                let start = i + 1;
                let mut j = start;
                let mut depth = 0i32;
                let mut close = None;
                while j < bytes.len() {
                    let b = bytes[j];
                    if b == b'/' && depth == 0 {
                        let backslashes = bytes[start..j]
                            .iter()
                            .rev()
                            .take_while(|&&b| b == b'\\')
                            .count();
                        if backslashes % 2 == 0 {
                            close = Some(j);
                            break;
                        }
                    }
                    let escaped = bytes[j - 1] == b'\\';
                    match b {
                        b'(' | b'[' | b'{' if !escaped => depth += 1,
                        b')' | b']' | b'}' if !escaped => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                let Some(close) = close else {
                    return (Lexical::Regex, false);
                };
                let mut end = close + 1;
                while matches!(bytes.get(end), Some(b'i' | b'm' | b'u' | b'v')) {
                    end += 1;
                }
                if close >= offset || (end > close + 1 && end >= offset) {
                    return (Lexical::Regex, false);
                }
                i = end;
                operand = true;
            }
            b'*' if rest.starts_with(b"**") => {
                // A descendant: an operand.
                code(i, b'*');
                code(i + 1, b'*');
                i += 2;
                operand = true;
            }
            c if OPERATOR_CHARS.as_bytes().contains(&c) => {
                code(i, c);
                if let Some((_, depth)) = templates.last_mut() {
                    match c {
                        b'{' => *depth += 1,
                        b'}' => *depth -= 1,
                        _ => {}
                    }
                }
                operand = match c {
                    b')' | b']' | b'}' => true,
                    // A wildcard and a parent operator are operands; after an operand, they
                    // multiply and give the remainder.
                    b'*' | b'%' => !operand,
                    _ => false,
                };
                i += 1;
            }
            _ => {
                let c = text[i..].chars().next().expect("on a character boundary");
                if c.is_whitespace() {
                    i += c.len_utf8();
                    continue;
                }
                // A word: a name, a variable, a number or a keyword.
                let len = text[i..]
                    .find(|c: char| !is_word_char(c))
                    .unwrap_or(text.len() - i);
                operand = !operand || !matches!(&text[i..i + len], "and" | "or" | "in");
                i += len;
            }
        }
    }
    match templates.last() {
        Some((_, 0)) => (Lexical::TemplateText, false),
        _ => (Lexical::Code, operand),
    }
}

/// Where what completion replaces ends, of the literal or the quoted name that `offset` is inside
/// of and whose next quote ends at `closed`: there, or at `offset` where it is not closed yet, as
/// that quote opens the next one (`status = "o and kind = "book"`).
///
/// The quote opens another on another line; and on the same one where the line is not written as if
/// the quote closed this one, an operand coming right after it, or a text left open at the end of
/// the line. One of the two alone may be an expression that is not finished, `status = "o" and kind
/// = "`: the code from `offset` to the quote then tells, which leads to an operand where the quote
/// opens it.
fn replaced_to(text: &str, offset: usize, closed: Option<usize>) -> usize {
    let Some(end) = closed else {
        return offset;
    };
    let line = text[offset..].find(['\n', '\r']);
    let line = line.map_or(text.len(), |i| offset + i);
    if line < end {
        return offset;
    }
    let rest = text[end..line].trim_start();
    let word = rest.find(|c| !is_word_char(c)).unwrap_or(rest.len());
    let operand = match &rest[..word] {
        "" => rest.starts_with(['"', '\'', '`']),
        word => !matches!(word, "and" | "or" | "in"),
    };
    let left_open = matches!(
        lexical_state(text, line),
        Lexical::String(..) | Lexical::Backquote(..)
    );
    let opens = match (operand, left_open) {
        (true, true) => true,
        (false, false) => false,
        _ => {
            let (quote, between) = (&text[end - 1..end], &text[offset..end - 1]);
            let read = format!("{}{quote}{between}", &text[..offset]);
            situation(&read, read.len()) == (Lexical::Code, false)
        }
    };
    if opens { offset } else { end }
}

/// `text` after the byte order mark that it may start with, and the length of the mark. The parser
/// leaves it out of the tree (`W0104`), and what reads the text itself leaves it out of a word.
fn after_mark(text: &str) -> (&str, usize) {
    let code = text.strip_prefix('\u{feff}').unwrap_or(text);
    (code, text.len() - code.len())
}

pub(crate) fn is_word_char(c: char) -> bool {
    !c.is_whitespace() && !OPERATOR_CHARS.contains(c)
}

/// `items` in the order of their keys, those of the same key as they were. One sort, of the keys,
/// serves every type: the standard one is 5 KB of WebAssembly for each type that it sorts.
pub(crate) fn sorted<T>(items: Vec<T>, key: impl Fn(&T) -> (u64, u64)) -> Vec<T> {
    let keys = items.iter().map(key).enumerate();
    let mut keys: Vec<(u64, u64, usize)> = keys.map(|(at, (a, b))| (a, b, at)).collect();
    keys.sort_unstable();
    let mut items: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let order = keys.into_iter().map(|(_, _, at)| at);
    order.filter_map(|at| items[at].take()).collect()
}

/// The name of a step as written: from where the step starts to the end of its token, with
/// its backquotes or quotes.
fn name_span(node: &Node) -> Span {
    Span::new(
        node.span.start,
        node.pos.clamp(node.span.start, node.span.end),
    )
}

/// Inserts a field name, quoting it with backquotes when it is not a plain name.
pub(crate) fn field_insert(name: &str) -> String {
    // A name is read up to an operator character, but a `«` where a token starts opens a
    // template string, and completion ends a name at a guillemet.
    let plain = !name.is_empty()
        && name.chars().all(is_word_char)
        && !name.contains(['«', '»'])
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '$')
        && !matches!(name, "and" | "or" | "in" | "true" | "false" | "null");
    if plain {
        name.to_owned()
    } else {
        format!("`{name}`")
    }
}

/// The shape that one of the shapes of a value gives to a field, with the field where it lists it.
type Given<'s> = (&'s Shape, &'s Definitions, Option<&'s Field>);

/// What `shapes` give to the field `name`, as the typing reads it ([`Ty::field`]): those that list
/// it, and those open to it.
fn given_by<'s>(shapes: &[Sh<'s>], name: &str) -> impl Iterator<Item = Given<'s>> {
    shapes
        .iter()
        .filter_map(move |s| match s.shape.fields.get(name) {
            Some(field) => Some((&field.shape, s.defs, Some(field))),
            None => (s.shape.other_field(name)).map(|other| (other, s.defs, None)),
        })
}

/// The documentation of one value, which says all.
fn shape_docs(shape: &Shape, defs: &Definitions, field: Option<&Field>) -> Option<String> {
    Described::of(shape, defs).documentation(shape, field, &mut Room::endless())
}

/// The shapes that describe a value, besides its own.
struct Described<'s> {
    /// The first definition that its shape refers to, which describes it where the shape does not.
    definition: Option<&'s Shape>,
    /// Where nothing tells what the values are, the first of what some of them are.
    some: Option<&'s Shape>,
    /// The values that what some of them are lists, where one after the first does.
    lists: Vec<Source<'s>>,
}

impl<'s> Described<'s> {
    fn of(shape: &'s Shape, defs: &'s Definitions) -> Self {
        let definition = first_referred(shape, defs);
        let mut some = Gathered::default();
        if definition.unwrap_or(shape).types.is_empty() {
            some_of(shape, defs, &mut some);
        }
        let some = some.shapes;
        let list = |s: &Sh<'s>| Some(Source::One(Said::Values(s.shape.enumeration.as_deref()?)));
        let several = some.iter().skip(1).any(|s| s.enumeration.is_some());
        Described {
            definition,
            some: some.first().map(|s| s.shape),
            lists: match several {
                true => some.iter().filter_map(list).collect(),
                false => Vec::new(),
            },
        }
    }

    /// The documentation of a value of `shape`, which these describe: of the first that has a label or
    /// a description, that, and of the last the rest. Of each part that `room` has no room for, the
    /// beginning.
    fn documentation(
        &self,
        shape: &Shape,
        field: Option<&Field>,
        room: &mut Room,
    ) -> Option<String> {
        let definition = self.definition.unwrap_or(shape);
        let described = [shape, definition, self.some.unwrap_or(definition)];
        let mut parts = Vec::new();
        let mut told = |before: &str, text: &str, after: &str| {
            let most = match room.fits(&[Source::One(Said::Text(text))]) {
                true => usize::MAX,
                false => room.short(),
            };
            let mut out = before.to_owned();
            write_within(&mut out, most, format_args!("{text}"));
            out + after
        };
        if let Some(label) = described.iter().find_map(|s| s.label.as_ref()) {
            parts.push(told("**", label, "**"));
        }
        if let Some(d) = described.iter().find_map(|s| s.description.as_ref()) {
            parts.push(told("", d, ""));
        }
        if let Some(f) = field
            && !f.required
            && f.presence > 0.0
        {
            parts.push(format!(
                "Optional: present in {:.0}% of the samples.",
                f.presence * 100.0
            ));
        }
        let shape = described[2];
        if let Some(format) = &shape.format {
            parts.push(told("Format: `", format, "`"));
        }
        if let Some(domain) = &shape.domain {
            parts.push(told("Domain: `", domain, "`"));
        }
        let several = !self.lists.is_empty();
        let own = shape.enumeration.as_deref();
        let listed = several || own.is_some();
        if listed || !shape.examples.is_empty() {
            let own = [Source::One(Said::Values(own.unwrap_or(&shape.examples)))];
            let lists = if several { &self.lists[..] } else { &own };
            let mut out = if listed { "Values: " } else { "Examples: " }.to_owned();
            write_values(&mut out, lists, several, room);
            parts.push(out);
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }
}

/// Writes `text` to `out`, or as much of it as takes `most` bytes, with what tells that there is more.
fn write_within(out: &mut String, most: usize, text: std::fmt::Arguments<'_>) {
    struct Within<'o>(&'o mut String, usize);
    impl std::fmt::Write for Within<'_> {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            if let Some(left) = self.1.checked_sub(text.len()) {
                self.0.push_str(text);
                self.1 = left;
                return Ok(());
            }
            let end = (0..=self.1).rev().find(|at| text.is_char_boundary(*at));
            self.0.push_str(&text[..end.unwrap_or(0)]);
            Err(std::fmt::Error)
        }
    }
    if std::fmt::Write::write_fmt(&mut Within(out, most), text).is_err() {
        out.push('…');
    }
}

/// Writes to `out` the values of `lists` as documentation lists them, those of `several` each once,
/// or the first where `room` has no room for them.
fn write_values(out: &mut String, lists: &[Source<'_>], several: bool, room: &mut Room) {
    let fits = room.fits(lists);
    // Each value takes a byte at least.
    let most = if fits { usize::MAX } else { room.short() };
    let start = out.len();
    for value in listed(lists, several, most) {
        let left = most.saturating_sub(out.len() - start);
        if left > 0 {
            *out += if out.len() == start { "`" } else { ", `" };
            write_within(out, left, format_args!("{value}"));
            out.push('`');
        }
    }
    if !fits {
        *out += ", …";
    }
}

/// The result of walking an expression looking for one node.
#[derive(Default)]
struct Probe<'s> {
    /// The context of the field reference, or the scope of the variable, found.
    ctx: Option<Ty<'s>>,
    scope: Scope<'s>,
    found_variable: bool,
    /// The enumeration of the left-hand side of the comparison whose right-hand side is the
    /// cursor, or that of `in` whose array holds it.
    values: Vec<&'s JsonValue>,
    /// How many of these a shape known lists, the first: the others are those of some of the
    /// values only ([`Ty::some`]).
    known: usize,
    /// The literals already in that array.
    listed: Vec<JsonValue>,
    /// The shape of that left-hand side that has an open domain.
    domain: Option<&'s Shape>,
    /// Whether the cursor is an element of the array on the right of `in`.
    in_array: bool,
    /// The fields fixed to literals beside that comparison.
    conditions: Vec<ValueCondition>,
}

/// Whether `node` is the placeholder, as a name or a path of one step.
fn is_placeholder(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Name { name } => name == PLACEHOLDER,
        NodeKind::Path { steps, .. } => matches!(steps.as_slice(), [step] if is_placeholder(step)),
        _ => false,
    }
}

/// Whether `node` is a comparison whose right-hand side is the placeholder, or an array holding
/// it on the right of `in`.
fn compares_placeholder(node: &Node) -> bool {
    match &node.kind {
        NodeKind::Binary {
            op: op @ (BinaryOp::Eq | BinaryOp::Ne | BinaryOp::In),
            rhs,
            ..
        } => {
            is_placeholder(rhs)
                || *op == BinaryOp::In
                    && matches!(&rhs.kind, NodeKind::Array { items } if items.iter().any(is_placeholder))
        }
        _ => false,
    }
}

/// The comparisons (`=` and `in`) joined by `and` to the one whose right-hand side is the
/// placeholder: going up from it through `and`, `or` and parentheses around one expression, the
/// other operand of each `and`. Anything else, such as a predicate, a call or `?:`, ends the
/// search. They are compared by address, as nodes of the same tree.
fn sibling_comparisons(root: &Node) -> Vec<*const Node> {
    // Iterative, so that a deep expression cannot overflow the stack: each node with the index
    // of its parent, until the comparison is found.
    let mut nodes: Vec<(&Node, Option<usize>)> = vec![(root, None)];
    let mut found = None;
    let mut i = 0;
    while i < nodes.len() {
        let node = nodes[i].0;
        if compares_placeholder(node) {
            found = Some(i);
            break;
        }
        node.for_each_child(|child| nodes.push((child, Some(i))));
        i += 1;
    }
    let mut out = Vec::new();
    let Some(mut current) = found else {
        return out;
    };
    while let Some(parent) = nodes[current].1 {
        let node = nodes[parent].0;
        match &node.kind {
            NodeKind::Binary {
                op: BinaryOp::And,
                lhs,
                rhs,
            } => {
                let other = if std::ptr::eq(&**lhs, nodes[current].0) {
                    rhs
                } else {
                    lhs
                };
                let mut pending = vec![&**other];
                while let Some(node) = pending.pop() {
                    match &node.kind {
                        NodeKind::Binary {
                            op: BinaryOp::And,
                            lhs,
                            rhs,
                        } => {
                            pending.push(rhs);
                            pending.push(lhs);
                        }
                        NodeKind::Block { exprs, .. } if exprs.len() == 1 => {
                            pending.push(&exprs[0])
                        }
                        NodeKind::Binary {
                            op: BinaryOp::Eq | BinaryOp::In,
                            ..
                        } => out.push(node as *const Node),
                        _ => {}
                    }
                }
            }
            NodeKind::Binary {
                op: BinaryOp::Or, ..
            } => {}
            NodeKind::Block { exprs, .. } if exprs.len() == 1 => {}
            _ => break,
        }
        current = parent;
    }
    out
}

/// The value of a literal node; a number that is an integer is written as one, but for one that
/// other integers are read as too.
fn literal_value(node: &Node) -> Option<JsonValue> {
    match &node.kind {
        NodeKind::String { value } => Some(JsonValue::String(value.clone())),
        // Within ±2^53 an integer-valued double is exact, and `as` cannot saturate.
        NodeKind::Number { value }
            if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 =>
        {
            Some(JsonValue::from(*value as i64))
        }
        NodeKind::Number { value } => serde_json::Number::from_f64(*value).map(JsonValue::Number),
        NodeKind::Bool { value } => Some(JsonValue::Bool(*value)),
        NodeKind::Null => Some(JsonValue::Null),
        _ => None,
    }
}

/// The values of a type's enumerations, and of its arrays' items, in order and without repeats.
/// A shape that declares no type (a bare `const`) counts too.
fn enumeration<'s>(shapes: impl Iterator<Item = Sh<'s>>) -> Vec<&'s JsonValue> {
    distinct(shapes.flat_map(|shape| shape.shape.enumeration.iter().flatten()))
}

/// The shapes of a type and those of its arrays' items, then those of some of its values and of
/// their items ([`Ty::some`]), with how many the first are.
fn offered_shapes<'s>(ty: &Ty<'s>) -> (Vec<Sh<'s>>, usize) {
    let mut shapes = ty.shapes.clone();
    let mut elements = ty.elements();
    shapes.append(&mut elements.shapes);
    let known = shapes.len();
    shapes.extend(ty.some.iter().copied().chain(elements.some));
    (shapes, known)
}

/// The path of `target`, found by identity, among the shapes of `schema`: `a.b[].c`. A shape
/// of a definition is found through the first place that refers to it.
fn shape_path(schema: &Schema, target: &Shape) -> Option<String> {
    // Iterative, so that a deep schema cannot overflow the stack; a recursive one leads back
    // to shapes already seen.
    let mut seen: HashSet<*const Shape> = HashSet::new();
    let mut referred: HashSet<*const Shape> = HashSet::new();
    let mut pending = vec![(&schema.root, String::new())];
    let defs = &schema.definitions;
    while let Some((shape, path)) = pending.pop() {
        if std::ptr::eq(shape, target) {
            return Some(path);
        }
        // What a definition stands for is gone through once, however many places refer to it.
        let definition = single(shape, defs).filter(|_| shape.some_values.is_empty());
        let shapes = match definition.is_some_and(|definition| !referred.insert(definition)) {
            true if shape.types.is_empty() => Vec::new(),
            true => vec![Sh { shape, defs }],
            false => offered(shape, defs),
        };
        for member in shapes.into_iter().rev() {
            if std::ptr::eq(member.shape, target) {
                return Some(path);
            }
            if !seen.insert(member.shape) {
                continue;
            }
            if let Some(items) = &member.shape.items {
                pending.push((items, format!("{path}[]")));
            }
            for (name, field) in member.shape.fields.iter().rev() {
                let name = field_insert(name);
                let path = if path.is_empty() {
                    name
                } else {
                    format!("{path}.{name}")
                };
                pending.push((&field.shape, path));
            }
        }
    }
    None
}

/// The values that a type is declared to take ([`declared_values`]).
#[derive(Default)]
struct Declared<'s> {
    values: Values<'s>,
    /// The texts among them, in their order: what a text that is none of them may be meant for.
    texts: Vec<&'s str>,
}

/// The values a type is declared to take: every shape it may have declares an enumeration
/// (directly, or through the items of its arrays), none of them inferred from samples. `None`
/// when any value is possible, or when an enumeration holds an array or an object, which a
/// literal is not compared with here. An open domain takes values no list holds: `None` too.
fn declared_values<'s>(ty: &Ty<'s>) -> Option<Declared<'s>> {
    fn collect<'s>(shape: Sh<'s>, out: &mut Declared<'s>, depth: usize) -> Option<()> {
        if shape.domain.is_some() {
            return None;
        }
        match &shape.shape.enumeration {
            Some(values) if !shape.enumeration_inferred => {
                for value in values {
                    if value.is_array() || value.is_object() {
                        return None;
                    }
                    if out.values.insert(value) {
                        out.texts.extend(value.as_str());
                    }
                }
                Some(())
            }
            Some(_) => None,
            None if depth < 32 && shape.types == [JsonType::Array] => {
                // One shape for the items: a recursive schema cannot branch on the way down.
                match members_of(shape.shape.items.as_deref()?, shape.defs) {
                    (items, false) if items.len() == 1 => collect(items[0], out, depth + 1),
                    _ => None,
                }
            }
            None => None,
        }
    }
    // A shape without a type (a bare `const`) makes the type partial, as does anything unknown;
    // only the former is accepted.
    if ty.shapes.is_empty() || (ty.partial && ty.shapes.iter().any(|s| !s.types.is_empty())) {
        return None;
    }
    let mut out = Declared::default();
    for shape in &ty.shapes {
        collect(*shape, &mut out, 0)?;
    }
    Some(out)
}

/// What the checks of an expression read in the schema of the types they meet, kept for the other
/// parts of the expression with the same type: a rule compares a field with many values, and one
/// written for another schema reads many names that this one does not have.
struct Met<'s> {
    /// The values that each type is declared to take.
    declared: HashMap<Shapes, Option<Rc<Declared<'s>>>>,
    /// The names of the fields of each.
    fields: HashMap<Shapes, Rc<Vec<&'s str>>>,
    /// How many names may still be compared with those not known.
    left: usize,
}

/// The shapes of a type, by which what they say is kept.
type Shapes = Vec<*const Shape>;

impl<'s> Met<'s> {
    /// How many names an expression compares, at most, with those that it does not know, for what
    /// each may be meant for; the warnings past them have no hint. A thousand wrong names over an
    /// object of a thousand fields have theirs, and ten thousand over one of ten thousand would
    /// take seconds.
    const COMPARED: usize = 1 << 21;

    fn new() -> Self {
        Met {
            declared: HashMap::new(),
            fields: HashMap::new(),
            left: Self::COMPARED,
        }
    }

    /// The values that `ty` is declared to take ([`declared_values`]).
    fn declared(&mut self, ty: &Ty<'s>) -> Option<Rc<Declared<'s>>> {
        let shapes = ty.shapes.iter().map(|s| std::ptr::from_ref(s.shape));
        // One that may be anything too takes any value, whatever its shapes list.
        let partial = ty.partial.then_some(std::ptr::null());
        let values = self.declared.entry(shapes.chain(partial).collect());
        let read = || declared_values(ty).map(Rc::new);
        values.or_insert_with(read).clone()
    }

    /// The field that `name`, which the objects of `ty` do not have, may be meant for.
    fn near_field(&mut self, name: &str, ty: &Ty<'s>) -> Option<&'s str> {
        let at = |s: &Sh<'s>| std::ptr::from_ref(s.shape);
        let known = ty.shapes.iter().map(at).chain([std::ptr::null()]);
        let names = self
            .fields
            .entry(known.chain(ty.some.iter().map(at)).collect());
        let read = || Rc::new(ty.fields().iter().map(|(name, ..)| *name).collect());
        let names = names.or_insert_with(read).clone();
        self.near(name, names.len(), &mut names.iter().copied())
    }

    /// The one of `known`, which are `count` names, that `name` may be meant for.
    fn near<'a>(
        &mut self,
        name: &str,
        count: usize,
        known: &mut dyn Iterator<Item = &'a str>,
    ) -> Option<&'a str> {
        self.left = self.left.checked_sub(count)?;
        closest(name, known)
    }
}

impl Unknown {
    fn new(span: Span, name: &str, code: &'static str, hint: String) -> Self {
        Unknown {
            span,
            name: name.to_owned(),
            code,
            hint,
        }
    }

    /// `W0202` or `W0204`. A name that the expression binds elsewhere, one of `assigned`, is out
    /// of its scope, or used before it is assigned: no other name is meant.
    fn diagnostic(&self, assigned: &HashSet<String>) -> Diagnostic {
        let hint = if assigned.contains(&self.name) {
            "; it is bound elsewhere in the expression, out of scope here"
        } else {
            &self.hint
        };
        Diagnostic::new(
            Severity::Warning,
            self.code,
            self.span,
            &[("token", &self.name), ("hint", hint)],
        )
    }
}

/// `W0203` for a call, named by `node`, with a number of arguments that the signature of
/// `function` rejects, and `W0205` for an argument whose known types it rejects. `types` has the
/// span and type of each argument, each in its place in a `partial` application.
fn call_diagnostics(
    node: &Node,
    function: &FunctionView,
    types: &[(Span, Ty<'_>)],
    partial: bool,
    out: &mut Vec<Diagnostic>,
) {
    let Some((min, max)) = arity(&function.signature) else {
        return;
    };
    let count = types.len();
    if count < min || max.is_some_and(|max| count > max) {
        let arguments = |n: usize| match n {
            1 => "1 argument".to_owned(),
            n => format!("{n} arguments"),
        };
        let expected = match max {
            Some(max) if max == min => arguments(max),
            Some(max) if min == 0 => format!("at most {}", arguments(max)),
            Some(max) => format!("{min} to {max} arguments"),
            None => format!("at least {}", arguments(min)),
        };
        out.push(Diagnostic::new(
            Severity::Warning,
            "W0203",
            node.span,
            &[
                ("token", &function.name),
                ("expected", &expected),
                ("count", &count.to_string()),
            ],
        ));
        return;
    }
    let args: Vec<(Span, Option<Symbols>)> =
        types.iter().map(|(s, ty)| (*s, ty.symbols())).collect();
    if let Ok(signature) = Signature::parse(&function.signature)
        && let Some(index) = mismatch(&signature, &args, partial)
        && let (arg_span, Some(symbols)) = &args[index]
    {
        out.push(Diagnostic::new(
            Severity::Warning,
            "W0205",
            *arg_span,
            &[
                ("index", &(index + 1).to_string()),
                ("token", &function.name),
                ("type", &describe(symbols)),
                ("signature", &function.signature),
            ],
        ));
    }
}

/// `W0216` for the filters and the group-by, at `clauses`, written after the call that the
/// application `node` makes with `~>`, which are never evaluated.
fn unreached_diagnostic(text: &str, node: &Node, clauses: Span) -> Diagnostic {
    let source = |span: Span| text.get(span.start..span.end).unwrap_or_default();
    let applied = source(Span::new(node.span.start, clauses.start)).trim_end();
    let written = source(clauses);
    let hint = if applied.len() + written.len() <= 80 && !applied.contains(['\n', '\r']) {
        format!("write `({applied}){}`", quoted(text, clauses))
    } else {
        "put the application between parentheses before it".to_owned()
    };
    Diagnostic::new(
        Severity::Warning,
        "W0216",
        clauses,
        &[("token", &quoted(text, clauses)), ("hint", &hint)],
    )
}

/// `W0206` for each literal on the right of `op` that `declared` does not hold: the right-hand
/// side itself, or the items of the array on the right of `in`. A string gets the nearest string
/// value as a suggestion, written with the literal's quotes.
fn value_diagnostics(
    text: &str,
    op: BinaryOp,
    declared: &Declared<'_>,
    rhs: &Node,
    met: &mut Met<'_>,
    out: &mut Vec<Diagnostic>,
) {
    for node in compared_literals(op, rhs) {
        let Some(value) = literal_value(node) else {
            continue;
        };
        if declared.values.contains(&value) {
            continue;
        }
        let source = text.get(node.span.start..node.span.end).unwrap_or_default();
        let quote = if source.starts_with('\'') { '\'' } else { '"' };
        // Only a string has a nearest value: a misspelling; numbers are not near by their digits.
        let texts = &declared.texts;
        let hint = value
            .as_str()
            .and_then(|s| met.near(s, texts.len(), &mut texts.iter().copied()))
            .map(|c| {
                let literal = value_literal(&JsonValue::String(c.to_owned()), quote);
                format!("; did you mean `{literal}`?")
            })
            .unwrap_or_default();
        out.push(Diagnostic::new(
            Severity::Warning,
            "W0206",
            node.span,
            &[("value", &quoted(text, node.span)), ("hint", &hint)],
        ));
    }
}

/// The types a present value of `ty` may have, as signature symbols: those of the value, an
/// array replaced by its items, as a path yields them and a single item stands alone. `None`
/// when the type is not fully known, holds arrays of arrays, which a path flattens, or arrays
/// whose items are not known.
fn present_types(ty: &Ty<'_>) -> Option<(Symbols, String)> {
    let symbols = ty.symbols()?;
    if symbols.open || symbols.items.contains('a') {
        return None;
    }
    let values = symbols.values.chars().filter(|c| *c != 'a');
    let set: String = values.chain(symbols.items.chars()).collect();
    Some((symbols, set))
}

/// `W0207`, `W0208` and `W0209` for the operands of an order comparison or of arithmetic whose
/// known types the operator never takes, as `T2010`, `T2009`, `T2001` and `T2002` would fail when
/// it runs. An operand that may be undefined passes: the operator takes undefined.
fn operand_diagnostics(
    node: &Node,
    op: BinaryOp,
    lhs: (&Node, &Ty<'_>),
    rhs: (&Node, &Ty<'_>),
    out: &mut Vec<Diagnostic>,
) {
    let left = present_types(lhs.1);
    let right = present_types(rhs.1);
    let order = matches!(
        op,
        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    );
    // The types each side must have.
    let takes = |c: char| {
        if order {
            c == 's' || c == 'n'
        } else {
            c == 'n'
        }
    };
    let code = if order { "W0207" } else { "W0209" };
    let mut wrong = false;
    for (side, (node, _), types) in [("left", lhs, &left), ("right", rhs, &right)] {
        if let Some((symbols, set)) = types
            && !set.chars().any(takes)
        {
            wrong = true;
            out.push(Diagnostic::new(
                Severity::Warning,
                code,
                node.span,
                &[
                    ("side", side),
                    ("token", op.symbol()),
                    ("type", &describe(symbols)),
                ],
            ));
        }
    }
    // Strings and numbers are not compared with each other.
    if order
        && !wrong
        && let (Some((l, left)), Some((r, right))) = (&left, &right)
        && !left.chars().any(|c| takes(c) && right.contains(c))
    {
        out.push(Diagnostic::new(
            Severity::Warning,
            "W0208",
            node.span,
            &[
                ("token", op.symbol()),
                ("lhs", &describe(l)),
                ("rhs", &describe(r)),
            ],
        ));
    }
}

/// Where an operand of type `ty` may be several values, in an array: the operand that makes it a
/// sequence (the step over an array, a filter...), or, for a value that may be an array itself,
/// the operand's last step. `None` where it is one value, never there (a field that no item
/// has), or its type is not known.
fn several_values(node: &Node, ty: &Ty<'_>) -> Option<Span> {
    if ty.never_there() || (ty.partial && ty.shapes.is_empty()) {
        return None;
    }
    if ty.sequence.is_some() {
        return ty.sequence;
    }
    let symbols = ty.symbols()?;
    if !symbols.values.contains('a') {
        return None;
    }
    Some(match &node.kind {
        NodeKind::Path { steps, .. } => steps.last().map_or(node.span, |s| s.span),
        _ => node.span,
    })
}

/// Whether a value of type `ty` is known to be one value, never an array.
fn one_value(ty: &Ty<'_>) -> bool {
    ty.sequence.is_none() && ty.symbols().is_some_and(|s| !s.values.contains('a'))
}

/// Whether a value of type `ty` is known to be an array, of one item or many, and never one value
/// alone: a field that holds an array, not a path that gives a sequence.
fn always_array(ty: &Ty<'_>) -> bool {
    ty.sequence.is_none() && ty.symbols().is_some_and(|s| s.values == "a")
}

/// The source of `node` as a hint writes it, `…` where it is long or takes several lines.
fn short_source<'t>(text: &'t str, node: &Node) -> &'t str {
    let value = text
        .get(node.span.start..node.span.end)
        .unwrap_or_default()
        .trim();
    if value.len() > 40 || value.contains('\n') {
        "…"
    } else {
        value
    }
}

/// Whether the values of `ty`, alone or in an array, are all known to be of the type of
/// `symbol`: `$sum`, `$max` and `$sort` fail on an array of others.
fn all_are(ty: &Ty<'_>, symbol: char) -> bool {
    present_types(ty).is_some_and(|(_, set)| !set.is_empty() && set.chars().all(|c| c == symbol))
}

/// What gives the greatest of the values that `node`, of type `ty`, may be, `$max` or a sort,
/// where they are all numbers or all strings.
fn greatest(text: &str, node: &Node, ty: &Ty<'_>) -> Option<String> {
    let value = short_source(text, node);
    if all_are(ty, 'n') {
        Some(format!("`$max({value})`"))
    } else if all_are(ty, 's') {
        Some(format!("`$sort({value})[-1]`"))
    } else {
        None
    }
}

/// Why an operand that is several only for a group of several items ([`Ty::by_group`]) is so.
const SEVERAL_IN_GROUP: &str = "may be several values, because the group may have several items";

/// `W0215` for the `operands` of `node`, an operation in a value of a group-by, that are several
/// values only where the group has several items ([`Ty::by_group`]), each with its side. The hint
/// evaluates the operation for each item, `$.(price * qty)`, which gives what the operation gives
/// for a group of one: an aggregate of each operand would give another answer (`$sum(price) *
/// $sum(qty)`). Also whether the hint does so, for an operation around this one, whose own hint
/// then says it for both.
fn grouped_diagnostic(
    text: &str,
    node: &Node,
    op: Option<BinaryOp>,
    operands: &[(&str, &Node, &Ty<'_>)],
    scope: &Scope<'_>,
) -> (Diagnostic, bool) {
    let variable = (operands.iter()).find_map(|(_, operand, _)| grouped_variable(operand, scope));
    let moves = variable.is_none() && reads_one_item(node, scope);
    let source = short_source(text, node);
    let hint = match (variable, op) {
        (Some(name), _) => format!("compute it for each item in a step, `${name}.(…)`"),
        (None, _) if !moves => "compute it for each item in a step, `$.(…)`, with what reads \
                                the whole group in a variable before it"
            .to_owned(),
        (None, Some(BinaryOp::In)) => format!("write `$.({source})` for each item"),
        (None, Some(BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge)) => {
            // One of the values, where the other side is the same for all of them.
            let one = match operands {
                [(_, operand, ty)] => greatest(text, operand, ty),
                _ => None,
            };
            let one = one.map(|one| format!(", or compare one of them, such as {one}"));
            format!(
                "write `$.({source})` for each item{}",
                one.unwrap_or_default()
            )
        }
        (None, _) => {
            format!("write `$.({source})` for each item, or `$sum($.({source}))` for their total")
        }
    };
    let (side, span) = match operands {
        [(side, operand, _)] => (*side, operand.span),
        _ => ("operands", node.span),
    };
    let params = [
        ("side", side),
        ("token", op.map_or("-", |op| op.symbol())),
        ("reason", SEVERAL_IN_GROUP),
        ("hint", &hint),
    ];
    let diagnostic = Diagnostic::new(Severity::Warning, "W0215", span, &params);
    (diagnostic, moves)
}

/// Whether a group makes the variable `name` of `scope` several values.
fn is_grouped(name: &str, scope: &Scope<'_>) -> bool {
    let bound = scope.find(name).flatten();
    bound.is_some_and(|ty| ty.by_group)
}

/// The variable that `operand` is, or starts with, where a group makes it several values: one that
/// the path binds (`$i.price` in `items@$i{…}`), or a name given to such a value.
fn grouped_variable<'a>(mut operand: &'a Node, scope: &Scope<'_>) -> Option<&'a str> {
    loop {
        operand = match &operand.kind {
            NodeKind::Path { steps, .. } => steps.first()?,
            NodeKind::Block { exprs, .. } if exprs.len() == 1 => &exprs[0],
            NodeKind::Variable { name, .. } => return is_grouped(name, scope).then_some(name),
            _ => return None,
        };
    }
}

/// Whether the operation `node`, evaluated against the items of a group, reads of its context only
/// the fields of an item, so that a step gives it for each item as it is written. A call may read
/// the whole group (`price / $sum(price)`), as may a filter, and a variable that a group makes
/// several values is so in the step too. False for an operation too long to tell.
fn reads_one_item(node: &Node, scope: &Scope<'_>) -> bool {
    // An index takes one of the values that each item has.
    let index = |stage: &Stage| match stage {
        Stage::Filter { expr, .. } => matches!(expr.kind, NodeKind::Number { .. }),
        _ => false,
    };
    let mut nodes = vec![node];
    let mut read = 0;
    while let Some(node) = nodes.pop() {
        read += 1;
        let attrs = node.attrs();
        let field = matches!(node.kind, NodeKind::Name { .. });
        if read > 64
            || attrs.group.is_some()
            || attrs.tuple
            || !attrs.predicate.is_empty()
            || !(attrs.stages.is_empty() || (field && attrs.stages.iter().all(index)))
        {
            return false;
        }
        match &node.kind {
            NodeKind::Name { .. }
            | NodeKind::String { .. }
            | NodeKind::Number { .. }
            | NodeKind::Bool { .. }
            | NodeKind::Null => {}
            NodeKind::Variable { name, .. } => {
                if !name.is_empty() && is_grouped(name, scope) {
                    return false;
                }
            }
            NodeKind::Path { steps, .. } => {
                let mut rest = steps.iter().skip(1);
                if !rest.all(|s| matches!(s.kind, NodeKind::Name { .. })) {
                    return false;
                }
                nodes.extend(steps);
            }
            NodeKind::Binary { lhs, rhs, .. } | NodeKind::Fallback { lhs, rhs, .. } => {
                nodes.extend([&**lhs, &**rhs]);
            }
            NodeKind::Negate { expr } => nodes.push(expr),
            NodeKind::Block { exprs, .. } if exprs.len() == 1 => nodes.push(&exprs[0]),
            NodeKind::Array { items } => nodes.extend(items),
            NodeKind::Condition {
                condition,
                then,
                otherwise,
            } => {
                nodes.extend([&**condition, &**then]);
                nodes.extend(otherwise.as_deref());
            }
            _ => return false,
        }
    }
    true
}

/// `W0215` for an `operand` (`left side`, `right side` or `operand`) of `token` that may be several
/// values, which the operator fails on (an order comparison, arithmetic, a negation) or never
/// equals a single value with (`=`, `!=`, `in`). The text tells an operand that is always an array
/// (`tags = "x"` is always false) from one that is an array only for some documents (`items.qty =
/// 2`, true for an order of one item). `sides` are the left and right sides of `=` and `!=`, which
/// the hint rewrites with `in`.
fn several_diagnostic(
    text: &str,
    operand: &str,
    token: &str,
    (node, ty): (&Node, &Ty<'_>),
    cause: Span,
    sides: Option<[(&Node, &Ty<'_>); 2]>,
    out: &mut Vec<Diagnostic>,
) {
    let short = |node: &Node| short_source(text, node);
    let value = short(node);
    let array = always_array(ty);
    let reason = match (array, token) {
        (false, _) if ty.by_group => SEVERAL_IN_GROUP.to_owned(),
        (false, _) => format!("may be several values, because of {}", quoted(text, cause)),
        (true, "<" | "<=" | ">" | ">=") => "is an array, which has no order".to_owned(),
        (true, "=" | "!=") => "is an array, which never equals one value".to_owned(),
        (true, "in") => {
            "is an array, which is looked for whole among the items on the right".to_owned()
        }
        (true, _) => "is an array, not a number".to_owned(),
    };
    let among = if array { "its items" } else { "them" };
    let hint = match (token, sides) {
        ("<" | "<=" | ">" | ">=", _) => match greatest(text, node, ty) {
            Some(one) => {
                format!("compare one of them, such as {one}, or test each one in a filter")
            }
            None => "test each one in a filter".to_owned(),
        },
        ("in", _) => "test each one in a filter".to_owned(),
        ("=" | "!=", Some(sides)) => {
            // `in` gives what `=` gives where the operand is one value: the other side is one.
            let other = sides
                .iter()
                .find(|(n, _)| !std::ptr::eq(*n, node))
                .map_or(node, |s| s.0);
            let found = format!("{} in {value}", short(other));
            if token == "=" {
                format!("to look for the value among {among}, write `{found}`")
            } else {
                // `!=` is false where a side is undefined, `$not(… in …)` true: `$exists` keeps it.
                let exists: String = sides
                    .iter()
                    .filter(|(_, ty)| ty.undefined.is_some())
                    .map(|(n, _)| format!("$exists({}) and ", short(n)))
                    .collect();
                format!(
                    "to check that the value is not among {among}, write `{exists}$not({found})`"
                )
            }
        }
        _ if all_are(ty, 'n') => {
            format!("compute one of them, such as `$sum({value})`, or each one inside a step")
        }
        _ => "compute each one inside a step".to_owned(),
    };
    out.push(Diagnostic::new(
        Severity::Warning,
        "W0215",
        node.span,
        &[
            ("side", operand),
            ("token", token),
            ("reason", &reason),
            ("hint", &hint),
        ],
    ));
}

/// `W0215` for the sides of `=`, `!=` and `in` that may be several values, an array that never
/// equals the single value on the other side: of `=` and `!=`, a side whose other side is one
/// value, and the left side of `in`, which is looked for among the items on the right.
fn several_compared(
    text: &str,
    op: BinaryOp,
    (lhs, left): (&Node, &Ty<'_>),
    (rhs, right): (&Node, &Ty<'_>),
    out: &mut Vec<Diagnostic>,
) {
    let sides = Some([(lhs, left), (rhs, right)]);
    if let Some(cause) = several_values(lhs, left)
        && (op == BinaryOp::In || one_value(right))
    {
        several_diagnostic(
            text,
            "left side",
            op.symbol(),
            (lhs, left),
            cause,
            sides,
            out,
        );
    }
    if op != BinaryOp::In
        && let Some(cause) = several_values(rhs, right)
        && one_value(left)
    {
        several_diagnostic(
            text,
            "right side",
            op.symbol(),
            (rhs, right),
            cause,
            sides,
            out,
        );
    }
}

/// `W0210` for each literal on the right of `op` (`=`, `!=` or `in`) whose type a present value
/// of `lhs` never has, so that it never equals it: the right-hand side itself, or the items of
/// the array on the right of `in`.
fn equality_diagnostics(
    text: &str,
    op: BinaryOp,
    lhs: &Ty<'_>,
    rhs: &Node,
    out: &mut Vec<Diagnostic>,
) {
    let Some((symbols, set)) = present_types(lhs) else {
        return;
    };
    for node in compared_literals(op, rhs) {
        let Some(value) = literal_value(node) else {
            continue;
        };
        let symbol = match value {
            JsonValue::Null => 'l',
            JsonValue::Bool(_) => 'b',
            JsonValue::Number(_) => 'n',
            JsonValue::String(_) => 's',
            _ => continue,
        };
        if set.contains(symbol) {
            continue;
        }
        out.push(Diagnostic::new(
            Severity::Warning,
            "W0210",
            node.span,
            &[
                ("value", &quoted(text, node.span)),
                ("type", &describe(&symbols)),
            ],
        ));
    }
}

/// The literals on the right of `op` that a comparison checks: the right-hand side itself, or
/// the items of the array on the right of `in`. A literal with a predicate or a group,
/// `"a"[false]`, is not that value, nor is an array with one, `["a", "b"][0]`, those items.
fn compared_literals(op: BinaryOp, rhs: &Node) -> Vec<&Node> {
    let plain = |node: &Node| {
        let attrs = node.attrs();
        attrs.stages.is_empty() && attrs.predicate.is_empty() && attrs.group.is_none()
    };
    let literals: Vec<&Node> = match &rhs.kind {
        NodeKind::Array { items } if op == BinaryOp::In && plain(rhs) => items.iter().collect(),
        NodeKind::Array { .. } => Vec::new(),
        _ => vec![rhs],
    };
    literals.into_iter().filter(|n| plain(n)).collect()
}

/// `value` as a JSONata literal: a string in `quote` (`'` or `"`) when it can be (JSONata has no
/// `\'` escape, so a string holding `'` keeps double quotes), other values as JSON. What
/// [`ValueRequest::literal`] writes.
///
/// ```
/// use serde_json::json;
///
/// assert_eq!(jlens_schema::value_literal(&json!("a\"b"), '\''), r#"'a\"b'"#);
/// assert_eq!(jlens_schema::value_literal(&json!("it's"), '\''), r#""it's""#);
/// assert_eq!(jlens_schema::value_literal(&json!([1, null]), '"'), "[1,null]");
/// ```
pub fn value_literal(value: &JsonValue, quote: char) -> String {
    let json = match value {
        // As deep as the caller gives it: written without `serde_json`'s recursion.
        JsonValue::Array(_) | JsonValue::Object(_) => return jlens_core::format_json(value, false),
        scalar => scalar.to_string(),
    };
    match value {
        // JSONata has no `\'` escape: a string with `'` keeps the double quotes.
        JsonValue::String(s) if quote == '\'' && !s.contains('\'') => {
            format!("'{}'", &json[1..json.len() - 1])
        }
        _ => json,
    }
}

/// Completion items for `values`, but those already `listed`, that start with `prefix` (ignoring
/// case; a string is matched without its quotes).
fn value_items(
    probe: &Probe<'_>,
    kept: impl Fn(&JsonValue) -> bool,
    prefix: &str,
    quote: char,
) -> Vec<CompletionItem> {
    let lower = prefix.to_lowercase();
    let listed = Values::of(&probe.listed);
    (probe.values.iter().enumerate())
        .filter(|(_, v)| kept(v) && !listed.contains(v))
        .filter(|(_, v)| {
            let text = match v {
                JsonValue::String(s) => s.clone(),
                other => other.to_string(),
            };
            text.to_lowercase().starts_with(&lower)
        })
        .map(|(at, v)| {
            let literal = value_literal(v, quote);
            CompletionItem {
                label: literal.clone(),
                kind: CompletionKind::Value,
                detail: (at >= probe.known).then(|| "some values".to_owned()),
                documentation: None,
                insert_text: literal,
            }
        })
        .collect()
}

impl LanguageService {
    /// A service for expressions over documents described by `schema` (or without a schema:
    /// functions and variables are still completed).
    pub fn new(schema: Option<Schema>) -> Self {
        LanguageService {
            schema: schema.map(Arc::new),
            variables: IndexMap::new(),
            functions: IndexMap::new(),
            result: None,
            context: Context::default(),
            regexes: RegexVerdicts::default(),
        }
    }

    /// Gives the documents `schema`, in place of the one the service was made with. An `Arc` is
    /// shared, so that many services of one schema, as those of rules that each declare something
    /// of their own, hold it once:
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use jlens_schema::{LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Arc::new(Schema::infer(&[json!({"items": [{"price": 2}]})]));
    /// let order = LanguageService::new(None).with_schema(schema.clone());
    /// let item = LanguageService::new(None).with_schema(schema).with_context_path("items[]");
    /// assert!(order.diagnostics("items.price").is_empty());
    /// assert!(item.diagnostics("price").is_empty());
    /// ```
    pub fn with_schema(mut self, schema: impl Into<Arc<Schema>>) -> Self {
        self.schema = Some(schema.into());
        self
    }

    /// Declares that expressions are evaluated as the body of the steps of `path`, as `body` is
    /// in `orders.items.(body)`: the context of an expression is then an item and not the
    /// document, and `%` is the value the last step was evaluated against (`%.%` the one
    /// before), where alone it fails with `S0217`. `$$` stays the document. The application
    /// gives the text as it is, and the offsets are those of the text.
    ///
    /// `path` is written as for [`Schema::shape_at`]: `orders[].items[]`, or `orders.items`, as a
    /// step reads the items of an array: one level of them, so that the context of `rows`, an
    /// array of arrays, is a row, as in `rows.(body)`, and that of `rows[][]` an item of it. A
    /// path the schema does not have gives an unknown context, where no field is warned about,
    /// and so does one that is not written as a path, which
    /// [`LanguageService::check_context_path`] tells. [`LanguageService::uses`] is not changed:
    /// it reads what an evaluation reads, of the expression the application compiles.
    ///
    /// ```
    /// use jlens_schema::{LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::infer(&[json!({"customer": "c", "items": [{"price": 1}]})]);
    /// let service = LanguageService::new(Some(schema)).with_context_path("items[]");
    ///
    /// assert!(service.diagnostics("price > 10 and %.customer = 'c'").is_empty());
    /// assert_eq!(service.diagnostics("customer")[0].code, "W0201");
    /// let labels: Vec<_> = service.complete("%.", 2).items.into_iter().map(|i| i.label).collect();
    /// assert_eq!(labels, ["customer", "items"]);
    /// ```
    pub fn with_context_path(mut self, path: &str) -> Self {
        self.context = match crate::shape::parse_path(path) {
            Some(steps) => Context::Path(steps),
            None => Context::Unknown,
        };
        self
    }

    /// Whether `path` is written as [`LanguageService::with_context_path`] reads one, and what
    /// is wrong otherwise: an application that takes the path from its configuration reports it,
    /// where the service would only know nothing of the context.
    ///
    /// ```
    /// use jlens_schema::LanguageService;
    ///
    /// assert!(LanguageService::check_context_path("orders[].items[]").is_ok());
    /// assert!(LanguageService::check_context_path("orders..items").is_err());
    /// ```
    pub fn check_context_path(path: &str) -> Result<(), String> {
        match crate::shape::parse_path(path) {
            Some(_) => Ok(()),
            None => Err(format!(
                "`{path}` is not a path: write the names of its fields with a `.` between them, \
                 such as `orders[].items[]`, a name that holds a `.` between backquotes, in {} \
                 steps at most",
                crate::shape::MAX_PATH_STEPS
            )),
        }
    }

    /// Declares the types the result of an expression is expected to have, as the conditions
    /// of a rules engine must give a boolean: [`LanguageService::diagnostics`] then warns about
    /// a result that never has one of them (`W0212`), may have another type (`W0213`), or may
    /// be undefined (`W0214`). `Number` accepts an integer too.
    ///
    /// ```
    /// use jlens_schema::{JsonType, LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::infer(&[json!({"total": 10, "notes": "a"}), json!({"total": 5})]);
    /// let service = LanguageService::new(Some(schema)).with_result_type([JsonType::Boolean]);
    ///
    /// assert!(service.diagnostics("total > 1000").is_empty());
    /// assert_eq!(service.diagnostics("total")[0].code, "W0212");
    /// assert_eq!(service.diagnostics("$contains(notes, 'x')")[0].code, "W0214");
    /// ```
    pub fn with_result_type(mut self, types: impl IntoIterator<Item = JsonType>) -> Self {
        self.result = Some(types.into_iter().collect());
        self
    }

    /// The types declared by [`LanguageService::with_result_type`], if any: those that
    /// [`ResultType::check`] compares a result with.
    pub fn expected_result_type(&self) -> Option<&[JsonType]> {
        self.result.as_deref()
    }

    /// What the typing knows of the result of the expression `text`: the types it may have,
    /// and whether it may be undefined or several values, with the operand that makes it so.
    /// See [`ResultType`].
    pub fn result_type(&self, text: &str) -> ResultType {
        let ast = self.parse(text);
        if ast
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            return ResultType {
                types: None,
                undefined: None,
                sequence: None,
            };
        }
        ResultType::of(&self.walk(&ast, &mut |_| {}))
    }

    /// Declares a variable the expression is evaluated with (a binding), optionally with the
    /// shape of its value, in place of one of the same name. A shape that refers to the
    /// definitions of a schema ([`Shape::references`]), as a recursive one does, is declared with
    /// that schema by [`LanguageService::with_variable_schema`]: here its references are unknown.
    pub fn with_variable(self, name: impl Into<String>, shape: Option<Shape>) -> Self {
        let schema = shape.map(|root| Schema {
            root,
            ..Schema::default()
        });
        self.declare_variable(name.into(), schema.map(Arc::new))
    }

    /// Declares a variable the expression is evaluated with (a binding), whose value `schema`
    /// describes, in place of one of the same name. An `Arc` is shared, as by
    /// [`LanguageService::with_schema`].
    pub fn with_variable_schema(
        self,
        name: impl Into<String>,
        schema: impl Into<Arc<Schema>>,
    ) -> Self {
        self.declare_variable(name.into(), Some(schema.into()))
    }

    /// One variable for each name, the last declared, as an evaluation keeps the last bound.
    fn declare_variable(mut self, name: String, schema: Option<Arc<Schema>>) -> Self {
        self.variables.shift_remove(&name);
        self.variables.insert(name, schema);
        self
    }

    /// Declares a host function the expression is evaluated with. It is completed, and shown by
    /// hover and signature help, like a built-in function, and replaces a built-in function of
    /// the same name.
    pub fn with_function(mut self, function: FunctionDecl) -> Self {
        self.functions.shift_remove(&function.name);
        self.functions.insert(function.name.clone(), function);
        self
    }

    /// The declared functions, then the built-in functions they do not replace.
    fn functions(&self) -> Vec<FunctionView> {
        let declared = self.functions.values().map(FunctionView::declared);
        let built_in = built_ins()
            .iter()
            .filter(|b| !self.functions.contains_key(b.name))
            .map(FunctionView::built_in);
        declared.chain(built_in).collect()
    }

    fn function(&self, name: &str) -> Option<FunctionView> {
        match self.functions.get(name) {
            Some(f) => Some(FunctionView::declared(f)),
            None => built_ins()
                .iter()
                .find(|b| b.name == name)
                .map(FunctionView::built_in),
        }
    }

    /// Whether `name` is a declared variable, the context or the document.
    pub(crate) fn is_variable(&self, name: &str) -> bool {
        name.is_empty() || name == "$" || self.variables.contains_key(name)
    }

    /// Whether `name` is a declared or built-in function.
    fn is_function(&self, name: &str) -> bool {
        self.functions.contains_key(name) || built_ins().iter().any(|b| b.name == name)
    }

    fn root_ty(&self) -> Ty<'_> {
        match &self.schema {
            Some(s) => Ty::of(&s.root, &s.definitions),
            None => Ty::data(),
        }
    }

    /// Parses `text`, as the body of the context's steps.
    fn parse(&self, text: &str) -> Ast {
        let steps = match &self.context {
            Context::Path(steps) => steps.iter().filter(|(name, _)| name.is_some()).count(),
            // Any parent an expression refers to may be there.
            Context::Unknown => crate::shape::MAX_PATH_STEPS,
        };
        parse_recover_as_body(text, steps)
    }

    /// The type of the context an expression is evaluated against, and those of the values the
    /// context's steps were evaluated against, the document first: what `%` refers to.
    fn context_tys(&self) -> (Ty<'_>, Vec<Ty<'_>>) {
        let Context::Path(steps) = &self.context else {
            return (Ty::data(), Vec::new());
        };
        let mut cur = self.root_ty();
        let mut parents: Vec<Ty<'_>> = Vec::new();
        for (name, arrays) in steps {
            if let Some(name) = name {
                // `%` is the item the step is evaluated against, as in a path: the document
                // whole for the first, an array too.
                parents.push(cur.clone());
                cur = cur.field(name, Span::default());
            }
            // A step gives the items of an array, one level down, and each `[]` after the first
            // those of an item.
            for _ in 0..(*arrays).max(1) {
                cur = cur.items();
            }
            if cur.shapes.is_empty() {
                // A path the schema does not have, but for some of the values.
                cur = Ty {
                    some: cur.some,
                    ..Ty::data()
                };
            }
        }
        (cur, parents)
    }

    fn externals(&self) -> Scope<'_> {
        self.variables
            .iter()
            .map(|(n, s)| {
                let ty = s
                    .as_ref()
                    .map_or_else(Ty::data, |s| Ty::of(&s.root, &s.definitions));
                (n.clone(), ty)
            })
            .collect()
    }

    /// Walks `ast`, calling `visit` for each field reference and variable, and gives the type of
    /// its result.
    fn walk<'s>(&'s self, ast: &Ast, visit: &mut dyn FnMut(Event<'_, 's>)) -> Ty<'s> {
        // Declared functions are external names too: a call to one is not typed as a built-in.
        // A call to one is typed from its signature, unless a variable of its name hides it.
        let (mut externals, mut functions) = (self.externals(), Scope::default());
        for (name, function) in &self.functions {
            if !self.variables.contains_key(name) {
                externals.push(name.clone(), Ty::unknown());
                functions.push(name.clone(), declared_result(function.signature.as_deref()));
            }
        }
        let mut walker = Walker::new(self.root_ty(), &externals, &functions, visit);
        let (mut ctx, parents) = self.context_tys();
        ctx.document = matches!(&self.context, Context::Path(steps) if steps.is_empty());
        // A parent operator that refers past the expression reads a value of the context's path.
        let mut scope: Scope<'s> = ast
            .slots
            .iter()
            .filter(|slot| (1..=parents.len()).contains(&slot.enclosing()))
            .map(|slot| {
                let parent = parents[parents.len() - slot.enclosing()].clone();
                (slot.label.clone(), parent)
            })
            .collect();
        walker.run(&ast.root, &ctx, &mut scope)
    }

    /// Suggestions for the word at `offset`. Past 1 MiB of what a definition says for many of the
    /// fields offered, the documentation of each has the first 256 bytes of such a part: hover has all
    /// of it.
    pub fn complete(&self, text: &str, offset: usize) -> Completions {
        let (code, mark) = after_mark(text);
        let mut found = self.complete_code(code, offset.saturating_sub(mark));
        let moved = |range: Span| Span::new(range.start + mark, range.end + mark);
        found.range = moved(found.range);
        if let Some(request) = &mut found.value_request {
            request.range = moved(request.range);
        }
        found
    }

    /// [`LanguageService::complete`] in a text without a byte order mark.
    fn complete_code(&self, text: &str, offset: usize) -> Completions {
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let empty = |range| Completions {
            range,
            items: Vec::new(),
            value_request: None,
        };
        match lexical_state(text, offset) {
            // A template's text is not code: nothing to complete until a `{`.
            Lexical::Comment | Lexical::Regex | Lexical::TemplateText => {
                return empty(Span::new(offset, offset));
            }
            Lexical::String(start, closed) => {
                // Complete a value of the comparison the literal is the right-hand side of; the
                // whole literal is replaced. The rest of an unclosed literal stays as it is.
                let end = replaced_to(text, offset, closed);
                let modified = format!("{} {PLACEHOLDER} {}", &text[..start], &text[end..]);
                let probe = self.probe(&modified, false);
                let quote = if text[start..].starts_with('\'') {
                    '\''
                } else {
                    '"'
                };
                let prefix = &text[start + 1..offset];
                let strings = |v: &JsonValue| v.is_string();
                let range = Span::new(start, end);
                return Completions {
                    range,
                    items: value_items(&probe, strings, prefix, quote),
                    value_request: self.value_request(&probe, prefix, range, quote),
                };
            }
            Lexical::Backquote(start, closed) => {
                // Complete a quoted field name; the whole name is replaced, its closing quote
                // too.
                let end = replaced_to(text, offset, closed);
                let prefix = &text[start + 1..offset];
                let modified = format!("{} {PLACEHOLDER} {}", &text[..start], &text[end..]);
                let probe = self.probe(&modified, false);
                let mut items = self.field_items(probe.ctx.as_ref(), prefix);
                for item in &mut items {
                    item.insert_text = format!("`{}`", item.label);
                }
                return Completions {
                    range: Span::new(start, end),
                    items,
                    value_request: None,
                };
            }
            Lexical::Code => {}
        }

        // The word around the cursor. It ends at a guillemet, which VS Code inserts after a
        // `{` it does not close (`«{cust|»`).
        let in_word = |c: char| is_word_char(c) && c != '«' && c != '»';
        let start = text[..offset]
            .char_indices()
            .rev()
            .take_while(|(_, c)| in_word(*c))
            .last()
            .map_or(offset, |(i, _)| i);
        let end = offset
            + text[offset..]
                .chars()
                .take_while(|c| in_word(*c))
                .map(char::len_utf8)
                .sum::<usize>();
        let prefix = &text[start..offset];
        let range = Span::new(start, end);
        let before = text[..start].trim_end();
        let after_dot = before.ends_with('.') && !before.ends_with("..");
        let previous = before.chars().last();

        // After a complete operand and whitespace, an operator is expected.
        let previous_word: String = before
            .chars()
            .rev()
            .take_while(|c| is_word_char(*c))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        // `and`, `or` and `in` are operators where an operand ends before them, and names
        // elsewhere (`obj.in`).
        let keyword = matches!(previous_word.as_str(), "and" | "or" | "in")
            && ends_operand(text, before.len() - previous_word.len());
        let operator_position = !prefix.starts_with('$')
            && before.len() < start
            && previous.is_some_and(|c| is_word_char(c) || ")]}\"'`".contains(c))
            && !before.ends_with('$')
            && !keyword;
        if operator_position && !after_dot {
            let ops = [
                ("and", "Both conditions hold"),
                ("or", "Either condition holds"),
                ("in", "Value is one of the items of an array"),
            ];
            let items = ops
                .iter()
                .filter(|(op, _)| op.starts_with(prefix))
                .map(|(op, doc)| CompletionItem {
                    label: (*op).into(),
                    kind: CompletionKind::Operator,
                    detail: None,
                    documentation: Some((*doc).into()),
                    insert_text: (*op).into(),
                })
                .collect();
            return Completions {
                range,
                items,
                value_request: None,
            };
        }

        let variable_mode = prefix.starts_with('$');
        let placeholder = if variable_mode {
            format!("${PLACEHOLDER}")
        } else {
            PLACEHOLDER.to_owned()
        };
        // A guillemet after the word would be read as part of the placeholder's name.
        let rest = &text[end..];
        let space = if rest.starts_with(['«', '»']) {
            " "
        } else {
            ""
        };
        let modified = format!("{}{placeholder}{space}{rest}", &text[..start]);
        let probe = self.probe(&modified, variable_mode);

        let mut items = Vec::new();
        let mut value_request = None;
        if !variable_mode && !after_dot {
            items.extend(value_items(&probe, |_| true, prefix, '"'));
            value_request = self.value_request(&probe, prefix, range, '"');
        }
        if variable_mode {
            items.extend(self.variable_items(&probe.scope, &prefix[1..]));
            items.extend(self.function_items(&prefix[1..]));
        } else {
            items.extend(self.field_items(probe.ctx.as_ref(), prefix));
            if !after_dot {
                items.extend(self.variable_items(&probe.scope, prefix));
                items.extend(self.function_items(prefix));
                for kw in ["true", "false", "null"] {
                    if kw.starts_with(prefix) && !prefix.is_empty() {
                        items.push(CompletionItem {
                            label: kw.into(),
                            kind: CompletionKind::Keyword,
                            detail: None,
                            documentation: None,
                            insert_text: kw.into(),
                        });
                    }
                }
            }
        }
        Completions {
            range,
            items,
            value_request,
        }
    }

    /// The request for the values of the open domain the probe found, if any.
    fn value_request(
        &self,
        probe: &Probe<'_>,
        prefix: &str,
        range: Span,
        quote: char,
    ) -> Option<ValueRequest> {
        let shape = probe.domain?;
        Some(ValueRequest {
            domain: shape.domain.clone()?,
            path: self
                .schema
                .as_deref()
                .and_then(|schema| shape_path(schema, shape)),
            prefix: prefix.to_owned(),
            range,
            quote,
            conditions: probe.conditions.clone(),
            in_array: probe.in_array,
            listed: probe.listed.clone(),
        })
    }

    /// The condition a comparison beside the cursor sets: a field of the schema compared with a
    /// literal by `=`, or with an array of literals by `in`.
    fn value_condition(&self, op: BinaryOp, lhs: &Ty<'_>, rhs: &Node) -> Option<ValueCondition> {
        let values = match (op, &rhs.kind) {
            (BinaryOp::In, NodeKind::Array { items }) => items
                .iter()
                .map(literal_value)
                .collect::<Option<Vec<_>>>()?,
            (BinaryOp::Eq | BinaryOp::In, _) => vec![literal_value(rhs)?],
            _ => return None,
        };
        if values.is_empty() {
            return None;
        }
        let schema = self.schema.as_ref()?;
        let (shapes, _) = offered_shapes(lhs);
        let path = (shapes.iter()).find_map(|shape| shape_path(schema, shape.shape))?;
        Some(ValueCondition { path, values })
    }

    /// Parses `modified` (which contains the placeholder) and finds the placeholder's context.
    fn probe<'s>(&'s self, modified: &str, variable: bool) -> Probe<'s> {
        let ast = self.parse(modified);
        let siblings = if variable {
            Vec::new()
        } else {
            sibling_comparisons(&ast.root)
        };
        let mut probe = Probe::default();
        let mut visit = |event: Event<'_, 's>| match event {
            Event::Field {
                name, ctx, scope, ..
            } if !variable && name == PLACEHOLDER => {
                probe.ctx = Some(ctx.clone());
                probe.scope = scope.clone();
            }
            Event::Variable { name, scope, .. } if variable && name == PLACEHOLDER => {
                probe.scope = scope.clone();
                probe.found_variable = true;
            }
            Event::Compare {
                node, op, lhs, rhs, ..
            } if !variable => {
                if siblings.iter().any(|&s| std::ptr::eq(s, node)) {
                    if let Some(condition) = self.value_condition(op, lhs, rhs) {
                        probe.conditions.push(condition);
                    }
                    return;
                }
                let listed = match &rhs.kind {
                    NodeKind::Array { items }
                        if op == BinaryOp::In && items.iter().any(is_placeholder) =>
                    {
                        Some(items.iter().filter_map(literal_value).collect())
                    }
                    _ if is_placeholder(rhs) => Some(Vec::new()),
                    _ => None,
                };
                if let Some(listed) = listed {
                    let (shapes, known) = offered_shapes(lhs);
                    probe.values = enumeration(shapes.iter().copied());
                    probe.known = enumeration(shapes[..known].iter().copied()).len();
                    probe.listed = listed;
                    let domain = shapes.iter().find(|shape| shape.domain.is_some());
                    probe.domain = domain.map(|shape| shape.shape);
                    probe.in_array = matches!(rhs.kind, NodeKind::Array { .. });
                }
            }
            _ => {}
        };
        self.walk(&ast, &mut visit);
        if probe.ctx.is_none() && !probe.found_variable && !variable {
            // Could not locate the cursor (very broken input): offer the context's fields.
            probe.ctx = Some(self.context_tys().0);
        }
        probe
    }

    fn field_items(&self, ctx: Option<&Ty<'_>>, prefix: &str) -> Vec<CompletionItem> {
        let Some(ctx) = ctx else {
            return Vec::new();
        };
        let lower = prefix.to_lowercase();
        let mut asked = Asked::new();
        let mut fields = ctx.fields();
        fields.retain(|(name, f, defs, _)| {
            name.to_lowercase().starts_with(&lower) && !asked.hidden(&f.shape, defs)
        });
        // Those of some of the values only last; required fields first, then by how often they
        // occur, whose bits are in the order of the numbers from zero on; ties keep schema order.
        let order = |(_, f, _, some): &(_, &Field, _, bool)| {
            let group = 2 * u64::from(*some) + u64::from(!f.required);
            (group, !f.presence.max(0.0).to_bits())
        };
        sorted(fields, order)
            .into_iter()
            .map(|(name, f, defs, some)| CompletionItem {
                label: name.to_owned(),
                kind: CompletionKind::Field,
                detail: Some(asked.detail(&f.shape, defs, some)),
                documentation: asked.docs(&f.shape, defs, f),
                insert_text: field_insert(name),
            })
            .collect()
    }

    fn variable_items(&self, scope: &Scope<'_>, prefix: &str) -> Vec<CompletionItem> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut items = Vec::new();
        let mut summaries = Summaries::default();
        let externals = self.externals();
        for (name, ty) in scope.names().into_iter().rev().chain(externals.names()) {
            // The items `%` refers to are bound under labels no variable can have (`!0`).
            let slot = name.starts_with('!');
            if name.starts_with(prefix) && !name.is_empty() && !slot && seen.insert(name) {
                items.push(CompletionItem {
                    label: format!("${name}"),
                    kind: CompletionKind::Variable,
                    detail: ty.and_then(|ty| variable_summary(ty, &mut summaries)),
                    documentation: None,
                    insert_text: format!("${name}"),
                });
            }
        }
        for (name, doc) in [("$", "The context value"), ("$$", "The input document")] {
            if prefix.is_empty() || name[1..].starts_with(prefix) {
                items.push(CompletionItem {
                    label: name.into(),
                    kind: CompletionKind::Variable,
                    detail: None,
                    documentation: Some(doc.into()),
                    insert_text: name.into(),
                });
            }
        }
        items
    }

    fn function_items(&self, prefix: &str) -> Vec<CompletionItem> {
        self.functions()
            .into_iter()
            .filter(|f| f.name.starts_with(prefix))
            .map(|f| CompletionItem {
                label: format!("${}", f.name),
                kind: CompletionKind::Function,
                detail: (!f.signature.is_empty()).then(|| f.signature.clone()),
                documentation: (!f.summary.is_empty()).then_some(f.summary),
                insert_text: format!("${}", f.name),
            })
            .collect()
    }

    /// Syntax errors, annotation warnings, references to fields the schema does not have,
    /// literals compared with a field outside its declared `enum` or `const`, calls of unknown
    /// functions, with the wrong number of arguments or with arguments of types the signature
    /// does not accept, when variables are declared, references to variables that are not, and
    /// regular expression literals whose pattern or flags are invalid (`S0302`, which an
    /// evaluation raises only when it reaches the literal).
    pub fn diagnostics(&self, text: &str) -> Vec<Diagnostic> {
        self.checked(text)
    }

    /// [`LanguageService::diagnostics`], which keeps what it reads of the schema.
    fn checked<'s>(&'s self, text: &str) -> Vec<Diagnostic> {
        let ast = self.parse(text);
        let mut out = ast.diagnostics.clone();
        let mut met: Met<'s> = Met::new();
        // The names nothing binds where they are, and those bound somewhere in the expression,
        // which tell a name that is not known from one used outside its scope. Where the functions
        // not known are called: the walk tells each as a variable too, before it.
        let mut unknown: Vec<Unknown> = Vec::new();
        let mut assigned: HashSet<String> = HashSet::new();
        let mut called: HashSet<usize> = HashSet::new();
        // The operations of a group's values whose hint evaluates them for each item. An operation
        // around them, walked after them, whose hint does so too says it for them.
        let mut moved: Vec<(Span, Diagnostic)> = Vec::new();
        let mut grouped = |node: &Node,
                           op: Option<BinaryOp>,
                           operands: &[(&str, &Node, &Ty<'_>)],
                           scope: &Scope<'_>,
                           out: &mut Vec<Diagnostic>| {
            let (diagnostic, moves) = grouped_diagnostic(text, node, op, operands, scope);
            if !moves {
                out.push(diagnostic);
                return;
            }
            let inside = |s: &Span| s.start >= node.span.start && s.end <= node.span.end;
            while moved.last().is_some_and(|(s, _)| inside(s)) {
                moved.pop();
            }
            moved.push((node.span, diagnostic));
        };
        let mut visit = |event: Event<'_, 's>| match event {
            Event::Field {
                node, name, ctx, ..
            } if ctx.is_known_objects() && !ctx.has_field(name) => {
                let span = name_span(node);
                let hint = did_you_mean(met.near_field(name, ctx), "");
                out.push(Diagnostic::new(
                    Severity::Warning,
                    "W0201",
                    span,
                    &[("token", name), ("hint", &hint)],
                ));
            }
            Event::Call {
                node,
                name,
                types,
                partial,
                bound,
            } if !bound && !self.is_variable(name) => match self.function(name) {
                Some(function) => call_diagnostics(node, &function, types, partial, &mut out),
                None => {
                    let declared = self.functions.keys().map(String::as_str);
                    let mut known = declared.chain(built_ins().iter().map(|f| f.name));
                    let count = self.functions.len() + built_ins().len();
                    let hint = did_you_mean(met.near(name, count, &mut known), "$");
                    if called.insert(node.span.start) {
                        unknown.push(Unknown::new(node.span, name, "W0202", hint));
                    }
                }
            },
            // The declarations are taken to be complete where there are some.
            Event::Variable {
                node, name, scope, ..
            } if !self.variables.is_empty()
                && !self.is_variable(name)
                && !self.is_function(name)
                && !scope.has(name) =>
            {
                let declared = self.variables.keys().map(String::as_str);
                // The items `%` refers to are bound under labels no variable can have (`!0`).
                let count = self.variables.len() + scope.count();
                let bound = std::iter::once_with(|| scope.names()).flatten();
                let bound = bound.map(|(n, _)| n).filter(|n| !n.starts_with('!'));
                let hint = did_you_mean(met.near(name, count, &mut declared.chain(bound)), "$");
                unknown.push(Unknown::new(node.span, name, "W0204", hint));
            }
            Event::Bind { name } => {
                assigned.insert(name.to_owned());
            }
            Event::Unreached { node, clauses } => {
                out.push(unreached_diagnostic(text, node, clauses))
            }
            Event::Compare {
                node,
                op,
                lhs,
                rhs,
                left,
                right,
                scope,
            } => {
                match met.declared(lhs) {
                    Some(values) => value_diagnostics(text, op, &values, rhs, &mut met, &mut out),
                    // Two literals compared are left alone: the reader sees both.
                    None if literal_value(left).is_none() => {
                        equality_diagnostics(text, op, lhs, rhs, &mut out);
                    }
                    None => {}
                }
                if op == BinaryOp::In && lhs.by_group && several_values(left, lhs).is_some() {
                    let operands = [("left side", left, lhs)];
                    grouped(node, Some(op), &operands, scope, &mut out);
                } else {
                    several_compared(text, op, (left, lhs), (rhs, right), &mut out);
                }
            }
            Event::Operands {
                node,
                op,
                lhs,
                rhs,
                scope,
            } => {
                operand_diagnostics(node, op, lhs, rhs, &mut out);
                let mut of_group = Vec::new();
                for (side, (operand, ty)) in [("left side", lhs), ("right side", rhs)] {
                    let Some(cause) = several_values(operand, ty) else {
                        continue;
                    };
                    if ty.by_group {
                        of_group.push((side, operand, ty));
                    } else {
                        let op = op.symbol();
                        several_diagnostic(text, side, op, (operand, ty), cause, None, &mut out);
                    }
                }
                if !of_group.is_empty() {
                    grouped(node, Some(op), &of_group, scope, &mut out);
                }
            }
            Event::Negate {
                node,
                operand,
                ty,
                scope,
            } => {
                match several_values(operand, ty) {
                    Some(_) if ty.by_group => {
                        grouped(node, None, &[("operand", operand, ty)], scope, &mut out);
                    }
                    Some(cause) => {
                        let operand = (operand, ty);
                        several_diagnostic(text, "operand", "-", operand, cause, None, &mut out);
                    }
                    None => {}
                }
                if let Some((symbols, set)) = present_types(ty)
                    && !set.contains('n')
                {
                    out.push(Diagnostic::new(
                        Severity::Warning,
                        "W0211",
                        operand.span,
                        &[("type", &describe(&symbols))],
                    ));
                }
            }
            Event::Field { .. } | Event::Call { .. } | Event::Variable { .. } => {}
        };
        let result = self.walk(&ast, &mut visit);
        if let Some(expected) = &self.result
            && !ast
                .diagnostics
                .iter()
                .any(|d| d.severity == Severity::Error)
        {
            result_diagnostics(text, &ast.root, &result, expected, &mut out);
        }
        out.extend(moved.into_iter().map(|(_, d)| d));
        let unknown =
            (unknown.into_iter()).filter(|u| u.code == "W0202" || !called.contains(&u.span.start));
        out.extend(unknown.map(|u| u.diagnostic(&assigned)));
        out.extend(self.regexes.diagnostics(&ast));
        sorted(out, |d| (d.span.start as u64, 0))
    }

    /// Information about the field, variable or function at `offset`.
    pub fn hover(&self, text: &str, offset: usize) -> Option<Hover> {
        let ast = self.parse(text);
        let mut best: Option<(Span, String)> = None;
        // The narrowest of those that `offset` is in.
        let mut consider = |span: Span, contents: String| {
            if best
                .as_ref()
                .is_none_or(|(b, _)| span.end - span.start <= b.end - b.start)
            {
                best = Some((span, contents));
            }
        };
        let mut visit = |event: Event<'_, '_>| match event {
            Event::Field {
                node, name, ctx, ..
            } if name_span(node).contains(offset) => {
                let span = name_span(node);
                let elements = ctx.elements();
                let mut given: Vec<Given<'_>> = given_by(&elements.shapes, name).collect();
                // Then those of some of the values only.
                let known = given.len();
                given.extend(given_by(&elements.some, name));
                // The documentation of the first that lists it, or of the first.
                let first = given.iter().find(|g| g.2.is_some()).or(given.first());
                let contents = match first {
                    None if ctx.is_known_objects() => format!("`{name}`: not in the schema"),
                    None => format!("`{name}`"),
                    // A field an open object may have, of no shape the schema gives.
                    Some((other, _, None))
                        if given.len() == 1
                            && other.types.is_empty()
                            && other.references.is_empty()
                            && other.some_values.is_empty() =>
                    {
                        format!("`{name}`")
                    }
                    Some(&(shape, defs, field)) => {
                        let shapes: Vec<Sh<'_>> = (given.iter())
                            .map(|&(shape, defs, _)| Sh { shape, defs })
                            .collect();
                        // What the field is of some of the values is asked only where one says so.
                        let some = given.len() > known || !Ty::of_any(&shapes).some.is_empty();
                        let mut summaries = Summaries::default();
                        let summary = if some {
                            let value = ctx.field(name, Span::default());
                            field_summary(&value, given.len() > known, &mut summaries)
                        } else if elements.partial {
                            // A context that may be anything may give the field any value too.
                            "unknown".to_owned()
                        } else {
                            summaries.of(&shapes)
                        };
                        let mut s = format!("`{name}`: {summary}");
                        if let Some(docs) = shape_docs(shape, defs, field) {
                            s.push_str("\n\n");
                            s.push_str(&docs);
                        }
                        s
                    }
                };
                consider(span, contents);
            }
            Event::Variable {
                node,
                name,
                ty,
                scope,
            } if node.span.contains(offset) => {
                // A variable bound in the expression, or the host's, hides a function of its
                // name, built in or declared, as the typing and the checks of calls read it.
                let bound = scope.has(name) || self.variables.contains_key(name);
                let contents = match self.function(name).filter(|_| !bound) {
                    Some(f) => format!("`${}{}`\n\n{}", f.name, f.signature, f.summary),
                    None => match variable_summary(ty, &mut Summaries::default()) {
                        Some(summary) => format!("`${name}`: {summary}"),
                        None => format!("`${name}`"),
                    },
                };
                consider(node.span, contents);
            }
            _ => {}
        };
        self.walk(&ast, &mut visit);
        best.map(|(range, contents)| Hover { range, contents })
    }

    /// The function call around `offset` and the argument being edited.
    pub fn signature_help(&self, text: &str, offset: usize) -> Option<SignatureHelp> {
        let (text, mark) = after_mark(text);
        let mut offset = offset.saturating_sub(mark).min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        // The brackets open at `offset`, innermost last: each with where it is and the commas
        // read inside it. The braces of a template's expression count as those of an object.
        let mut open: Vec<(u8, usize, usize)> = Vec::new();
        // How many of each kind are open, so that a closing bracket that matches none is
        // passed over at once.
        let mut counts = [0_usize; 3];
        let kind = |c: u8| match c {
            b'(' | b')' => 0,
            b'[' | b']' => 1,
            _ => 2,
        };
        // Where each comment starts, by where it ends.
        let mut comments: HashMap<usize, usize> = HashMap::new();
        let code = |i, c| match c {
            b'(' | b'[' | b'{' => {
                open.push((c, i, 0));
                counts[kind(c)] += 1;
            }
            // A bracket closes the one it matches, and those left open inside it; one that
            // matches none closes nothing.
            b')' | b']' | b'}' if counts[kind(c)] > 0 => {
                while let Some((o, _, _)) = open.pop() {
                    counts[kind(o)] -= 1;
                    if kind(o) == kind(c) {
                        break;
                    }
                }
            }
            b',' => {
                if let Some((_, _, commas)) = open.last_mut() {
                    *commas += 1;
                }
            }
            _ => {}
        };
        scan(text, offset, code, |start, end| {
            comments.insert(end, start);
        });
        let &(b'(', i, commas) = open.last()? else {
            return None;
        };
        // The end of the code before `at`, past spaces and comments.
        let code_end = |mut at: usize| loop {
            at = text[..at].trim_end().len();
            match comments.get(&at) {
                Some(&start) => at = start,
                None => break at,
            }
        };
        let name_end = code_end(i);
        let name_start = text[..name_end]
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_word_char(*c))
            .last()
            .map_or(name_end, |(j, _)| j);
        let name = text[name_start..name_end].strip_prefix('$')?;
        let f = self.function(name)?;
        // `~>` passes its left-hand side as the first argument.
        let chained = text[..code_end(name_start)].ends_with("~>");
        Some(SignatureHelp {
            name: format!("${name}"),
            signature: f.signature,
            params: f.params.iter().map(|p| format!("${p}")).collect(),
            active_param: commas + usize::from(chained),
            summary: f.summary,
        })
    }
}

/// The fewest and the most arguments a signature accepts (`None`: no limit), or `None` when
/// there is no signature to check against. Parameters marked `?` are optional, and so are those
/// marked `-`, which take the context value; `+` takes one or more.
fn arity(signature: &str) -> Option<(usize, Option<usize>)> {
    if signature.is_empty() {
        return None;
    }
    let params = Signature::parse(signature).ok()?.params;
    let min = params.iter().map(|p| p.repeat().min()).sum();
    Some((min, params.iter().map(|p| p.repeat().max()).sum()))
}

/// One parameter of a signature: the symbols it accepts, how many arguments it takes, and the
/// type its array items must have.
struct Piece<'p> {
    set: &'p str,
    repeat: Repeat,
    items: Option<char>,
}

impl Piece<'_> {
    /// Whether an argument of these types may be accepted (unknown types always may).
    fn accepts(&self, arg: Option<&Symbols>) -> bool {
        let Some(arg) = arg else {
            return true;
        };
        // The values hold the items a sequence may give alone ([`Ty::symbols`]); an array is
        // passed whole, never one of its items. A value that is not an array is the one item of
        // the array a parameter wraps it in. An array of no items has items of every type.
        let mut items = arg
            .items
            .chars()
            .chain(arg.values.chars().filter(|c| *c != 'a'));
        arg.values.chars().any(|c| self.set.contains(c))
            && self
                .items
                .is_none_or(|want| arg.open || arg.empty_array() || items.any(|c| c == want))
    }
}

/// The index of the first argument whose known types `signature` cannot accept, as jsonata-js
/// finds it when it reports `T0410` or `T0412`, or `None`. Those of a `partial` application go
/// each to the parameter in its place, which those after a parameter that takes several have not.
fn mismatch(
    signature: &Signature,
    args: &[(Span, Option<Symbols>)],
    partial: bool,
) -> Option<usize> {
    let pieces: Vec<Piece> = signature
        .params
        .iter()
        .map(|p| {
            let items = match (p.array, p.subtype.as_deref().and_then(|s| s.chars().next())) {
                (true, Some(c)) if "snblo".contains(c) => Some(c),
                _ => None,
            };
            Piece {
                set: p.symbols(),
                repeat: p.repeat(),
                items,
            }
        })
        .collect();
    let args: Vec<Option<&Symbols>> = args.iter().map(|(_, s)| s.as_ref()).collect();
    if partial {
        let placed = pieces.iter().take_while(|p| p.repeat.max().is_some());
        return (args.iter().zip(placed)).position(|(arg, piece)| !piece.accepts(*arg));
    }
    // The end of the longest run of parameters that match from the start.
    let good_to = match_arguments(
        &pieces,
        args.len(),
        |p| p.repeat,
        |p, index| p.accepts(args[index]),
    )
    .err()?;
    args.get(good_to).copied().flatten().map(|_| good_to)
}

/// What says that a type is that of some of the values only.
const SOME_VALUES: &str = " (some values)";

/// What completion asks of the shapes of many fields. Several may refer to the same definition, which
/// may stand for many shapes: it is asked once.
struct Asked<'s> {
    summaries: Summaries<'s>,
    referred: ReferredTo<'s>,
    /// What the documentation of the fields may still say again.
    room: Room,
}

/// What was asked of definitions, by the definition referred to, and whether the values may be `null`
/// besides.
type ReferredTo<'s> = HashMap<(*const Shape, bool), Referred<'s>>;

#[derive(Default)]
struct Referred<'s> {
    hidden: Option<bool>,
    /// The type in words, and that of a field that only some of the objects are known to have.
    details: [Option<String>; 2],
    described: Option<Described<'s>>,
}

impl<'s> Referred<'s> {
    /// What was asked of the definition that `shape` refers to, where it says nothing else of its
    /// values but that they may be `null`.
    fn of<'a>(
        referred: &'a mut ReferredTo<'s>,
        shape: &Shape,
        defs: &'s Definitions,
    ) -> Option<&'a mut Referred<'s>> {
        let definition = single(shape, defs)?;
        let null = shape.types == [JsonType::Null];
        let alone = (null || shape.types.is_empty()) && shape.some_values.is_empty();
        alone.then(|| referred.entry((definition, null)).or_default())
    }
}

impl<'s> Asked<'s> {
    fn new() -> Self {
        let limits = Limits::now();
        Asked {
            summaries: Summaries::default(),
            referred: HashMap::new(),
            room: Room::within(Limits {
                again: limits.docs,
                ..limits
            }),
        }
    }

    /// Whether completion leaves out a field of `shape`.
    fn hidden(&mut self, shape: &'s Shape, defs: &'s Definitions) -> bool {
        match Referred::of(&mut self.referred, shape, defs).filter(|_| !shape.hidden) {
            Some(asked) => *asked.hidden.get_or_insert_with(|| hidden(shape, defs)),
            None => hidden(shape, defs),
        }
    }

    /// The type of a field of `shape` in words ([`field_summary`]).
    fn detail(&mut self, shape: &'s Shape, defs: &'s Definitions, some: bool) -> String {
        if !some && !shape.types.is_empty() && shape.references.is_empty() {
            return self.summaries.of(&[Sh { shape, defs }]);
        }
        let known = Referred::of(&mut self.referred, shape, defs);
        if let Some(told) = known.and_then(|asked| asked.details[usize::from(some)].clone()) {
            return told;
        }
        let told = field_summary(&Ty::of(shape, defs), some, &mut self.summaries);
        if let Some(asked) = Referred::of(&mut self.referred, shape, defs) {
            asked.details[usize::from(some)] = Some(told.clone());
        }
        told
    }

    /// The documentation of `field`, of `shape` ([`shape_docs`]).
    fn docs(&mut self, shape: &'s Shape, defs: &'s Definitions, field: &Field) -> Option<String> {
        let mut own = None;
        let described = match Referred::of(&mut self.referred, shape, defs) {
            Some(asked) => &mut asked.described,
            None => &mut own,
        };
        let described = described.get_or_insert_with(|| Described::of(shape, defs));
        described.documentation(shape, Some(field), &mut self.room)
    }
}

/// The type of a field, as hover and completion show it, one that only `some` of the objects are
/// known to have where that says so: where nothing tells what all its values are, what some of
/// them are ([`Ty::some`]), and that it is so.
fn field_summary<'s>(ty: &Ty<'s>, some: bool, summaries: &mut Summaries<'s>) -> String {
    let mut summary = match ty.some.is_empty() {
        true if ty.partial => "unknown".to_owned(),
        _ => summaries.of_some(&ty.shapes, &ty.some),
    };
    if some || !ty.some.is_empty() {
        summary.push_str(SOME_VALUES);
    }
    summary
}

/// The type of a variable, as hover and completion show it: its one shape, an array of it, or
/// either; `None` when the type is not fully known or has several shapes. Where one shape is all
/// that is known of some of its values ([`Ty::some`]), that one, and that it is so.
fn variable_summary<'s>(ty: &Ty<'s>, summaries: &mut Summaries<'s>) -> Option<String> {
    let of_some = !ty.some.is_empty();
    let told = |s: &&Sh<'_>| !(of_some && s.types.is_empty());
    let shapes = || ty.shapes.iter().filter(told).chain(&ty.some);
    // A number is one that may have a fraction, whatever else is known to have none.
    let number = shapes().any(|s| s.types == [JsonType::Number]);
    let mut shapes = shapes().filter(|s| !(number && s.types == [JsonType::Integer]));
    let (Some(shape), None) = (shapes.next(), shapes.next()) else {
        return None;
    };
    if ty.partial && !of_some || ty.function {
        return None;
    }
    let one = summaries.of(&[*shape]);
    let mut out = match ty.form {
        Form::Value => one,
        Form::Array => format!("array<{one}>"),
        Form::Either => format!("{one} | array<{one}>"),
    };
    if of_some {
        out.push_str(SOME_VALUES);
    }
    Some(out)
}

/// `a string`, `an array of numbers or strings`, `a number or null`...
fn describe(symbols: &Symbols) -> String {
    let plural = |c| match c {
        's' => "strings",
        'n' => "numbers",
        'b' => "booleans",
        'l' => "nulls",
        'o' => "objects",
        _ => "arrays",
    };
    let parts: Vec<String> = symbols
        .values
        .chars()
        .map(|c| match c {
            's' => "a string".to_owned(),
            'n' => "a number".to_owned(),
            'b' => "a boolean".to_owned(),
            'l' => "null".to_owned(),
            'o' => "an object".to_owned(),
            _ if symbols.empty_array() => "an empty array".to_owned(),
            _ if symbols.items.is_empty() => "an array".to_owned(),
            _ => {
                let items: Vec<&str> = symbols.items.chars().map(plural).collect();
                format!("an array of {}", items.join(" or "))
            }
        })
        .collect();
    parts.join(" or ")
}

/// `; did you mean `{prefix}{near}`?`, or nothing where no name is near.
fn did_you_mean(near: Option<&str>, prefix: &str) -> String {
    match near {
        Some(near) => format!("; did you mean `{prefix}{near}`?"),
        None => String::new(),
    }
}

/// The candidate within edit distance 2 of `name`, if any: the nearest, and the first of those.
pub(crate) fn closest<'a>(
    name: &str,
    candidates: &mut dyn Iterator<Item = &'a str>,
) -> Option<&'a str> {
    const MAX: usize = 2;
    /// The cells of a row that are read, those at most [`MAX`] from the diagonal: past them, the
    /// distance is more.
    const BAND: usize = 2 * MAX + 1;
    let a: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    // Reused across the candidates: an object may have thousands of fields, each read at every
    // keystroke while an unknown one is typed.
    let mut b: Vec<char> = Vec::new();
    // The edit distance of `a` and `b` when it is at most `MAX`.
    let mut distance = |candidate: &str| -> Option<usize> {
        looked(1);
        b.clear();
        if candidate.is_ascii() {
            // Most names: their length is known before they are lowercased.
            if a.len().abs_diff(candidate.len()) > MAX {
                return None;
            }
            b.extend(
                candidate
                    .bytes()
                    .map(|c| char::from(c.to_ascii_lowercase())),
            );
        } else {
            b.extend(candidate.chars().flat_map(char::to_lowercase));
            if a.len().abs_diff(b.len()) > MAX {
                return None;
            }
        }
        // The cell `k` of the row `i` is the distance of the first `i` characters of `a` to the
        // first `i + k - MAX` of `b`.
        let column = |i: usize, k: usize| (i + k).checked_sub(MAX).filter(|j| *j <= b.len());
        let mut above: [usize; BAND] = std::array::from_fn(|k| column(0, k).unwrap_or(BAND));
        for (i, ca) in a.iter().enumerate() {
            let mut row = [BAND; BAND];
            for k in 0..BAND {
                row[k] = match column(i + 1, k) {
                    None => continue,
                    Some(0) => i + 1,
                    Some(j) => {
                        let other = above[k] + usize::from(*ca != b[j - 1]);
                        let less = above.get(k + 1).map_or(BAND, |d| d + 1);
                        let more = k.checked_sub(1).map_or(BAND, |k| row[k] + 1);
                        other.min(less).min(more)
                    }
                };
            }
            // No cell of a row is below the smallest of the row above it.
            if row.iter().all(|d| *d > MAX) {
                return None;
            }
            above = row;
        }
        Some(above[b.len() + MAX - a.len()]).filter(|d| *d <= MAX)
    };
    let mut best: Option<(usize, &'a str)> = None;
    for candidate in candidates {
        if let Some(d) = distance(candidate)
            && best.is_none_or(|(b, _)| d < b)
        {
            best = Some((d, candidate));
        }
    }
    best.map(|(_, candidate)| candidate)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::closest;

    /// `closest` as it was before it skipped candidates by their length (0.34 #14).
    fn reference<'a>(name: &str, candidates: &[&'a str]) -> Option<&'a str> {
        fn distance(a: &str, b: &str) -> usize {
            let a: Vec<char> = a.chars().flat_map(char::to_lowercase).collect();
            let b: Vec<char> = b.chars().flat_map(char::to_lowercase).collect();
            let mut prev: Vec<usize> = (0..=b.len()).collect();
            for (i, ca) in a.iter().enumerate() {
                let mut cur = vec![i + 1; b.len() + 1];
                for (j, cb) in b.iter().enumerate() {
                    cur[j + 1] = (prev[j] + usize::from(ca != cb))
                        .min(prev[j + 1] + 1)
                        .min(cur[j] + 1);
                }
                prev = cur;
            }
            prev[b.len()]
        }
        candidates
            .iter()
            .map(|c| (distance(name, c), *c))
            .filter(|(d, _)| *d <= 2)
            .min_by_key(|(d, _)| *d)
            .map(|(_, c)| c)
    }

    #[test]
    fn closest_is_the_nearest_within_two_edits() {
        let candidates = [
            "unitPrice",
            "quantity",
            "type",
            "code",
            "id",
            "ÁREA",
            "área",
            "naïve",
            "İd",
            "x",
            "customerName",
            "customer",
            "abc",
            "abcde",
            "",
        ];
        let names = [
            "unitprice",
            "UNITPRICE",
            "unitPric",
            "quantty",
            "qty",
            "typ",
            "tpe",
            "codes",
            "Id",
            "ID",
            "area",
            "AREA",
            "naive",
            "id",
            "y",
            "",
            "xx",
            "custmer",
            "customerNam",
            "ab",
            "abcd",
            "abcdefg",
            "zzzzzz",
            "İ",
        ];
        for name in names {
            assert_eq!(
                closest(name, &mut candidates.into_iter()),
                reference(name, &candidates),
                "{name}"
            );
        }
        let near = |name| closest(name, &mut candidates.into_iter());
        assert_eq!(near("unitprice"), Some("unitPrice"));
        assert_eq!(near("zzzzzz"), None);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        /// The distance read near the diagonal alone is the one of the whole table.
        #[test]
        fn closest_is_that_of_the_whole_table(
            name in "[abAé]{0,7}",
            candidates in prop::collection::vec("[abAé]{0,7}", 0..6),
        ) {
            let candidates: Vec<&str> = candidates.iter().map(String::as_str).collect();
            let near = closest(&name, &mut candidates.iter().copied());
            prop_assert_eq!(near, reference(&name, &candidates));
        }
    }
}
