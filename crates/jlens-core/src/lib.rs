//! # jlens-core
//!
//! The JSONata language engine behind jlens: lexer, parser, evaluator, function library and
//! the evaluation audit subsystem.
//!
//! Compile an expression once, then evaluate it against any number of JSON documents:
//!
//! ```
//! use jlens_core::{Bindings, Expression};
//! use serde_json::json;
//!
//! let expr = Expression::compile("$sum(items[type = $kind].(price * qty))").unwrap();
//! let input = json!({"items": [
//!     {"type": "a", "price": 2.5, "qty": 4},
//!     {"type": "b", "price": 1.0, "qty": 1},
//! ]});
//! let bindings = Bindings::new().var("kind", "a");
//! assert_eq!(expr.evaluate(Some(&input), &bindings).unwrap(), Some(json!(10)));
//!
//! let err = Expression::compile("Account.Order[").unwrap_err();
//! assert_eq!(err.code(), "S0203");
//! ```
//!
//! For editors, [`parse_recover`] keeps going after syntax errors and returns a partial tree
//! together with [`Diagnostic`]s:
//!
//! ```
//! let ast = jlens_core::parse_recover("Account.");
//! assert!(ast.has_errors());
//! assert_eq!(ast.diagnostics[0].code, "S0207");
//! ```
//!
//! Parts of this crate are ported from [jsonata-js](https://github.com/jsonata-js/jsonata)
//! (MIT license, reproduced in `LICENSE`); the ported modules say so in their documentation.

pub mod annotation;
pub mod ast;
pub mod audit;
mod counted;
mod datetime;
pub mod debug;
mod document;
pub mod error;
mod eval;
pub mod functions;
mod host;
pub mod input;
mod json;
mod lexer;
mod map;
pub mod memory;
mod offsets;
pub mod output;
mod parser;
mod process;
pub mod reads;
mod regex;
pub mod signature;
pub mod stack;
mod text;
mod value;

pub use annotation::Annotation;
pub use ast::{Ast, Node, NodeKind, Span};
pub use document::{Charge, Document, DocumentOptions, MemoryBudget, ParseError};
pub use error::{Diagnostic, Error, Result, Severity};
pub use functions::{Category, FunctionInfo, catalog as function_catalog};
pub use host::{Callable, HostCall, HostFunction};
pub use json::{
    FromObject, clone_json, deserialize_json, drop_json, format_json, format_json_within,
    parse_json, parse_json_within,
};
pub use offsets::Offsets;

use std::borrow::Cow;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::Value as JsonValue;

use crate::parser::Purpose;
use crate::value::Visits;

/// Parses an expression, failing on the first syntax error.
///
/// Warnings (such as misplaced annotations) are returned in [`Ast::diagnostics`].
pub fn parse(source: &str) -> Result<Ast> {
    let visits = &mut Visits::unwatched();
    let parsed = parser::parse(source, Purpose::Compile, visits);
    debug_assert!(parsed.errors.is_empty());
    let mut processor = process::Processor::new(source, Purpose::Compile, visits);
    let root = processor.process_root(parsed.raw?)?;
    Ok(Ast {
        root,
        slots: processor.slots,
        diagnostics: parsed.warnings,
        source: source.to_owned(),
        marks: parsed.marks,
    })
}

/// Parses the text an evaluation evaluates, `$eval`'s, counting in `visits` what it reads and
/// makes, so that the evaluation's limits stop it as it goes. Gives the root of its tree, of
/// whose nodes a tracer is told nothing.
pub(crate) fn parse_within(source: &str, visits: &mut Visits<'_>) -> Result<Node> {
    let raw = parser::parse(source, Purpose::Eval, visits).raw?;
    process::Processor::new(source, Purpose::Eval, visits).process_root(raw)
}

/// Parses an expression, recovering from syntax errors.
///
/// The returned tree contains [`NodeKind::Error`] nodes where the input could not be parsed,
/// and [`Ast::diagnostics`] lists every error and warning, ordered by position. This is the
/// entry point for editors and language tooling.
///
/// A byte order mark that `source` starts with is warned about (`W0104`), and the tree is that of
/// the text after it, where [`parse`] and an evaluation read it as part of the first name, as
/// jsonata-js does.
pub fn parse_recover(source: &str) -> Ast {
    parse_recover_as_body(source, 0)
}

