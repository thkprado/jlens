# 0014 — The Python package: PyO3 bindings that mirror the WebAssembly package

**Status:** Accepted

## Context

JSONata in Python has three implementations, checked on 2026-10-15: `jsonata-python` 0.7.1, a
port in pure Python; `jsonata` 0.2.5, a wrapper of jsonata-js; and `jsonata-rs` 0.1.4, a young
Rust port of jsonata-java. jlens would bring its conformance, audits and speed to Python, where
data pipelines and rules live. The package has to answer seven questions: which binding, where
its code lives and under which names, which API, how a Python value is read, how threads share
what the package returns, which interpreters its wheels serve, and what it leaves out.

**The binding.** PyO3 is the binding of Rust to CPython, and maturin builds its wheels. Both
are what other Rust packages on PyPI use (`pydantic-core`, `orjson`, `polars`). The workspace
forbids `unsafe_code`, and PyO3's macros expand to code that calls CPython's C API. A spike
(PyO3 0.30.1, maturin 1.15.0, Rust 1.99, Windows x86-64) answered that question: a module with
`#[pyclass]`, `#[pymethods]` and `#[pymodule]` compiles under `unsafe_code = "forbid"` with no
warning, and an `unsafe` block written in the crate is still refused. The unsafe code is inside
PyO3, as it is inside `wasm-bindgen` for the WebAssembly package.

**Reading a Python value.** The WebAssembly package reads its input one level at a time through
`Source` (ADR 0010). The spike read Python values the same way (a `dict` as an object, a `list`
or `tuple` as an array, cycles detected through the chain of parents) and compared it with the
other ways to give jlens a document. Microseconds per evaluation, best of five, Python 3.14.8,
release build, on a document of items with five fields each (`id`, `name`, `price`, a list of
tags, a nested object):

| Expression | Python values, one level at a time | `json.dumps`, then the JSON text | Parsed JSON, read lazily | `Document` |
|---|---:|---:|---:|---:|
| 1,000 items (106 KB of JSON) | | | | |
| `items[0].name` | 222 | 3,872 | 62 | 4.1 |
| `$count(items)` | 216 | 3,608 | 1.3 | 0.9 |
| `$sum(items.price)` | 1,770 | 4,595 | 551 | 37 |
| `items[price > 98].id` | 1,842 | 4,603 | 654 | 135 |
| `$` | 6,429 | 6,079 | 2,103 | 2,352 |
| 100,000 items (11 MB of JSON) | | | | |
| `items[0].name` | 36,199 | 450,707 | 9,961 | 2,480 |
| `$sum(items.price)` | 235,319 | 539,915 | 90,994 | 13,225 |
| `$` | 846,609 | 847,078 | 359,145 | 381,154 |

`json.dumps` alone takes 1,604 µs on 1,000 items and 213,087 µs on 100,000. Reading levels is
2 to 17 times faster than the round trip through JSON text when the expression reads part of
the document, and costs about the same (6% more at worst) when it reads all of it, since
`json.dumps` visits every value too. Unlike the WebAssembly package, no level is worth reading
whole through JSON text. A result converted straight into Python objects costs 15% less than a
result written as JSON text and read back with `json.loads` (6,079 against 7,133 µs for `$` on
1,000 items).

Python values have no JSON form for everything. The spike stopped the evaluation with `U1004`,
the error of a level that cannot be read, for a cycle (`Circular reference detected`, as
`json.dumps` says), a `set`, a `date` or a key that is not a `str`, with `json.dumps`'s message.
An `int` beyond 2^53 becomes the nearest number, as in jsonata-js. NaN and the infinities become
`null`, as the WebAssembly package does with `JSON.stringify`.

**Threads.** `jlens_core::Expression` is `Send` and `Sync`. `jlens_core::Document` holds
`Rc`s and is neither. A PyO3 class that is not `Send` is declared `unsendable`, and the spike
showed what that costs: an `unsendable` `Document` used from another thread raises
`PanicException`, which derives from `BaseException` (so `except Exception` misses it), and
prints a Rust panic on standard error. Building a document once and sharing it with a pool of
worker threads is a common Python pattern, so that would be a trap. Making the class `Send` by
hand needs `unsafe impl Send`, which the workspace forbids. The "parsed JSON, read lazily" column
is the other way: a `serde_json::Value` behind an `Arc` is `Send` and `Sync`, and each evaluation
reads it lazily, 4 to 15 times slower than a `Document` when the expression reads the items.

