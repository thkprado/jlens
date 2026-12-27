//! Python bindings for jlens: the native module `jlens._jlens` of the `jlens` package (ADR 0014).
//!
//! Build the package with maturin (`maturin develop` in this directory). The Python API mirrors
//! the WebAssembly package's, in Python's style:
//!
//! * [`Expression`] compiles an expression once; `evaluate`, `evaluate_json` and
//!   `evaluate_document` run it against any number of documents, with bindings and the
//!   evaluation's options as keyword arguments.
//! * [`Document`] converts a document once, for many evaluations, from any thread.
//! * Python callables in the bindings, or registered with `register_function`, are called as
//!   host functions, and the JSONata functions they receive arrive as `jlens.Function`s.
//!   `evaluate_with_audit` returns the audit and the explanation as Python values.
//! * `Expression.reads` tells which fields of the input and the bindings an expression reads,
//!   and `union_reads` unites what several expressions read (ADR 0016).
//!
//! Errors raise `jlens.JlensError`, whose offsets count code points, the unit of Python's `str`.
//! The type stubs are in `python/jlens/_jlens.pyi`.

// The crate's one exception to `unsafe_code = "deny"`, for the one call that reads mimalloc's
// counters (0.40 #1).
#[allow(unsafe_code)]
mod allocator;
mod convert;
mod host;
mod output;
mod source;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, OnceLock, RwLock, Weak};

use jlens_core::reads::Read;
use jlens_core::{Bindings, Charge, MemoryBudget, Options, ParseError, audit};
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::gc::{PyTraverseError, PyVisit};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyString};
use serde::Deserialize;
use serde_json::Value as Json;

use convert::{JlensError, Registered, to_py};
use host::{Function, Host};
use output::{NoInput, PyBuilder, Scalar, ScalarBuilder};
use source::PySource;

// Evaluation allocates for most of its work, and the system allocators are slower at it: with
// glibc's, `malloc` and `free` took up to 38% of an evaluation (roadmap 0.19 #8). Only the
// package's own allocations go through it; Python's objects keep the interpreter's allocator.
// mimalloc 2 on every target (`Cargo.toml`).
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// A compiled JSONata expression.
///
/// Compile once, then evaluate against any number of documents, from any thread.
#[pyclass(frozen, module = "jlens")]
pub struct Expression {
    inner: jlens_core::Expression,
    /// The source, shared with the [`Host`]s of the evaluations.
    source: Arc<str>,
    registered: RwLock<Vec<Registered>>,
    /// What the expression reads of its input, which cuts the input of `evaluate_json`; worked
    /// out on the first call.
    input_read: OnceLock<Read>,
    /// The fields `input_read` names, as interned `str`s, which `evaluate` looks up in `dict`s;
    /// made on the first call.
    keys: PyOnceLock<source::Keys>,
}

/// Why `evaluate_json` and `evaluate_document` failed, carried out of the code that runs
/// detached from the interpreter.
enum Failure {
    Input(String),
    Evaluation(jlens_core::Error),
}

/// The result of `evaluate_document`, carried out of the code that runs detached.
enum Written {
    /// A result that is not an array or an object, built once attached again.
    Scalar(Option<Scalar>),
    /// An array or object, built attached.
    Built(PyResult<Py<PyAny>>),
}

#[pymethods]
impl Expression {
    /// Compiles a JSONata expression. Raises a `JlensError` on syntax errors.
    #[new]
    fn new(py: Python<'_>, source: &str) -> PyResult<Self> {
        let inner =
            jlens_core::Expression::compile(source).map_err(|e| convert::error(py, &e, source))?;
        Ok(Expression {
            inner,
            source: source.into(),
            registered: RwLock::default(),
            input_read: OnceLock::new(),
            keys: PyOnceLock::new(),
        })
    }

    /// Makes `implementation` available to the expression as `$name`, in every evaluation. With
    /// a `signature` (such as `<n-n?:n>`), arguments are checked before each call, as for
    /// built-in functions. A function of the same name in the bindings takes precedence.
    /// Raises a `JlensError` when the signature is invalid.
    #[pyo3(signature = (name, implementation, signature=None))]
    fn register_function(
        &self,
        py: Python<'_>,
        name: &str,
        implementation: &Bound<'_, PyAny>,
        signature: Option<String>,
    ) -> PyResult<()> {
        if !implementation.is_callable() {
            return Err(PyTypeError::new_err("implementation must be callable"));
        }
        let arity = match &signature {
            Some(signature) => jlens_core::signature::Signature::parse(signature)
                .map_err(|e| convert::error(py, &e, signature))?
                .params
                .len(),
            None => host::arity(implementation)?,
        };
        let name = name.strip_prefix('$').unwrap_or(name).to_owned();
        let mut registered = self.registered.write().unwrap_or_else(|e| e.into_inner());
        // The function replaced is dropped after the lock: its `__del__` may evaluate the
        // expression.
        let replaced = registered
            .iter()
            .position(|r| r.name == name)
            .map(|at| registered.remove(at));
        registered.push(Registered {
            name,
            function: implementation.clone().unbind(),
            signature,
            arity,
        });
        drop(registered);
        drop(replaced);
        Ok(())
    }