/// Parses, recovering from syntax errors, an expression that will be evaluated as the body of
/// `steps` nested path steps, as `body` is in `a.b.(body)`.
///
/// A parent operator (`%`) may then refer past the expression to the input of one of those
/// steps, where [`parse_recover`] reports `S0217`: [`ast::Slot::enclosing`] tells which. Tooling
/// that checks such a body uses this, so that its offsets stay those of the text.
///
/// ```
/// let ast = jlens_core::parse_recover_as_body("%.name", 1);
/// assert!(ast.diagnostics.is_empty());
/// assert_eq!(ast.slots[0].enclosing(), 1);
/// assert!(jlens_core::parse_recover_as_body("%.%.name", 1).has_errors());
/// ```
pub fn parse_recover_as_body(source: &str, steps: usize) -> Ast {
    let visits = &mut Visits::unwatched();
    let parsed = parser::parse(source, Purpose::Recover, visits);
    let mut processor = process::Processor::new(source, Purpose::Recover, visits);
    let root = parsed
        .raw
        .and_then(|raw| processor.process_body(raw, steps))
        .unwrap_or_else(|err| {
            let span = err.span().unwrap_or_default();
            processor.errors.push(err.clone());
            Node::new(
                NodeKind::Error {
                    error: Box::new(err),
                },
                span,
                span.end,
            )
        });
    let mut diagnostics: Vec<Diagnostic> = parsed
        .errors
        .iter()
        .chain(&processor.errors)
        .map(Diagnostic::from)
        .collect();
    diagnostics.extend(parsed.warnings);
    Ast {
        root,
        slots: processor.slots,
        diagnostics: sorted(diagnostics, |d| (d.span.start as u64, 0)),
        source: source.to_owned(),
        marks: parsed.marks,
    }
}

/// `items` in the order of their keys, those of the same key as they were. One sort, of the keys,
/// serves every type: the standard one is 5 KB of WebAssembly for each type that it sorts.
pub(crate) fn sorted<T>(items: Vec<T>, key: impl Fn(&T) -> (u64, u64)) -> Vec<T> {
    if items.is_sorted_by_key(&key) {
        return items;
    }
    let keys = items.iter().map(key).enumerate();
    let mut keys: Vec<(u64, u64, usize)> = keys.map(|(at, (a, b))| (a, b, at)).collect();
    keys.sort_unstable();
    let mut items: Vec<Option<T>> = items.into_iter().map(Some).collect();
    let order = keys.into_iter().map(|(_, _, at)| at);
    order.filter_map(|at| items[at].take()).collect()
}

/// Checks a regular expression literal, `/pattern/flags`, as an evaluation compiles it: the same
/// verdict and the same `S0302` error, with the engine's reason, the checks of the flags
/// included.
///
/// An expression whose literal has an invalid pattern still compiles: the error is raised when
/// an evaluation reaches the literal. Tooling that checks an expression before it runs calls
/// this for each [`NodeKind::Regex`] of its tree, as `jlens-schema`'s language service does.
///
/// On WebAssembly, whose stack cannot grow, `D1011` tells that too little of it is left to compile a
/// pattern nested so deep, and nothing of the pattern.
///
/// ```
/// assert!(jlens_core::check_regex("a{1,2}", "i").is_ok());
/// let err = jlens_core::check_regex("a{2,1}", "").unwrap_err();
/// assert_eq!(err.code(), "S0302");
/// assert!(err.message().starts_with("Invalid regular expression: /a{2,1}/: "));
/// assert_eq!(jlens_core::check_regex("a", "ii").unwrap_err().code(), "S0302");
/// // Only JSONata's flags, `i`, `m`, `u` and `v`, as the lexer takes them.
/// assert_eq!(jlens_core::check_regex("a", "g").unwrap_err().code(), "S0302");
/// ```
pub fn check_regex(pattern: &str, flags: &str) -> Result<()> {
    regex::Pattern::new(pattern, flags, &mut || Ok(())).map(drop)
}

/// A compiled JSONata expression.
///
/// Compile once with [`Expression::compile`] and evaluate many times. A compiled expression is
/// immutable and can be shared between threads.
///
/// Its `Debug` shows its source; that of [`Expression::ast`] shows the tree.
#[derive(Clone)]
pub struct Expression {
    compiled: Arc<Compiled>,
}

impl fmt::Debug for Expression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Expression").field(&self.source()).finish()
    }
}

struct Compiled {
    ast: Ast,
    /// What an evaluation against a [`Document`] needs of the variables of its bindings, analysed
    /// by the first one that has any.
    variables: OnceLock<reads::Variables>,
    /// What an evaluation reads of its input ([`Expression::input_read`]).
    input: reads::InputReads,
    /// Its regex literals, compiled by the first evaluation that meets each.
    patterns: regex::Patterns,
}

impl Expression {
    /// Parses and compiles a JSONata expression.
    pub fn compile(source: &str) -> Result<Self> {
        Ok(Expression {
            compiled: Arc::new(Compiled {
                ast: parse(source)?,
                variables: OnceLock::new(),
                input: reads::InputReads::default(),
                patterns: regex::Patterns::default(),
            }),
        })
    }

