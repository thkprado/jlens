//! WebAssembly bindings for jlens: an ES module for the browser.
//!
//! Build the package with `cargo xtask wasm`, which also has the generated module refuse a value
//! that is no string for a parameter that is one (`&str` or `String`, 0.40 #53). The JavaScript
//! API mirrors the Rust crates:
//!
//! * [`Expression`] compiles an expression once; `evaluate`, `evaluateJson` and
//!   `evaluateWithAudit` run it against any number of documents. JavaScript functions in the
//!   bindings, or registered with `registerFunction`, are called as host functions.
//! * `Expression.reads` tells which fields of the input and the bindings an expression reads,
//!   and [`union_reads`] unites what several expressions read (ADR 0016).
//! * [`parse_recover`] parses with error recovery, for tooling.
//! * [`LanguageService`] offers completion, diagnostics, hover and signature help over a
//!   JSON Schema, and [`infer_schema`] infers one from sample documents. Its `uses` tells what
//!   an expression uses of the schema, and `usesChanges` what changed between two such answers.
//! * [`functions`] lists the built-in functions.
//!
//! Every offset that crosses the boundary (error positions, spans, completion ranges, cursor
//! offsets) is in UTF-16 code units, the unit of JavaScript strings. Errors are thrown as
//! `Error` objects named `JlensError` that carry the JSONata error `code`.
//!
//! The TypeScript declarations of the values exchanged are in `src/types.d.ts`.

mod convert;
mod engine;
mod host;
mod output;
mod service;
mod source;

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

pub use service::{LanguageService, functions, infer_schema};

use jlens_core::audit::{self, AuditLevel, AuditOptions, CaptureLimits};
use jlens_core::memory::let_go;
use jlens_core::reads::Read;
use jlens_core::{Bindings, Error, Offsets, Options};
use serde::Deserialize;
use serde_json::Value;
use wasm_bindgen::prelude::*;

use convert::{
    LEVELS, Owned, Registered, convert_audit_spans, convert_spans, error_fields, from_js_within,
    js_error, ser_to_js, set_error_value, to_js, type_error, written_to_js,
};
use engine::Entry;
use host::Scope;
use output::{JsBuilder, NoInput};

#[wasm_bindgen(typescript_custom_section)]
const TYPES: &str = include_str!("types.d.ts");

/// The jlens version.
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// A compiled JSONata expression.
///
/// Compile once, then evaluate against any number of documents. Call `free()` when the
/// expression is no longer needed: the garbage collector frees it late, by `FinalizationRegistry`,
/// and never while a function registered on it refers to it.
#[wasm_bindgen(skip_typescript)]
pub struct Expression {
    inner: jlens_core::Expression,
    offsets: Rc<Offsets>,
    /// The functions of `registerFunction`, replaced whole when one is registered: an evaluation
    /// keeps those it started with, and a function may register another during it.
    registered: RefCell<Rc<Vec<Registered>>>,
    /// See [`Expression::input_plan`].
    input_plans: RefCell<Vec<KeptPlan>>,
}

/// What `inner` keeps that an [`Expression`] reads of its input, by its address, and the plan made of
/// it: `None` for the whole.
struct KeptPlan {
    read: *const Read,
    plan: Option<Rc<source::Plan>>,
}

impl Drop for Expression {
    fn drop(&mut self) {
        // By its source, as measured: 0.4 KB for a field, 3 for a rule of 125 bytes and 83 for one of
        // 4,147.
        let_go(|| 600 + 20 * self.inner.source().len());
    }
}

#[wasm_bindgen]
impl Expression {
    /// Compiles a JSONata expression. Throws a `JlensError` on syntax errors.
    #[wasm_bindgen(constructor, skip_typescript)]
    pub fn new(source: &str) -> Result<Expression, JsValue> {
        convert::install_hooks();
        let offsets = Offsets::new(source);
        let inner = jlens_core::Expression::compile(source).map_err(|e| js_error(&e, &offsets))?;
        Ok(Expression {
            inner,
            offsets: Rc::new(offsets),
            registered: RefCell::default(),
            input_plans: RefCell::default(),
        })
    }