    /// The source text of the expression.
    #[getter]
    fn source(&self) -> &str {
        self.inner.source()
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let source = PyString::new(py, self.inner.source()).repr()?;
        Ok(format!("Expression({source})"))
    }

    /// Evaluates the expression against `input`, read one level at a time as the expression
    /// reaches it. `None` means no input document, and a result of `None` an undefined result
    /// or `null`.
    // The options are keyword parameters, so that a call builds no `dict` (vectorcall).
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (input=None, bindings=None, *,
        timeout=None, max_depth=None, max_steps=None, max_string_length=None,
        max_array_length=None, max_result_size=None, max_backtrack_stack=None, now=None, seed=None
    ))]
    fn evaluate<'py>(
        &self,
        py: Python<'py>,
        input: Option<&Bound<'py, PyAny>>,
        bindings: Option<&Bound<'py, PyAny>>,
        timeout: Option<&Bound<'py, PyAny>>,
        max_depth: Option<&Bound<'py, PyAny>>,
        max_steps: Option<&Bound<'py, PyAny>>,
        max_string_length: Option<&Bound<'py, PyAny>>,
        max_array_length: Option<&Bound<'py, PyAny>>,
        max_result_size: Option<&Bound<'py, PyAny>>,
        max_backtrack_stack: Option<&Bound<'py, PyAny>>,
        now: Option<&Bound<'py, PyAny>>,
        seed: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (bindings, host) = self.bindings(py, bindings)?;
        let options = convert::options(convert::OptionArgs {
            timeout,
            max_depth,
            max_steps,
            max_string_length,
            max_array_length,
            max_result_size,
            max_backtrack_stack,
            now,
            seed,
        })?;
        BUDGET.give_way();
        let mut builder = PyBuilder::new(py);
        let write = |out: jlens_core::output::Output<'_, '_>| out.write(&mut builder);
        let input = input.filter(|input| !input.is_none());
        let reading = input.map(|_| source::Reading::new(self.keys(py), host.as_deref()));
        let written = match input.zip(reading.as_ref()) {
            Some((input, reading)) => {
                let source = PySource(input.clone(), reading);
                self.inner
                    .evaluate_source_to(&source, &bindings, &options, write)
            }
            None => self
                .inner
                .evaluate_source_to(&NoInput, &bindings, &options, write),
        };
        let written = match written {
            Ok(written)
                if host.is_none() && !reading.as_ref().is_some_and(source::Reading::has_fatal) =>
            {
                written
            }
            written => self.settle(py, written, host.as_deref(), reading.as_ref())?,
        };
        builder.result(written)
    }

    /// Like `evaluate`, with the input document and the result as JSON text: `None` for an
    /// undefined result, `"null"` for `null`. The fields of the input that the expression does
    /// not read (`reads()`, without bindings) are skipped while parsing, unless a binding hides
    /// a built-in function the expression names. The evaluation lets
    /// other Python threads run, and attaches again to call a host function written in Python.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (input=None, bindings=None, *,
        timeout=None, max_depth=None, max_steps=None, max_string_length=None,
        max_array_length=None, max_result_size=None, max_backtrack_stack=None, now=None, seed=None
    ))]
    fn evaluate_json(
        &self,
        py: Python<'_>,
        input: Option<&str>,
        bindings: Option<&Bound<'_, PyAny>>,
        timeout: Option<&Bound<'_, PyAny>>,
        max_depth: Option<&Bound<'_, PyAny>>,
        max_steps: Option<&Bound<'_, PyAny>>,
        max_string_length: Option<&Bound<'_, PyAny>>,
        max_array_length: Option<&Bound<'_, PyAny>>,
        max_result_size: Option<&Bound<'_, PyAny>>,
        max_backtrack_stack: Option<&Bound<'_, PyAny>>,
        now: Option<&Bound<'_, PyAny>>,
        seed: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Option<String>> {
        let (bindings, host) = self.bindings(py, bindings)?;
        let options = convert::options(convert::OptionArgs {
            timeout,
            max_depth,
            max_steps,
            max_string_length,
            max_array_length,
            max_result_size,
            max_backtrack_stack,
            now,
            seed,
        })?;
        // A binding that hides a built-in, which the analysis takes for the built-in: the input
        // is read whole.
        let read = match self.inner.hides_builtin(&bindings) {
            true => &Read::Whole,
            false => self.input_read(),
        };
        let result = detached(py, || {
            let document = match input {
                Some(text) => Some(
                    jlens_core::Document::parse_cut(text, read)
                        .map_err(|e| Failure::Input(format!("input is not valid JSON: {e}")))?,
                ),
                None => None,
            };
            self.run(document.as_ref(), &bindings, &options)
                .map(|result| {
                    result.map(|value| {
                        let text = jlens_core::format_json(&value, false);
                        // It nests up to 1,000 levels (0.39 #40).
                        jlens_core::drop_json(value);
                        text
                    })
                })
        });
        fatal(py, host.as_deref(), evaluation_error(&result))?;
        result.map_err(|e| self.failure(py, e, host.as_deref()))
    }

    /// Evaluates the expression against a `Document` converted beforehand. The evaluation lets
    /// other Python threads run.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (document, bindings=None, *,
        timeout=None, max_depth=None, max_steps=None, max_string_length=None,
        max_array_length=None, max_result_size=None, max_backtrack_stack=None, now=None, seed=None
    ))]
    fn evaluate_document<'py>(
        &self,
        py: Python<'py>,
        document: &Bound<'py, Document>,
        bindings: Option<&Bound<'py, PyAny>>,
        timeout: Option<&Bound<'py, PyAny>>,
        max_depth: Option<&Bound<'py, PyAny>>,
        max_steps: Option<&Bound<'py, PyAny>>,
        max_string_length: Option<&Bound<'py, PyAny>>,
        max_array_length: Option<&Bound<'py, PyAny>>,
        max_result_size: Option<&Bound<'py, PyAny>>,
        max_backtrack_stack: Option<&Bound<'py, PyAny>>,
        now: Option<&Bound<'py, PyAny>>,
        seed: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (bindings, host) = self.bindings(py, bindings)?;
        let options = convert::options(convert::OptionArgs {
            timeout,
            max_depth,
            max_steps,
            max_string_length,
            max_array_length,
            max_result_size,
            max_backtrack_stack,
            now,
            seed,
        })?;
        let document = document.get();
        // An array or object is written attached again, once the evaluation has succeeded; any
        // other result once the evaluation has returned, which spares attaching twice.
        let result = detached(py, || {
            let document = converted(document).map_err(|e| match e {
                ParseError::Json(e) => {
                    Failure::Input(format!("the document is not valid JSON: {e}"))
                }
                ParseError::Limit(e) => Failure::Evaluation(e),
            })?;
            self.inner
                .evaluate_document_to(&document, &bindings, &options, |out| {
                    if !out.is_array_or_object() {
                        return Ok(Written::Scalar(out.write(&mut ScalarBuilder)?));
                    }
                    Python::attach(|py| {
                        let mut builder = PyBuilder::new(py);
                        let written = out.write(&mut builder)?;
                        Ok(Written::Built(builder.result(written).map(Bound::unbind)))
                    })
                })
                .map_err(Failure::Evaluation)
        });
        fatal(py, host.as_deref(), evaluation_error(&result))?;
        let result = result.map_err(|e| self.failure(py, e, host.as_deref()))?;
        match result {
            Written::Scalar(scalar) => {
                let mut builder = PyBuilder::new(py);
                let written = scalar.map(|scalar| scalar.build(&mut builder));
                builder.result(written)
            }
            Written::Built(built) => Ok(built?.into_bound(py)),
        }
    }

    /// Evaluates the expression and records how the result was reached, at `level` (`"off"`,
    /// `"decisions"`, the default, or `"full"`) within the capture `limits`. The input is
    /// converted whole first. Evaluation errors are not raised: they are reported in the result,
    /// a `dict` with `result`, `error`, `audit`, `explanation` and `explanation_text`. The
    /// evaluation lets other Python threads run.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (input=None, bindings=None, *, level=None, limits=None,
        timeout=None, max_depth=None, max_steps=None, max_string_length=None,
        max_array_length=None, max_result_size=None, max_backtrack_stack=None, now=None, seed=None
    ))]
    fn evaluate_with_audit<'py>(
        &self,
        py: Python<'py>,
        input: Option<&Bound<'py, PyAny>>,
        bindings: Option<&Bound<'py, PyAny>>,
        level: Option<&str>,
        limits: Option<&Bound<'py, PyDict>>,
        timeout: Option<&Bound<'py, PyAny>>,
        max_depth: Option<&Bound<'py, PyAny>>,
        max_steps: Option<&Bound<'py, PyAny>>,
        max_string_length: Option<&Bound<'py, PyAny>>,
        max_array_length: Option<&Bound<'py, PyAny>>,
        max_result_size: Option<&Bound<'py, PyAny>>,
        max_backtrack_stack: Option<&Bound<'py, PyAny>>,
        now: Option<&Bound<'py, PyAny>>,
        seed: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyDict>> {
        // Dropped without recursion on every way out (0.39 #40).
        let input = convert::Owned(match input.filter(|input| !input.is_none()) {
            Some(input) => Some(convert::to_json(input, "the input")?),
            None => None,
        });
        let audit_options = convert::audit_options(level, limits)?;
        let (bindings, host) = self.bindings(py, bindings)?;
        let options = convert::options(convert::OptionArgs {
            timeout,
            max_depth,
            max_steps,
            max_string_length,
            max_array_length,
            max_result_size,
            max_backtrack_stack,
            now,
            seed,
        })?;
        let source = &*self.source;
        // The evaluation, the audit's explanation and its JSON form run detached.
        let (result, audit) = detached(py, || {
            let (result, tree) =
                self.inner
                    .evaluate_audited(input.0.as_ref(), &bindings, &options, &audit_options);
            // The result, the input and the values the audit captures nest up to 1,000 levels,
            // which their recursive drops overflow a small stack with (0.39 #20).
            drop(input);
            // Raised, not reported (0.39 #25): nothing is built.
            if host.as_deref().is_some_and(Host::failed) {
                audit::drop_tree(tree);
                return (
                    result.map(|value| {
                        if let Some(value) = value {
                            jlens_core::drop_json(value);
                        }
                        None
                    }),
                    None,
                );
            }
            let explanation = audit::explain(&tree);
            let json = serde_json::to_value(&tree);
            audit::drop_tree(tree);
            let json = json.map(|mut tree| {
                convert::audit_spans_to_chars(source, &mut tree);
                convert::Owned(Some(tree))
            });
            let lines = serde_json::to_value(&explanation).map(|lines| convert::Owned(Some(lines)));
            (result, Some((json, lines, explanation.to_string())))
        });
        // The result, the tree and the lines are dropped without recursion on every way out,
        // the raised ones too (0.40 #32).
        let result = result.map(convert::Owned);
        fatal(py, host.as_deref(), result.as_ref().err())?;
        let out = PyDict::new(py);
        match result {
            Ok(value) => {
                let value = match &value.0 {
                    Some(value) => to_py(py, value)?,
                    None => py.None().into_bound(py),
                };
                out.set_item("result", value)?;
                out.set_item("error", py.None())?;
            }
            Err(err) => {
                out.set_item("result", py.None())?;
                out.set_item("error", convert::error_dict(py, &err, &self.source)?)?;
            }
        }
        // Built unless a host function raised an exception that is not an `Exception`.
        let (tree, lines, text) = audit.unwrap_or((
            Ok(convert::Owned(None)),
            Ok(convert::Owned(None)),
            String::new(),
        ));
        let tree = tree.map_err(json_error)?;
        let converted = to_py(py, tree.0.as_ref().unwrap_or(&Json::Null));
        drop(tree);
        out.set_item("audit", converted?)?;
        let lines = lines.map_err(json_error)?;
        out.set_item(
            "explanation",
            to_py(py, lines.0.as_ref().unwrap_or(&Json::Null))?,
        )?;
        out.set_item("explanation_text", text)?;
        Ok(out)
    }

    /// The fields of the input and of the bindings the expression reads (ADR 0016), as a `dict`
    /// in the JSON form. The functions in `bindings`, and those registered on the expression,
    /// read only their arguments, since a Python function does not receive the context of its
    /// call; a call to a function the analysis does not know reads its context whole.
    #[pyo3(signature = (bindings=None))]
    fn reads<'py>(
        &self,
        py: Python<'py>,
        bindings: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (bindings, _host) = self.bindings(py, bindings)?;
        let reads = serde_json::to_value(self.inner.reads_with(&bindings)).map_err(json_error)?;
        to_py(py, &reads)
    }

    /// The built-in functions the expression names, without the `$`, sorted and each once
    /// (`jlens_core::Expression::builtins`).
    fn builtins(&self) -> Vec<&'static str> {
        self.inner.builtins()
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Ok(registered) = self.registered.try_read() {
            for r in registered.iter() {
                visit.call(&r.function)?;
            }
        }
        Ok(())
    }

    fn __clear__(&self) {
        // The functions are dropped after the lock, as in `register_function`.
        let mut registered = self.registered.write().unwrap_or_else(|e| e.into_inner());
        let cleared = std::mem::take(&mut *registered);
        drop(registered);
        drop(cleared);
    }
}

