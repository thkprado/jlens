//! The input of `evaluate`, read from the Python value one level at a time (ADR 0010, ADR 0014).
//!
//! A `dict` (or a subclass) is read as an object, a `list` or a `tuple` as an array; `str`,
//! `int`, `float`, `bool` and `None` as JSON's values. Anything else, a key that is not a `str`
//! or a cycle stops the evaluation with `U1004`, with the message `json.dumps` would give. A
//! `dict` or `list` is locked while it is read, so that another thread of free-threaded Python
//! cannot change it halfway.
//!
//! No Python code runs under that lock: Python code could change the value being read itself,
//! and on free-threaded Python anything that blocks (a lock, an import) suspends the lock and lets
//! the other threads in. A level's items are told apart by the flags of their types, and their
//! values read by the functions of the built-in types, never by the items' own methods, which a
//! subclass may define (`convert::scalar`): an `int` beyond 64 bits by `int.__float__`, a `str`
//! with a lone surrogate by `str.encode`. Nor does a collection run its finalizers there: since
//! Python 3.12 it runs only between bytecodes, never when an object is allocated. The name of a
//! type in an error message is what `type` tells of it, not the `__name__` that a metaclass can
//! define (`convert::type_name`, 0.40 #63). One case is left, not on free-threaded Python, where
//! the lock is more than the GIL: on Python 3.10 and 3.11, the rare items that allocate Python
//! objects (those two, and error messages) can start a collection.
//!
//! The arrays and objects of a level are written as members of one [`Level`], so that each
//! costs the core one allocation, not two. An array or object nested more than
//! [`MAX_NESTING`] levels deep stops the evaluation with `U1004`, as in the other bindings, so
//! that the chain of levels stays short; it is dropped without recursion all the same.
//!
//! A path step looks its one field up in a `dict` not read whole yet (`read_field`), with the
//! key's `str` taken from [`Keys`] when the expression names it, so that a lookup neither builds
//! a `str` nor hashes it. That lookup can call the `__eq__` of a key that is not a `str`, whose
//! hash collides with the key's; such a `dict` fails when it is read whole. An exception that
//! `__eq__` raises stops the evaluation with `U1004`, and one that is not an `Exception`
//! (`KeyboardInterrupt`), or that its text raises, is raised instead ([`Reading`]). An index into a
//! `list` or a `tuple` not read whole yet reads the items it picks (`length`, `read_item`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use jlens_core::input::{Sink, Source, Sources};
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use pyo3::sync::critical_section::with_critical_section;
use pyo3::types::{PyDict, PyList, PyString, PyTuple};

use crate::convert::{self, MAX_NESTING, Scalar};

/// The fields an expression reads of its input, as interned `str`s, made once per expression.
pub type Keys = HashMap<Box<str>, Py<PyString>, foldhash::fast::RandomState>;

/// The input itself, the only value of its level, and the evaluation's reading.
pub struct PySource<'k, 'py>(pub Bound<'py, PyAny>, pub &'k Reading<'k>);

/// What the reads of one evaluation's input share: the keys of the expression, and the first
/// exception that is not an `Exception` a read raised, which the evaluation raises whatever its
/// result, as it does a host function's.
pub struct Reading<'k> {
    keys: &'k Keys,
    fatal: RefCell<Option<PyErr>>,
}

impl<'k> Reading<'k> {
    /// The reading of an input by an expression whose keys are `keys`.
    pub fn new(keys: &'k Keys) -> Self {
        Reading {
            keys,
            fatal: RefCell::default(),
        }
    }

    /// The first exception that is not an `Exception` a read raised, if any.
    pub fn fatal(&self) -> Option<PyErr> {
        self.fatal.take()
    }

    /// Whether a read kept an exception that is not an `Exception`.
    pub fn has_fatal(&self) -> bool {
        self.fatal.borrow().is_some()
    }

    /// The message of `err`, raised by Python code a read ran, which stops the evaluation
    /// with `U1004`; one that is not an `Exception` is kept, to be raised, and none of its code
    /// runs. One raised as the text of `err` is read takes its place. PyO3's own text of an
    /// exception lost it, and panicked on a type whose name it could not read (0.40 #63).
    fn failed(&self, py: Python<'_>, err: PyErr) -> String {
        let value = err.value(py);
        let mut message = convert::type_name(value);
        let fatal = if err.is_instance_of::<PyException>(py) {
            match convert::text_read(py, value.str().map(Bound::into_any)) {
                Ok(text) => {
                    if let Some(text) = text.filter(|text| !text.is_empty()) {
                        message.push_str(": ");
                        message.push_str(&text);
                    }
                    return message;
                }
                Err(fatal) => fatal,
            }
        } else {
            err
        };
        self.fatal.borrow_mut().get_or_insert(fatal);
        message
    }
}

