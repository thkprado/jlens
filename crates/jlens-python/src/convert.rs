//! Conversions at the Python boundary: values, options, offsets and errors.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;

use jlens_core::audit::{AuditLevel, AuditOptions, AuditTree};
use jlens_core::{Bindings, Options};
use pyo3::exceptions::{PyException, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::sync::critical_section::with_critical_section;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use pyo3::{PyTypeInfo, intern};
use serde_json::Value as Json;

use crate::host::{self, Host};

pyo3::create_exception!(
    jlens,
    JlensError,
    PyException,
    "A JSONata error: `code` is its JSONata code (such as `S0201` or `T2001`), and `position`, \
     `start`, `end`, `token` and `value` say where and on what it happened, when known."
);

/// The message of a cycle, as `json.dumps` gives it.
pub const CIRCULAR: &str = "Circular reference detected";

/// The deepest value [`to_json`] converts, as jlens-core's own limit on values.
pub const MAX_NESTING: usize = 1000;

/// A Python value that is not an array or an object.
pub enum Scalar<'v> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Cow<'v, str>),
}

/// Reads a Python value as JSON's `null`, a boolean, a number or a string. Returns `None` for a
/// `dict`, `list` or `tuple`, and the message `json.dumps` would give for anything else. Numbers
/// that are not finite become `null`, and an `int` beyond 64 bits the nearest `float`; one beyond
/// the largest `float` is an invalid value, as the number `1e400` of JSON text is.
pub fn scalar<'v>(value: &'v Bound<'_, PyAny>) -> Result<Option<Scalar<'v>>, Invalid> {
    // The built-in types themselves first: each test compares the type, where the tests of
    // subclasses below call into Python for the type's flags.
    if let Ok(s) = value.cast_exact::<PyString>() {
        return Ok(Some(Scalar::String(text(s).map_err(Invalid::Type)?)));
    }
    if value.is_exact_instance_of::<PyInt>()
        && let Ok(n) = value.extract::<i64>()
    {
        return Ok(Some(Scalar::Int(n)));
    }
    if let Ok(n) = value.cast_exact::<PyFloat>() {
        return Ok(Some(float(n.value())));
    }
    if value.is_exact_instance_of::<PyDict>() || value.is_exact_instance_of::<PyList>() {
        return Ok(None);
    }
    Ok(Some(if value.is_none() {
        Scalar::Null
    } else if let Ok(b) = value.cast::<PyBool>() {
        Scalar::Bool(b.is_true())
    } else if value.is_instance_of::<PyInt>() {
        match value.extract::<i64>() {
            Ok(n) => Scalar::Int(n),
            Err(_) => float(int_to_float(value).map_err(|e| Invalid::Value(e.to_string()))?),
        }
    } else if value.is_instance_of::<PyFloat>() {
        float(
            value
                .extract::<f64>()
                .map_err(|e| Invalid::Type(e.to_string()))?,
        )
    } else if let Ok(s) = value.cast::<PyString>() {
        Scalar::String(text(s).map_err(Invalid::Type)?)
    } else if value.is_instance_of::<PyDict>()
        || value.is_instance_of::<PyList>()
        || value.is_instance_of::<PyTuple>()
    {
        return Ok(None);
    } else {
        return Err(Invalid::Type(format!(
            "Object of type {} is not JSON serializable",
            type_name(value)
        )));
    }))
}

/// The nearest `float` of an `int`, an error past the largest: by `int.__float__` itself, as
/// `extract::<f64>` (`PyFloat_AsDouble`) would call the `__float__` of a subclass, Python code
/// while a level is read (`source.rs`).
fn int_to_float(value: &Bound<'_, PyAny>) -> PyResult<f64> {
    if value.is_exact_instance_of::<PyInt>() {
        return value.extract();
    }
    PyInt::type_object(value.py())
        .call_method1(intern!(value.py(), "__float__"), (value,))?
        .extract()
}

fn float(n: f64) -> Scalar<'static> {
    if n.is_finite() {
        Scalar::Float(n)
    } else {
        Scalar::Null
    }
}

