# AGENTS.md — jlens-capi

Guidance for working on the C API under the Java package (ADR 0021; not published). The
repository-wide rules are in the root [AGENTS.md](../../AGENTS.md).

## Map

- Buffers, expressions, options, documents and bindings are known by handle. A thread finds
  again every expression, bindings, options and scratch buffer it used without their table's
  lock, in a cache of its own with no cap (`src/handles.rs`, 0.26 #10, 0.40 #45);
  `handles::locks()` counts the locks a thread took, for the tests. The cache holds none of them:
  it points weakly to its thread's share of the object, a count of the thread's own that the
  table's entry holds, so that freeing an object drops it though an idle thread used it, and an
  evaluation writes no count that threads share (0.40 #73).
- An evaluation finds the buffers of its input in its thread's cache too (`src/buffers.rs`,
  0.40 #48), and `jlens_evaluate` takes its text's length: the JSON text, the levels of the
  host's values and the list of documents may be in the evaluation's scratch buffer, each read
  before the reply is written there. A host that keeps its scratch buffer on a thread has its
  evaluations make no buffer and take no table's lock; making a buffer and freeing it always
  take the buffers'. A reply that does not fit the scratch buffer comes in a buffer of its
  own, which the host reads and frees: four locks, whatever the input, which a test counts
  (0.40 #49); the Java package's scratch buffer grows to its replies.
- The host's own values are read through a reader it calls back (`src/source.rs`); host
  functions are called back too (`src/host.rs`).
- A host function's call has an area, bytes of Rust's that its thread finds by the call's
  frame, with no table: the arguments are at its start, the reply is written there, and so are
  the arguments and the reply of a function the host function calls (`jlens_call`);
  `jlens_area` makes it larger. Nothing a call reads or writes is a buffer by handle, so a call
  takes no lock that threads share (0.40 #47). A host written in Rust, as the tests' is,
  reaches the area with `host::with_area`, since it cannot use an address.
- An evaluation against a document, or with no input, takes documents as variables in a list
  of names and handles (`src/documents.rs`, 0.35 #7), which may be written in the scratch
  buffer of the same call.
- A document is made with `flags`: 1 (`documents::DROP_NULL_FIELDS`) has every thread's
  conversion leave out the object members whose value is `null` (0.40 #42); the text is kept
  as given.
- Audits are replied as values (`src/audit.rs`); replies carry a status byte.
- Schemas and language services are known by handle too. A schema is made from its text and,
  optionally, its sources: its own URI and its other documents, each a buffer's handle by
  URI (ADR 0025); the report of its load is replied as JSON text. A service's declarations
  include the expected result type and the context path (0.34 #13, 0.35 #2). Its diagnostics,
  the type of an expression's result, what an expression uses of its schemas, the fields of
  its input's schema and an expression with fields renamed (a JSON table in a buffer) are
  replied as JSON text; two answers of what an expression uses are
  compared from two buffers, with no handle (`src/schema.rs`, ADR 0023); completion, hover and signature help do not cross.
- mimalloc is its allocator. `jlens_native_memory` reads its counters; a document's bytes are
  its text and a conversion per thread, counted once (`src/documents.rs`, 0.40 #1), against
  one budget for the process that the host may limit (`jlens_documents_limit`, 0.40 #2): the
  text before it is copied, a conversion by the core's parser before it allocates. On Linux and
  macOS mimalloc is built with arenas of 64 MiB (`CFLAGS_<target>` in `.cargo/config.toml`,
  0.40 #21), so that the count follows what the library holds; on Windows it is read by
  `mi_stats_get`, since `mi_process_info` reads the whole process's commit there (0.40 #23).
  Every target builds mimalloc 2 (0.40 #39): the mimalloc 3.3.2 that `libmimalloc-sys` bundles
  crashes on glibc after the loading thread ends, and on Windows at a new thread's first
  allocation. On Windows its count moves 32 MiB at a time and may read below the process's
  commit once memory is freed.

## Rules

- **An unknown handle is told first.** An export with more than one handle checks them all
  (`api::known` for a buffer) before it reads what any of them holds, and has a line in the table
  of `tests/exports.rs` that checks it (`EXPORTS`, 0.40 #63).
- **`unsafe_code` is `deny` here**, as in the Python package: it is allowed only on
  `src/exports.rs` for `#[unsafe(no_mangle)]`, and on `src/allocator.rs` for its one call to
  mimalloc on each platform, `mi_process_info` (0.40 #1), and on Windows `mi_stats_get`, which
  it declares (0.40 #23), which `tests/no_unsafe.rs` checks, in this crate and in
  `jlens-python`.
- **Every export catches panics**: a panic in `extern "C"` aborts the JVM.