/// A level that holds arrays or objects: its value, the chain of its ancestors, to detect cycles
/// as `json.dumps` does, and its arrays and objects, the members the core reads.
struct Level<'k, 'py> {
    /// The array or object; none for the level of the input.
    value: Option<Bound<'py, PyAny>>,
    reading: &'k Reading<'k>,
    /// The level whose member `value` is.
    up: Option<Rc<Level<'k, 'py>>>,
    /// How many arrays and objects hold the members, themselves included.
    depth: usize,
    /// The first member, the level made for it, and the others: a level holding one array or
    /// object allocates nothing more.
    first: Bound<'py, PyAny>,
    others: RefCell<Vec<Bound<'py, PyAny>>>,
    /// This level, so that its members' levels can point to it.
    this: Weak<Level<'k, 'py>>,
}

impl<'k, 'py> Level<'k, 'py> {
    /// Calls `f` with the member at `index`.
    fn with<R>(&self, index: u32, f: impl FnOnce(&Bound<'py, PyAny>) -> R) -> R {
        match index.checked_sub(1) {
            None => f(&self.first),
            Some(i) => f(&self.others.borrow()[i as usize]),
        }
    }

    /// A writer of the values of `member`, one level deeper; an error for a member nested
    /// more than [`MAX_NESTING`] levels deep, whose values are not read, as in the C API.
    fn writer<'l>(
        &'l self,
        member: &'l Bound<'py, PyAny>,
        this: Option<&'l Rc<Self>>,
    ) -> Result<Writer<'l, 'k, 'py>, String> {
        match self.depth <= MAX_NESTING {
            true => Ok(Writer::new(
                self.reading,
                Some(member),
                this,
                self.depth + 1,
            )),
            false => Err(format!("it is nested more than {MAX_NESTING} levels deep")),
        }
    }
}

impl Drop for Level<'_, '_> {
    /// Drops the levels above that only this one holds in a loop, not one inside the other.
    fn drop(&mut self) {
        let mut up = self.up.take();
        while let Some(level) = up {
            up = match Rc::try_unwrap(level) {
                Ok(mut level) => level.up.take(),
                Err(_) => None,
            };
        }
    }
}

/// Writes the values of a level being read, `value` (none for the input), a member of `up`.
struct Writer<'l, 'k, 'py> {
    reading: &'k Reading<'k>,
    value: Option<&'l Bound<'py, PyAny>>,
    up: Option<&'l Rc<Level<'k, 'py>>>,
    /// The level of the arrays and objects written, made when the first one is met.
    level: Option<Rc<Level<'k, 'py>>>,
    /// The depth of the arrays and objects written.
    depth: usize,
}

impl<'l, 'k, 'py> Writer<'l, 'k, 'py> {
    fn new(
        reading: &'k Reading<'k>,
        value: Option<&'l Bound<'py, PyAny>>,
        up: Option<&'l Rc<Level<'k, 'py>>>,
        depth: usize,
    ) -> Self {
        Writer {
            reading,
            value,
            up,
            level: None,
            depth,
        }
    }