    /// Returns the source text this expression was compiled from.
    pub fn source(&self) -> &str {
        &self.compiled.ast.source
    }

    /// The syntax tree of the expression.
    pub fn ast(&self) -> &Ast {
        &self.compiled.ast
    }

    /// What the expression may read of its input and of its bindings, found without
    /// evaluating it ([ADR 0016]). Evaluated on its input and bindings cut by the result
    /// ([`reads::Read::cut`]), the expression gives the same result or error code. See the
    /// [`reads`] module.
    ///
    /// It holds for any bindings that hide no built-in, so any variable of the application's may be
    /// a host function, which reads the context of its call:
    /// [`reads_with`](Expression::reads_with), which knows those there are, may tell of fewer
    /// fields.
    ///
    /// The analysis runs on each call, in time linear in the size of the expression. On
    /// WebAssembly, whose stack cannot grow, one that runs short of it gives up: everything is
    /// read (`stack::Entry::ran_short` tells it).
    ///
    /// [ADR 0016]: https://github.com/thkprado/jlens/blob/main/docs/src/adr/0016-fields-read.md
    pub fn reads(&self) -> reads::Reads {
        reads::analyse(&self.compiled.ast, &Bindings::new(), false)
    }

    /// What the expression may read of its input and of each binding, evaluated with
    /// `bindings`: as [`reads`](Expression::reads), except that:
    ///
    /// - a call to a host function marked [`without_input`](HostFunction::without_input) reads
    ///   only its arguments, and the context its signature may take;
    /// - a variable that is not one of their functions is a value, wherever it goes: put in an
    ///   object, passed to a function or returned by one.
    ///
    /// Only the functions of `bindings` matter, so they must have all those that the evaluation will
    /// have. A call of a name that is not among them, and that the expression does not bind, still
    /// reads its context whole.
    ///
    /// ```
    /// use jlens_core::{Bindings, Expression};
    /// use serde_json::json;
    ///
    /// let source = "($by := {'net': function($p) { $p * 0.8 }, 'in': $currency}; ($by.net)(price))";
    /// let expr = Expression::compile(source).unwrap();
    /// // `$by.net` may be any function that was put in an object, and `$currency` one of them.
    /// assert!(expr.reads().input().unwrap().is_whole());
    /// let reads = expr.reads_with(&Bindings::new().var("currency", "BRL"));
    /// assert_eq!(serde_json::to_value(reads.input()).unwrap(), json!({"price": true}));
    /// ```
    pub fn reads_with(&self, bindings: &Bindings) -> reads::Reads {
        reads::analyse(&self.compiled.ast, bindings, true)
    }

    /// As [`reads`](Expression::reads), for any bindings that have the functions of `bindings`: a
    /// call to one of them reads what [`reads_with`](Expression::reads_with) says, and another name
    /// may still be a function. It serves an application that gives some functions to every
    /// evaluation, and others to some.
    pub fn reads_knowing(&self, bindings: &Bindings) -> reads::Reads {
        reads::analyse(&self.compiled.ast, bindings, false)
    }