/// A `str` as UTF-8. Each lone surrogate, which UTF-8 cannot hold, becomes U+FFFD, as it does
/// in the WebAssembly package. A `str` is a sequence of code points: two surrogates side by side
/// are two lone surrogates, not a pair (UTF-16 merged `"\ud800\udc00"` into `"\U00010000"`).
///
/// No Python code runs, since a level is read under a lock (`source.rs`): `str.encode` itself,
/// not a subclass's `encode`, to `"utf-8"` with `"surrogatepass"`, which CPython encodes
/// without looking the codec or the error handler up (`"utf-32"` called the handler, which a
/// program may register under that name). Each surrogate comes out as its own three bytes,
/// replaced by U+FFFD's three. An encoding that fails (out of memory) is an error.
fn text<'v>(s: &'v Bound<'_, PyString>) -> Result<Cow<'v, str>, String> {
    if let Ok(text) = s.to_cow() {
        return Ok(text);
    }
    let py = s.py();
    let bytes = PyString::type_object(py)
        .call_method1(intern!(py, "encode"), (s, "utf-8", "surrogatepass"))
        .and_then(|bytes| Ok(bytes.cast_into::<PyBytes>()?))
        .map_err(|e| e.to_string())?;
    let mut bytes = bytes.as_bytes().to_vec();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == 0xED && bytes[i + 1] >= 0xA0 {
            bytes[i..i + 3].copy_from_slice("\u{FFFD}".as_bytes());
            i += 3;
        } else {
            i += 1;
        }
    }
    String::from_utf8(bytes)
        .map(Cow::Owned)
        .map_err(|e| e.to_string())
}

/// Reads a key of a `dict`, which must be a `str`.
pub fn key<'v>(key: &'v Bound<'_, PyAny>) -> Result<Cow<'v, str>, String> {
    match key.cast::<PyString>() {
        Ok(s) => text(s),
        Err(_) => Err(format!("keys must be str, not {}", type_name(key))),
    }
}

/// The attribute `name` of `value` as the built-in type `T`, which `value` is of, defines it. No
/// Python code runs, where `value.name` could call the code of the value's own type.
pub fn built_in<'py, T: PyTypeInfo>(
    value: &Bound<'py, PyAny>,
    name: &str,
) -> PyResult<Bound<'py, PyAny>> {
    let py = value.py();
    T::type_object(py)
        .getattr(intern!(py, "__dict__"))?
        .get_item(name)?
        .call_method1(intern!(py, "__get__"), (value,))
}

/// The name of the type of `value`. No Python code runs, since a level may be read under a lock
/// (`source.rs`): PyO3's `name` calls the metaclass's before Python 3.11, and in the abi3 wheel
/// on any Python, and what it raised was lost (0.40 #63).
pub fn type_name(value: &Bound<'_, PyAny>) -> String {
    built_in::<PyType>(value.get_type().as_any(), "__name__")
        .ok()
        .and_then(|name| Some(text(name.cast::<PyString>().ok()?).ok()?.into_owned()))
        .unwrap_or_else(|| "?".into())
}

/// The text of `read`, what reading an attribute or the `str` of an exception gave: `None` when
/// it is not a `str`, or when reading it raised an `Exception`. An exception raised that is not
/// an `Exception` is the error, which takes the place of the exception read.
pub fn text_read(py: Python<'_>, read: PyResult<Bound<'_, PyAny>>) -> PyResult<Option<String>> {
    match read {
        Ok(read) => Ok(read
            .cast::<PyString>()
            .ok()
            .and_then(|s| Some(text(s).ok()?.into_owned()))),
        Err(e) if e.is_instance_of::<PyException>(py) => Ok(None),
        Err(fatal) => Err(fatal),
    }
}

/// A JSON value converted from Python, dropped without recursion: it nests up to 1,000 levels,
/// which `serde_json`'s recursive drop overflows a small stack with (0.39 #40).
pub struct Owned(pub Option<Json>);

impl Drop for Owned {
    fn drop(&mut self) {
        if let Some(value) = self.0.take() {
            jlens_core::drop_json(value);
        }
    }
}