fn json_error(e: serde_json::Error) -> PyErr {
    PyValueError::new_err(e.to_string())
}

impl Expression {
    /// What the expression reads of its input, without bindings: a superset of what it reads
    /// with any bindings that hide no built-in ([`jlens_core::Expression::hides_builtin`]). An expression that does not read its input needs none of its fields.
    fn input_read(&self) -> &Read {
        self.input_read.get_or_init(|| {
            self.inner
                .reads()
                .input()
                .cloned()
                .unwrap_or_else(|| Read::Fields(Default::default()))
        })
    }

    fn keys(&self, py: Python<'_>) -> &source::Keys {
        fn add(py: Python<'_>, read: &Read, keys: &mut source::Keys) {
            for (name, read) in read.fields().into_iter().flatten() {
                if !keys.contains_key(name.as_str()) {
                    keys.insert(name.as_str().into(), PyString::intern(py, name).unbind());
                }
                jlens_core::stack::grow(|| add(py, read, keys));
            }
        }
        self.keys.get_or_init(py, || {
            let mut keys = source::Keys::default();
            add(py, self.input_read(), &mut keys);
            keys
        })
    }

    fn run(
        &self,
        document: Option<&jlens_core::Document>,
        bindings: &Bindings,
        options: &Options,
    ) -> Result<Option<Json>, Failure> {
        match document {
            Some(document) => self.inner.evaluate_document(document, bindings, options),
            None => self.inner.evaluate_with(None, bindings, options),
        }
        .map_err(Failure::Evaluation)
    }