    /// Makes `implementation` available to the expression as `$name`, in every evaluation. With
    /// a `signature` (such as `<n-n?:n>`), arguments are checked before each call, as for
    /// built-in functions. Throws a `JlensError` when the signature is invalid, and a `TypeError`
    /// when `implementation` is not a function. The expression keeps the function until it is freed.
    #[wasm_bindgen(js_name = registerFunction, skip_typescript)]
    pub fn register_function(
        &self,
        name: &str,
        implementation: js_sys::Function,
        signature: Option<JsValue>,
    ) -> Result<(), JsValue> {
        let signature = convert::optional_text(signature.as_ref(), "signature")?;
        if !implementation.is_function() {
            return Err(type_error("implementation must be a function"));
        }
        if let Some(signature) = &signature {
            jlens_core::signature::Signature::parse(signature)
                .map_err(|e| js_error(&e, &Offsets::new(signature)))?;
        }
        let name = name.strip_prefix('$').unwrap_or(name).to_owned();
        // Copied when an evaluation holds the list; no JavaScript runs while it is borrowed.
        let mut registered = self.registered.borrow_mut();
        let registered = Rc::make_mut(&mut registered);
        registered.retain(|r| r.name != name);
        registered.push(Registered {
            name,
            function: implementation,
            signature,
        });
        Ok(())
    }

    /// The source text of the expression.
    #[wasm_bindgen(getter, skip_typescript)]
    pub fn source(&self) -> String {
        self.inner.source().to_owned()
    }

    /// Evaluates the expression against `input`, a JSON-compatible value (`undefined` means no
    /// input document). `bindings` provides variables and functions: `{limit: 10}` defines
    /// `$limit`, and `{rate: (region) => ...}` defines `$rate(region)`.
    /// Returns `undefined` when the result is undefined; throws a `JlensError` when the
    /// evaluation fails.
    ///
    /// The input is read during the evaluation, one level at a time, as the expression reaches
    /// it (ADR 0010).
    #[wasm_bindgen(skip_typescript)]
    pub fn evaluate(
        &self,
        input: Option<JsValue>,
        bindings: Option<JsValue>,
        options: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        let scope = Scope::enter(&self.offsets)?;
        let bindings = self.bindings(&scope, bindings)?;
        let options = convert::options(options.as_ref())?;
        let mut builder = JsBuilder::default();
        let write = |out: jlens_core::output::Output<'_, '_>| out.write(&mut builder);
        let written = match input.filter(|input| !input.is_undefined()) {
            Some(input) => {
                let plan = self.input_plan(&bindings);
                let source = source::JsSource::input(input, plan, &scope, &options);
                self.inner
                    .evaluate_source_to(&source, &bindings, &options, write)
                    // A host function's own exception first: it may have the code of a level
                    // that could not be read, after one that the evaluation went past.
                    .map_err(|e| {
                        scope
                            .exception(&e)
                            .or_else(|| scope.input_exception(&e))
                            .unwrap_or_else(|| js_error(&e, &self.offsets))
                    })?
            }
            None => self
                .inner
                .evaluate_source_to(&NoInput, &bindings, &options, write)
                .map_err(|e| self.error(&scope, &e))?,
        };
        builder.finish(written)
    }

