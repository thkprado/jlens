# Java

The Java package `io.github.thkprado:jlens` runs the jlens engine on the JVM, through a C API
that Java calls with the Foreign Function and Memory API, Panama
([ADR 0021](../adr/0021-java-package.md)). It covers evaluation, host functions written in Java,
and audit trees with their explanations. Its API is the one of the [Python](python.md) and
[WebAssembly](wasm.md) packages, in Java's style: one immutable `Expression` evaluated from any
thread, options as a record with a builder, results as maps and lists, and offsets counted in
UTF-16 code units, the unit of a `String`.

```xml
<dependency>
  <groupId>io.github.thkprado</groupId>
  <artifactId>jlens</artifactId>
  <version>0.41.0</version>
</dependency>
```

It needs Java 25 or later. The package is in beta until jlens 1.0: its API may still change in a
minor release, as the [changelog](https://github.com/thkprado/jlens/blob/main/CHANGELOG.md) will
say. The [installation page](../getting-started/installation.md#java) lists the platforms its
JAR has native libraries for.

The package calls native code. Start the JVM with `--enable-native-access`, or Java prints a
warning at first use, and a later Java release will refuse the access
([JEP 472](https://openjdk.org/jeps/472)):

```sh
java --enable-native-access=io.github.thkprado.jlens -p app.jar:jlens.jar -m app   # on the module path
java --enable-native-access=ALL-UNNAMED -cp app.jar:jlens.jar app.Main            # on the class path
```

An application packaged as an executable JAR can put `Enable-Native-Access: ALL-UNNAMED` in its
manifest instead; a library's JAR cannot do it for the application.

The snippets in this chapter come from `GuideTest.java` in `crates/jlens-java/java/src/test/`,
which the package's JUnit suite runs.

## Compile once, evaluate many times

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:quick_start}}
```

An `Expression` is compiled once and evaluated any number of times, from any number of threads,
virtual ones included. Compiling throws a `JlensException` on syntax errors.

```java
Expression expression = Expression.compile(source);   // compile once
expression.evaluate(input, bindings, options);        // Java objects in, Java objects out
expression.evaluateFromJson(text, bindings, options); // JSON text in, Java objects out
expression.evaluateJson(text, bindings, options);     // JSON text in, JSON text out
expression.evaluate(document, bindings, options);     // a Document, parsed once
expression.source();                                  // the source text
```

- **The input** is Java objects (`Map`, `List`, `String`, numbers, `Boolean`, `null`), JSON text
  (a `String` or UTF-8 `byte[]`), or a `Document`. See [how the input is read](#how-the-input-is-read).
- **The bindings** are variables and [host functions](#host-functions), made once:
  `Bindings.of(Map.of("limit", 10))` makes `$limit` available. Each method also comes without
  them, and without options.
- **The options** are a record: the [limits](#limits), and the clock and seed that make an
  evaluation reproducible.
- **The result** is built for each evaluation, and the caller may modify it: an object is a
  `LinkedHashMap`, its fields in their order; an array an `ArrayList`; a number a `Long` when it
  is integral and in a `long`'s range, a `Double` otherwise (`1.5`, `1e20`); and a `String`, a
  `Boolean` or `null`.

### Undefined and null

JSONata tells an undefined result (the expression produced nothing) from `null`. `evaluate` and
`evaluateFromJson` return `null` for both; `evaluateJson` keeps them apart, with `null` for an
undefined result and the text `"null"` for `null`:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:undefined}}
```

### Options

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:options}}
```

- `timeout` (a `Duration`) stops the evaluation with `D1012`.
- `maxSteps` stops it with `U1006` once it has taken that many steps, the same on every machine;
  see [limits](#limits).
- `maxDepth`, `maxStringLength`, `maxArrayLength`, `maxResultSize` and `maxBacktrackStack`
  bound the evaluation; see [limits](#limits).
- `now` (an `Instant`) fixes `$now()` and `$millis()`.
- `seed` fixes `$random()` and `$shuffle()`.

A component left `null` keeps its default. A negative limit throws an
`IllegalArgumentException`, and so does a `now` more than 8.64e15 ms from 1970, past the range of
a JavaScript date; a `now` before 1970 is a time like any other, and `seed` takes any `long`, its
64 bits read as unsigned. The package makes each distinct `Options` a native object once, so
an application that keeps a few of them pays nothing per evaluation for them.

## How the input is read

`evaluate` reads Java objects during the evaluation, one level at a time, when the expression
first reaches it, as the Python and WebAssembly packages do
([ADR 0010](../adr/0010-lazy-input.md)). A path such as `customer.name` reads one entry of two
maps, however large the rest of the input is, and an index (`items[0]`, `items[$i]`) one item of
a list that is `RandomAccess`, such as an `ArrayList`, or that extends `AbstractList`. Another
list, such as a `LinkedList`, is read whole.

| Java | JSONata |
|---|---|
| `Map` with `String` keys | object, in the map's order |
| `List` | array |
| `String` | string |
| `Integer`, `Long`, `Short`, `Byte`, `Double`, `Float`, `BigInteger`, `BigDecimal` | number, a `double`; NaN and the infinities become `null`, as in JSON |
| `Boolean` | boolean |
| `null` | `null` |

Anything else, such as a `Date`, a key that is not a `String`, or a map or list inside itself,
has no JSON form, and a map or list nested more than 1,000 levels deep is not read, as JSON text
that deep is not parsed. Three consequences follow from reading the input as the expression goes:

- **Errors appear when their part is read.** A value that cannot be read stops the evaluation
  with `U1004` when the expression reads it; one it never reaches does no harm.
- **The input must not change during the evaluation.** A [host function](#host-functions), or
  another thread, that modifies it can change what the rest of the evaluation reads. Copy the
  input first if something must modify it.
- **A map or a list may compute its values.** The input can be a [view](#views-of-the-applications-data)
  of the application's own data, which computes a value, or fetches it, when it is asked for it.

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:input}}
```

Evaluations never modify their input. A map or list of the input that the result holds unchanged
comes back as itself, not as a copy, as `$` returns the input: modifying it modifies the input.

### Views of the application's data

A map or a list of the application's own class is taken for a view: it is asked only for what
the evaluation reaches, and once for each field, item or size. With rows that fetch their
customer, `rows[id = 5].customer.name` asks every row for its `id`, and the one it picks for its
`customer`.

- **A field read by name** asks for that field alone, with `get`, and with `containsKey` where
  `get` gives `null`. An item read by its index asks for that item, with `size` and `get`, and
  `$count` of a list asks for its `size` alone.
- **A map read whole** (by `$keys`, by `*`, or as the context of a call to a function that is not
  built in) is read from `size` and `entrySet`. So the four must agree: a field that `get`
  answers and `entrySet` does not list is found or not according to how the expression reads the
  map, with no error. A class that extends `AbstractMap` and writes `entrySet` alone, with
  entries that compute in `getValue`, keeps them in agreement.
