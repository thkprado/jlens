//! Python functions as host functions (ADR 0006).
//!
//! A Python callable in the bindings, or registered with `register_function`, becomes a
//! `HostFunction` that holds it and attaches to the interpreter to call it: `evaluate_json` and
//! `evaluate_document` evaluate detached from it.
//!
//! An exception raised by a Python function is kept in the evaluation's [`Host`], and the error
//! that stops the evaluation refers to it (detail `hostException`), so that the evaluation can
//! raise the original exception again. An exception that is not an `Exception`, such as
//! `KeyboardInterrupt` or `SystemExit`, ends the evaluation: the first one is raised whatever
//! became of the error it stood for (a host function that caught it, `$eval` that wrapped it),
//! and no Python function is called after it. None of its code runs, and one raised while an
//! `Exception`'s code or text is read takes that exception's place.
//!
//! A JSONata function among the arguments reaches the Python function as a `jlens.Function`
//! that calls it (ADR 0011). The handle jlens-core gives borrows the call, so a Python object
//! cannot hold it: each call publishes it in a frame of a scoped thread-local, and the
//! `Function` refers to its frame by number. Once the call has returned, or from another thread,
//! the frame is gone, and calling the `Function` raises `U1005`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use jlens_core::{Error, HostCall, HostFunction, drop_json};
use pyo3::exceptions::{PyBaseException, PyException};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use scoped_tls_hkt::scoped_thread_local;
use serde_json::Value as Json;

use crate::convert::{self, to_py, utf16_to_chars};

/// The detail of an error that refers to an exception kept in the [`Host`].
const EXCEPTION: &str = "hostException";

/// The Python functions' side of one evaluation: the exceptions they raised.
pub struct Host {
    /// The expression's source, for the offsets of the errors that `Function`s raise.
    source: Arc<str>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    exceptions: Vec<PyErr>,
    /// The first kept exception that is not an `Exception`, and its error.
    fatal: Option<Error>,
    /// The exceptions raised by `Function`s, and the errors they stand for, so that an
    /// exception let through keeps its error.
    failures: Vec<(Py<PyAny>, Error)>,
}

/// A call of a Python function in progress, published for the `Function`s it receives.
#[derive(Clone, Copy)]
struct Frame<'a> {
    id: u64,
    call: &'a HostCall<'a>,
    host: &'a Host,
    /// The call this one runs in, if any: a `Function` of an outer call may still be called.
    parent: Option<&'a Frame<'a>>,
}