/// Converts a Python value whole, with the rules of the evaluation's input: a binding, or a
/// `Document`.
pub fn to_json(value: &Bound<'_, PyAny>, what: &str) -> PyResult<Json> {
    let mut ancestors = Vec::new();
    to_json_level(value, &mut ancestors).map_err(|e| match e {
        Refused::Invalid(Invalid::Type(message)) => {
            PyTypeError::new_err(format!("{what} cannot be converted to JSON: {message}"))
        }
        Refused::Invalid(Invalid::Value(message)) => {
            PyValueError::new_err(format!("{what} cannot be converted to JSON: {message}"))
        }
        Refused::Raised(exception) => exception,
    })
}

/// Why [`to_json`] failed: a value without a JSON form, or an exception raised as it was read, by
/// the `__hash__` of an `OrderedDict`'s key ([`ordered`]).
enum Refused {
    Invalid(Invalid),
    Raised(PyErr),
}

impl From<Invalid> for Refused {
    fn from(invalid: Invalid) -> Self {
        Refused::Invalid(invalid)
    }
}

/// Why a value has no JSON form: its type (a `TypeError`), or its value (a `ValueError`).
pub enum Invalid {
    Type(String),
    Value(String),
}

impl From<Invalid> for String {
    /// The message, for the input read one level at a time, where both stop with `U1004`.
    fn from(invalid: Invalid) -> String {
        match invalid {
            Invalid::Type(message) | Invalid::Value(message) => message,
        }
    }
}

fn to_json_level<'py>(
    value: &Bound<'py, PyAny>,
    ancestors: &mut Vec<Bound<'py, PyAny>>,
) -> Result<Json, Refused> {
    match scalar(value)? {
        Some(Scalar::Null) => return Ok(Json::Null),
        Some(Scalar::Bool(b)) => return Ok(Json::Bool(b)),
        Some(Scalar::Int(n)) => return Ok(Json::from(n)),
        Some(Scalar::Float(n)) => return Ok(Json::from(n)),
        Some(Scalar::String(s)) => return Ok(Json::String(s.into_owned())),
        None => {}
    }
    if ancestors.iter().any(|a| a.is(value)) {
        return Err(Invalid::Value(CIRCULAR.into()).into());
    }
    if ancestors.len() >= MAX_NESTING {
        return Err(
            Invalid::Value(format!("it is nested more than {MAX_NESTING} levels deep")).into(),
        );
    }
    // The members are taken under the lock, and converted after it, so that the lock of a
    // nested value never waits while this one is held.
    let members = members(value)?;
    ancestors.push(value.clone());
    // What was converted before a failure is dropped without recursion (0.39 #40).
    let result = jlens_core::stack::grow(|| -> Result<Json, Refused> {
        Ok(match members {
            Members::Items(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in &items {
                    match to_json_level(item, ancestors) {
                        Ok(item) => out.push(item),
                        Err(e) => {
                            jlens_core::drop_json(Json::Array(out));
                            return Err(e);
                        }
                    }
                }
                Json::Array(out)
            }
            Members::Fields(fields) => {
                let mut map = serde_json::Map::with_capacity(fields.len());
                for (key, item) in &fields {
                    let field = self::key(key)
                        .map_err(|message| Invalid::Type(message).into())
                        .and_then(|key| Ok((key.into_owned(), to_json_level(item, ancestors)?)));
                    match field {
                        Ok((key, value)) => {
                            if let Some(replaced) = map.insert(key, value) {
                                jlens_core::drop_json(replaced);
                            }
                        }
                        Err(e) => {
                            jlens_core::drop_json(Json::Object(map));
                            return Err(e);
                        }
                    }
                }
                Json::Object(map)
            }
        })
    });
    ancestors.pop();
    result
}

enum Members<'py> {
    Items(Vec<Bound<'py, PyAny>>),
    Fields(Vec<(Bound<'py, PyAny>, Bound<'py, PyAny>)>),
}