- **What a view answers must not change** during the evaluation, as for any input; a cache behind
  it may fill.
- **What it throws** ends the evaluation with `U1004` where the expression reads the value, as the
  cause of the error (`getCause()`), and does no harm where it does not.
- **It may wait**, for a query say, on a virtual thread too
  ([Evaluations that wait](#evaluations-that-wait)).

A map that holds its values has nothing to lose by being asked, so its fields that the expression
reads anywhere are read together, with the level the map is in, also where a predicate then
leaves it out. The maps and lists of the JDK are read so, and those of the classes that extend
one and leave `get`, `containsKey`, `entrySet`, `size` and `iterator` as they are; so is a map of
any other class that is `Serializable`, as those of Gson and Guava are. A map of the
application's that only holds its values, and is neither, takes 1.5 to 3 times as long to read as
a `HashMap`. A wrapper of `Collections`, such as `unmodifiableMap`, counts as holding its values,
though it may wrap a view: give the view itself.

### JSON text

`evaluateJson` takes the input as JSON text and returns the result as JSON text, and
`evaluateFromJson` returns Java objects from JSON text. For a document you already have as text,
such as an HTTP response body, they avoid building Java objects only to read them. While they
parse, they skip the fields the expression does not [read](#the-fields-an-expression-reads) with
the bindings it is given, checking them as JSON syntax only: a call to one of their host functions
keeps the fields its arguments read, not the whole input.

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:json_text}}
```

Invalid JSON, or a `byte[]` that is not UTF-8, throws a `JlensException` with code `U2001`.

### Reusing a document

To evaluate several expressions against one document (a set of rules, say), or one expression
several times, parse it once:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:document}}
```

A `Document` is JSON text parsed once, kept in native memory. An evaluation against it reads no
Java objects, so it is the fastest input: `items[0].name` takes under a microsecond on any size of
document ([Performance](../architecture/performance.md#java-against-the-other-implementations)).
Evaluations never modify a document.

### Fields that are `null`

JSONata tells a field whose value is `null` from a field that is not there: `discount > 10`
fails with `T2010` when `discount` is `null`, and gives nothing when the document has no
`discount`. An application whose documents write `null` for "no value" can have a document read
without those fields, rather than rewrite its text before making it:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:document_nulls}}
```

With `dropNullFields`, an object's member whose value is `null` is not kept, at any depth, in a
document read whole or [cut](#the-fields-an-expression-reads), as if the text did not write it:

- **What changes for an expression**: `$exists(discount)` is `false`, `$keys`, `$each` and `$spread`
  do not list the field, a path through it gives nothing, and the document written back (the
  result of `$`) has not got it. Of a key the text repeats, the last value that is not `null`
  is kept (`{"a": 1, "a": null}` reads as `{"a": 1}`).
- **What stays**: a `null` item of an array, as its place counts; a document that is `null`; and
  an object left with no member, as `{}`.
- **It is chosen when the document is made**, and each thread's conversion applies it. The
  conversions hold nothing of what they drop, but the document keeps its text as given, `null`
  members included, which [counts](#what-a-document-costs) in `memorySize()` and against
  `Document.setMemoryLimit`.
- **Only a `Document` reads so.** An input given as Java objects, the values of `Bindings`, a
  host function's result and the JSON text given to `evaluateJson` and `evaluateFromJson` are
  read as they are.

### What a document costs

A document keeps its conversion and its JSON text, both in **native memory**: it counts against
a container's memory limit and the process's resident size, not against the Java heap (`-Xmx`),
and a heap dump does not show it. The text is kept so that each operating system thread that
evaluates the document can convert it ([Threads](#threads)). Measured on 22.6 MB of JSON text, an
array of 80,000 items of eight fields each (Windows, x86-64; the same on macOS):

| | Native memory, in times the text |
|---|---|
| A whole document | 5.4: the conversion 4.4, the text 1 |
| A document [cut](#the-fields-an-expression-reads) to `items.price` | 1.7: the conversion 0.7, the text 1 |
| Each further thread that evaluates it | one conversion more |
| An evaluation against it | its working memory, while it runs: 0.3 for `$count(items[price > 50])` on the whole document, 1 for `items[price > 50].{"id": id, "name": $uppercase(name)}` |

So a pool of threads multiplies it, in two ways:

- **Threads that each make their own documents**, as consumers of a queue do, hold one document
  each: 16 threads, each with that document whole, hold 1.9 GB; cut, 0.62 GB.
- **One document evaluated by many threads** is converted on each, and keeps its text once: 16
  threads hold 1.6 GB of the whole document, and 0.27 GB of the cut one.

A document that keeps only the fields its expressions read costs a fraction of the whole one, and
its conversion is that much faster. While it is made, the native memory is what it keeps, plus a
little: the text the package copies into native memory becomes the document's, with no second
copy. `fromJson(String)` encodes the text into a UTF-8 `byte[]` on the heap first; text already
in UTF-8 bytes goes to `fromJson(byte[])` with no encoding.

#### When native memory runs out

Only some of jlens's allocations can fail with an exception:

| Allocation | When it cannot be made |
|---|---|
| The UTF-8 `byte[]` of `fromJson(String)`, the copy of a reply into the heap, the Java objects `evaluate` returns | `OutOfMemoryError` from the heap, as for any Java object |
| The native copy of a document's text, of an expression's or a schema's, or of any other buffer the package fills | `OutOfMemoryError` (`jlens: no buffer of … bytes`), and the JVM goes on |
| A string, an array or a result past `maxStringLength`, `maxArrayLength` or `maxResultSize` ([Limits](#limits)) | `JlensException` `U1001`, checked before allocating |
| A document's text or a thread's conversion of it past the documents' limit ([A limit on the documents](#a-limit-on-the-documents)), when one is set and nothing makes room for it | `JlensException` `U1001`, checked before allocating |
| Anything else jlens allocates: a document's conversion, on each thread, when no limit is set, an evaluation's working memory, its reply | the process ends: `memory allocation of … bytes failed` on standard error, then `SIGABRT` (exit status 134 on Linux), with no exception and no `hs_err` file |

When it does end, every evaluation in the JVM ends with it. On Linux, though, an allocation
rarely fails at all: with the kernel's usual overcommit (`vm.overcommit_memory` 0, or 1, which
Kubernetes's kubelet sets on its nodes) memory is promised first and taken page by page as it is
written, so a container's memory limit is reached while a page is written, and the cgroup's OOM
killer ends the process (`SIGKILL`, exit status 137) before any `malloc` fails. An allocation
fails, and the process aborts, only under strict overcommit (`vm.overcommit_memory=2`) or a cap
set on the allocator itself (mimalloc's `MIMALLOC_RESERVE_OS_MEMORY` with
`MIMALLOC_DISALLOW_OS_ALLOC`, say). Either way the process ends, so an application bounds what
it converts **before** it converts it:

- **A budget** in the application: before `Document.fromJson`, reserve an estimate of the
  document's native memory, a multiple of its text's size calibrated on the application's own
  documents with `memorySize()` ([Measuring it](#measuring-it); the table above gives the order
  of that multiple, not a default), and release it when the document is closed; add one
  conversion for each further thread that evaluates it, which a thread that is then idle keeps [after
  that](#a-limit-on-the-documents).
- **Cut documents** to the fields the expressions read ([The fields an expression
  reads](#the-fields-an-expression-reads)), which divides the conversion.
- **Bound the threads** that evaluate one large document: a pool of a few platform threads, not
  one virtual thread per task ([Threads](#threads)).
- **Leave room outside the heap**: a container's limit covers the Java heap, the JVM's own
  memory and jlens's together.

The container's limit stays the last barrier, and an estimate is not a hard bound.

#### A limit on the documents

What the documents hold together can be limited for the process, with
`Document.setMemoryLimit(bytes)`: the text of each, counted when the document takes the copy of it
in native memory, and each thread's conversion of each, counted by the conversion before it
allocates. So each thread that makes a document may hold one text more for a moment. A
document that finds no room under the limit is not made, and an evaluation whose thread's
conversion finds none fails: both throw a `JlensException` with the code `U1001` on the thread
that asked, holding nothing of it, while the other documents and evaluations go on. A text's
bytes are given back when its document is closed, a conversion's when its thread drops it;
`Document.memoryHeld()` says what they hold now. The error's `token()` is `documents`, which
tells it from the other limits' `U1001`.

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:documents_limit}}
```

Before the limit refuses, others make room, in this order:

- **The thread's own conversions** that no evaluation uses are dropped, those used the longest ago
  first. It converts a document again when it next evaluates against it, so that a limit with
  room for the conversions in use alone works, and costs the time of converting.
- **The other threads'** are dropped by each of them, as its next call into jlens begins or ends.
  The thread that needs the room waits for that: 50 ms while nothing changes, a second at most.
  After one that waited in vain, none waits for 200 ms, unless a conversion is dropped.
- **Documents dropped without being closed** hold their memory until the JVM collects ([Native
  objects](#native-objects)). So jlens has it collect, with `System.gc()`, frees the documents it
  found, and tries once more, as the JDK does for its direct buffers. An application that closes
  its documents gains nothing by that, and a collection stops all its threads: after one that made
  no room, no other is asked for during 20 times what it took, and twice as long after each that
  found no document at all, up to 10 minutes. The larger the heap in use, the longer it takes
  (24 ms with 400 MB of live objects): with G1, the JVM's default on servers,
  `-XX:+ExplicitGCInvokesConcurrent` has most of it done while the threads run. A JVM run with
  `-XX:+DisableExplicitGC` ignores the call, and the refusal stands.

**A thread gives back its conversions in calls of its own**, those of closed documents too. One that
calls jlens no more keeps them until it ends, and they count: while a pool is idle, the limit may
refuse a document though every other is closed. So have the pool end its idle threads
(`ThreadPoolExecutor.allowCoreThreadTimeOut(true)`), or each of them call jlens once, for which
`Document.memoryHeld()` will do. The JVM ends the carriers of virtual threads by itself, but only after
some 30 s in which no virtual thread runs. Making a document converts it on the thread that makes it, so
one that only makes documents for others to use, such as the loader of a cache, had better end once it
has.

The limit complements the budget above rather than replacing it. The application knows a
document's size before it reads it, so its budget decides which documents to admit; the limit
turns an underestimate, or a thread more than planned converting a large document, into an
exception, where the process would have ended. A small document can then fail because larger
ones hold the limit: the application's budget is what keeps that rare. There is no limit until
one is set, and no default, as it depends on the container's limit, the heap's share of it and
the documents. Sized from an application's measure on documents of up to 183 MB (whole, with no
read cut):

- **A conversion** took at most 4.2 times the compact text of its main type whole, and 1.8
  times [cut](#the-fields-an-expression-reads), as `memorySize()` counts it; the text adds 1.
  Measure the application's own types: the multiple depends on how many small values the text
  holds.
- **Each further thread** that evaluates a document adds one conversion.
- **The allocator** held 5 to 8% beyond what `memorySize()` and the limit count, as it rounds
  each allocation up, and 10 to 13% just after the conversions, as it gives back [four seconds
  later](#measuring-it) what they freed; more for documents cut to a field, up to a half. Set the
  limit that much below the native memory the container leaves, after the heap and the JVM's own,
  and one text lower for each thread that makes documents.

The count costs a conversion a few instructions per value, whether a limit is set or not, and
the evaluations nothing.

#### Measuring it

jlens allocates through its own allocator, mimalloc, inside the native library, so the JVM sees
none of it: not `-Xmx`, not `MaxDirectMemorySize`, and not the JVM's native memory tracking
(`-XX:NativeMemoryTracking`), which counts the JVM's own allocations, not a library's. The
process's counters see it (the resident size, a cgroup's `memory.current`), but mixed with the
heap and everything else. Two counters of jlens's own tell it apart:

- **`Document.memorySize()`**, the bytes a document holds: its text, and its conversion on each
  operating system thread that keeps one. The conversion is the same on every thread, and
  counted as it is made (converting the document on the calling thread first if it has not
  been, as an evaluation would). The bytes are those jlens asks for: the allocator rounds each
  allocation up and keeps memory it was given back for the next ones.
- **`NativeMemory.read()`**, what jlens holds in all, documents, evaluations and everything else:
  the memory mimalloc has committed from the operating system, now (`current`) and at most since
  the library was loaded (`peak`). It is jlens's alone, on every system. It starts at some 1 MB on
  Windows and 2.5 on Linux and macOS, as the library loads, and follows what jlens holds by
  regions of 64 KiB. The allocator counts when it asks the operating system for memory, not at
  each allocation, so the count costs the evaluations nothing; a reading takes some 0.15 ms.

What jlens freed still counts while the allocator keeps it for its next allocations. It gives it
back to the operating system from four seconds after it was freed, as threads convert documents,
evaluate against them or build results: of 350 MiB that dropped documents had held, half was back
after 4 seconds of such work, and all of it before 9. A process that does none of these any more,
or evaluates small JSON texts alone, keeps it for its next documents. The environment sets those
seconds, as mimalloc reads it when the library loads: `MIMALLOC_PURGE_DELAY`, a quarter of them in
milliseconds, 1,000 by default. At 25, half was back in 0.2 seconds, and no evaluation took longer
by our measures; at 0, which gives back each region as it empties, evaluations that build results
of 1,000 items or more took 22 to 62% longer.

On Linux and macOS the kernel backs memory page by page as it is written, so the resident size may
be less than the count. Each thread that evaluates takes regions of its own, and writes a part of
them: with 200 evaluations that [wait](#evaluations-that-wait), each on a carrier of its own, the
count grew by 0.6 to 2.4 MB for each, depending on its text, and the resident size by 0.2 to 0.9.

Linux may also back memory with large pages, of 2 MiB and not of 4 KiB. They are quicker to get
and to reach, but a thread holds each of them whole however little it writes there.
`/sys/kernel/mm/transparent_hugepage/enabled` says which memory gets them:

- **`madvise`**, as Ubuntu and Fedora have it: the memory of who asks for them. jlens asks for
  none. `MIMALLOC_ALLOW_THP=1` in the environment has it ask, which suits an application that
  converts large documents on few threads: the first conversion of a text of 6 MB, or of 91, took
  a tenth to a third less time. But 200 threads that each made documents of 20 KB of text then
  held 600 MB, and hold 135 without.
- **`always`**, as Debian and Red Hat have it: all memory, jlens's too. Each of the evaluations
  above that wait then took 0.7 to 2.5 MB. `MIMALLOC_ALLOW_THP=0` takes the large pages from the
  whole process, the Java heap included.

On the table's document, `memorySize()` counted 114.7 MB, 5.1 times the text, and the count of
`NativeMemory` grew by 122: the allocator's share, 5 to 8% more, or up to 16% for cut documents,
is the margin a budget adds to what `memorySize()` counts, with room for what was freed in the
last four seconds. A budget calibrated once on documents like the application's, checked against
`NativeMemory` under the application's own load:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:document_memory}}
```

### Documents as variables

An expression that reads more than one document, such as two versions of a record, or a record
and a table it refers to, takes the others as variables. An evaluation against a `Document`
binds documents by name, each the value of its `$name`:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:document_variables}}
```

- **Nothing is copied.** A document bound to a variable is read where it is, as the input is:
  no Java objects are built from it, and the evaluation converts nothing. A variable of
  `Bindings` is converted at each evaluation, as far as the expression reads it, which for a
  field of each item of a large array is that field of every item. With a variable of 100,000
  items, `$table.items[0].name` takes 8.3 ms from `Bindings` and 0.8 µs from a `Document`
  (macOS, Apple M1).
- **The names** are given with or without their `$`. One document may be bound to several
  names, and be the input too. With `null` as the input, the expression runs on its variables
  alone.
- **Bindings** go with them: `evaluate(input, documents, bindings)`. A document takes the place
  of a variable or a host function of the same name in the bindings, for that evaluation. The
  bindings stay as they are, built once for every evaluation.
- **`evaluateJson`** takes the same arguments and returns JSON text. An audit
  (`evaluateWithAudit`) takes no documents: its variables go in its `Bindings`.

Each document can keep only the fields the expression
[reads](#the-fields-an-expression-reads) of its variable, which `reads().bindings()` gives by
name:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:document_variables_read}}
```

A name that `bindings()` does not list is a variable the expression does not read, and when
`everyBinding()` is true the expression may read any of them whole: keep those documents whole.

## Native objects

`Expression`, `Document`, `Bindings`, `Schema` and `LanguageService` hold native memory. They are
`AutoCloseable`: close them when done, with `try`-with-resources or when the application stops.
Using a closed object throws an `IllegalStateException`.

One never closed is freed by a `Cleaner`, once the JVM collects and finds it unreachable. That is
for the object forgotten once, not a way to free them: the JVM collects when its heap fills, and
these objects are a few bytes of the heap each, whatever they hold in native memory, which the
JVM does not see. 300 documents of 0.9 MB of text, dropped without being closed, held 2.6 GB with
28 MB of heap in use and no collection: enough of them end the process for lack of memory
([above](#when-native-memory-runs-out)). [A limit on the documents](#a-limit-on-the-documents) has
the JVM collect when it is reached.

A class loader that has used the package, such as an application's that a server deploys again,
can be collected once its evaluations have ended, and what it left unclosed is freed with it. The
JDK keeps some of what it caches softly, which can hold the last such class loader until the heap
needs the room.

### The native library

The JAR carries the native library of each platform it supports. At first use, the package copies
the library of the running platform to a directory of its own in `java.io.tmpdir`, named after
the user and the library's content, and loads it from there; later JVMs find it there, read it to
check that it is whole, and write it again if it is not. The JAR lists the library's length and
checksum, so that only the JVM that copies it reads it there.

- **The directory is the user's alone**, as whoever can write there could have the application run
  code of theirs. The package makes it so, and refuses one that is a link, that another user owns
  or that others may write to. On Windows, where a new directory lets in whom the temporary
  directory does, it takes their permission to write from a directory of the user's own. A volume
  that keeps no permissions, such as one formatted as FAT, leaves only the content to check.
- **What the JAR holds is checked** against the checksum it lists, which the JDK does not do: a
  damaged library is refused with an `UnsatisfiedLinkError`, where it would end the JVM.
- **When it cannot be loaded**, the `UnsatisfiedLinkError` says why and names the two settings that
  lead out of it: `java.io.tmpdir`, for a directory of the user's, and `jlens.library`, the path of
  the library to load from elsewhere, such as where the temporary directory is mounted `noexec`.
- **The library is that of the classes' release.** One of another release, which a JAR shaded with
  two versions of the package may hold, or a `jlens.library` left behind by an update, is refused
  with an `UnsatisfiedLinkError` that names both versions.

## Threads

`Expression`, `Document` and `Bindings` objects can be shared between threads, virtual threads
included:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:threads}}
```

An evaluation runs on the calling thread, the carrier thread for a virtual thread, and
evaluations of one expression on several threads proceed in parallel. A virtual thread stays on
its carrier during an evaluation, as during any native call.

### Evaluations that wait

What an evaluation calls may wait, on a virtual thread too: a [host function](#host-functions), or
a [view](#views-of-the-applications-data) of the input, that asks a service, or takes a lock or a
connection of a pool.

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:waiting}}
```

On a virtual thread, that keeps the carrier meanwhile, and the JVM has one for each core. With all
of them kept, no virtual thread would run any more: neither the one that has the lock or the
connection nor, on Linux, the JDK's own, which learn that a socket has received an answer. The
JDK adds no carrier for a native call. So jlens has it add one for each evaluation that waits, for
as long as it does:

- **A thread of jlens's looks**, every 10 ms, at the evaluations on virtual threads that may call
  Java, and sets the parallelism of the JVM's scheduler, by the interface that the JDK has for it
  (`jdk.management.VirtualThreadSchedulerMXBean`). An evaluation that computes gets no carrier. The
  application may set the parallelism too, at any time: jlens adds to that. A runtime image
  made with `jlink` needs the module `jdk.management`, without which there are no more carriers.
- **The carriers stay within the scheduler's own maximum**, the system property
  `jdk.virtualThreadScheduler.maxPoolSize`, 256 by default.
- **They stay within the memory**, as each has [its conversion](#what-a-document-costs) of the
  documents that it evaluates against, and some memory of its own, counted as 2 MiB. With the
  documents and the JSON texts under evaluation, that may take an eighth of the memory of the
  machine, or of the container, or half of what the heap may take when that is less. With [a limit
  on the documents](#a-limit-on-the-documents), they may take half of it.
- **Past that, an evaluation waits before it begins**, where it keeps no carrier, until another
  ends: the newest first, as its caller is the likeliest to be there still. Those under way may wait
  for one of these, which has the lock they need, say: when none ends, a few more begin now and
  then, each counted as 0.25 MiB beside its conversions.

An evaluation that waits so still takes a platform thread, and some 0.3 MB beside what it
converts, or 0.7 to 2.4 MB where [Linux backs all memory with large pages](#measuring-it). Where
thousands wait at a time, fetch what the expression [reads](#the-fields-an-expression-reads)
first, and evaluate it against what was fetched.

### What threads keep

Each operating system thread remembers the expressions, bindings and options it has used, so
that threads evaluating thousands of expressions in turn wait for no lock: about 70 bytes for
each one. It remembers where they are and holds none of them. Closing one frees its memory at
once, or when the evaluations that run with it end, even where the threads that used it have
nothing more to do; each of those drops its 70 bytes at its next call into jlens.

JSON text and Java objects cross into the native library in a buffer the package keeps for the
evaluating thread, and the result comes back in it, so that threads evaluating small inputs
wait for no lock either, and allocate no native memory for them. The text of a `Document` crosses
in it too, and is copied from there. The package keeps these
buffers for as long as its classes are loaded: up to 64 of them, and up to three more beside
each where threads that share one evaluate at the same time. Each is 4 KiB at first and as large
as the inputs written in it and the results read from it, up to 64 KiB, so they hold 4 MiB
at most as a rule, and 16 MiB at the very most. A longer text, a
longer level of Java objects or a longer result has native memory of its own while its
evaluation runs, or its document is made, made and freed through a table the threads share: many
threads that evaluate such inputs, or get such results, at once may wait there for one another.

A `Document` used by several threads is converted once more on each operating system thread,
the first time that thread evaluates against it, and a thread keeps its conversion while the
document is open, or until another needs its room under
[the documents' limit](#a-limit-on-the-documents). Once a document is closed, each thread drops its
conversion at its next call into jlens: a carrier thread that never evaluates again keeps at most
one conversion per document closed, until it ends.

Virtual threads share their carriers, so a document evaluated from many virtual threads is
converted once per carrier that runs one of them: as many as the cores, by default
(`jdk.virtualThreadScheduler.parallelism`), and more [while evaluations
wait](#evaluations-that-wait), as the memory allows. A large document evaluated from a virtual
thread per task can thus cost a conversion per core: evaluate it from a bounded pool of platform
threads instead, and its conversions are as many as the pool's threads.

### The stack a thread needs

The evaluation grows its stack as it needs, so threads with a small stack (`-Xss`, or a
platform thread's `stackSize`) work: an evaluation nested too deep stops with `D1011` or
`U1001`, never with a crash.

Java code, though, runs only on the thread's own stack, the one the JVM knows of: a host
function, and the reader of a Java input (`evaluate(Object)`), are called only with 256 KiB of
that stack left below the call. Where less is left, the call is refused: a host function fails
with `U1001`, a read of the input with `U1004`, and both messages say the stack is short. A
thread then needs about 256 KiB of stack, plus about 4 KiB for each level that a JSONata
function recurses before it calls the host:

| Thread's stack | Windows, x86-64 | Linux, x86-64 | macOS, ARM |
|---|---|---|---|
| Smallest that calls back | 272 KiB | 256 KiB | 272 KiB |
| 1 MiB | 160 levels | 200 levels | 200 levels |
| 2 MiB | 390 levels | 470 levels | 460 levels |
| 8 MiB | 1,750 levels | 2,100 levels | 2,070 levels |

The levels are those a JSONata function recursed before it called a host function, measured
with Java 25. Evaluate deeper recursions that call the host on a platform thread with a larger
stack. An input of JSON text or a `Document` is read without calling back, so only host
functions need the room then.

## Host functions

Java functions in the bindings are called from the expression like built-in functions. Each has
an arity or a signature:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:host_functions}}
```

- **Arguments and the result** cross as values: the arguments are the Java objects of a result
  (`LinkedHashMap`, `ArrayList`, `String`, `Long`, `Double`, `Boolean`, `null`), and the result
  is read as the input is, whole, when the function returns. `null` stands for undefined, in both
  directions. A function argument arrives as a `JsonataFunction`
  ([below](#functions-as-arguments)). A result with no JSON form throws an
  `IllegalArgumentException`.
- **A signature** checks the arguments before each call, with the errors of the built-in
  functions (`T0410`, `T0412`). A parameter with `-` receives the context value when the argument
  is missing: `<n-:n>` makes `price.$double()` work. Without a signature, the arity tells
  higher-order functions how many arguments to pass: `$map` passes the index only to functions
  of two or more. An invalid signature throws a `JlensException`.
- **Asynchronous functions are not supported.** A function that returns a `CompletionStage` or
  a `Future` fails with `U1002`. Fetch what the expression needs before evaluating it, or have the
  function wait for its result itself, on a virtual thread too
  ([Evaluations that wait](#evaluations-that-wait)).
- **Precedence:** a variable and a function cannot share a name in one `Bindings`, as binding one
  replaces the other; both replace a built-in function of the same name. There is no
  `registerFunction`: `Bindings` are made once and serve every expression.

A host function bound but not called costs nothing: the evaluation looks it up when a name is
not found in its own frames ([ADR 0006](../adr/0006-host-functions.md#amendment-host-functions-looked-up-on-a-miss-025)).
A call costs about 0.6 µs on an Apple M1 beside the function's own work, with a short text in
and out, and the threads that call host functions share nothing while they do: the arguments
and the result of a call cross in memory of its own thread.

**The arguments are converted at each call**, into new Java objects, a list bound to a variable
(`$prefixes`) as well as one the expression builds. A large constant argument pays that at
every call: on an Apple M1, a list of 3,737 prefixes takes about 0.09 ms a call to convert, so
testing 1,410 codes against it through a host function takes 121 ms before it compares any.
Written in JSONata, with the list bound once, the whole test takes 7 ms:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:constant_list}}
```

A host function that holds the list itself, rather than receiving it, avoids the conversion too.

### Exceptions

An exception thrown by a host function is thrown again by the evaluation, the same object,
unchanged:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:host_exceptions}}
```

`evaluateWithAudit` reports it in its `error`, a `JlensException` whose cause is the exception.
Inside `$eval`, it becomes the error of `$eval` (`D3121`).

### Functions as arguments

A host function can call a JSONata function it receives, such as a step to retry or a fallback:
a lambda, a built-in function, a partial application, a chain or another host function. It
arrives as a `JsonataFunction`:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:functions_as_arguments}}
```

- **The call is part of the evaluation**, as when `$map` calls its function. The context value
  is `null`, and a lambda keeps the variables of its definition. The call counts as a level of
  depth, so a recursion through a host function ends with `D1011`; it checks the timeout; its
  result is limited by `maxResultSize`.
- **Arguments and the result** are converted as for a host function; `arity()` is the number of
  parameters the function declares.
- **Errors are thrown** as a `JlensException` with their codes, or as the exception a host
  function threw. The host function can catch them, or let them through, which ends the
  evaluation with that error, the same object. One that has no place, as that of a function called
  with arguments that its signature refuses, is thrown anew, with the place of the host
  function's call. One thrown again later is the error it was while it is among the last eight,
  and an exception of the host function's own after that.
- **It is valid until the host function returns, on its thread.** Called later, or from another
  thread, it throws a `JlensException` with code `U1005`.

## Errors

Errors are `JlensException`s, an unchecked exception. They carry the JSONata error fields; every
offset counts UTF-16 code units, the unit of `String`, so `source.substring(start, end)` is the
part of the source the error is about:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:errors}}
```

Evaluation errors carry the value too, as JSON text, when there is one (for `T2001`, the value
that is not a number):

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:error_value}}
```

`getMessage()` is the message. Match on `code()`, never on the message. The
[error reference](../language/errors.md) lists every code; the package's own are `U2001` (input
that is not JSON), `U2004` (a failure inside the native library, which never ends the JVM) and
`U2005` (options, reads or a JSON Schema not in their form).

## The fields an expression reads

`reads()` tells which fields of its input and of each binding an expression may read, without
evaluating it ([ADR 0016](../adr/0016-fields-read.md)): an application can fetch only those from
a database, or know which rules depend on a field. `Reads.union` combines the answers of several
expressions.

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:reads}}
```

- **The answer is an upper bound.** A `Read` is `Read.WHOLE`, the value whole, or `Read.Fields`,
  only the fields it lists, of an object, or of each item of an array; empty fields need the value
  but none of its fields, as `$count` does. On its input and bindings cut down that way, an
  expression gives the same result, or fails with the same error code. Where the analysis cannot
  follow a value, under `*` or `**`, in a constructed object or in the result, it reads the value
  whole. `input()` is `null` when the expression does not read its input.
- **A function that is not built in** reads the context of its call whole, as `reads()` does
  not know it: `$tax(price)` at the top of an expression reads the whole input. A host function
  receives its arguments and nothing else, so `reads(bindings)`, given the bindings the
  expression is evaluated with, takes a call to one of their functions as reading its arguments
  alone, and the context a `-` of its signature may take. Their functions are then all there are:
  any other variable is a value, wherever the expression puts it, where for `reads()` it may be a
  function that a call reaches, as in `($by := {'net': $net}; ($by.net)(price))`:

  ```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:reads_bindings}}
  ```

  `evaluateJson` and `evaluateFromJson` cut the [JSON text](#json-text) by what the expression reads
  with the bindings they are given, and `evaluate` takes from Java maps that hold their values what
  it reads so, before the evaluation asks for it.
- **`everyBinding()`** says the expression may read any binding whole, as `$eval` can: keep them
  all. `toJson()` gives the JSON form, which the other packages and the CLI share.
- **A name the expression binds itself may be among the bindings**, as a read of it may come
  before it is bound: with no orders, the path of `orders.items@$o{$o.id: $count($)}` ends before
  the step that binds `$o`, and its group runs once, for no item, with the variable `o` of the
  bindings. `locals()` lists such names: labels, and variables assigned in a branch, or after a
  function that reads them. An application that has no variable of that name can ignore it.

`Document.fromJson(text, read)` parses JSON text cut by a `Read`. It skips the fields the `Read`
leaves out, and the document serves each expression that went into the union as the whole one
would:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:document_read}}
```

The fields skipped are checked as JSON syntax only: a number too large for a `double`, which a
full parse rejects, passes there.

A document that is the input of some expressions and a variable of others keeps what any of
them reads of it: `Read.union` unites the `input()` of the first with the entry of `bindings()`
of the others, as `Reads.union` unites whole answers:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:read_union}}
```

## The functions an expression names

An application that lets its users write expressions may allow only some built-in functions.
`builtins()` gives those an expression names, without the `$`, sorted, and its reads the
variables it takes from the application: their bindings, without the `locals()`, which
[are its own](#the-fields-an-expression-reads). An expression that names others can be refused
before it runs.

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:builtins}}
```

The check suits an application that gives only the variables its users may name. One that gives
others too, or host functions they may not call, refuses those names wherever the bindings of the
reads have them, among the `locals()` too: with no orders, `orders.items@$secret{"k": $secret}`
reads the application's `$secret`.

A name counts wherever it is a variable, called or not (`$map(xs, $string)` names `string`), and
where a variable of the expression's, or a binding, of the same name takes the built-in's place.
`$eval` evaluates a string, whose names are known only then: an expression that names `eval` may
call any built-in. An application that allows it refuses the others at evaluation too, with a host
function of each one's name in the bindings, which takes the built-in's place in the string as in
the expression: its exception comes back as a `JlensException` with code `D3121`, as every error of
the string's does. Leave `$clone` alone, as every transform copies with it. The
[Rust guide](crate.md#the-functions-an-expression-names) says more.

## Explaining results

`evaluateWithAudit` evaluates and records how the result was reached; see the
[audit guide](audit.md). Evaluation errors are reported in the result, not thrown:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:audit}}
```

It takes Java objects, with `Bindings`, `Options` and `AuditOptions`: a level (`OFF`,
`DECISIONS`, the default, or `FULL`) and the `CaptureLimits` (`maxItems`, `maxString`,
`maxDepth`, `maxRejected`, `maxNodes`, `maxSource` and `maxCaptured`). The input is converted whole first, so a
`Document` is refused, and an input nested more than 1,000 levels deep throws a
`JlensException` with `U1001` before the evaluation, which no audit records. The result is an `AuditResult` record:

- `result()` and `error()`, a `JlensException` or `null`;
- `audit()`, the `AuditTree`: its `header()` (the level, the result, when it ran and for how
  long, the steps taken), its `root()` node, `nodeCount()` and `truncated()`. An `AuditNode` is a record: what it
  evaluated (`kind`, `source`, `span` in UTF-16 offsets, `label`), its `input`, `output` and
  `outcome`, the filters it ran, its children, and what it decided as an `AuditNode.Decision`, a
  sealed interface: a `Comparison` and its operands, `null` for one that was undefined too, which
  `leftUndefined()` and `rightUndefined()` tell; a `ShortCircuit`, a `Conditional`'s branch or
  a `Binding`;
- `explanation()`, whose `text()` is the text of `jlens eval --explain`, and whose `lines()` are
  structured lines (`depth`, `passed`, `text`, `message`, `node`) for a user interface.

A tree nests at most 250 levels, as in every package: the nodes that would make it deeper are
dropped, their recorded descendants going to their parent, and `truncated()` is set, as it is where
the audit captured more than `maxCaptured` bytes and cut the values after them short.

## Limits

| Limit | Default | Error |
|---|---|---|
| Evaluation depth (`maxDepth`) | 50,000 | `D1011` |
| Evaluation time (`timeout`) | none | `D1012` |
| Evaluation steps (`maxSteps`) | none | `U1006` |
| Length of a string built (`maxStringLength`, bytes of UTF-8) | 256 MiB | `U1001` |
| Items of an array built (`maxArrayLength`) | 16,777,216 | `U1001` |
| Size of the result as JSON text (`maxResultSize`, bytes) | 256 MiB | `U1001` |
| Entries of a regular expression's backtrack stack (`maxBacktrackStack`) | 7,864,320 | `U1001` |
| Expression nesting | 1,000 levels | `U1001` |
| Nesting of arrays and objects in a value that is bound, returned, compared, serialized or searched by `**` | 1,000 levels | `U1001` |
| Nesting of maps and lists in the input `evaluate` reads | 1,000 levels | `U1004` |
| The thread's own stack left to call a host function, or the reader of a Java input ([The stack a thread needs](#the-stack-a-thread-needs)) | 256 KiB | `U1001`, `U1004` |

The size of the result counts a value each time it appears, as the JSON text does, and also
limits the arguments passed to a host function. The stack grows as needed, so the depth limit is
that of the native targets, on any thread; see the
[evaluator chapter](../architecture/evaluator.md#guardrails). There is no cancellation from
another thread, and interrupting the thread does not stop an evaluation: use `timeout` or
`maxSteps`.

A timeout reads the clock, so the same evaluation can pass on one machine and fail on another. It
does not stop a function of yours while it runs, nor the read of a `Map` or a `List`: the evaluation
stops when that returns.
`maxSteps` does not depend on the machine: each node evaluated is a step, and so is each function
a built-in or a host function calls back, each 1,024 steps of compiling or matching
a regular expression, and each 1,024 values a walk over arrays and objects visits. The same expression, input and options take the same steps on every machine,
whichever `evaluate` method reads the input, and fail with `U1006` once the budget is spent; the
error's value is the limit. The header of an audit reports the steps an evaluation took
(`audit().header().steps()`), to set a budget from. See [ADR 0018](../adr/0018-step-limit.md). The
[performance chapter](../architecture/performance.md#java-against-the-other-implementations)
compares the package's speed and its behaviour at these limits with the other JSONata
implementations for the JVM.

## Checking expressions against a schema

A `LanguageService` checks the text of an expression without evaluating it, against a `Schema`
read from a JSON Schema document (the [schema guide](schema.md#diagnostics);
[ADR 0023](../adr/0023-schema-through-the-c-api.md)). An application that stores expressions
written against a schema checks them again when a new version of the schema arrives:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:diagnostics}}
```

- **`Schema.fromJson`** reads a JSON Schema, as text or as UTF-8 bytes. It throws a
  `JlensException` with `U2001` for text that is not JSON, and with `U2005` and the token
  `schema` for a JSON Schema that jlens refuses.
- **The builder** takes the schema of the input, the variables the expressions are evaluated
  with, each with the schema of its value or with none, and the host functions, each with its
  signature or with none. Names are given with or without `$`, and lose one at most: `$$x`
  declares the variable `$x`, which an expression writes `$$x`. `LanguageService.of(schema)` is
  a service of a schema alone, and `of(null)` checks the syntax and the built-in functions.
- **`diagnostics(text)`** returns a list of `Diagnostic` records: `severity()` (`ERROR` for a
  syntax error and for a regular expression the engine refuses, `S0302`; `WARNING` for the
  rest), `code()`, `message()` and `span()`, in UTF-16 offsets
  as an error's. The codes and the messages are those of the other packages, the language
  server and `jlens check`; the [error reference](../language/errors.md) lists them. A text
  with a syntax error does not throw: its errors are in the list.
- **Variables are checked once one is declared**: a variable that is neither declared nor
  assigned by the expression then gets `W0204`.
- **Neither object changes once made**, and both can be shared between threads. A service
  keeps what it needs of its schemas, which can be closed as soon as it is built; a new version
  of a schema is a new `Schema` and a new `LanguageService`.

### The type of the result, and the context

The builder also says what the expressions are, besides what their schemas say: the type their
result must have, as the conditions of a rules engine must give a boolean, and the path whose
items they are evaluated against, as the body of `items.( … )` (the
[schema guide](schema.md#the-type-of-the-result)). They are those of `jlens.json` in an editor:

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:result_type}}
```

- **`resultType(types...)`** takes one JSON type's name or several, as JSON Schema writes them;
  `"number"` accepts an integer. The diagnostics then warn about a result that never has one
  of them (`W0212`), may have another (`W0213`) or may be undefined (`W0214`). A name that is
  not a JSON type throws an `IllegalArgumentException`.
- **`contextPath(path)`** takes the path as `Use` paths are written, `items[]` or
  `orders[].items[]`: the item is the context of the expressions, and `%` its parent. A path
  the schema does not have gives an unknown context, where no field is warned about; one that is
  not written as a path (`items..price`) makes `build()` throw a `JlensException`, `U2005`.
- **`resultType(text)`** returns a `ResultType` record: `types()`, the types the result may
  have (`null` where they are not known, as without a schema or with a syntax error);
  `undefined()` and `sequence()`, the spans, in UTF-16 offsets, of the operands that may make
  it undefined or several values, `null` where none does; and `check()`, `ALWAYS`, `NEVER`,
  `MAYBE` or `UNKNOWN` against the types of `resultType`, `null` when the service expects none.

### A schema in several documents

A `$ref` may lead to another document. The package never fetches one: a `Schema.Loader` takes
each document with its URI (the [schema guide](schema.md#a-schema-in-several-documents);
[ADR 0025](../adr/0025-references-to-other-documents.md)):

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:documents}}
```

- **`Schema.loader()`** takes `document(uri, text)` for each other document, as text or as
  UTF-8 bytes, and `uri(uri)` for the URI of the schema itself, which its `$ref`s are resolved
  against when it has no `$id`. `load(text)` reads the schema; a document that is not JSON
  fails it with `U2001`.
- **A `$ref` that is not followed does not fail the load.** Its place is unknown: nothing is
  warned under it, and what an expression uses marks it `unknown()`, so that a load with the
  document shows as a change.
- **`schema.unresolved()`** lists those `$ref`s as `UnresolvedRef` records: `place()`, where
  it is written; `reference()`, its text; `uri()`, what it resolves to; and `document()`, the
  URI of the document to give, `null` when the document is there without that place.
  `schema.missingDocuments()` lists the documents to give, each once.
- **`schema.unread()`** lists the keywords the load did not read, whose places are unknown as
  well, as `UnreadKeyword` records: `place()`, the schema that has one, and `keyword()`
  (`$dynamicRef`, `$recursiveRef`, or a `type` that names no JSON type; the
  [schema guide](schema.md#the-keywords-jlens-reads) lists the keywords).
- **`schema.openTuples()`** lists the tuples that say nothing of the items after them, as
  `OpenTuple` records with their `place()`. They are read, unlike the places above, but any
  item may follow them, so their items are checked only at a literal index inside the tuple,
  which may be less than the schema's author meant (the
  [schema guide](schema.md#the-keywords-jlens-reads) says what closes one).
- **`schema.simplified()`** lists the schemas the load read less closely than they are written,
  as `Simplified` records with their `place()`: nested, they repeat their parts past the load's
  budget, and the copies are left out, which leaves their places unknown (the
  [schema guide](schema.md#the-keywords-jlens-reads) says which shapes). These lists are read
  with the schema, and are there after it is closed.

## What an expression uses of its schema

Diagnostics tell whether a stored expression still passes with a new version of its schema.
They do not tell whether something it uses changed while the expression stays valid: an
enumeration that gained `held` leaves `status = 'open'` passing, and the expression may need
a case for it. `uses` tells what the schema says of
each field an expression reads, and `changes` compares two such answers (the
[schema guide](schema.md#what-an-expression-uses-of-its-schema) describes both):

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:uses}}
```

- **A host function declared to the service** reads its arguments alone, as a `HostFunction`
  receives nothing else: `$describe(items[0])` uses `items`, not the whole input, which every
  change of the schema would be a change of. A function that is not declared reads its context
  whole.
- **`service.uses(expression)`** returns a `Uses` record: `input()`, a map from each path the
  expression reads of its input to a `Use`, `null` when it does not read it; `bindings()`, the
  same for each variable; and `everyBinding()`. A `Use` has what the schema says of the path:
  `types()`, `enumeration()` and `closed()`, `domain()`, `format()`, `required()`, `minItems()`,
  and `unknown()` for a field the schema does not declare. The values of an enumeration are JSON
  values: a `String`, a `BigDecimal`, a `Boolean`, `null`, a `List` or a `Map`. `omitted()` has the
  digests of what the entry leaves out, empty but over a schema that says the same in very many
  places ([how large an answer may be](schema.md#how-large-an-answer-may-be)).
- **`toJson()` and `Uses.fromJson`** write and read the JSON form, the one every jlens package
  gives: keep it beside the expression. Compare two answers with `changes` or `equals`, not by
  their text.
- **`old.changes(current)`** returns a `UsesChanges` record, and needs neither schema nor
  service. `isEmpty()` says that nothing the expression uses changed. `input()` and each entry
  of `bindings()` are `PathChanges`: the paths `added()` and `removed()`, each with its `Use`,
  and the paths `changed()`, each with a `UseChanges` whose components are `null` where
  nothing changed and a `Change` with `before()` and `after()` where something did; an
  enumeration also gives the values `added()` and `removed()`, and `omitted()` the names of what
  changed and an answer leaves out. `toJson()` writes the form of the other packages, in which the
  two sides are `old` and `new`.
- **The records cannot be changed**, and none holds native memory.

## The fields of a schema

An application that builds its own list of attributes, or matches the fields of two versions of
a schema, takes them from `fields()`, without walking the schema (the
[schema guide](schema.md#the-fields-of-a-schema) says what each holds):

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:fields}}
```

- **`service.fields()`** returns a `ListedField` for each path of the schema of the service's
  input, in the order of the paths, which are those of `uses`: `path()`, `typeSummary()` (as
  completion shows it), `someValues()` (whether it tells of [some of the
  values](schema.md#what-some-of-the-values-have) only), `types()`, `required()` (`null` for the
  value itself and for the items of an array), `label()`, `description()`, `enumeration()` and `closed()`, `domain()`,
  `format()`, `extensions()`, the field's own `x-` keywords as written, such as a key of the
  application's, and `omitted()`, as a `Use` has it. A hidden field is left out, with what is under
  it.
- **The records cannot be changed**, and none holds native memory.

## Fields renamed by a new version

When a new version of a schema renames fields, `rename` rewrites an expression written against
the old one, given a table of paths, each old path to its new one, here built from the two
versions' `fields()`, matched by a key of the application's (the [schema
guide](schema.md#fields-renamed-by-a-new-version) says what it renames and why it may not be
sure):

```java
{{#include ../../../crates/jlens-java/java/src/test/java/io/github/thkprado/jlens/GuideTest.java:rename}}
```

- **`service.rename(expression, renames)`** returns a `Renamed`: `text()`, the rewritten
  expression; `edits()`, each name replaced with its `Span`; and `unsure()`, the places it leaves
  as written, each with its `Span`, `path()` and `reason()` (`WHOLE`, `STRING`, `MIXED` or
  `LOST`). Spans are UTF-16, as Java strings count.
- **The last assertion is a step of the migration**, which an application must not leave out.
  `fields()` does not list every place of a field: one under a definition that refers to itself is
  listed once, and one in an object that the schema describes without naming it
  (`additionalProperties`) is not. There `rename` leaves the old name in the text, with `unsure()` empty,
  and `uses` of the new version has its path as `unknown()`, such as `sub[].name`: give it an entry in the
  table, and rename again. The schema guide tells [what else the table may
  miss](schema.md#places-that-the-table-misses).
- **A table that is not one of renames** throws a `JlensException` with `U2005`.

## What the package leaves out

Completion, hover and signature help, which serve a person typing, are not in the Java package:
editors reach them through the [language server](editors.md) and the
[WebAssembly package](wasm.md). Schema inference is not either: `jlens schema infer` writes a
JSON Schema from sample documents, which `Schema.fromJson` reads. They can be added when a Java
application asks for them.

## Building from source

From a checkout, with Rust and a JDK 25 or later:

```sh
cargo xtask java          # builds the native library, then runs mvnw verify in crates/jlens-java/java
```

The JAR in `crates/jlens-java/java/target` then carries the library of the host platform only.