    /// What an evaluation with `bindings` may read of its input, to cut the input by
    /// ([`Document::parse_cut`], [`reads::Read::cut`]): what [`reads_with`](Expression::reads_with)
    /// says of it, none of its fields for an expression that does not read it, and all of it where a
    /// binding [hides a built-in](Expression::hides_builtin) that the expression names.
    ///
    /// The analysis depends on the bindings by the names and the signatures of their functions, and
    /// by which are marked: the expression keeps its answer for the first few sets of functions
    /// that it is given, so that an application can ask at each evaluation.
    ///
    /// ```
    /// use jlens_core::{Bindings, Document, Expression, HostFunction, Options};
    /// use serde_json::json;
    ///
    /// let rate = HostFunction::new(1, |_, _| Ok(Some(json!(0.2)))).without_input();
    /// let bindings = Bindings::new().function("rate", rate);
    /// let expr = Expression::compile("$sum(items.price) * $rate(country)").unwrap();
    ///
    /// let text = r#"{"items": [{"price": 10, "notes": "..."}], "country": "BR", "log": []}"#;
    /// // Without "notes" and "log".
    /// let order = Document::parse_cut(text, &expr.input_read(&bindings)).unwrap();
    /// let tax = expr.evaluate_document(&order, &bindings, &Options::default()).unwrap();
    /// assert_eq!(tax, Some(json!(2)));
    /// ```
    pub fn input_read(&self, bindings: &Bindings) -> Cow<'_, reads::Read> {
        match self.hides_builtin(bindings) {
            true => Cow::Owned(reads::Read::Whole),
            false => self.compiled.input.get(&self.compiled.ast, bindings),
        }
    }

    /// Whether `bindings` hold a variable or a host function named after a built-in function
    /// the expression names. Such a binding shadows the built-in during the evaluation, but
    /// [`reads`](Expression::reads) and [`reads_with`](Expression::reads_with) take the name as
    /// the built-in's: the input of that evaluation must not be cut by them.
    ///
    /// The built-ins the expression names are found by the first call with bindings, and kept.
    pub fn hides_builtin(&self, bindings: &Bindings) -> bool {
        if bindings.vars.is_empty() && bindings.functions.is_none() {
            return false;
        }
        self.compiled
            .variables
            .get_or_init(|| reads::variables(&self.compiled.ast))
            .hides(bindings, &[])
    }

    /// The built-in functions the expression names, without the `$`, sorted and each once: an
    /// application that allows only some functions refuses the expressions that name others.
    ///
    /// A name counts wherever it is a variable, called or not: `$map(xs, $string)` names
    /// `string`, and `($f := $max; $f(a))` names `max`. It counts also where a variable of the
    /// expression's, or a binding, of the same name takes the built-in's place
    /// (`($sum := function($x) { $x }; $sum(1))` names `sum`). A step's name never calls a
    /// built-in (`sum(a)` fails with `T1005`), and the copy a transform makes is not named.
    ///
    /// What a string given to `$eval` names is known only when it is evaluated: an expression
    /// that names `eval` may call any built-in ([`reads::Reads::every_binding`] is then set
    /// too), and only a binding that takes a built-in's place refuses it there.
    ///
    /// The list is found on each call, in time linear in the size of the expression.
    ///
    /// ```
    /// use jlens_core::Expression;
    ///
    /// let expr = Expression::compile("($f := $max; $map(items, $string) ~> $f())").unwrap();
    /// assert_eq!(expr.builtins(), ["map", "max", "string"]);
    /// ```
    pub fn builtins(&self) -> Vec<&'static str> {
        reads::builtins(&self.compiled.ast)
    }

    /// Where in its source the expression reads each field and uses a value whole, by the
    /// analysis of [`reads_with`](Expression::reads_with) with `bindings`, which have all the
    /// functions of the evaluations: what rewriting the names of renamed fields takes
    /// ([`reads::Sites`]).
    ///
    /// ```
    /// use jlens_core::{Bindings, Expression};
    ///
    /// let expr = Expression::compile("($c := customer; $c.`first name` & ' ' & name)").unwrap();
    /// let sites = expr.sites_with(&Bindings::new());
    /// let fields: Vec<_> = sites
    ///     .fields
    ///     .iter()
    ///     .map(|site| (&expr.source()[site.span.start..site.span.end], site.reads[0].fields.join(".")))
    ///     .collect();
    /// assert_eq!(
    ///     fields,
    ///     [
    ///         ("customer", "customer".to_owned()),
    ///         ("`first name`", "customer.first name".to_owned()),
    ///         ("name", "name".to_owned()),
    ///     ]
    /// );
    /// assert!(sites.complete);
    /// ```
    pub fn sites_with(&self, bindings: &Bindings) -> reads::Sites {
        reads::sites(&self.compiled.ast, bindings)
    }

    /// Evaluates the expression against `input` with default [`Options`].
    ///
    /// `None` as input means *undefined* (no input document). A result of `Ok(None)` means
    /// the expression evaluated to *undefined*.
    pub fn evaluate(
        &self,
        input: Option<&JsonValue>,
        bindings: &Bindings,
    ) -> Result<Option<JsonValue>> {
        self.evaluate_with(input, bindings, &Options::default())
    }

    /// Evaluates the expression with explicit [`Options`] (limits and guardrails).
    pub fn evaluate_with(
        &self,
        input: Option<&JsonValue>,
        bindings: &Bindings,
        options: &Options,
    ) -> Result<Option<JsonValue>> {
        let shared = value::Shared::new();
        eval::evaluate(
            &self.compiled.ast,
            Some(&self.compiled.patterns),
            input.map_or(value::Value::Undefined, |json| {
                value::Value::lazy(json, &shared)
            }),
            bindings
                .iter()
                .map(|(name, json)| (name, value::Value::lazy(json, &shared))),
            bindings,
            limits(options),
            None,
            None,
            to_json,
        )
    }

    /// Evaluates the expression against an input read from a [`Source`](input::Source), one
    /// level at a time, as the evaluation reaches it. Use it for an input that is not a
    /// `serde_json::Value`, without converting it first.
    ///
    /// `input` writes the input document as the only value of its level, or nothing for
    /// *undefined*. A level that the source fails to read stops the evaluation with `U1004`.
    pub fn evaluate_source<'a>(
        &self,
        input: &dyn input::Source<'a>,
        bindings: &'a Bindings,
        options: &Options,
    ) -> Result<Option<JsonValue>> {
        self.evaluate_source_to(input, bindings, options, to_json)
    }

    /// Evaluates the expression like [`evaluate_source`](Expression::evaluate_source), and
    /// gives its result to `write`, which writes it in another representation with an
    /// [`output::Builder`] (ADR 0017). `write` is called only when the evaluation succeeds,
    /// and what it returns is returned. See the [`output`] module.
    pub fn evaluate_source_to<'a, R>(
        &self,
        input: &dyn input::Source<'a>,
        bindings: &'a Bindings,
        options: &Options,
        write: impl FnOnce(output::Output<'_, '_>) -> Result<R>,
    ) -> Result<R> {
        let shared = value::Shared::new();
        eval::evaluate(
            &self.compiled.ast,
            Some(&self.compiled.patterns),
            value::Value::from_source(input, &shared)?,
            bindings
                .iter()
                .map(|(name, json)| (name, value::Value::lazy(json, &shared))),
            bindings,
            limits(options),
            None,
            Some(shared.clone()),
            write,
        )
    }

    /// Evaluates the expression against a [`Document`] converted beforehand. Use it to
    /// evaluate several expressions, or the same one several times, against one large document
    /// without converting it each time.
    pub fn evaluate_document(
        &self,
        document: &Document,
        bindings: &Bindings,
        options: &Options,
    ) -> Result<Option<JsonValue>> {
        self.evaluate_document_to(document, bindings, options, to_json)
    }

    /// Evaluates the expression like [`evaluate_document`](Expression::evaluate_document), and
    /// gives its result to `write`, as [`evaluate_source_to`](Expression::evaluate_source_to)
    /// does.
    pub fn evaluate_document_to<R>(
        &self,
        document: &Document,
        bindings: &Bindings,
        options: &Options,
        write: impl FnOnce(output::Output<'_, '_>) -> Result<R>,
    ) -> Result<R> {
        self.evaluate_document_with_to(document, &[], bindings, options, write)
    }

    /// Evaluates the expression against a [`Document`], as
    /// [`evaluate_document`](Expression::evaluate_document) does, with `variables` bound to
    /// documents as well: each name (without the leading `$`) to its document, which is not
    /// converted. Of the variables of `bindings`, each evaluation converts what the expression
    /// reads ([`reads`](Expression::reads), analysed once for each expression), and all of them
    /// whole when a binding hides a built-in the expression names; a value already in a
    /// `Document`, or a part of one ([`Document::pointer`]), binds for nothing. The `value` of a
    /// `T0411`, the context a built-in could not take, shows of a variable converted only what
    /// was converted. A name of
    /// `variables` takes the place of a variable or a host function of the same name in
    /// `bindings`, and a later pair the place of an earlier one. With [`Document::undefined`] as
    /// `document`, the expression runs on its variables alone.
    ///
    /// The evaluation does not modify the documents, as it does not modify its input.
    ///
    /// ```
    /// use jlens_core::{Bindings, Document, Expression, Options};
    ///
    /// let doc = Document::parse(r#"{"items": [{"price": 2}, {"price": 30}]}"#).unwrap();
    /// let expr = Expression::compile("$self.price > $sum(items.price) / 2").unwrap();
    /// let options = Options::default();
    /// for (i, expected) in [false, true].into_iter().enumerate() {
    ///     let item = doc.pointer(&format!("/items/{i}")).unwrap();
    ///     let result =
    ///         expr.evaluate_document_with(&doc, &[("self", &item)], &Bindings::new(), &options);
    ///     assert_eq!(result.unwrap(), Some(serde_json::json!(expected)));
    /// }
    /// ```
    pub fn evaluate_document_with(
        &self,
        document: &Document,
        variables: &[(&str, &Document)],
        bindings: &Bindings,
        options: &Options,
    ) -> Result<Option<JsonValue>> {
        self.evaluate_document_with_to(document, variables, bindings, options, to_json)
    }

    /// Evaluates the expression like
    /// [`evaluate_document_with`](Expression::evaluate_document_with), and gives its result to
    /// `write`, as [`evaluate_source_to`](Expression::evaluate_source_to) does.
    pub fn evaluate_document_with_to<R>(
        &self,
        document: &Document,
        variables: &[(&str, &Document)],
        bindings: &Bindings,
        options: &Options,
        write: impl FnOnce(output::Output<'_, '_>) -> Result<R>,
    ) -> Result<R> {
        let ast = &self.compiled.ast;
        let input = document.value().clone();
        let documents = variables
            .iter()
            .map(|&(name, document)| (name, document.value().clone()));
        // With nothing to convert, no analysis, and no key table.
        if bindings.vars.is_empty() {
            let limits = limits(options);
            let patterns = Some(&self.compiled.patterns);
            return eval::evaluate(
                ast, patterns, input, documents, bindings, limits, None, None, write,
            );
        }
        let reads = self
            .compiled
            .variables
            .get_or_init(|| reads::variables(ast));
        let mut cut = reads
            .reads(bindings, variables)
            .map(|reads| (reads, value::Keys::default()));
        eval::evaluate(
            ast,
            Some(&self.compiled.patterns),
            input,
            bindings
                .iter()
                .filter_map(move |(name, json)| match &mut cut {
                    None => Some((name, value::Value::from_json(json))),
                    Some((reads, keys)) => {
                        let read = reads.get(name)?;
                        Some((name, value::Value::from_json_read(json, read, keys)))
                    }
                })
                .chain(documents),
            bindings,
            limits(options),
            None,
            None,
            write,
        )
    }

    /// Evaluates the expression, reporting every evaluation event to `tracer`.
    ///
    /// See the [`audit`] module for the events and the tracers jlens provides.
    pub fn evaluate_traced(
        &self,
        input: Option<&JsonValue>,
        bindings: &Bindings,
        options: &Options,
        tracer: &mut dyn audit::Tracer,
    ) -> Result<Option<JsonValue>> {
        let shared = value::Shared::new();
        eval::evaluate(
            &self.compiled.ast,
            Some(&self.compiled.patterns),
            input.map_or(value::Value::Undefined, |json| {
                value::Value::lazy(json, &shared)
            }),
            bindings
                .iter()
                .map(|(name, json)| (name, value::Value::lazy(json, &shared))),
            bindings,
            limits(options),
            Some(tracer),
            None,
            to_json,
        )
    }

    /// Evaluates the expression and records an [`audit::AuditTree`] of how the result was
    /// reached. The audit is returned even when the evaluation fails.
    ///
    /// ```
    /// use jlens_core::{Bindings, Expression, Options};
    /// use jlens_core::audit::{AuditOptions, OutcomeKind};
    ///
    /// let expr = Expression::compile("$x > 10").unwrap();
    /// let bindings = Bindings::new().var("x", 3);
    /// let (result, audit) =
    ///     expr.evaluate_audited(None, &bindings, &Options::default(), &AuditOptions::decisions());
    /// assert_eq!(result.unwrap(), Some(serde_json::json!(false)));
    /// let root = audit.root.unwrap();
    /// assert_eq!(root.outcome, OutcomeKind::False);
    /// assert_eq!(root.operands, Some([Some(3.into()), Some(10.into())]));
    /// ```
    pub fn evaluate_audited(
        &self,
        input: Option<&JsonValue>,
        bindings: &Bindings,
        options: &Options,
        audit: &audit::AuditOptions,
    ) -> (Result<Option<JsonValue>>, audit::AuditTree) {
        let mut collector = audit::AuditCollector::new(*audit, input);
        let result = self.evaluate_traced(input, bindings, options, &mut collector);
        (result, collector.finish())
    }
}