    /// The end of an evaluation that failed, bound host functions or kept a read's exception:
    /// the exception to raise, or the result. Out of line, so that the common path stays short.
    #[cold]
    #[inline(never)]
    fn settle<T>(
        &self,
        py: Python<'_>,
        written: Result<T, jlens_core::Error>,
        host: Option<&Host>,
        reading: Option<&source::Reading<'_>>,
    ) -> PyResult<T> {
        fatal(py, host, written.as_ref().err())?;
        // One a read of the input raised (a key's `__eq__`), which stopped it with `U1004`, an
        // error without a location.
        if let Some(fatal) = reading.and_then(source::Reading::fatal) {
            return Err(fatal);
        }
        written.map_err(|e| {
            let exception = self.error(py, &e, host);
            if let Some(reading) = reading {
                reading.explain(py, &exception, &e);
            }
            exception
        })
    }

    /// The exception for an evaluation error: a `JlensError`, or the exception a Python
    /// function raised.
    fn error(&self, py: Python<'_>, err: &jlens_core::Error, host: Option<&Host>) -> PyErr {
        host.and_then(|host| host.exception(py, err))
            .unwrap_or_else(|| convert::error(py, err, &self.source))
    }

    fn failure(&self, py: Python<'_>, failure: Failure, host: Option<&Host>) -> PyErr {
        match failure {
            Failure::Input(message) => PyValueError::new_err(message),
            Failure::Evaluation(err) => self.error(py, &err, host),
        }
    }