**Free-threaded Python** (PEP 703) runs threads without the GIL. A module declares that it
supports it (`#[pymodule(gil_used = false)]`), and its classes must then be safe without the
GIL, which `Send + Sync` classes are. The stable ABI (`abi3`) does not cover free-threaded
builds; PEP 803 adds `abi3t` from Python 3.15. The spike built three wheels of the same module:
`cp39-abi3` for Python with the GIL, `cp314-cp314t` for 3.14 without it, and
`cp315-abi3.abi3t` (PyO3's `abi3t-py315` feature), which served Python 3.15.0 free-threaded,
with the GIL disabled. Each wheel takes 0.9 MB on Windows x86-64.

**A bug the spike found.** A `Source` input 20,000 levels deep, returned whole (`$` or
`$string($)`), overflows the stack in jlens-core: the conversion of the result into JSON
(`Value::to_json_spending`) and the serialization of `$string` recurse without
`stack::grow`. `$count($)` on the same input works. The bug is not Python's: a pure Rust
`Source` reproduces it, and the Python package would expose it to any nested list.

## Decision

- **PyO3 and maturin, under the workspace's lints.** The crate keeps `unsafe_code = "forbid"`
  and `missing_docs`, as every crate of the workspace does.
- **The crate is `crates/jlens-python`**, in the workspace, not published to crates.io. It is a
  maturin project in the mixed layout: the native module `jlens._jlens` and a Python package
  `jlens` beside it in `crates/jlens-python/python/jlens/`, which re-exports the module and holds
  the type stubs (`_jlens.pyi`) and `py.typed`. **The PyPI name is `jlens`** (free on
  2026-10-15), with the workspace's version, in beta (`Development Status :: 4 - Beta`) until
  1.0, as the WebAssembly package is.
- **The API mirrors the WebAssembly package's**, in Python's style (`snake_case`, keyword
  arguments):
  - `Expression(source)`, with `evaluate(input=None, bindings=None, **options)`,
    `evaluate_json(text, bindings=None, **options)` (the input and the result as JSON text),
    `evaluate_document(document, ...)`, `evaluate_with_audit(...)`, `register_function(name,
    implementation, signature=None)` and `source`.
  - `Document(value)` and `Document.from_json(text)`.
  - The options are those of `EvaluateOptions`: `timeout` in seconds (a `float`, as Python's
    own APIs take it), `max_depth`, `max_string_length`, `max_array_length`, `max_result_size`,
    `now` (milliseconds since the epoch, a `datetime` or an ISO 8601 string) and `seed`.
  - Errors raise `jlens.JlensError`, a subclass of `Exception`, with `code`, `position`,
    `start`, `end`, `token` and `value`. Its offsets count code points, the unit of Python's
    `str`, so that `source[error.position]` points where jsonata-js's UTF-16 offset points.
  - `evaluate` returns `None` for an undefined result, and for `null`. `evaluate_json` tells
    them apart: `None` for undefined, `"null"` for `null`.
  - The language service (`LanguageService`, `infer_schema`) is left out: editors reach it
    through the language server and the VS Code extension. It can be added when a Python
    application asks for it.
- **`evaluate` reads its Python input one level at a time**, through `Source`, as the
  WebAssembly package does, with the conversions above: `dict` (and its subclasses) as an
  object, `list` and `tuple` as arrays, `str`, `int`, `float`, `bool` and `None`; anything else
  stops the evaluation with `U1004`. The input must not change during the evaluation: a change
  can give a result mixing both states, or `U1004`, never a crash. Results are converted
  straight into Python objects: an integral number that fits in 64 bits becomes an `int`, as
  `json.loads` would give it, and other numbers a `float`.
- **`Document` can be shared between threads.** It holds the parsed JSON (`Arc<serde_json::Value>`)
  and is a `frozen` class. Each thread converts it into a `jlens_core::Document` the first time
  it evaluates against it, and keeps that copy in a thread-local cache, keyed by a `Weak`
  reference to the JSON: a later evaluation on that thread runs at the speed of a `Document`.
  The cache drops a copy once its document is gone, at the thread's next evaluation, or when
  the thread ends. Building a `Document` from a Python value converts it whole, with the same
  rules as `evaluate`.
- **The module supports free-threaded Python** (`gil_used = false`). `evaluate_json` and
  `evaluate_document` detach from the interpreter while they evaluate, so that other Python
  threads run meanwhile, and attach again to call a host function written in Python. `evaluate`
  stays attached, since it reads Python objects as it goes.
- **Wheels:** for each release target (Linux x86-64 and ARM64, manylinux and musllinux; macOS
  x86-64 and ARM64; Windows x86-64), one `abi3` wheel for Python 3.10 and later with the GIL,
  and one `abi3t` wheel for free-threaded Python 3.15 and later; and a source distribution.
  Free-threaded 3.14 builds from the source distribution, which needs Rust. **The oldest Python
  supported is 3.10**: CPython stopped supporting 3.9 in 2025, and 3.10 is still the Python of
  current long-term distributions (Ubuntu 22.04). With `abi3`, an older floor costs one more
  version in the test matrix, not one more wheel; it is raised in a minor release, when PyO3
  drops it or few users remain.
- **The deep-input bug is fixed in jlens-core before the binding** (roadmap 0.17 #2): the
  conversion of results and `$string` go through `stack::grow`, with a robustness case on a
  deep `Source`.
- **Host functions written in Python** (added with roadmap 0.17 #4). A callable in the
  bindings, or registered with `register_function`, is a host function: `HostFunction` holds
  the `Py<PyAny>` (which is `Send + Sync`) and attaches to the interpreter to call it. Without
  a signature its arity counts the positional parameters before the first with a default, as
  JavaScript's `length` does. At the function boundary `None` stands for undefined, in the
  arguments and in the result; inside a list or a `dict` it is `null`. An exception the
  function raises is kept by the evaluation and raised again unchanged, with the call's
  `position` and `token` added when it has none; an awaitable result fails with `U1002`. A
  JSONata function among the arguments arrives as a `jlens.Function`. The handle jlens-core
  gives borrows the call (ADR 0011) and cannot live in a Python object, so each call publishes
  it in a scoped thread-local (`scoped-tls-hkt`, whose safe API takes the place of
  wasm-bindgen's borrowed closures), and the `Function` finds its call there by number. Called
  after the call has returned, or from another thread, it raises `U1005`.
- **`evaluate_with_audit`** returns a `dict` (typed by `jlens.AuditResult`) with `result`,
  `error`, `audit`, `explanation` and `explanation_text`; `result` and `error` are always there,
  `None` when there is none. The audit
  tree and the explanation keep the JSON of the CLI (`nodeCount`, `durationMs`), with spans in
  code points; the options and the capture `limits` are in `snake_case`.

## Consequences

- A Python user installs one wheel of under 1 MB, with nothing to compile, on the release
  targets. Other platforms and free-threaded 3.14 need a Rust toolchain.
- The Python and WebAssembly packages have the same objects, options and errors, so the book
  can describe them together, and an application can move between them. Where Python's style
  differs (`snake_case`, seconds, code-point offsets), the Python chapter says so.
- `evaluate` on Python values is the default and the fast path for a document evaluated once.
  A document evaluated many times belongs in a `Document`, 2 to 240 times faster per
  evaluation (twice as fast when the result is the whole document), at the cost of one
  conversion per thread.
- Each thread that evaluates against a `Document` holds its own converted copy until the
  document is dropped. A pool of many threads using one large document multiplies its memory
  by the number of threads.
- The workspace builds `jlens-python` with `cargo build` like any crate; the pytest suite needs
  maturin and a Python, which `cargo test` does not. Its CI and release steps are 0.17 #3 to #6.
- jlens-core gains a fix for every `Source` input, the WebAssembly package's included.

## Amendment: mimalloc as the allocator (0.19)

### Context

Roadmap 0.19, items 8 and 11. Profiled with glibc's allocator, `malloc` and `free` took 24% to
38% of the object constructor and 30% of `$count(items)`, where each `dict` of the list
allocates its object; `jsonatapy` uses mimalloc. The `jlens` command has used mimalloc since
0.15, where it made glibc builds 3 to 20% faster on ten of the twelve benchmarks, and musl and
Windows builds up to 3 and 2 times faster (the performance chapter). The module is loaded by
the interpreter at run time (`dlopen` on Linux), where the space for initial-exec thread-locals
is small and shared with every other module loaded so far.

### Decision

1. **mimalloc is the global allocator of `jlens-python`**, on every wheel target, and of no
   other library crate: a Rust application chooses its own allocator. It serves the module's
   own allocations; Python objects keep the interpreter's allocator, and no allocation crosses
   from one to the other.
2. **With mimalloc's `local_dynamic_tls`**, which reaches its thread-local state through the
   dynamic model, as a library loaded at run time should, rather than counting on room for the
   initial-exec model. Measured against plain mimalloc, it costs the smallest cases at most
   0.02 µs, and reading a list of `dict`s 7 to 11% less.

### Consequences

- With Python values in (`python.py speed`, WSL, the median of three alternated runs against
  glibc's allocator), ten cases take 4% to 19% less time, `$count(items)` 35% less; the
  smallest evaluations take 0.02 to 0.07 µs more, and `recursion` 7% more, as natively with
  glibc (6%).
- A wheel grows by 60 to 70 KB (1.23 to 1.30 MB for Linux x86-64, 1.13 to 1.19 MB for
  Windows). The 0.18.0 wheels already
  took 1.09 to 1.43 MB, not "under 1 MB" as the consequences above said.
- Every target builds mimalloc's C sources with its own compiler, as the command's release
  binaries already do: the manylinux and musllinux containers on Linux, MSVC on Windows.

### Follow-up: mimalloc 2 outside Windows (0.24.1)

mimalloc 3.3.2, which `libmimalloc-sys` 0.1.49 bundles, crashes on glibc once the thread that
imported the module has ended: a later thread's first allocation finds a heap whose thread data
is null and faults in `_mi_subproc`, with the `local_dynamic_tls` model as with initial-exec.
With 0.24.0, `import jlens` in a thread that ends, then an evaluation in another thread, ends
the interpreter with a segmentation fault. Windows and musl do not crash; the suite never saw
it, since its threads live as long as the run. `test_loaded_on_a_thread_that_ends` loads the
package on a thread that ends, then evaluates on eight new threads, in a new interpreter; it
fails with the 0.24.0 wheels.

From 0.24.1 on, the package uses mimalloc 2 (2.3.2, the crate's `v2` feature) on every target
but Windows, which keeps mimalloc 3. Measured in WSL, mimalloc 2, 3.3.2 and upstream's 3.6.0
(which passes the test too, but which `libmimalloc-sys` has not published) are within 8% of
each other on the engine's evaluations of JSON text and documents, jemalloc 8 to 39% slower and
glibc's allocator 8 to 103%. On Windows, mimalloc 2 is up to 18% slower on JSON text, and
mimalloc 3 has no such fault there. With Python values in (`python.py speed`, the median of
three alternated runs), every case takes the same time as with 3.3.2 within 1%, or less:
`recursion` 682 µs against 734. When `libmimalloc-sys` bundles a mimalloc 3 that passes the
test, every target can move back to one version, as they did with 3.7.3
([0.41 #5](#amendment-mimalloc-37-and-no-exception-to-unsafe_code-041-5)).
The Java package's library has the same fault and takes the same allocators; the measurements
are in [ADR 0021](0021-java-package.md#the-allocator-outside-windows-025-11).

## Amendment: the allocator's counters (0.40 #1)

The crate no longer keeps `unsafe_code = "forbid"`: it declares the workspace's lints itself
with `unsafe_code = "deny"`, and its `allocator` module alone allows it, for the one call that
reads mimalloc's counters of committed memory, as the C API's does
([ADR 0021](0021-java-package.md#amendment-the-allocators-counters-040-1), decided by the
maintainer on 2026-12-11). The C API's `tests/no_unsafe.rs` checks this crate's files, which
`cargo test` does not build. `jlens.native_memory()` returns them, and `Document.memory_size()`
the bytes a document holds: its source, and its conversion on each thread that keeps one,
counted once by walking the caller's. The exception ended with
[0.41 #5](#amendment-mimalloc-37-and-no-exception-to-unsafe_code-041-5), and so did
what the next three amendments decide.

## Amendment: mimalloc's arenas of 64 MiB (0.40 #21)

On Linux and macOS the package's mimalloc is built with arenas of 64 MiB, where its own are
1 GiB, committed whole as mimalloc commits them there, so that `jlens.native_memory()` grows in
steps of 64 MiB, not 1 GiB, and keeps the transparent huge pages that committing as it goes
would lose
([ADR 0021](0021-java-package.md#amendment-mimallocs-arenas-of-64-mib-040-21)). The test that
checks it runs in a subprocess. `pyproject.toml` gives the flags to maturin as Cargo settings
(`[tool.maturin] config`), so that a build from the source distribution has them too.

## Amendment: mimalloc's own count on Windows (0.40 #23)

On Windows `jlens.native_memory()` reads mimalloc's own count with `mi_stats_get`, where
`mi_process_info` gave the commit of the whole process, the interpreter's memory included
([ADR 0021](0021-java-package.md#amendment-mimallocs-own-count-on-windows-040-23)). The module
declares the function and the layout of its statistics, which mimalloc checks by size and
version; the test that reads the count in a subprocess runs on Windows too.

## Amendment: mimalloc 2 on Windows too (0.40 #39)

The package builds mimalloc 2 on every target, Windows included: mimalloc 3.3.2, which Windows
had kept, now and then ended the Java package's JVM there at a new thread's first allocation,
and the package built the same allocator, though the fault never showed in it
([ADR 0021](0021-java-package.md#amendment-mimalloc-2-on-windows-too-040-39), decided by the
maintainer on 2026-12-19). `python.py ab` on Windows marks no case (−3.9% to +5.6% over 36
numbers). `jlens.native_memory()` there reads mimalloc 2's statistics: it starts at 32 MiB and
moves 32 MiB at a time, and may read below what the process holds once threads end or
documents are dropped. `test_many_short_lived_threads` runs 600 threads in a new interpreter.

## Amendment: a dictionary's order, and what an error tells (0.41 #15)

- **An `OrderedDict` is read in its own order**, which `move_to_end` changes and the `dict` under it
  does not follow: `$keys` gave the order of insertion, where `json.dumps` and a loop over it give
  the other. It is read by the functions of its class, given the dictionary; a subclass of it, or of
  `dict`, is still read by what it holds, without calling a method that it defines, which could run
  the application's code at each read and change the dictionary meanwhile.
- **What a read raises is the cause of its error.** The `U1004` of a key whose `__eq__` raised, say,
  told the exception's text alone; the exception is now its `__cause__`. The core asks for no
  level after the one that stops the evaluation, so the package keeps what the last one that could not
  be read raised, or that it raised nothing.
- **An error that a host function lets through gets the place of its call**, as the same object, and
  the evaluation keeps the last eight of them, not all
  ([ADR 0006, amended](0006-host-functions.md#amendment-what-a-calls-arguments-and-errors-keep-041-15)).

## Amendment: mimalloc 3.7, and no exception to `unsafe_code` (0.41 #5)

The package builds mimalloc 3.7.3 on every target, from the crates that mimalloc's author publishes, with
`local_dynamic_tls` as before
([ADR 0021](0021-java-package.md#amendment-mimalloc-37-on-every-target-041-5)). The flag that made its
arenas smaller (0.40 #21) is gone from `pyproject.toml`. `jlens.native_memory()` reads the count in the
text of mimalloc's statistics, by a safe function of the crate and in one way on every system, so the
exception of 0.40 #1 ends: the crate takes the workspace's lints, `unsafe_code = "forbid"` among them.
The count starts at 1.5 MiB on Windows and 2.9 elsewhere, and follows what the package holds. As the Java
package, it asks Linux for no large pages, unless the environment has `MIMALLOC_ALLOW_THP=1`: that is
the first thing its module does, before anything in it allocates.

## Amendment: the wheels for x86-64 laid out for the processor (0.41 #27)

The wheels for x86-64 have their code aligned to what the processor's cache of decoded instructions keeps, as the
Java package's libraries do
([ADR 0021](0021-java-package.md#amendment-the-libraries-for-x86-64-laid-out-for-the-processor-041-27)): `wheels.yml`
gives maturin, after `--`, the options of `xtask/x86_64-rustc-args.txt`. On a Ryzen (Zen 2) evaluations take 1.3 to 2.5%
less time, and under Linux two builds of one source are up to 1.3% apart, where they were up to 3.8. The module grows by 15%,
and the wheel by 4%.

**The source distribution is built without them**, and `maturin develop` too. They are options of LLVM's, which no
version of Rust promises: in the release's builds, a compiler that no longer has them is an error the same day, and in
a source distribution it would be the error of an installation, on someone else's machine and long after the release. maturin's own
setting for them (`rustc-args`, in `pyproject.toml`) would give them to ARM64 too, where they only make the module larger.
