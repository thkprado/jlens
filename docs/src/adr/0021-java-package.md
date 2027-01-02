# 0021 — The Java package: a C API called through Panama

**Status:** Accepted (2026-10-25), after the spike at the end. The context below is as it was
proposed; the spike's results led to the decision.

## Context

JSONata on the JVM has two implementations: jsonata-java (dashjoin), a port of jsonata-js in
pure Java, and JSONata4Java (IBM), an implementation on ANTLR. jlens would bring its
conformance, audits, schemas and speed to Java, where rules engines and integration services
live. As with Python (ADR 0014), the package would be bindings over `jlens-core`, not a second
implementation: one engine, one conformance baseline, one changelog.

**The oldest Java served is 25**, the current long-term release. Java 21 is left out. The
package has no users to keep yet, and 25 gives it the Foreign Function and Memory API (Panama,
JEP 454, final since Java 22) with no preview flag. Three ways reach the JVM without rewriting
the engine:

- **Panama**: `jlens-core` compiled as a native library per platform, with a C API
  (`extern "C"` functions), which Java calls through `Linker` and `MethodHandle`s.
- **Chicory**: `jlens-core` compiled to WebAssembly and run by Chicory (1.7.5, 2026-03-24), a
  WebAssembly runtime in pure Java (Java 11 and later, no native dependency). Chicory has an
  interpreter, a compiler to JVM bytecode at run time, and one at build time
  (`chicory-compiler-maven-plugin`) that ships the module as `.class` files.
- **JNI**: the native library called through the Java Native Interface, with the `jni` crate
  (0.22.4, 2026-03-16).

**Panama and Chicory can share their Rust side.** One C API crate compiles natively for
Panama and to `wasm32-wasip1` for Chicory. The exported functions are the same, and so is the
way bytes cross the boundary (below). Each Java backend is then a thin layer that moves bytes,
either through a `MemorySegment` or through Chicory's `Memory`. Both sit behind one Java API.
JNI needs glue of its own on both sides: Rust functions that receive a `JNIEnv`, and Java
`native` methods. It cannot share that glue with a WebAssembly build. Its advantage was serving
Java 8 to 21, which the floor of 25 no longer needs. So JNI is weighed only as the fallback if
Panama fails the spike.

All options share the Java API. It mirrors the WebAssembly and Python packages: `Expression`,
`Document`, the options of `EvaluateOptions`, host functions, audits, and a `JlensException`
that carries the JSONata `code`, `position`, `start`, `end`, `token` and `value`. Java strings
are UTF-16, so error offsets mean what they mean in jsonata-js, with no conversion for the
user. Records and sealed interfaces type the results: an `AuditNode` is a sealed hierarchy,
and the options are a record with a builder.

### The C API and `unsafe_code = "forbid"`

The exports take `#[unsafe(no_mangle)]`, which the workspace lint refuses. No generator writes
them for us, as wasm-bindgen and PyO3 do. Two ways out:

- An exception in the C API crate only. `forbid` cannot be lowered by an inner `allow`, so the
  crate declares its own lints instead of `workspace = true`: the workspace's, with
  `unsafe_code = "deny"`. The exports module alone carries `#[allow(unsafe_code)]`. That
  `allow` covers the bodies of the module's functions too, so a `macro_rules!` writes each
  export as one call to a safe function, and a test checks that `unsafe` appears nowhere in
  the crate's code but in that attribute. The spike measured both halves (below).
- A small proc-macro crate that writes the exports. ADR 0014's spike showed that code expanded
  from another crate's macro does not trip the lint. That hides the exception rather than
  states it, so the first way is preferred.

The rest of the C API needs no `unsafe`. Rust never dereferences a pointer it is given:

- **Buffers are Rust's.** Java asks for a buffer of `n` bytes and gets a handle and the
  buffer's address, as integers. It writes the input there: through
  `MemorySegment.ofAddress(address).reinterpret(n)` on the native build, and through Chicory's
  `Memory` at that offset on the WebAssembly build. Rust then reads its own `Vec<u8>`, found by
  the handle. Results come back the same way.
- **Host functions** are registered once as function pointers (Panama upcall stubs, or Chicory
  host functions imported by the module), typed `extern "C" fn` in Rust.

### The boundary

**Panama** calls the engine directly. An input crosses as UTF-8 JSON text, written into a
Rust buffer as above; Jackson or `toString` writes it on the Java side. Reading Java objects
one level at a time through `Source` (ADR 0010) is possible with upcalls, one per level read.
Its cost against the JSON text is the spike's first question, since ADR 0014 found reading
levels 2 to 17 times faster in Python when the expression reads part of the document.

**Chicory** sees only the module's linear memory, so its input is JSON text, copied into that
memory. A `Source` would need one imported call per level read, from WebAssembly into Java.

**On both**, a `Document` parsed once avoids that cost for an input evaluated many times.

### Threads

`jlens_core::Expression` is `Send` and `Sync`. `jlens_core::Document` holds `Rc`s and is
neither. Java servers share objects between threads as a matter of course, and on 25 they
run requests on virtual threads.

**Panama** can reuse ADR 0014's design. The Java `Document` holds the parsed JSON behind an
`Arc`, each OS thread keeps its converted `jlens_core::Document` in a thread-local cache, and
one `Expression` serves every thread. A virtual thread in a downcall is pinned to its carrier
(the OS thread under it) until the call returns. So the cache holds one copy per carrier, a
small pool, not one per virtual thread. A host function written in Java runs while its virtual
thread is pinned: if it blocks on I/O, it holds its carrier for that time, which the Java
chapter would say.

**Chicory** gives each WebAssembly instance one linear memory, which only one thread may use at
a time. The module is Java code, so nothing is pinned. A pool lends an instance for each
evaluation, and each instance parses its own copy of the expression and of each `Document`.
Memory grows with the pool. Whether an instance can be cloned from an initialized one, instead
of being instantiated again, is a spike question.

### Limits and robustness

**Panama** runs on the calling thread's native stack, the carrier's for a virtual thread.
`stack::grow` (stacker) extends that stack as it does natively, so the native
`DEFAULT_MAX_DEPTH` of 50,000 applies. A thread created with a small `-Xss` is a case for the
robustness tests, as musl threads were (see the musl note of the Python chapter).

**Chicory** runs the module's frames on the JVM's stack in compiled mode, and jlens cannot
measure that stack. This is the situation of the WebAssembly package in V8, where
`DEFAULT_MAX_DEPTH` is 500 for that reason. The limit for the JVM would be measured, and a
`StackOverflowError` in the middle of an evaluation leaves the instance's state (its stack
pointer, its allocator) undefined: the instance is dropped. Linear memory caps a module at
4 GiB (`wasm32`), which bounds the size of a document.

**Timeouts** read the clock (`web_time`). On `wasm32-unknown-unknown` that crate calls
JavaScript's `performance.now()` through wasm-bindgen, which Chicory cannot provide. The
Chicory build targets `wasm32-wasip1`, whose `std::time` reads the clock through WASI, and
Chicory implements WASI preview 1. Whether rustc links that target with `--stack-first`, as
`stack::exhausted` assumes, is a spike question.

### Native access (JEP 472)

On Java 24 and later, Panama's restricted methods (`Linker.downcallHandle`,
`MemorySegment.reinterpret`) and `System.load` print a warning on standard error, once per
module, unless the application is started with `--enable-native-access=<module>`. That is
`io.github.thkprado.jlens` when the JAR is a named module, and `ALL-UNNAMED` on the class path.
A later release will refuse that access by default (`IllegalCallerException`). The
`Enable-Native-Access` manifest attribute only takes effect in the JAR launched with
`java -jar`, not in a library's JAR. A user of the native package therefore adds the flag to
their launch command. A user of Chicory does not.

### Distribution

**Panama** (as JNI would) ships the native library of every release target inside the JAR:
Linux x86-64 and ARM64 (glibc and musl), macOS x86-64 and ARM64, and Windows x86-64, the
targets of the Python wheels, whose CI matrix can be reused. At its first load the library is
extracted to a temporary directory and loaded through `SymbolLookup.libraryLookup`. That makes
one JAR of several megabytes, or one JAR per platform with a Maven classifier. Other platforms
have no binary: Linux on s390x and ppc64le, common in the companies that run Java on IBM
hardware.

**Chicory** ships one JAR for every platform the JVM runs on, with the module compiled to
bytecode at build time. It needs no temporary file, which also suits restricted environments
(a read-only `/tmp`, `noexec` mounts). Chicory's documentation says the build-time compiler
needs no reflection and so works more easily with `native-image`. The evaluator's functions may
exceed the JVM's 64 KiB limit on a method's bytecode. The compiler can then leave those
functions to the interpreter (`interpreterFallback`), which is slower.

**Both** publish to Maven Central through the Central Portal. That requires a verified
namespace (`io.github.thkprado`, verified through the GitHub account), GPG signatures, and
sources and Javadoc JARs. The Java code is built by Maven, in `crates/jlens-java/java/`.

### Performance

The point of jlens on the JVM is to be faster than jsonata-java while being more conformant.
Panama keeps native speed and pays at the boundary. Chicory pays at the boundary (JSON text
both ways) and in execution: its documentation lists being "the fastest runtime" among its
non-goals. Neither cost is known for jlens, so the spike measures both against jsonata-java on
the workload of `benches/compare`.

## Decision

- **The package requires Java 25**, and CI tests it on 25 and on each later release.
- **Panama is the only backend.** Through Panama, a `Document` beats jsonata-java on its own
  objects by 2.6 to 70 times, and JSON text beats jsonata-java parsing the same text by 1.2 to
  2.7 times (item 2). Concurrent evaluations scale to 150,000 to 205,000 a second on 16
  hardware threads, or on 1,000 virtual threads, 1.8 to 2.5 times jsonata-java (item 7). A
  downcall costs 9 ns and an upcall 24 to 28 ns (item 6), so JNI has nothing to win.
- **One C API crate, `crates/jlens-capi`**, not published to crates.io, holds the exports.
  - **The lint.** It declares the workspace's lints itself, with `unsafe_code = "deny"`. Only
    its exports module allows `unsafe_code`, for `#[unsafe(no_mangle)]`, and a `macro_rules!`
    writes each export as one call to a safe function. A test fails if `unsafe` appears
    anywhere else in the crate's Rust files, all of them, not only `src/` (item 1).
  - **Buffers.** They are owned by Rust and known by handle; Java writes and reads them
    through the address Rust exposes. No Rust code dereferences a pointer it is given.
  - **The tables of handles** (buffers, expressions) are global, since a virtual thread can
    change carriers between two calls. Their locks are held only to find an entry, and each
    buffer has a lock of its own. A table locked across the work stopped all scaling in
    item 7.
  - **Documents** follow ADR 0014: the parsed JSON behind an `Arc`, converted once per OS
    thread into a thread-local cache.
  - **mimalloc** is the library's allocator, as in the Python wheels. The large cases ran up
    to 2.7 times slower on Windows than on Linux, which points at Windows' system allocator
    (item 2).
- **Inputs.**
  - JSON text (a `String`, or UTF-8 `byte[]`) is the default, parsed only for the fields the
    expression reads (ADR 0016).
  - A `Document` is for an input evaluated many times.
  - Java objects (`Map`, `List`, strings, numbers, booleans, `null`) are accepted too,
    through a `Source` read with one upcall per level. It is documented as the slower way
    when an expression reads most of its input (item 2). Its Rust side takes the Python
    package's levers, interned keys and one `Sources` per level, since the upcall is 2% of a
    level and Rust's allocations most of the rest (item 6).
- **Results.** They come back as JSON text, or as Java objects. Whether those objects are
  built by the result builder (ADR 0017) through upcalls, or decoded from the JSON text in
  Java, is measured when the package is built. `$` on a large document is the case to watch:
  it is the one case where jsonata-java won in item 2, because it returns its input.
- **Distribution.** One JAR carries the native libraries of the seven release targets, about
  1 MB each compressed, about 7 MB in all (item 3). It extracts the right one at first use.
  Per-platform JARs with a Maven classifier can follow if the size matters to users. The
  install section documents `--enable-native-access` and the warning users see without it.
- **Limits.** The native default depth of 50,000 holds on every kind of thread (item 4). A
  robustness test runs evaluations on a thread with a small `-Xss`.
- **Chicory is not shipped.**
  - It fails the condition for a sole backend: even with `-XX:-DontCompileHugeMethods`, it
    stays 3.6 to 4.8 times below jsonata-java (item 7).
  - It needs that JVM flag, so it no longer spares users a launch flag.
  - Each instance holds about 5 MiB (item 6), and its default depth would be about 200
    (item 4).
  - It can be weighed again if users ask for a JAR with no native code or for a platform
    without a binary, or if Chicory's speed changes. The same C API crate compiles to
    `wasm32-wasip1` unchanged (item 1). Items 3 to 6 say what such a backend needs: a module
    built with `opt-level = "s"`, a depth limit near 200 on default stacks, and dropping an
    instance after an overflow.
- **JNI is not used.**
- **The Java API is frozen with the other contracts outside Rust** (ADR 0015), so the package
  starts after the API stability work of the roadmap, not before. (Superseded by the
  amendment below: the package ships before that work, in beta.)

## Consequences

- Java 21 users are not served. If demand appears, Panama cannot reach them. A Chicory backend
  (Java 11 and later) or JNI would.
- **What users get.**
  - A JAR of about 7 MB, with native code for seven targets.
  - A launch flag, `--enable-native-access`: a later Java release will refuse native access
    without it.
  - No binary for Linux on s390x or ppc64le.
- **What the project takes on.**
  - CI builds the library for each target and runs a Java test suite on each.
  - The release checklist gains a Maven Central step, which, like `cargo publish`, cannot be
    undone.
  - The book gains a Java chapter beside the WebAssembly and Python ones.
- **Beyond Java.** The C API could later serve other languages that call C (.NET, Go, Ruby).
  That is not a goal of this ADR, but the crate is kept free of Java specifics with that in
  mind.