    /// Reads the `bindings` argument, after the functions registered on the expression.
    fn bindings(
        &self,
        py: Python<'_>,
        bindings: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<(Bindings, Option<Arc<Host>>)> {
        // Copied, so that no Python code runs under the lock.
        let registered: Vec<Registered> = self
            .registered
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|r| Registered {
                name: r.name.clone(),
                function: r.function.clone_ref(py),
                signature: r.signature.clone(),
                arity: r.arity,
            })
            .collect();
        convert::bindings(py, bindings, &registered, &self.source)
    }
}

/// A JSON document converted once, for evaluating several expressions (or one several times)
/// against it. It can be shared between threads: each thread converts it into jlens's internal
/// representation the first time it evaluates against it, and keeps that copy while the
/// document lives.
#[pyclass(frozen, module = "jlens")]
pub struct Document {
    source: Arc<Source>,
    /// The source's bytes, counted against the documents' budget while the document lives.
    _charge: Charge,
    /// The bytes a conversion holds, the same on every thread: counted the first time they are
    /// asked for.
    size: OnceLock<usize>,
    /// The number of threads that keep a conversion.
    threads: Arc<AtomicUsize>,
}

impl Document {
    fn of(source: Source, charge: Charge) -> Self {
        Document {
            source: Arc::new(source),
            _charge: charge,
            size: OnceLock::new(),
            threads: Arc::default(),
        }
    }
}