fn members<'py>(value: &Bound<'py, PyAny>) -> Result<Members<'py>, Refused> {
    if let Ok(dict) = value.cast::<PyDict>() {
        Ok(Members::Fields(entries(dict).map_err(Refused::Raised)?))
    } else if let Ok(list) = value.cast::<PyList>() {
        let items = with_critical_section(value, || list.iter().collect());
        Ok(Members::Items(items))
    } else {
        let tuple = value
            .cast::<PyTuple>()
            .map_err(|e| Invalid::Type(e.to_string()))?;
        Ok(Members::Items(tuple.iter().collect()))
    }
}

/// The keys and values of a `dict`.
type Entries<'py> = Vec<(Bound<'py, PyAny>, Bound<'py, PyAny>)>;

/// The entries of `dict`, in its order, taken under its lock.
fn entries<'py>(dict: &Bound<'py, PyDict>) -> PyResult<Entries<'py>> {
    match ordered(dict)? {
        Some(entries) => Ok(entries),
        None => Ok(with_critical_section(dict, || dict.iter().collect())),
    }
}

/// The entries of `dict` when it is an `OrderedDict`, in its order, taken under its lock. The
/// order is its own, which `move_to_end` changes, and not that of the `dict` it extends, the one
/// PyO3 reads, which gave the fields as they were before (0.41 #15). They are those that
/// `OrderedDict.items` gives, not the `items` of a class that extends it: a `dict` is read as what
/// it holds, whichever methods its class has.
pub fn ordered<'py>(dict: &Bound<'py, PyDict>) -> PyResult<Option<Entries<'py>>> {
    static ORDERED: PyOnceLock<Py<PyType>> = PyOnceLock::new();
    if dict.is_exact_instance_of::<PyDict>() {
        return Ok(None);
    }
    let py = dict.py();
    // Before the lock, which an import would let go of.
    let ordered = ORDERED.import(py, "collections", "OrderedDict")?;
    if !dict.get_type().is_subclass(ordered)? {
        return Ok(None);
    }
    let items = ordered.getattr(intern!(py, "items"))?;
    with_critical_section(dict, || {
        let items = items.call1((dict,))?.try_iter()?;
        items.map(|entry| entry?.extract()).collect::<PyResult<_>>()
    })
    .map(Some)
}

/// Converts a result into Python objects. An integral number below 10^21 becomes an `int`, as
/// `json.loads` reads the number jsonata-js writes for it; other numbers become a `float`.
pub fn to_py<'py>(py: Python<'py>, value: &Json) -> PyResult<Bound<'py, PyAny>> {
    jlens_core::stack::grow(|| {
        Ok(match value {
            Json::Null => py.None().into_bound(py),
            Json::Bool(b) => PyBool::new(py, *b).to_owned().into_any(),
            Json::Number(n) => {
                if let Some(i) = n.as_i64() {
                    i.into_pyobject(py)?.into_any()
                } else if let Some(u) = n.as_u64() {
                    u.into_pyobject(py)?.into_any()
                } else {
                    let f = n.as_f64().unwrap_or(f64::NAN);
                    if f.fract() == 0.0 && f.abs() < 1e21 {
                        (f as i128).into_pyobject(py)?.into_any()
                    } else {
                        f.into_pyobject(py)?.into_any()
                    }
                }
            }
            Json::String(s) => PyString::new(py, s).into_any(),
            Json::Array(items) => {
                let list = PyList::empty(py);
                for item in items {
                    list.append(to_py(py, item)?)?;
                }
                list.into_any()
            }
            Json::Object(map) => {
                let dict = PyDict::new(py);
                for (key, item) in map {
                    dict.set_item(key, to_py(py, item)?)?;
                }
                dict.into_any()
            }
        })
    })
}

/// A Python function registered on an expression with `register_function`.
pub struct Registered {
    pub name: String,
    pub function: Py<PyAny>,
    /// A valid signature.
    pub signature: Option<String>,
    pub arity: usize,
}