scoped_thread_local!(static FRAME: for<'a> &'a Frame<'a>);

/// Numbers the frames, so that a `Function` finds its own.
static FRAMES: AtomicU64 = AtomicU64::new(0);

impl Host {
    /// The host of an evaluation of the expression `source`.
    pub fn new(source: Arc<str>) -> Arc<Host> {
        Arc::new(Host {
            source,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        // No Python code runs under the lock, so a panic cannot leave the state half updated.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The exception that caused `err`, if a Python function of this evaluation raised it, with
    /// the `position` and `token` of the call when it has none ([`locate`]).
    pub fn exception(&self, py: Python<'_>, err: &Error) -> Option<PyErr> {
        let index = err.detail(EXCEPTION)?.as_u64()? as usize;
        let exception = self.state().exceptions.get(index)?.clone_ref(py);
        Some(locate(py, exception, err, &self.source))
    }

    /// The first exception that is not an `Exception` a Python function of this evaluation
    /// raised, which the evaluation raises whatever its result. It is located by `err`, the
    /// evaluation's error, when that error stands for it, as an uncaught one does: the error kept
    /// when it was raised has no location yet.
    pub fn fatal(&self, py: Python<'_>, err: Option<&Error>) -> Option<PyErr> {
        let fatal = self.state().fatal.clone()?;
        let located = err.filter(|err| err.detail(EXCEPTION) == fatal.detail(EXCEPTION));
        self.exception(py, located.unwrap_or(&fatal))
    }

    /// Whether a Python function of this evaluation raised an exception that is not an
    /// `Exception`; it needs no interpreter.
    pub fn failed(&self) -> bool {
        self.state().fatal.is_some()
    }

    /// Keeps `err`, raised by a Python function, and returns an error that refers to it. Its code
    /// and message are those of the exception (its `code`, or the name of its type, and its
    /// text), for the audits that report errors instead of raising them. An exception that a
    /// `Function` raised keeps its error. One that is not an `Exception` is never reported, so
    /// none of its code runs: its code is the name of its type. An exception that is not an
    /// `Exception`, raised while the code or the text of an `Exception` is read, is kept in its
    /// place.
    fn keep(&self, py: Python<'_>, err: PyErr) -> Error {
        let value = err.value(py);
        let failure = self
            .state()
            .failures
            .iter()
            .rev()
            .find(|(raised, _)| raised.bind(py).is(value))
            .map(|(_, failure)| failure.clone());
        if let Some(failure) = &failure
            && failure.detail(EXCEPTION).is_some()
        {
            return failure.clone();
        }
        let fatal = !err.is_instance_of::<PyException>(py);
        // Reading the exception runs Python code, which may call a `Function`: not under the lock.
        let error = match failure {
            Some(failure) => failure,
            None if fatal => Error::new(convert::type_name(value)),
            None => {
                let read = convert::text_read(py, value.getattr("code")).and_then(|code| {
                    let message = convert::text_read(py, value.str().map(Bound::into_any))?;
                    Ok((code, message.unwrap_or_default()))
                });
                match read {
                    Ok((code, message)) => {
                        Error::new(code.unwrap_or_else(|| convert::type_name(value)))
                            .with("message", message)
                    }
                    Err(e) => return jlens_core::stack::grow(|| self.keep(py, e)),
                }
            }
        };
        let mut state = self.state();
        state.exceptions.push(err);
        let error = error.with(EXCEPTION, state.exceptions.len() - 1);
        if fatal && state.fatal.is_none() {
            state.fatal = Some(error.clone());
        }
        error
    }

    /// The exception a `Function` raises for `err`: the exception a Python function raised, or a
    /// `JlensError`.
    fn raise(&self, py: Python<'_>, err: Error) -> PyErr {
        let exception = match err.detail(EXCEPTION).and_then(Json::as_u64) {
            Some(index) => self.state().exceptions[index as usize].clone_ref(py),
            None => convert::error(py, &err, &self.source),
        };
        let raised = exception.value(py).clone().into_any().unbind();
        self.state().failures.push((raised, err));
        exception
    }
}

/// `exception`, given the `position` and `token` of `err`, an error of the expression `source`,
/// that it has not set itself. An exception that is not an `Exception`, raised while its
/// attributes are read or set, is returned in its place; one that is not an `Exception` itself
/// is given them without running its code ([`mark`]).
fn locate(py: Python<'_>, exception: PyErr, err: &Error, source: &str) -> PyErr {
    let value = exception.value(py);
    let fields = [
        (
            "position",
            err.position()
                .map(|p| utf16_to_chars(source, p).into_pyobject(py))
                .transpose()
                .ok()
                .flatten()
                .map(Bound::into_any),
        ),
        (
            "token",
            err.token().map(|t| PyString::new(py, &t).into_any()),
        ),
    ];
    let fatal = |e: PyErr| (!e.is_instance_of::<PyException>(py)).then_some(e);
    if !exception.is_instance_of::<PyException>(py) {
        // Only memory can fail it: the exception matters more than its location.
        let _ = mark(value, fields);
        return exception;
    }
    for (name, field) in fields {
        let Some(field) = field else { continue };
        let set = match value.hasattr(name) {
            Ok(true) => Ok(()),
            Ok(false) => value.setattr(name, field),
            Err(e) => Err(e),
        };
        if let Some(fatal) = set.err().and_then(fatal) {
            return fatal;
        }
    }
    exception
}

/// Sets the attributes `fields` of `value` that neither it nor its type has, straight in its
/// `__dict__`: `hasattr` and `setattr` would run its code (a `__getattr__`, a property), and
/// none of an exception that is not an `Exception` runs (0.40 #63).
fn mark(
    value: &Bound<'_, PyBaseException>,
    fields: [(&str, Option<Bound<'_, PyAny>>); 2],
) -> PyResult<()> {
    let own = convert::built_in::<PyBaseException>(value, "__dict__")?.cast_into::<PyDict>()?;
    let types = convert::built_in::<PyType>(value.get_type().as_any(), "__mro__")?;
    let types = types.cast_into::<PyTuple>()?;
    'fields: for (name, field) in fields {
        let Some(field) = field else { continue };
        for class in types.iter() {
            if convert::built_in::<PyType>(&class, "__dict__")?.contains(name)? {
                continue 'fields;
            }
        }
        if !own.contains(name)? {
            own.set_item(name, field)?;
        }
    }
    Ok(())
}

/// A host function that calls `function`, bound as `$name`, with `arity` parameters unless it
/// has a signature. The signature must be valid. It is marked as not reading the context of its
/// call, which a Python function does not receive, for `Expression.reads`.
pub fn function(
    host: &Arc<Host>,
    name: &str,
    function: Py<PyAny>,
    signature: Option<&str>,
    arity: usize,
) -> Result<HostFunction, Error> {
    let (host, name) = (host.clone(), name.to_owned());
    let imp = move |args: &[Option<Json>], call: &HostCall<'_>| {
        Python::attach(|py| self::call(py, &host, &name, function.bind(py), args, call))
    };
    let function = match signature {
        Some(signature) => HostFunction::with_signature(signature, imp)?,
        None => HostFunction::new(arity, imp),
    };
    Ok(function.without_input())
}

/// The number of parameters of `function` that a call must give, as a JavaScript function's
/// `length` counts them: the positional ones before the first with a default value. 0 when
/// Python cannot tell (an `Exception`); an exception that is not one, such as
/// `KeyboardInterrupt`, is raised.
pub fn arity(function: &Bound<'_, PyAny>) -> PyResult<usize> {
    let count = || -> PyResult<usize> {
        let inspect = function.py().import("inspect")?;
        let empty = inspect.getattr("Parameter")?.getattr("empty")?;
        let parameters = inspect
            .call_method1("signature", (function,))?
            .getattr("parameters")?
            .call_method0("values")?;
        let mut count = 0;
        for parameter in parameters.try_iter()? {
            let parameter = parameter?;
            // POSITIONAL_ONLY is 0 and POSITIONAL_OR_KEYWORD 1.
            let positional = parameter.getattr("kind")?.extract::<u8>()? <= 1;
            if !positional || !parameter.getattr("default")?.is(&empty) {
                break;
            }
            count += 1;
        }
        Ok(count)
    };
    match count() {
        Err(err) if !err.is_instance_of::<PyException>(function.py()) => Err(err),
        result => Ok(result.unwrap_or(0)),
    }
}

fn call(
    py: Python<'_>,
    host: &Host,
    name: &str,
    function: &Bound<'_, PyAny>,
    args: &[Option<Json>],
    call: &HostCall<'_>,
) -> jlens_core::Result<Option<Json>> {
    // After a `KeyboardInterrupt`, say, the evaluation only ends.
    if let Some(fatal) = host.state().fatal.clone() {
        return Err(fatal);
    }
    let id = FRAMES.fetch_add(1, Ordering::Relaxed);
    let args = args
        .iter()
        .enumerate()
        .map(|(index, arg)| match call.function(index) {
            Some(callable) => Bound::new(
                py,
                Function {
                    frame: id,
                    index,
                    arity: callable.arity(),
                    name: name.to_owned(),
                },
            )
            .map(Bound::into_any),
            None => match arg {
                Some(value) => to_py(py, value),
                None => Ok(py.None().into_bound(py)),
            },
        })
        .collect::<PyResult<Vec<_>>>()
        .map_err(|e| host.keep(py, e))?;
    let args = PyTuple::new(py, args).map_err(|e| host.keep(py, e))?;
    let run = || function.call1(args);
    let result = if FRAME.is_set() {
        FRAME.with(|parent| {
            let frame = Frame {
                id,
                call,
                host,
                parent: Some(parent),
            };
            FRAME.set(&frame, run)
        })
    } else {
        let frame = Frame {
            id,
            call,
            host,
            parent: None,
        };
        FRAME.set(&frame, run)
    };
    let result = result.map_err(|e| host.keep(py, e))?;
    if awaitable(&result).map_err(|e| host.keep(py, e))? {
        return Err(Error::new("U1002").with("token", name));
    }
    if result.is_none() {
        return Ok(None);
    }
    // A result that cannot be converted (a cycle, a set) fails like a raised exception.
    convert::to_json(&result, &format!("the result of ${name}"))
        .map(Some)
        .map_err(|e| host.keep(py, e))
}

/// Whether `result` is awaitable, as `inspect.isawaitable` tells by its type (an instance's
/// `__await__` does not count). A coroutine, which will never run, is closed, so that Python does
/// not warn about it; other awaitables are left as they are.
fn awaitable(result: &Bound<'_, PyAny>) -> PyResult<bool> {
    static IS_AWAITABLE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    static IS_COROUTINE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    let py = result.py();
    // JSON's own types, the common results, without calling Python.
    if result.is_none()
        || result.is_exact_instance_of::<PyDict>()
        || result.is_exact_instance_of::<PyList>()
        || result.is_exact_instance_of::<PyString>()
        || result.is_exact_instance_of::<PyInt>()
        || result.is_exact_instance_of::<PyFloat>()
        || result.is_exact_instance_of::<PyBool>()
    {
        return Ok(false);
    }
    let inspect = |cell: &'static PyOnceLock<Py<PyAny>>, name: &str| {
        cell.get_or_try_init(py, || {
            Ok::<_, PyErr>(py.import("inspect")?.getattr(name)?.unbind())
        })
        .map(|f| f.bind(py).clone())
    };
    if !inspect(&IS_AWAITABLE, "isawaitable")?
        .call1((result,))?
        .is_truthy()?
    {
        return Ok(false);
    }
    if inspect(&IS_COROUTINE, "iscoroutine")?
        .call1((result,))?
        .is_truthy()?
    {
        result.call_method0("close")?;
    }
    Ok(true)
}

/// A JSONata function passed to a Python function, such as the lambda in `$retry(function()
/// {...}, 3)`. Calling it applies the function with the context value `null`; it is valid until
/// the Python function returns.
#[pyclass(frozen, module = "jlens")]
pub struct Function {
    frame: u64,
    index: usize,
    arity: usize,
    /// The host function it was passed to.
    name: String,
}

impl Function {
    /// Whether the call it was passed to runs on this thread and still holds it.
    fn live(&self) -> bool {
        FRAME.is_set()
            && FRAME.with(|mut frame| {
                while frame.id != self.frame {
                    match frame.parent {
                        Some(parent) => frame = parent,
                        None => return false,
                    }
                }
                frame.call.function(self.index).is_some()
            })
    }
}

#[pymethods]
impl Function {
    /// The number of parameters the function declares.
    #[getter]
    fn arity(&self) -> usize {
        self.arity
    }

    /// Applies the function. Arguments and the result are converted as for a host function:
    /// `None` stands for undefined, and a callable among the arguments becomes undefined.
    /// Raises a `JlensError`, or the exception a Python function raised, when the function
    /// fails, and `JlensError` `U1005` once the Python function it was passed to has returned.
    #[pyo3(signature = (*args))]
    fn __call__<'py>(
        &self,
        py: Python<'py>,
        args: &Bound<'py, PyTuple>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let expired = || {
            let err = Error::new("U1005").with("token", self.name.as_str());
            convert::error(py, &err, "")
        };
        // Expired, it raises `U1005` before it reads its arguments.
        if !self.live() {
            return Err(expired());
        }
        // Each argument, and the result, nests up to 1,000 levels: dropped without recursion
        // (0.39 #40).
        let drop_all = |args: Vec<Option<Json>>| args.into_iter().flatten().for_each(drop_json);
        let mut converted = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            if arg.is_none() || arg.is_callable() {
                converted.push(None);
                continue;
            }
            match convert::to_json(&arg, &format!("argument {} of the function", i + 1)) {
                Ok(arg) => converted.push(Some(arg)),
                Err(e) => {
                    drop_all(converted);
                    return Err(e);
                }
            }
        }
        let result = FRAME
            .is_set()
            .then(|| {
                FRAME.with(|mut frame| {
                    while frame.id != self.frame {
                        frame = frame.parent?;
                    }
                    let callable = frame.call.function(self.index)?;
                    Some(
                        callable
                            .call(&converted)
                            .map_err(|e| frame.host.raise(py, e)),
                    )
                })
            })
            .flatten();
        drop_all(converted);
        match result.ok_or_else(expired)?? {
            Some(value) => {
                let converted = to_py(py, &value);
                drop_json(value);
                converted
            }
            None => Ok(py.None().into_bound(py)),
        }
    }

    fn __repr__(&self) -> String {
        format!("<jlens.Function of arity {}>", self.arity)
    }
}