/// What a `Document` is made of, which each thread converts.
enum Source {
    /// A Python value, converted to JSON.
    Json(Json),
    /// JSON text, parsed once when the document was made, and the `Read` that cuts it.
    Text(String, Option<Read>),
}

// A value nests up to 1,000 levels, which `serde_json`'s recursive drop overflows a small
// stack with (0.39 #40).
impl Drop for Source {
    fn drop(&mut self) {
        if let Source::Json(json) = self {
            jlens_core::drop_json(std::mem::take(json));
        }
    }
}

impl Source {
    /// This thread's conversion, counted against the documents' budget.
    fn convert(&self) -> Result<jlens_core::Document, ParseError> {
        match self {
            Source::Json(json) => {
                jlens_core::Document::new_within(json, &BUDGET).map_err(ParseError::Limit)
            }
            Source::Text(text, read) => {
                jlens_core::Document::parse_within(text, read.as_ref(), &BUDGET)
            }
        }
    }

    /// The bytes the source holds: its text, or its JSON, counted as `json_memory_size` does.
    fn memory_size(&self) -> usize {
        match self {
            Source::Json(json) => json_memory_size(json),
            Source::Text(text, _) => text.capacity(),
        }
    }
}

/// The bytes a JSON value holds on the heap, walked with a stack of its own: its strings' and
/// arrays' capacities, and an object's entries and their index by its number of fields, as
/// `serde_json` does not tell their capacity.
fn json_memory_size(json: &Json) -> usize {
    // An entry of `indexmap`: the key's hash, the key and the value; and in its index, a
    // position and a control byte for each of 8 buckets per 7 fields.
    const ENTRY: usize = size_of::<u64>() + size_of::<String>() + size_of::<Json>();
    const INDEX: usize = size_of::<usize>() + 1;
    let mut bytes = 0;
    let mut pending = vec![json];
    while let Some(value) = pending.pop() {
        match value {
            Json::String(text) => bytes += text.capacity(),
            Json::Array(items) => {
                bytes += items.capacity() * size_of::<Json>();
                pending.extend(items);
            }
            Json::Object(fields) => {
                bytes += fields.len() * ENTRY + (fields.len() * 8).div_ceil(7) * INDEX;
                for (key, value) in fields {
                    bytes += key.capacity();
                    pending.push(value);
                }
            }
            Json::Null | Json::Bool(_) | Json::Number(_) => {}
        }
    }
    bytes
}

#[pymethods]
impl Document {
    /// Converts a Python value, with the rules of `evaluate`'s input.
    #[new]
    fn new(value: &Bound<'_, PyAny>) -> PyResult<Self> {
        let source = Source::Json(convert::to_json(value, "the document")?);
        // The JSON is counted once made, as its size is known only then, after this thread's
        // conversions of documents gone are dropped.
        purge();
        let size = source.memory_size();
        let charge = detached(value.py(), || BUDGET.charge(size))
            .map_err(|e| convert::error(value.py(), &e, ""))?;
        Ok(Document::of(source, charge))
    }

    /// Parses JSON text. With `read` (the `"input"` of `reads()` or of `union_reads()`), the
    /// fields it leaves out are skipped: they are checked as JSON syntax only.
    #[staticmethod]
    #[pyo3(signature = (text, read=None))]
    fn from_json(py: Python<'_>, text: &str, read: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        let read = match read.filter(|read| !read.is_none()) {
            Some(read) => Some(
                jlens_core::deserialize_json::<Read>(convert::to_json(read, "read")?)
                    .map_err(|e| PyValueError::new_err(format!("invalid read: {e}")))?,
            ),
            None => None,
        };
        detached(py, || {
            // The text is counted before it is copied, after this thread's conversions of
            // documents gone are dropped.
            purge();
            let charge = BUDGET.charge(text.len()).map_err(ParseError::Limit)?;
            let document = Document::of(Source::Text(text.to_owned(), read), charge);
            // Parsed now, to raise on invalid JSON; this thread keeps the conversion.
            converted(&document)?;
            Ok(document)
        })
        .map_err(|e| parse_error(py, e))
    }

    /// The bytes the document holds in memory: its source (its JSON text, or the JSON a Python
    /// value was converted to), and its conversion on each thread that keeps one, this one
    /// included, which converts it first if it has not, as an evaluation would. A conversion is
    /// counted as it is made.
    fn memory_size(&self, py: Python<'_>) -> PyResult<usize> {
        detached(py, || {
            let document = converted(self).map_err(|e| Python::attach(|py| parse_error(py, e)))?;
            let size = *self
                .size
                .get_or_init(|| document.charged().unwrap_or_else(|| document.memory_size()));
            let threads = self.threads.load(Ordering::Relaxed);
            Ok(self.source.memory_size() + size * threads)
        })
    }
}