/// Reads the `bindings` argument: `None` or a `dict` of names (without the `$`) to values, after
/// the functions registered on the expression `source`. A callable is a host function; the
/// [`Host`] of the evaluation is returned when there is one.
pub fn bindings<'py>(
    py: Python<'py>,
    value: Option<&Bound<'py, PyAny>>,
    registered: &[Registered],
    source: &Arc<str>,
) -> PyResult<(Bindings, Option<Arc<Host>>)> {
    let mut out = Bindings::new();
    let mut host = None::<Arc<Host>>;
    let mut function = |name: &str, function: &Bound<'_, PyAny>, signature: Option<&str>, arity| {
        let host = host.get_or_insert_with(|| Host::new(source.clone()));
        let source = signature.unwrap_or_default();
        host::function(host, name, function.clone().unbind(), signature, arity)
            .map_err(|e| error(function.py(), &e, source))
    };
    for r in registered {
        let imp = function(
            &r.name,
            r.function.bind(py),
            r.signature.as_deref(),
            r.arity,
        )?;
        out = out.function(r.name.clone(), imp);
    }
    if let Some(value) = value.filter(|v| !v.is_none()) {
        let dict = value
            .cast::<PyDict>()
            .map_err(|_| PyTypeError::new_err("bindings must be a dict"))?;
        for (name, value) in entries(dict)? {
            let name = key(&name)
                .map_err(|_| PyTypeError::new_err("the names of the bindings must be str"))?
                .into_owned();
            if value.is_callable() {
                let imp = function(&name, &value, None, host::arity(&value)?)?;
                out = out.function(name, imp);
            } else {
                let json = to_json(&value, &format!("binding {name}"))?;
                out = out.var(name, json);
            }
        }
    }
    Ok((out, host))
}

/// The evaluation options, as the keyword-only arguments of the `evaluate` methods: `timeout`
/// (seconds), `max_depth`, `max_steps`, `max_string_length`, `max_array_length`,
/// `max_result_size`, `max_backtrack_stack`, `now` and `seed`. Absent or `None`, an option keeps its default.
pub struct OptionArgs<'a, 'py> {
    pub timeout: Option<&'a Bound<'py, PyAny>>,
    pub max_depth: Option<&'a Bound<'py, PyAny>>,
    pub max_steps: Option<&'a Bound<'py, PyAny>>,
    pub max_string_length: Option<&'a Bound<'py, PyAny>>,
    pub max_array_length: Option<&'a Bound<'py, PyAny>>,
    pub max_result_size: Option<&'a Bound<'py, PyAny>>,
    pub max_backtrack_stack: Option<&'a Bound<'py, PyAny>>,
    pub now: Option<&'a Bound<'py, PyAny>>,
    pub seed: Option<&'a Bound<'py, PyAny>>,
}

/// Reads the evaluation options.
pub fn options(args: OptionArgs<'_, '_>) -> PyResult<Options> {
    fn given<'a, 'py>(value: Option<&'a Bound<'py, PyAny>>) -> Option<&'a Bound<'py, PyAny>> {
        value.filter(|value| !value.is_none())
    }
    let count = |name: &str, value: Option<&Bound<'_, PyAny>>| -> PyResult<Option<usize>> {
        let Some(value) = given(value) else {
            return Ok(None);
        };
        whole(name, value).map(Some)
    };
    let mut out = Options::default();
    if let Some(value) = given(args.timeout) {
        let seconds = number(value)
            .ok_or_else(|| PyTypeError::new_err("timeout must be a number of seconds"))?;
        out.timeout = Some(Duration::try_from_secs_f64(seconds).map_err(|_| {
            PyValueError::new_err("timeout must be a non-negative number of seconds")
        })?);
    }
    out.max_depth = count("max_depth", args.max_depth)?;
    out.max_steps = count("max_steps", args.max_steps)?.map(|steps| steps as u64);
    out.max_string_length = count("max_string_length", args.max_string_length)?;
    out.max_array_length = count("max_array_length", args.max_array_length)?;
    out.max_result_size = count("max_result_size", args.max_result_size)?;
    out.max_backtrack_stack = count("max_backtrack_stack", args.max_backtrack_stack)?;
    out.seed = count("seed", args.seed)?.map(|seed| seed as u64);
    if let Some(value) = given(args.now) {
        out.now = Some(now(value)?);
    }
    Ok(out)
}

