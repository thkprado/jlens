# Python

The Python package `jlens` runs the jlens engine in CPython, through native extension modules
built with [PyO3](https://pyo3.rs/) ([ADR 0014](../adr/0014-python-package.md)). It covers
evaluation, host functions written in Python, and audit trees with their explanations. Its API
is the one of the [WebAssembly package](wasm.md), in Python's style: `snake_case` names, keyword
options, a timeout in seconds, and offsets counted in code points.

```sh
pip install jlens
```

The package is in beta until jlens 1.0: its API may still change in a minor release, as the
[changelog](https://github.com/thkprado/jlens/blob/main/CHANGELOG.md) will say. The
[installation page](../getting-started/installation.md#python) lists the platforms it has wheels
for.

The snippets in this chapter come from the scripts in `crates/jlens-python/tests/guide/`, which
the package's tests run.

## Compile once, evaluate many times

```python
{{#include ../../../crates/jlens-python/tests/guide/quick_start.py}}
```

An `Expression` is compiled once and evaluated any number of times, from any thread. Compiling
raises a `JlensError` on syntax errors.

```python
expr = Expression(source)                       # compile once
expr.evaluate(input, bindings, **options)        # Python values in, Python values out
expr.evaluate_json(text, bindings, **options)    # JSON text in, JSON text out
expr.evaluate_document(document, bindings, **options)
expr.source                                      # the source text
```

- **`input`** is the input document: `dict`, `list`, `tuple`, `str`, `int`, `float`, `bool` or
  `None`, nested in any way. `None`, or no argument, means there is no input document, so `$` is
  undefined. See [how the input is read](#how-the-input-is-read).
- **`bindings`** is a `dict` of variables and functions: `{"limit": 10}` makes `$limit`
  available, and a callable becomes a [host function](#host-functions).
- **`options`** are keyword arguments: the [limits](#limits) and the clock and seed that make an
  evaluation reproducible.
- **The result** is a plain Python value: `dict`, `list`, `str`, `int`, `float`, `bool` or
  `None`. A number that is integral and below 10<sup>21</sup> in magnitude becomes an `int`, as
  `json.loads` would read it from jsonata-js's output; other numbers become a `float`.

### Undefined and null

JSONata tells an undefined result (the expression produced nothing) from `null`. `evaluate`
returns `None` for both:

```python
{{#include ../../../crates/jlens-python/tests/guide/undefined.py}}
```

`evaluate_json` keeps them apart: it returns `None` for an undefined result, and the text
`"null"` for `null`.

### Options

```python
{{#include ../../../crates/jlens-python/tests/guide/options.py:options}}
```

- `timeout` (seconds, a `float`) stops the evaluation with `D1012`.
- `max_steps` (an `int`) stops it with `U1006` once it has taken that many steps, the same on
  every machine; see [limits](#limits).
- `max_depth`, `max_string_length`, `max_array_length`, `max_result_size` and
  `max_backtrack_stack` bound the evaluation; see [limits](#limits).
- `now` fixes `$now()` and `$millis()`: milliseconds since the epoch, a `datetime`, or an
  ISO 8601 timestamp, within 8.64e15 ms of 1970, as a JavaScript date (a `ValueError`
  otherwise). A `datetime` without a time zone is local time, as its `timestamp()` reads it.
- `seed` (an `int`) fixes `$random()` and `$shuffle()`.

An unknown option raises a `TypeError`, and a value out of range a `ValueError`.

## How the input is read

`evaluate` reads its input during the evaluation, one `dict` or `list` at a time, when the
expression first reaches it, as the WebAssembly package does
([ADR 0010](../adr/0010-lazy-input.md)). A path such as `customer.name` reads two small dictionaries, however large the rest of the
document is.

| Python | JSONata |
|---|---|
| `dict` and its subclasses, with `str` keys | object, in the order of the keys, an `OrderedDict` in its own, which `move_to_end` changes; a subclass is read by what it holds, without calling its own methods (`items`, `__getitem__`) |
| `list`, `tuple` | array |
| `str` and its subclasses | string |
| `int`, `float` and their subclasses (an `IntEnum`, say) | number; NaN and the infinities become `null`, as in JSON; an `int` beyond 2<sup>53</sup> the nearest number, as in jsonata-js, and one beyond the largest `float` an invalid value, as `1e400` in JSON text; a subclass is read by its value, without calling its own methods (`__float__`) |
| `bool` | boolean |
| `None` | `null` |

Anything else, such as a `set`, a `date`, a key that is not a `str`, or a cycle, has no JSON
form. Two consequences follow from reading the input as the expression goes:

- **Errors appear when their part is read.** A value that cannot be read stops the evaluation
  with `U1004`, with the message `json.dumps` would give, when the expression reads it. A path
  step reads one field of a dictionary, and an index (`items[0]`, `items[$i]`) the items of a
  list it picks; other operations (`*`, `$keys`, returning the dictionary) read the whole
  dictionary or list, and a key that is not a `str` fails then. A path step looks its field up
  in the dictionary, so it also finds a key that is not a `str` but equals one (its `__hash__`
  and `__eq__` those of the `str`), which fails when the dictionary is read whole. What the
  key's own code raises, its `__eq__` say, fails the read too, and is the `__cause__` of the error.
  An expression that never reaches the value succeeds (below).
- **The input must not change during the evaluation.** A [host function](#host-functions), or
  another thread, that modifies the input can change what the rest of the evaluation reads. In
  free-threaded Python, that gives a result mixing both states, or `U1004`, never a crash. Copy
  the input first if something must modify it.

```python
{{#include ../../../crates/jlens-python/tests/guide/input.py:input}}
```

Evaluations never modify their input. A lone surrogate in a `str`, which UTF-8 cannot hold,
becomes U+FFFD, in a key too: `` `�` `` reads the field `"\ud800"`, and of two keys that
become the same, the last one's value is read.

### JSON text

`evaluate_json` takes the input as JSON text and returns the result as JSON text. For a document
you already have as text, such as an HTTP response body, it avoids building Python objects only
to read them. While it parses, it skips the fields the expression does not
[read](#the-fields-an-expression-reads), checking them as JSON syntax only:

```python
{{#include ../../../crates/jlens-python/tests/guide/json_text.py}}
```

Invalid JSON raises a `ValueError`.

### Reusing a document

`evaluate` reads the parts of the input that the expression reaches, on every call. To evaluate
several expressions against one document (a set of rules, say), or one expression several
times, convert the document once:

```python
{{#include ../../../crates/jlens-python/tests/guide/document.py:document}}
```

Building a `Document` converts the whole value at once, with the rules above, and raises a
`ValueError` or a `TypeError` for what it cannot convert. Evaluations never modify a document.

A document holds memory outside Python's objects, which `sys.getsizeof` and `tracemalloc` do not
see: its source (the JSON text, or the JSON a Python value was converted to) and its conversion
on each thread that keeps one ([Threads](#threads)). `memory_size()` gives those bytes, as asked
of the allocator, which rounds them up, the conversion counted as it was made.
`jlens.native_memory()` gives what the package holds in all, now and at its peak: the memory its
allocator, mimalloc, has committed, which costs the evaluations nothing to count. It starts at 1.5
to 3 MiB and follows what the package holds, with what it freed in the last four seconds; the
[Java guide](java.md#measuring-it) tells when the allocator gives that back, and what Linux's large
pages change. An application that keeps many documents sizes a budget with them, as the same
section shows.

```python
{{#include ../../../crates/jlens-python/tests/guide/document.py:memory}}
```

What the documents hold together can be limited for the process, with
`jlens.set_documents_memory_limit(bytes)`: the source of each, and each thread's conversion of
each, counted by the conversion before it allocates (the JSON a Python value converts to is
counted once made). A document that finds no room under the limit is not made, and an evaluation
whose thread's conversion finds none fails: both raise a `JlensError` with the code `U1001` and
the token `documents`, which tells this limit from the others, on the thread that asked, holding
nothing of it, while the other documents and evaluations go on. A source's bytes are given back
when its document is gone, a conversion's when its thread drops it;
`jlens.documents_memory_held()` says what they hold now. There is no limit until one is set.

```python
{{#include ../../../crates/jlens-python/tests/guide/document.py:limit}}
```

Before the limit refuses, conversions that no evaluation uses make room. The thread drops its own
first, those used the longest ago before the others; then the other threads drop theirs, each as
its next call into jlens begins or ends, while the first waits: 50 ms while nothing changes, a
second at most. A thread converts a document again when it next evaluates against it, so that a
limit with room for the conversions in use alone works, and costs the time of converting.

**A thread gives back its conversions of the documents that are gone** as it makes a document,
evaluates against one, or ends. `evaluate` and `evaluate_json` give back only what another thread waits
for, as above, and an idle thread nothing. They count all the same: while a pool is idle, the limit may
refuse a document though no other is left. So shut the pool down once its work is done, or have each of
its threads make a small document, as `jlens.Document.from_json("0")` does. Making a document from JSON
text converts it on the thread that makes it, so one that only makes documents for others to use, such as
the loader of a cache, had better end once it has.

The limit complements an application's own budget, which knows a document's size before it
reads it: it turns an underestimate into an exception where the process would have ended. The
[Java guide](java.md#a-limit-on-the-documents) tells how to size it: a conversion took up to 4.2
times its compact text whole and 1.8 times cut in an application's measure, one more for each
further thread, and the allocator holds 10 to 18% beyond the count.

## Threads

`Expression` and `Document` objects can be shared between threads. `evaluate_json`,
`evaluate_document` and `evaluate_with_audit` let other Python threads run while they evaluate:
they release the GIL, and attach again only to call a host function written in Python.
`evaluate_with_audit` converts its input before and its audit after. `evaluate` reads Python
objects as it goes, so it holds the GIL throughout.

```python
{{#include ../../../crates/jlens-python/tests/guide/threads.py}}
```

The package supports free-threaded Python (3.14t and later), where the threads of a pool
evaluate in parallel. A `Document` used by several threads is converted once more on each
thread, the first time that thread evaluates against it.

On Linux distributions built on musl, such as Alpine, give threads a larger stack before you
create them, if they evaluate expressions that call Python code, such as a host function:

```python
{{#include ../../../crates/jlens-python/tests/guide/musl_threads.py:musl_threads}}
```

musl starts threads with a 128 KiB stack, so jlens evaluates on a larger stack of its own.
CPython 3.14 and later cannot ask musl where a thread's stack ends: they assume it is 4 MB long.
When the stack jlens allocated happens to lie at that assumed end, the Python code called from
it raises `RecursionError` or aborts the process (`Unrecoverable stack overflow`). This is rare,
depends on where memory is mapped, and does not affect the main thread, whose stack is larger.
With a stack larger than 4 MB, a thread evaluates on its own stack.

## Host functions

Python callables, in the bindings or registered on an expression, are called from the expression
like built-in functions:

```python
{{#include ../../../crates/jlens-python/tests/guide/host_functions.py:host_functions}}
```

- **Arguments and the result** are converted like the input. `None` stands for undefined, in
  both directions: a missing argument arrives as `None`, and a function that returns `None`
  gives an undefined result. A function argument arrives as a `jlens.Function`
  ([below](#functions-as-arguments)).
- **A signature** (`register_function`'s third argument) checks the arguments before each call,
  with the errors of the built-in functions (`T0410`, `T0412`). A parameter with `-` receives the
  context value when the argument is missing: `<n-:n>` makes `price.$double()` work. An invalid
  signature raises a `JlensError`.
- **The number of positional parameters** before the first with a default value tells
  higher-order functions how many arguments to pass: `$map` passes the index only to functions
  with two or more. A callable whose signature `inspect` cannot read counts as having none;
  an exception that is not an `Exception`, such as `KeyboardInterrupt`, is raised.
- **Any callable** works: a function, a lambda, a method, a class, or a built-in such as `len`.
- **Asynchronous functions are not supported.** A function that returns an awaitable, as
  `inspect.isawaitable` tells by its type (a coroutine, a `Future`), fails with `U1002`; a
  coroutine is closed first, so that Python does not warn that it was never awaited. Fetch what
  the expression needs before evaluating it.
- **Precedence:** a function in the bindings replaces a registered function of the same name,
  and both replace a built-in function.

**The arguments are converted at each call**, into new Python objects, a list bound to a
variable (`$prefixes`) as well as one the expression builds. A large constant argument pays that
at every call: on an Apple M1, a list of 3,737 prefixes takes about 0.07 ms a call to convert, so
testing 1,410 codes against it through a host function takes 103 ms before it compares any.
Written in JSONata, with the list bound once, the whole test takes 7 ms:

```python
{{#include ../../../crates/jlens-python/tests/guide/host_functions.py:constant_list}}
```

A host function that holds the list itself, rather than receiving it, avoids the conversion too.

### Exceptions

An exception raised by a host function is raised again by the evaluation as is, the same
object, with `position` and `token` attributes added when it has none:

```python
{{#include ../../../crates/jlens-python/tests/guide/host_exceptions.py:host_exceptions}}
```

`evaluate_with_audit` reports it in its `error`, with its `code` attribute (or the name of its
type) and its text. Inside `$eval`, it becomes the error of `$eval` (`D3121`).

An exception that is not an `Exception`, such as `KeyboardInterrupt` or `SystemExit`, ends the
evaluation: every method raises the first one, `evaluate_with_audit` too, even inside `$eval` or
when a host function caught it, and no host function is called after it. Unless a host function
caught it or `$eval` wrapped it, it has the `position` and `token` of the call, which are set
without running its code; one that its class gives is left. One raised while jlens reads the
`code` or the text of an `Exception` takes that exception's place, and so does one raised by the
`__eq__` of a key of `evaluate`'s input, instead of `U1004`.

### Functions as arguments

A host function can call a JSONata function it receives, such as a step to retry or a fallback:
a lambda, a built-in function, a partial application, a chain or another host function. It
arrives as a `jlens.Function`:

```python
{{#include ../../../crates/jlens-python/tests/guide/functions_as_arguments.py:functions_as_arguments}}
```

- **The call is part of the evaluation**, as when `$map` calls its function. The context value
  is `null`, and a lambda keeps the variables of its definition. The call counts as a level of
  depth, so a recursion through a host function ends with `D1011`; it checks the timeout; its
  result is limited by `max_result_size`.
- **Arguments and the result** are converted as for a host function. Its `arity` attribute is
  the number of parameters the function declares.
- **Errors are raised** as a `JlensError` with their codes, or as the exception a host function
  raised. The host function can catch them, or let them through, which ends the evaluation with
  that error, the same object. One that has no place, as that of a function called with arguments
  that its signature refuses, gets the place of the host function's call. One raised again later
  is the error it was while it is among the last eight, and an exception of the host function's
  own after that.
- **It is valid until the host function returns.** Called later, or from another thread, it
  raises a `JlensError` with code `U1005`, before it converts its arguments.

## Errors

Errors are `jlens.JlensError` exceptions, a subclass of `Exception`. They carry the JSONata error
fields; every offset counts code points, the unit of `str`, so `source[error.start:error.end]`
is the part of the source the error is about:

```python
{{#include ../../../crates/jlens-python/tests/guide/errors.py:errors}}
```

Evaluation errors carry `value` too, when there is one (for `T2001`, the value that is not a
number):

```python
{{#include ../../../crates/jlens-python/tests/guide/errors.py:error_value}}
```

`str(error)` is the message. Match on `code`, never on the message. Arguments of the wrong type,
such as bindings that are not a `dict`, raise a `TypeError` instead, and a value that cannot be
converted, such as a cyclic binding or invalid JSON text, a `ValueError`. The
[error reference](../language/errors.md) lists every code.

## The fields an expression reads

`reads` tells which fields of its input and of each binding an expression may read, without
evaluating it ([ADR 0016](../adr/0016-fields-read.md)): an application can fetch only those from
a database, or know which rules depend on a field. `union_reads` combines the answers of several
expressions.

```python
{{#include ../../../crates/jlens-python/tests/guide/reads.py:reads}}
```

- **The answer is an upper bound.** `True` reads the value whole; a `dict` reads only the fields
  it lists, of an object, or of each item of a list; an empty `dict` needs the value but none of
  its fields, as `$count` does. On its input and bindings cut down that way, an expression gives
  the same result, or fails with the same error code. Where the analysis cannot follow a value,
  under `*` or `**`, in a constructed object or in the result, it reads the value whole.
- **Pass the bindings** the expression will be evaluated with. A Python function does not
  receive the context of its call, so a call to one in the bindings, or registered on the
  expression, reads only its arguments, and the context a `-` parameter may take. Those are then all
  the functions there are: any other variable is a value, wherever the expression puts it. Without
  the bindings, a call to a function the analysis does not know may read its context, the whole
  input at the top of an expression, and so may a call of a function of the expression's that may
  reach one: `($by := {'net': $net}; ($by.net)(price))`. `evaluate_json` knows the bindings, and
  skips the fields that `reads(bindings)` leaves out.
- **`"everyBinding": True`** says the expression may read any binding whole, as `$eval` can:
  keep them all. The keys are those of the JSON form, which the other packages and the CLI share.
- **A binding named after a built-in function** shadows it during the evaluation, but the
  analysis takes the name as the built-in's: such an application cannot cut its input by it.
  `evaluate_json` checks this itself, and then parses the input whole.
- **A name the expression binds itself may be among the bindings**, as a read of it may come
  before it is bound: with no orders, the path of `orders.items@$o{$o.id: $count($)}` ends before
  the step that binds `$o`, and its group runs once, for no item, with the variable `o` of the
  bindings. `"locals"` lists such names: labels, and variables assigned in a branch, or after a
  function that reads them. An application that has no variable of that name can ignore it.

`Document.from_json(text, read)` parses JSON text cut by a `Read`, the `"input"` of `reads()` or
of `union_reads()`. It skips the fields the `Read` leaves out, which on a wide document is
several times faster ([Performance](../architecture/performance.md)), and the document serves
each expression that went into the union as the whole one would:

```python
{{#include ../../../crates/jlens-python/tests/guide/reads.py:document}}
```

The fields skipped are checked as JSON syntax only: a number too large for a float, which a full
parse rejects, passes there.

`union_read` unites `Read`s of one value: what an application keeps, or fetches, of a value that
is the input of some expressions and a binding of others:

```python
{{#include ../../../crates/jlens-python/tests/guide/reads.py:read_union}}
```

## The functions an expression names

An application that lets its users write expressions may allow only some built-in functions.
`builtins()` gives those an expression names, without the `$`, sorted, and its reads the
variables it takes from the application: their bindings, without the `"locals"`, which
[are its own](#the-fields-an-expression-reads). An expression that names others can be refused
before it runs.

```python
{{#include ../../../crates/jlens-python/tests/guide/builtins.py:builtins}}
```

The check suits an application that gives only the variables its users may name. One that gives
others too, or host functions they may not call, refuses those names wherever the bindings of the
reads have them, among the `"locals"` too: with no orders, `orders.items@$secret{"k": $secret}`
reads the application's `$secret`.

A name counts wherever it is a variable, called or not (`$map(xs, $string)` names `string`), and
where a variable of the expression's, or a binding, of the same name takes the built-in's place.
`$eval` evaluates a string, whose names are known only then: an expression that names `eval` may
call any built-in. An application that allows it refuses the others at evaluation too, with a host
function of each one's name in the bindings, which takes the built-in's place in the string as in
the expression: its exception comes back as a `JlensError` with code `D3121`, as every error of
the string's does. Leave `$clone` alone, as every transform copies with it. The
[Rust guide](crate.md#the-functions-an-expression-names) says more.

## Explaining results

`evaluate_with_audit` evaluates and records how the result was reached; see the
[audit guide](audit.md). Evaluation errors are reported in the result, not raised:

```python
{{#include ../../../crates/jlens-python/tests/guide/audit.py}}
```

The options are those of `evaluate`, plus two more:
- `level` is `"off"`, `"decisions"` (the default) or `"full"`.
- `limits` sets the capture limits: `max_items`, `max_string`, `max_depth`, `max_rejected`,
  `max_nodes`, `max_source` and `max_captured`.

The result is a `dict` (typed as `jlens.AuditResult`) with `result`, `error`, `audit`,
`explanation` and `explanation_text`. `audit` is the audit tree in the JSON format of
`jlens eval --audit json`, with its camelCase field names, and its spans count code points.
`explanation["lines"]` holds structured lines (`depth`, `passed`, `text`, `message`, `node`) for
rendering in a user interface. The input is converted whole first, as for a `Document`.

## Limits

| Limit | Default | Error |
|---|---|---|
| Evaluation depth (`max_depth`) | 50,000 | `D1011` |
| Evaluation time (`timeout`, seconds) | none | `D1012` |
| Evaluation steps (`max_steps`) | none | `U1006` |
| Length of a string built (`max_string_length`, bytes of UTF-8) | 256 MiB | `U1001` |
| Items of an array built (`max_array_length`) | 16,777,216 | `U1001` |
| Size of the result as JSON text (`max_result_size`, bytes) | 256 MiB | `U1001` |
| Entries of a regular expression's backtrack stack (`max_backtrack_stack`) | 7,864,320 | `U1001` |
| Expression nesting | 1,000 levels | `U1001` |
| Nesting of arrays and objects in a value that is returned, compared, serialized or searched by `**` | 1,000 levels | `U1001` |
| Nesting of dictionaries and lists in the input `evaluate` reads | 1,000 levels | `U1004` |

The size of the result counts a value each time it appears, as the JSON text does, and also
limits the arguments passed to a host function. The stack grows as needed, so the depth limit is
that of the native targets; see the [evaluator chapter](../architecture/evaluator.md#guardrails).
There is no cancellation from another thread: use `timeout` or `max_steps`.

A timeout reads the clock, so the same evaluation can pass on one machine and fail on another. It
does not stop a function of yours while it runs: the evaluation stops when that returns.
`max_steps` does not depend on the machine: each node evaluated is a step, and so is each
function a built-in or a host function calls back, each 1,024 steps of compiling or matching a
regular expression, and each 1,024 values a walk over arrays and objects visits. The same expression, input and options take the same steps on every
machine, in WebAssembly too, whichever `evaluate` method reads the input, and fail with `U1006`
once the budget is spent; the error's `value` is the limit. The header of an audit reports the
steps an evaluation took (`result["audit"]["header"]["steps"]`), to set a budget from. See
[ADR 0018](../adr/0018-step-limit.md). The
[performance chapter](../architecture/performance.md#python-against-the-other-implementations)
compares the package's speed and its behaviour at these limits with the other JSONata packages
for Python.

## Typing

The package ships type stubs and `py.typed`. `Expression`, `Document`, `Function` and
`JlensError` are typed, and so are the values `evaluate_with_audit` takes and returns:
`AuditResult`, `ErrorInfo` and `CaptureLimits`, which are `TypedDict`s, and those `reads`,
`union_reads` and `union_read` return: `Reads`, a `TypedDict`, and `Read`. Results of `evaluate`
are `Any`.

## What the package leaves out

The language service and schema inference are not in the Python package: editors reach them
through the [language server](editors.md), and `jlens schema infer` infers a schema from the
command line. They can be added when a Python application asks for them.

## Building from source

The source distribution builds on any platform with Rust 1.88 or later; pip builds it when no
wheel fits, such as for free-threaded Python 3.14. From a checkout, with
[uv](https://docs.astral.sh/uv/) and the versions of [maturin](https://www.maturin.rs/) and
pytest that the project's CI uses:

```sh
cd crates/jlens-python
uv sync --locked --only-group dev        # maturin and pytest, in .venv
uv run --no-sync maturin develop         # builds the package into it
uv run --no-sync python -m pytest -p no:cacheprovider tests
```