/// A conversion this thread keeps, counted among its document's threads while it is kept.
struct Kept {
    source: Weak<Source>,
    document: Rc<jlens_core::Document>,
    threads: Arc<AtomicUsize>,
    /// Its last use, by the number of this thread's uses ([`next_use`]).
    used: Cell<u64>,
}

impl Drop for Kept {
    fn drop(&mut self) {
        self.threads.fetch_sub(1, Ordering::Relaxed);
    }
}

thread_local! {
    /// The documents this thread has converted, each with a weak reference to its source.
    static CONVERTED: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
    /// How many times this thread used a conversion of its own.
    static USES: Cell<u64> = const { Cell::new(0) };
}

/// The number of one more use of a conversion by this thread.
fn next_use() -> u64 {
    USES.set(USES.get() + 1);
    USES.get()
}

/// Runs `f` detached from the interpreter, so that other Python threads run. As it begins and as
/// it ends, this thread drops some of its conversions when another waits for room under the
/// documents' limit ([`shed`]).
fn detached<T: Send>(py: Python<'_>, f: impl FnOnce() -> T + Send) -> T {
    py.detach(|| {
        BUDGET.give_way();
        let result = f();
        BUDGET.give_way();
        result
    })
}

/// The exception of a document that does not convert: a `ValueError` for text that is not JSON,
/// a `JlensError` (`U1001`) for one past the documents' memory limit.
fn parse_error(py: Python<'_>, error: ParseError) -> PyErr {
    match error {
        ParseError::Json(e) => {
            PyValueError::new_err(format!("the document is not valid JSON: {e}"))
        }
        ParseError::Limit(e) => convert::error(py, &e, ""),
    }
}

/// The budget of the documents' memory, with no limit until one is set. What would pass it has
/// room made for it first (0.41 #14), as in the C API's `documents` module: its thread drops the
/// conversions that no evaluation uses, then waits for the other threads to. It waits detached
/// from the interpreter, which the others need for the calls in which they give way.
static BUDGET: LazyLock<Arc<MemoryBudget>> =
    LazyLock::new(|| Arc::new(MemoryBudget::shedding(usize::MAX, shed)));

/// Drops this thread's conversions that no evaluation uses, those used the longest ago first,
/// until they give back `bytes`: whether there was any. The thread converts the documents again
/// when it next evaluates against them.
fn shed(bytes: usize) -> bool {
    let mut given = 0;
    let mut dropped = false;
    while given < bytes {
        // Dropped once the cache is no longer borrowed.
        let Some(kept) = CONVERTED.with_borrow_mut(|cache| {
            let idle = cache
                .iter()
                .enumerate()
                .filter(|(_, kept)| Rc::strong_count(&kept.document) == 1);
            let (at, _) = idle.min_by_key(|(_, kept)| kept.used.get())?;
            Some(cache.swap_remove(at))
        }) else {
            break;
        };
        given += kept.document.charged().unwrap_or(0);
        dropped = true;
    }
    dropped
}

/// Limits the memory the documents hold in the process, together, in bytes: the source of each
/// (its JSON text, or the JSON a Python value converts to), and each thread's conversion of
/// each, counted before it allocates. `None` removes the limit. What would pass it has the
/// threads drop conversions that no evaluation uses, which they make again when they need them.
/// When that makes no room, the document is not made, or the evaluation whose thread converts it
/// fails: both raise a `JlensError` with the code `U1001`, holding nothing, while the other
/// documents and evaluations go on. Raises a `TypeError` when `limit` is not an `int` (a `bool`
/// is not one), and a `ValueError` when it is negative, or past 64 bits.
#[pyfunction]
#[pyo3(signature = (limit))]
fn set_documents_memory_limit(limit: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
    let limit = limit.map(|limit| convert::whole("limit", limit));
    BUDGET.set_limit(limit.transpose()?.unwrap_or(usize::MAX));
    Ok(())
}

/// The bytes the documents hold now against their limit: their sources and their conversions,
/// with the room conversions under way have set aside, 64 KiB each at most.
#[pyfunction]
fn documents_memory_held() -> usize {
    BUDGET.held()
}

/// Drops this thread's conversions of the documents gone, which still count against the
/// budget: before a document or a conversion is charged, so that a thread with no document
/// alive is never refused for those it held (0.40 #31).
fn purge() {
    CONVERTED.with_borrow_mut(|cache| cache.retain(|kept| kept.source.strong_count() > 0));
}