    /// Writes `item`, a value of the level.
    fn put<'a>(&mut self, sink: &mut Sink<'_, 'a>, item: &Bound<'py, PyAny>) -> Result<(), String>
    where
        'k: 'a,
        'py: 'a,
    {
        match convert::scalar(item)? {
            Some(Scalar::Null) => sink.null(),
            Some(Scalar::Bool(b)) => sink.bool(b),
            Some(Scalar::Int(n)) => sink.number(n as f64),
            Some(Scalar::Float(n)) => sink.number(n),
            Some(Scalar::String(s)) => sink.string(&s),
            None => {
                let mut up = self.up.map(|up| &**up);
                let mut ancestor = self.value;
                while let Some(value) = ancestor {
                    if value.is(item) {
                        return Err(convert::CIRCULAR.into());
                    }
                    ancestor = up.and_then(|level| level.value.as_ref());
                    up = up.and_then(|level| level.up.as_deref());
                }
                let mut made = false;
                let level = self.level.get_or_insert_with(|| {
                    made = true;
                    Rc::new_cyclic(|this| Level {
                        value: self.value.cloned(),
                        reading: self.reading,
                        up: self.up.cloned(),
                        depth: self.depth,
                        first: item.clone(),
                        others: RefCell::default(),
                        this: this.clone(),
                    })
                });
                let index = match made {
                    true => 0,
                    false => {
                        let mut others = level.others.borrow_mut();
                        others.push(item.clone());
                        u32::try_from(others.len())
                            .map_err(|_| "too many lists and dicts in one level".to_owned())?
                    }
                };
                if item.is_exact_instance_of::<PyDict>() || item.is_instance_of::<PyDict>() {
                    sink.object_of(level, index);
                } else {
                    sink.array_of(level, index);
                }
            }
        }
        Ok(())
    }

    /// Writes the items of the array, or the fields of the object, `value`.
    fn read<'a>(mut self, value: &Bound<'py, PyAny>, sink: &mut Sink<'_, 'a>) -> Result<(), String>
    where
        'k: 'a,
        'py: 'a,
    {
        if let Ok(dict) = value.cast::<PyDict>() {
            with_critical_section(value, || {
                sink.reserve(dict.len());
                for (key, item) in dict.iter() {
                    sink.key(&convert::key(&key)?);
                    self.put(sink, &item)?;
                }
                Ok(())
            })
        } else if let Ok(list) = value.cast::<PyList>() {
            with_critical_section(value, || {
                let len = list.len();
                sink.reserve(len);
                for i in 0..len {
                    let item = list.get_item(i).map_err(|e| e.to_string())?;
                    self.put(sink, &item)?;
                }
                Ok(())
            })
        } else {
            let tuple = value.cast::<PyTuple>().map_err(|e| e.to_string())?;
            sink.reserve(tuple.len());
            for item in tuple.iter() {
                self.put(sink, &item)?;
            }
            Ok(())
        }
    }
}

impl<'k, 'py, 'a> Source<'a> for PySource<'k, 'py>
where
    'k: 'a,
    'py: 'a,
{
    fn read(&self, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        Writer::new(self.1, None, None, 1).put(sink, &self.0)
    }
}

impl<'k, 'py, 'a> Sources<'a> for Level<'k, 'py>
where
    'k: 'a,
    'py: 'a,
{
    fn read(&self, index: u32, sink: &mut Sink<'_, 'a>) -> Result<(), String> {
        let this = self.this.upgrade();
        self.with(index, |member| {
            self.writer(member, this.as_ref())?.read(member, sink)
        })
    }

    fn read_field(&self, index: u32, key: &str, sink: &mut Sink<'_, 'a>) -> Result<bool, String> {
        self.with(index, |member| {
            let Ok(dict) = member.cast::<PyDict>() else {
                return Ok(false);
            };
            // Before the lookup: a `dict` nested too deep fails, a missing key included, as
            // its level read whole would (0.40 #31).
            let this = self.this.upgrade();
            let mut writer = self.writer(member, this.as_ref())?;
            let item = match self.reading.keys.get(key) {
                Some(key) => dict.get_item(key.bind(member.py())),
                None => dict.get_item(key),
            };
            if let Some(item) = item.map_err(|e| self.reading.failed(member.py(), e))? {
                writer.put(sink, &item)?;
            }
            Ok(true)
        })
    }

    fn length(&self, index: u32) -> Option<usize> {
        // Nested too deep, the length is not told: the level is read whole, and fails.
        if self.depth > MAX_NESTING {
            return None;
        }
        self.with(index, |member| {
            if let Ok(list) = member.cast::<PyList>() {
                Some(list.len())
            } else {
                member.cast::<PyTuple>().ok().map(|tuple| tuple.len())
            }
        })
    }

    fn read_item(&self, index: u32, item: usize, sink: &mut Sink<'_, 'a>) -> Result<bool, String> {
        self.with(index, |member| {
            let this = self.this.upgrade();
            let mut writer = self.writer(member, this.as_ref())?;
            if let Ok(list) = member.cast::<PyList>() {
                // Code that ran since the length was read may have made the list shorter: an
                // item past its end is undefined.
                with_critical_section(member, || match list.get_item(item) {
                    Ok(item) => writer.put(sink, &item),
                    Err(_) => Ok(()),
                })?;
            } else if let Ok(tuple) = member.cast::<PyTuple>() {
                writer.put(sink, &tuple.get_item(item).map_err(|e| e.to_string())?)?;
            } else {
                return Ok(false);
            }
            Ok(true)
        })
    }
}