/// Writes a result as a `serde_json::Value`.
fn to_json(output: output::Output<'_, '_>) -> Result<Option<JsonValue>> {
    output.write(&mut value::JsonBuilder)
}

fn limits(options: &Options) -> eval::Limits {
    eval::Limits {
        max_depth: options.max_depth.unwrap_or(eval::DEFAULT_MAX_DEPTH),
        timeout: options.timeout,
        max_steps: options.max_steps,
        // No string is longer than `isize::MAX` bytes: a larger limit let `&` build a joined
        // string whose text cannot be made (0.39 #15).
        max_string_length: options
            .max_string_length
            .unwrap_or(eval::DEFAULT_MAX_STRING_LENGTH)
            .min(isize::MAX as usize),
        max_array_length: options
            .max_array_length
            .unwrap_or(eval::DEFAULT_MAX_ARRAY_LENGTH),
        max_result_size: options
            .max_result_size
            .unwrap_or(eval::DEFAULT_MAX_RESULT_SIZE),
        max_backtrack_stack: options
            .max_backtrack_stack
            .unwrap_or(regress::MAX_BACKTRACK_STACK),
        cancel_token: options.cancel_token.clone(),
        now: options.now,
        seed: options.seed,
    }
}

/// Variables and host functions made available to an expression as `$name`.
///
/// A name holds either a value or a [`HostFunction`]: binding one replaces the other. Bindings
/// take precedence over the built-in functions of the same name, as in jsonata-js.
#[derive(Default)]
pub struct Bindings {
    vars: IndexMap<String, JsonValue>,
    /// Shared with the root frame of each evaluation, which looks them up on a miss. `None`
    /// until the first function, so that empty bindings allocate nothing.
    functions: Option<Arc<IndexMap<String, HostFunction>>>,
}