/// This thread's conversion of `document`, made on its first use. Conversions whose documents
/// are gone are dropped first.
fn converted(document: &Document) -> Result<Rc<jlens_core::Document>, ParseError> {
    let source = &document.source;
    purge();
    let kept = CONVERTED.with_borrow(|cache| {
        let kept = cache
            .iter()
            .find(|kept| std::ptr::eq(kept.source.as_ptr(), Arc::as_ptr(source)))?;
        kept.used.set(next_use());
        Some(kept.document.clone())
    });
    if let Some(kept) = kept {
        return Ok(kept);
    }
    // The cache is not borrowed meanwhile: the limit may have this thread drop some of it.
    let converted = Rc::new(source.convert()?);
    document.threads.fetch_add(1, Ordering::Relaxed);
    let kept = Kept {
        source: Arc::downgrade(source),
        document: converted.clone(),
        threads: document.threads.clone(),
        used: Cell::new(next_use()),
    };
    CONVERTED.with_borrow_mut(|cache| cache.push(kept));
    Ok(converted)
}

/// The native memory the package holds: what its allocator has committed now, and at most
/// since the package was loaded, in bytes.
#[pyfunction]
fn native_memory() -> (usize, usize) {
    allocator::native_memory()
}

/// What any of several expressions reads: the union of their `reads()`. Raises a `TypeError`
/// when `reads` is not a list or a tuple, and a `ValueError` when an item is not in the form
/// `reads()` returns.
#[pyfunction]
fn union_reads<'py>(reads: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    // Read by reference and dropped without recursion on every way out (0.40 #32).
    let given = convert::Owned(Some(convert::to_json(reads, "reads")?));
    let Some(Json::Array(items)) = &given.0 else {
        return Err(PyTypeError::new_err("reads must be a list"));
    };
    let mut union = jlens_core::reads::Reads::default();
    for item in items {
        let item = jlens_core::reads::Reads::deserialize(item)
            .map_err(|e| PyValueError::new_err(format!("invalid reads: {e}")))?;
        union = union.union(&item);
    }
    let union = serde_json::to_value(&union).map_err(json_error)?;
    to_py(reads.py(), &union)
}

/// What several expressions read of one value: the union of `Read`s, such as one expression's
/// `"input"` and another's binding. An empty list gives `{}`, which unites with any read to that
/// read. Raises a `TypeError` when `reads` is not a list or a tuple, and a `ValueError` when an
/// item is not a `Read`.
#[pyfunction]
fn union_read<'py>(reads: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    // Read by reference and dropped without recursion on every way out (0.40 #32).
    let given = convert::Owned(Some(convert::to_json(reads, "reads")?));
    let Some(Json::Array(items)) = &given.0 else {
        return Err(PyTypeError::new_err("reads must be a list"));
    };
    let mut union = jlens_core::reads::Read::Fields(Default::default());
    for item in items {
        let item = jlens_core::reads::Read::deserialize(item)
            .map_err(|e| PyValueError::new_err(format!("invalid read: {e}")))?;
        union = union.union(&item);
    }
    let union = serde_json::to_value(&union).map_err(json_error)?;
    to_py(reads.py(), &union)
}

/// The native module of the `jlens` package.
#[pymodule(gil_used = false)]
fn _jlens(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_class::<Expression>()?;
    m.add_class::<Document>()?;
    m.add_class::<Function>()?;
    m.add_function(wrap_pyfunction!(union_reads, m)?)?;
    m.add_function(wrap_pyfunction!(union_read, m)?)?;
    m.add_function(wrap_pyfunction!(native_memory, m)?)?;
    m.add_function(wrap_pyfunction!(set_documents_memory_limit, m)?)?;
    m.add_function(wrap_pyfunction!(documents_memory_held, m)?)?;
    m.add("JlensError", m.py().get_type::<JlensError>())?;
    Ok(())
}

/// Raises the exception that is not an `Exception` (`KeyboardInterrupt`, `SystemExit`) a host
/// function raised during the evaluation, if any, whatever the evaluation gave, located by
/// `err`, the evaluation's error, when that error stands for it.
fn fatal(py: Python<'_>, host: Option<&Host>, err: Option<&jlens_core::Error>) -> PyResult<()> {
    match host.and_then(|host| host.fatal(py, err)) {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

/// The evaluation's error in `result`, if the evaluation failed.
fn evaluation_error<T>(result: &Result<T, Failure>) -> Option<&jlens_core::Error> {
    match result {
        Err(Failure::Evaluation(err)) => Some(err),
        _ => None,
    }
}