/// An `int`, not a `bool`, from 0 to the largest `usize`; `what` names it in the exceptions.
pub fn whole(what: &str, value: &Bound<'_, PyAny>) -> PyResult<usize> {
    if value.is_instance_of::<PyBool>() || !value.is_instance_of::<PyInt>() {
        return Err(PyTypeError::new_err(format!("{what} must be an int")));
    }
    value
        .extract()
        .map_err(|_| PyValueError::new_err(format!("{what} must be from 0 to {}", usize::MAX)))
}

/// An `int` or a `float`, not a `bool`; an `int` past the largest `float` is infinite.
fn number(value: &Bound<'_, PyAny>) -> Option<f64> {
    if value.is_instance_of::<PyBool>() {
        None
    } else if value.is_instance_of::<PyInt>() {
        Some(int_to_float(value).unwrap_or(f64::INFINITY))
    } else if value.is_instance_of::<PyFloat>() {
        value.extract().ok()
    } else {
        None
    }
}

/// Reads `now`: milliseconds since the epoch, a `datetime` (through its `timestamp()`) or an
/// ISO 8601 timestamp.
fn now(value: &Bound<'_, PyAny>) -> PyResult<i64> {
    let invalid = || {
        PyValueError::new_err(
            "now must be milliseconds since the epoch, a datetime or an ISO 8601 timestamp",
        )
    };
    let millis = if let Some(n) = number(value) {
        n
    } else if let Ok(text) = value.cast::<PyString>() {
        let expr = jlens_core::Expression::compile("$toMillis($t)").expect("a valid expression");
        // A lone surrogate, which no timestamp holds, is an invalid value.
        let text = text.to_cow().map_err(|_| invalid())?;
        let bindings = Bindings::new().var("t", text.as_ref());
        match expr.evaluate(None, &bindings) {
            Ok(Some(Json::Number(n))) => n.as_f64().ok_or_else(invalid)?,
            _ => return Err(invalid()),
        }
    } else if value.hasattr("timestamp")? {
        value.call_method0("timestamp")?.extract::<f64>()? * 1000.0
    } else {
        return Err(PyTypeError::new_err(
            "now must be milliseconds since the epoch, a datetime or an ISO 8601 timestamp",
        ));
    };
    // Within 8.64e15 ms of 1970, as a JavaScript date, and as in Java.
    let millis = millis.round();
    if !millis.is_finite() || millis.abs() > 8.64e15 {
        return Err(invalid());
    }
    Ok(millis as i64)
}

/// A `JlensError` for `err`, raised by the expression `source`. Its offsets count code points,
/// the unit of Python's `str`.
pub fn error(py: Python<'_>, err: &jlens_core::Error, source: &str) -> PyErr {
    let exception = JlensError::new_err(err.message());
    let instance = exception.value(py);
    let value = match err.value().map(|v| to_py(py, v)).transpose() {
        Ok(value) => value,
        Err(e) => return e,
    };
    let code = PyString::new(py, err.code()).into_any();
    let [position, token, start, end] = place(py, err, source);
    let fields = [
        ("code", Some(code)),
        position,
        start,
        end,
        token,
        ("value", value),
    ];
    for (name, value) in fields {
        if let Err(e) = instance.setattr(name, value) {
            return e;
        }
    }
    exception
}

/// An attribute of a `JlensError`, and its value when it is known.
pub type Field<'py> = (&'static str, Option<Bound<'py, PyAny>>);

/// The place of `err`, an error of the expression `source`, as the attributes `position`,
/// `token`, `start` and `end` of a `JlensError`. Its offsets count code points.
pub fn place<'py>(py: Python<'py>, err: &jlens_core::Error, source: &str) -> [Field<'py>; 4] {
    let offset = |offset: usize| match offset.into_pyobject(py) {
        Ok(offset) => offset.into_any(),
        Err(e) => match e {},
    };
    let span = err.span();
    [
        (
            "position",
            err.position().map(|p| offset(utf16_to_chars(source, p))),
        ),
        (
            "token",
            err.token().map(|t| PyString::new(py, &t).into_any()),
        ),
        (
            "start",
            span.map(|s| offset(bytes_to_chars(source, s.start))),
        ),
        ("end", span.map(|s| offset(bytes_to_chars(source, s.end)))),
    ]
}