    /// Like `evaluate`, with the input document and the result as JSON text. This avoids
    /// converting large documents to and from JavaScript objects. The fields of the input that
    /// the expression does not read with these bindings (`reads(bindings)`) are skipped while
    /// parsing, unless one hides a built-in function the expression names, which the analysis
    /// takes for the built-in.
    #[wasm_bindgen(js_name = evaluateJson, skip_typescript)]
    pub fn evaluate_json(
        &self,
        input: Option<String>,
        bindings: Option<JsValue>,
        options: Option<JsValue>,
    ) -> Result<Option<String>, JsValue> {
        let scope = Scope::enter(&self.offsets)?;
        let bindings = self.bindings(&scope, bindings)?;
        let options = convert::options(options.as_ref())?;
        let document = match &input {
            Some(text) => {
                let read = self.inner.input_read(&bindings);
                let parse = || jlens_core::Document::parse_cut(text, &read);
                Some(convert::reading("input", parse)?)
            }
            None => None,
        };
        let result = self.run(&scope, document.as_ref(), &bindings, &options)?;
        let text = result.map(convert::json_text);
        text.transpose()
    }

    /// Evaluates the expression against a `Document` converted beforehand, which avoids
    /// converting the input on every call.
    #[wasm_bindgen(js_name = evaluateDocument, skip_typescript)]
    pub fn evaluate_document(
        &self,
        document: &Document,
        bindings: Option<JsValue>,
        options: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        let scope = Scope::enter(&self.offsets)?;
        let bindings = self.bindings(&scope, bindings)?;
        let options = convert::options(options.as_ref())?;
        let mut builder = JsBuilder::default();
        let written = self
            .inner
            .evaluate_document_to(&document.inner, &bindings, &options, |out| {
                out.write(&mut builder)
            })
            .map_err(|e| self.error(&scope, &e))?;
        builder.finish(written)
    }

    /// Evaluates the expression and records how the result was reached. Never throws for
    /// evaluation errors: they are reported in the returned `error`.
    #[wasm_bindgen(js_name = evaluateWithAudit, skip_typescript)]
    pub fn evaluate_with_audit(
        &self,
        input: Option<JsValue>,
        bindings: Option<JsValue>,
        options: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        // Dropped without recursion on every way out (0.39 #40).
        let input = Owned(match &input {
            Some(input) => from_js_within(input, "input", LEVELS)?,
            None => None,
        });
        let scope = Scope::enter(&self.offsets)?;
        let bindings = self.bindings(&scope, bindings)?;
        let eval_options = convert::options(options.as_ref())?;
        let audit_options = audit_options(options.as_ref())?;
        let (result, mut tree) =
            self.inner
                .evaluate_audited(input.0.as_ref(), &bindings, &eval_options, &audit_options);
        // The audit keeps a result of its own, `None` where the stack was too short to write it.
        let cut = matches!(result, Ok(Some(_))) && tree.header.result.is_none();
        // The explanation and the audit nest as deep as the evaluation did, whose own `D1011` is
        // told in `error`.
        let writing = Entry::aside();
        let explanation = audit::explain(&tree);
        // The result, the input and the values the audit captures nest up to 1,000 levels,
        // which their recursive drops overflow the stack with (0.39 #20).
        drop(input);
        convert_audit_spans(&self.offsets, &mut tree);
        // Each part of the answer by itself, and dropped once it is given: a result of 128 MB that
        // is mostly escapes, there in each, took all the memory a module can have (0.41 #18). The
        // audit holds the result too, so that one it has room for has the room.
        let audit = written_to_js(&tree);
        audit::drop_tree(tree);
        let (result, failed) = match result {
            Ok(value) => (Owned(value), None),
            Err(err) => (Owned(None), Some(err)),
        };
        let audit = audit?;
        if cut || writing.ran_short() {
            return Err(js_error(&Error::new("D1011"), &self.offsets));
        }
        let out = js_sys::Object::new();
        let set = |key: &str, value: &JsValue| {
            js_sys::Reflect::set(&out, &JsValue::from_str(key), value).map(|_| ())
        };
        if let Some(value) = &result.0 {
            set("result", &to_js(value)?)?;
        }
        if let Some(err) = &failed {
            let fields = Value::Object(error_fields(err, &self.offsets));
            let error = to_js(&fields)?;
            set_error_value(&error, err);
            set("error", &error)?;
        }
        set("audit", &audit)?;
        let text = JsValue::from_str(&explanation.to_string());
        set("explanationText", &text)?;
        set("explanation", &written_to_js(&explanation)?)?;
        Ok(out.into())
    }