// A variable nests up to 1,000 levels, which `serde_json`'s recursive `Debug`, clone and drop
// overflow a small stack with (0.39 #40).
impl fmt::Debug for Bindings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Bindings { vars, functions } = self;
        f.debug_struct("Bindings")
            .field("vars", &json::ShownFields(vars))
            .field("functions", functions)
            .finish()
    }
}

impl Clone for Bindings {
    fn clone(&self) -> Self {
        Bindings {
            vars: (self.vars.iter())
                .map(|(name, value)| (name.clone(), json::clone_json(value)))
                .collect(),
            functions: self.functions.clone(),
        }
    }
}

impl Drop for Bindings {
    fn drop(&mut self) {
        self.vars.drain(..).for_each(|(_, value)| drop_json(value));
    }
}

impl Bindings {
    /// Creates an empty set of bindings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) a variable binding. The name is given without the leading `$`.
    pub fn var(mut self, name: impl Into<String>, value: impl Into<JsonValue>) -> Self {
        let name = name.into();
        if let Some(functions) = &mut self.functions
            && functions.contains_key(&name)
        {
            Arc::make_mut(functions).shift_remove(&name);
        }
        if let Some(replaced) = self.vars.insert(name, value.into()) {
            drop_json(replaced);
        }
        self
    }