- **Two costs in `jlens-core` showed up.** They are for the core, outside this ADR, and they
  apply to the Python package too.
  - On a `Document` of 100,000 items, the path `items[0]` builds the whole sequence of items
    before taking the first: 0.9 to 2.4 ms.
  - The `Sink` allocates once for each key, each string and each nested source (keys are
    interned: see the [amendment](#amendment-what-the-sink-allocates-024)).
- The spike's code is kept outside the repository. Its results are below.

## The spike

Run on 2026-10-25, before this ADR was accepted, on Windows x86-64 and Linux x86-64 (WSL 2),
with Java 25 and the release build:

1. A C API crate with one export, a crate-level exception for `no_mangle`, and a check that an
   `unsafe` block in the crate is still refused. Buffers by handle, read from Java through
   `MemorySegment` and through Chicory's `Memory`.
2. Microseconds per evaluation, best of five, on the documents of ADR 0014's table (1,000 and
   100,000 items). Columns: Panama on JSON text; Panama with a `Source` over `Map`/`List`
   through upcalls; Panama on a `Document`; Chicory (build-time compiler) on JSON text;
   Chicory on a `Document`; jsonata-java.
3. How many of jlens's functions the build-time compiler leaves to the interpreter, and the
   size of the compiled JAR.
4. The depth at which Chicory overflows the default JVM stack, with and without an audit, to
   set its `DEFAULT_MAX_DEPTH`. Also: does the instance stay usable after a
   `StackOverflowError`?
5. Whether `wasm32-wasip1` links with `--stack-first`, and whether a timeout fires through
   Chicory's WASI clock.
6. The cost of a new Chicory instance, and of a Panama upcall per level read, to size the pool
   and the `Source`.
7. Throughput with virtual threads: many concurrent evaluations of one `Expression`, Panama
   (pinned carriers) against a Chicory pool, and the warning Java 25 prints without
   `--enable-native-access`.

### Results

**Item 1** (2026-10-25; Rust 1.99.1, Chicory 1.7.5 with its interpreter; Windows x86-64 with
Temurin 25.0.4, and Linux x86-64 (Ubuntu 26.04 on WSL 2) with Ubuntu's OpenJDK 25.0.4, with the
same results on both). The crate had five exports: `jlens_buffer_new`,
`jlens_buffer_address`, `jlens_buffer_len`, `jlens_buffer_free`, and `jlens_evaluate`, which
takes the handles of an expression and an input in JSON and returns a buffer with
`{"result": ...}` or `{"error": {"code", "position", "message"}}`.

- **The lint.** With the crate's own lints (`unsafe_code = "deny"`) and `#[allow(unsafe_code)]`
  on the exports module, `cargo clippy --all-targets` reports no warning.
  - An `unsafe {}` block elsewhere in the crate fails (`error: usage of an unsafe block`).
  - The same block inside the exports module compiles, as expected.
  - The source test catches the second case. It must scan every Rust file of the crate, not
    only `src/`: a `#[path]` module outside `src/` escaped a scan of `src/` alone.
- **Buffers by handle.** The table is global behind a `Mutex`, not thread-local, since a
  virtual thread can change carriers between two calls. A buffer is a `Vec<u8>` that is never
  resized, so its address stays valid until it is freed. The address is handed out with
  `expose_provenance`, since foreign code writes through it. The crate has no other `unsafe`.
- **Panama.** Java wrote the inputs with `MemorySegment.ofAddress(address).reinterpret(len)`
  and read the results the same way, through `invokeExact` downcalls. The results were right,
  including `é`, `☕` and `😀` in both directions, and an error envelope with `S0207`. 1,000
  virtual threads each made their own evaluation, sharing the table, with no wrong result.
  Without `--enable-native-access` Java 25 printed four lines, starting with `WARNING: A
  restricted method in java.lang.foreign.SymbolLookup has been called`, and ran on.
- **Chicory.** The same crate built for `wasm32-wasip1` with no change. The module exports
  `memory` and the five functions, with no `_initialize`. It imports six WASI functions from
  Rust's standard library: `random_get`, `environ_get`, `environ_sizes_get`,
  `clock_time_get`, `fd_write` and `proc_exit`. Chicory's `WasiPreview1` provides them.
  Through `Memory.write` and `readBytes`, the same cases gave the same results, `$millis()`
  read the clock through WASI, and 1,000 evaluations in a row gave no wrong result.
- **Sizes**, in a release build with `lto`, unstripped and not tuned: 2.2 MB for the Windows
  DLL, 2.6 MB for the Linux `.so`, 1.7 MB for the WebAssembly module.

**Item 2** (2026-10-25, the same machine and versions; jsonata-java 0.9.10; the system
allocator, not mimalloc).

- **Method.** One thread, one second of warm-up, then the best of five runs of at least 0.3 s
  each. The document has `n` items with five fields each: `id`, `name` (`"item 17"`), `price`
  (0 to 99.99), `tags` (two strings) and `stock` (an object with two fields). That makes 97 KB
  of JSON for 1,000 items and 10.1 MB for 100,000.
- **What each column includes.**
  - Every jlens column returns its result as JSON text, decoded into a Java `String`.
    jsonata-java returns Java objects.
  - "JSON text" starts from a Java `String`: it encodes it in UTF-8, copies it into a Rust
    buffer, and parses only the fields the expression reads (ADR 0016).
  - "Source" reads the `Map`s and `List`s that jsonata-java's own parser (`Json.parseJson`)
    built. It makes one upcall per level, and Java encodes the level into a Rust buffer.
  - "Document" is parsed once, before the timing.
  - "jsonata-java, parsing" parses the `String` and then evaluates.
- **Chicory** runs the module that its build-time compiler turned into JVM classes. Every
  function compiled: none was left to the interpreter. The generated files take 2.4 MB, 1.7 MB
  of it in one class. With HotSpot's defaults, its methods exceed the 8,000 bytes of bytecode
  above which HotSpot does not JIT-compile (`DontCompileHugeMethods`), so they run in the
  JVM's own interpreter. The table gives Chicory with `-XX:-DontCompileHugeMethods`. Without
  that flag, JSON text takes 13 to 25 ms on 1,000 items (4 to 5.5 times longer, but for `$`)
  and 1.8 to 2.0 s on 100,000, and a `Document` up to 2.5 times longer (2.9 on Linux).

Microseconds per evaluation on Windows x86-64:

| Expression | Panama, JSON text | Panama, Source | Panama, Document | Chicory, JSON text | Chicory, Document | jsonata-java | jsonata-java, parsing |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1,000 items (97 KB) | | | | | | | |
| `items[0].name` | 529 | 120 | 4.8 | 3,535 | 42 | 78 | 759 |
| `$count(items)` | 277 | 113 | 1.2 | 2,391 | 5.9 | 80 | 756 |
| `$sum(items.price)` | 482 | 1,490 | 34 | 4,106 | 606 | 146 | 820 |
| `items[price > 98].id` | 633 | 1,601 | 127 | 6,095 | 1,085 | 324 | 1,004 |
| `$` | 3,255 | 4,521 | 1,858 | 17,713 | 9,751 | 145 | 803 |
| 100,000 items (10.1 MB) | | | | | | | |
| `items[0].name` | 63,183 | 18,391 | 2,362 | 354,761 | 3,708 | 33,594 | 76,769 |
| `$sum(items.price)` | 62,936 | 217,786 | 12,844 | 410,671 | 39,213 | 51,672 | 92,613 |
| `$` | 464,131 | 641,011 | 264,827 | 1,992,563 | 1,008,859 | 66,108 | 86,128 |

Linux x86-64 (WSL 2) gives the same picture.

- Panama takes 2 to 43% less time there, and 2.7 times less on `items[0].name` over the
  100,000-item `Document` (885 µs against 2,362).
- Chicory without the flag takes within 7% of the Windows times. With it, it mostly takes
  within 17% of them, but `$sum(items.price)` on a `Document` of 1,000 items takes 313 µs
  against 606.
- jsonata-java takes within 12% of the Windows times. The exception is parsing and summing
  the large document, which takes 1.9 times longer.
- The difference points at Windows' system allocator, which the native library would replace
  with mimalloc, as the Python wheels do (ADR 0014, amendment).

What this says:

- **Panama on a `Document` beats jsonata-java on its own Java objects** in every case but `$`.
  On 1,000 items it is 16 times faster on `items[0].name`, about 70 times on `$count(items)`, 4.3
  times on `$sum(items.price)` and 2.6 times on the filter. On 100,000 items it is 14 times
  faster on `items[0].name` and 4 times on `$sum(items.price)`.
- **`$` is not a fair comparison.** jsonata-java returns its input object, while jlens
  serializes the whole document and Java decodes it. A result written straight into Java
  objects (ADR 0017's builder, through upcalls) is the fair comparison, and it is not measured
  yet.
- **Panama on JSON text beats jsonata-java when both start from a `String`.**
  - On 1,000 items it is 1.4 to 2.7 times faster.
  - On 100,000 items, `items[0].name` is 1.2 times faster and `$sum(items.price)` 1.5
    times.
  - Only `$`, which returns the whole document, is slower.
- **A `Source` over Java objects only pays when the expression reads little.**
  - `items[0].name` and `$count(items)` take 120 and 113 µs, against 529 and 277 µs from
    JSON text.
  - Reading every item costs about 1.5 µs per level (one upcall, plus encoding in Java). So
    `$sum(items.price)` takes 3 times longer than from JSON text, and 10 times longer than
    jsonata-java. Python's level reading was close (1,770 µs for the same case).
  - The package would therefore take Java objects as an input, but neither as its default
    nor as its fast path.
- **Chicory fails the decision's condition for a sole backend.**
  - JSON text, the common case, is 3 to 6 times slower than jsonata-java parsing, even with
    the flag (22 times for `$`).
  - A `Document` is faster than jsonata-java when the expression reads little (`$count`,
    `items[0].name`). When it reads every item, it is 3 to 4 times slower on 1,000 items, and
    faster on 100,000 (`$sum(items.price)`: 39 ms against 52).
  - Chicory also needs a JVM flag to reach these numbers, which removes its one advantage
    over Panama: no launch flag.
- **The path `items[0]` on a `Document` of 100,000 items costs 0.9 to 2.4 ms**, as it did in
  Python (2,480 µs, ADR 0014). The core builds the whole sequence of items before taking the
  first. That belongs to `jlens-core`, outside this ADR.

The full tables, Linux included, are in the spike's `bench/results-*.md`.

**Item 3** (2026-10-25, the same module and versions as item 2).

- **No function is left to the interpreter.** The build passes with
  `interpreterFallback=FAIL`. The module gives 2,963 methods and 1.47 MB of bytecode. The
  largest method takes 25,776 bytes, 39% of the JVM's limit of 65,535.
- **29 methods exceed HotSpot's 8,000-byte limit for JIT compilation**, and they are hot
  paths. Without `-XX:-DontCompileHugeMethods` they run in the JVM's interpreter, which
  explains item 2's slow Chicory columns. They include:
  - `Evaluator::path`, `Evaluator::group` and `Evaluator::apply_inner`;
  - the pruned parse's `CutSeed` and serde_json's `f64_from_parts`;
  - the parser (`Parser::expression`, `led_step`) and the `Processor`;
  - ten of `jlens-regress`'s backtracking functions, and its parser;
  - `$replace`, `$formatNumber` and the date-time parser.
- **Built with `opt-level = "s"`**, as the WebAssembly package is, the module gives 4,718
  smaller methods: 16 exceed 8,000 bytes, and the largest takes 20,725. Without the flag,
  JSON text then takes 2.9 to 6.3 ms on 1,000 items instead of 13 to 25 ms, about what
  `opt-level = 3` takes with the flag (`$` stays near 20 ms either way). A `Document` still needs the flag:
  `$sum(items.price)` takes 1,087 µs without it, 386 µs with it (one run of each, Windows).
  The verdict of item 2 stands.
- **Sizes**, as a JAR compresses them (deflate):

  | Part | Raw | Compressed |
  |---|---:|---:|
  | Chicory: the generated classes and module metadata, `opt-level = 3` | 2.39 MB | 0.78 MB |
  | Chicory: the same, `opt-level = "s"` | 2.22 MB | 0.69 MB |
  | Chicory's runtime, `wasm`, `wasi` and `log` JARs | | 0.43 MB |
  | Panama: the Windows DLL | 2.28 MB | 0.93 MB |
  | Panama: the Linux `.so`, stripped | 2.40 MB | 0.97 MB |

- **What a user downloads.**
  - With Chicory: one JAR of about 1.2 MB, the same everywhere, with its runtime.
  - With Panama: about 1 MB per platform, so about 7 MB for one JAR with the seven
    targets, or about 1 MB per platform JAR with a Maven classifier.
  - Both are about the size of a Python wheel (1.1 to 1.3 MB, ADR 0014).

**Item 4** (2026-10-25, the same versions; the module linked with a 4 MiB stack, as
`jlens-wasm` is).

- **Method.** The shapes are those of the WebAssembly guide's depth table, plus a recursion
  through `$map`, each with and without a full audit. Each probe runs a fresh instance with a
  given depth limit and records whether the evaluation stops with `D1011` or overflows the
  JVM's stack (`StackOverflowError`).
  - The JVM's own stack is used: 1 MiB for the main thread and for a new platform thread,
    and its default for virtual threads.
  - In one JVM, three passes search every shape: the first runs cold, the later ones once the
    JIT has compiled more of the module. Each shape then runs 20 times at the smallest depth
    found.
  - Separately, each shape runs alone in a new JVM.
- **The worst case comes while the JIT is warming up**, neither cold nor warm. The smallest
  depth that fits was 273 on Windows and 263 on Linux, for the order-by
  (`[$n, $n]^($f($n - 1))`). It was the same within 4% on virtual threads, on platform
  threads and with `-XX:-DontCompileHugeMethods`.
  - A shape that runs alone in a new JVM fits more: 494 to 606 for the order-by and the
    `$map` recursion.
  - Once warm, most shapes fit 600 to 1,500.
  - At a limit of 250, every shape stopped with `D1011` in a new JVM, on Windows and Linux,
    on the main thread and on a virtual thread.
- **So on the JVM's default stacks, Chicory needs a default depth near 200**, against
  WebAssembly's 500 in V8 and 50,000 natively. 200 leaves the margin that 500 leaves against
  V8's 670. `DEFAULT_MAX_DEPTH` is chosen by `target_arch` alone, and V8 and Chicory both run
  `wasm32`, so the C API would pass its own default in `Options`.
- **Or the package evaluates on threads of its own, with larger stacks.** On a platform
  thread with an 8 MiB stack, the worst case fits 2,468 in a new JVM: the order-by, audited.
  - Once the JIT is warm, no shape overflows at all: the module's own guard, which watches its
    4 MiB stack, stops every evaluation with `D1011` first.
  - The cost is a handoff to that pool for each evaluation, from a virtual thread too. Items 6
    and 7 can measure it.
- **After a `StackOverflowError`, the instance still answers, but it is damaged.**
  - `1 + 1` and recursions within their limit still work.
  - The trap skips the code that restores the module's stack pointer, the `__stack_pointer`
    global. Each overflow left 420 to 715 KB of the 4 MiB stack in use, so a few overflows use
    it up.
  - What the evaluation held on the heap is lost, and an overflow in the middle of the
    allocator would leave it inconsistent.
  - The host can save the pointer before each call and restore it after an overflow; the
    spike did, and the stack was whole again. That does not repair the heap, so the package
    drops the instance instead, and its pool makes a new one.
- **The `__stack_pointer` at rest is 4,194,304, the size of the stack.** So the stack sits at
  the start of linear memory and grows down to address 0, as `--stack-first` places it and as
  `stack::exhausted` assumes. That answers the first half of item 5.
- **Panama** stops every shape, audited or not, at the default depth of 50,000 with `D1011`.
  That holds on the main thread, on a new platform thread and on a virtual thread, whose
  carrier's stack `stacker` extends.

**Item 5** (2026-10-25, the same versions; Chicory with HotSpot's default flags).

- **`--stack-first`**: yes, as item 4 showed. The `__stack_pointer` at rest equals the stack's
  size.
- **The workload** is `$sum([1..200].($sum([1..100000].($ * 2))))`, about 20 million steps.
  It takes 32.0 s on Chicory and 2.3 s through Panama on Windows, and 29.1 s and 1.9 s on
  Linux.
- **The timeout fires through the WASI clock.** On Chicory, `Instant::now` reads WASI's
  `clock_time_get`, which `WasiPreview1` provides.
  - Timeouts of 10, 100 and 1,000 ms stopped the evaluation with `D1012` every time, 5 runs
    each.
  - On Chicory the error came at most 5.1 ms late on Windows and 9.2 ms late on Linux.
    Through Panama it came at most 1.4 ms and 0.6 ms late.
  - The instance answered `1 + 1` afterwards: `D1012` is an ordinary error, not a trap.
- **Reading the clock costs nothing measurable.** The clock is read every 256 steps (ADR
  0018). Against no timeout at all, a timeout of an hour changed the time by -0.6% to +0.1% on
  Chicory and by +0.6% to +1.8% through Panama, within the noise of a single run.

**Item 6** (2026-10-25, the same versions; Windows, then Linux. On Linux the classes were
copied off WSL's `/mnt` mount first: read from there, they made the first evaluation 28 times
slower and each new instance 2.7 times slower.)

- **A Chicory instance**, warm, takes 0.55 to 0.58 ms to create, and 0.64 to 0.67 ms with a
  first `1 + 1`. That is 13 to 90 times one of item 2's small evaluations on a Chicory
  `Document` (5.9 to 42 µs).
  So a pool makes its instances ahead of time, and replacing one after an overflow (item 4)
  costs under a millisecond.
- **The first one in a JVM** costs more:
  - loading the module (`JlensModule.load()`): 108 to 140 ms;
  - creating the first instance: 49 to 64 ms;
  - its first evaluation: 46 to 51 ms.
  That is about 0.2 s of start-up, which a pool can pay when the application starts.
- **Each idle instance holds 4.8 MiB of the Java heap**, its linear memory: 71 pages of
  64 KiB, the 4 MiB stack of item 4 and the module's data. Parsing a `Document` of 1,000
  items grows it to 86 pages, 5.4 MiB.
  - A pool therefore costs about 5 MiB per instance, before its documents: 16 instances take
    80 MiB.
  - A smaller stack would save most of that. On the JVM's default stacks, only 0.4 to 0.7 MB
    of it was in use when the JVM's own stack overflowed (item 4). The stack size is
    therefore a choice between memory and the depth that 8 MiB threads allow.
- **Panama's calls are cheap**:
  - a downcall that does nothing: 9 ns;
  - an upcall that does nothing, made from Rust: 24 to 28 ns.
- **Reading one level through the reader** is mostly Rust's work, not the boundary's.
  - The reader's Java work for one item of item 2's document takes 223 to 300 ns: 137 to
    179 ns to encode its five fields (79 bytes), and 75 to 93 ns for the three downcalls
    that copy it into a Rust buffer. That includes the upcall.
  - Item 2's `$sum(items.price)` read 1,000 such items through the `Source`, at about
    1.45 µs per item on Windows and 1.1 µs on Linux, the evaluation itself deducted (its
    `Document` time).
  - By subtraction, 0.9 to 1.2 µs of each item is spent in Rust: decoding the level and the
    `Sink`'s allocations. Each key and string is an `Rc<str>`, and each nested array or
    object is a boxed source of its own.
  - The upcall is 2% of a level. The Python package's levers apply: keys interned for the
    expression, the arrays and objects of a level written as members of one `Sources`, and
    mimalloc. They are not measured here.

**Item 7** (2026-10-25, the same versions; 16 hardware threads, a Ryzen 7 3700X).

- **Method.** One compiled `$sum(items.price)` is evaluated on 9.5 KB of JSON text (100
  items of item 2's document), over and over.
  - The workers are 1 to 16 platform threads, or 1,000 virtual threads.
  - The rate is counted over 3 s, after 2 s of warm-up.
  - Chicory serves the workers from a pool of 16 instances, one per hardware thread. A
    virtual thread waiting for an instance unmounts from its carrier.
  - jsonata-java parses the text and evaluates, with one `Jsonata` object per thread.
- **A first run did not scale at all.** Panama gave 20,383 evaluations per second on one
  thread and 18,758 on 16. The spike's buffer table held its global lock while
  `evaluate_json` parsed the input. With one lock per buffer, and the table's lock held only
  to find a buffer, it scales as below. The package's C API must not serialize work behind
  its handle tables.

Evaluations per second (and the speed-up over one thread):

| Engine | 1 thread | 4 threads | 16 threads | 1,000 virtual threads |
|---|---:|---:|---:|---:|
| Windows | | | | |
| Panama | 19,795 | 71,596 (3.6×) | 150,036 (7.6×) | 149,892 (7.6×) |
| Chicory | 481 | 1,681 (3.5×) | 3,236 (6.7×) | 3,126 (6.5×) |
| Chicory, `-XX:-DontCompileHugeMethods` | 2,476 | 10,494 (4.2×) | 22,996 (9.3×) | 22,663 (9.2×) |
| jsonata-java | 11,922 | 45,023 (3.8×) | 85,472 (7.2×) | 86,319 (7.2×) |
| Linux (WSL 2) | | | | |
| Panama | 22,505 | 82,500 (3.7×) | 204,750 (9.1×) | 204,165 (9.1×) |
| Chicory | 454 | 1,536 (3.4×) | 3,125 (6.9×) | 2,974 (6.6×) |
| Chicory, `-XX:-DontCompileHugeMethods` | 2,544 | 9,600 (3.8×) | 22,831 (9.0×) | 20,880 (8.2×) |
| jsonata-java | 11,541 | 41,580 (3.6×) | 82,595 (7.2×) | 83,387 (7.2×) |

- **Pinning costs nothing here.** 1,000 virtual threads calling Panama give the rate of 16
  platform threads: the work is CPU-bound and each call is short (about 50 µs), so the 16
  carriers stay busy. A host function that blocks while its virtual thread is pinned would
  hold a carrier for that time; that is not measured.
- **Panama beats jsonata-java at every thread count.** It is 1.7 to 2.0 times faster on one
  thread, 1.8 times on 16 threads on Windows, and 2.5 times on Linux, where it scales further
  (9.1×).
- **A pool of 16 Chicory instances serves 1,000 virtual threads** at the rate of 16 platform
  threads. Chicory stays 3.6 to 4.8 times below jsonata-java even with the flag, and 25 to 26
  times below without it.
- **The warning** Java 25 prints without `--enable-native-access` is item 1's: four lines on
  standard error, once per module.

## Amendment: before the API work (2026-10-25)

### Context

The decision tied the package to the API stability work (ADR 0015) of the roadmap. That
work is deferred until applications built on jlens have used jlens, with no date, so the
package would wait with it. The Python and WebAssembly packages did not wait: they shipped in
beta, and the API work covers them when it comes.

### Decision

1. **The package is roadmap 0.25, before the API work.** It ships in beta, with the
   workspace's 0.x versions, as the Python package does. Its API may change until 1.0, and
   ADR 0015 adds it to the contracts outside Rust that it freezes.
2. **Results as Java objects are part of the package**, not left for later. How they are
   built, through the result builder (ADR 0017) with upcalls or by decoding the JSON text in
   Java, is measured in 0.25 #5.

### Consequences

- When the API work breaks the API, the Java package changes with the Python and WebAssembly ones.
  `jlens-capi` is not published, so only the Java API's users see the change.
- The package becomes one more use of the contracts outside Rust that ADR 0015 decides from.
- Every release from 0.25 on publishes to Maven Central too: one more step in the checklist,
  and one more channel to check.

## Amendment: what the `Sink` allocates (0.24)

### Context

The Consequences and the results of spike item 6 say that the `Sink` allocates once for each
key. It does not: keys are interned. An evaluation keeps a table of the keys its sources have
written, and allocates an `Rc<str>` for each distinct key once (up to 1,024 of them); after
that a key costs a hash and a lookup in the table, and no allocation. Roadmap 0.24 #3 profiled
a level read through the `Sink` ([performance](../architecture/performance.md#where-the-time-goes)).

### Decision

1. **The spike's results stand corrected.** The `Sink` allocates once for each string, each
   array or object written (the lazy value), and each source written with `Sink::array` or
   `Sink::object`, which `Sink::array_of` and `Sink::object_of` avoid
   ([ADR 0010, amended](0010-lazy-input.md#amendment-one-allocation-per-member-019)). A key is
   allocated once per evaluation. The spike's reader wrote each nested value with its own
   source, so part of the 0.9 to 1.2 µs per item it found in Rust was those boxes.
2. **The levers decided above stand.** The Java package's reader writes the arrays and
   objects of a level as members of one `Sources`, and it also gives the `Sink` the size of
   each level (`Sink::reserve`), which since 0.24 makes room for the level's keys too.

### Consequences

- Most of what remains of a level is allocating and freeing a lazy value for each array or
  object, about 99% of the time of 10,000 objects that the expression does not read. mimalloc,
  already decided for the library, is the lever for it; the `Sink`'s own work is a few
  percent.
- An index into a long array reads the array's whole level, so `items[0]` costs as much as
  writing every item. A reader that could write one item alone, as `Source::read_field`
  writes one field, would avoid it: roadmap 0.24 #4 measures it.

## Results: the C API (0.25)

### Options and documents (0.25 #2)

- **Options are an object of the C API**, made once from JSON text with the names of the
  WebAssembly package's options (`timeout` in milliseconds, `maxDepth`, `maxSteps`,
  `maxStringLength`, `maxArrayLength`, `maxResultSize`, `now`, `seed`) and passed to each
  evaluation by handle, 0 for the defaults. An evaluation then reads no options: an
  application sets them once and evaluates many times. Options that are not in their form
  fail with `U2005`, an unknown name included, so that a misspelt limit does not pass
  unnoticed.
- **Documents** are JSON text behind an `Arc`, converted once per OS thread, as decided. A
  thread drops its conversion of a freed document the next time it makes, frees or evaluates
  against a document; a carrier thread that never does keeps it until it exits. (0.25 #3: at
  its next call of any export; see below.)
- **The reads** come back as the JSON of `Expression::reads`, and their union is made from a
  JSON array of them, as `union_reads` does in Python. A document is pruned to the `input` of
  either.

### mimalloc (0.25 #2)

`jlens_evaluate` on JSON text, called through the exports from Rust on the maintainer's
Windows machine, with the spike's documents and expressions. Each evaluation copies the text
into a buffer first, as the Java package will. Microseconds; the best of two alternated runs,
each the best of five runs of 0.3 s after a second of warm-up.

| Items | Expression | System allocator | mimalloc | Change |
|---:|---|---:|---:|---:|
| 1,000 | `items[0].name` | 465 | 338 | −27% |
| 1,000 | `$count(items)` | 253 | 220 | −13% |
| 1,000 | `$sum(items.price)` | 459 | 362 | −21% |
| 1,000 | `items[price > 98].id` | 613 | 503 | −18% |
| 1,000 | `$` | 2,976 | 1,953 | −34% |
| 100,000 | `items[0].name` | 56,892 | 37,237 | −35% |
| 100,000 | `$sum(items.price)` | 58,507 | 40,012 | −32% |
| 100,000 | `$` | 452,303 | 225,514 | −50% |

On a `Document`, where nothing is parsed, the same cases take 7 to 53% less: `$sum(items.price)`
over 100,000 items 5,646 µs against 12,021, and `$` 128,301 against 252,318. mimalloc is the
library's global allocator, with `local_dynamic_tls`, as in the Python package.

### Freed documents (0.25 #3)

A thread now drops its conversions of freed documents at its next call of any export, a buffer's
included, not only of the documents' exports. A count of the documents dropped, bumped when a
document's text is dropped (its last `Arc`, so after an evaluation that still held it returns),
tells each export whether the thread has conversions to sweep: one atomic load per call when
nothing was freed. A conversion is then kept only by a thread that never calls jlens again, at
most one per idle carrier thread. Releasing it at once on every thread was set aside: a
`jlens_core::Document` is not `Send`, an `Arc` inside it would slow down every evaluation, and
an export that releases the calling thread's conversions would not reach the carriers of
virtual threads.

`items[0].name` on a `Document` of 1,000 items, through the exports from Rust: 616 to 623 ns
before, 603 to 609 ns after. The lookup of a conversion no longer sweeps the cache on every
evaluation, which pays for the load.

### The comparison harness (0.25 #4)

`cargo xtask java-compare` runs `benches/compare/java` (its README says how): the spike's
documents, the workload of `benches/cases.json`, and the spike's throughput on platform and
virtual threads, with each engine's result checked against jlens's first. Maven Central,
searched again, has a JVM implementation the spike did not measure:
`jsonata-jvm-compiler` 1.0.7, which translates an expression to Java and compiles it with
`javac` at run time, over Jackson 2. The harness measures it with jsonata-java 0.9.10 and
JSONata4Java 3.0.0; the README lists the packages left out and why. Every result agreed with
jlens's, except two cases JSONata4Java rejects (`$formatNumber` on a path's value, the
transform operator).

Measured on Windows x86-64, Java 25.0.4, the machine of the spike:

- **The harness reproduces the spike.** jsonata-java, unchanged since, takes within 4% of the
  spike's times on its objects of 100,000 items and on parsing 1,000, 9% longer on parsing
  100,000 for `items[0].name`, and 5 to 11% longer on its objects of 1,000 items (83 against
  78 µs on `items[0].name`). On threads it gives 12,030 evaluations
  per second on one and 85,981 on 16, against 11,922 and 85,472.
- **jlens is faster than in the spike**, as #2 measured: on JSON text of 1,000 items it takes
  232 to 529 µs where the spike took 277 to 633, and 2,041 µs on `$` (3,255); on threads,
  25,350 evaluations per second on one, 224,252 on 16 and 217,297 on 1,000 virtual threads
  (19,795, 150,036, 149,892). A `Document` now costs the same whatever its size:
  `items[0].name` takes 0.88 µs on 1,000 items and 0.87 on 100,000, where the spike's took
  4.8 µs and 2,362.
- **jsonata-jvm-compiler is the one to beat on an input converted once.** On a Jackson tree it
  takes 0.03 µs on `path` (jlens's `Document` 0.54), 8.7 against 27 µs on
  `$sum(items.price)` over 1,000 items, and 1.8 (number formatting) to 26 times
  (`recursion`) less than jlens on every case of `cases.json` but one: on
  `($i := 0; items[$i].code)` it takes 43 µs against 1.2. Its expression is a Java class,
  which the JIT compiles with the application.
- **From JSON text, jlens is the fastest where the parsing is the cost.** It reads only the
  fields an expression reads (ADR 0016), and the others parse the whole text with Jackson
  or their own parser: on `path` it takes 32 µs against 99 to 158, and 366 against 686 to
  786 µs on `items[0].name` over 1,000 items. Where the evaluation is the cost,
  jsonata-jvm-compiler wins: 138 against 910 µs on `recursion`, 169 against 400 on
  `sort + map`. On 100,000 items jlens takes 40 to 42 ms against 70 to 108 for the others,
  but on `$`.
- **On threads, jlens leads all three**: 224,252 evaluations per second on 16 threads, against
  121,630 for jsonata-jvm-compiler, 85,981 for jsonata-java and 79,938 for JSONata4Java.
- **`$` is still the case to watch.** jsonata-java and the two Jackson engines return their
  input; jlens writes the whole document as JSON text (1,092 µs on 1,000 items, 128 ms on
  100,000). That is #5's to measure.

### Results as Java objects (0.25 #5)

Three ways of building a result as Java objects were measured with #4's harness, each against a
`Document`, on the maintainer's Windows machine:

- **Upcalls**: the result builder (ADR 0017) calls one Java function for each value, key and
  end of an array or object, and Java builds the objects on a stack of its own.
- **JSON text decoded in Java**: the C API writes JSON text, as before, and Jackson's
  `readValue(text, Object.class)` decodes it, a well-optimized decoder the package would not
  depend on, so the upper bound of this way.
- **Values**: the result builder writes a tagged binary encoding into the reply, which Java
  decodes with no parser and no upcall: a tag byte for each value, lengths and numbers
  little-endian, and each distinct key once, then by its index, so that Java makes one `String`
  per key for the whole result.

Microseconds per evaluation, the best of five runs of 0.3 s after a second of warm-up:

| Items | Expression | JSON text, not decoded | Values | Upcalls | JSON text + Jackson |
|---:|---|---:|---:|---:|---:|
| 1,000 | `items[0].name` | 0.85 | 0.84 | 0.95 | 0.97 |
| 1,000 | `items[price > 98].id` | 116 | 119 | 121 | 117 |
| 1,000 | `$` | 1,134 | 498 | 2,644 | 1,878 |
| 100,000 | `$sum(items.price)` | 5,863 | 5,715 | 5,797 | 5,805 |
| 100,000 | `$` | 132,685 | 56,450 | 282,832 | 206,302 |

On `benches/cases.json` the values are within the noise of JSON text on small results, and
faster on large ones: `object constructor` 126 µs against 163 (214 with Jackson), `transform`
485 against 570 (677).

- **Values are kept**: they are the fastest, or within the noise of the fastest, on every
  case, and on large results faster even than JSON text that is not decoded at all, since a
  value is written with no formatting and a key once. Upcalls cost
  about 25 ns each and one is made for each value and key, so they are the slowest on large
  results; decoding JSON text pays for writing it and parsing it again.
- **The C API** takes the format as an argument of `jlens_evaluate` and
  `jlens_evaluate_document`: 0 for JSON text, 1 for values, whose reply starts with byte 4.
  The encoding is documented in `jlens-capi`'s `values` module.
- **The Java types**: objects are `LinkedHashMap`s, their fields in order; arrays `ArrayList`s;
  integral numbers in a `long`'s range `Long`s, the others `Double`s. A `BigDecimal` was set
  aside: jlens's numbers are `f64`s, so it would be slower and suggest a precision the value
  does not have, and `Double.toString` already prints the shortest decimal that reads back
  the same. The Python package's bound of 10^21 for an `int` does not fit a `long`; past
  2^63 a number is a `Double`. Undefined and `null` are both `null`, as in Python;
  `evaluateJson` tells them apart. The objects are made for each evaluation, and the caller may
  modify them.
- **`$` on a `Document`** now takes 502 µs on 1,000 items, against 154 for jsonata-java, and
  56.6 ms on 100,000, against 67.1 ms. The Jackson engines take 0.02 to 0.08 µs because they
  return their input. jlens can do the same only when its input is Java objects, which #6 adds:
  a result that is the input unchanged is then returned as is.

### Java objects as input (0.25 #6)

`Expression.evaluate(Object)` reads maps, lists, strings, numbers, booleans and `null` one level
at a time, as the evaluation reaches them, through one upcall per level (`source.rs` in
`jlens-capi`):

- **One `Sources` per evaluation.** Java numbers each map and list as it meets them, and every
  array or object of the input is a member of one `Sources` in Rust, known by its number: a
  level costs Rust no allocation of its own, the levers of the spike's item 6 and of the
  amendment above. Each level written gives its size to `Sink::reserve`.
- **One field or one item alone.** The reader has four operations: a whole level, one field of
  a map (`read_field`; Java gets the key's UTF-8 bytes from Rust's memory), the length of a list
  and one of its items (`length`, `read_item`), so a path or an index reads what it picks. A list
  that is not `RandomAccess` (a `LinkedList`) tells no length, and is read whole
  ([amended](#amendment-a-view-is-asked-for-what-the-evaluation-reaches-041-14): it declines an
  item, and tells its length). A reader may also decline a field or an item; the level is then
  read whole.
- **One buffer.** Java encodes a level into a byte array and copies it into one C API buffer per
  evaluation, made larger when a level does not fit: a level costs one upcall and no downcall.
- **The input returned as itself.** A map or list the result holds unchanged comes back as the
  object itself, through `Builder::input` ([ADR 0017, amended](0017-result-builder.md#amendment-the-input-returned-as-itself-025)):
  `$` returns the input, as jsonata-java does, and a filter returns a new list of the input's
  maps.
- **Failures.** A type the reader does not read (a `Date`, an `int[]`), a key that is not a
  string, or a map or list inside itself fails with `U1004` when the evaluation reads it, with
  a message that names it; an exception never crosses the upcall. A cycle is detected through
  the chain of levels a value was read from, as `json.dumps` does in Python. Input nested deeper
  than a result may be fails with `U1001` when it is written; returned as itself, it is not
  written. On threads of 128 KiB to 1 MiB, inputs nested 100,000 levels deep stop with `U1001`
  or give their result, with the upcalls made from the stack segments jlens grows into
  (`jlens_core::stack`): the JVM runs them there (not safely: see *Java only on the thread's own
  stack*, 0.40 #38).

Microseconds per evaluation with #4's harness on the maintainer's Windows machine, Java 25.0.4;
"objects" reads the maps and lists that Jackson's `readValue(json, Object.class)` built, and the
spike's "Source" column (above) is repeated for comparison:

| Items | Expression | Spike, Source | Objects | `Document` | jsonata-java | jsonata-jvm-compiler |
|---:|---|---:|---:|---:|---:|---:|
| 1,000 | `items[0].name` | 120 | 2.52 | 0.86 | 83.7 | 0.03 |
| 1,000 | `($i := 0; items[$i].name)` | | 2.92 | 1.22 | 149 | 0.65 |
| 1,000 | `$count(items)` | 113 | 1.94 | 0.85 | 89.0 | 0.03 |
| 1,000 | `$sum(items.price)` | 1,490 | 327 | 27.5 | 152 | 8.0 |
| 1,000 | `items[price > 98].id` | 1,601 | 398 | 117 | 329 | 15.4 |
| 1,000 | `$` | 4,521 | 0.80 | 483 | 157 | 0.03 |
| 100,000 | `items[0].name` | 18,391 | 2.59 | 0.89 | 33,685 | 0.04 |
| 100,000 | `($i := 0; items[$i].name)` | | 2.90 | 1.23 | 40,436 | 217 |
| 100,000 | `$sum(items.price)` | 217,786 | 48,241 | 5,736 | 55,551 | 4,142 |
| 100,000 | `$` | 641,011 | 0.80 | 54,329 | 66,889 | 0.02 |

- **What reads little costs the same whatever the size**: `items[0].name` takes 2.5 µs on 1,000
  or 100,000 items, against 120 µs and 18 ms in the spike, which read each level whole, and
  34 ms for jsonata-java. `$` takes 0.8 µs, the cost of an evaluation that returns its input.
- **What reads everything costs 0.3 to 0.5 µs a level**, against the spike's 1.5:
  `$sum(items.price)` takes 327 µs on 1,000 items, 4.5 times less than in the spike but twice
  jsonata-java's 152 µs, and 48 ms on 100,000, ahead of its 56 ms. A `Document` stays the fast
  way for an input evaluated many times, or read whole.

### Host functions (0.25 #7)

Host functions written in Java follow ADR 0006 and ADR 0011, as the Python and WebAssembly
packages do, through one more upcall (`host.rs` in `jlens-capi`):

- **`Bindings`, made once.** Variables and host functions are bound by a `Bindings` object,
  built by a builder and immutable, that holds a native object: its variables are written to
  Rust when it is built, so an evaluation does not convert them again, and one `Bindings` serves
  any number of evaluations, of any expression, on any thread. Every `evaluate` method takes
  one. There is no `registerFunction`: it would make an `Expression` mutable, shared between
  threads, and a `Bindings` built once plays its part. A name holds a value or a function, and a
  name given with its `$` is taken without it, as `registerFunction` does in Python and
  WebAssembly.
- **`HostFunction`, a functional interface**, `Object call(List<Object> arguments)`, bound with
  an arity or a signature: a Java lambda has no arity Java can read, where Python reads the
  parameters of a function. It throws no checked exception, so that `evaluate` declares none. A
  host function does not receive the context of its call (`HostFunction::without_input`), as in
  Python: a signature with `-` passes it as an argument.
- **Values both ways.** The arguments reach Java as values (0.25 #5), with two more tags: an
  undefined argument, and a function with its arity, which Java turns into a `JsonataFunction`.
  The names `Function` and `Callable` would clash with `java.util.function.Function` and
  `java.util.concurrent.Callable`. Java writes its results, the arguments of the functions it
  calls and the variables in the same encoding, which Rust decodes with no parser; a value
  nested more than 1,000 levels deep fails with `U1001`, since Rust would drop it by
  recursion. Java's writer walks with its own stack, as `Values` does.
- **Calling a function received.** The core's `Callable` borrows the call (ADR 0011). Each host
  call is a frame of a scoped thread-local in Rust, numbered, and Java's `JsonataFunction` calls
  `jlens_call` with that number. A virtual thread is pinned during the downcall, so the upcall,
  and the downcall it makes, run on the same carrier. A call after the host function returned,
  or from another thread, fails with `U1005`: Java checks it first, Rust again.
- **Exceptions thrown again, unchanged.** An exception a host function throws is kept by the
  evaluation, in Java, under a number that the error carries back through Rust
  (`hostException` in the envelope), and `evaluate` throws the same object again. An error of a
  function a host function called gets a number from Rust, kept while a host call runs on the
  thread; when the host function lets it through, Java replies with the number, and the error
  keeps its code and position, as `failures` does in Python. A `CompletionStage` or a `Future`
  as a result fails with `U1002`, as a promise or a coroutine does.

Host functions run while their virtual thread is pinned: one that blocks holds its carrier for
that time. Since [0.41 #14](#amendment-a-carrier-for-each-that-an-evaluation-keeps-041-14) the
package has the JVM add one meanwhile: with every carrier held, no virtual thread ran.

Measured on the maintainer's Windows machine, Java 25.0.4. The evaluations that take no bindings
did not change: #4's harness on 1,000 items, 02a69e1 against this item, gave the same times
within the noise, on a `Document` (`items[0].name` 0.89 µs before, 0.84 to 0.88 after) and on
Java objects (2.63 before, 2.52 to 2.56 after). Microseconds per evaluation with no input, the
best of five runs of 0.3 s:

| Expression | Bindings | µs |
|---|---|---:|
| `1 + 2` | none | 0.48 |
| `$a + $b` | two variables | 0.67 |
| `$a + $b` | two variables, one function | 0.78 |
| `$a + $b` | two variables, four functions | 1.10 |
| `$a + $b` | two variables, sixteen functions | 2.17 |
| `$add(1, 2)` | two variables, four functions | 1.99 |
| `$add(1, 2)`, signature `<nn:n>` | the same | 2.15 |
| `$apply(function($x) { $x + 1 }, 1)` | the same | 2.93 |
| `$sum([1..100].$add($, 1))` | the same | 93.7 |
| `$sum([1..100].($ + 1))` | the same | 12.7 |

- **A host call costs about 0.8 µs**: an upcall, the arguments written and read as values both
  ways, and the result. Calling back a function it received costs as much again.
- **Bound functions cost about 0.09 µs each per evaluation, called or not**: the core binds
  every host function in the evaluation's root frame before it starts (`eval.rs`), a cost the
  Rust, Python and WebAssembly packages share. The Java side's own cost, the evaluation's
  `Host` in a `ScopedValue`, is about 0.02 µs. Looking a host function up in the bindings when
  a name is not found, instead of binding them all, would remove it; that is a change to the
  core, left for its own item. 0.25 #9 made it ([ADR 0006, amended](0006-host-functions.md#amendment-host-functions-looked-up-on-a-miss-025),
  and [below](#host-functions-looked-up-on-a-miss-025-9)).

### Host functions looked up on a miss (0.25 #9)

The core looks a host function up in the bindings when no frame holds its name, and keeps it in
the root frame, instead of binding every one before the evaluation ([ADR 0006, amended](0006-host-functions.md#amendment-host-functions-looked-up-on-a-miss-025)).
Measured on the maintainer's Windows machine, Java 25.0.4, microseconds per evaluation with no
input, the best of five runs of 0.3 s, the JAR of 4701ddc against this item's, both run from the
class path by the same program (which is why the times are above those of #7's table):

| Expression | Functions bound | Before µs | After µs |
|---|---:|---:|---:|
| `1 + 2` | none | 0.79 | 0.78 |
| `$a + $b` | none | 0.96 | 0.96 |
| `$a + $b` | one | 1.10 | 1.03 |
| `$a + $b` | four | 1.37 | 1.03 |
| `$a + $b` | sixteen | 2.50 | 1.04 |
| `$add(1, 2)` | four | 2.21 | 2.05 |
| `$add(1, 2)` | sixteen | 3.27 | 2.06 |

- **A function not named costs nothing**, however many are bound. In Rust, `$a + $b` takes
  0.40 µs with one, four or sixteen functions bound, against 0.39 µs with none (2.82 µs with
  sixteen before).
- **What stays is Java's own, about 0.07 µs** once the bindings hold a function, whatever their
  number: the evaluation's `Host` in a `ScopedValue` and the frames' thread-local set in Rust.

### Audits (0.25 #8)

Audits follow the Python and WebAssembly packages' `evaluate_with_audit`, through one more
export, `jlens_evaluate_audited` (`audit.rs` in `jlens-capi`):

- **The input crosses whole.** The core audits an evaluation of JSON values, and the header
  hashes the input's JSON text, so `evaluateWithAudit` writes its Java objects as values first
  (the encoding of 0.25 #7's bindings), not through the reader of 0.25 #6. A `Document` is
  refused: it may be pruned, and its hash would not be the input's.
- **One reply of values.** Rust writes the result, the error, the audit tree and the
  explanation as one object of values, which Java decodes with `Values` and turns into records.
  The error is its envelope as JSON text, the one `JlensException` already reads. The tree's
  spans are UTF-16 offsets, converted in Rust with a table of the source's offsets.
- **Records, and a sealed interface for decisions.** `AuditResult`, `AuditTree` with its
  `Header`, `AuditNode`, `Explanation` with its `Line`, `AuditOptions`, `CaptureLimits` and
  `Span` are records; levels, outcomes and branches are enums. The ADR's Decision said that an
  `AuditNode` would be a sealed hierarchy. It is one record instead, since every node has the
  same fifteen components; what a node decided is the sealed hierarchy, `AuditNode.Decision`:
  a `Comparison` with its two operands, a `ShortCircuit`, a `Conditional` with its branch, or a
  `Binding` with its variable, `null` for a node that decided none of these. The core sets at
  most one of the four fields, so a `switch` over them is exhaustive.
- **Errors are reported, not thrown**, as in Python and WebAssembly: an error of the evaluation
  is the result's `error`, a `JlensException`. A host function's exception does not throw
  either; the error has its code, and the exception as its cause, the same object.
- **Deep trees.** An audit nests as deep as the evaluation did. Java builds the nodes from a
  queue, children first, never by recursion, and `AuditNode.toString` prints one node, not its
  descendants. A full audit of a recursion 1,000,000 calls deep stops with `D1011`, and one
  10,000 calls deep succeeds with a truncated tree, on threads of 128 KiB and 1 MiB.

Measured on the maintainer's Windows machine, Java 25.0.4, the rule of the Python and
WebAssembly suites on its order of three items, as Java objects, with one variable bound.
Microseconds per evaluation, the best of five runs of 0.3 s, and the Python package's
`evaluate` and `evaluate_with_audit` on the same machine:

| Evaluation | Java µs | Python µs |
|---|---:|---:|
| `evaluate`, no audit | 5.8 | 3.6 |
| audited, level `off` | 22.8 | 15.5 |
| audited, level `decisions` | 49.3 | 40.6 |
| audited, level `full` | 188.8 | 190.3 |

An audit at level `off` costs 17 µs more than an evaluation: the input written whole and hashed,
and the tree and the explanation written, read and made into records. Java's part is about
7 µs more than Python's at `off` and `decisions`, and nothing at `full`, where capturing values
in Rust dominates.

### The allocator outside Windows (0.25 #11)

Found while testing the JAR (#12): mimalloc 3.3.2, the version `libmimalloc-sys` 0.1.49
bundles, crashes on glibc in a library loaded at run time once the thread that loaded it has
ended. A later thread's first allocation finds a heap whose thread data is null and faults in
`_mi_subproc`, with the `local_dynamic_tls` model as with initial-exec. The JVM crashed at the
third short-lived thread after the loading thread ended; the Python package 0.24.0 segfaults
when `import jlens` runs in a thread that ends. Windows and musl do not crash, nor does the
`jlens` command, an executable. The suites never saw it: their threads live as long as the run.

`ThreadsTest.loadedOnAThreadThatEnds` and `test_loaded_on_a_thread_that_ends` load the library
on a thread that ends, then evaluate on eight new threads, one after another, in a new process.
Both fail with 3.3.2 on glibc (the JVM aborts with 134; the PyPI wheel of 0.24.0 and a wheel
built with `maturin build` exit with 139) and pass with every candidate below.

**Decision**: mimalloc 2 (2.3.2, the crate's `v2` feature) in `jlens-capi` and `jlens-python`
on every target but Windows, where mimalloc 3 stays. One target-specific dependency in each
`Cargo.toml`, no code. The `jlens` command keeps mimalloc 3: its release binaries are built
alone (`-p jlens-cli`), while a build of the whole workspace on Linux unifies the feature and
gives it mimalloc 2.

The C API's evaluations through its exports, as in [the table of #2](#mimalloc-025-2): JSON
text copied into a buffer per evaluation, then a `Document`. Microseconds, the best of two
alternated runs, each the best of five runs of 0.3 s after a second of warm-up. 3.6.0 is
upstream's release of 2026-10-23, put in place of 3.3.2's sources in a copy of
`libmimalloc-sys`; it passes the regression tests.

Linux (WSL, glibc):

| Items | Expression | 3.3.2 | 3.6.0 | 2.3.2 | jemalloc | glibc |
|---:|---|---:|---:|---:|---:|---:|
| 1,000 | `items[0].name` | 307 | 292 | 297 | 355 | 381 |
| 1,000 | `$count(items)` | 207 | 206 | 205 | 238 | 222 |
| 1,000 | `$sum(items.price)` | 338 | 324 | 329 | 366 | 378 |
| 1,000 | `items[price > 98].id` | 470 | 457 | 462 | 500 | 510 |
| 1,000 | `$` | 1,834 | 1,792 | 1,759 | 2,047 | 2,223 |
| 100,000 | `items[0].name` | 34,049 | 33,132 | 33,993 | 44,650 | 39,727 |
| 100,000 | `$sum(items.price)` | 37,434 | 35,823 | 37,140 | 45,703 | 40,780 |
| 100,000 | `$` | 216,536 | 210,379 | 209,392 | 264,134 | 255,974 |
| 100,000 | `$sum(items.price)`, `Document` | 5,591 | 5,204 | 5,170 | 7,188 | 10,503 |
| 100,000 | `$`, `Document` | 123,499 | 121,221 | 116,460 | 145,703 | 151,893 |

Windows (the system allocator from a pair of runs alternated with 3.3.2 and 2.3.2 alone):

| Items | Expression | 3.3.2 | 3.6.0 | 2.3.2 | System |
|---:|---|---:|---:|---:|---:|
| 1,000 | `items[0].name` | 318 | 296 | 344 | 441 |
| 1,000 | `$sum(items.price)` | 339 | 333 | 366 | 448 |
| 1,000 | `$` | 1,973 | 1,941 | 1,997 | 3,006 |
| 100,000 | `items[0].name` | 34,488 | 33,544 | 38,594 | 54,764 |
| 100,000 | `$sum(items.price)` | 36,477 | 36,366 | 41,964 | 57,964 |
| 100,000 | `$` | 226,735 | 223,382 | 267,865 | 437,288 |
| 100,000 | `$`, `Document` | 125,484 | 131,275 | 135,176 | 248,734 |

The Python package with Python values in (`python.py speed`, WSL, Python 3.14, the median of
three alternated runs): with mimalloc 2, every case takes the same time as with 3.3.2 within
1%, or less: `recursion` 682 µs against 734, the index cases 0.1 µs less; the wheel is 7 KB
smaller.

- **On Linux the three mimalloc versions are within 8%** of each other, mimalloc 2 the fastest
  on `$` and on a `Document`. jemalloc (`tikv-jemallocator` with `disable_initial_exec_tls`) is
  8 to 39% slower than mimalloc 2, and glibc's allocator 8 to 103%.
- **On Windows mimalloc 2 is up to 18% slower on JSON text**, and 8% on `$` over a `Document`;
  3.6.0 is within 5% of 3.3.2. Since
  3.3.2 does not crash there, Windows keeps it.
- **3.6.0 was not taken**, though it passes: `libmimalloc-sys` has not published it, so it
  would mean carrying a copy of the crate with upstream's C sources, through
  `[patch.crates-io]`, for the whole workspace and the Python package's source distribution;
  and it is two days old, its release notes silent on this fault. When `libmimalloc-sys`
  bundles a v3 that passes the two regression tests, every target can move back to one
  version.
- macOS takes mimalloc 2 too, unmeasured here: whether 3.3.2 has the fault there was not
  tested, and mimalloc 2 is the version known to pass.
- Windows takes mimalloc 2 too since 0.40 #39, where 3.3.2 has a fault of its own
  ([amendment](#amendment-mimalloc-2-on-windows-too-040-39)), and every target mimalloc 3.7.3 since
  0.41 #5 ([amendment](#amendment-mimalloc-37-on-every-target-041-5)).

### The JAR (0.25 #12)

`.github/workflows/jar.yml`, called by CI on each push to `main`, builds the C API of the seven
release targets as the wheels are built, packs them in one JAR, then runs the JUnit suite on
each target against that JAR: the suite's classes are compiled, the package's replaced by the
JAR's, and `LoaderTest` checks that the loader picked the platform CI names in
`JLENS_TEST_PLATFORM`. The JAR's directories are Rust's `{OS}-{ARCH}`, with `-musl` after them
on musl (`linux-aarch64-musl`).

- **The containers** are those of `containers/Dockerfile`, each at its digest, and Rust is
  the newest stable, which the runner's rustup installs and the job mounts in them (0.41 #25: until
  then, the images of the day, and in manylinux's the script of rustup's site).
- **glibc 2.28**, as the manylinux wheels: the glibc libraries are built in
  `manylinux_2_28`, and the job fails when a symbol needs a newer glibc than 2.28.
- **musl** is built in `rust:alpine`. A library loaded by a JVM linked against musl must link
  musl dynamically (`-crt-static` off), and then Rust links its unwinder from `libgcc_s`, which
  Alpine's JDK packages do not depend on: of the Alpine JDKs, only Temurin's brings it. A
  linker script named `libgcc_s.so`, put first on the search path, links Rust's own
  `libunwind.a`, the one a static build uses, so the library needs musl alone, which the job
  checks. The export tests, built the same way in the same container, check that a panic is
  still caught (`U2004`). The suite runs on the `openjdk25-jdk` of the oldest Alpine that has it,
  which has no `libgcc`: musl gives its symbols no version, so that only an older Alpine than the
  one of the build tells that the library asks for nothing new.
- **The loader tells musl from glibc** by the file of it mapped into the process, in
  `/proc/self/maps`: `/ld-musl-`, and `/libc.so` since [0.41
  #14](#amendment-the-native-librarys-file-and-its-version-041-14). Files on disk do not tell: a
  glibc system can have musl installed.
- **Extraction** ([amended](#amendment-the-native-librarys-file-and-its-version-041-14)). The library
  is copied to `jlens-<user>-<SHA-256 of its bytes>` in `java.io.tmpdir`. Each JVM writes its own temporary file there, then moves it in place
  atomically; a failed move is accepted when the file in place has the library's size, as on
  Windows, where a library another JVM moved in first and holds open cannot be replaced. The
  temporary directory is shared on Linux and macOS, so another user could make the directory
  first and put a library of their own in it: the loader makes it with permissions `rwx------`,
  and refuses one that is a link, that another user owns (compared with the owner of a
  temporary file it makes) or that the group or others may write to, with an
  `UnsatisfiedLinkError` that names the ways out (remove it, or set `java.io.tmpdir` or
  `jlens.library`). Windows has no POSIX permissions there; its temporary directory is the
  user's own.
- **`LoaderTest`**: the platform detected has its library in the JAR; eight JVMs started at
  once leave one library and no partial file; a directory others may write to is refused, then
  accepted again once restored.

Run locally against one JAR carrying the Windows, glibc and musl x86-64 libraries, all 57 tests
pass on Windows, in WSL (glibc, against the `manylinux_2_28` library, whose newest glibc symbol
is 2.28) and on Alpine 3.24 (`openjdk25-jdk`, and earlier Amazon Corretto's Alpine build).
Before #11, the glibc run crashed in mimalloc 3. ARM and macOS run in CI, and macOS on ARM also
on a MacBook Air M1.

**macOS on ARM: room for the JVM below a call back.** The first CI run failed one test there,
only there: `$string($)` over Java lists nested 2,000 deep, on threads of 128 and 256 KiB,
failed with `U1004`, the reader's `StackOverflowError`; when the reader's handler overflowed
too, the exception left the upcall and the JVM aborted (`upcallLinker.cpp`, "Unrecoverable
uncaught exception"). HotSpot sizes its guard zones and its shadow zone in 4 KiB units rounded
up to the page size, and macOS uses 16 KiB pages on ARM: Java needs about 128 KiB free below
the caller's frame there (red, yellow and reserved zones 48 KiB, shadow zone 80 KiB), against
96 KiB with 4 KiB pages. `jlens_core::stack::grow` moves to a new segment when less than 128 KiB
is left, and the crash report showed exactly 128 KiB free at the call. Every call back into the
host, the reader's and host functions', now goes through `upcall` in `jlens-capi`, which moves
to a new segment of 4 MiB when less than 256 KiB is left. The core keeps its 128 KiB. Host
functions never failed, at any depth from 0 to 3,000 on either stack, but take the same route.
On Windows the calls cost the same within noise (`items[0].name` over Java objects 2.48 against
2.49 µs, `$sum(items.price)` over 1,000 items 324 against 316 µs, a host call 1.73 against
1.71 µs, the best of three alternated runs).

The JAR's size: each library is about 3 MB, about 1.1 to 1.25 MB compressed (Linux x86-64
3.19 MB, 1.22 MB in the JAR; Windows 2.74 MB, 1.07 MB), so about 8.5 MB for the seven, more
than the 7 MB the decision estimated. Per-platform JARs remain the way out if users ask.

### Maven Central (0.25 #13)

The Release workflow publishes the package as `io.github.thkprado:jlens` through the Central
Portal, in a job that needs every other build of the release, the JAR workflow's included: the
seven libraries built and the suite passed on each target against the JAR. The Portal has no
trusted publishing, unlike npm and PyPI, so the job's environment, `maven-central`, holds a user
token of the Portal and the release key; its rules accept only `v*` tags.

- **The profile `release`** of `pom.xml` adds the sources JAR (the Java sources alone: by
  default the plugin also packs the resources, the 8.5 MB of libraries), the Javadoc JAR, a
  signature of every file and the upload. The signatures are made by `maven-gpg-plugin`'s
  BouncyCastle signer from the key in an environment variable, so the runner needs no `gpg` and
  no keyring.
- **The maintainer publishes.** The upload is a deployment that the Portal validates (the POM's
  metadata, the signatures, the checksums) and then holds (`autoPublish` false). A version
  published on Maven Central can never be removed or replaced, so the last step is a person's,
  as the GitHub release is a draft.
- **The JAR published is the JAR tested.** The job builds the JAR again from the libraries the
  JAR workflow packed and compares it with that workflow's, byte for byte; `pom.xml` fixes the
  time of the JAR's entries, which makes two builds from the same files the same bytes (checked
  on Windows: two clean builds, with and without the profile, gave the same SHA-256).
- **Versions.** CI's Java job fails while `pom.xml` and the workspace differ (`cargo xtask
  java`), and the release job checks both against the tag.

Run locally with a key made for the test and `-DskipUpload=true`, the profile built the bundle
the Portal takes: the JAR, the sources (48 KB) and Javadoc (318 KB) JARs and the POM, each with
its `.asc` and its MD5, SHA-1, SHA-256 and SHA-512 checksums; `gpg --verify` accepted the
signatures. The first upload is 0.25.0's (#16).

## Amendment: maps written with what the expression reads (0.26 #4)

### Context

Over Java maps, jlens took 1.4 to 7.5 times as long as over a `Document` on the cases that read
the order's items, with one call back into Java for each field it read. Measured on Windows with
Java 25, one call back costs about 300 ns: 28 ns for a bare Panama upcall, about 85 ns in the C
API (finding the level's buffer by its handle takes the table's lock, then the buffer's) and
about 95 ns in Java (115 with a string). The cases of `benches/cases.json`, over 200 items,
made 202 calls (`names over items`) to 1,406 (the shipping rule) per evaluation.

Writing a small map or list whole with the level that holds it, one level deep, cut the calls to
one to three, and the shipping rule's time by a third to a half. It made the cases that read one
field of each item 8 to 20% slower (`names over items`, regex), and number formatting, which
reads 20 items of 200, two to three times slower: Java writes a map's entry in about 30 ns, so
six entries cost about one call.

### Decision

1. **A map or list is written with what the expression reads of it** (ADR 0016), when it is a
   value of the level written, not of the contents of another, so that the C API reads it
   without calling back:
   - a map of which the expression reads some fields, with those fields (`OBJECT_SOME`, at most
     16, whatever the map's size), a field it reads that the map lacks as `UNDEFINED`;
   - a map read whole, of at most 16 entries, whole (`OBJECT_WITH`), and a list of at most 16
     items with its items (`ARRAY_WITH`);
   - a map or list the expression does not read, as a reference, its number.
2. **The expression's reads are found once**, at its first evaluation over Java objects
   (`Expression.reads()`), and made ready for the reader: each field's key in UTF-8 and the
   reads of its value. Since 0.41 #3 they are found once for each of the first four sets of host
   functions that it is evaluated with (`Expression.reads(Bindings)`): without the functions, the
   call of one reads its context whole
   ([ADR 0016](0016-fields-read.md#amendment-what-a-call-may-reach-041-3)).
3. **The result never depends on the analysis.** The C API calls back for a field that was not
   written and for the map whole. A host function named after a built-in, which the analysis
   takes for the built-in, gets its argument whole. The tests prove it with a host that writes
   every other field and a field that no object has (`SOME` in `tests/host/mod.rs`), against
   the same evaluation on JSON text.
4. **The C API keeps the last buffer it read a level from**, which saves the table's lock on
   each call (17 ns).

Tried and dropped: a pattern `switch` replaced with `instanceof` tests, and strings encoded by
an ASCII loop (4 ns a character, slower than `getBytes`) or through a cache of 64 keys' UTF-8,
which distinct values evicted.

### Consequences

Microseconds per evaluation with `cargo xtask java-compare cases` over Java maps parsed by
Jackson, on the maintainer's Windows machine, Java 25.0.4: the median of three runs alternated
with the code before the change. The `Document` column, which this does not touch, measured
within 2.5% between the two, `recursion` aside:

| Case | Before | After | Change |
|---|---:|---:|---:|
| path | 1.68 | 1.68 | 0% |
| names over items | 66.8 | 30.4 | −54% |
| filter + aggregate | 153 | 98.6 | −36% |
| group-by | 243 | 142 | −42% |
| sort + map | 547 | 376 | −31% |
| strings | 179 | 139 | −22% |
| regex | 206 | 159 | −23% |
| number formatting | 48.5 | 56.0 | +16% |
| object constructor | 294 | 190 | −35% |
| transform | 716 | 696 | −3% |
| recursion | 863 | 889 | +3% |
| shipping rule | 484 | 235 | −51% |
| index into 10,000 items | 2.53 | 2.44 | −4% |
| index in a variable | 2.91 | 2.83 | −3% |

- **On the spike's documents** (`java-compare documents`, two alternated runs), `$sum(items.price)`
  takes 146 instead of 324 µs on 1,000 items and 19.6 instead of 43.9 ms on 100,000, now 2.7
  times as long as over a `Document`, against six times; `items[price > 98].id` 273 instead of
  407 µs; `items[0].name` 2.3 instead of 2.5 µs, the input's one field written with it.
- **On threads** (`java-compare threads`, one run each), `$sum(items.price)` on Java objects
  that Jackson parses from 100 items at each evaluation gives 98,085 evaluations per second on
  16 threads instead of 73,479, and 10,931 on one instead of 9,131.
- **Number formatting** takes 16% longer: `items[[0..19]]` reads the list of 200 items whole,
  so each item is written with the two fields the expression reads, and 20 are used. Since 0.27 #8
  the list is not read whole: 57.5 → 33.4 µs
  ([ADR 0010](0010-lazy-input.md#follow-up-a-predicate-that-picks-many-items-027-8)).
- **`$`** takes 1.00 instead of 0.75 µs: the input, a map of one field read whole, is written
  with that field, which the result, the input itself, does not need.
- **`recursion`** reads no input, and takes 3 to 4% longer with a `Document` too: the C API
  library's layout, not the reader.
- **Benchmark harness.** `cargo xtask java-compare` put every JAR in the harness's
  `target/deps` on the classpath, and a JAR of an earlier version stayed there: on Windows
  the harness loaded `jlens-0.24.0.jar`, built on 2026-10-25 at 0.25 #6, from the version bump
  of 0.24.1 on. The command now empties the directory first. In one run, that JAR measured
  within 4.3% of the code before the change on the cases above, over Java maps and over a
  `Document`, but for `names over items` over a `Document`, 9.6% faster: the Windows
  measurements from 0.25 #12 on are close, though not of the code they name. The performance
  page's Java tables were measured under Linux, whose order of `deps/*` is the directory's;
  0.26.0 measures them again.

## Results: a host's input that never ends (0.26 #9)

The C API reads a host's arrays and objects as the expression reaches them, and trusted the host
to bound them. A reader that answers a node with a level holding that same node, an array inside
itself, made `a.b` flatten arrays for ever. The Java package refuses a map or list inside itself
when its `Reader` writes it, so only a C API host that misses a cycle was exposed, and the
property test whose reader returns any bytes could hang, rarely.

- **Each node has a depth**, one more than the level that last wrote it (the input's level is
  depth 1), kept in a table by node number. Reading a node deeper than 1,000 levels, as deep as
  JSON text is parsed, fails with `U1004`. A node inside itself is written again at each read,
  one level deeper each time, so it stops there. The C API cannot tell a cycle from deep input,
  and the message names both.
- **The table stays as long as the levels.** The host numbers its nodes from 0 as it writes them,
  so a node numbered past the bytes of the levels read so far is out of the form and fails with
  `U1004`; before, it was only not held (the CI fix of 0.26 #4).
- **Over Java objects**, a map or list nested more than 1,000 levels deep fails with `U1004` when
  it is read. `$string($)` on input nested 2,000 or 100,000 levels still fails with `U1001`, as
  the core stops writing before it reads level 1,001, so the limits table does not change.
- **The cost** is a write per array or object of a level and a look-up per read. With
  `cargo xtask java-compare cases`, the median of three runs alternated with the code before,
  over Java maps each case took 0.5 to 4.4% longer (median 2.5%), and over a `Document`, which
  the change does not touch, 0 to 3.4% longer (median 0.9%): about 1 to 2%, within the 4.5% by
  which two builds of the same library differ (0.26 #7).

## Results: a reply in one call, and handles found without a lock (0.26 #10)

Beyond the evaluation, the C API took about 0.19 µs of the 0.44 µs `customer.name` took from
Java against a `Document` (0.26 #7). About 110 ns of it was the reply: a new buffer for it (an
allocation and the lock of the buffers' table), which Java then read with three more calls, its
address, its length and its release, each finding the buffer again behind that lock. The rest
was mostly finding the expression and the document, each behind the lock of its table, shared
by every thread.

- **The evaluations reply into a scratch buffer** that the host passes as a last argument
  (`jlens_evaluate`, `jlens_evaluate_document`, `jlens_evaluate_source`). A reply that fits is
  written at its start, and the export returns its length in the high 32 bits with the low 32
  bits 0, which no handle has: the host reads it with no further call. A reply that does not
  fit, any reply when the scratch is 0 or unknown, and the reply of a panic come in a buffer of
  their own, as before. The scratch is a buffer of the C API, known by handle, so Rust still
  dereferences no pointer the host gives it.
- **Java keeps a pool of scratch buffers** of 4 KiB in `Native`: 64 slots, chosen by the
  thread's id, each 16 entries apart so that two slots share no cache line. An evaluation takes
  its slot's buffer, or makes one when the slot is empty (another thread with the same slot, or
  an evaluation inside a host function's call), and puts it back, or frees it when the slot was
  filled meanwhile. At most 256 KiB stay, for the life of the process. A buffer per
  `ThreadLocal` was not chosen: virtual threads would each make one, and a host function that
  evaluates needs a second buffer on the same thread.
- **Each thread finds its objects again without the lock.** A table also keeps each entry's live
  handle where any thread reads it with one atomic load (chunks that double in size, made under
  the lock and never moved, so no `unsafe`). An evaluation looks the expression, document,
  options, bindings and scratch buffer up in a cache of its thread, at most eight objects, held
  as `Rc<Arc<T>>`: a hit is that load and a short search, and writes nothing other threads
  read, neither the table's lock nor the object's reference count. A miss takes the lock, as
  before. A removed object stays in a thread's cache until that thread next looks up in the
  same table, which drops what was removed; for documents, every export does it first, so a
  freed document is still dropped, with its conversions, once each thread that used it calls
  again.
- **The cost of one call**, timed from Rust: `customer.name` against a document, its reply read
  and freed, 383 → 273 ns (the evaluation and its encoding alone take 206 ns), `1` 300 →
  199 ns. Evaluations per second of `customer.name` on one `Document` shared by Java threads:
  on 1, 4, 8 and 16 threads, 2.2, 3.6, 1.3 and 1.0 million before, where 16 threads did less than
  one; 2.8, 5.7, 6.1 and 3.1 million with the scratch reply alone; 2.9, 6.7, 12.3 and 20.8
  million with the handles found without the lock (two runs of each, alternated).
  `java-compare threads`, whose evaluation of 100 items of JSON text takes about 43 µs, moved
  within its noise (±4%).
- **The cases**, with `cargo xtask java-compare cases`, the median of three runs alternated with
  the code before: on a `Document`, `customer.name` 0.47 → 0.34 µs, the indexes into 10,000
  items 0.78 → 0.70 and 1.10 → 1.05 µs, `recursion` 3.4% less, the other cases from 2.3% less to
  0.7% more; from JSON text and over Java maps, from 2.6% less to 1.7% more. Over Java maps
  parsed from JSON text by Jackson, `customer.name` and the indexes measured 1.7 to 2.1% slower,
  within the spread of their runs (`customer.name` 97 to 109 µs before, 102 to 105 µs after;
  the indexes 1.7 to 2.1 ms in both), where the scratch reply alone had measured
  `customer.name` 7% faster.

## Amendment: documents as variables (0.35 #7)

### Context

An evaluation took one `Document`, its input. An application that receives two documents as
JSON text, such as two versions of a record, or a record and a table it refers to, had to give
the other as a variable of `Bindings`: parsed into Java maps and lists, written to native memory
when the bindings are built, and converted at each evaluation as far as the expression reads it
([ADR 0019](0019-documents-from-rust-values.md#variables-of-evaluate_document)). That builds
bindings for each pair of documents, where bindings are made once to serve every evaluation, and
a field read of each item of an array converts the array. The core has bound documents to
variables since 0.21 (`evaluate_document_with`), with none of it.

### Decision

1. **The call** is `Expression.evaluate(Document input, Map<String, Document> documents)`, then
   with `Bindings`, then with `Bindings` and `Options`, and `evaluateJson` with the same
   arguments. A map, not a builder or a type of its own: the documents change from one
   evaluation to the next, so there is nothing to build ahead, and a map is what an application
   holds. A name is given with or without its `$`, as `Bindings.Builder` takes it. `null` as
   the input is no input, as `Document::undefined()` in the core: the expression runs on its
   variables alone.
2. **Precedence** is the core's: a document takes the place of a variable or a host function of
   the same name in the bindings, for that evaluation, and the bindings are not changed.
3. **The C API** gets one export, `jlens_evaluate_document_with(expression, document,
   documents, bindings, options, result, scratch)`, with `document` 0 for no input;
   `jlens_evaluate_document` stays as it is. `documents` is a buffer that lists the documents:
   their number, then the handle and the name of each. It is binary, not JSON text as the
   declarations of a language service are, as it is written and read at each evaluation. A list
   not in its form fails with `U2005`, and a document it names that was freed with `U2002`.
4. **The list may be the scratch buffer** of the same call: it is read whole before the
   evaluation starts and the reply is written after it, and the bytes after the last document
   are not read. Java writes the list at the start of the scratch it takes from its pool, so the
   documents cost no call beyond the evaluation's; a list of more than 4 KiB goes in a buffer of
   its own.
5. **Threads.** A thread converts a document the first time it evaluates with it, as the input
   or as a variable, and keeps the conversion until the document is closed, as before
   (0.25 #3): bound to a variable, a document is an `Rc` clone of that conversion.
6. **Left out.** Audits keep their variables in the bindings, as the core audits JSON values.
   An evaluation over Java objects takes no documents, as `evaluate_source` takes none in the
   core. A part of a document as a variable (`Document::pointer`) is not in the package either.
   The Python and WebAssembly packages are items of their own, when one is asked for.

### Consequences

- **What a `Document` saves is the conversion**, at each evaluation, of what the expression
  reads of the variable. On the M1, with `$table` the spike's document and a small document as
  the input (`cargo xtask java-compare variables`, a part of the harness run when named):
  `$table.items[0].name` takes 68 µs with the variable in `Bindings` and 0.6 µs with it a
  `Document` on 1,000 items, 8.3 ms and 0.8 µs on 100,000; `$sum($table.items.price)` 69 and
  8.3 µs, 9.2 and 3.4 ms.
- **A bound document costs 50 to 75 ns of a call**, read or not, timed from Rust: `1` takes
  129 ns against a document, 219 ns with one more bound and 269 ns with two. The list is copied
  in two allocations however many documents it names. About 17 ns were the core's, which put
  the root frame on its list of frames that may be part of a cycle for any array or object
  bound there; 0.35 #9 binds them without it, about 15 ns less for each evaluation.
- **`evaluate(Document)` with no documents** measures as in 0.34.0: `java-compare ab` on the
  documents and the cases marks no difference but `regex`, 5.4% faster
  ([`perf-0.35.md`](https://github.com/thkprado/jlens/blob/main/docs/notes/perf-0.35.md)).
- The robustness properties of the C API call the export with lists in their form, of
  documents live and freed, and with any bytes as the list.

## Amendment: the allocator's counters (0.40 #1)

### Context

The adoption's first report (2026-12-06) asked what native memory documents hold, to size a
budget of its own: jlens allocates through mimalloc inside the library, which the JVM does not
see, and the process's counters mix it with the heap. mimalloc counts the memory it commits
from the operating system whether or not it is built with statistics (`MI_STAT`), an atomic
addition at each commit and decommit, never at an allocation, and `mi_process_info` reads the
current count and the peak. It is a C function: the call takes an `unsafe` block, which neither
the exports module's exception nor the workspace's lint allows.

### Decision

Decided by the maintainer (2026-12-11):

1. **A second exception, for one call.** The C API's `allocator` module carries
   `#[allow(unsafe_code)]` for one `unsafe` block, which calls `mi_process_info` with null for
   every counter but the commit's two, each a local `usize`. `tests/no_unsafe.rs` checks that
   `unsafe` appears only there and in `#[unsafe(no_mangle)]`, that the block calls one function,
   mimalloc's, and that the two modules alone allow the lint. `libmimalloc-sys` becomes a direct
   dependency, with its `extended` functions; its `links` keeps the library the one `mimalloc`
   builds.
2. **The same in the Python package**, whose library has mimalloc too (ADR 0014): its lints
   lower `unsafe_code` to `deny` and its `allocator` module alone allows it, for the same call.
   Its Rust is not built by `cargo test`, so the C API's `tests/no_unsafe.rs` scans its files
   as well.
3. **A document's bytes without the allocator.** `Document::memory_size` in the core walks the
   document and adds what each allocation asked for, a part shared with another document
   counted as a share. The C API keeps a document's text and a conversion for each thread
   (0.25 #3), the same on every thread, so it counts one conversion once, on the first call that
   asks, by walking the caller's, and counts the threads that keep one as they convert it and
   drop it. The walk is not made when a document is made: on 16 MB of text it takes 20 ms, a
   quarter of the parse.
4. **No count at each allocation.** An allocator of the library's own around mimalloc, which
   would count each allocation, costs an atomic operation on the evaluation's path and an
   `unsafe impl GlobalAlloc`; mimalloc's counters cost neither.

### Consequences

- `jlens_document_memory`, `jlens_native_memory` and `jlens_native_memory_peak` in the C API,
  `Document.memorySize()` and `NativeMemory` in Java. On 19.7 MB of text, 80,000 items of eight
  fields, a whole document counted 5.4 times the text and the commit grew by 6.3: the allocator's
  rounding and the parse's leftovers, about a fifth more, which a budget adds as its margin
  (`docs/notes/perf-0.40.md`).
- The commit is the operating system's on Windows, and mimalloc's count of the memory it made
  writable elsewhere, which the kernel may not have backed yet: the guide says so. On Windows
  it is the whole process's, the JVM's memory included, as 0.40 #21 found: `mi_process_info`
  replaces mimalloc's count with the process's `PagefileUsage` there.
- Each conversion a thread keeps holds a reference to its document's count of threads, 8 bytes
  more, and adds and subtracts once when it is made and dropped.
- The exception lasted until mimalloc's crate read the count by a safe function
  ([0.41 #5](#amendment-mimalloc-37-on-every-target-041-5)).

## Amendment: mimalloc's arenas of 64 MiB (0.40 #21)

### Context

The adoption measured (2026-12-12) that on Linux the count of #1 read 0 until jlens first
allocated, then 1 GiB, and moved in steps of 1 GiB: where the system overcommits (Linux, and
macOS, where mimalloc assumes it), mimalloc reserves memory an arena at a time, 1 GiB, and
commits each arena whole (`arena_eager_commit` 2), so a document of 314 MiB changed nothing and
the count told nothing of what jlens held. With `MIMALLOC_ARENA_EAGER_COMMIT=0` the count
followed `memorySize()` within 12 to 13%. The plan's first answer, setting that option before
the first allocation, has a cost: committed whole, an arena is backed by transparent huge pages;
committed as it is used, in 4 KiB pages. Converting 126 MB of text faulted 211,000 pages
against 1,500, and took 19 to 40% longer (Linux arm64 in Podman on the M1 and x86_64 in WSL),
and evaluating against the document 7 to 15%.

### Decision

1. **Arenas of 64 MiB, committed whole**, on the targets that overcommit: Linux (glibc and
   musl, x86_64 and aarch64) and macOS (x86_64 and aarch64). The huge pages stay (1,500 faults,
   the same times) and the count grows in steps of 64 MiB; mimalloc doubles an arena's size
   every eight arenas, so the step stays near an eighth of what is held. Windows keeps
   mimalloc's arenas: there the count is the operating system's commit, which was never the
   arena's.
2. **A default of mimalloc's build, not a call.** `MI_DEFAULT_ARENA_RESERVE` (in KiB), given
   by the workspace's `.cargo/config.toml` as `CFLAGS_<target>`, which cc adds to `CFLAGS`. A
   default holds from the first allocation, which a `mi_option_set` at run time would have to
   come before: the Python package allocates while it is imported, the C API on any first
   export. No `unsafe` is added, and `MIMALLOC_ARENA_RESERVE` still overrides it. The Python
   package's `pyproject.toml` repeats the flags as maturin's `config`, for a build from its
   source distribution, which does not carry `.cargo/config.toml` (its test in CI read 1 GiB
   before). The `jlens`
   command, built from the same workspace, takes it too: on 90 MB of text it ran in the same
   time.
3. **Tests in a process of their own**, as the C API's test binary `native_memory`, the Python
   package's test in a subprocess and the Java probe in a new JVM: a small document reads less
   than 256 MiB. They fail without the define (1,024 MiB), so a build that loses it, an
   environment that sets the same `CFLAGS_<target>`, is found where it is tested.

### Consequences

- The count reads what jlens holds rounded up to an arena: the guide's document of 80,000
  items, 20.8 MB of text counted 5.2 times, took it from 64 to 128 MiB on Linux. It does not
  fall when a document is closed: the arena stays for the next allocations.
- The guides say how the count grows, and what the two variables change.
- mimalloc 3.7 counts what it hands out and not whole arenas: the flag is gone
  ([0.41 #5](#amendment-mimalloc-37-on-every-target-041-5)).

## Amendment: mimalloc's own count on Windows (0.40 #23)

### Context

#21 found that on Windows `mi_process_info` replaces mimalloc's count of committed memory with
the operating system's `PagefileUsage`, the commit of the whole process: the Java probe read
1,161 MiB for a document of 280 KB, the JVM's heap included. mimalloc 3, which Windows builds,
keeps its own count there too, which `mi_stats_get` copies into a structure of its statistics
and `mi_stats_get_json` writes as JSON text. `libmimalloc-sys` binds only the second.

### Decision

Decided by the maintainer (2026-12-13): on Windows the `allocator` modules of the C API and the
Python package read the count with `mi_stats_get`, which they declare, into a `#[repr(C)]` copy
of mimalloc's `mi_stats_t` (`MI_STAT_VERSION` 5, 4,368 bytes): its header, the two counts before
the commit's, the commit's at offset 64, and the rest as words. mimalloc compares the size and
version the caller sets with its own and, when they differ, writes nothing and returns false: a
mimalloc that changes the layout makes the count 0, never a wrong field, and the C API's test on
Windows that the count holds its own allocation fails. `mi_stats_get_json` would format every
statistic as text to be parsed for two numbers. The read copies the statistics and adds each
heap's under mimalloc's lock: 1.2 µs a call from Python, on demand, never by an evaluation.
`tests/no_unsafe.rs` checks one block per platform, each calling one function, and an `extern`
block that declares that one function, under `cfg(windows)`.

### Consequences

- On Windows the count is jlens's alone, as elsewhere. mimalloc commits memory there as it
  allocates, not an arena at a time, so it grows with what jlens holds: 2.8 MiB after Python's
  import, 130 MiB holding a document that `memory_size()` counts at 104 MiB. The tests that read
  the count in a process of their own run on Windows too.
- The guide's document, measured again with this count (`docs/notes/perf-0.40.md`): the commit
  grew by 5.9 times the text where #1 read 6.3 from the process's commit, so the allocator's
  share a budget adds is about a tenth, not a fifth.
- `mi_stats_get` and its declaration lasted until [0.41 #5](#amendment-mimalloc-37-on-every-target-041-5).

## Amendment: a limit on the documents' memory (0.40 #2)

### Context

The adoption measured (2026-12-12) documents of up to 183 MB under pods of 2 and 4 GiB: no
conversion alone ended the process, but their sum did, a second thread's conversion of a
183 MB document killed by the cgroup with no message. Its application reserves a multiple of a
document's text before converting it; an underestimate ends the process, as a conversion that
cannot allocate aborts it (*When native memory runs out* in the Java guide).

### Decision

1. **One budget for the process, counted by the conversions.** The core's `MemoryBudget` is a
   limit and an atomic count shared by threads. `Document::parse_within` and
   `Document::new_within` count each string, key, array and object against it before they
   allocate it, with the sizes `Document::memory_size` adds up, an array's or an object's room
   as it doubles; an object's index, past eight fields, is counted once the object is read. A
   conversion takes from the budget 64 KiB at a time, and gives back what it did not use, so
   that threads converting at once share the counter at a cost that stays out of the
   conversion's time. One that would pass the limit stops with `U1001`, gives back everything,
   and frees what it allocated; a document gives its bytes back when it is dropped.
2. **The text counts too**, before the C API copies it, or as it takes the host's buffer (which
   it then frees), and a Python value's JSON once made, as its size is known only then.
3. **Counted always, limited on demand.** The packages count whether or not a limit is set
   (a branch and an addition per value, about 3% of a conversion on the M1), so that a limit
   set later sees what is held, and `memorySize()` reads the conversion's count instead of
   walking it. No limit and no default until the application sets one. The core's plain
   `parse`, `parse_cut` and `new` are compiled without the counts (the seeds take a
   `const COUNTED: bool`), at their former speed.
4. **Not in the allocator.** Counting in a `GlobalAlloc` around mimalloc would see everything,
   but costs every allocation of every evaluation, and an allocation refused there aborts the
   process: the parser is where a refusal can be an error.
5. **One limit, not one per document** (the adoption's view, 2026-12-13): the application's own
   budget decides admission and bounds the sum; a limit per document could come later,
   compatibly.

### Consequences

- `Document.setMemoryLimit(long)` and `Document.memoryHeld()` in Java,
  `jlens.set_documents_memory_limit` and `jlens.documents_memory_held` in Python,
  `jlens_documents_limit` and `jlens_documents_held` in the C API.
- A refused conversion on another thread fails that thread's evaluation, which converts again
  at its next one. A conversion is given back when its thread drops it: in the C API at its next
  call once the document is freed, in Python at its next conversion, and at the thread's end.
- Evaluations, and allocations other than a document's, are not counted: the limit bounds the
  documents, not the process.

## Amendment: a document read without its `null` fields (0.40 #42)

### Context

The engine the adoption replaces takes `null` for absent, which JSONata does not: `null > 1`
fails with `T2010`, where a field that is not there gives nothing. The adopter therefore removed
the object members whose value is `null` before making a `Document`, rewriting the text in Java:
measured on documents of 17.7 to 54.8 MB (2026-12-19), that pass was 62 to 70% of preparing a
document, where the read that cuts it was 15 to 27%. The documents measured had no such member
(what the pass took from the first, half of its text, was indentation): the pass costs that on
any document, as it rewrites the whole text.

### Decision

1. **The parser drops them, on demand.** `DocumentOptions::drop_null_fields`, read by
   `Document::parse_with` in the core: an object's member whose value is `null` is not kept, at
   any depth, in a part read whole or cut, as if the text did not write it. So a key the text
   repeats keeps its last value that is not `null`, and a member dropped leaves no position
   behind. A `null` item of an array stays, as its place counts, and so do a document that is
   `null` and an object left with no member. Off by default: jsonata-js keeps them.
2. **A key is shared, and counted, once its value is known.** The parser takes the key as the
   text gives it (borrowed, unless it has an escape) and reads the value; only a member that
   stays has its key put in the table of shared keys and counted against a `MemoryBudget`
   (the amendment above), so a dropped member holds nothing and counts nothing, and the
   document counts what the text without those members would.
3. **Compiled apart.** The parser's seeds take a second constant, `DROP`, beside `COUNTED`:
   the plain `parse` and `parse_cut`, and the counted reads without the option, run the code
   they ran.
4. **Chosen when the document is made, applied by each conversion.** The C API's
   `jlens_document_new` and `jlens_document_take` take `flags` (1 drops them; another bit is
   refused with `U2005`, after the handles are checked), which the document keeps with its
   `Read`; every thread's conversion reads the text so. The text is kept as given: rewriting
   it would be the pass the option replaces, and the threads' conversions need it.
5. **Text only.** A document made from values, an input read through a host's reader, the
   bindings and `evaluateFromJson` are read as they are; Python and WebAssembly wait for an
   application that asks (0.40 #4's inventory).

### Consequences

- In Java, `DocumentOptions` (a record, `DEFAULTS` and `withDropNullFields`) and
  `Document.fromJson(text, read, options)`, for a `String` and for UTF-8 bytes.
- `memorySize()` and the documents' limit count the text with its `null` members, and the
  conversions without them.
- An expression cannot tell a field that was `null` from one that was not written: an
  application that needs both reads the document without the option.

## Amendment: Java only on the thread's own stack (0.40 #38)

### Context

Since the JAR of 0.25 #12, `upcall` ran a call back into Java on a new stack segment of 4 MiB
when less than 256 KiB was left, and an evaluation that the core's `grow` had moved onto a
segment called back from there; the reader's section above says the JVM runs them there. It
does not, safely. HotSpot checks the stack against the bounds it registered for the thread
where the VM calls into Java (`javaCalls.cpp`): a segment below them throws
`StackOverflowError` there, which the upcall cannot throw. The JAR workflow met it on Linux
aarch64 musl (2026-12-16): the process's first host function, on a thread of 128 KiB, ended the
JVM with exit code 1 and no message, as its first call links its upcall. Probed on x86-64, a host
function that loads a class ended the JVM the same way on Linux (glibc), on a thread of 128 KiB
and at 600 levels of recursion on a thread of 1 MiB (about 4 KiB a level, so deeper than the
core's room). On Windows, where `stacker`'s segments are fibers, the deep case was a fatal
`EXCEPTION_GUARD_PAGE`, and so was a Java recursion inside a host function on a thread of 128
KiB, where the JVM's own guard zones do not cover the segment.

Running the call on a thread the JVM knows of, with a stack of its own, would break what runs
on the evaluating thread: the `ScopedValue` that finds the evaluation's `Host` and `Reader`, and
a `JsonataFunction`, which works on its thread while its call runs and needs the evaluation's
values, which are not `Send`. Switching back to the thread's own stack would need `unsafe`, and
leaves less room than the JVM needs, as the core moves to a segment with 128 KiB left.

### Decision

1. **Java runs only on the thread's own stack, with 256 KiB left below the call.** Every
   export notes, in a thread-local, the address the thread's own stack ends at
   (`jlens_core::stack::remaining`, new) and the highest address an export was called from:
   the host calls in on that stack. `upcall` calls the host only when the stack pointer lies
   between them with `HOST_ROOM` (256 KiB) above the end, and returns `None` otherwise, without
   calling it. A host function's call fails with `U1001`, a read of a Java input with `U1004`,
   each with a message that names the stack and says what to do.
2. **On Windows, the stack is committed before the call.** Windows commits a thread's stack as
   it is touched in order, through a guard page; the JVM, entering Java, writes once 32 KiB
   below the stack pointer, the last page of its shadow zone. jlens's frames between the last
   Java frame and the call commit only as deep as they went, so the probe of this item found the
   JVM ended with an access violation (no `hs_err` file, or one in `getstatic`) on about one fresh
   thread in a few hundred, more after the JIT compiled the calls, on the thread's own stack and
   before this item too. `upcall` first calls a function whose frame is an uninitialized array of
   64 KiB, which the compiler's stack probe commits page by page, with no write and no `unsafe`.

### Consequences

- A host function or a Java input needs a thread of 256 KiB (Linux x86-64) to 272 KiB (Windows,
  macOS on ARM), and about 4 KiB more for each level a JSONata function recurses before it calls
  the host: about 160 levels on a thread of 1 MiB on Windows, 200 on Linux and on macOS. Deeper
  recursions that called the host
  from a segment now fail with `U1001` where they ran, or ended the JVM; the Java guide's
  *Threads* gives the table.
- An evaluation that needs no call back is unchanged: the core still grows its stack, and a JSON
  or `Document` input is read without calling back.
- The note costs each export one thread-local read and a compare; the refusal's check, each call
  back a few instructions, and on Windows a probe of 16 pages already committed.

## Amendment: mimalloc 2 on Windows too (0.40 #39)

### Context

#38's test, 300 fresh threads that each call a host function, ended the JVM on Windows in two
full runs of the Java suite out of two: an access violation in `mi_thread_init`, at the thread's
first allocation, a thread-local heap whose thread data was still null (mimalloc#1324 and
#1356, fixed in mimalloc 3.4.4 and 3.4.5). `libmimalloc-sys` 0.1.49, the newest on crates.io,
bundles 3.3.2, which Windows had kept ([the allocator outside
Windows](#the-allocator-outside-windows-025-11)) for being up to 18% faster there on JSON text.
The maintainer waited for upstream's own crate until the plan's measure (2026-12-16); on
2026-12-19 it was not published (upstream's `contrib/rust` on `dev3` holds crates of the names
jlens already uses, at 3.7.3).

### Decision

Decided by the maintainer (2026-12-19): mimalloc 2 (2.3.2, the crate's `v2` feature) on Windows
too, in `jlens-capi` and `jlens-python`, so that every target builds the same allocator: one
dependency in each `Cargo.toml`, where there were two by target. A git dependency on upstream's
crates was set aside: they have the names of the crates the `jlens` command uses, and mimalloc
3.7 never ran the glibc regression tests. The `jlens` command keeps mimalloc 3, as before.

The count of native memory on Windows is still read by `mi_stats_get` (#23), into mimalloc 2's
`mi_stats_t`: `MI_STAT_VERSION` 4, 4,168 bytes, the commit's count at offset 64 as in mimalloc
3's. mimalloc 2's defaults are kept there. Two settings that change what the count reads were
measured and left (`docs/notes/perf-0.40.md`): segments committed as their pages are used
(`MI_DEFAULT_EAGER_COMMIT=0`, a default of the build) make the count drift above what is
committed, 393 MiB counted with 140 MiB committed by the whole process; and memory returned at
once (`MIMALLOC_PURGE_DELAY=0`, which only the environment or a call to mimalloc sets) keeps the
count equal to the commit, but JSON text and conversions take 11 to 43% longer.

### Consequences

- The fault is gone: with the test's loop back at 300 threads, the Java suite ended the JVM in
  two runs of two with mimalloc 3.3.2 and passed twelve of twelve with mimalloc 2. The Python
  package, which built the same mimalloc 3.3.2, never showed it (240,000 short-lived threads in
  three shapes); `test_many_short_lived_threads` guards it all the same.
- Time on Windows, the packages before and after (`python.py ab`, `cargo xtask java-compare
  ab`, five rounds, the Ryzen left idle): against a `Document`, and with Java objects or Python
  values in, nothing slower that the runs settle (within 5%; `path` 7% faster in Java). With
  JSON text in, Java's evaluations take up to 5% longer on documents of 1,000 and 100,000
  items and 5 to 14% on eight of the benchmark's cases, below what 0.25 measured. On several threads
  mimalloc 2 does better: 2,000 rules evaluated by 8 and 16 threads make 7 to 10% more
  evaluations a second.
- On Windows mimalloc 2 commits a segment of 32 MiB at a time, whole (a later thread's first as
  it fills):
  `NativeMemory` and `jlens.native_memory()` read 32 MiB once the library is loaded (2.7 MiB
  with mimalloc 3) and move in such steps; a document counted at 115 MB took the count to 128
  MiB (123 with mimalloc 3), and five threads converting 15 MB of text made a peak of 640 MiB
  (572).
- The count there may read below what the process has committed for jlens: mimalloc 2 takes a
  segment freed while partly committed out of the count at once and decommits it at a later
  purge, which a quiet process may not reach. After six threads that had converted a document
  ended, it read 64 MiB with 190 MiB committed, in every cycle of forty; mimalloc 3's count was
  the process's commit at every step, and never lowered. The guides say so, and to read the
  process's own counters beside it on Windows; the maintainer kept the count so (2026-12-19). Reading the count takes 0.44 µs from Python,
  where mimalloc 3's took 1.5.
- Every target can move back to mimalloc 3 once crates.io has a `libmimalloc-sys` whose
  mimalloc passes the three regression tests: the two that load the library on a thread that
  ends, and the 300 fresh threads. 3.7.3 does ([0.41 #5](#amendment-mimalloc-37-on-every-target-041-5)).

## Amendment: a host function's call in an area of its own (0.40 #47)

### Context

A host function's call crossed in two buffers by handle, as every other byte does ([host
functions](#host-functions-025-7)): Rust wrote the arguments in a new buffer and gave its handle to the call
back; Java asked that buffer's address, then its length, made a buffer for the reply and asked
its address; Rust took the reply's buffer and freed both. Each step finds the buffer in the
table of buffers, under the lock every thread shares: seven locks a call, and four crossings
from Java into Rust inside the call back. What a thread remembers of the objects it found
([0.26 #10](#results-a-reply-in-one-call-and-handles-found-without-a-lock-026-10), 0.40 #45)
cannot find them, as both buffers are new at each call.

The adoption's reproduction showed it (2026-12-19): rules whose filter calls a host function
for each item of a list, evaluated by a pool of 20 threads on four processors, took ten times
longer at the 95th percentile than on one thread, where the same rules without the call took
twice. A thread that loses its processor while it holds the lock keeps the others asleep
until it runs again.

### Decision

A call has an **area**: bytes of Rust's, on the calling thread, which the call's frame holds
(the frame of a scoped thread-local that `jlens_call` already found a call by). The call back
is

```text
function(context, index, frame, area, area_len, arguments_len) -> reply_len
```

The arguments are the first `arguments_len` bytes at `area`; the host writes its reply at the
area's start and returns the reply's length. `jlens_call` takes the arguments of the function
it calls from the start of the same area, by their length, and writes its reply there, the
length returned as an evaluation returns the length of a reply in its scratch buffer.
`jlens_area(frame, len)`, new, makes the area at least `len` bytes, the bytes it held kept,
and tells its address: for a reply, or a call's arguments, that the area is too small for.
Rust makes the area as large as the arguments need, 4 KiB at least, and larger for a call's
reply that needs it; Java then asks where it is. A thread keeps the area of its last call for
its next, up to 64 KiB.

It is the boundary's rule in the form the reader's key already had: the host gets an address
of bytes that are Rust's, valid during the call, and Rust reads no pointer it is given. The
tests' host functions, written in Rust, cannot use an address without `unsafe`; they reach
the area with `host::with_area`.

Set aside: buffers by handle kept in a table of the thread's own (two kinds of handle, and the
crossings stay); the reply in a buffer by handle when it does not fit the area (the lock back
for the calls with large results).

### Consequences

- A call takes no lock of any table, and neither does a call of a function received: a test of
  the C API counts them (`handles::locks()`). A call is one crossing, the call back itself,
  where Java called Rust four times inside it.
- On the M1 (`cargo xtask java-compare ab`, five rounds, `functions`, added by this item: 49
  rules that call a host function for each item, by the tasks of a pool, each making a
  document, evaluating the rules and closing it): an evaluation of the 49 rules against a list
  of one item on 8 threads, 1,614 → 148 µs at the median and 2,112 → 427 µs at the 95th
  percentile; a round of 140 documents 549 → 52 ms, where one thread took 306 and takes 244;
  on 40 threads the 95th percentile 16.1 → 0.45 ms. One call on one thread 0.91 → 0.60 µs.
- Under Linux on four processors (WSL on the Ryzen, in use; eight rounds), 20 threads: the
  95th percentile 6.5 → 0.42 ms, the median 283 → 218 µs, a round 152 → 106 ms; one call 0.99 →
  0.69 µs.
- The same rules without the call, against a `Document`, are as they were on both, and so are
  the comparison's other cases on the M1 (within −3.5% and +1.2%). Measured beside them, an
  evaluation against Java objects still takes the lock five times, as read in the code (the
  reader's buffer made, found and freed), and on eight threads it takes 3.6 to 3.9 times what
  it takes on one, the lock's part in it not shown: 0.40 #48.
- The C API's call back and `jlens_call` changed their arguments; the C API is not published,
  and the Java package's API is unchanged. `docs/notes/perf-0.40.md` has the tables.

## Amendment: an evaluation's input in its scratch buffer (0.40 #48)

### Context

#47's measure met the same lock on another path. An evaluation against JSON text copied the
text into a new buffer and freed it afterwards: Java made the buffer and asked its address,
Rust found it, Java freed it, four locks of the table of buffers. One against Java objects
made a buffer for the reader's levels the same way, which Rust checked, found for the input's
level and found again for the levels the reader returned: six, five when the reader was not
called back. An evaluation against a `Document` takes none
([0.26 #10](#results-a-reply-in-one-call-and-handles-found-without-a-lock-026-10), 0.40 #45).

On the M1, 49 rules evaluated against the Java objects of a small input by the tasks of a pool
of 8 threads took 3.9 times what they took on one thread, and against its JSON text 1.5 times,
where against a `Document` they took 1.07 times; with 40 threads the 95th percentile was 12 and
11 ms, against 0.3 for a `Document`.

### Decision

The **scratch buffer** of an evaluation, which the host keeps on a thread from one evaluation
to the next and which the C API finds in that thread's cache, holds what the evaluation reads
first as well as its reply:

- `jlens_evaluate(expression, input, input_len, bindings, options, result, scratch)` reads its
  JSON text in the first `input_len` bytes of buffer `input`, which may be `scratch`;
- the input's level given to `jlens_evaluate_source`, and the levels its reader returns, may
  be `scratch`: a level says its own length;
- the list of the documents bound to variables already could (0.35 #7).

Each is read before the next thing is written there: the text is parsed before the evaluation
starts, a level is decoded before the reader is called again, and the reply is written once
the evaluation is over. The C API finds any buffer of an input in its thread's cache
(`buffers::get`, `buffers::with_cached`), not the scratch buffer alone, so a host that keeps
another buffer for its inputs takes no lock either.

The Java package writes them in the scratch buffer of its thread's slot (`Native.evaluate`,
`Native.evaluateSource`, `Reader`). That buffer is 4 KiB when made and grows to the inputs
written in it, up to 64 KiB: a longer text has it replaced by one of the next power of two
before the evaluation; a level that does not fit goes in a buffer of the reader's own, at least
twice as large, which takes the scratch buffer's place once the evaluation is over. A text or
a level past 64 KiB has a buffer of its own, made and freed by its evaluation, as before.

Set aside: an area at an address for the reader's levels, as a host function's call has (the
input's level is written before the evaluation starts, where no call back carries an address;
written by a call back of its own, it would be refused on a thread with less than 256 KiB of
stack, where a small input written with its contents is read today); the text read at an
address of Java's (Rust reads no pointer it is given); a second buffer kept by each thread for
its inputs (twice the memory kept, for what one buffer does in turn).

### Consequences

- An evaluation against JSON text or Java objects whose input fits its thread's scratch buffer
  makes no buffer and takes no lock of any table, which a test of the C API counts
  (`handles::locks()`), each kind of level and the text in the scratch buffer or in another
  buffer the thread keeps. It is one crossing from Java, where it was four.
- On the M1 (`cargo xtask java-compare ab`, five rounds, `functions`, which gains the rules
  against JSON text): an evaluation of the 49 rules against the Java objects of one item on 8
  threads, 522 → 132 µs at the median and 1,065 → 391 µs at the 95th percentile, and against
  its JSON text 167 → 111 µs and 680 → 329 µs; on 40 threads the 95th percentile 12.2 → 0.42 ms
  and 10.6 → 0.35 ms. On one thread 134 → 126 µs and 113 → 106 µs. The rows against a
  `Document`, and those of the host function's call, are as they were.
- Under Linux on four processors (WSL on the Ryzen, in use; eight rounds), 20 threads took
  what one thread took before the change, and both take 4 to 7% less: 239 → 223 µs at the
  median against Java objects, 206 → 195 µs against JSON text. The wait at the lock was the
  M1's.
- The scratch buffers the Java package keeps for the life of the process are at most 4 MiB
  (64 slots of up to 64 KiB), where they were 256 KiB.
- The table's lock is still taken where a buffer is made: a `Document` made from JSON text and
  closed (eight locks and one, twelve and one with a `Read`, once a document), a reply longer
  than the scratch buffer (four), an evaluation inside a host function, whose thread's scratch
  buffer the outer evaluation holds (three an outer evaluation), and an audited evaluation.
  None showed in a measure; they are among the roadmap's candidates.
- `jlens_evaluate` takes a new argument, and a length past the buffer's fails with `U2005`
  (`input`); the C API is not published, and the Java package's API is unchanged.
  `docs/notes/perf-0.40.md` has the tables.

## Amendment: the scratch buffer grows to its replies (0.40 #49)

### Context

#48 left a reply longer than its thread's scratch buffer in a buffer of its own: Rust makes
it, Java asks its address and its length and frees it, four locks of the table of buffers
for any input, which a test of the C API now counts. The Java package's scratch buffers were
4 KiB and grew only to the inputs written in them, so an evaluation against a `Document`,
which writes nothing there, took those locks for each result past 4 KiB.

On the M1, 49 rules that each give a text of 5 KiB, evaluated against a `Document` by the
tasks of a pool of 8 threads, took 2.7 times what they took on one thread, where the same
rules with a short result took 1.08 times; with 40 threads the 95th percentile was 12.8 ms.

### Decision

A thread's scratch buffer grows to its replies as it grows to its inputs. When a reply came in
a buffer of its own and is no longer than 64 KiB, the Java package (`Native.fitting`) makes a
scratch buffer of the next power of two and frees the old one, once it has copied the reply:
the thread's next reply that long is written in the scratch buffer. After an evaluation
against Java objects, the reader's own buffer takes the scratch buffer's place only when it is
the larger of the two. A buffer that cannot be made leaves the old one, as the evaluation has
its reply. A reply past 64 KiB comes in a buffer of its own, as before. The C API does not
change: a host chooses the length of the scratch buffer it gives.

Set aside: the reply's own buffer kept as the scratch buffer (no lock more when it grows, but
a buffer exactly as long as that reply, which the next longer one does not fit); a reply's
buffer made larger by Rust for that use (the host would need the reply's length apart from
the buffer's); scratch buffers of 64 KiB from the start (4 MiB kept whether or not the replies
are long).

### Consequences

- An evaluation whose reply fits what its thread's scratch buffer grew to takes no lock,
  whatever its input. The growth takes three more, once for each doubling of a slot's buffer:
  the new buffer made, its address asked, the old one freed.
- On the M1 (`cargo xtask java-compare ab`, five rounds, `functions`, which gains the rules
  that give 5 KiB against a `Document`): an evaluation of the 49 rules on 8 threads, 400 → 152
  µs at the median and 818 → 368 µs at the 95th percentile; on 40 threads 1,169 → 159 µs and
  12.8 → 0.42 ms; on one thread 146 → 145 µs. The other rows are as they were.
- Under Linux on four processors (WSL on the Ryzen, in use; eight rounds), 20 threads took
  what one thread took before the change, as with #48, and both take 3 to 4% less: 246 → 236
  µs at the median.
- The harness's order hid the wait at first: run after the forms against Java objects and
  JSON text, whose inputs had made the slots' buffers grow to 16 KiB, the replies of 5 KiB fit
  with the old JAR too. An application whose inputs are longer than its results, and are not
  documents, did not meet the lock; one that evaluates against `Document`s met it for each
  result past 4 KiB.
- The scratch buffers kept are still at most 4 MiB (64 slots of up to 64 KiB).
- The table's lock is still taken for a reply, or an input, past 64 KiB (four an evaluation),
  and where #48 left it. `docs/notes/perf-0.40.md` has the tables.

## Amendment: a slot of scratch buffers keeps four (0.40 #50)

### Context

The Java package keeps its scratch buffers in 64 slots, chosen by the thread's number, and a
slot kept one buffer. An evaluation that found its slot empty, another thread of the slot
being in an evaluation, made a buffer of 4 KiB, and the release that found the slot filled
freed one: three locks of the table of buffers. A reply past 4 KiB did not fit the new buffer,
so it came in a buffer of its own (four more) and `Native.fitting` made a larger scratch
buffer (three more), which a release then freed as often. #49 read it in the code, and no
harness met it: a pool's threads, numbered in a row, have a slot each, up to 64 of them.

Two threads share a slot when their numbers are a multiple of 64 apart. Threads that an
application makes at different moments are numbered as chance has it: of 8 that evaluate at
once, each has another on its slot 10 times in 100; of 64, 63 times. An evaluation inside a
host function always found its slot empty, the thread's buffer being the outer evaluation's.

On the M1, a probe made threads until their numbers fell on one slot and had each evaluate
one expression against a `Document` 400,000 times, beside as many threads on slots of their
own. With a result of 5 KiB, two threads of a slot made a buffer in 31% of their evaluations
and took 10% more time than apart; four, in 64%, and 1.8 times the time; eight, 4.2 times.
With a result of one boolean they seldom made one (under 0.5% of the evaluations, and 4% more
time, up to four threads; 7% and 1.7 times with eight). `cargo xtask java-compare functions`,
which gained a pool of 200 threads and virtual threads, one a task, their numbers apart, met
it seldom, as its tasks are short: against the same package with 1,024 slots, only the 95th
percentile of the rules that give 5 KiB, on 200 threads, was marked (501 → 475 µs).

### Decision

A slot keeps up to four buffers (`PLACES`), in entries of the pool's array beside one another;
the slots are 32 entries apart, so that no two share a cache line wherever the array's lines
start. An evaluation takes the buffer of its slot's first place, as before; when that is
empty, one from the three others; and makes one only when the four are empty. Its release
puts the buffer in the slot's first empty place, and frees it only when the four are filled.
A slot so has as many buffers as its threads that were in evaluations at once, four at most,
and they stay. The look in the other places and the search for an empty one are methods apart
from `acquire` and `release`, which every evaluation runs.

`Native.fitting` tells a buffer that the C API could not make by its handle, 0, and catches
nothing: the `OutOfMemoryError` it caught since #49 was also one of Java's heap.

Set aside: a buffer looked for in the next slots (it is another thread's, which then finds
its own slot empty, and two processors write one cache line); more slots (with 1,024, the
measure's other side, threads numbered by chance meet sixteen times less often, not never,
and virtual threads leave a buffer in each); 256 slots whose threads look in three others
(threads 64 numbers apart would share no cache line, but a slot would keep a buffer for every
thread that fell on it, whether or not they evaluate at once); one buffer a thread
(`ThreadLocal`), set aside in 0.26 for virtual threads and for the evaluations inside host
functions.

### Consequences

- Up to four threads of a slot that evaluate at once make a buffer each at most, and a second
  when it grows to its replies, which a JUnit test counts (`Native.scratchesMade`): with one
  place a slot, four threads made 63,150 in 80,000 evaluations with a result of 5 KiB (the
  Ryzen).
- On the M1, the same probe: two threads on a slot with results of 5 KiB take 801 ms where
  they took 858 (775 on slots of their own), four 939 ms where they took 1,516 (842), eight
  1,931 ms where they took 5,665 (1,318); with a result of one boolean, eight take 594 ms
  where they took 895 (503), and two and four take what they took. Under Linux (WSL on the
  Ryzen, in use), where the lock costs less, eight threads on a slot with results of 5 KiB
  take 2,196 ms where they took 3,594 (1,925 apart), and four take what they take apart
  (1,339 ms), where they took 8% more.
- `java-compare functions` on the M1, nine rounds: no row marked, the two new pools within
  −2.6% and +4.8%, their rounds within −0.3% and +1.1%.
- An evaluation inside a host function takes no lock either: its buffer stays in the slot
  beside the outer evaluation's, where one was made and one freed at each outer evaluation.
- The scratch buffers kept are at most 16 MiB (64 slots of four buffers of up to 64 KiB),
  where they were at most 4 MiB. A slot has more than one only once two of its threads were
  in evaluations at once, so a pool whose threads have a slot each keeps what it kept.
- Left: threads of one slot that evaluate at once still write one cache line, which on the M1
  costs four of them 3 to 12% against slots of their own; and more than four of a slot at
  once still make buffers (eight on one slot, with results of 5 KiB, in 8% of their
  evaluations). `docs/notes/perf-0.40.md` has the tables.

## Amendment: a thread points to what it found, and holds none of it (0.40 #73)

### Context

A thread finds the expressions, bindings, options and buffers it uses again in a cache of its
own, without the lock of their table
([0.26 #10](#results-a-reply-in-one-call-and-handles-found-without-a-lock-026-10)). The cache
held each object, freed or not, until the thread's next call of any export. That was the last
eight a thread had used until 0.40 #45, which had it keep every one, so that threads evaluating
thousands of expressions in turn take no lock. A thread that goes idle makes no next call: each
of a pool's held all it had used, which the application had closed since. Six threads, each
idle once it had used a hundred `Bindings` of 20,000 texts, held 1,286 MB of native memory,
where the first held 225.

The cache cannot point to the objects weakly in the plain way. A weak pointer is followed by
raising the object's count of owners, and lowered after the evaluation: two writes of the one
count that every thread evaluating the same expression shares, which 0.26 #10 took away. On the
M1, eight threads evaluating one expression then took 224 ns an evaluation, where they took 35.

### Decision

A thread has a **share** of each object it found (`Share`, in `handles.rs`): the object's
pointer behind a count of the thread's own. The object's entry in the table owns the shares, the
thread's cache points to its own weakly, and an evaluation owns it while it runs, so that what
an evaluation writes is a count that no other thread writes. Freeing an object takes it and its
shares out of the table: it is dropped there, by the thread that frees it, or by the last
evaluation that runs with it.

A thread makes its share the first time it finds the object, under the table's lock, as it
already took it. The shares of threads that ended are dropped when an entry's list of them is
full, so that a server that makes a thread for each request keeps no more of them than twice the
threads it had at once.

Set aside: a limit on what a cache holds (the lock again past it, and an idle thread still holds
that much); a thread that empties the others' caches (each would need a lock of its own, taken at
every call); a call that an application makes on its idle threads (it cannot reach the carriers
of virtual threads); the buffers held as before (they are emptied when freed, whoever points to
them, so nothing was wrong with them, but one kind of cache is simpler, and holding them saved
no time that shows).

### Consequences

- Of each object that others freed, an idle thread keeps the pointer by which it found it, until
  its next call: a part of the 70 bytes that the object takes in each thread while it lives. The
  six threads above hold 352 MB, as when each makes another call: what the allocator keeps for
  each thread.
- On the M1 nothing is slower: 2,000 rules evaluated in turn by 8 threads, 2.46 million
  evaluations a second before and after, and every row of `java-compare rules` within −0.4% and
  +2.4% in favour of the change. On x86_64 an evaluation runs 18 to 44 instructions more, of
  2,600 to 8,700, two of them atomic for each object it finds: 10 to 12 ns on the Ryzen, 1% of
  a short evaluation against JSON text and 4% of the shortest against a `Document`.
- A thread's conversion of a `Document` still waits for that thread's next call: it is not
  `Send`, so no other thread can drop it ([0.25 #3](#freed-documents-025-3)).
- `tests/idle_memory.rs` holds the memory of a pool's idle threads, and the unit tests of
  `api.rs` and `handles.rs` see an object of each kind dropped while a thread that used it is
  idle.

## Amendment: a view is asked for what the evaluation reaches (0.41 #14)

### Context

A level of the input is written with the fields of its maps that the expression reads anywhere
([0.26 #4](#amendment-maps-written-with-what-the-expression-reads-026-4)), which saves a call back
for each. The guide told applications that a map may compute its values, and is asked for a field
when the expression reads it. The two did not agree: over 1,000 rows that fetch their customer when
asked for it, `rows[id = 5].customer.name` asked every one, a query each where one would do. A list
that is not `RandomAccess` was read whole for one item or for its length, 100,000 items of an
`AbstractList` for `$count(items)`.

### Decision

A map or list that **holds its values** is read ahead, as before. Any other is a **view**, asked only
for what the evaluation reaches, and once: `Reader` keeps a view's answers for the evaluation, as the
core asks again for a string or a number each time the expression reads it. The class tells one from
the other (`Stored`):

- **The JDK's maps and lists hold them**, and so do those of the classes that extend one and leave
  `get`, `containsKey`, `entrySet`, `size` and `iterator` as they are. They are listed, not told by
  their class loader, as the JDK has views too: the lazy lists and maps of JEP 502 compute. The
  seven most common are compared first, as making an instance of each of the others takes 4 ms of
  the first evaluation of a JVM over Java objects.
- **A map of another class that is `Serializable` holds them**, as what it answers can be written out
  with it. Gson's, Guava's, Spring's and MongoDB's are, and the views of those libraries, or one
  written over `AbstractMap`, are not. This is a guess that favours time: a list of another class is a
  view, as Guava's `Lists.transform` computes its items and is `Serializable`.

An item is read by its index when the list is `RandomAccess`, or is an application's that extends
`AbstractList`, which stands on `get`; another declines, and is read whole, in its order. Every list
tells its length.

A view may also nest without end, as entities that refer to each other do when each map is made as it
is asked for: the check for a cycle never sees the same map twice. `Writer`, which writes a value
whole for a variable, a host function's result, the arguments of a `JsonataFunction` and an audit's
input, stops at 1,000 levels with the `U1001` that the C API would give, where it filled the heap. And
a view throws what it likes, a checked exception or an `Error` too: `Reader` catches any at the
input's first level, as it did below it, so that a value the evaluation does not reach does no harm.

Set aside: asking every map field by field (one that holds its values took 1.5 to 3 times as long); a
marker by which an application tells its views (the default must be right for those who do not know of
it); reading ahead, from a view, the fields that an evaluation reads for certain, which takes an
analysis that `reads` does not make.

### Consequences

- `rows[id = 5].customer.name` asks one row for its customer, `items[0].id` one item of 100,000 of an
  `AbstractList`, and `$count(items)` none.
- A wrapper of `Collections` around a view counts as holding its values, though it does not: more
  often it wraps what an object stores, for its callers to read.
- A map that holds its values and is neither the JDK's nor `Serializable` takes 1.5 to 3 times as long
  to read. The guide says how to have it read ahead.
- What holds its values is read as before. On the M1, the benchmark's cases over Java objects made once take
  2% more time in the median. The smallest evaluations, of 1 µs, take 25 to 50 ns more, of which the
  check of the class takes none that shows (`docs/notes/perf-0.41.md`).

## Amendment: the native library's file, and its version (0.41 #14)

### Context

The loader named the library's directory after the SHA-256 of its bytes, and trusted the file it found
there by its size. On Windows it checked neither whose the directory was nor who could write to it,
taking the temporary directory for the user's own. `C:\Temp` is not, nor is a service's: another user
of the machine could put a library of theirs there, and the process ran it. A file of the right size
and other bytes, as a power failure leaves, failed every JVM until someone deleted it. The JDK opens
no library whose path the system's code page does not write, such as `Łukasz` on a Western European
Windows, and the error did not say how to go on. And a JAR shaded again with an older library of
jlens's ran it under the new classes without an error.

On Linux, the loader knew musl by `/ld-musl-`, which is how Alpine names the one file that musl's C
library and its dynamic loader are. musl installs itself as `libc.so`, with that name a link to it, as
Debian and Ubuntu keep it: a JVM built for musl took glibc's library there, which does not load. And
the loader read what the process has mapped by `Files.lines`, which fails on a thread that was
interrupted: a JVM on Alpine whose first evaluation ran on one took glibc's library too, and a class
that failed to load its library never works again.

### Decision

- **On Windows too, the directory is the user's alone**, by its owner and the entries of its access
  list (`AclFileAttributeView`). The user is the owner of a file the process makes, and the process's
  user by name, as what an administrator's process makes is the administrators'. Whoever may write
  to Windows's own directory, the system and the administrators, may write here: no group is asked for by
  name, as Windows translates them. A directory of the user's that lets others in, as one made in a
  shared temporary directory does, is closed to them, and what it holds is checked after that; another
  user's is refused, as its owner can open it again. A volume without access lists leaves nothing to
  check but the content.
- **The file is read before it is loaded**: its length and its CRC-32 are the JAR's, or it is written
  again. The checksum is against damage, as the permissions are against others. The directory is
  named after both. SHA-256 took 40 to 60 ms of a JVM's first evaluation, as the JDK's code for it runs
  interpreted there; the CRC-32 of the same 5 MB, which the JVM has in its own code, takes 4.
- **Both are read in the JAR's directory**, which lists them for each of its files, so that only the
  JVM that copies the library inflates it, some 35 ms on Windows. A JAR inside an application's, as
  Spring Boot packs it, lists them too; where the classes are in a folder, the library is read
  there. What is inflated is compared with the list, as the JDK does not compare it: a JAR with one
  byte of the library changed ended the JVM as the library was loaded.
- **A path the JDK cannot open** is opened by Windows's `LoadLibraryW`, called as the library is.
- **musl is told by either name**, read as an interrupt does not stop, and the wait for another JVM's
  copy of the library is as long on a thread that was interrupted.
- **The library tells its version** (`jlens_version`) and the classes theirs (`Native.VERSION`):
  another's is refused with an `UnsatisfiedLinkError` that names both. The classes hold it as a
  constant, since a resource could come from another JAR, as the library did, and `cargo xtask java`
  checks that it is the workspace's.
- **Every error of the loader names the ways out**, `java.io.tmpdir` and `jlens.library`.

### Consequences

- `LoaderTest` starts JVMs of its own on a damaged file, a truncated one, a damaged JAR, a directory
  open to others, one of another user (for an administrator, as in CI), a path of another alphabet
  and a library of another version; and eight JVMs at once, half of them on a thread that was
  interrupted, which leave one library and no other file. The whole suite passes on a JVM built for
  musl under Ubuntu, too.
- The first evaluation of a JVM takes less time, though it checks more, as neither SHA-256 nor
  `Files.createTempFile` (25 ms for its first random numbers) is on its path, nor on Linux a stream
  over the lines of what is mapped (11 ms more than a loop), nor the library in the JAR once it was
  copied: with the library there, 96 ms on the M1, where it took 124, and on the Ryzen 147 under
  Windows and 187 under Linux, where it took 176 and 240; when it is copied first, 222, 185 and 232,
  where they took 251, 220 and 263.

## Amendment: a class loader collected, and a collection before the limit refuses (0.41 #14)

### Context

A server deploys an application again in a class loader of its own, and drops the old one. None that
had used the package was ever collected, 20 of 20 after 30 collections, with all that the
application's static fields held. Three things kept them: the stubs of the two calls back, made in the
global arena, which keep their targets; the `Cleaner`, whose thread keeps what each object has it do,
a `record` of the package's, until the object is found, and an object in a static field is not
found while its class loader is kept; and a static map of the host functions of the open bindings.

The `Cleaner` has another gap. A document's object is a few bytes of the heap, so that the heap never
asks for the collection that would find it: 300 documents of 914 KiB, dropped without being closed,
held 2.6 GB of native memory with no collection and 28 MB of heap in use. The documents' limit
([0.40 #2](#amendment-a-limit-on-the-documents-memory-040-2)) then refused every new one, though none of
those that held the memory could be reached.

### Decision

**Nothing outside the package's own static fields keeps its classes.** The stubs live in an automatic
arena and find their methods through a weak reference, which the package's static fields hold. What
frees an object is made of the JDK's classes alone: the task by which a `CompletableFuture` has a
handle accepted by a `Consumer`, which `MethodHandleProxies` makes over the downcall. Host functions are
kept by their `Bindings` and by the `Host` of an evaluation that runs with them.

**What the documents' limit refuses is tried again, once**, after a collection that found documents
(`Room`), as the JDK does for its direct buffers. It refuses once the threads' conversions have made
no room ([below](#amendment-conversions-make-room-for-one-another-041-14)), before an evaluation runs, so that
no host function runs twice; it is told from a size limit met during one by the token `documents`, which
the core now gives it, and by its lack of a position, as a host function named `documents` gives its
errors that token too. The thread refused frees what the collection found: the package keeps a weak
reference to each open document, which the collection clears before it ends, where the `Cleaner`'s
thread comes to it some time later, and tells no one when it is done. The call by which either frees a
document counts it (`jlens_document_dropped`), so that the package knows whether any was found. One that
found none, in an application that closes its documents and has the limit refuse what does not fit, has
no other asked for during 20 times what it took, then twice as long after each such one, up to 10
minutes. One that found some, but too few for anything that the limit had refused, has none asked for
during 20 times what it took either, and no longer, as an application that drops documents needs the
next: among small documents dropped, each refusal of a large one asked for a collection of its own
otherwise, and 200 of them took 5.5 s, where the limit alone took 0.6.

Set aside: a public method that closes the package before its class loader goes (nothing needs it now);
a wait for the `Cleaner`'s thread, until it has freed nothing for 10 ms, in place of the weak references,
which saves the 40 ns that each takes a document and makes each collection take 21 ms more; a
collection when documents not closed pass some size, with no limit set (a stop of all threads that no one
asked for; the guide says what an unclosed document costs, and that a limit has them collected).

### Consequences

- `ReleaseTest` loads the package in class loaders of its own, uses every kind of object, leaves some in
  static fields and some unclosed, and finds the class loaders collected and no document held. The JDK
  keeps softly the class of the last record compared, which may hold the last class loader until the
  heap needs the room.
- With a limit of 500 MB, the 300 documents are made with 3 collections, in 1.2 s, where closing them
  takes 1.0 s, and with none since [conversions make
  room](#amendment-conversions-make-room-for-one-another-041-14) too; 2,000 refused one after the other,
  by documents that are open, ask for 6. A JVM run with `-XX:+DisableExplicitGC` ignores the call, and
  refuses as before. With `-XX:+ExplicitGCInvokesConcurrent` the call may only wait for a collection
  under way, which finds nothing dropped since it began: `Room` then asks for a second.
- The weak reference to a document and the count of those dropped take 70 ns of the 0.7 µs that the
  smallest took to make and close on the Ryzen.

## Amendment: conversions make room for one another (0.41 #14)

### Context

A thread keeps its conversion of a document for its next evaluations, and the documents' limit
([0.40 #2](#amendment-a-limit-on-the-documents-memory-040-2)) counts every one, used or not. So it
refused evaluations for the sake of conversions that no evaluation used. Of twelve open documents of
720 KB, whose texts take 9 MB together, three could not be made under a limit of 64 MB. Under one of
128 MB, with four threads that each evaluated over every document three times, 123 evaluations of 144
failed. A collection finds nothing there, as the documents are open.

### Decision

**What would pass the limit has room made for it first**, by the core's `MemoryBudget`
(`MemoryBudget::shedding`), in the C API and in the Python package, whose threads keep conversions too:

1. **Its thread drops conversions of its own** that no evaluation uses, those used the longest ago
   first, and goes on with the one under way. It converts a document again when it next evaluates
   against it.
2. **Another thread then drops as much**, as its next call begins or ends: only the thread that made
   a conversion can free it ([0.25 #3](#freed-documents-025-3)). Each call looks at what is asked for,
   one load of a cache line that is written only when a thread asks. One thread answers, and the
   others drop nothing meanwhile. The thread that asked waits as long as one drops something or the
   bytes held change, 50 ms more, and a second at most.
3. **The limit then refuses**, and the Java package has the JVM collect.

One thread waits at a time, as each of two conversions half done would hold what the other lacks: the
others give theirs back, and begin again in their turn. What has no room beside the documents' texts,
which no thread drops, is refused at once, with nothing dropped for it. After a wait in vain, what was
asked for stays asked for 200 ms, and what the limit refuses meanwhile is refused at once, until a
thread drops something: an application whose limit is too low waited 50 ms for each of its refusals
otherwise.

Set aside: one conversion that the threads share, whose counters of references would be atomic, at a
cost to every evaluation; dropping what a thread has not used for some time, with a limit or without,
which has it convert again for memory that nothing asked for.

### Consequences

- The limit counts what is in use: the twelve documents are made under 64 MB, and all of the 144
  evaluations under 128 MB run. Where the conversions in use alone fit, each evaluation takes the
  time of a conversion more, 6 ms for these.
- Documents dropped without being closed need fewer collections, as their conversions go first: 300
  of 914 KiB take one under a limit of 200 MB, where they took nine, and none under 500 MB, where they
  took three.
- **A thread that makes no more calls keeps its conversions** until it ends, those of closed documents
  too, which the limit still counts: only its own calls drop them ([0.25 #3](#freed-documents-025-3)).
  After a pool of 15 threads had evaluated a document of 1 MB, which was then closed, 172 MiB stayed
  held while the pool was idle, and a limit of 200 refused one of 3 MB with no other open. And one that
  makes documents for others to use, and then nothing else, takes the room of theirs. The guides say
  so, and what to do: have such threads end, or call jlens once.
- A document that the limit refuses all the same takes longer to be refused, by the wait and by what of
  it is converted before the room runs out: at worst nearly all of it, twice, as a document of 4.8 MB
  beside another as large, 20 ms where it took 3.
- Python's threads wait detached from the interpreter, which the others need for the calls in which
  they give way.

## Amendment: a small document through the thread's buffer (0.41 #14)

### Context

The text of a document crossed in a buffer of its own, which the document then took without a copy.
Making the buffer, asking its address and taking it from its table are three locks of a table that
every thread shares, which evaluations no longer make for their inputs
([0.40 #48](#amendment-an-evaluations-input-in-its-scratch-buffer-040-48)). Eight threads that made
and closed documents of 20 bytes took 21 µs for each on the M1, and one thread 0.54.

### Decision

A text of up to 64 KiB, as large as a thread's scratch buffer gets, is written there, and
`jlens_document_in` makes the document with a copy of it, and replies there too. The copy takes a
hundredth of the conversion. A longer text crosses as before, since a second copy of a large one is
memory that the application may not have.

### Consequences

- On the M1, a document of 20 bytes takes 0.40 µs to make and close, where it took 0.54, and 12.5 µs
  with eight threads, where it took 21.1; one of 900 bytes, 0.56 µs, where it took 0.70, and 13.4 with
  eight threads, where it took 23.9. On the Ryzen, eight threads take 7 µs, where they took 19. What they
  still wait for is the table of the documents.

## Amendment: a carrier for each that an evaluation keeps (0.41 #14)

### Context

An evaluation pins its virtual thread to its carrier, as any native call does, and so whatever a host
function or a view waits for. With as many evaluations that wait as there are carriers, no virtual
thread of the JVM runs. Where what they wait for is one, none ever does again: of 32 evaluations on 16
cores whose host function gave a task to an executor of virtual threads and waited for it, none ended
in 15 s. The same goes for a lock that a virtual thread holds and, under Linux, for a read from a
socket, as the JDK's pollers are virtual threads there (`Poller.Mode.VTHREAD_POLLERS`): of 16
evaluations with two carriers, none had read its answer after 6 s, in Java 25 and in 27.

The first answer was a chapter on what an evaluation must not wait for, on the ground that the JDK has
no call by which a pinned thread asks for another carrier. That is so for a thread, and not for the
scheduler: since JDK 24, `jdk.management.VirtualThreadSchedulerMXBean` sets its parallelism as it
runs.

### Decision

**A thread of the package's watches the evaluations, and has the scheduler add a carrier for each that
waits** (`Carriers`). An evaluation on a virtual thread that may call Java writes its thread in a table
as it begins, and erases it as it ends, with no lock. While there are any, the watch looks at them
every 10 ms, and the state of each thread tells whether it waits: one that computes gets no carrier. The
parallelism is then the application's own and as many as wait, twice as many while all do, as as many
more may be about to; the excess goes an eighth at a time.

**What the JDK leaves undone, the watch does**, from platform threads of its own:

- Raising the parallelism wakes no carrier that the pool has idle, and starts one new at most: the
  watch raises it one at a time while carriers are to be started.
- A virtual thread that is started wakes a carrier only when the queue it is put in was empty, or is
  full with it: the watch starts one from a new thread, whose queue is the likeliest to be empty, and
  as many more as fill it ([0.41.1 #4](#amendment-carriers-where-many-threads-start-the-evaluations-0411-4)).
- When the system refuses a carrier, the error is thrown in whichever virtual thread wakes one, which
  never runs again. After a refusal, the watch keeps to seven eighths of what there is for a minute.

**The application's own parallelism stays its own**: the watch adds to it, and takes back what it
added. Each class loader of a server may have the package, so that a system property
(`io.github.thkprado.jlens.carriers`) says what the last of them left: another value is the
application's, or an operator's, and holds from then on. The watch looks for one before each change it
makes, as it starts carriers for milliseconds: at first it did so once, and what the application set
meanwhile was lost. The JDK's interface does not compare and set at once, so that a value set in the
instant between the two still is.

**The carriers stay within the scheduler's maximum**, 256 unless the application sets another, **and
within the memory**, as each has a conversion of every document it evaluates against. The watch reckons
what the documents, the JSON texts under evaluation and the carriers take for each that is active, and
gives as many as fit in an eighth of the machine's memory, or the container's, in half of what the heap
may take, and in half of the documents' limit. With no such bound, 1,500 evaluations that waited over one
document of 622 KB held 256 conversions of it, 1.6 GB.

**Past that, an evaluation waits before it begins** (`Gate`), where it keeps no carrier. The newest
begins first, as its caller is the likeliest to be there still. Those under way may wait for one that
does not begin, which holds the lock they need, say: when none ends, a few more begin, and more after
twice as long. A carrier counts for 2 MiB as the watch gives them, what it may take where pages are large,
and for these alone for the 256 KiB it takes at least. With 2 MiB, 22 in a heap of 64 MB waited for a lock
whose owner was in the middle of those that did not begin, and there was no room for one more.

Set aside:

- **The evaluation on a platform thread of the package's**, when a virtual one asks: a host function
  would not find there what its thread carries, such as a transaction or a user (thread locals and
  scoped values), and the way there and back takes 12 µs on the M1, 28 on Windows and 126 under WSL.
- **A carrier asked for by each call back**, with no watch: 16 µs for each evaluation under Linux.
- **The JDK's own call for the reads that it knows to pin** (`jdk.internal.misc.Blocker`), which an
  application would have to export to the package by an option of the JVM.
- **The chapter alone**: what an evaluation waits for may be deep in a library that its author did not write.

### Consequences

- Evaluations that waited on four carriers, on the Ryzen and the M1, in milliseconds until all had
  ended:

  | What each waits for | Windows, before | after | Linux, before | after | macOS, before | after |
  |---|---|---|---|---|---|---|
  | 32, for another virtual thread | never | 38 | never | 41 | never | 28 |
  | 1,500, for another virtual thread | never | 83 | never | 126 | never | 122 |
  | 1,500, for 50 ms | 19,000 | 419 | 19,000 | 480 | 22,100 | 515 |
  | 64, for an answer from a socket after 50 ms | 848 | 119 | never | 152 | 981 | 127 |
  | 1,500, for the same | 19,700 | 539 | never | 849 | 22,400 | 502 |

- An evaluation on a virtual thread that may call Java takes some 12 ns more on the M1, where the
  smallest over a map takes 0.45 µs, and 13 to 32 on the Ryzen, of 0.9 µs over a map and 1.5 with a host
  function. One that waits takes a platform thread, 0.14 to 0.26 MB beside its conversions, and 2 to
  4 MB where Linux backs all memory with large pages. The first that waits may do so for 10 ms more,
  and 50 ms once, as the JVM loads the scheduler's interface.
- The module requires `jdk.management`. On the class path of a runtime image made without it, the
  package works, and adds no carriers.
- Where the system refuses more threads, evaluations that wait for a virtual thread may still stop all:
  1,500 did with 130 threads at most for the user.
- The watch ends two seconds after the last evaluation, so that it keeps no class loader
  ([above](#amendment-a-class-loader-collected-and-a-collection-before-the-limit-refuses-041-14)).
- `CarriersTest` runs each kind of wait in JVMs of its own, with few carriers, a maximum that is low, a
  small heap, and an application that changes the parallelism meanwhile.

## Amendment: what a host function's call keeps, and what a map threw (0.41 #15)

The boundary of a host function changed in every package
([ADR 0006, amended](0006-host-functions.md#amendment-what-a-calls-arguments-and-errors-keep-041-15)).
Here:

- **The arguments go from the evaluation's values to the call's area** by the encoder that writes a
  result, and so does what a `JsonataFunction` returns, where each was a `serde_json::Value` between
  the two.
- **The C API keeps the last eight errors of `jlens_call`** for each evaluation, by number, and Java the
  exceptions that it threw for them. A reply that lets one through gives its code and its message
  beside its number, as before, so that an older one is read by those, as an exception of the host
  function's own. Java keeps one exception more, the last that a host function threw, which is the one
  that the error on its way stands for.
- **A `JlensException` does not change.** Where a host function lets one through that lacks a place, the
  evaluation throws another, with the place of the call; the same object is thrown when the other
  would say no more.
- **The `U1004` of a map or a list that threw has the exception as its cause**, where its message alone
  told of it, in the form of `toString`. The core asks for no level after the one that stops the
  evaluation, so `Reader` keeps what the last one that could not be read threw, or that it threw
  nothing.

## Amendment: mimalloc 3.7 on every target (0.41 #5)

### Context

[#39](#amendment-mimalloc-2-on-windows-too-040-39) left every target on mimalloc 2 until crates.io had
a mimalloc 3 that passes the tests that load the library on a thread that ends and that start 300 fresh
threads. mimalloc's author publishes the crates since 2026-12-23: `mimalloc` and `libmimalloc-sys` 3.7.3,
under the names that jlens already used. They succeed those of another maintainer, whose last versions
have mimalloc 2.3.2 and the 3.3.2 that the `jlens` command took: a fault found in either would stay.

What `NativeMemory` promised was one thing on each system. Where the system overcommits, mimalloc 2
counted an arena whole, so the count went by steps of 64 MiB, of an arena made smaller by a flag of its
build ([#21](#amendment-mimallocs-arenas-of-64-mib-040-21)); on Windows it went by 32, and read below
what the process had committed. Two calls read it, each an `unsafe` block, one of them through a copy of
mimalloc's own structure ([#23](#amendment-mimallocs-own-count-on-windows-040-23)).

On Linux, mimalloc 3.7 asks the kernel for large pages (`MADV_HUGEPAGE`) for all its arenas, where 2 asked
past a thread's first segments. Where the system gives them to those who ask (`madvise`, as Ubuntu's and
Fedora's kernels are built), a thread that writes a part of 2 MiB then holds them whole. 3.7 hands a thread
more memory than the thread writes, so a pool of threads held several times what it held with 2. What it
grew by, on Linux with `madvise`, as each thread made documents and closed them:

| | mimalloc 2.3.2 | 3.7.3 as it comes | 3.7.3 with no large pages |
|---|---:|---:|---:|
| 20 threads, documents of 20 KB of text | 52 to 57 MB | 86 MB | 36 MB |
| 20 threads, of 200 KB | 97 to 99 MB | 142 MB | 94 to 99 MB |
| 200 threads, of 2 KB | 66 to 71 MB | 225 MB | 75 to 79 MB |
| 200 threads, of 20 KB | 169 to 173 MB | 605 MB | 133 to 136 MB |

### Decision

1. **mimalloc 3.7.3 on every target**, in the C API, the Python package and the `jlens` command: one
   version, of the workspace. The two libraries still ask for `local_dynamic_tls`
   ([ADR 0014](0014-python-package.md#amendment-mimalloc-as-the-allocator-019)).
2. **Its own arenas, of 1 GiB.** 3.7 counts the memory that it hands out, by regions of 64 KiB, and no
   longer the arena that they are in, so the flag has nothing left to do and is gone from the build and
   from the Python package's settings. Arenas of 64 MiB gave the same count, the same page faults and the
   same times, and kept more after a large document.
3. **The count is read in the text of mimalloc's statistics**, which the crate gives by a safe function,
   on every system. It takes some 60 µs, where `mi_stats_get` takes one: an application asks for the
   count now and then, and an evaluation never does. `mi_stats_get` would still need the exception, and a
   copy of a structure that changed in each mimalloc taken so far, whose count reads 0 when the copy is
   not the library's. `mi_process_info` gives the memory of the whole process on macOS too now, as it did
   on Windows.
4. **The two libraries ask Linux for no large pages**, unless the environment has
   `MIMALLOC_ALLOW_THP=1`. An upgrade must not take an application past its container's limit. What
   the large pages gave is time, where memory is new to the process. The first use of a text of 6 MB,
   or of 91, took 14% longer than with mimalloc 2 in the median of ten cases, and 49% at most, a
   document made; with them it would take 10% less. Memory used before costs nothing more, but for the
   quickest passes over some MB (a sum over 30,000 items, 0.38 ms and 0.42 to 0.49), and a text of up
   to 0.6 MB takes the same time either way. An application of large documents and few threads can ask
   for them. #21 kept them, when their price was the count's steps and no memory. The option is set as
   the library's first act, by the crate's safe function, as mimalloc reads it where it maps an arena.
   Not by a define of its build (`MI_NO_THP`), which a build that loses it would not have and the
   environment could not undo; nor by the crate's feature `no_thp` or `MIMALLOC_ALLOW_THP=0`, which
   take the large pages from the whole process, the JVM's heap included (`PR_SET_THP_DISABLE`). Where
   the system backs all memory with them (`always`, as Debian's and Red Hat's kernels are built),
   nothing changes. The command, a process for one text, asks for them as mimalloc does.

So the exception that #1 and #23 made ends, in both crates: `unsafe` is left in the exports' attribute
alone, and the Python package is under the workspace's `forbid` again.

### Consequences

- **The tests that sent the packages back pass**, as run before CI: the whole Java suite twelve
  times of twelve on Windows, twelve on Linux x86-64 with the final tree (glibc and musl), nine on ARM64
  (six and three) and three on the M1, and the Python suite on each, with ten repetitions of what loads the
  module on a thread that ends. 2,000 children of `fork` allocate and end.
- **The count is what the package holds**, on every system. It starts at 1 to 2.5 MB, where it started at
  32 or 64 MiB. 200 threads that evaluated once and wait take it to some 85 MiB, where they took it to
  6.5 GiB on Linux and macOS. It grows by 5 to 8% more than what the documents of `memorySize()` count, or
  up to 16% for documents cut to a field.
- **What is freed goes back four seconds later**, as threads allocate, where mimalloc 2 gave it back in
  under one: an application that converts a document each second or two finds the memory it used, and the
  count reads it meanwhile.
- **Time.** The allocator takes what mimalloc 2 took, or less. On the M1 evaluations over JSON text
  and over a document take 4 to 5% less, in the geometric mean of the benchmark's cases, and over Java
  objects up to 5% less. On the Ryzen, with the code of both libraries aligned, they are within 1% of
  one another, and JSON text under Windows takes 2.5% less; the smallest over a document, of half a
  microsecond, take some 40 ns more from Java, and no more from Python. As the two are built, they
  take from 6% less (JSON text, Windows) to 4% more (the same, Linux): the same code at other
  addresses, which the processor's cache of decoded instructions tells apart (since [0.41
  #27](#amendment-the-libraries-for-x86-64-laid-out-for-the-processor-041-27) they are aligned).
- **The first evaluation of a JVM** takes what it took: 146 ms and 147 under Windows, 97 and 97 on the M1.
- **Size**: the JAR's library, the wheel and the command grow by 3 to 6%, some 100 KB compressed.
- **An evaluation that waits** on a carrier of its own holds 0.2 to 0.9 MB, as before, and 0.7 to 2.5 MB
  where Linux backs all memory with large pages, where it held 2.2 to 4.2.
- A new mimalloc is a new version of its crate now, which Dependabot proposes. The tests above and the
  count's own tell whether it may be taken. `docs/notes/perf-0.41.md` has the measures.

## Amendment: the libraries for x86-64 laid out for the processor (0.41 #27)

### Context

An x86-64 processor keeps the instructions that it decoded in a small cache, by their address, and #5 found
the time of an evaluation to follow how much of it came from there: the same library, with its code at other
addresses, took up to 7% more. Any change of the code moves the rest of it, so that a release gained or lost by
where the linker put it what no measure of its changes told. Builds that differ in those addresses alone, on a
Ryzen (Zen 2), say how much: up to 3.5% between two of them over a document, and 8% over JSON text.

### Decision

1. **The four libraries for x86-64 have their code aligned**: each function begins at a multiple of 64 bytes, and
   each block that nothing falls into at one of 32 (`-align-all-functions=6` and `-align-all-nofallthru-blocks=5`,
   options of LLVM's that the last `rustc` of the build passes on). As the library is optimized whole at that
   step, they reach all of its Rust code. The Python wheels take the same
   ([ADR 0014](0014-python-package.md#amendment-the-wheels-for-x86-64-laid-out-for-the-processor-041-27)).
2. **One file has them**, `xtask/x86_64-rustc-args.txt`, which `jar.yml`, `wheels.yml` and `cargo xtask java` read:
   what is measured and tested on a developer's machine is laid out as what is published.
3. **The libraries for ARM64 are as they come.** An Apple M1 has no such cache: aligned, they would take the same
   time and be 17% larger.
4. **The loader reads its copy of the library in pieces of 64 KiB**, not of 16. Past some 380 reads the JVM compiled
   what makes them, in the middle of its first evaluation, and the aligned library took it there: 10 to 16 ms.

### Consequences

- **Evaluations take 2% less time on the Ryzen**, over a document, under Linux and under Windows, and 1% less over
  JSON text, in the geometric mean of the benchmark's cases.
- **Two builds are closer under Linux**: up to 1.3% apart over a document, where they were up to 3.5%. So a comparison
  of two commits there tells more of the code, and less of its place. Under Windows they are as far apart as they were, some 2%.
  Over JSON text they stay up to 6% apart: such an evaluation runs more code than the cache holds, whatever it is
  aligned to.
- **Size**: a library grows by 15%, or 5% compressed; the JAR, by 0.4 MB of its 16.
- **A JVM's first evaluation** takes what it took: 201 ms and 202 under Windows, 233 and 246 under Linux, 96 and 97 on the M1.
- These options are not `rustc`'s, and no version of Rust promises them. One without them stops the build, and CI,
  which has the newest Rust, tells it. The package is built without them just as well.
- No other x86-64 processor was measured. `docs/notes/perf-0.41.md` has the measures, and how to make such builds.

## Amendment: carriers where many threads start the evaluations (0.41.1 #4)

### Context

The watch of [#14](#amendment-a-carrier-for-each-that-an-evaluation-keeps-041-14) raised the scheduler's
parallelism and started an empty virtual thread from a new platform thread, whose queue it took to be empty. It
need not be. By its source, the scheduler wakes a carrier, or starts one, for a virtual thread that comes in a queue
that was empty or that fills it, and all threads but the carriers share a few queues: 8 in a JVM of up to 8
processors, 16 in one of up to 16. Where many platform threads start evaluations, as a server's may, each queue has
some left once those under way keep every carrier. A look then added two to some queue, every 10 ms, and got no
carrier, until one queue held 512. Meanwhile no virtual thread of the JVM ran: for 16 to 24 seconds, or 36 with 16
processors. A service of 200 requests at a time stood still for more than 26 as it began. In 0.40 it never went on.

The outside review of 0.41.0 found it, and its patch filled a queue where the watch has a *new* carrier started.
The same belief was in the place where it has an *idle* one woken. With the patch alone a later burst stopped at
times, with carriers idle, and so did the second burst beside virtual threads that computed for long.

### Decision

1. **The watch starts virtual threads that do nothing until the scheduler uses a carrier more**
   (`Carriers.used`), and all from one thread, as what a thread starts goes to one queue. Where the first is not
   enough, up to 512 are, or as many as a queue that once held more has room for: 4,103 at most in what was measured.
   The scheduler's own count tells (`getMountedVirtualThreadCount`), which rises before the call that starts the
   virtual thread returns.
2. **It does so for both**, a new carrier and one that is idle.
3. **The idle ones are woken one after the other**, while a virtual thread is left for one. It woke one at each look,
   which wakes the next if it finds others queued. That is enough for none to stop, but what that one runs may be an
   evaluation that waits: a burst beside virtual threads that compute now ends in 5 to 42% less time.

Set aside:

- **A queue that the watch alone uses**: the JDK chooses it by a number of the thread's that no one may set.
- **A virtual thread of the package's that never leaves its carrier**, as a carrier's own queue would be empty each
  time: one platform thread more in each JVM, and the parallelism one off for whoever reads it.
- **The fill for new carriers alone, or for idle ones alone.** The first stops as above. With the second nothing
  stops, as the next look uses what a raise left unused, but a first burst takes 55 to 70% longer.

### Consequences

- The first evaluations that wait, each for another virtual thread, in a JVM of four processors with Java 25; in
  milliseconds until all had ended:

  | Who starts them | Windows, 0.41.0 | 0.41.1 | Linux, 0.41.0 | 0.41.1 | macOS, 0.41.0 | 0.41.1 |
  |---|---:|---:|---:|---:|---:|---:|
  | 1,000 threads, one each | 16,000 | 188 | 17,600 | 463 | 19,300 | 202 |
  | 300 threads, one each, which wait for virtual threads that are there already | 19,500 | 99 | 21,100 | 156 | 21,500 | 101 |
  | 16 event loops, 60 each at once | 15,900 | 146 | 18,300 | 194 | 19,300 | 128 |
  | 64 threads, five each, one after the other | 20,500 | 94 | 22,400 | 127 | 23,900 | 93 |
  | 100 threads, ten each, which wait for a socket for 20 ms | 480 | 366 | 22,400 | 382 | 422 | 371 |

- None of 316 such bursts, the first of a JVM and those after it, with 4, 8 and 16 processors, took more than
  0.7 s.
- A service at work does as many evaluations a second as with the review's patch, which wakes idle carriers as
  0.41.0 did. With 60 requests at a time, the watch is at work for 55 ms of 4.5 s.
- Since Java 26 the scheduler wakes a carrier, or starts one, as its parallelism is raised, by its source; with Java
  27, 0.41.0 never stopped. There this is of use for the idle carriers: later bursts that wait for sockets took 1.3 s, and
  take 0.3.
- `CarriersTest` has both cases, in JVMs of their own, as one that had more carriers has more queues. 0.41.0 fails
  both on the three systems, and the review's patch the one of the idle carriers. `docs/notes/perf-0.41.md` has the
  measures.