    /// The fields of the input and of the bindings the expression reads (ADR 0016). The
    /// functions in `bindings`, and those registered on the expression, read only their
    /// arguments, since a JavaScript function cannot read the context of its call; a call to a
    /// function the analysis does not know reads its context whole. Without `bindings` it holds
    /// for any, where another name may be such a function.
    #[wasm_bindgen(skip_typescript)]
    pub fn reads(&self, bindings: Option<JsValue>) -> Result<JsValue, JsValue> {
        let scope = Scope::aside(&self.offsets)?;
        let bindings = bindings.filter(|given| !given.is_null());
        let given = bindings.is_some();
        let bindings = self.bindings(&scope, bindings)?;
        let reads = match given {
            true => self.inner.reads_with(&bindings),
            false => self.inner.reads_knowing(&bindings),
        };
        if scope.ran_short() {
            return Err(js_error(&Error::new("D1011"), &self.offsets));
        }
        ser_to_js(&reads)
    }

    /// The built-in functions the expression names, without the `$`, sorted and each once
    /// (`jlens_core::Expression::builtins`).
    #[wasm_bindgen(skip_typescript)]
    pub fn builtins(&self) -> Vec<String> {
        self.inner
            .builtins()
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// What the expression reads of its input with `bindings`, ready for reading the input of
    /// `evaluate`: `None` for the whole. Kept for what `inner` keeps, a few answers at most.
    fn input_plan(&self, bindings: &Bindings) -> Option<Rc<source::Plan>> {
        let read = self.inner.input_read(bindings);
        let kept = match &read {
            Cow::Borrowed(read) => std::ptr::from_ref(*read),
            Cow::Owned(read) => return source::Plan::new(read),
        };
        if let Some(kept) = (self.input_plans.borrow().iter()).find(|plan| plan.read == kept) {
            return kept.plan.clone();
        }
        let making = Entry::part();
        let plan = source::Plan::new(&read);
        if making.ran_short() {
            return None;
        }
        self.input_plans.borrow_mut().push(KeptPlan {
            read: kept,
            plan: plan.clone(),
        });
        plan
    }

    /// The processed syntax tree, as plain objects (spans in UTF-16 code units).
    #[wasm_bindgen(skip_typescript)]
    pub fn ast(&self) -> Result<JsValue, JsValue> {
        let mut tree = serde_json::to_value(&self.inner.ast().root)
            .map_err(|_| js_error(&Error::new("D1011"), &self.offsets))?;
        convert_spans(&self.offsets, &mut tree);
        let js = to_js(&tree);
        // As deep as the expression, which the parser caps at 1,000 levels.
        jlens_core::drop_json(tree);
        js
    }
}

impl Expression {
    /// Evaluates, throwing a `JlensError`, or the exception a JavaScript function threw.
    fn run(
        &self,
        scope: &Scope,
        document: Option<&jlens_core::Document>,
        bindings: &Bindings,
        options: &Options,
    ) -> Result<Option<Value>, JsValue> {
        match document {
            Some(document) => self.inner.evaluate_document(document, bindings, options),
            None => self.inner.evaluate_with(None, bindings, options),
        }
        .map_err(|e| self.error(scope, &e))
    }

    /// The exception for an evaluation error: a `JlensError`, or the exception a JavaScript
    /// function threw.
    fn error(&self, scope: &Scope, err: &jlens_core::Error) -> JsValue {
        scope
            .exception(err)
            .unwrap_or_else(|| js_error(err, &self.offsets))
    }