    /// Adds (or replaces) a host function, called as `$name(...)`. The name is given without
    /// the leading `$`.
    pub fn function(mut self, name: impl Into<String>, function: HostFunction) -> Self {
        let name = name.into();
        if let Some(replaced) = self.vars.shift_remove(&name) {
            drop_json(replaced);
        }
        Arc::make_mut(self.functions.get_or_insert_default()).insert(name, function);
        self
    }

    /// Looks up a variable binding by name (without the leading `$`).
    pub fn get(&self, name: &str) -> Option<&JsonValue> {
        self.vars.get(name)
    }

    /// Looks up a host function by name (without the leading `$`).
    pub fn get_function(&self, name: &str) -> Option<&HostFunction> {
        self.functions.as_ref()?.get(name)
    }

    /// Iterates over the variable bindings in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &JsonValue)> {
        self.vars.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// The host functions, for the root frame of an evaluation; `None` when there are none.
    pub(crate) fn shared_functions(&self) -> Option<Arc<IndexMap<String, HostFunction>>> {
        self.functions.as_ref().filter(|f| !f.is_empty()).cloned()
    }

    /// Iterates over the host functions in insertion order.
    pub fn functions(&self) -> impl Iterator<Item = (&str, &HostFunction)> {
        self.functions
            .iter()
            .flat_map(|f| f.iter())
            .map(|(k, f)| (k.as_str(), f))
    }
}

impl FromIterator<(String, JsonValue)> for Bindings {
    fn from_iter<T: IntoIterator<Item = (String, JsonValue)>>(iter: T) -> Self {
        let mut bindings = Bindings::new();
        for (name, value) in iter {
            // Of two of the same name, the last counts.
            if let Some(replaced) = bindings.vars.insert(name, value) {
                drop_json(replaced);
            }
        }
        bindings
    }
}

