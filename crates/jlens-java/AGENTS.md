# AGENTS.md — jlens-java

Guidance for working in the Java package. The repository-wide rules are in the root
[AGENTS.md](../../AGENTS.md); the decisions are in ADR 0021.

## Map

- `java/`: the Maven project (`io.github.thkprado:jlens`), the module
  `io.github.thkprado.jlens`, built with the Maven Wrapper (`mvnw`, `mvnw.cmd`; no JAR is
  committed, the scripts download Maven and check its SHA-256).
- `java/src/test/java/`: the JUnit suite, in the module's package.
- `java/native/<os>-<arch>/`: the native libraries the JAR carries (not committed), put there by
  `cargo xtask java` for the host, or by the JAR workflow for the seven release targets; the
  names are Rust's `std::env::consts::{OS, ARCH}`, with `-musl` after them on musl
  (`linux-x86_64-musl`), which the loader detects.

## Testing

`cargo xtask java` builds `jlens-capi` in release mode, as a `cdylib` alone (`cargo rustc
--crate-type cdylib`: with the `rlib` among its types, `cargo build` leaves LTO out, as 0.27 #20
found; `jar.yml` builds it the same way), on x86-64 with its code aligned by the options of
`xtask/x86_64-rustc-args.txt` (0.41 #27), copies the library into `java/native/`,
and runs `mvnw -B verify`; arguments replace `verify` (`cargo xtask java test -Dtest=OptionsTest`).
It needs a JDK 25 or later on `PATH` or in `JAVA_HOME`. CI runs it on Linux and Windows, on
Java 25 and on the latest release; on each push to `main`, the JAR workflow (`jar.yml`) runs the
suite against the release JAR on its seven targets, macOS and musl included.

The system property `jlens.library` points the package at a library outside the JAR, of the same
version.

## Rules

- **Java 25 is the floor.** Do not add code for older releases.
- **Every public item has Javadoc**, with `@param`, `@return` and `@throws`: the compiler runs
  with `-Xdoclint:all/protected -Xlint:all -Werror`.
- **Native objects are `AutoCloseable` with a `Cleaner` behind them.** What frees one is made by
  `Native.cleanable`, or `Native.document`, of the JDK's classes alone. It never refers to the
  object it frees, nor to a class of the package, as a lambda or a `record` would: the Cleaner's
  thread keeps it until the object is found, and an object in a static field is not found while
  its class is kept, so that the class loader of an application that a server deploys again
  stayed with all it held. The stubs of the calls back find their methods weakly for the same
  reason (`Native.stub`). `ReleaseTest` checks that class loaders are collected (0.41 #14). A
  method that passes a handle to the C API ends with `Reference.reachabilityFence(this)`, so that
  the Cleaner cannot free the handle during the call. Using a closed object throws
  `IllegalStateException`; `U2002` from the C API means an object was closed during the call, and
  becomes the same exception.
- **What the documents' limit refuses is tried again, once** (`Room`, 0.41 #14), after a
  collection that freed documents dropped without being closed, once the threads' conversions have
  made no room, which the core sees to (`shed` in `jlens-capi`): never an evaluation that ran,
  whose host functions would run twice. The refusal is told by its code, its token and its lack
  of a position. The thread refused frees what the collection found, by a weak reference to each
  open document: the Cleaner's does so later, and tells no one when it is done. A collection that
  made no room has others wait.
- **The library's file is `LibraryFile`'s** (0.41 #14): copied to a directory that is the user's
  alone, on Windows by its owner and its entries, and read again before it is loaded. Its length
  and checksum are those that the JAR's directory lists, so that only the JVM that copies it
  inflates it, and compares it, as the JDK does not. It is on
  the path of every JVM's first evaluation, where nothing is compiled yet: a hash of the library
  or a random number costs some 50 ms there, a stream over a file's lines 11, and a regular
  expression 4. What fails there fails until the JVM ends, so nothing may on a thread that was
  interrupted, as `Files.lines` does.
- **The restricted methods stay in `Native`**, the one class that suppresses the `restricted`
  warning (JEP 472).
- **No downcall is `Linker.Option.critical`**, which holds the garbage collector off while it
  runs: every export may drop the conversions of a closed document, and most lock or free
  (0.37 #4).
- **An evaluation that may call Java begins with `Carriers.enter` and ends with `leave`** (0.41
  #14), so that the watch, a thread of the package's, has the JVM add a carrier for each that waits
  on a virtual thread. They take no lock, and write nothing that threads share. By its source, the
  scheduler of Java 25 wakes no idle carrier as its parallelism is raised and starts one at most; a
  virtual thread that is started wakes one only where the queue it comes in was empty, or is full
  with it; and a carrier that the system refuses throws in whichever thread asked for it, whose
  virtual thread is then lost. The queue of a new platform thread need not be empty, as all of them
  share 8 or 16 (0.41.1 #4). So the watch has carriers used one at a time, from platform threads of
  its own (`apart`), each of which starts empty virtual threads until one more is (`used`): never
  count on a single one. It never waits for a lock that an evaluation may have while it waits for a
  carrier (`Gate.look` only tries it).
  The system property `io.github.thkprado.jlens.carriers` tells the application's changes of the
  parallelism from those of this class in any of a server's class loaders, and `Carriers.set`, which
  alone changes it, leaves one made while the watch starts carriers. The memory's bound
  (`Carriers.room`) counts documents, texts and carriers, and not what the allocator counts, which
  holds for some seconds what was freed. `CarriersProbe` has a case for each kind of wait, which
  `CarriersTest` runs with few carriers, a low maximum and a small heap; those of many threads that
  start the evaluations have a JVM each, as one that had more carriers has more queues.
- **A buffer is freed in a `finally`**, its copy and the call it feeds inside the `try`.
- **An evaluation makes no buffer** (0.40 #48): making one, asking its address and freeing it
  are three locks of the table every thread shares, at which threads wait for one another.
  What the C API reads first goes at the start of the evaluation's scratch buffer
  (`Native.acquire`), where the reply is written afterwards: the JSON text, the levels of Java
  objects, the list of documents. The buffer is its thread's slot's; it grows to the inputs
  and the replies, up to 64 KiB, and a larger one has a buffer of its own. A reply that does
  not fit the scratch buffer comes in one of its own, four locks, and `Native.fitting` then puts
  a scratch buffer of the next power of two in place of the small one, for the next such reply
  (0.40 #49). A slot keeps four buffers, in entries beside one another (0.40 #50): threads whose
  numbers fall on one slot and that evaluate at once, and an evaluation inside a host function,
  each find one. A test counts the buffers made (`Native.scratchesMade`); a change to the slots
  keeps that count. A document's text of up to 64 KiB crosses there too (`Native.documentIn`, 0.41
  #14).
- **Offsets in `JlensException` are UTF-16**, as the C API gives them: no conversion in Java.
- **Results are Java objects or JSON text** (ADR 0021, results of 0.25 #5). `evaluate` and
  `evaluateFromJson` decode the C API's values (`Values`): `LinkedHashMap`, `ArrayList`,
  `String`, `Long` for an integral number in a `long`'s range, `Double` otherwise, `Boolean`,
  and `null` for both undefined and `null`. `evaluateJson` returns JSON text: `null` for
  undefined, the text `"null"` for JSON's null. A decoder walks with its own stack, never by
  recursion, as results nest up to 1,000 levels.
- **Java objects as input** (`evaluate(Object)`, 0.25 #6) are read by `Reader`, called back by
  the C API on the evaluating thread, which finds it in a `ScopedValue`. An upcall must never
  throw: every failure becomes a level the evaluation fails with (`U1004`), of any class, as the
  application's maps throw what they like (`catch (Throwable e)`). A map or list that may
  compute its values is asked only for what the evaluation reaches, and once (`Reader.ask`);
  one that holds them has the fields the expression reads, with the host functions of the
  bindings (0.41 #3), written ahead. `Stored` says which do, by their classes: one that
  computes must never be taken for one that holds, where the opposite costs only time (0.41
  #14). A map or list of the
  input that the result holds unchanged comes back as itself (`INPUT` in `Values`). The levels
  are copied into the evaluation's scratch buffer, one after the other; a level that does not
  fit goes in a buffer of the reader's own, which `Native.evaluateSource` keeps as the thread's
  scratch buffer or frees (0.40 #48).
- **Every call back into Java goes through `upcall` in `jlens-capi`**, which runs it only on the
  thread's own stack with 256 KiB left below it, and refuses it otherwise (0.40 #38): Java on a
  stack segment the JVM does not know of throws `StackOverflowError` where the VM calls into
  Java (linking a host function's first call, loading a class), which ends the JVM. With the
  16 KiB pages of macOS on ARM, Java needs more below the caller than the core keeps. On
  Windows `upcall` commits 64 KiB of the stack below it first, as the JVM writes 32 KiB below
  its entry at once.
- **A document's options** (`DocumentOptions`, 0.40 #42) cross as the `flags` of
  `jlens_document_take`: the C API keeps them with the document, and each thread's conversion
  reads the text as they say. The text is kept as given.
- **Documents as variables** (0.35 #7): `evaluate(Document, Map<String, Document>, ...)` writes
  the names and handles as a list (`Document.listed`) at the start of the evaluation's scratch
  buffer, which the C API reads before it replies there, so that the list costs no call; a list
  larger than the scratch goes in a buffer of its own. The documents listed are kept reachable
  until the call returns (`Document.Listed`), not the map, which may lose them meanwhile
  (0.40 #31).
- **Host functions** (0.25 #7) are run by `Host`, called back on the evaluating thread, which
  finds the evaluation's `Host` in a `ScopedValue`. The `Host` keeps the functions from the
  evaluation's start, so that closing the bindings during it leaves them (0.37 #4), and nothing
  static does (0.41 #14).
  The upcall never throws: an exception becomes an error reply with its number, and `evaluate`
  throws the same object again. A `JsonataFunction` works on its thread while its call runs.
  Each evaluation's `Host` keeps its own last exception, as an evaluation has one error on its
  way at a time, and its last eight failures, as many as the C API (0.41 #15), which takes one
  only in the evaluation it belongs to (0.39 #26); a `JsonataFunction` runs with the `Host` of
  the evaluation its call is made in, though a nested evaluation's host function calls it
  (0.40 #58). The bytes of a call cross in its area (`Host.Area`), the C API's and the
  thread's: the arguments are read at its address, the reply is written there, and a
  `JsonataFunction`'s arguments and reply too, with no buffer by handle and no downcall but
  `jlens_call` itself, and `jlens_area` for what does not fit; whichever side makes the area
  larger, Java asks where it is then (0.40 #47).
- **Audits** (0.25 #8) are records, decoded from one reply of values; the input is written
  whole, as the core audits JSON values. An error, a host function's exception included (as the
  cause), is the result's, never thrown. Spans are UTF-16, converted by the C API. Trees nest as
  deep as the evaluation: build and walk them with a stack or a queue, never by recursion, and
  keep `toString` of a node to the node.
- **Schemas and language services** (0.33 #4, ADR 0023) are native objects that never change
  and serve every thread. Diagnostics are records decoded from the C API's JSON reply by `Json`;
  their spans are UTF-16, converted by the C API. A service's declarations are written as JSON
  text, a variable's schema as its handle with `Long.toUnsignedString`; the expected result
  type and the context path are declared there too, and `ResultType` is decoded from the C API's
  JSON reply (0.34 #13). Completion, hover and signature help do not cross. A schema's other
  documents go each in a buffer of its own, named by handle in the sources (0.33 #10, ADR
  0025); the report of a load is read when the
  `Schema` is made, so that it needs no native call later. What an expression uses of its
  schema and what changed between two schemas (0.33 #7) are records with no native memory,
  read from and written to the JSON form of the other packages; `fixtures/uses/cases.json`,
  at the repository's root, pins that form for every package, as `fixtures/fields/cases.json`
  does for the fields of a schema (`ListedField`, 0.37 #9).
- **API changes** need the Javadoc, the JUnit suite and the Java chapter of the book
  (`docs/src/guides/java.md`). Its snippets live in `GuideTest.java`, between `ANCHOR`
  comments, so that the suite runs them.
- **The version** in `pom.xml` and in `Native.VERSION` is the workspace's; `cargo xtask java` fails
  otherwise. The classes refuse a library of another version (`jlens_version`, 0.41 #14).
- **Releases go to Maven Central** from `release.yml`, with the profile `release` of `pom.xml`
  (sources, Javadoc, signatures, the upload; `CONTRIBUTING.md`). The JAR must stay
  reproducible, as the job compares it with the JAR the suite ran against: keep
  `project.build.outputTimestamp`, and put nothing that changes between builds into it.