    /// Reads the `bindings` argument of the evaluation methods. The functions of the bindings,
    /// and those registered on the expression, belong to `scope`.
    fn bindings(&self, scope: &Scope, bindings: Option<JsValue>) -> Result<Bindings, JsValue> {
        let registered = self.registered.borrow().clone();
        convert::bindings(&bindings.unwrap_or(JsValue::UNDEFINED), scope, &registered)
    }
}

/// A JSON document converted once into jlens's internal representation, for evaluating
/// several expressions (or one several times) against it.
#[wasm_bindgen(skip_typescript)]
pub struct Document {
    inner: jlens_core::Document,
}

impl Drop for Document {
    fn drop(&mut self) {
        let_go(|| {
            // Less than the whole where the engine's stack has no room for all of the walk.
            let _entry = Entry::aside();
            self.inner.memory_size()
        });
    }
}

#[wasm_bindgen]
impl Document {
    /// Converts a JSON-compatible value.
    #[wasm_bindgen(constructor, skip_typescript)]
    pub fn new(input: JsValue) -> Result<Document, JsValue> {
        convert::install_hooks();
        match convert::document(&input, "the document")? {
            Some(inner) => Ok(Document { inner }),
            None => Err(type_error("the document cannot be converted to JSON")),
        }
    }

    /// Parses JSON text. With `read` (the `input` of a `reads()`, or of a `unionReads()`), the
    /// fields it leaves out are skipped: they are checked as JSON syntax only.
    #[wasm_bindgen(js_name = fromJson, skip_typescript)]
    pub fn from_json(text: &str, read: Option<JsValue>) -> Result<Document, JsValue> {
        convert::install_hooks();
        let read = match convert::given(&read.unwrap_or(JsValue::UNDEFINED), "read")? {
            None => None,
            Some(read) => Some(
                jlens_core::deserialize_json::<Read>(read)
                    .map_err(|e| type_error(&format!("invalid read: {e}")))?,
            ),
        };
        let inner = convert::reading("the document", || match &read {
            Some(read) => jlens_core::Document::parse_cut(text, read),
            None => jlens_core::Document::parse(text),
        })?;
        Ok(Document { inner })
    }

    /// The document as a JavaScript value, which `JSON.stringify` calls: a `Document` given
    /// where a value is expected (the input of `evaluate`, a binding) reads as its contents.
    #[wasm_bindgen(js_name = toJSON, skip_typescript)]
    pub fn to_json(&self) -> Result<JsValue, JsValue> {
        convert::aside(|| {
            // Up to 1,000 levels (0.39 #40).
            let json = Owned(Some(self.inner.to_json()));
            to_js(json.0.as_ref().unwrap_or(&Value::Null))
        })
    }