/// The offset in code points of an offset in UTF-16 code units.
pub fn utf16_to_chars(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (chars, c) in text.chars().enumerate() {
        if seen >= units {
            return chars;
        }
        seen += c.len_utf16();
    }
    text.chars().count()
}

/// The offset in code points of an offset in bytes.
pub fn bytes_to_chars(text: &str, bytes: usize) -> usize {
    text.char_indices().take_while(|(i, _)| *i < bytes).count()
}

/// Reads the `level` and `limits` arguments of `evaluate_with_audit`. `limits` is a `dict` of
/// the capture limits, named as the fields of `CaptureLimits` (`max_items`, `max_nodes`, ...).
pub fn audit_options(
    level: Option<&str>,
    limits: Option<&Bound<'_, PyDict>>,
) -> PyResult<AuditOptions> {
    let mut out = AuditOptions::default();
    if let Some(level) = level {
        out.level = match level {
            "off" => AuditLevel::Off,
            "decisions" => AuditLevel::Decisions,
            "full" => AuditLevel::Full,
            _ => {
                return Err(PyValueError::new_err(
                    "level must be \"off\", \"decisions\" or \"full\"",
                ));
            }
        };
    }
    // The limits are taken under the lock, so that another thread cannot change the `dict`
    // halfway, and read after it, as `to_json` reads members.
    let limits = limits.map(entries).transpose()?;
    for (name, value) in limits.into_iter().flatten() {
        // A lone surrogate becomes U+FFFD, as in the bindings' names: no limit has that name.
        let name = key(&name)
            .map_err(|_| PyTypeError::new_err("the names of the limits must be str"))?
            .into_owned();
        let value = whole(&format!("limit {name}"), &value)?;
        let limits = &mut out.limits;
        *match name.as_str() {
            "max_items" => &mut limits.max_items,
            "max_string" => &mut limits.max_string,
            "max_depth" => &mut limits.max_depth,
            "max_rejected" => &mut limits.max_rejected,
            "max_nodes" => &mut limits.max_nodes,
            "max_source" => &mut limits.max_source,
            "max_captured" => &mut limits.max_captured,
            _ => {
                return Err(PyValueError::new_err(format!(
                    "unknown capture limit '{name}'"
                )));
            }
        } = value;
    }
    Ok(out)
}

/// The fields of a `JlensError` for `err`, as a `dict`: `code`, `message`, and `position`,
/// `start`, `end`, `token` and `value`, `None` when unknown. Offsets count code points.
pub fn error_dict<'py>(
    py: Python<'py>,
    err: &jlens_core::Error,
    source: &str,
) -> PyResult<Bound<'py, PyDict>> {
    let exception = error(py, err, source);
    let exception = exception.value(py);
    let dict = PyDict::new(py);
    dict.set_item("code", err.code())?;
    dict.set_item("message", err.message())?;
    for name in ["position", "start", "end", "token", "value"] {
        dict.set_item(name, exception.getattr(name)?)?;
    }
    Ok(dict)
}

/// Converts the spans of the nodes of `tree`, an audit of the expression `source`, from bytes to
/// code points.
pub fn audit_spans_to_chars(source: &str, tree: &mut AuditTree) {
    if source.is_ascii() {
        return;
    }
    // The offset of each byte in code points, counted once: an audit has the spans of each node, and
    // counted each from the start, those of 8,000 conditions took ten times what the audit takes.
    let mut chars = Vec::with_capacity(source.len() + 1);
    for (at, c) in source.chars().enumerate() {
        chars.extend(std::iter::repeat_n(at, c.len_utf8()));
    }
    chars.push(chars.last().map_or(0, |at| at + 1));
    let at = |byte: usize| chars[byte.min(source.len())];
    let mut pending: Vec<_> = tree.root.iter_mut().collect();
    while let Some(node) = pending.pop() {
        node.span.start = at(node.span.start);
        node.span.end = at(node.span.end);
        pending.extend(&mut node.children);
    }
}