/// Evaluation guardrails, and the clock and seed that make an evaluation reproducible.
///
/// The struct is `#[non_exhaustive]`, so new options can be added without breaking callers:
/// start from [`Options::new`] (or `Options::default()`) and chain the builder methods.
///
/// ```
/// use jlens_core::Options;
/// use std::time::Duration;
///
/// let options = Options::new()
///     .timeout(Duration::from_millis(100))
///     .max_depth(500);
/// assert_eq!(options.max_depth, Some(500));
/// ```
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct Options {
    /// Maximum wall-clock time for one evaluation. Exceeding it raises `D1012`.
    pub timeout: Option<Duration>,
    /// Maximum evaluation depth (default 50,000; 500 on WebAssembly). Exceeding it raises
    /// `D1011`.
    pub max_depth: Option<usize>,
    /// Maximum number of steps of one evaluation: each node evaluated, each function called
    /// back, one per 1,024 steps of compiling or matching a regular expression and one per 1,024
    /// values a walk over arrays and objects visits, such as `=` or `$string` (ADR 0018). The same
    /// expression, input and options take the same steps on every machine, with or without a
    /// tracer. Exceeding it raises `U1006`. Default: no limit.
    pub max_steps: Option<u64>,
    /// The evaluation's timestamp, in milliseconds since the epoch, for `$now()` and
    /// `$millis()`. Default: the system clock, read once, the first time the evaluation needs
    /// it.
    pub now: Option<i64>,
    /// Seed for `$random()` and `$shuffle()`. Default: one taken from the system clock.
    pub seed: Option<u64>,
    /// Stops the evaluation with `U1003` once the token is cancelled, from any thread.
    pub cancel_token: Option<CancelToken>,
    /// Maximum length, in bytes of UTF-8, of a string that the evaluation builds (default
    /// 268,435,456: 256 MiB), at most `isize::MAX`, the longest string Rust allocates.
    /// Exceeding it raises `U1001`.
    pub max_string_length: Option<usize>,
    /// Maximum number of items in an array or sequence that the evaluation builds (default
    /// 16,777,216). Exceeding it raises `U1001`.
    pub max_array_length: Option<usize>,
    /// Maximum size of the result as compact JSON text, in bytes (default 268,435,456:
    /// 256 MiB), which also limits the arguments of a host function. A value that appears
    /// several times counts each time, as it does in the text. Exceeding it raises `U1001`.
    pub max_result_size: Option<usize>,
    /// Maximum number of entries in the backtrack stack of a regular expression's match
    /// (default 7,864,320). The stack grows as a loop of the pattern iterates, by a few entries
    /// each time: `^(a|b)*$` takes about five for each character it matches, so the default
    /// lets it match about 1.5 million. An entry takes 24 bytes, and the stack's memory doubles
    /// as it grows: the default holds it to about 192 MiB. Exceeding it raises `U1001`.
    pub max_backtrack_stack: Option<usize>,
}

impl Options {
    /// Creates options with no timeout, the default depth and size limits, the system clock
    /// and an unseeded generator.
    pub fn new() -> Self {
        Self::default()
    }

    /// Fixes the evaluation's timestamp (`$now()`, `$millis()`), in milliseconds since the
    /// epoch.
    pub fn now(mut self, millis: i64) -> Self {
        self.now = Some(millis);
        self
    }

    /// Seeds `$random()` and `$shuffle()`: the same seed gives the same sequence.
    pub fn seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    /// Sets the maximum wall-clock time for one evaluation (`D1012` when exceeded).
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Sets the maximum evaluation depth (`D1011` when exceeded).
    pub fn max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = Some(max_depth);
        self
    }

    /// Sets the maximum number of steps of one evaluation (`U1006` when exceeded): the
    /// evaluation that takes `steps` steps succeeds, one that takes more fails.
    pub fn max_steps(mut self, steps: u64) -> Self {
        self.max_steps = Some(steps);
        self
    }

    /// Sets the maximum length, in bytes, of a string the evaluation builds (`U1001` when
    /// exceeded).
    pub fn max_string_length(mut self, bytes: usize) -> Self {
        self.max_string_length = Some(bytes);
        self
    }

    /// Sets the maximum number of items of an array the evaluation builds (`U1001` when
    /// exceeded).
    pub fn max_array_length(mut self, items: usize) -> Self {
        self.max_array_length = Some(items);
        self
    }

    /// Sets the maximum size, in bytes of compact JSON text, of the result and of the
    /// arguments of a host function (`U1001` when exceeded).
    pub fn max_result_size(mut self, bytes: usize) -> Self {
        self.max_result_size = Some(bytes);
        self
    }

    /// Sets the maximum number of entries in the backtrack stack of a regular expression's match
    /// (`U1001` when exceeded).
    pub fn max_backtrack_stack(mut self, entries: usize) -> Self {
        self.max_backtrack_stack = Some(entries);
        self
    }

    /// Lets `token` stop the evaluation (`U1003` once it is cancelled).
    pub fn cancel_token(mut self, token: CancelToken) -> Self {
        self.cancel_token = Some(token);
        self
    }
}

/// A handle that stops evaluations from another thread.
///
/// Clones share one flag: pass a clone in [`Options::cancel_token`], keep another, and call
/// [`CancelToken::cancel`] to stop every evaluation that uses it. The evaluation checks the
/// flag between steps, as it checks the timeout, and fails with `U1003`; a host function
/// runs to completion first. Cancelling cannot be undone: an evaluation started with a
/// cancelled token fails at once, so use a new token for each job.
///
/// ```
/// use jlens_core::{Bindings, CancelToken, Expression, Options};
///
/// let token = CancelToken::new();
/// let options = Options::new().cancel_token(token.clone());
/// token.cancel();
/// let err = Expression::compile("1 + 1")
///     .unwrap()
///     .evaluate_with(None, &Bindings::new(), &options)
///     .unwrap_err();
/// assert_eq!(err.code(), "U1003");
/// ```
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// Creates a token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels the token: evaluations that use it stop with `U1003`.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Returns whether [`CancelToken::cancel`] has been called on this token or a clone.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}