    /// The bytes the document holds in the module's memory, as the core's
    /// `Document::memory_size` counts them.
    #[wasm_bindgen(js_name = memorySize, skip_typescript)]
    pub fn memory_size(&self) -> Result<f64, JsValue> {
        convert::aside(|| Ok(self.inner.memory_size() as f64))
    }
}

/// The module's memory, in bytes: its WebAssembly memory, which holds everything the package
/// allocates and never shrinks, so that its size now is also the most it has held.
#[wasm_bindgen(js_name = nativeMemory, skip_typescript)]
pub fn native_memory() -> JsValue {
    #[cfg(target_arch = "wasm32")]
    let bytes = core::arch::wasm32::memory_size::<0>() as f64 * 65_536.0;
    #[cfg(not(target_arch = "wasm32"))]
    let bytes = 0.0;
    let memory = js_sys::Object::new();
    for key in ["current", "peak"] {
        let _ = js_sys::Reflect::set(&memory, &JsValue::from_str(key), &JsValue::from_f64(bytes));
    }
    memory.into()
}

/// Reads `level` and `limits` from the options of `evaluateWithAudit` (an object, checked by
/// `convert::options`), each through JSON.
fn audit_options(options: Option<&JsValue>) -> Result<AuditOptions, JsValue> {
    let mut out = AuditOptions::default();
    let Some(options) = options else {
        return Ok(out);
    };
    // Read by reference, and dropped without recursion on every way out (0.40 #57).
    let get = |key: &str| -> Result<Owned, JsValue> {
        let value = js_sys::Reflect::get(options, &JsValue::from_str(key))?;
        convert::given(&value, &format!("options.{key}")).map(Owned)
    };
    if let Some(level) = &get("level")?.0 {
        out.level = AuditLevel::deserialize(level)
            .map_err(|_| type_error("options.level must be \"off\", \"decisions\" or \"full\""))?;
    }
    if let Some(limits) = &get("limits")?.0 {
        let Value::Object(given) = limits else {
            return Err(type_error("options.limits must be an object"));
        };
        let mut merged = serde_json::to_value(CaptureLimits::default()).expect("serializable");
        for (key, value) in given {
            let Some(limit) = merged.get_mut(key) else {
                return Err(type_error(&format!("unknown capture limit `{key}`")));
            };
            // Each limit is a number: anything else is refused before it is copied.
            if !value.is_number() {
                return Err(type_error(&format!(
                    "invalid capture limits: `{key}` must be a number"
                )));
            }
            *limit = value.clone();
        }
        out.limits = jlens_core::deserialize_json(merged)
            .map_err(|e| type_error(&format!("invalid capture limits: {e}")))?;
    }
    Ok(out)
}

/// What any of several expressions reads: the union of their `reads()`. Throws a `TypeError`
/// when an item is not in the form `reads()` returns.
#[wasm_bindgen(js_name = unionReads, skip_typescript)]
pub fn union_reads(reads: JsValue) -> Result<JsValue, JsValue> {
    convert::install_hooks();
    // Read by reference and dropped without recursion on every way out (0.40 #32).
    let given = Owned(convert::given(&reads, "reads")?);
    let Some(Value::Array(items)) = &given.0 else {
        return Err(type_error("reads must be an array"));
    };
    let mut union = jlens_core::reads::Reads::default();
    for item in items {
        let item = jlens_core::reads::Reads::deserialize(item)
            .map_err(|e| type_error(&format!("invalid reads: {e}")))?;
        union = union.union(&item);
    }
    ser_to_js(&union)
}

/// What several expressions read of one value: the union of `Read`s, such as one expression's
/// `input` and another's binding; `{}` for none. Throws a `TypeError` when an item is not a
/// `Read`.
#[wasm_bindgen(js_name = unionRead, skip_typescript)]
pub fn union_read(reads: JsValue) -> Result<JsValue, JsValue> {
    convert::install_hooks();
    // Read by reference and dropped without recursion on every way out (0.40 #32).
    let given = Owned(convert::given(&reads, "reads")?);
    let Some(Value::Array(items)) = &given.0 else {
        return Err(type_error("reads must be an array"));
    };
    let mut union = jlens_core::reads::Read::Fields(Default::default());
    for item in items {
        let item = jlens_core::reads::Read::deserialize(item)
            .map_err(|e| type_error(&format!("invalid read: {e}")))?;
        union = union.union(&item);
    }
    ser_to_js(&union)
}

/// Parses an expression, recovering from syntax errors: returns the (partial) syntax tree and
/// every problem found. It throws only a result past the engine's longest string, or a tree the
/// engine's stack has no room to write.
#[wasm_bindgen(js_name = parseRecover, unchecked_return_type = "ParseResult")]
pub fn parse_recover(source: &str) -> Result<JsValue, JsValue> {
    convert::install_hooks();
    let offsets = Offsets::new(source);
    let ast = jlens_core::parse_recover(source);
    // The tree is as deep as the parser lets it be, 1,000 levels of several JSON ones each.
    let mut out = serde_json::Map::new();
    let tree =
        serde_json::to_value(&ast.root).map_err(|_| js_error(&Error::new("D1011"), &offsets))?;
    out.insert("ast".into(), tree);
    let diagnostics = serde_json::to_value(&ast.diagnostics).expect("serializable");
    out.insert("diagnostics".into(), diagnostics);
    let mut out = Value::Object(out);
    convert_spans(&offsets, &mut out);
    let js = to_js(&out);
    jlens_core::drop_json(out);
    js
}
