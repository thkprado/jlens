# Changelog

All notable changes are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed

- An evaluation of JSON text (`evaluateJson` in WebAssembly and Java, `evaluate_json` in Python, the
  command line), or of a `Document` with variables, gives the right result again where a transform stores
  a function in the object that it updates, and calls it from there on a value of the input or of a
  variable. It keeps of them what `reads` tells, which in 0.41.0 left out what such a function reads of the
  context of its call: `({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($q := f; $$.a.$q())}|).r` gave
  `"{}"` for any object `a`.
- `rename` lists as `mixed` a step that may read a renamed field and one of the object that a transform
  updates, as `name` in `b ~> |$|{"c": (x ? $$.a : $).name}|`, where it renamed it.
- The language service tells again what a field is that the schemas of an object only name, in
  `required` say, and that none of them declares: what `unevaluatedProperties` says. In 0.41.0 a branch,
  a `then` or a `$ref` beside it left the field unknown: in `{"required": ["email"], "anyOf": [{"properties":
  {"phone": {}}}, {}], "unevaluatedProperties": {"type": "string"}}`, `email * 2` had no `W0209`, and the
  changes between two versions of the schema did not tell that it became a number. The same goes for a
  required field that only a `then` or `dependentSchemas` declares, where `"unevaluatedProperties": false`
  closes the object, and for one that both `then` and `else` declare: the values that they allow are offered
  and checked again. One that only some branches of an `anyOf` declare is now known in such a closed object too.
- A value that `enum` or `const` lists has the types of those, beside a `$ref` to a definition that refers
  to itself and a keyword such as `properties` or `items`. The language service took it for an object, or
  an array, and told `W0210` of `x = true` where `true` is one of the values that `x` may have.
- In WebAssembly, an evaluation that fits in its `timeout` no longer fails with `D1012`, as it could in
  0.41.0 where the input has a `toJSON` that takes more than a millisecond, or the machine was busy as
  the evaluation started. The time at which the reads of an array of more than 16 items stop was counted
  apart, from before the input was converted: one that stopped while the evaluation had time left
  read its array again, its getters and `toJSON`s included, and with no limit. So an evaluation past its
  timeout could also go on for as long as that array took: 1.25 s under a timeout of 50 ms, for sixty
  getters of 20 ms.
- In WebAssembly, documents, expressions and language services that are let go of without `free()` no longer
  take several times as much of the module's memory as in 0.40.0. Node.js 20 to 24 and Safari free them
  mostly as that memory grows, and since 0.41.0 it grows by a quarter of its size at a time. 19,000 documents
  of 65 KB left it at 1,260 MiB in Node.js 24, where 0.40.0 left 130. With messages of 900 KB a server
  reached, within minutes, the 4 GiB that a module can have, and its calls failed. Now it grows by 1 MiB
  while what they held makes the room, which leaves 206 MiB, and the first calls on large inputs are as quick
  as in 0.41.0. Node.js 26, Edge and Firefox free them once the memory has doubled, with any version, or for
  garbage of the application's own: 4,000 of those documents leave 500 to 700 MiB there, and 6 when each is
  freed. Call `free()`, or use `using`, for what a loop or a request makes.
- In WebAssembly, a call that a getter or a `toJSON` of what it reads makes again, without end, leaves the
  module usable whichever call it is, and not an evaluation alone: `reads()` fails with `D1011`, as an
  evaluation does, and what takes data, such as `new Document()`, with a `TypeError` whose message tells
  it. In 0.41.0 `reads()` ended with the engine's `RangeError`, and now and then every evaluation after it
  failed, and Node.js ended once it collected an expression. So did `new Document()` and `schemaReport()`,
  more seldom, and `schemaReport()` in 0.40.0 too.
- In Java 25, evaluations that wait on virtual threads, in a host function say, get their carriers whichever
  threads start them. In 0.41.0, where many platform threads started them, as a server's may, no virtual
  thread of the JVM ran for some 20 seconds, or 36 with 16 processors: 300 evaluations, each started by a
  thread of its own, took 20 s with four, and take 0.1. It came with the first evaluations that waited, and
  at times with later ones. The JVM's scheduler takes no carrier more for a virtual thread that comes in a
  queue where others are, and such threads share eight queues. In 0.40.0 those evaluations never ended.
  Java 26 and 27, whose scheduler takes one as jlens raises its parallelism, did not stop.

### Documentation

- A test runs the `jlens` commands that the book and the READMEs show, and compares what each prints with
  what its page says. Fourteen did not give what the page showed: an expression was between double quotes,
  where the shell replaces `$sum`; two read a field that the schema of the page does not have; and answers
  had lost lines without a sign of it, which `…` marks now. The files that they read are in
  [`docs/examples`](docs/examples/README.md), for a reader to run them too.
- The pages on [operators](docs/src/language/operators.md#precedence) and on annotations tell what follows
  `??` and `?:`: all up to the end of the expression or of its parentheses, as in jsonata-js. The table
  had them beside the comparisons, which made `a ?? b and c` read as `(a ?? b) and c`, and it is `a ?? (b and c)`.
- The Java and Python guides tell what closing a document does not give back: what a thread converted of it
  stays until that thread calls jlens again, or ends, and counts for the limit of the documents' memory. 15
  idle threads of a pool keep 172 MiB of a document of 1 MB. They said that closing it was enough.
- The guide of WebAssembly tells when `free()` is the only way: an expression with a function of
  `registerFunction` that refers to it, as by the `this` of an object that holds both, is never collected.
  In jsonata-js it is, so the page for applications that call it today says so too.
- The recipe for [renamed fields](docs/src/guides/schema.md#places-that-the-table-misses) tells the places
  that a table made from `fields()` misses, where `rename` leaves the old name and says nothing: those under
  a definition that refers to itself, and those in an object whose fields the schema does not name. The
  guide of WebAssembly has the step that finds them, which only Rust's and Java's had.
- [Compatibility](docs/src/language/compatibility.md) has a difference that it lacked: a function given as an
  argument to one that the expression defines takes its context there, as JSONata's documentation says.
  `(function($q) { a.$q() })($string)` is the text of `a`, and `"null"` in jsonata-js.
- The guide of the command line tells what its offsets count: bytes in a span, characters in a line, a
  column and `--cursor`, UTF-16 units in an error's `position`. And the schema guide said that a parent
  (`%`) after a step in parentheses is not checked, which it is: `customer.(login).%.nme` has its warning.

## [0.41.0]

The 64 findings of the third outside review that 0.40.0 left to this version, each checked first and
fixed with a test that failed before, and what was found while fixing them. Limits hold where they did
not: a timeout stops an evaluation at a host function's call or at a read of its input, an audit has a
limit on all that it captures, and the limit on the documents' memory makes room before it refuses one.
In Java, a map that computes its values is asked only for what the evaluation reaches, an evaluation may
wait on a virtual thread, and on Windows too the native library is loaded from a directory of the
user's alone. In WebAssembly, a deep recursion of any shape ends with `D1011` in Node.js, Chrome, Firefox
and Safari, workers included, and the first `evaluateJson` of 30 MB takes 0.8 s, where it took 29. What a
JSON Schema says of some of the values only no longer narrows the others, and completion and hover tell
it as such; `uses` tells of the fields that a schema describes without naming them; and the language
service takes time in proportion to the schema and to the expression. `reads` tells the fields that an
expression with functions of its own reads, so that a rule keeps no more of a long text than it needs. An
error in a function that `~>` applies, or that `$eval` returned, tells where it is. The Java and Python
packages and the `jlens` command use mimalloc 3.7.3 on every platform. In the mean of the benchmark's
cases evaluations take 4 to 8% less time, natively and in the packages (2% from JSON text in
WebAssembly), 2,000 rules in turn 12 to 19% less, and a schema's load up to 30% less. Some expressions
take more steps (*Step counts*, below), and some types of the language service and of audits have new
fields (*Migration from 0.40*, below). jlens follows jsonata-js 2.3.3 and three fixes of its main branch
after it, whose suite it passes but for six documented differences. `jlens-regress` 0.35.6.

### Added

- `MemoryBudget::shedding` makes a budget for threads that keep what they convert for their next
  evaluations (0.41 #14): before it refuses, the thread drops some of what it keeps, and then the
  others do, each where it calls `MemoryBudget::give_way`.
- `HostFunction::from_call` and `from_call_with_signature` make a host function that takes its
  arguments from the call (0.41 #15): `HostCall::argument_to` writes one with an application's
  `output::Builder`, as `evaluate_document_to` writes a result, and `Callable::call_to` the result of a
  function that it calls. A list of numbers goes straight into the application's own form, with no
  `serde_json::Value` of 72 bytes for each.
- `jlens_core::memory::grow_ahead` has a WebAssembly module's memory grow ahead of its allocator, as the
  package's does, and `jlens_core::functions::use_pow`, on wasm32 alone, has the host compute powers
  (0.41 #13).
- `cargo xtask ab --mode schema` compares two revisions at loading JSON Schemas that its program writes
  (0.41 #4): 2,000 definitions that lead back to one another, 300 branches of 30 fields each, and a
  schema in 100 documents. The other modes also time host functions written in Rust, given a number, a
  text, an object, a long list and a function to call back. No measure of a release did either.
- `jlens_core::parse_json` reads a JSON text nested up to 1,000 levels deep, as deep as any value that
  jlens reads, and `parse_json_within` up to as many levels as it is given (0.41 #16). `serde_json`
  stops at 127.
- `uses` tells what a schema says of what it does not name (0.41 #17): `prices.*` for the fields that
  `additionalProperties` describes, `headers./^x-/` for those of a pattern of `patternProperties`,
  `point[0]` for the item at a position of a tuple, and `minItems`, the fewest items an array has
  (`Use::min_items` in Rust, `minItems()` in Java). `changes` and `jlens schema changes` compare them.
- Completion, hover and the list of fields have [what some of the values
  have](docs/src/guides/schema.md#what-some-of-the-values-have), and say that it is so (0.41 #28). Where a
  schema tells what a value is by an `if` with its `then` alone, or by a branch of `anyOf` beside one that
  takes any value, `component.` offers `kind`, `string (some values)`, and `component.kind = ` its values.
  So do the items of a tuple that any item may follow, by what its positions say. Nothing is warned about
  it, and neither the type of a result nor `uses` tells of it. Of SchemaStore's
  1,084 schemas, completion offers more than 0.40.0 at 2,421 places. In Rust these are the shapes of
  `Shape::some_values`, which `to_json_schema` writes as branches of `anyOf` beside `{}`; in the list of
  fields, `ListedField::some_values`, `someValues` in JSON and in TypeScript, `someValues()` in Java.
- `AuditTree::from_json` reads an audit from the JSON that it was written as, by any of the packages or by
  `jlens eval --audit json`, in this version or in an earlier one (0.41 #18). `serde_json::from_str` stops at
  127 levels, which the audit of 64 conditions joined by `and` passes: an application could not read back
  what it had stored.
- An audit has a limit on what it captures in all, 8 MiB by default (0.41 #18): `CaptureLimits::max_captured`
  in Rust, `maxCaptured` in WebAssembly, in Java and in the C API, `max_captured` in Python.
- `Schema::observe_all` adds many samples to a schema at once (0.41 #19). `observe` counts again, for each, how many
  of the objects have each field.
- `cargo xtask growth --schema <revision>` times what a load, an inference and the language service take as their
  input doubles (0.41 #19), in the 86 forms under `schemas` in `benches/growth.json`. A unit test counts what each looks
  at, the same on any machine, and fails where twice the input takes more than 2.25 times the looks, or gives an answer
  more than 2.25 times as long.
- `W0104` warns of a byte order mark at the start of an expression (0.41 #20), in `jlens check`, the language
  service and `parse_recover`. An evaluation reads the mark as part of the first name, as jsonata-js does, so
  that `total` is a field that the input does not have; the rest of the text is checked as if it were not there.
- `LanguageService::with_schema` makes a service over an `Arc<Schema>` that other services share, which
  `with_variable_schema` takes too (0.41 #20). In `jlens-lsp`, `config::Schemas` makes the services of the
  entries of `jlens.json` so, `config::Finder` finds the entry of each of many files, and `file` reads the text
  of a file whatever wrote it.
- `Expression::input_read` tells what to keep of the input of an evaluation with given bindings, for
  `Document::parse_cut` (0.41 #3). The expression keeps the answer for the first sets of host functions that it is
  given, so that an application can ask at each evaluation, as the packages' `evaluateJson` does. And
  `Expression::reads_knowing` tells what an expression reads when some of its host functions are known and others
  may come.
- `cargo xtask growth` also times what the analysis under `reads` and `rename` takes as the expression doubles
  (0.41 #3), in the 34 forms under `reads` in `benches/growth.json`, and a unit test counts what each looks at.
- `uses` and the list of fields tell what they leave out (0.41 #29). Where a schema says the same at length in very
  many places, an entry has in `omitted` the names of the members that it leaves out, each with a digest, by which
  `changes` still compares two answers; and `$` tells there that not every path is listed. The guide has [both
  limits](docs/src/guides/schema.md#how-large-an-answer-may-be), which none of the 1,084 schemas of SchemaStore
  reaches. In Rust these are `Use::omitted`, `ListedField::omitted` and, for what changed and is not told,
  `UseChanges::omitted`; Java and TypeScript have them by the same name.
- `format_json_within` writes the text that `format_json` does up to a length in bytes, and gives `None` for a longer
  one (0.41 #24).
- `cargo xtask differential` compares what the errors tell besides their code (0.41 #24): their position, token,
  message and values. Its runner changes where jsonata-js places an error, so that both engines tell where it
  happened. Four processes share the cases: 20,000 take 17 s where they took 45, and one that runs out of memory
  no longer ends the run.

### Fixed

- A timeout stops an evaluation at the call of a host function, or at the read of its input,
  that passes it (0.41 #11). The clock was read every 256 steps, however long the host took in
  them: under a timeout of 100 ms, a function that takes 20 ms was called 83 to 248 times, a list
  of fifty objects that take 100 ms each to read was read whole, and an evaluation whose last
  calls passed its timeout gave its result. The clock is now also read after each call of a host
  function, before each call back of a function it was given, and after the reads of a Rust
  `Source`, a JavaScript object, a Python dictionary or a Java `Map`, up to 16 of them together
  while they are quick. Once a read has passed the timeout, no other is made.
- A call of a function takes memory for the arguments it is given, and a partial application for
  those it keeps, where each took room for every parameter of the function (0.41 #11): with 33,000
  parameters, a recursion took 2.9 GB within 40,000 steps, and 1,000 partial applications 2.7 GB;
  each takes under 1 MB now. A partial application of another no longer adds a frame that every
  lookup of an outer variable passes: 100,000 of them, one of another, and then 9,000 lookups took
  8.7 s, and take 0.06 s. A partial application takes 5% less time to call and 38% less to make.
- Compiling `%` inside nested arrays, blocks or calls takes memory in proportion to the text (0.41
  #11): each level kept a copy of the ancestors that those inside it look for, so that 120,000
  of them in 900 arrays, 241 KB of text, took 884 MB, and take 32 MB now, in a fifth of the time.
- `reads` names a variable whose items an expression copies and leaves, as in `([$p]; 1)` (0.41
  #11). An evaluation against a `Document`, or of a JSON text in the packages, converts only the
  variables that the expression reads, and so did not count that array's items toward
  `max_array_length` and `max_steps`, where the other evaluations did.
- Compiling a regular expression with the flags `iv` asks the evaluation's limits for the ranges
  that the complement of a class inside a class merges, `[[^a]…]`, some 1,400 for each
  (`jlens-regress` 0.35.6, 0.41 #11): 1 MB of `[^` nested 250 deep compiled for 1.1 s and counted
  2,000 steps, and counts 53,000 now.
- A partial application of a built-in function checks its arguments as a direct call does, each in
  its place (0.41 #12). An argument of another type was no argument to the function, which answered
  without it and without notice: `$uppercase(?)(5)` and `$round(?, 1)("2.25")` gave nothing and
  `$join(?, "-")([1, 2])` gave "-", and now fail with `T0410` or `T0412`; `$sum(?)(5)` gave nothing,
  and is 5. `$clone(?)` still reads a text as JSON, as in jsonata-js. A partial application of a
  host function with a signature checks each argument in its place too, where one of another type
  went to the next parameter that takes it, and the function got the first as undefined; and an
  optional function may be left out of it, which failed.
- Errors write numbers as JavaScript does, and name the token that jsonata-js names (0.41 #12):
  `[1 2]` tells "got 2", where it told "got 2.0", and `a.b := 1` has the `token` ".", where it had
  null. `T1003` and `D1009` from a group-by are at its `{`, where they were at the start of the
  path before it, which may be lines above.
- `$fromMillis` writes a year in roman numerals, letters or words whole, whatever its least width
  (0.41 #12): `[YI,2]` gave "LXX" for 1970. `$parseInteger`, a time zone and a width read
  hexadecimal digits after `0x`, as JavaScript's `parseInt` does: `$parseInteger("0x1F", "0")` gave
  0, and is 31.
- A signature that is no list of types is read as jsonata-js 2.3.3 reads it (0.41 #12): a choice that
  holds a `]`, as `<(s]?)>`, takes a string, where every call failed, and `??`, `-?` and `+?` take as
  few arguments as they can.
- A range that is empty or too long is so wherever its ends are, as in jsonata-js (0.41 #12):
  `[1e21..5]` is `[]` and `[1..9007199254740992]` fails with `D2014`, where both failed as if an end
  were no integer. `b@$`, which names no variable, binds none: it gives the items of `b`.
- Java asks a map or a list that computes its values only for what the evaluation reaches, and once
  (0.41 #14). Over 1,000 rows that fetch their customer, `rows[id = 5].customer.name` asked each
  for it, and asks the one it picks; `items[0].id` and `$count(items)` over an `AbstractList` of
  100,000 items asked for all of them, and ask for one and for none. The JDK's own maps and lists,
  and other maps that are `Serializable`, hold their values and are read ahead, as before.
- Java on Windows loads the native library from a directory that is the user's alone, as it did
  on Linux and macOS, and on every system reads the library there before it loads it (0.41 #14).
  It looked at the file's size alone: where users share a temporary directory, another could put
  a library of theirs in its place, and one damaged by a power failure stopped every JVM until
  someone deleted it. A temporary directory whose name the system's code page does not write
  works too, and when no library can be loaded the error names the settings that lead out of it.
  A library damaged inside the JAR is refused, where it ended the JVM.
- Java on Linux finds its native library on every system that uses musl, and on a thread that was
  interrupted (0.41 #14). It knew musl by the name that Alpine gives its file: where musl keeps its
  own, `libc.so`, a JVM took glibc's library, which does not load there. On Alpine, one whose first
  evaluation ran on a thread that was interrupted did the same, and no evaluation of that JVM worked.
- The Java classes refuse a native library of another version (0.41 #14): a JAR shaded again with
  an older one ran it under the new classes, without an error.
- A class loader that used the Java package is collected with it (0.41 #14), and frees the native
  memory of what it left unclosed: an application that a server deployed again stayed in the heap
  with all that its static fields held.
- An evaluation on a virtual thread may wait, in a host function or a map of its input (Java,
  0.41 #14): for another virtual thread, a lock that one holds or, on Linux, an answer read from a
  socket. It keeps its carrier meanwhile, and once as many waited as there are carriers, no virtual
  thread of the JVM ran, often for good. jlens has the JVM add a carrier for each that waits, by the
  JDK's interface for its scheduler: 1,500 evaluations of 50 ms each on four carriers took 19 s, and
  take 0.4. The module requires `jdk.management`.
- The conversions of documents that no evaluation uses make room before the documents' memory limit
  refuses, in Java and Python (0.41 #14). Each thread keeps its conversion of a document for its next
  evaluations, so that of 144 evaluations by four threads over twelve documents of 720 KB, under a
  limit of 128 MB, 123 failed, and none does now. The thread that needs the room drops those that it
  does not use, and the others then drop theirs, each as it next calls jlens, to be made again when
  they are needed. A thread that makes no more calls keeps its own.
- In Java, what the documents' memory limit still refuses is tried once more after a collection (0.41
  #14). Documents dropped without being closed hold their memory until the JVM collects, which
  their few bytes of its heap never ask for, so that a limit refused every new document for their
  sake. After a collection that made no room, no other is asked for for a while.
- In Java, a view of data that nests without end, such as entities that refer to each other, fails
  with `U1001` at 1,000 levels as a variable, a host function's result, an argument of a
  `JsonataFunction` and the input of an audit (0.41 #14), as it does as the input of an evaluation:
  it filled the heap. What a map of the input throws, of any class, fails the evaluation with
  `U1004` where the expression reads the value, and there alone, also at the input's first level.
  A result past 2 GiB throws an `OutOfMemoryError`, not an `IllegalStateException`.
- An evaluation keeps the last eight errors that its host functions catch, in Java, Python and
  WebAssembly, where it kept all until it ended (0.41 #15). 400,000 that a Java function caught held
  406 MiB of the heap and 192 of native memory, and hold none. Python and WebAssembly compared each with
  those before it: 32,000 of a JavaScript function's took 4.8 s, and take 0.4. An older one that the
  function throws again is told as an exception of its own.
- The arguments of a host function take less memory on their way to it (0.41 #15), and so does the
  result of a function that it calls: ten million numbers took 1,280 MiB of native memory in Java
  and 992 in Python, and take 564 and 536; three million took 234 MiB of the WebAssembly module's
  memory, and take 144.
- An error of a function that a host function calls, let through, tells where it is in Python and
  WebAssembly (0.41 #15): that of `$f($uppercase, 1)`, whose `$f` calls the function it is given, had
  no `position` nor `token` in Python, no `start` nor `end` in either, and a message about "function
  undefined". In Java the same object is thrown again, as the documentation said, unless it lacks its
  place.
- Python reads an `OrderedDict` in its own order (0.41 #15), which `move_to_end` changes: `$keys` and
  the results gave the order in which its keys were first set.
- `evaluate` in WebAssembly throws the exception of the level of the input that stopped it (0.41 #15).
  With two getters that throw, one read by `$distinct` only in case it told items apart, it threw
  that one's.
- In WebAssembly, a deep recursion of any shape ends with `D1011` before the JavaScript engine's stack
  does (0.41 #13). One through `$sum`, `$not` or `$lookup` ran past its end, and so did a second
  recursion of another shape in the same evaluation, with `maxDepth` raised or far less of the stack
  left: the engine's `RangeError` left what the call used in the module's memory for good, and
  after enough of them the module unusable. What compiles, analyses or converts an expression, reads
  or writes a deep value or an audit, or loads a schema looks at that stack too: with little of it left,
  compiling fails with `U1001`, and the others with `D1011`: `ast()`, `reads()` and `parseRecover()`, a
  document's `toJSON()` and `memorySize()`, `evaluateWithAudit()`, `inferSchema()`,
  `missingOverridePaths()`, `schemaReport()` and `new LanguageService()`.
- The same holds in a Web Worker, in Firefox and in Safari (0.41 #13). The package asked for room in a
  way that Firefox never refuses, and counted on the 1 MiB that V8 gives a page: in a worker of Chrome's,
  which has half of it, and of Safari's, with 400 KiB and larger frames, recursions within the default
  `maxDepth` ended in the engine's error, some after 25 calls in Safari's. They end with `D1011` there, in
  Safari's after up to three tenths fewer calls. The [guide](docs/src/guides/wasm.md#limits-and-memory)
  says how many fit in each.
- A timeout stops the read of an array between two of its items in WebAssembly (0.41 #13). An array of
  up to 16,384 was read in one call, with the getters and the `toJSON`s of all its items: fifty getters
  of 50 ms ran for 2.5 s under a timeout of 100 ms.
- An exception that JavaScript throws into the WebAssembly module leaves nothing there (0.41 #13), with
  `wasm-bindgen` 0.2.131. That of a host function, caught by another or not, of a getter of the input, or
  of a `BigInt` in it kept a place in a table for good, and the module ended after 8,388,600 of them.
- An object of the WebAssembly package that was freed throws a `TypeError` when it is used (0.41 #13).
  The call entered the module and failed there, where each kept some of its stack: after 7,101 of
  them no call worked. `free()` called again does nothing, and called while an expression or a document
  is in use, by a host function, releases it when that ends, where it threw and lost its
  memory. One freed through a `Proxy`, as Vue's `reactive` makes, was freed again by the garbage
  collector, and took the memory of another with it: a live document could read as `null`.
- The WebAssembly module's memory grows ahead of what fills it (0.41 #13), by a quarter of its size. It grew
  by 64 KiB at a time, and past 64 MiB V8 collects the garbage of the whole page at each growth: the first
  `evaluateJson` of 30 MB took 29 s in Node.js, and takes 0.8, and that of 10 MB 1.05 s, and takes 0.25.
- `$power` gives the last digit that `Math.pow` gives in WebAssembly (0.41 #13), as in jsonata-js, where one in
  ten differed (`$power(1.01, 11)`), and `$parseInteger` reads texts of more than 17 letters in every
  package as jsonata-js does.
- What describes a schema, an override or a variable in JavaScript is refused with a `TypeError` when it
  holds a function or a symbol at any level (0.41 #13), named by its place (`overrides.a.enum[1]`), where one
  below the first was left out without a word. A function or a class with a `toJSON` in the input is what
  that returns, as `JSON.stringify` reads it.
- What a JSON Schema says of some of the values only no longer narrows the others (0.41 #16): a branch of
  `anyOf` or `oneOf`, `then`, `else`, a schema of `dependentSchemas`. A field had the type that one of them
  gives it, whatever the rest of the schema says of it: where `value` is a string or a number, and a number
  in the branch of `"kind": "number"`, `value = "abc"` was warned as never true (`W0210`). A value, a field
  or an item that one of them leaves to be anything is not known now, and nothing is warned about it.
  Completion offers what they tell of it, marked as what some of the values have (0.41 #28, above). A
  `minItems` or a `maxItems` beside one of several `$ref`s to a recursive definition was taken for all of them,
  and is of the arrays of that one (0.41 #28).
- `"marker": false` in `properties` says that the object has no `marker` (0.41 #28). It was read as a field
  that may be anything, so that beside a branch where it is a string nothing was known of it: it is a
  string where it is there, and a name that the schema lacks (`W0201`) in an object that lists other fields
  and leaves no more open.
- A name that only some of a schema's parts require is a field that the object may have (0.41 #16): with
  `"anyOf": [{"required": ["email"]}, {"required": ["phone"]}]`, `email` was warned as one that the schema
  lacks (`W0201`). So are the names that `then`, `else`, `dependentSchemas` and `dependentRequired` give, and
  those that an `if` tests.
- `properties` and `items` in a part of a schema with no `type`, a branch or what a `$ref` leads to, take no
  type from the value (0.41 #16). With `"type": ["object", "null"]` beside branches that list fields,
  `discount = null` was warned as never true. They tell that the value is an object, or an array, only
  where nothing gives a `type`.
- `unevaluatedProperties` and `unevaluatedItems` speak of the fields and the items that no schema of the value
  gives (0.41 #16). They were read as `additionalProperties` and `items` are, of what the schema itself does
  not list: `false` beside a `$ref` to an object with other fields of any name closed it to them
  (`W0201`).
- A load past its budget leads to no warning about what it did not read (0.41 #16), as the guide says. A
  place that it leaves out is unknown whatever another schema says of it, and the names required beside a
  `$ref` whose target is read once are fields that the object may have, where each was warned as one that the
  schema lacks (`W0201`).
- The schema that `jlens schema infer` writes loads however deep its samples are (0.41 #16). From 63 objects
  one inside another on, `jlens check`, the language server, `jlens.json` and the Java package refused it,
  with `recursion limit exceeded`: its text nests twice as deep as they do. They read any schema of up to 64
  levels of fields and items now, as the WebAssembly package did.
- An inferred schema takes each of its samples (0.41 #16). A list of the values seen left out the `null` among
  them, so that a validator refused it, and a range that ends in an integer that no double holds, past 2⁵³,
  could leave that integer out: it ends at the next double now.
- An override that gives the `type` of a path drops what the samples said of other types (0.41 #16): the
  fields of an object that it makes a string stayed in the schema written, which was then read as either.
  And one for a path below a place of strings drops the list of the strings seen, which refused the
  object that the path makes of it.
- `uses` gives the same answer for two schemas only where they give the expression the same type and the
  same warnings (0.41 #17), but for four things that the
  [guide](docs/src/guides/schema.md#what-an-expression-uses-of-its-schema) lists. Where the values of
  `prices` became strings, `jlens schema changes` told
  "no change" of `$sum(prices.*)`, which `jlens check` then warned about: the answer said nothing of the
  fields that `additionalProperties` and `patternProperties` describe, of the positions of a tuple nor of
  `minItems`. It says too, by `"required": false` beside `unknown`, that an object may have a field of
  which the schema says nothing else.
- Where a result has to be an `integer`, one that surely is passes (0.41 #17). `$count(items)`, `qty + 1`
  and `3` were warned about as never one (`W0212`), as was any number that is not a field declared
  so. One that may have a fraction, `price` or `qty / 2`, gets `W0213` now: it may be an integer.
- The fields of a transform are looked up in what it is applied to (0.41 #17). In
  `order ~> |items|{"total": price * qty}|`, `items` was looked up beside `order`, and warned about as one
  that the schema lacks (`W0201`), and a name written wrong in the update was not; in
  `$map(items, |$|{"total": price * qty}|)`, `price` and `qty` were warned about. Completion offers the
  fields there now, and hover tells of them.
- `*` gives what the arrays it finds hold, at every level (0.41 #17): over the rows of a matrix, `$sum(*)`
  was warned about as the sum of arrays (`W0205`), and is that of their numbers.
- A path through `%` gives the items of an array, one alone where there is one (0.41 #17): `order.%.tags`
  was typed as an array, so that `jlens check --result-type array` told nothing of it, and is `"x"` for one
  tag, and undefined for none.
- `$sift` may leave out any field (0.41 #17): `($sift(customer, $f) ?? customer).name` was typed as a string
  that is always there, where `customer` requires its `name`.
- Two warnings that `jlens check` did not give (0.41 #17). `W0205` for an argument of a function applied in
  part, as in `$round("a", ?)`, whose calls all fail. And `W0204` for a variable that nothing binds where
  it is read, but a tuple's step, or a callback that runs before, does elsewhere, as in
  `(items@$a[$b := 1]; $b)`.
- The hint of `W0215` names a function that takes the values (0.41 #17): for texts, `tags > "a"` was told to
  compare `$max(tags)`, which fails, and is told `$sort(tags)[-1]`.
- `%` in the first step of a path, over a document that is an array, is the whole of it for the typing too
  (0.41 #17), with `with_context_path` as well: `items.(price > %.id)`, which fails with two orders or
  more, gets `W0215`.
- Five more false warnings are gone (0.41 #17): about the callback of a function of the expression's that
  has the name of a built-in, such as `$map`; about what follows the filters or the group-by of a name
  written as a text, as in `'items'{'k': price}.k`; about an array that a position took, and `[]` keeps, in a
  path with `%`, `@` or `#`; about what follows `@$v` in a path in parentheses, over a document that is an
  array, as in `(price@$v[price > 1]).$`, which reads one item and not all; and, where a function takes
  arrays alone (`<(a):n>`), about those that a path builds, one for each item, before an order-by.
- Two results were typed as what they may not be (0.41 #17): a variable that the key of an order-by assigns,
  as always there after it, where one item is not compared and its key not evaluated
  (`items^($last := price).($last)`); and what `**` finds in an array whose items are not known, as only what
  is known beside it (`[["a"], sizes].**`, as numbers).
- `locals`, of what `reads` gives, had a name that an array constructor at the start of a path reads before
  it assigns it (0.41 #17): `[$last, $last := price].id` reads the application's `$last`, as the constructor
  is evaluated once.
- An audit takes no more memory than its limits say, whatever the input (0.41 #18). They bounded each value,
  and each of 10,000 nodes may capture several: 1,000 comparisons with an input of 290 KB took 1.06 GB and gave
  292 MB of JSON, and take 34 MB and give 8.6. The labels, the messages and the errors that each node copies count
  too. Past the new limit, each value keeps what begins in its first 256 bytes, and `truncated` is set.
- An audit kept as JSON, and the log of `--trace-log`, tell a value that was undefined from one that was `null`
  (0.41 #18). An operand of either is written `null`, and read back, both were undefined, so that the
  explanation of a stored decision told `undefined = null` of a field that was `null`. `undefinedOperands`, beside
  `operands`, says which were, and Java's `Comparison` has it as `leftUndefined()` and `rightUndefined()`. A
  result, an output or an input that was `null` is read back as `null`, where it was read as undefined. An
  audit that an earlier version wrote is read as it was.
- Explanations and audits show the expression as it is written (0.41 #18): `"a  b" = "a b"` was shown as
  `"a b" = "a b"`, and `x/* the total */in y` as `xin y`. Strings, quoted names and regular expressions keep
  their white space, a line break in a string written `\n`, and a comment leaves a space where the words
  around it would join.
- A filter of a field that is not there tells that it tested no item (0.41 #18), where an explanation said
  `0 of 1 items passed`.
- An audited evaluation with a large result no longer ends the WebAssembly module (0.41 #18): one of 128 MB
  of quotes and backslashes took the 4 GiB that a module can have, and takes 1.2. The parts of the answer are
  given one after the other, and an explanation shows the first 8 MiB of a result, which the audit's header has
  whole. An audit whose JSON is longer than V8's longest string, 512 MiB, throws `U1001`.
- A schema with thousands of values, branches or definitions takes time in proportion to them, where it took the
  square (0.41 #19): to load, to infer, and in the warnings, completion, hover, `uses`, `changes` and the list of
  fields. On an Apple M1, `jlens check` of ten comparisons with an `enum` of 20,000 values took 7.4 s, and takes 7 ms;
  two branches that list 16,000 values each took 1.9 s to load, and take 3 ms; and the warnings about calls of 16,000
  functions that the expression defines took 3.1 s, and take 46 ms.
- So does one whose definitions may each be any of the others, as a syntax tree's or FHIR's (0.41 #19): with 2,000
  definitions, a hover took 9.5 s on an Apple M1, the warnings about `x.next.kind` 3.3 and its `uses` 6.1, and each
  takes 2 to 3 ms.
- The type of an array of definitions, in completion, hover and the list of fields, is told in a thousand characters or
  so (0.41 #19), and what does not fit as `array` alone. Each level of arrays told all the definitions again: the list
  of the fields of four, arrays of one another in 747 bytes of schema, had 4.8 MB of types, and each more has several
  times as many.
- `uses` ends over a recursive schema whose values may be arrays of one another (0.41 #19): each name of the expression
  doubles the paths, and 16 names gave 327,678. Past tens of thousands of them, what is under a definition is listed
  once, at the path nearest to the input.
- Completion after `**` offers what some of the values have at any depth (0.41 #19), as it does after the path that names
  them: with a field that only an `if` with its `then` tells of, `order.**.` lacked those inside it.
- The language server goes on after a message that it cannot read (0.41 #19): it answers with an error, where it ended,
  and an editor that restarts it a few times gives up. Half of a surrogate pair, which is left of an emoji when an
  editor deletes the other half, is read as U+FFFD, as elsewhere.
- A `\r` alone ends a line for the language server, as its protocol says (0.41 #19). The positions after one were wrong,
  and an edit there left the server with a text that was not the editor's.
- Completion in a text, or a quoted name, that is not closed yet keeps what comes after it (0.41 #19). It took the
  quote that opens the next text for the one that closes this, on another line too: `"open"`, accepted in
  `status = "o and items[kind = "book"]`, left `status = "open"book"]`.
- A pattern of `jlens.json` with many `*` is tested in time in proportion to it (0.41 #19): each `*a` more took 3.5 times as
  long, 11.6 s for ten of them and one file, in `jlens check` and in the language server, which answered nothing meanwhile.
- `jlens check`, and `jlens_core::parse_recover` under it, take time in proportion to the errors, and to the
  warnings, that a file has (0.41 #19): 40,000 errors in 160 KB took 2.5 s on an Apple M1, and take 0.08. So do the
  diagnostics of the language server, and an edit at many places at once, as of 16,000 cursors: 1.9 s, and 0.06.
- In Python, an audit of an expression that is not ASCII takes as long as of one that is (0.41 #19): 8,000 conditions with
  one accented letter took 579 ms, and take 24.
- The commands of `jlens` and the language server read files that start with a byte order mark, and after that
  of UTF-16 read them as such, as Windows PowerShell writes them (0.41 #20). An expression read from one gave
  nothing, and passed `jlens check`, as the mark was part of its first name; of JSON, `jlens.json` too, all that
  was told was "expected value at line 1 column 1".
- A line that is not UTF-8 is an invalid line of `jlens eval --ndjson` (0.41 #20), told with its number, and those
  after it are evaluated: the run ended there. With `--json`, a document that is not UTF-8 has its `U2001`
  envelope, and any file that is not says at which line and column.
- The report of `jlens check` shows the part of a long line that is around each problem (0.41 #20). It wrote the
  line whole for each: 600 MB for 10,000 errors in a line of 40 KB, and 3.3 now. The marks under a problem are
  in their place after a tab, a wide character or an accent of its own, and what a terminal would obey is shown
  as a symbol: an escape sequence in a file coloured the report, or erased it.
- `jlens check`, `reads`, `test` and `schema infer` fail, with exit code 2, on a folder that a pattern leads to and
  that cannot be listed (0.41 #20): the files in it passed for files with no problem.
- The entries of `jlens.json` that name one schema share it, in `jlens check` and in the language server (0.41
  #20): each read it again and kept it, so that 1,000 rules with an entry each took 2.3 s and 1.7 GB for a
  schema of 107 KB on an Apple M1, and take 33 ms and 12 MB. So do the services made from one `Schema` in
  Java, each of which had a copy.
- `jlens.json` with an entry for each of many files is looked up in time in proportion to them (0.41 #20): 2,000
  files took 803 ms to check on an Apple M1, and take 42.
- The pre-commit hook installs with pre-commit 2.10 or later (0.41 #20). Before 4.6.1 it ended with an
  `AssertionError` that said nothing: those versions ask for a `package.json` in the repository, which has one
  for them now.
- `{:?}` in Rust shows a value that nests as its JSON: a syntax tree, a `Document`, an `Error`, `Bindings`, an
  audit and a `Shape`; and an `Expression` as its source (0.41 #21). Written field by field, a value of 1,000
  levels overflowed the stack of a thread of 128 KiB, and `{:#?}`, which passes each text through every level
  that holds it, took from 3 s to over 10. Now they take 0.1 s at most.
- An audit is written as JSON as fast on a thread of little stack as on any other (0.41 #21): on one of 128 KiB
  each node took a piece of stack of its own, 156 ms for 6,255 nodes, and all take one, 2.3 ms. What an
  expression reads (`Read`), 100 levels at most, is written and read back with 16 KiB of stack, where it
  took 96.
- `reads` tells of the fields that an expression with a function of its own reads, where a variable of the
  application's beside it had it tell of the whole input (0.41 #3), as the call might reach a host function by
  that variable: `($net := function($p) { $p * 2 }; $net(price) * $rate)` reads `price`. So do the rules with
  `> $limit` or `& $currency` there, and `($r2 := $round(?, 2); $r2(price))`. A `Document` cut by what many rules
  read no longer keeps everything for one of them, and a rule of this form over 1.4 MB of text, of which it reads 2
  fields of 40, takes 1.3 ms with its parse on an Apple M1, where it took 3.2.
- `evaluateJson` in WebAssembly and `evaluate_json` in Python keep of the text what the expression reads with the
  bindings that they are given (0.41 #3), as in Java: one that calls a host function, `$sum(items.price) * $tax(100)`,
  had them parse the text whole. So do `jlens eval`, and evaluations in Java with variables alone.
- An evaluation over Java maps takes less time where the expression calls a host function (0.41 #3), as the fields that
  it reads are written ahead for it too: with 1,000 maps of 40 fields, `$sum(items.(price * quantity)) * $rate(country)`
  took 57% more on an Apple M1 than without the call, and takes as long.
- `reads` left out what an expression reads through a variable of the tuples that leave a path in parentheses,
  where a predicate of that path assigns another variable (0.41 #3): of `root.((a@$x)[$exists(%[$y := 0])])#$z{'i': $x.id}`,
  it did not tell `root.a.id`, and `evaluateJson` gave a result without it.
- `locals`, of what `reads` gives, lacked two more names that the expression binds (0.41 #3): those of the tuples
  that leave a block which assigns a variable, as `$a` in `($b := 1; items@$a.price).{"k": $a, "p": %.price}`,
  and what a transform assigns in a group-by over tuples, in the frame that it has where there is none.
- `reads`, `sites_with` and the `rename` of the language service take time in proportion to the expression, where they
  took the square of it, or the memory (0.41 #3). On an Apple M1, `reads` took 0.67 s for 960 steps `[$, a]`, 6.7 KB, and
  0.60 for 480 variables that `$map` makes of one another, 28 KB, and takes 1.3 and 1.2 ms; `sites_with` over 4.3 KB took
  1.6 s and 1.2 GB, and takes 40 ms and 76 MB. The new limits are far from what people write: past 65,536 places of
  the input, a field not read yet reads its object whole, and past a million names in the paths of its sites,
  `rename` refuses.
- `W0204` warns of a variable that a block read as an array constructor does not bind for the path that it starts (0.41
  #3), as `$a` in `([1].[0]; items@$a.price).{"k": $a}`, in jsonata-js too.
- What `uses` and the list of fields give is in proportion to the schema or has a limit, and so are the time and the
  memory that they take (0.41 #29). A schema says once what every place that refers to a definition has, and an answer
  said it at each: 1,000 fields that refer to one list of 1,000 values, in a schema of 39 KB, had 11 MB of JSON, and
  have 3.9, and 8,000 fields of 8,000 values have 4.9. A million paths, those of 1,000 fields that each take the same
  1,000 patterns, took `uses` 2.9 s and 439 MB on an Apple M1: the half nearest to the input is listed, in 0.6 s. And a
  definition that stands for many others is read once for all the places that refer to it: the fields of 1,000
  definitions, each of which may lead to any of them, took 312 ms to list, and take 1.6.
- A completion says at most 1 MiB again of what the definitions of the fields say, and past it the beginning of each
  part (0.41 #29). The documentation of 1,000 fields that refer to one list of 1,000 values took 95 ms on an Apple M1,
  and 16 MB of JSON, at each key pressed, and takes 2.5 ms and 1.1 MB; 1,000 definitions that are each its own object
  or the next took 14 s, and take 0.2. A hover, over one field, still tells it all.
- An error of a function that `~>` applies is at that `~>` and names the function (0.41 #24): `5 ~> $uppercase`
  failed with "Argument 1 of function undefined does not match function signature", with neither a `position` nor a
  `token`, and now tells `"uppercase"` and where. What has no name, such as a transform, is named `~>`. For a
  composition, `$f := $trim ~> $abs`, the error of `$f("a")` was at an offset into the text that jlens builds it
  from, as in jsonata-js, and named `g`: it is at the `~>` of the composition, and names `abs`.
- An error in a function that `$eval` returned is at the call of that function (0.41 #24). Its position was an
  offset into the text given to `$eval`, which in the expression is another place.
- An error of `&` over a number that is not finite (`D3001`), or of `&` and `=` over a value nested too deeply
  (`U1001`), is at the operator and names it, as those of the other operators and as in jsonata-js (0.41 #24).
- In WebAssembly, `evaluateJson`, `Document.fromJson` and `new Document` called where little of the engine's stack
  is left fail with `D1011`, as the guide says (0.41 #24), and not with a `TypeError` that says of valid JSON that it is
  not valid. The `U1001` of an expression that the stack does not hold tells the stack, not the limit of 1,000 levels.
  And `evaluateJson` of a result of more than 512 MiB of JSON text fails with `U1001`: it was the engine's
  error, or a `RuntimeError` that ended the module. The default limits let one through where JSON escapes
  what it holds: 180 MB of `"\u0000"`, each counted as one byte and written as six.
- In Safari, on a Mac with an Apple processor, a text nested hundreds of levels deep compiles or fails with `U1001`
  wherever it is compiled (0.41 #30). In the module's first calls, called by JavaScript that had used half of a page's
  stack, it could end in the engine's `RangeError`, which leaves what the call used in the module's memory for good.
- `Document::from_serialize` takes the key of a map that an `Option` holds where `serde_json::to_value`
  does, as it promises (0.41 #31): `to_value` takes `Some("a")` as the key `a` since `serde_json`
  1.0.158, and an application that has it got an error from jlens alone. With an older one both refuse it.

### Changed

- The Java and Python packages and the `jlens` command use mimalloc 3.7.3 on every platform (0.41 #5),
  from the crates that mimalloc's author now publishes, where the packages had 2.3.2 and the command
  3.3.2. On an Apple M1 evaluations take 4 to 5% less time, in the mean of the benchmark's cases, and
  the smallest up to 17% less; those that read Java objects each time take the same. On a Ryzen they
  take from 6% less (JSON text in Java, under Windows) to 4% more (the same, under Linux), by where the
  linker put the same code, and not by what the allocator does. The command writes the whole of a text
  of 91 MB in 18% less time on Linux ([ADR 0021,
  amendment](docs/src/adr/0021-java-package.md#amendment-mimalloc-37-on-every-target-041-5)).
- `NativeMemory.read()` in Java and `jlens.native_memory()` in Python follow what the package holds by regions
  of 64 KiB, on every system, from 1 to 3 MB once it is loaded (0.41 #5). They went by steps of 64 MiB on
  Linux and macOS, where 200 threads that had each evaluated once read 6.5 GiB, and read 82 to 94 MiB now;
  and by 32 on Windows. What is freed leaves the count, and goes back to the system, four seconds later, as
  other evaluations and conversions run; it went back in under one. A reading takes 0.15 ms in Java
  and 0.06 in Python, where it took some 1 µs.
- On Linux the packages ask for no large pages (0.41 #5). Where the system gives them to those who ask
  (`madvise` in `/sys/kernel/mm/transparent_hugepage/enabled`, as Ubuntu and Fedora have it), 200 threads that
  each make documents of 20 KB of text hold 135 MB, where they held 170, and would hold 600 with them. The
  first conversion of a text of some MB, in memory new to the process, takes up to 49% more time.
  `MIMALLOC_ALLOW_THP=1` in the environment has the packages ask, for an application of large documents and
  few threads: it then takes up to 32% less.
- The first evaluation of a JVM takes less time (0.41 #14): 96 ms on an Apple M1, where it took 124,
  and on a Ryzen 147 ms under Windows and 187 under Linux, where it took 176 and 240. The first of
  all, which also writes the native library to the temporary directory, takes 222, 185 and 232 ms,
  where it took 251, 220 and 263.
- A Java `Document` of up to 64 KiB of text takes less time to make (0.41 #14): 0.40 µs with its
  closing for 20 bytes, on an Apple M1, where it took 0.54, and 12.5 when eight threads make some at
  once, where it took 21.1.
- The `U1004` of a map or a list that threw an exception (Java), or of a key whose `__eq__`, say,
  raised one (Python), has it as its cause, where its message alone told of it (0.41 #15).
- A call of a JavaScript host function takes less time (0.41 #15): 0.67 µs on an Apple M1 with a number
  as its argument, where it took 0.90, 2.5 with a small object, where it took 3.1, and a third of the
  time with a list of 3,737 texts. An evaluation against a `Document` whose result is a number, a
  short text, a boolean or `null` takes 0.1 µs less. A call of a host function written in Rust takes 5
  to 6% less time with a number or a short text.
- The error of the documents' memory limit, `U1001`, has the token `documents` in the Rust, Python
  and Java packages (0.41 #14), which tells it from the other limits'.
- Most calls of a function with a signature take less time, the built-in ones among them, as the
  arguments that go each to the parameter in its place are checked where they are, with no memory
  taken (0.41 #12). On an Apple M1, the benchmark's regular expression in a filter takes 29% less,
  its number formats 24%, its sort with a `$map` 13% and its texts 10%; 2,000 rules in turn, 14%.
- `jlens_core::signature::Param::takes_context` tells whether a context value can stand for a
  parameter, and `Repeat::min` and `Repeat::max` how many arguments one takes (0.41 #12).
- `$spread` takes 44% less memory: each object it makes has room for its one field, where it had
  room for four (0.41 #11).
- The WebAssembly module is optimized by binaryen 134, where 132 did it: 0.06% smaller, as
  fast, and V8's stack holds the same recursion or more (0.41 #1).
- The packages are larger. The WebAssembly module is 835 KiB gzipped, where it was 791, though it holds the regular
  expressions' matcher twice and no longer four times, which gives back 11 KiB (0.41 #13), and `jlens.global.js`
  1,170, where it was 1,129. The JAR is 16.4 MB, where it was 14.0, a wheel for an Apple M1 1.59, where it was
  1.49, and the archives of the `jlens` command are 11 to 14% larger.
- In WebAssembly, an evaluation that goes past some 300 levels of `maxDepth` takes 5 to 40% more time, to
  look at the engine's stack (0.41 #13). With `maxDepth` raised, V8's holds from 6% fewer levels of a
  recursion than with 0.40.0 to 5% more.
- For a WebAssembly module of one's own over `jlens-core` (0.41 #13): `memory::grow_ahead` grows its memory
  ahead of its allocator, and, on wasm32 alone, `functions::use_pow` gives `$power` the host's, and
  `stack::watch_engine` takes the size of the engine's stack too, and how many levels of a value fit in
  a part of it, to look at it the more often the smaller it is.
- `format_json` takes 12 to 24% less time for records on an Apple M1, a third of it for long texts, and 23 to 46%
  less when it indents them (0.41 #13). `clone_json` takes 7 to 36% less for records, and 16% more for a value
  nested 1,000 levels deep; `$string` takes 1 to 12% less for records, and a third of the time for long texts.
- Loading a JSON Schema takes 24 to 31% less time on an Apple M1 (0.41 #16, #28, #31): 2,000 definitions that lead
  back to one another 24.0 ms, where they took 32.1, and a schema in 100 documents 9.7 ms, where it took 13.7. One of
  300 branches, each with fields of its own, takes 24.0 ms, where it took 26.6. On a Ryzen the first two take 17 to
  31% less, and the last from 1% less to 4% more. In the WebAssembly package, where the part that reads schemas is
  now optimized for its size alone, so that the module grows less, a load takes from 5% less to 5% more, a diagnosis
  or a completion 19 to 23% more, 11 to 12 µs, and a hover 18% less.
- `jlens schema result`, `LanguageService::result_type` and a hover tell `integer` of a number that surely has
  no fraction, and `number` of one that may have (0.41 #17): `$count(items)` is an `integer`, and so is
  `qty * 2` where `qty` is.
- Answers of `uses` kept from an older version have to be made again before they are compared (0.41 #17), as
  they lack what this one tells: `changes` would find it added. In Rust, `Use` and `UseChanges` have a field
  more, `min_items`, which code that writes one whole has to give.
- Where the language service tells the same as in 0.40.0, a completion, a hover and the list of fields take the time
  they did, in the geometric mean over a small schema and eight real ones on an Apple M1 (0.41 #22). The warnings
  about a rule take 8% more, 3 µs for one of 1.4 KB, and a third less for one with a transform or with mistakes, and
  `uses` 0.2 to 1.6 µs more for a rule over the small schema. Where `uses` tells more it takes longer: 243 µs for the
  330 paths of a GitHub workflow, where it took 87 for 161.
- `*` and `**` over an object of many fields take time in proportion to them (0.41 #17), and so does the completion
  after them: with 1,600 fields the warnings about `x.*` took 1.45 ms, and take 0.23.
- `Shape` and `ListedField` have a field more in Rust, `some_values`, and Java's record `ListedField` a
  component more, `someValues`, after `typeSummary` (0.41 #28): code that writes a `ListedField` whole has to
  give it.
- A completion takes longer where a schema tells more than it did (0.41 #28): 13 µs on an Apple M1 for the 23 fields
  of a component of Zarf's schema, of which it offered none. The list of the fields of an object with thousands of
  them takes time in proportion to them: 48 ms for 20,000, where it took 443.
- `CaptureLimits` has a field more in Rust, `max_captured`, and Java's record a component more, `maxCaptured`,
  after `maxSource` (0.41 #18); its constructor of six stays. Read from JSON, a limit that is not there has its
  default. Java's record `AuditNode.Comparison` has two components more: a record pattern names four,
  `Comparison(var left, var right, var leftUndefined, var rightUndefined)`, and `new Comparison(left, right)`
  stays, a `null` in it standing for undefined.
- An audit takes 4 to 25% less time on an Apple M1 (0.41 #18): 28.1 µs at level `decisions` and 205 at `full` for
  the shipping rule, where it took 30.5 and 275, and in WebAssembly 141 and 911, where it took 181 and 1,254.
- What the branches of a schema say of one pattern, or of any other field, is joined as what they say of a field that they
  name (0.41 #19): `enum` has the values in the order of the branches. Numbers are told apart by their value wherever lists
  of values are joined, so that `1` and `1.0` are there once. In a type written in words, `null` comes last.
- A "did you mean" hint compares at most some two million names in one expression (0.41 #19): past them, a name that the
  schema lacks is warned about without one.
- No path that `uses` and `Schema::fields` list has more than a thousand steps under a value read whole, as no value nests
  more (0.41 #19).
- The functions of `jlens_core::stack` that tell how much stack is left are `#[must_use]` (0.41 #21): one whose
  answer is ignored guards nothing.
- `reads` given bindings, `sites_with`, `uses_of` and `rename` take the host functions that they are given, or that
  are declared, for all there are (0.41 #3): any other name is a value, wherever it goes, but where it is called. Give
  them all those that the evaluations have, or ask `reads` without bindings, which holds for any.
- The analysis under `reads` takes 22% less time on an Apple M1 over the official suite's expressions, and that under
  `rename` 30% (0.41 #3). Compiling in Java no longer runs it, which took as long as the compile itself: the first
  evaluation of a JSON text does.
- `cargo xtask stack-check` follows the calls that it did not see (0.41 #21): those written by the path of a trait,
  as operators or as conversions (`parse`, `into`, `collect`), those of `Deref`, of a trait's own methods and of
  every derived trait, and those through an alias or a generic type. A guard whose answer is ignored counts no
  more. Its head says what it still does not see.
- The Java and Python packages for x86-64 have their code laid out for the processor's cache of decoded instructions
  (0.41 #27): on a Ryzen, evaluations take 2% less time over a document, in the mean of the benchmark's cases, 1 to 2%
  less over Python's values and over JSON text in Java, and up to 7% less in one case. The library is 15% larger, and the
  wheel and the JAR's part for each such system 4 to 5% ([ADR 0021,
  amendment](docs/src/adr/0021-java-package.md#amendment-the-libraries-for-x86-64-laid-out-for-the-processor-041-27)).
  The packages for ARM64, the `jlens` command and the source distribution are built as they were.
- Compiling an expression that has no lambda takes 2 to 5% less time on an Apple M1, and 7% less for a chain of 500
  operators (0.41 #30). In WebAssembly it takes 2% less in Node.js and Chrome, and what it did in Safari; a text nested
  hundreds of levels deep takes 1 to 9% more in the first and 7 to 15% more in the second, to look at the engine's stack.
- `Use`, `ListedField` and `UseChanges` have a field more in Rust, `omitted`, and Java's records of those names a
  component more, the last (0.41 #29): code that writes one whole has to give it.
- The web editor example shows the inputs, the expression, its result and the explanation at once in a window of
  1280x720, where the result was below the fold. The input document, the bindings and the schema overrides are JSON
  editors in tabs, with colors, folding and the error underlined, and an error marks its tab; and a selector in the header
  chooses the light or the dark theme over the system's. It takes Chrome 123, Firefox 120 or Safari 17.5.

### Security

- The VS Code extension bundles `minimatch` 11.0.28 instead of 11.0.12, past
  [GHSA-p9q2-3w37-w9wr](https://github.com/advisories/GHSA-p9q2-3w37-w9wr), a pattern of a few KB that
  took seconds to compile. The extension itself compiles no pattern.

### Step counts

- A partial application counts a visit for each argument given and each left to supply (`?`), when
  it is made and each time it is called, past eight of them (0.41 #11):
  `$type($eval("(function($a){1})(" & $pad("", 4000, "?,") & "1)"))` takes 90 steps, 88 before.
- Looking a variable up counts a visit for each block and call that it passes, and for each of
  their parameters, when they are more than 64 (0.41 #11), in an evaluation that makes a function of
  more parameters than that, or whose functions, made by `$eval`, call `$eval` in turn:
  `($s := "(function($n){ $n = 0 ? 0 : $eval($s)($n - 1) })"; $eval($s)(200))` takes 2,796 steps,
  2,725 before.
- Compiling a regular expression with the flags `iv` counts half a step for each negated class
  inside another (0.41 #11): `$contains("a", /[[^a][^b][^c][^d]]/iv)` takes 7 steps, 6 before. A
  pattern that repeats `\P{L}` or the like in its classes hundreds of times takes a few less.
- A partial application of a built-in function that takes an array of one type counts a visit for
  each item, as a direct call does (0.41 #12): `$sum(?)([1..100000])` takes 396 steps, 299 before.

### Documentation

- [Compatibility](docs/src/language/compatibility.md) tells what jsonata-js 2.3.3 does, and CI runs
  examples of each row in both engines (0.41 #12). Two rows told of differences that are gone, ten
  were wrong or incomplete, and five differences had no row.
- The Java guide tells what an evaluation that waits on a virtual thread costs, which maps are read
  ahead, and that documents never closed can take the memory of the process with an almost empty heap
  (0.41 #14).
- The language reference was read against both engines, and what was false or left out has an example
  that runs in both (0.41 #21). `missing < 1` gives nothing, not `false`, and `missing != 1` is `false`;
  `0 / 0` gives `null`, not `D1001`; `in` finds no array and no object; strings sort by UTF-16 code
  unit, not by code point; a number in a predicate is a position, that of a field too; `$not` of
  nothing is nothing; `$formatBase` rounds; `$encodeUrl` escapes square brackets; `$toMillis` without a
  picture needs the seconds; and neither engine reads the type `u` of a signature. Two quirks that both
  have are told too: `$parseInteger` does not check the text against its picture, and `$type` of NaN is
  `"object"`.
- The READMEs of `jlens-wasm` and `jlens` (Python) name every option (0.41 #21). They left out `maxSteps`,
  the one limit that does not depend on the machine; `cargo xtask doc-check` compares the six pages that
  list the options with the code. `evaluateJson` is no longer said to be faster for large documents: in
  JavaScript, `JSON.parse` and `evaluate` seldom take longer.
- The guides were read against the code (0.41 #21). The `tracing` feature gives events, and no spans; an array
  with no true item, such as `[0]`, is false for `--filter`; an input nested more than 1,000 levels fails
  with `U1004` where `evaluate` reads it, not `U1001` as the Java guide's table had it; and `a % b` counts as a
  number for the type of a result, though it gives `null` where `b` is zero. The README of `jlens-cli` names
  every command, six more, and `cargo xtask doc-check` compares it with the code.
- Four of the counts of steps that 0.40.0 gives as those *before* were of commits between the
  versions, and are 0.39.0's now (0.41 #21).

### Migration from 0.40

| Where | 0.40 | 0.41 |
|---|---|---|
| A built-in function applied in part, or a host function with a signature, given an argument of another type, as in `$uppercase(?)(5)` | answered without that argument | `T0410` or `T0412`, as a direct call |
| An audit that captures more than 8 MiB in all | whole | cut, with `truncated` set; `max_captured` in Rust and Python, and `maxCaptured` in Java and WebAssembly, raise the limit |
| The bindings given to `reads` and `uses_of`, and the functions declared to `rename` | a variable not among them might be a host function | they are taken for all there are: give them every function that the evaluations have, or ask `reads` without bindings |
| Answers of `uses` kept, to be compared by `changes` or `jlens schema changes` | | make them again with 0.41: they lack `minItems` and the fields that a schema describes without naming them, which would be told as added |
| `jlens check` and the language service, a number that may have a fraction where the result has to be an integer | `W0212` | `W0213` |
| `jlens schema result`, `LanguageService::result_type` and a hover, a number that surely has no fraction, such as `$count(items)` | `number` | `integer` |
| `jlens check`, an expression that starts with a byte order mark | nothing was told | `W0104`, which fails with `--deny-warnings`; the commands that read a file take the mark out |
| `jlens check`, `reads`, `test` and `schema infer`, a folder that a pattern leads to and that cannot be listed | its files were left out without a word | exit code 2 |
| Rust, `jlens_schema::Use`, `UseChanges` and `ListedField` built by a struct literal | | `omitted` more, and `min_items` in the first two, `some_values` in the last |
| Rust, `jlens_core::audit::CaptureLimits` built by a struct literal | | `max_captured` more, which `..CaptureLimits::default()` gives |
| Rust, a call of `exhausted`, `floor`, `above` or `with_headroom` of `jlens_core::stack` whose answer is ignored | allowed | a warning of the compiler (`#[must_use]`) |
| Rust on wasm32, `jlens_core::stack::watch_engine` | `watch_engine(room)` | `watch_engine(room, stack, levels)` |
| Java, `new Use(...)`, `new UsesChanges.UseChanges(...)` and `new ListedField(...)`, and a record pattern on one | | `minItems` and `omitted` last in the first two; `someValues` after `typeSummary` and `omitted` last in the third |
| Java, a record pattern on `CaptureLimits` | six components | `maxCaptured` after them; the constructor of six stays |
| Java, a record pattern on `AuditNode.Comparison` | `Comparison(var left, var right)` | `Comparison(var left, var right, var leftUndefined, var rightUndefined)`; `new Comparison(left, right)` stays |
| Java, a runtime image made with `jlink` | | needs the module `jdk.management`, which the package's module requires |
| Java, the native library of another version in a shaded JAR | was loaded | an `UnsatisfiedLinkError` that names both versions |
| WebAssembly, a function or a symbol anywhere inside a schema, an override or the description of a variable | left out without a word below the first level | a `TypeError` that names its place |
| Java and Python on Linux, an application of large documents and few threads | large pages, where the system gives them to those who ask | `MIMALLOC_ALLOW_THP=1` in the environment has the package ask for them |

## [0.40.0]

What the first applications in Java asked for, and the fixes of three outside reviews, each
finding checked first and fixed with a test that failed before; of the third, which came when
this version was ready, 13 of its 77 findings, the gravest, and the others are for the next. An
application reads the native memory its documents hold and sets a limit on it, reads a document
without its `null` fields, learns which built-in functions an expression names and which names it
binds itself, and unites what several expressions read. Many expressions evaluated in turn take 38
to 46% less time on an Apple M1, a compiled one a third of the memory, and Java's threads no longer
wait for one another at a lock, but for inputs and results past 64 KiB. The reviews' fixes: `reads`
names what an evaluation reads wherever a step runs again or a path ends early; the limits count
work they missed, compiling a regular expression and parsing the text of `$eval` included, so some
expressions take more steps (*Step counts*, below); a JSON Schema loads within a budget of memory
and time, however its references lead to one another; recursions without the stack's guard are
found by a check in CI; an evaluation too deep for the JavaScript engine's stack fails with
`D1011`; and the language service types more, with fewer false warnings. Overrides are written in
JSON Schema's vocabulary, a breaking change (*Migration from 0.39*, below). jlens follows
jsonata-js 2.3.3 and three fixes of its main branch after it, whose suite it passes but for six
documented differences. `jlens-regress` 0.35.5.

### Added

- The memory a document holds, and what jlens holds in all, for an application that sizes a
  budget of its own (0.40 #1). `Document::memory_size` in Rust, `memory_size()` in Python,
  `memorySize()` in Java and WebAssembly, and `jlens_document_memory` in the C API give the
  bytes a document holds: in Rust and WebAssembly its values, and in the C API, Java and
  Python its text (or the JSON a Python value became) and its conversion on each thread that
  keeps one, counted as the conversion was made (0.40 #2); in Rust and WebAssembly the call
  walks the document. `NativeMemory.read()` in Java, `jlens.native_memory()` in Python and
  `jlens_native_memory` and `jlens_native_memory_peak` in the C API give the memory the
  library's allocator, mimalloc, has committed, now and at its peak, from counters it keeps
  when it asks the operating system for memory, the library's alone on every system (on
  Windows read by `mi_stats_get`, 0.40 #23); `nativeMemory()` in WebAssembly gives the size
  of the module's memory. The Java guide's *What a document costs* shows how to size a budget
  with them.
- A limit on the native memory the documents hold together, in the C API, Java and Python
  (0.40 #2): `Document.setMemoryLimit(bytes)` in Java, `jlens.set_documents_memory_limit` in
  Python and `jlens_documents_limit` in the C API. Each document's text, and each thread's
  conversion of it, are counted against it before they allocate, and a document or a
  conversion that would pass it fails with `U1001` on the thread that asked, holding nothing,
  where the process would have ended; the other documents and evaluations go on. Asking what a
  document holds on a thread that has not converted it converts it, and fails the same way:
  `memorySize()` in Java throws `U1001`, and `jlens_document_memory` replies with the error, or
  with the bytes as a JSON number (0.40 #31). In Python, a thread drops its conversions of the
  documents gone before a new document is counted, so that they do not refuse it.
  `Document.memoryHeld()`, `jlens.documents_memory_held()` and `jlens_documents_held` give what
  the documents hold against it. No limit until one is set. In Rust, `MemoryBudget`, shared by
  threads, `Document::parse_within` and `Document::new_within`, which count a conversion against
  it, `Document::charged`, and `ParseError`. The Java guide's *A limit on the documents* tells
  how to size it.
- A document read without the fields whose value is `null`, for an application whose
  documents write `null` for "no value", which JSONata tells from a field that is not there
  (`null > 1` fails with `T2010`) (0.40 #42). `DocumentOptions::drop_null_fields` with
  `Document::parse_with` in Rust, which reads JSON text whole or cut, counted against a budget
  or not; `DocumentOptions` and `Document.fromJson(text, read, options)` in Java; a `flags`
  argument of `jlens_document_new` and `jlens_document_take` in the C API. An object's member
  whose value is `null` is not kept, at any depth, as if the text did not write it, and holds
  no memory: `$exists` of it is `false`, `$keys` does not list it, and of a key the text
  repeats the last value that is not `null` is kept; a `null` item of an array, a document that
  is `null` and an object left empty stay. Off by default, and chosen when the document is
  made; a Java document keeps its text as given, which counts in `memorySize()` and against
  the documents' limit. Not in Python or WebAssembly yet.
- An override takes an application's own keywords, whose names begin with `x-` but not with
  `x-jlens-` (`x-acme-id`): each replaces the keyword of the same name at its path, kept in
  `Shape::extensions` as a loaded schema keeps it, so the schema written carries it
  (`Override::extensions` in Rust; 0.40 #16).
- The language service types a call to a declared host function from its signature's result
  (0.40 #19): with `$valid` declared `<jj:b>`, `$not($valid(code, ['1']))` is always a
  boolean, where it was unknown, so a `resultType` of `boolean` is met. `n`, `s`, `b`, `l`
  and a choice of them are known, as declared and never undefined: the signature is the
  application's promise, which the evaluation does not check. A function that may give
  nothing is declared without a result type, and its calls stay unknown.
- The built-in functions an expression names, for an application that allows only some
  (0.40 #20): `Expression::builtins` in Rust, `builtins()` in Python, Java and WebAssembly, and
  `jlens_builtins` in the C API give their names, without the `$`, sorted. A name counts
  wherever it is a variable, called or not, through an alias too (`($f := $millis; $f())`
  names `millis`), and where a variable or a binding of its name takes the built-in's place.
  An expression that names `eval` may call any built-in, which only a host function of its
  name refuses at evaluation; the guides show both checks, *The functions an expression names*.
- The names an expression binds itself, for an application that refuses one for the variables it
  does not have (0.40 #76): `Reads::locals` in Rust, `Reads.locals()` in Java, and `locals` in the
  `reads()` of Python and WebAssembly, the replies of the C API and the output of `jlens reads`. It
  lists the names of `bindings` that the expression binds wherever it reads them, though maybe not
  every time: `o` in `orders.items@$o{$o.id: $sum($o.price)}`, whose path may end before it binds
  `$o`, or `x` in `(vip ? $x := 1; $x)`. The other names are of the application alone. The check of
  the guides, *The functions an expression names*, uses it. In Rust, `Sites::locals` too.
- The union of `Read`s, which Rust had (`Read::union`), in every package (0.40 #22):
  `Read.union` in Java, `union_read` in Python, `unionRead` in WebAssembly and
  `jlens_union_read` in the C API unite what several expressions read of one value, such as a
  document that is the input of some and a variable of others. The union of none is `{}`.
- The Java, Python and WebAssembly guides say that a host function's arguments are converted at
  each call, a list bound to a variable as well, and show a large constant list tested in
  JSONata instead (`$substring(code, 0, 8) in $prefixes`), which took 10.3 ms where the host
  function took 223 ms (0.40 #22).
- A filter's statistics in an audit carry its predicate's `@id` beside its `label` (0.40 #24):
  `checkId` in the JSON of audits, `FilterAudit::check_id` in Rust and
  `AuditNode.Filter.checkId()` in Java, so the default level, which summarizes a filter's
  predicate with its statistics, answers an audit by id, where it took `full`. The
  documentation says what a node's and a filter's `source` hold: the text at the span without
  comments, its white space collapsed, shortened to `maxSource` characters.
- `W0216` for a filter, an index or a group-by after a call that `~>` applies, which is never
  evaluated, in jsonata-js too (0.40 #60): `items ~> $sort()[0]` gives every item, and the hint
  writes `(items ~> $sort())[0]`.
- `LanguageService::check_context_path` in Rust tells a context path that is not written as one,
  such as `items..price` (0.40 #60).

### Fixed

- Recursions without the stack's guard, found by a new check in CI, `cargo xtask stack-check`,
  which reads the workspace's Rust for cycles of calls that no function guards (0.40 #7):
  `jlens test` comparing an expected value nested as deep as a test file writes it, `jlens eval
  --filter` reading a deep result, the Python package listing the names an expression reads,
  and a Python host function's exception whose attributes raise again; and the walks of a
  syntax tree (`Node::walk`), as deep as the parser's 1,000 levels, on a small thread's stack.
  Each now grows the stack where it would have overflowed it.
- Recursions the compiler writes, found by the same check, which now reads the drops and the
  derived impls of the types that hold themselves (0.40 #9): on a thread of 128 KiB, an
  expression nested as deep as the parser allows (1,000 levels) overflowed the stack when it
  was compiled or dropped (from 500 levels), when its syntax tree was cloned (from 100) or
  serialized (`Expression.ast()` in WebAssembly), and so did comparing or serializing a schema
  whose shapes nest 1,000 deep, which overrides can make, and cloning the tree of an audit
  250 levels deep. Each now grows the stack at every level, as the walks over values do.
- A declared name loses one `$` at most, as the bindings' names do (0.40 #10): the C API's
  and WebAssembly's language services, `jlens.json`'s variables and functions, and
  `register_function` in Python and `registerFunction` in WebAssembly took off every leading
  `$` (and `jlens functions` of the name it looks up), so `$$x`, the variable `$x` that an
  expression writes `$$x`, was declared as `x`, and replaced it; Java's `LanguageService` took
  off one, then the C API another.
- In Java, concurrent evaluations with options not seen before could let go of more of the
  native objects kept for options than were past the 64 kept, which were then made again
  (0.40 #10).
- In Java, writing a value nested deep looked for a cycle through every level around each one,
  `O(depth²)`: a list 300,000 levels deep with a cycle at its bottom took seconds before
  `IllegalArgumentException` (0.40 #10). Past 32 levels a set of the open maps and lists finds
  it in constant time per level.
- Hover gives a field the types the typing gives it (0.40 #17): of every shape that lists it
  and of those open to it, where it took the first shape that listed it, so a field that the
  diagnostics read as anything, of one branch of an `anyOf` beside an object open to other
  fields, hovered as that branch's type.
- A `$ref` that leads nowhere, written back by `Schema::to_json_schema` as its text, could lead
  somewhere in the document written, whose places are not the read one's: `#/properties/p/items`
  beside a `p` that is a `$ref` read as `p`'s items once `p`'s target was copied in its place
  (0.40 #17). Such a text is written under `$defs` now, where nothing is; any other keeps its
  text.
- A path whose step of no known type, an unbound variable or one declared without a shape,
  is followed by a step that does not read it, as the root `$$` does (`$v.$$`), was typed as
  never undefined, though the variable may give nothing and the steps after it are then not
  evaluated (0.40 #18). The result type now says it may be undefined there, which gives
  `W0214` under a declared result type; a path whose result is itself of no known type
  (`$v.x`) gives no warning, as before.
- `evaluateWithAudit` in Java names in its Javadoc the `JlensException` with `U1001` it throws
  for an input nested more than 1,000 levels deep, refused before the evaluation (0.40 #10).
- `reads` left out fields and bindings the evaluation reads where it does not run in the order
  of the source, so that `jlens eval`, `Document::parse_cut` and `evaluate_document` with the
  bindings cut gave a wrong result with no error (0.40 #25): an assignment in a step, a
  predicate, `^()` or a group (`[1, 2].[$x.c, $count($x := $$.a)]`), which the next item reads;
  a group's keys, all evaluated before its values; a partial application's arguments, evaluated
  before its function; and `@` or `#` on a step that gives tuples to a `%` after it
  (`(a.b)@$v.c.%`), which binds no variable.
- `reads` left out more of them around a path that binds `@`, `#` or `%` (0.40 #51), with the
  same wrong results: what a step before the first that binds one assigns, which the expression
  sees after the path (`($x := a; items.[$x := $$.b].$#$i; $x.c)`); the outer `$i`, or the
  binding, after an array constructor that starts the path, whose `#$i` or `@$i` binds nothing
  (`[1, 2]#$i.[$i.c]`); and what the path's items carry when a function gives them, or `~>`
  takes them, before any path does (`(items.a)[%.p = 1] ~> $string`), which now reads
  everything.
- `reads` left out what a path reads and assigns outside it when it ends before the step that
  binds `@$i`, `#$i` or the parent of a `%` (0.40 #74), with the same wrong results. Its group, and
  the filters and the group of a block around it, then run once, for no item, where `$i` is the
  variable around the path or the binding: with no orders, `orders.items@$i{"k": $i.name}` gave
  `{}` for a binding `i` with a name. `reads` may so list the name of a label as a binding, one of
  its `locals` (*Migration from 0.39*, below). It left out the initial value of `$reduce` too, when
  the function does not use what it accumulates, though it decides whether the function is called
  for the first item.
- `uses` lists a variable that the expression binds itself wherever it reads it, and
  `LanguageService::rename` counts one, only if the service declares a variable of that name (0.40
  #76). For `(a ? $x := b : $x := c; $x.name)`, `uses` listed `x`, `unknown`, and `rename` left
  `name` as it was, unsure of it.
- `reads` read the whole input, and every variable named, where an expression reads a variable of
  the application's and also binds its name (0.40 #78): `$x := $x + 1`, or a function's parameter
  named as a variable read outside it (`($f := function($rate) { $rate * 2 }; $f(price) *
  $rate.eu)`). No result was wrong, but `evaluateJson` parsed the whole text, a document cut by
  what several rules read kept everything, and `LanguageService::rename` said that it had lost
  track of the expression. They now read their fields alone.
- `reads`, which compiling runs in the C API and in Java, took time that grew with the square of
  how deep functions nest (0.40 #74): 20,000 reads of a variable under 240 functions, 100 KB of
  text, took 1.4 seconds on an Apple M1, and take 19 ms.
- Work the limits did not count (0.40 #29). Comparing, ordering, hashing and writing long
  strings counted no step: `s1 = s2`, `s1 < s2`, `in`, `^()` and `$string` over strings of
  megabytes, `$replace` over 200 MB and a regular expression called with an offset passed under
  50 to 2,000 steps. The bytes are now counted where those paths meet, a visit for each 16
  ([ADR 0018](docs/src/adr/0018-step-limit.md)): comparing and ordering strings, hashing them and
  the keys of objects, writing JSON, the strings a built-in takes for its parameters typed `s`
  and the text a regular expression is called on. A transform counts its matches before it
  indexes them (200,000 under 10 steps), a group-by checks `max_array_length` as it fills each
  group (5,000 items copied into 200 groups under a limit of 10), `$toMillis` with a picture
  counts its matcher's moves, and a string literal of 1,024 bytes or more counts its comparison
  at each use (1,000 uses of one of 10 MB in `$eval`'s text compared 10 GB). The aggregates' fast paths (`$sum(items.p)`) count the steps the general path and
  an audit count, two to eight short past 1,021 values. The size of a built-in's result is
  checked only when the call made it: `$lookup($, 'items')` and `$eval('items')` gave `U1001`
  for an array of the input past `max_array_length`, which `items` gives, and read a lazy array
  whole to count it.
- Regular expressions on a small stack (0.40 #26 and #70): `jlens-regress` recurses as deep as a
  pattern nests, past the 128 KiB of stack the evaluator keeps, so that matching 255 nested
  lookaheads overflowed a thread of 192 to 384 KiB in a release build, and compiling 254 nested
  groups of 1,024 alternatives one of 256 or 512 KiB, ending the process. jlens now compiles and
  matches a pattern with the stack it needs, counted from how deep its groups, classes and
  lookarounds nest (none more to match one without lookarounds), growing the stack where less is
  left. On WebAssembly, whose stacks cannot grow, it fails with `D1011` when the module's or the
  JavaScript engine's has less left, where the engine's overflowed inside the module: V8's
  default stack takes 250 nested groups. The same guard covers the patterns of a schema's
  `patternProperties` in `jlens-schema`, and Rust callers have it as `stack::with_headroom`,
  `stack::regex_compile_headroom` and `stack::regex_match_headroom`.
- A regular expression's failure counts a step for each entry it takes off the backtrack stack
  that no loop's iteration counted (`jlens-regress` 0.35.5, 0.40 #26): `^a*` followed by 65,000
  empty groups and `x`, over 1,024 `a`, ran 0.7 s under `max_steps` 100 and gave `false`, as a
  failure popped 130,000 entries for one step; it fails with `U1006` in 2 ms now.
- Audits (0.40 #30). A predicate of one field (`items[/** @label "on" @id "x" */ active]`)
  gave its filter's statistics neither `label` nor `checkId`, which `(active)` gave: a bare
  name's annotation is on its step. A filter over a tuple stream (`items#$i[…]`,
  `items@$o[…]`) sampled in `rejected` the tuple that carries its variables
  (`{"@": …, "i": 0}`) where the item belongs. The call on the right of `~>`
  (`x ~> /** @label … */ $f()`) was neither entered nor left, so its annotation was lost. At
  level `full`, a filter nested in another's predicate recorded no statistics. An audited tail
  recursion kept a frame for each call: 2,000,000 calls took 834 MiB and 3.4 s, 25 MiB and
  1.0 s now; the nodes evaluated at once are bounded at `max_nodes` or 10,000, whichever is
  more, past which a node is not recorded and `truncated` is set. A comparison the audit does
  not record, as inside a predicate at level `decisions`, no longer captures its operands.
- The Java package on Windows, at a new thread's first use of jlens (0.40 #39). mimalloc
  3.3.2, the allocator the Java and Python packages built on Windows, now and then ended the
  process with an access violation at a new thread's first allocation: among 300 short-lived
  threads that each called a host function, the JVM ended in two runs of two. The Python
  package built the same allocator, though the fault never showed in it. Both now build
  mimalloc 2 on Windows, as on every other system since 0.24.1 and 0.25
  ([ADR 0021, amendment](docs/src/adr/0021-java-package.md#amendment-mimalloc-2-on-windows-too-040-39)).
- Java on a stack the JVM does not know of (0.40 #38). Where less than 256 KiB of the thread's
  stack was left, on a small thread or in an evaluation deep enough to move onto a stack segment
  of its own, the C API ran a host function, or the reader of a Java input, on such a segment.
  Where the JVM calls into Java itself, as to link a host function's first call or to load a
  class, it threw `StackOverflowError` there, which ended the JVM with exit code 1 (Linux,
  glibc and musl); on Windows, a Java recursion there, or a host function called 600 levels
  deep on a thread of 1 MiB, was a fatal error. Java now runs only on the thread's own stack:
  where less than 256 KiB of it is left, a host function fails with `U1001` and a read of a Java
  input with `U1004`, and the Java guide's *Threads* says how much stack a thread needs. On
  Windows, a call back from a thread that had not been as deep before ended the JVM with an
  access violation about once in a few hundred threads, as the JVM wrote 32 KiB below the part of
  the stack committed: the C API commits it first.
- Python's input read one level at a time (0.40 #31): past 1,000 levels, a field looked up in a
  `dict` that lacks it was undefined, and a `list`'s length was told, where reading the level
  whole fails with `U1004`; both fail now. In Java, an evaluation keeps the documents it binds
  to variables reachable until it returns, not only their map; and the reader of a Java input
  catches every error, finding its reader included, and after failing to make a buffer for a
  level, asks for the size its failure needs, not again for the one that failed.
- Values as deep as a result (1,000 levels) on the ways out of an error, on a small thread's
  stack (0.40 #32). An error whose `value` nests 990 levels overflowed a thread of 128 KiB
  when serialized (`serde_json::to_string(&err)`); and the JSON a host function's context, or
  the result of a function it calls back, had converted before a level of the input failed to
  read or the conversion passed `max_result_size` was dropped by recursion, as were the deep
  values Python's `union_reads`, `union_read` and `Document.from_json` refused, which crashed
  Python on a thread of 256 KiB under Linux. Each now serializes or drops without recursion.
  In Rust, `jlens_core::deserialize_json` deserializes a type from a `serde_json::Value` and
  drops the value so, which every binding now uses in place of `serde_json::from_value`, and
  `cargo xtask stack-check` rejects `serde_json::from_value` in the bindings. A `RawValue`
  given to `Document::from_serialize` counts its levels from where it is, so that a document
  never nests past 1,000 levels.
- A host function that asks for its context, or calls a function back, with little of its
  stack left (0.40 #41). The conversions of deep values look at the stack every 16 levels,
  counting on the room the evaluator keeps, which a host function's own stack need not have:
  with 48 KiB left, a context or a result 990 levels deep overflowed the stack in a debug
  build under Linux, and with 24 KiB an argument passed to the function called back.
  `HostCall::input` and `Callable::call` now grow the stack first, as the evaluator does.
- A function called back by a host function recurses as deep as any other, whatever stack the
  host function calls it on (0.40 #52). The evaluator kept the limit of the stack it had called
  the host function on: when that function had moved to a stack segment of its own, as one in
  Rust can with `stacker`, a call back that recursed 12,000 levels ran past the segment's end and
  ended the process. A panic in a call back that the host function catches also gives back the
  depth it had reached, which made the calls after it fail with a false `D1011`.
- WebAssembly where the JavaScript engine's stack runs out (0.40 #53). Rules that evaluated one
  another through host functions without end, or an evaluation with a raised `maxDepth`, overflowed
  it inside the module: a `RangeError` that left the expression in use (`free()` failed), a
  function passed to a host function callable over freed memory, and at times the whole module
  unusable. An evaluation that goes deep now asks the engine whether there is room and fails with
  `D1011`, and the functions passed to a host function end however its call does. One case is
  left, an evaluation started from deep in JavaScript's own recursion, which the guide's
  *Limits and memory* describes. Passing a function to a host function takes 3.7 µs on Apple M1,
  where it took 24, and calling it back 5.0 µs, where it took 25.
- WebAssembly: an argument that is not a string where a text is expected throws a `TypeError`
  (0.40 #53). `new Expression(123)`, and the same in `evaluateJson`, `Document.fromJson`,
  `parseRecover`, `registerFunction` and the language service, ended in a `RuntimeError`, and an
  object with a `length` kept as many bytes of the module's memory for good. A `new String("a")`,
  which was read as its text, is refused too.
- WebAssembly: `timeout` stops the reading of a long array of the input (0.40 #53). A sparse array
  of five million items took 294 MB and 300 ms under a timeout of 10 ms; an array of more than
  16,384 items is now read in parts under a timeout, looking at the clock between them, and one of
  more than 67,108,864 items fails with `U1004`. In Rust, `Sink::check_limits` lets a `Source` do
  the same.
- Pictures within `max_string_length` and the timeout (0.40 #54). `$formatNumber`,
  `$formatInteger` and `$fromMillis` counted a picture's separators only once written, and kept
  a list of its characters, separators and markers: under a limit of 10 bytes, a picture of
  10 MB took up to 1.5 GB before it failed, and up to a second whatever the timeout. It now
  takes little besides its text, in these functions, `$parseInteger` and `$toMillis`. The
  strings of `$formatNumber`'s options are counted, and an evaluation no longer keeps long ones
  with its pictures (eight results of a few digits held 348 MB). A marker whose text is short
  no longer fails for its digits (`[Z0000:00t]` is "Z" under a limit of 1), and an invalid
  marker fails with its own code whatever the limit.
- Work the step limit did not count, and counts that differed from an audit's (0.40 #55).
  Without an audit, `=` with a string literal, `$count(items[code = "…"])`, a group's literal
  key and a predicate that gives the same array for each item (`items[$positions]`, when it
  holds more than numbers) counted fewer steps than the same evaluation audited, so that an
  expression with texts of kilobytes passed under a limit its audit failed at. Counted nowhere:
  the keys of a group-by, an object constructor, `$merge`, `$sift` and a transform (2 GB read
  within 10,000 steps), the text each `next()` of a match searches (4.6 s within 20,000), and
  the text `$replace` and `$split` read for the offsets a function gives. An offset inside a
  surrogate pair no longer copies the whole text (1,000 matches: 890 → 4 ms), and a predicate's
  positions are checked against `max_array_length` before they are collected and sorted. The
  text read after the last step counts when an evaluation ends in an error too, as when it gives
  a result: an audit of an expression that fails right after it reads a literal of kilobytes
  counted some steps fewer, and could give the error where the evaluation gave `U1006`
  (0.40 #14). A transform that stores a long list of the input in a match
  (`$ ~> |order|{"lines": $lines}|`) takes the same steps audited: the audit counted a step
  more for each 1,024 items, for each match, where it had read the list to record it. No value
  of the input is walked now, but for those of a `Document`.
- Loading a schema whose branches list many fields takes memory and time in proportion to its size
  (0.40 #72). Each branch of an `anyOf` or a `oneOf` gave a shape of its own to every field that
  another lists, even where it says nothing of it, past the load's budget: 400 open objects of ten
  fields each, 128 KB of schema, held 1.1 GB and loaded in 1.6 s, in the language server under
  `--untrusted` too. A field keeps one alternative of which nothing is known, so that schema holds
  15 MB, loads in 24 ms and is read whole. The budget counts as well the time of testing the names
  of fields against the patterns of `patternProperties`, each of which is compiled once, and a load
  stops copying where its budget ends: 800 required fields over 800 patterns, in 29 KB, take 52 ms
  where they took 1.9 s.
- What the `$ref`s of a JSON Schema may have a load read again has an end, and all of it counts
  (0.40 #75). The load's budget was 16 times the schema, whatever its size: one of 1.4 MB made to
  spend it took 2.5 GB in `jlens check`, in the language server under `--untrusted` too. It is now at
  most half a million values over the schema's own, and that schema takes 0.8 GB, in a third of the
  time. And what no schema stands for weighed nothing in it: a field that is required and not listed,
  or whose schema is `true`, a pattern whose schema is `true`, the name of an application's keyword, a
  name required twice. A thousand `$ref`s to an object that requires a thousand fields, in 34 KB, took
  2.2 GB and 4.2 s, and take 19 MB and 30 ms. The names a schema requires are no longer looked for one
  by one in a list: two branches that require the same 40,000, in 681 KB, load in 22 ms, not 10 s.
- The texts that a schema writes once and its load needs in many places take memory in proportion
  to the schema (0.40 #77): a long `$id`, the name of a field or that of a definition. Each `$ref`
  under the `$id`, each place the report names and each place that refers to the definition had a
  copy of its own, which the load's budget did not count: 4,000 `$ref`s under an `$id` of 200 KB,
  307 KB of schema, took 1.8 GB in `jlens check`, in the language server under `--untrusted` too, and
  take 31 MB. A URI is kept once, and a place's text is made for what the report names alone. What
  is still made for each place counts in a budget of its own, 25 MB at least and more for a large
  schema, which no real schema comes near; *Changed*, below, says what is past it.
  `LoadReport::documents`, Java's `missingDocuments()` and the CLI's warnings no longer compare each
  document missing with every other.
- All that the load of a JSON Schema reads again counts in its budget (0.40 #79). Two readings did
  not: that of a definition past the budget, by a `$ref` with a keyword beside it (`required`), and
  that of a part that `$ref`s lead to inside another that they lead to, read again with each. 2 KB
  of definitions that each refer twice to the next took 2.8 GB and 4.8 s in `jlens check`, in the
  language server under `--untrusted` too, and 806 KB of objects one inside another 2.2 GB and 2.2 s;
  they take 12 MB and 20 ms, and 81 MB and 70 ms. And a place with a keyword beside its `$ref` no
  longer follows a chain of `$ref`s to its end: 20,000 such places with a chain of as many, 1.6 MB,
  load in 0.2 s, not 17.
- `$eval` parses its text within the evaluation's limits (0.40 #71). The timeout, the cancellation
  token and the step limit were asked before the parse and after it, and the tree of a text takes
  up to 240 times its bytes: 20 MB stopped 3.4 s into a timeout of one second, or into 25,000
  steps, holding 4.6 GB. They stop at 1.1 s with 1.5 GB, and at 0.3 s with 0.4. In WebAssembly
  such a text ended the module. Where the calls around `$eval` leave too little of the stack to
  parse its text, which only WebAssembly meets, the error is the evaluation's, `D1011`, and not
  `D3120`.
- An error of `$eval` quotes at most 64 KiB of the message of its text's error, or
  `max_result_size` when that is less (0.40 #71). Each call of `$eval` around another quoted the
  message of the one within whole, its quotes escaped once more, so that it doubled with every
  level, past every limit. A longer message is cut and ends with `…`; a `D3121` whose message does
  not fit passes through the calls around it instead, so that the error tells what the innermost
  text met.
- Two parts of compiling an expression, and of parsing the text of `$eval`, took time quadratic in
  its size (0.40 #71): the variables that the body of a lambda reads, each compared with every
  parameter (40,000 of both: 4.8 s, 0.03 now), and the `-` of one parameter of a signature.
- The groups of a match count within the limits (0.40 #70). A list of more groups than
  `max_array_length` fails with `U1001`: `$match("a", /()()()()()()a/)` gave its six under a limit
  of 5. And each group, and each 16 bytes of its text, counts as a visit: 1,000 matches of 65,500
  groups held 2.6 GB within 5,000 steps, and 250 groups one within another over a text of 2 MB
  held 515 MB under 10,000 steps. Copying them looks at the clock, so a timeout stops it too. A loop
  counts the groups it clears before each iteration, one step of the backtracker for each 16.
  `$contains`, `$split`, and `$replace` with a text, which make no list of a match's groups, take a
  pattern of any number of them.
- Compiling a regular expression takes memory in proportion to its pattern (`jlens-regress`
  0.35.5, 0.40 #56 and #70). `\p{C}` written 50,000 times, in 250 KB, held 653 MB in a class with
  the `u` flag and 398 MB outside one, and 65,000 named groups below 254 others 268 MB: they hold
  less than 1 MB, 7 and 15 now. A pattern whose different classes hold more than 8,388,608
  ranges (64 MiB), which took 480 MB for a pattern of 300 KB, fails with `S0302`, and one past
  65,535 groups at the first one more. Loops of a fixed count one within another
  (`(?:(?:(?:.........){5}){5}){5}`), written over 655 KB, held 2,152 MB and compiled for 3.5 s:
  39 MB and 0.14 s now, as a pattern unrolls to 65,536 nodes more at most, past which its loops run
  as loops. Classes that match everything (`[\p{C}\P{C}]`), over 1 MB, held 998 MB, 14 now, and
  65,535 groups within 253 loops 409 MB, 16 now.
- Compiling a regular expression stops within the evaluation's limits (`jlens-regress` 0.35.5,
  0.40 #64). A literal compiles when an evaluation first meets it, and nothing asked the timeout,
  the cancellation token or the step limit until it was done: under a timeout of 50 ms, a pattern
  of 244 KB (`\p{C}` 50,000 times, flags `iu`) stopped at 9.3 s, and one of 11,000 different
  classes at 2.4 s. Both stop at 52 ms now, and patterns of 1 MB at 61 to 102; the next evaluation
  compiles the pattern again. Compiling is faster too: a class or a property is closed over case
  once for each pattern that repeats it (the first pattern: 6.5 s → 0.2 s), a property with `iu`
  or `iv` takes a fifth of the time (`/\p{L}+/iu`: 164 → 30 µs), and nested groups are no longer
  walked once for each group around them (250 groups around 1 MB: 984 → 81 ms). Other
  short patterns take 2 to 13% more (14 to 400 ns, once for each expression), but for those with
  classes under `i`, which take 30 to 43% less. A pattern of a schema's `patternProperties` that
  takes more than some 50 ms to compile is taken to match any name, as one that takes too long to
  match is.
- Without the flag `u` or `v`, `i` no longer relates two characters outside the Basic
  Multilingual Plane, as in jsonata-js, whose patterns match UTF-16 code units (`jlens-regress`
  0.35.5, a port of regress's `97a01f6`, 0.40 #65): `$contains("𐐨", /𐐀/i)` gave `true`, for the
  small and the capital letter of a script such as Deseret, Osage or Adlam. `/𐐀/iu` relates them.
- In a debug build, compiling a regular expression of hundreds of nested groups, each the last of
  thousands of alternatives, ended the process on a small thread: `regex_compile_headroom` gives
  what it takes (0.40 #64). A release build had room for it.
- `max_backtrack_stack` counts the same with and without a timeout, a step limit or an audit
  (0.40 #56): with one, a loop over one character, such as `/a*/`, held an entry more for each
  65,536 characters, and did not look at the limit. It holds one, as without them.
- The feature `prohibit-unsafe` of `jlens-regress` turns `index-positions` on, without which it
  still ran `unsafe` code (0.40 #56). jlens asked for both.
- `$clone(?)` of a text, which reads it as JSON as in jsonata-js, stays within the limits and the
  steps (0.40 #54): a million items passed `max_array_length` 10, held in 176 MB. A text nested
  from 128 to 1,000 levels, which failed with `D3141`, is read.
- Values nested up to 1,000 levels deep on a small stack, where the process ended (0.40 #57).
  On a thread of 128 or 256 KiB: the log of `JsonlTracer`, the message of an error that writes
  such a value (`-$x` of an array, `D1002`), a detail of an error replaced, a variable given
  twice, a deep value cut to the fields read, an audit cloned, and one dropped before it ended.
  In the C API, options, declarations, sources and messages of a host function refused with a
  deep value in them, and the replies about a schema; in WebAssembly, `LanguageService`,
  `schemaReport`, `usesChanges` and `valueLiteral` given one. `cargo xtask stack-check` reports
  these forms, and CI runs the tests on macOS too.
- The explanation of an annotated operand of `and` or `or` that is no boolean, such as `null`,
  `""` or an empty array (0.40 #58): `/** @label "Customer" @message "Required" */ (customer) and
  …` was shown with `•` and without its message; it takes the `✘` or the `✔` of the result it
  decided, and its message when it failed. A bare field (`/** … */ customer and …`) took two
  lines, the second with the label, and takes one. What gave an operand in parentheses its value
  is marked with it (`(/** … */ customer) and …`).
- The text of an audit's nodes (`source`) keeps a `/*` in a string, a quoted name, a template
  or a regular expression: `type = "image/*" and size > 1` was shown as `type = "image`, as if a
  comment started there. It is made once for the evaluation: a text of 1 MB under 240
  parentheses took 320 ms to audit at the level `full`, and takes 10 (0.40 #58).
- In Java, `evaluateWithAudit` reports the error where it was raised when a host function
  catches it, evaluates another expression whose host function throws the same exception, and
  throws it again: it reported the call of the first host function, with the exception as the
  cause (0.40 #58). `evaluate` threw the right exception.
- The type of a result where the language service said more than the evaluation gives, or less
  (0.40 #59). `items[]` may be an empty array, so `($a := items[]; $sum($a.price))` may be
  undefined; so may `[a, b].c`, which is `[]` without `a` and `b`, and `$max` of it is undefined
  then. `$max`, `$min` and `$average` of an array known to have items (`$max([1, id])`) no longer get `W0214`. An
  array that a constructor builds inside a path is one item of the result
  (`(rows.[a, b])[0]` is an array), as is an array among those a filter kept; `[]` after a sort
  gives an array; an array of arrays has the type `array`, where it was unknown; `*` over an
  array of arrays, `$distinct` of a value that `[]` keeps an array, and a value that may be a
  regular expression are typed as they evaluate. The callbacks of `$map`, `$filter`, `$sort` and
  the like are given the items of an array of arrays as arrays, not their items:
  `$map(rows, function($r){ $r = [1] })` got a false `W0215`.
- The language service checks the names in a filter or a group-by after a call that `~>` applies,
  `items ~> $sort()[bogus]` (0.40 #59). Neither is ever evaluated, in jsonata-js too, which the
  book now says: `([3, 1, 2] ~> $sort())[0]` filters the result.
- The language service knows a name where its scope reaches, and there alone (0.40 #60). A name
  bound anywhere in an expression counted as bound everywhere, so `(($sum := 1); $sum('bad', 2, 3))`
  and `(($tmp := 1); $tmp)` got no warning, and a call of a built-in was not checked where a
  function had a parameter of its name. A function still knows itself and what its blocks assign
  after it, and completion offers those names inside it. A name that may have been assigned
  again when it is read (in a branch, or before a function's body runs) has no type, where it had
  that of the first assignment.
- `[]`, a range (`[1..5]`), the position that `#$i` binds and the second parameter of a callback
  have types (0.40 #60): `[] + 1`, `$uppercase([1..5])` and `items#$i[$i = 'a']` are warned about.
- The values of a group-by are typed against one item of the group or an array of them, as they
  are evaluated (0.40 #60): `items{'k': price = [2, 3]}` got a false `W0215`, and
  `items{type: price * 2}`, which fails for a group of two items, now gets it. The warning tells
  the group as the cause and writes the operation for each item, `$.(price * 2)`.
- The context path of a language service reads the items of an array one level down, as a step
  does, so the context of `matrix[]` is a row (0.40 #60). One that is not written as a path was
  taken for the document's root without a word: it is now a problem of `jlens.json`, refused by
  `--context-path`, by Java (`U2005`) and by WebAssembly (a `TypeError`), and an unknown context in
  Rust.
- `jlens schema result` accepts under `--context-path` the `%` that `jlens check` accepts
  (0.40 #60).
- `jlens schema changes`, and `Uses::changes` in every package, compare the numbers of an `enum`
  by value: `1` and `1.0`, or `-0.0` and `0.0`, are no change (0.40 #60).
- The rows that a sort gives stay whole for what reads them, as those of a filter do:
  `(rows^($[0]))[0]` was typed as the items of a row; and a filter whose test is an array of
  numbers takes positions, which may take one value twice (`name[[0, 0]]`) (0.40 #60).
- A schema in several documents is read once (0.40 #61). `SchemaLoader::load_asking`, which the
  CLI and the language server load every schema with, read the schema again, and every document
  found so far, after each answer: 21 s and 620 MiB for a schema of 2.3 MB beside a chain of 120
  documents, now 0.3 s and 190 MiB. It asks for the same documents, though those that one answer
  leads to may come in another order, and no longer for one that only a keyword the load does
  not read leads to (`additionalItems` without a tuple).
- A chain of definitions or documents loads whatever its length (0.40 #61). Each `$ref` counted
  as a level of the 64 a schema may nest, so 33 definitions, one in a field of the other, failed
  as nested too deep. The levels are now those of the fields and items of one document or
  definition, and a copy that would pass them is a reference to the definition. A schema read
  close to that limit is also written back as one that loads, which it was not where a shape
  is a definition's or its own (`anyOf`).
- WebAssembly reads a boxed primitive as `JSON.stringify` does (0.40 #62). `new Number(42)` made in
  another realm (a frame, `node:vm`) read as `{}`, and an object that only inherits from
  `Number.prototype`, or a `Proxy` of a `Number`, threw in a small object and not in a large one.
  A value of `JSON.rawJSON` is read as the text it holds. Plain objects take the same time.
- The schema inferred from samples always loads (0.40 #62): it describes 64 levels of fields and
  items, those a schema is read down to, and leaves what is deeper unknown. From a sample nested
  65 levels or more, `jlens schema infer` and WebAssembly's `inferSchema` wrote a schema that every
  load refused as nested too deep. `inferSchema` takes samples of 1,000 levels, as `evaluate` takes
  its input; it refused the last one.
- In WebAssembly, a function or a symbol given where data is taken (the `overrides` of `inferSchema`,
  the options of `LanguageService`, the `level` and `limits` of an audit, a `Read`, the names to
  rename) throws a `TypeError` that names it, where it was as if not given (0.40 #62). `null`
  overrides are as `undefined` in `missingOverridePaths` too, which threw, and `types.d.ts` says
  where `null` is taken: the options, each evaluation option, and a function's signature.
- A declared function needs a name, and a declaration, a `Reads`, a `jlens.json` and a file of
  `jlens test` cases are objects (0.40 #62). An array was taken for an object's fields in their
  order, in every package, and WebAssembly's `functions: [{}]` declared a function `$`.
- The web editor example goes on past a document or a binding it cannot infer a schema from, and
  shows the error (0.40 #62). It stopped at a document nested 65 levels or more, and waited for
  ever for the result of one too deep for its worker's stack.
- Python names a type without running the code of its metaclass (0.40 #63). The published wheel
  for Python with the GIL read `__name__` through it and lost what it raised, `KeyboardInterrupt`
  included: a value with no JSON form was an `Object of type ?`, an audit gave a host function's
  exception the code `Exception`, and one raised by the `__eq__` of a key of the input ended in a
  `PanicException`. What the text of that exception raises, when it is not an `Exception`, is
  raised in its place, as it is for a host function's; it was lost.
- In Python, no code runs of an exception that is not an `Exception` (0.40 #63). It still has the
  `position` and `token` of the call of the host function that raised it, now set without its
  `__getattr__`, its `__setattr__` or a property; what its class gives of the two stays.
- A lone surrogate in the text of a Python exception is one U+FFFD in an audit, where it was
  three, and one in its `code` no longer loses the code (0.40 #63).
- In Python, `timeout` and `now` take an `int` by its value: the `__float__` of a subclass was
  called, and its exception lost. One too large for a `float` raises a `ValueError`, where it
  raised a `TypeError`, and an option past 64 bits is no longer told as negative (0.40 #63).
- In Java, two names of `Bindings` that differ in a lone surrogate, which are one name in an
  expression, are one in the builder too, and the last one bound is kept, as in Python and
  WebAssembly: the host function won over a variable bound after it (0.40 #63).
- The language service keeps the last of two variables declared with one name (`x` and `$x` in a
  `jlens.json`), as it does of two functions, and an evaluation of two bindings: the first one's
  schema was used (0.40 #63).
- In Java, a buffer near 2 GiB grows as far as an array can (0.40 #63). Its new length was
  computed in an `int`, which passed 2 GiB as a negative number: variables that take more failed
  with an `ArrayIndexOutOfBoundsException`, now an `OutOfMemoryError` that tells the length, and a
  map or a list of the input whose values do, and that is read whole, fails with a `U1004` that
  says so.
- The C API takes the options and the host functions of `jlens_bindings_new` from objects alone,
  not from arrays of their members in order, and tells an unknown handle before anything wrong
  with what the others hold in `jlens_bindings_new`, `jlens_schema_new` and
  `jlens_uses_changes` too, as every other export does (0.40 #63).
- In a workspace that is not trusted (`jlens lsp --untrusted`), nothing outside the folder is
  looked at through a link (0.40 #61). A link was followed before it was refused, so a
  repository could have the server ask a network share about a file; and a `$ref` through a link
  out of the folder dropped the whole schema when its file was there, and only its place when it
  was not. The place alone is now unknown in both cases, and a `jlens.json` or a `schema` behind
  such a link is refused in both.
- `$toMillis` reads a day of the year followed by a time (0.40 #67):
  `$toMillis('2024-060T12:34:56', '[Y0001]-[d001]T[H01]:[m01]:[s01]')` is 1709210096000, where it
  failed with `D3136` as if a part were missing, jsonata-js 2.3.3's answer, which its pull request
  #904 fixed after the release. Minutes with no hours still fail.

### Changed

- The path of an override takes at most 64 steps, where it took 1,000: past 64, the schema written
  was one that no load took (0.40 #62).
- A large JSON Schema with many branches loads in a fraction of the time (0.40 #72): on an Apple M1,
  `jlens check` takes 302 ms with that of Azure Pipelines, from 1,343, 142 with that of AWS
  CloudFormation, from 485, 280 with that of AWS SAM, from 1,129, and 277 with that of Renovate,
  from 421; with others, from 27% less to 3% more. A schema of hundreds of branches with patterns of
  their own, which took half a second or more to read whole, may be listed under `simplified`
  instead, and an object whose patterns are past the budget may have any field, of which nothing is
  known.
- A JSON Schema takes less memory once it is loaded (0.40 #75): a shape holds the room its fields
  take, where it kept up to three times as much. On an Apple M1, that of FHIR takes 11.7 MB, from
  14.5, that of SARIF 9.0, from 12.2, and that of Renovate, whose copies are fewer too, 134, from
  264. A large schema whose `$ref`s read again half a million values or more keeps more of what they
  lead to as definitions, whose fields completion may list in another order.
- A text longer than 256 bytes that the load of a JSON Schema makes may keep its first and last 100
  alone, with `…` between them (0.40 #77): the name of a definition, always, and a text of the load's
  report past the budget for them, 25 MB at least. Definitions that would have the same name are told
  apart by a number, `x'2` and `x'3` after `x'`, not by one more `'` each.
- A `$ref` whose base a load does not know, one under `examples` that another `$ref` leads to, leaves
  its place unknown, as every `$ref` that is not followed does (0.40 #77): a shape beside it in an
  `allOf` warned of the fields it does not list itself. In Rust, such a place refers to the name
  `#/…`, and so does that of a `$ref` whose URI the budget above has no room for.
- Past the load's budget, the place where a JSON Schema writes a part that its `$ref`s lead to may
  refer to the definition that the part becomes, as they do, where it was read whole again (0.40
  #79). In Rust, its shape then has that name among its `references`, and the shape of the documents
  may refer to the definition `#`. None of 28 real schemas is read otherwise.
- In Rust, `jlens_core::FromObject<T>` reads a `T` from an object alone, where a derived
  `Deserialize` also takes an array of the fields in their order (0.40 #62).
- A schema refuses a value it keeps (one of `enum` or `examples`, `const`, or a keyword of the
  application's own) that is nested more than 64 levels deep, the levels a schema itself may
  have (0.40 #57), as do an override and a `Uses` read from JSON. Such a value was copied by
  recursion each time the schema was cloned, compared or written, which ended the process on a
  small stack. The message names the keyword.
- A limit of an audit that is not a number is refused in the C API with the limit's name, and an
  array or an object that `jlens_schema::value_literal` writes has its numbers as JavaScript
  writes them (`1`, not `1.0`) (0.40 #57).
- In Rust, `jlens_core::clone_json` clones a `serde_json::Value` of any depth on a small stack,
  as `drop_json` drops one, and `AuditCollector` implements `Drop` (0.40 #57).
- Formatting and reading dates with a picture is faster, as the picture is read without copies
  (0.40 #54): on a Ryzen, `$fromMillis` takes half the time (8.3 → 3.7 µs with the default
  picture) and `$toMillis` with a picture 19% less.
- A search for a regular expression that begins with an assertion or with something optional
  looks for the bytes a match may start with, where it tried every position (`jlens-regress`
  0.35.5, a port of four of regress's commits, 0.40 #65). Over 15 KB of a log on an M1,
  `/\bstatus\b/` takes 5.8 µs where it took 102, `/^2026/m` 5.0 where it took 73,
  `/(?:^|\s)id=/` 36 where it took 202 and `/-?\d+/` 117 where it took 220;
  `/\b(?:fox|dog|cat)s?\b/` over 12 KB of prose takes 31 where it took 146. Other patterns take
  the time they took. Compiling nested groups of thousands of alternatives takes 60% of the
  stack it took.
- An index that is a variable or an expression (`items[$i]`) picks its item 5 to 9% faster on an
  M1, with no list made for one position (0.40 #55).
- Compiling an expression takes 2 to 15% less time on an M1, and the texts of `$eval` 6 to 12%
  (0.40 #71): the parser's nodes are smaller, and the position of each node is found with no table
  of the text's bytes when it is ASCII. A long string takes 39% less, and a long comment 76%.
- `$base64decode` ignores a character outside Latin-1 as it ignores any other that is not a
  Base64 digit, as jsonata-js does on Node 22.24.0, 24.24.0 and 26, whose `Buffer` changed:
  `$base64decode("QUĴJD")` is `"ABC"`. It read the low byte of each UTF-16 code unit, as Node
  did before, so `Ĵ` (U+0134) counted as the digit `4`. `$base64encode` is unchanged.
- An override is a fragment of JSON Schema, with the keywords of the schema it writes, so that
  an override and the schema written from it say the same (0.40 #16): a display name is
  `title`, where it was `label`, and `hidden` and `domain` are `x-jlens-hidden` and
  `x-jlens-domain`; `description`, `type`, `enum`, `format` and `examples` keep their names.
  The old names are removed with no alias, before the first adoption writes its overrides; an
  override with one fails with a message that names the new keyword, and so does any other
  `x-jlens-` keyword, such as a misspelt `x-jlens-hiden` or the marks inference writes
  (`x-jlens-presence`). The schema written is unchanged. In Rust, `Override::label` is
  `Override::title`. See the migration notes below.

- In Rust, `jlens_core::ast::Node` implements `Drop`, so that a syntax tree drops without
  overflowing a small stack (0.40 #9): a field can no longer be moved out of a node; take it
  with `std::mem::take` or `std::mem::replace` (`NodeKind::Placeholder` for its kind). Its JSON
  form is unchanged.

- Each evaluation runs about 50 fewer instructions on its way in and out (0.40 #13): about 5%
  of `customer.name` against a `Document` under Windows, where 0.38 and 0.39 had made that
  fixed part of an evaluation larger. A field read from a source (Python values, JavaScript
  and Java objects) runs about 50 fewer: a key is searched for U+FFFD only when it is not ASCII.
  WebAssembly's `evaluate` is back to 0.38's speed. Python's `evaluate` with Python values
  checks for a fatal exception only when the evaluation failed, bound a host function or met
  one in a read: about 12 ns less a call on Apple M1.

- Compiling a long expression takes time in proportion to its length (0.40 #40). Under
  Windows, a path of 800 steps compiled and evaluated in 2.2 ms, now 0.45 ms: a path is
  processed in a loop, and each step is checked once, where every step was checked again at
  each `.`. A sum of 800 terms compiled in 1.4 ms, now 0.5 ms: each level of nesting takes
  between a fifth and a half of the stack it took (a sum about 1 KiB), so on a thread of 1 MiB,
  as Windows' main thread is, such a sum no longer compiles on a new stack segment, whose pages
  each compile touched anew. The syntax tree is unchanged.

- A compiled expression keeps a third of the memory it kept, and compiles faster (0.40 #44). A
  node of its syntax tree takes 104 bytes, where it took 288, 192 of them for the attributes
  that most nodes leave empty: a node now holds them apart, and only when it has any; a path
  keeps room for its steps and no more. A rule of 229 bytes of text and 51 nodes keeps 6.0 KB,
  where it kept 17.7 KB, and compiling takes 15 to 22% less time on Apple M1 (the shipping rule
  18.4 µs, from 21.6). An application that evaluates thousands of expressions in turn gains,
  as each one's tree has left the processor's caches when its turn comes: on Apple M1, each of
  2,000 such rules, evaluated against a `Document`, takes 1.87 µs in turn, where it took 3.10
  (1.78 µs in a row, before and after), and 1.78 µs through the Java package, where it took
  3.19; each of 16,000, whose trees are larger than the cache, 2.52 µs, where it took 3.37. In
  Rust, a node's attributes are read with `Node::attrs()`, a method where `attrs` was a field,
  and `NodeKind::Variable` has a second field, which the evaluator reads: see the migration
  notes below. The tree's JSON is unchanged.

- Java: threads that evaluate thousands of expressions in turn no longer meet at a lock
  (0.40 #45). Each thread of the native library remembered the last 8 expressions, bindings and
  options it had found, so a thread that went through more expressions than that looked each
  one up again in the table all threads share, under its lock, and wrote the expression's
  shared count. A thread now remembers every one it has used, about 70 bytes for each in each
  thread, and holds none (0.40 #73): closing one frees its memory at once, whichever threads
  used it, where the last 8 that a thread had used stayed until its next call into jlens, for
  good in a thread that had nothing more to do. On Apple M1, 2,000 rules evaluated in turn
  against a `Document` by 8 threads make 2.45 million evaluations a second, where they made
  1.81 (+35%), and 11% more by 4 threads; one thread, and threads that evaluate one expression
  many times in a row, do as before.
- Java: a host function's call takes no lock that the threads share, and costs a third less
  (0.40 #47). The arguments of a call and its result crossed in two buffers of the native
  library, made and freed at each call through the table every thread shares: its lock was
  taken seven times a call, so threads that called host functions waited there for one
  another, and with more threads than processors a thread that lost its processor while it
  held the lock kept the others asleep. They now cross in memory of the call's own thread. On
  Apple M1, 49 rules whose filter calls a host function for each item of a list, evaluated by
  the tasks of a pool of 8 threads, each task against a document of its own: the 49 against a
  list of one item take 0.15 ms at the median, where they took 1.61, and a round of 140
  documents 52 ms, where it took 549 (306 on one thread); on 40 threads the 95th percentile
  is 0.45 ms, where it was 16.1. Under Linux on four processors, with 20 threads, the 95th
  percentile is 0.42 ms, where it was 6.5, and a round takes 30% less. On one thread a call
  costs about 0.60 µs, where it cost 0.91 (0.69 and 0.99 under Linux on x86-64). The Java API
  is unchanged. In the C API, the call back that runs the host functions takes its call's
  area (an address, its length and the length of the arguments there) and returns the length
  of its reply, `jlens_call` takes the length of the arguments in that area, and `jlens_area`
  is new.
- Java: an evaluation against JSON text or Java objects takes no lock that the threads share
  (0.40 #48). `evaluateJson`, `evaluateFromJson` and `evaluate(Object)` each made a buffer of
  the native library for their input and freed it, through the table every thread shares: its
  lock was taken four times an evaluation of JSON text and six of Java objects, so threads
  that evaluated small inputs waited there for one another, as host functions' calls did. The
  input now crosses in the buffer the package keeps for the evaluating thread, which already
  held the reply. On Apple M1, 49 rules evaluated against the Java objects of one item by the
  tasks of a pool of 8 threads take 0.13 ms at the median, where they took 0.52, and against
  its JSON text 0.11 ms, where they took 0.17; on 40 threads the 95th percentile is 0.42 and
  0.35 ms, where it was 12.2 and 10.6. On one thread
  both take 6 to 7% less, and so they do under Linux on four processors with 20 threads (4 to
  7%), where the threads did not wait at that lock. The buffers kept grow to the inputs written in them, up to 64 KiB
  each: 4 MiB at most, where they were 256 KiB; a longer input has memory of its own, as
  before. Evaluations against a `Document` took no lock already. The Java API is unchanged.
  In the C API, `jlens_evaluate` takes the length of its text, which may be in the scratch
  buffer, as the levels of the host's values may.
- Java: a result longer than 4 KiB takes no lock that the threads share either (0.40 #49). A
  reply that did not fit the buffer the package keeps for the evaluating thread came in a
  buffer of its own, made and freed through the table every thread shares, four locks an
  evaluation; the buffer grew only to the inputs written in it, so an evaluation against a
  `Document`, which writes none, took them for each such result. The buffer now grows to the
  replies too, up to 64 KiB. On Apple M1, 49 rules that each give a text of 5 KiB, evaluated
  against a `Document` by the tasks of a pool of 8 threads, take 0.15 ms at the median, where
  they took 0.40, and on 40 threads the 95th percentile is 0.42 ms, where it was 12.8; on one
  thread they take what they took. Under Linux on four processors with 20 threads, where the
  threads did not wait at that lock, they take 3 to 4% less. A result past 64 KiB has memory
  of its own, as before. The Java API and the C API are unchanged.
- Java: threads that meet on one of the package's buffers take no lock that the threads
  share (0.40 #50). The package keeps the buffers of its evaluations in 64 slots, by the
  thread's number, and a slot kept one: two threads of a slot that evaluated at once each made
  a buffer that the other's release freed, through the table every thread shares, and a
  result past 4 KiB took more locks still. A pool's threads numbered in a row have a slot
  each, up to 64 of them; threads made at different moments meet as chance has it, each of 8
  that evaluate at once 10 times in 100, each of 64, 63 times. A slot now keeps up to four
  buffers, as many as its threads that evaluated at once. On Apple M1, four threads on one
  slot that each get results of 5 KiB take 1.1 times what they take on slots of their own,
  where they took 1.8 times, and eight 1.5 times, where they took 4.2; with a short result,
  eight take 1.2 times, where they took 1.7. An evaluation inside a host function, which made
  a buffer and freed one at each outer evaluation, takes no lock either. The buffers kept are
  16 MiB at the very most, where they were 4 MiB at most; a pool whose threads have a slot
  each keeps what it kept. The Java API and the C API are unchanged.

- On Linux and macOS, the native memory the Java and Python packages count grows in steps of
  64 MiB, where it read 1 GiB from the first allocation on and moved in steps of 1 GiB
  (0.40 #21): their allocator, mimalloc, which commits a region (an arena) whole there, is built
  with arenas of 64 MiB, not its own 1 GiB. The transparent huge pages a whole arena gets are
  kept, and the time with them. `MIMALLOC_ARENA_RESERVE` in the environment still sets the
  size; the Java guide's *Measuring it* tells how the count grows.
- On Windows the Java and Python packages build mimalloc 2, not mimalloc 3 (0.40 #39, under
  *Fixed*). Measured there against mimalloc 3: evaluations against a `Document`, and with Java
  objects or Python values in, take the same time within 5%; with JSON text in, Java's take up
  to 5% longer on large documents and 5 to 14% on eight of the benchmark's cases; 2,000 rules
  evaluated by 8 and 16 threads make 7 to 10% more evaluations a second. `NativeMemory` and
  `jlens.native_memory()` read 32 MiB there once the library is loaded and grow 32 MiB at a
  time, and may read below what the process still holds after threads end or documents close:
  the Java guide's *Measuring it* says how to read them.
- The test suite comes from jsonata-js's main branch at `6c3971e` (0.40 #67), with the two cases of
  its pull request #904 (*Fixed*): jlens passes 2,024 of its 2,030 cases.
- `rustix` 1.1.7, which only the musl builds use, fixes three advisories of low severity
  (GHSA-f5c4-f93f-qm56, GHSA-86qc-xh4f-cmm7 and GHSA-2q8x-hw2c-gjj5), none in a function that
  jlens calls (0.40 #15).

### Step counts

- A regular expression's failure counts a step of the backtracker for each entry it takes off
  its backtrack stack that no loop's iteration counted (0.40 #26):
  `$contains("aaaaaaaaaaaaaaaaaa!", /^(a+)+$/)` takes 2,180 steps, 1,604 before.
- The bytes of strings compared, ordered, hashed or written, and those a built-in's string
  parameters take, count a visit for each 16 (0.40 #29), so an expression that reads strings
  of 16 KiB or more in all takes more steps: `$contains($pad("", 10000, "c"), /cb{1000000}/)`
  takes 29 steps, 28 before. One that reads only short strings takes the steps it took. The
  aggregates `$sum`, `$max`, `$min` and `$average` of a field take the steps an audit counts:
  one more than before from 1,022 values, and about two more for each 1,024 after (`$sum(items.p)`
  over 2,048 items takes 2,056 steps, 2,052 before); `$count(items[c = 'x'])` one more for each
  1,024 items that pass.
- The options of `$formatNumber` count a visit each, and its `minus-sign`, `infinity` and `NaN`
  one for each 16 bytes; a text given to `$clone(?)` one for each 16 bytes and one for each item
  and field it holds (0.40 #54). Only thousands of such calls, or long texts, take more steps.
- Each search of a regular expression counts a visit for each 16 bytes it goes over, and each key
  looked up in a group-by, an object constructor, `$merge`, `$sift` or a transform one for each
  8 (0.40 #55): `$contains($pad("", 100000, "c"), /d/)` takes 27 steps, 15 before, and
  `$keys([1..2000]{"a-group-key": 1})` 2,015, 2,013 before. Without an audit, the paths above
  take the steps an audit counts, which did not change.
- The parse of `$eval`'s text counts 16 visits for each node it makes, twice, as the parser and
  then the processor make it, and one for each time a later pass looks at a node, with one for
  each byte, as before (0.40 #71): a step for each 25 to 30 nodes, each of which takes one of
  its own when it is evaluated. `$count($eval($string([1..10000])))` takes 10,422 steps, 10,087
  before, and `$count([1..1000].$eval("$ * 2 + 1"))` 8,183, 8,017 before.
- A match counts a visit for each of its groups and for each 16 bytes of their texts, and a loop a
  step of the backtracker for each 16 groups it clears (0.40 #70), so that only thousands of matches
  with groups, long groups, or hundreds of groups take more steps:
  `$count($match($pad("", 20000, "ab"), /(a)(b)/))` takes 10,032 steps, 10,012 before, and
  `$contains($pad("", 100000, "c"), /(c*)/)` 130, 112 before.
- A search that finds where a match may start without trying each position, as above, takes only
  the visits of the text it goes over (0.40 #65):
  `$contains($pad("", 1000000, "c "), /\bstatus\b/)` takes 192 steps, 1,046 before.
- Compiling a regular expression literal counts a step for each 1,024 characters read, nodes
  visited and ranges merged, the first time each evaluation meets the literal, whether it
  compiles it or an earlier one did (0.40 #64). Short patterns take the steps they took, but for
  a property with a flag that folds case: `$contains("é", /^\p{L}$/iu)` takes 7 steps, 5 before.

### Migration from 0.39

| Where | 0.39 | 0.40 |
|---|---|---|
| An override (`jlens schema infer --overrides`, WebAssembly's `inferSchema` and `missingOverridePaths`, Rust's `Schema::apply_overrides`) | `"label"`, `"hidden"`, `"domain"` | `"title"`, `"x-jlens-hidden"`, `"x-jlens-domain"` |
| Rust, `jlens_schema::Override` | the field `label` | `title` (`hidden` and `domain` keep their names) |
| WebAssembly, `SchemaOverride` | `label`, `hidden`, `domain` | `title`, `"x-jlens-hidden"`, `"x-jlens-domain"` |
| Rust, a field moved out of a `jlens_core::ast::Node` (`let kind = node.kind`) | allowed | taken: `std::mem::replace(&mut node.kind, NodeKind::Placeholder)` |
| Rust, the attributes of a `jlens_core::ast::Node` | the field `node.attrs` (`node.attrs.stages`) | the method `node.attrs()` (`node.attrs().stages`) |
| Rust, a pattern on `jlens_core::ast::NodeKind::Variable` | `NodeKind::Variable { name }` | `NodeKind::Variable { name, .. }` |
| Rust, `jlens_core::audit::FilterAudit` built by a struct literal | `label`, then `tested` | `check_id` between them |
| Rust, `jlens_core::Ast` and `jlens_core::audit::EvalInfo` built by a struct literal | allowed | not outside the crate: each has a private field, where the comments of the source are |
| A context path that is not written as a path (`contextPath`, `--context-path`), such as `items..price` | read as the document's root | refused: a problem of `jlens.json`, exit code 2, a `TypeError` in WebAssembly, `U2005` in Java |
| An override whose path has more than 64 steps | taken up to 1,000, for a schema no load took | refused, as a malformed path is |
| WebAssembly, a function or a symbol in place of overrides, of an option of `LanguageService` or of an audit's `level` or `limits`, or inside one | as if not given | a `TypeError` |
| A declared function, a `Reads`, a `jlens.json` or a file of `jlens test` cases written as an array of its fields | taken | refused |
| Java, `new AuditNode.Filter(...)` | `(node, source, label, tested, passed, rejected)` | `(node, source, label, checkId, tested, passed, rejected)` |
| Java, a record pattern on `Reads` | `Reads(var input, var bindings, var everyBinding)` | `Reads(var input, var bindings, var locals, var everyBinding)`; `new Reads(input, bindings, everyBinding)` stays |
| Rust, `jlens_core::reads::Sites` built by a struct literal | `fields`, `wholes`, `complete` | `locals` before `complete` |
| The bindings of `reads()`, for an expression such as `orders.items@$o{$o.id: $count($)}` | without the label `o` | with `o`, which is a variable of the application's when there are no orders, and is in `locals`: an application that refuses an expression for the variables it does not have refuses it for the names that are not there |
| `uses`, for a variable that the service does not declare and the expression binds itself wherever it reads it, as `x` in `(a ? $x := b; $x.name)` | listed, `unknown` | left out: compared with an answer kept from 0.39, its paths were removed |
| Java, a host function or a Java input read with less than 256 KiB of the thread's stack left (a thread of 128 KiB; past about 160 to 200 levels of recursion on a thread of 1 MiB) | called on a stack segment, which could end the JVM | `U1001` for the function, `U1004` for the input: use a thread with a larger stack |

The web editor example opens a shared address made before 0.40 with its overrides' keys
renamed.

## [0.39.0]

The outside review of `b683818`, and the review of its fixes. Each finding was checked first
and fixed with a test that failed before: limits that the work of bulk operations, text,
regular expressions and audits ran past, now counted where the work is done; drops of deep
values and partial applications without recursion, on small stacks too; host functions given
the arguments their signature promises; the WebAssembly, Python and Java packages and the C API
after an exception and under hostile values; the JSON Schema reader within a budget, and the
type checker without false warnings. The application sets the limit on a regular expression's
backtrack stack, the language service reports an invalid regular expression, `jlens check` and
`jlens test` run in a project's CI with a problem matcher and a pre-commit hook, and the
language server reads only the workspace's files when it is not trusted. jlens follows
jsonata-js 2.3.3 and two fixes of its main branch after it, whose suite it passes but for six
documented differences. `jlens-regress` 0.35.4.

### Added

- The language service's diagnostics report a regular expression literal whose pattern or
  flags the engine refuses (`/a{2,1}/`, `/(?i)a/`, `/\p{Foo}/u`) as `S0302` at the literal, with
  the message an evaluation raises when it reaches it; `jlens check`, the language server,
  the Wasm and Java `LanguageService` and the C API report it alike, so that an application
  that validates rules when they are saved refuses one. `jlens_core::check_regex` gives the
  evaluation's verdict on a pattern and its flags, checked by character as the lexer reads
  them: only `i`, `m`, `u` and `v`, each once, and not `u` with `v`. Compilation and evaluation
  are unchanged: an expression that holds such a literal still compiles.
- `jlens check` and `jlens test` in a project's CI, with no change to the CLI: the CLI guide
  holds a GitHub Actions workflow that installs a pinned release, verifies its attestation and
  runs both; the problem matcher `.github/matchers/jlens-check.json` turns each problem that
  `check` reports into an annotation on its line; and the pre-commit hook `jlens-check` checks
  the staged `.jsonata` files with the CLI from npm, so nothing is built.
- The application sets the limit on a regular expression's backtrack stack:
  `Options::max_backtrack_stack` in Rust, `max_backtrack_stack` in Python, `maxBacktrackStack`
  in JavaScript, Java and the C API, and `--max-backtrack-stack` in `jlens eval` and
  `jlens test`. The default stays 7,864,320 entries; a higher limit matches longer texts, such
  as `/^(a|b)*$/` past 1.5 million characters, and a lower one keeps a small host's memory.
  `U1001`'s message gives the limit. `jlens-regress` takes it per searcher
  (`Searcher::max_backtrack_stack`). The Java record `Options` has the component
  `maxBacktrackStack` after `maxResultSize`, which changes its canonical constructor.
- `jlens_core::drop_json` and `jlens_core::audit::drop_tree` drop a JSON value and an audit
  tree without recursion. `serde_json` and the compiler drop a level at a time, by recursion: a
  result 1,000 levels deep, dropped on a thread of 128 KiB, overflows its stack.
- A schema's load report lists under `simplified` the schemas read less closely than they are
  written (`LoadReport::simplified`, `Simplified`; `simplified` in the JSON form of every
  package; Java `Schema.simplified()` and `Simplified`), and the CLI and the language server
  name them in one warning: see Fixed.
- `Sink::json_members_at` reads a level as JSON text counting its arrays and objects from the
  level's depth in the input, so that a source that stops at 1,000 levels stops there for a
  level it serializes too.
- `Output::boolean` gives the `$boolean` of a result written with a builder, taken of the result
  itself: an object whose fields hold only functions is true, though `write` leaves them out.

### Changed

- `jlens lsp --untrusted` reads schemas only from files inside the workspace folder whose
  configuration names them, symbolic links resolved: `..` may still lead to a file in the
  folder, not out of it. The VS Code extension passes it in a workspace that VS Code does not
  trust, and restarts the server when the workspace is trusted. `jlens_lsp::run_with` and
  `run_stdio_with` take the `jlens_lsp::config::Trust`, as do `Entry::service_with`,
  `Entry::declare_with` and their `Settings` counterparts.
- jlens follows jsonata-js 2.3.3, which gives the results jlens already gave for a group-by on
  a call in tail position of a lambda, an order-by after a step that binds a variable, and
  `$spread` of a function (2.3.1), makes `$pad`, `$length` and `$substring` use memory in
  proportion to their result (2.3.2), and matches a call's arguments to a signature without
  backtracking (2.3.3), as jlens's did. The differential tests run against it, and two rows of
  `compatibility.md` are gone. The suite comes from jsonata-js's main branch after 2.3.3
  (`2767401`), which merged pull request #875 (names read in any case by `$toMillis`, as jlens
  has read them since 0.36) and #896 (below): jlens passes 2,022 of its 2,028 cases, the seven
  new cases of signatures' quantifiers and the eight of #875 and #896 among them, and skips the
  four new ones whose result holds a lone surrogate, as it skipped two before.
- The warnings that quote the expression (`W0206`, `W0210`, `W0214` and `W0215`) quote a source
  written over several lines by its first line and `…`, so that `check` prints each message on
  one line and the problem matcher annotates it.
- **Breaking:** `jlens_schema::Shape` implements `Drop`, which drops the shapes inside it
  without recursion (0.39 #20), so a shape can no longer be built with `..Shape::default()` or
  have a field moved out of it: set the fields on a `Shape::default()`, or `std::mem::take` them.
- An override path takes at most 1,000 steps, its fields and its `[]` together: a longer one is
  among the paths `apply_overrides` could not apply, and the WebAssembly package's
  `inferSchema` refuses it with a `TypeError`. Each step is a shape inside the one before, and
  `"a.".repeat(6000)` built a chain the stack could not walk (`inferSchema` raised a
  `RangeError`).

### Fixed

- `$formatNumber` keeps the fractional digit of an exponent picture with optional integer digits
  and no decimal separator: `$formatNumber(42, '#e0')` is "0.4e2", as `'#.e0'` gives, where it
  was "0.e2", jsonata-js 2.3.3's result, which its pull request #896 fixed after the release.
- The language server reads `jlens.json` and the schemas only from regular files of at most
  32 MiB (`jlens_lsp::config::MAX_FILE_BYTES`; `jlens check` reads them alike): a `schema`
  naming `/dev/zero` or `CON` in an untrusted workspace no longer hangs it or fills its memory.
  It follows workspace folders added and removed while it runs
  (`workspace/didChangeWorkspaceFolders`). The VS Code extension's search of the `PATH` drops a
  Windows folder's quotes, and skips a file that cannot run on Linux and macOS.
- `jlens eval` refuses `--audit-level` with `--ndjson` or `--filter`, or without `--explain` or
  `--audit`, and `--trace-log` with `--filter`, as the CLI guide says, instead of ignoring them
  or running anyway.
- `jlens eval --filter` follows `$boolean` on an object of functions, which is true, and was
  judged by its JSON, `{}`. `eval` refuses `-c` and `-r` with `--explain` and `--audit`, and
  `ast` refuses `--recover` with `--tokens`, instead of ignoring them. `jlens schema result`
  answers with exit code 0 beside an invalid regular expression (`S0302`, which `jlens check`
  reports), as `schema uses` does: only a syntax error leaves no answer. `jlens test` fails a
  file with no cases whose expression does not compile (in `--json`, a failure whose `case` and
  `expected` are `null`). `eval --now` and a case file's `now` take an integral number in any
  notation, such as `1e12`.
- The schema reader copies shapes within a budget in proportion to the schema. A closed tuple
  repeats its positions as its items, a pattern beside a branch of `allOf` takes the branch's
  other fields, and a tuple branch of `anyOf` takes another's items at each position; nested,
  each copied the copies inside it: a closed tuple 19 levels deep (~1 KB) took 830 ms, 25
  levels ran out of memory. Past the budget the copies are left out, which leaves their places
  unknown, and the report lists the schema; the review's schemas now load in 20 to 35 ms.
  `anyOf` and `oneOf` no longer copy the fields and items of their branches.
- The schema reader reads `allOf` as both: the other fields of two branches are merged as both
  (a field either requires is required), an object that `additionalProperties: false` or
  `unevaluatedProperties: false` closes stays closed beside branches that opened it (`typo`
  went unwarned), and an `enum` or a `const` keeps only the values the others list too, in
  any order (`W0206` depended on the order of the branches). `items: false` with no
  `prefixItems` beside it makes the array empty, and `unevaluatedItems: false` closes the
  positions of a branch as a tuple; both were ignored.
- The release workflow drafts the GitHub release only once every archive is built and, on a
  tag, the libraries are published: a build cancelled because no runner took it is no failure,
  and 0.38.0's first attempt drafted a release without that archive, before any library was
  published.
- As in jsonata-js: `$fromMillis` writes "NaN" for a year whose width modifier is a negative
  number past 32 bits (`[Y,1--4294967294]` wrapped to a width of 2); `$parseInteger`, a time
  zone and a picture's marker skip U+FEFF and not U+0085, JavaScript's white space; `$replace`
  and `$split` with a matcher whose result has no `start` take the rest of the string (they
  read it as 0); and `$number` finds an octal or binary literal at any `0o` or `0b`, so
  `"0o90o7"` gives NaN, not `D3030`.
- `reads` keeps the input a lambda was made in when a built-in calls it back and a call in tail
  position of its body takes that input as its context:
  `$map([1], function($e) { $map([2], function($f) { $string() }) })` gave `["{}"]` on an input
  cut by its reads, as did the bindings `evaluate_document_with` converts. The analysis of a
  variable that may hold many places takes time in proportion to them (100 nested conditional
  assignments of 128 fields took ~270 ms), and `sites` lists a plain name that ends in a
  backquote (`` x.a` ``).
- `reads` binds the variables of a path in parentheses filtered by `%` in a scope of its own,
  which covers the path and its predicate: `($x := other; root.((a@$x.b)[%.k]; $x.secret))`
  took the later `$x` for the path's, so it gave undefined on an input cut by its reads, and
  `root.((a@$x.b)[%.k]; $x.secret)` left the binding `x` out, so `evaluate_document` dropped
  it; jsonata-js gives the outer `$x.secret` in both.
- `jlens-regress` 0.35.4: with the `utf16` feature, a backreference keeps surrogate pairs whole
  without `u` too, as the UTF-16 searches step over whole pairs in any mode: `(\uD800)a\1.*z`
  matched half a pair and then stepped back past the start of the text, a panic in a debug
  build and undefined behaviour in release with the crate's default features. `Regex::from_unicode`
  rejects a value past U+10FFFF, which corrupted a negated class in release. jlens builds the
  crate without `utf16` and with `prohibit-unsafe`, and parses patterns from `&str`, so neither
  reached it.
- A regular expression whose loop pushes many entries on its backtrack stack at each iteration
  stops within the limits: `jlens-regress` counted an iteration as one step whatever it added,
  and `/((()×10000)){1025}/` over `""` took 2 s and 1.7 GiB before a step limit or a timeout
  stopped it. The stack has a limit too, with or without limits set: a match that passes about
  eight million entries fails with `U1001`, where `/(){100000000}/` took memory until it ran
  out.
- The limit on a regular expression's backtrack stack counts its lookarounds' entries with the
  match's: each lookaround ran on a stack of its own, checked against the limit alone and kept
  at its largest for the next search of the text, so ten nested lookaheads over 100,000
  characters held 682 MiB where one held 165 MiB. `jlens-regress` runs a lookaround on the
  stack of the match it is in; without an interrupt, a lookaround past the limit stops the
  match, which backtracked on, and `Matches` is fused: a second `next` after `None` searched
  again, and in a debug build could panic.
- The evaluator counts the work of its bulk operations as visits, a step for each 1,024, while
  it works (ADR 0018): the items an array constructor or a step copies from an array, the
  tuples a step makes and reads, the items of a group-by, the values of `*`, the index of an
  order-by, the items of a range (before it is allocated), those `in` compares (a chunk at a
  time), and the keys of a single object given to `$keys`. Each ran past a step limit and a
  timeout: four copies of an array of 2 million items took 399 ms under a limit of 500 steps
  and 10 ms, and `$big{}` walked every item with no step. Reading a string joined by `&` counts
  a visit for each 16 bytes it copies, at the next step: each `$h & '1'` read copied all of a
  long `$h`, 707 ms within 500 steps. `$sort` checks the size limit before it copies the array,
  and `$map` allocates room for no more results than the steps and the size limit allow. An
  audit captures the prefix of a joined string it keeps without making its text.
- Memory and time stay within the limits in four more places. `$distinct` counts the items it
  hashes as it walks them: a value holding one array along 2^25 paths took 852 ms under a limit
  of 500 steps and 10 ms. An order-by's terms after the first take room for the items their
  comparisons reach, where each took 96 KB at the first comparison (4,000 tied terms took
  245 MiB in 100 ms), and that room counts as visits. `Document::parse_cut` gives an object room
  for the fields it reads, not for every field of the `Read` (1,000 fields over 100,000 empty
  objects reserved gigabytes). `&` and template strings add lengths with a check, and the size
  limit stops at `isize::MAX`: under a `max_string_length` of `usize::MAX`, doubling a string
  overflowed the sum of the lengths, and a template string made the text of a joined string
  before it checked its length.
- Date and integer pictures format in linear time: `$formatInteger` placed each grouping
  separator in front of the digits by inserting it, and `$fromMillis` each separator of the
  fractional seconds by prepending it, so a picture of 200,000 separators took 1.8 s and 0.5 s,
  past a time limit of 10 ms.
- As in jsonata-js: `$toMillis` gives `null` for a day without a month (`'2020-25'`), which it
  read as a day of January.
- As in jsonata-js 2.3.1: a transform, a regular expression and a match's `next` apply
  partially (`$t(?)`, `/a/(?, 2)`), where they failed with `T1008`; and a signature's empty
  array subtype, `<a<>>`, accepts only an empty array (`T0412`), where it accepted any.
  `$lookup` with an undefined key gives nothing, where it looked up the key `""`; jsonata-js
  looks up `"undefined"` (`compatibility.md`).
- Host functions get the arguments their signature promises. A partial application checks the
  signature and completes the arguments as a call does (`T0410`, `T0412`), where jsonata-js
  checks none: `$twice(?, 2)(123)` gave `<fx:x>` the number `123` in place of a function. A
  parameter with `-` takes an input array itself, as `HostCall::input` gives it, not the
  wrapper that makes it one context value (`[[1, 2]]` for `[1, 2]`, as jsonata-js passes it),
  and as an array parameter it gets an array: `<a<n>-:n>` gives `[5]` for the context `5` and
  fails with `T0412` for `"x"`, where it passed either as it was.
  `HostCall::input` gives `None` when a level of the input cannot be read from its source, not
  the JSON read before the failure, and the call fails with that level's error. The bindings
  for WebAssembly, Python and Java call through the same functions.
- The WebAssembly package after an exception, and its offsets (0.39 #23). An exception thrown
  while the error of a JSONata function given to a host function was built (a `RangeError`
  near the stack's limit) left the host functions' registry borrowed, and every later
  evaluation with a host function trapped. An item past the end of an array that a getter
  shortened after its length was read is undefined, not `null`. `LanguageService`'s
  `complete`, `hover` and `signatureHelp` throw a `TypeError` for an offset that is not a
  number, whole and from 0, where `-1` was the end of the text, `2 ** 32` its start and `null`
  `0`: pass `text.length` for the end. A host function's
  own exception is rethrown over an exception of the input kept from a read the evaluation
  went past (`$distinct` hashing an item whose getter throws).
- Drops on a small stack in the core (0.39 #39). A chain of partial transforms built by tail
  recursion (`$f($n - 1, |$|{}|(?))`, 100,000 deep) dropped by recursion and overflowed the
  stack, the CLI's 64 MiB thread included: a partial application now hands its target to the
  list its arguments go to. An `Error` clones and compares its details a level at a time and
  drops them without recursion, so that a `T2001` that carries a value 990 levels deep no
  longer overflows a thread of 128 KiB. An evaluation called with less of the stack left than
  it keeps free, as on such a thread, runs on a grown stack, the result's conversion, the
  tracer's `end` and the drop of the input's levels it read included. `explain` writes a
  rejected item a level at a time, and `JsonlTracer` and the audit's collector drop the values
  they no longer keep without recursion.
- Drops on a small stack in the bindings (0.39 #40). The C API copied an error's value into its
  envelope and dropped both by recursion, so `evaluate` and `evaluateWithAudit` aborted the JVM
  on a thread of 128 KiB when a `T2001` carried a value 990 levels deep: the envelope is now
  written from the error. `evaluateJson`'s result, a host function's arguments and result, a
  function's arguments and result when a host function calls it, the variables of `Bindings`
  (cloned and dropped a level at a time), a Python `Document` made from a value, the audit's
  input on an early return, and what a conversion read before it failed are dropped without
  recursion in the core, the C API, Python and WebAssembly. `Schema::to_json_schema` nests two
  levels for each step of a path, up to 2,000: the CLI and WebAssembly drop it without
  recursion, and its documentation says to. The drops of nested arrays and objects recursed a
  hundred levels before going on without recursion, about 2.5 KB of stack a level in a debug
  build under Linux: a document 990 levels deep, dropped on a thread of 256 KiB, overflowed it
  (Python's `evaluate_json` in CI). Past eight levels, they now go on without recursion as soon
  as the stack left is short.
- Text within the limits (0.39 #41). The text a built-in function reads or copies counts a
  visit for each 16 bytes, before the work: a template string joined its parts into a flat
  string (1.5 s past a limit of 10 ms and 300 steps), `$join` made every joined string before
  it checked the length, `$sort` and `$distinct` counted a comparison or a hash of a long
  string as one visit, the joined strings of a result and of a host function's arguments were
  made after the last count, and `$eval` parsed its text with no visit. A template string now
  joins a long value as `&` does, without a copy, and the count of joined text read is the
  evaluation's own: one a host function ran charged the evaluation calling it (a false
  `U1006`). Comparing two strings skips the prefix they share a block at a time (two strings of
  4 MiB: 5 ms to 0.16 ms).
- Bulk work within the limits (0.39 #42). A transform's update counts each field it merges,
  and a removal each field it shifts: 500 merges of 20,000 fields ran under 50,000 steps.
  `$reverse`, `$shuffle` and `$append` count the items they copy, `$sum`, `$max`, `$min` and
  `$average` those they read (a partial application such as `$sum(?)` skips the signature
  check that counted them), `$parseInteger(…, 'w')` the bytes of its text, and `$pad` those it
  writes; a signature counts its parameters and arguments. `$filter`, `$single`, `$reduce`,
  `$sift`, `$each`, `$merge` and `$sort` no longer copy their input before the first count,
  and the copies of arrays and of `$clone` take room for no more items than the steps left can
  visit. `$parseInteger(…, 'w')` stops at the first word that is no number: a million spaces
  took 1.7 s. An array whose source answered an item by reading its level whole takes the
  other items it picks from that level, where it asked the source for each again.
  A partial application of a host function passes every argument, those past its arity
  included: `$f(?, 2)(1)` gave a function of arity 1 only `[1]` (`compatibility.md`).
- Audits of long strings in linear time (0.39 #43). An audit capturing a string that a loop
  appends to read its first characters down every string the loop made before: 32,000 blocks
  of 256 bytes took 16.9 s audited in full, 14 ms unaudited, and take 130 ms. A joined string
  keeps the first characters an audit read from it, which the next one reads. Object keys in
  captured values are cut at `max_string` characters as strings are, where they were kept
  whole; of two keys cut alike, the first stays. The `"…": "N more"` field of an object cut at
  `max_items` no longer replaces a field kept with the key `…` (as every key is at a
  `max_string` of 0): the count is left out.
- WebAssembly: the input's depth, exceptions in the helpers, thenables (0.39 #45). `evaluate`
  read its input at any depth, each level checking all its ancestors for a cycle (quadratic);
  an array or object nested more than 1,000 levels deep now fails with `U1004` when it is
  read, as in Python and the C API, through a path step, an index or a level read whole. A
  level whose `JSON.stringify` throws a `RangeError` (out of stack, or past the longest
  string) is read value by value. An exception while the result was built (a setter on
  `Object.prototype` for one of its keys) or while a JSONata function was wrapped for a host
  function (a setter of `arity`) unwound through Rust, leaving the expression and the host
  functions' registry borrowed for good: it is now rethrown, and the package stays usable. A
  host function's result that is a function with a `then` method fails with `U1002`, as a
  promise does, and a `then` getter that throws is called once, its exception rethrown, where
  it was swallowed and called again. A JSONata function given to a host function throws the
  exception of a level of the input, as `evaluate` does, not a `U1004`. A thrown `NaN` let
  through by a host function keeps the error of the call that threw it.
- Python: the audit without the interpreter's lock, fatal exceptions, surrogates (0.39 #46).
  `evaluate_with_audit` held the GIL throughout, so that other Python threads stopped while it
  ran (one tick of a 1 ms loop in 129 ms, 66 beside `evaluate_json`): it now evaluates and
  builds its audit detached, as `evaluate_json` and `evaluate_document` do. An exception that
  is not an `Exception` (`KeyboardInterrupt`), raised by a host function and not caught, has
  the `position` and `token` of the call in every method, where only `evaluate` gave them; one
  raised by an exception's `code` or `__str__` was swallowed (the audit reported the exception
  with an empty text), and one raised by the `__eq__` of a key of `evaluate`'s input became
  `U1004`: both are now raised. A lone surrogate in `now` raises `ValueError`, not
  `UnicodeEncodeError`, and in the name of a capture limit `ValueError` (an unknown limit),
  not `TypeError`.
- Java: map keys, the variables' depth, reads compared, nulls (0.39 #47). A map key that is
  `null` or not a `String`, in the JSON a record writes (an enumeration of `Uses`), was
  written as its `toString`, so that two maps could give one text: it now throws
  `IllegalArgumentException`, as the values of an evaluation do. The object around the
  variables of `Bindings` counted as one of their levels, so that a variable nested exactly
  1,000 levels deep failed with `U1001`, where `evaluateWithAudit` takes that input. Two
  `Read.Fields` were compared by their JSON text, in which a lone surrogate becomes U+FFFD, so
  that reads of different fields were equal: they are now compared field by field. The
  constructors of `Read.Fields`, `Reads`, `Uses`, `UsesChanges` and `PathChanges` throw
  `NullPointerException` for a `null` map, key or value, which failed later.
- The schema reader: what a copy weighs, and five wrong readings (0.39 #48). The budget of a
  load counted values, not what they hold: a schema of 200 KiB whose leaf held 100 KiB of
  `description` and as much in an `x-` keyword, copied 2¹¹ times by a DAG of `$ref`s or by
  nested closed tuples, took ~900 MiB to 1.8 GiB (in the language server too). A value now
  weighs its text as well, 256 bytes as one value, in the documents' size and in each copy:
  such a schema keeps its targets as definitions, or leaves the copies out, and loads in a
  moment. `patternProperties: {}` closed the object (a false `W0201`); a field that one branch
  of `anyOf` declares took no shape from another's `additionalProperties`, patterns or open
  object (a false `W0210`); `then` with a `$ref`, beside a schema with no type, kept it to the
  definition (a false `W0201`); `allOf` of `prefixItems` and `items` dropped `items` at the
  positions, and `anyOf` of closed tuples of different lengths gave the short one's items past
  its end (a false `W0201` and `W0215`); `type` beside `type` in `allOf`, or beside a `$ref`,
  was a union, not the types both give (a false `W0213`); `Schema::infer` read an `enum`
  differently beside `null` depending on the order, and counted `null`s as repeated values.
- The type checker's false warnings on arrays and indexes (0.39 #49). A number filter that
  picks an array (`matrix[0]`, an array of arrays) left its items one value: `matrix[0].x` was
  typed a number (a false `W0212` for an array result) and `matrix[0].x + 1`, which fails with
  `T2001`, went unwarned; a test after the index (`matrix[0][x > 0]`) was one value too. An
  array built of values that may be undefined (`[customer.address]`), or by `$sort`,
  `$reverse` or `$shuffle` of one that may be empty, was never empty, nor were rows that may be
  empty inside a matrix that is not (`matrix.x`): each now makes a path over it undefined. A
  built-in called with the context as its first argument read its arguments one place off
  (`name.$replace('a', note)` warned `W0214` because of `note`, which jsonata-js does not
  require); a block or a function that starts a path over an array root, which is evaluated
  once against the array, was taken as one value per item (a false `W0215`); and
  `$append(arr, opt)`, an array whether `opt` is there or not, could be a string (a false
  `W0213`). Completion no longer offers the slots of `%` (`$!0`, which does not parse), and
  hover on a field whose open object gives it a kept `$ref` shows the definition's type and
  description.
- The language server's paths and protocol (0.39 #50). A `jlens.json`'s `schema` was joined to
  its folder as given, so an absolute path or a Windows share (`\\host\share\s.json`) was
  read, and on Windows the server opened an SMB connection: a `schema` must now be a relative
  path, and one with a root, a drive, a share or a device is reported and not read (`jlens
  check` too). A `$ref` written as an absolute path to a file (`/etc/common.json`,
  `file:///etc/common.json`) is not followed (`SchemaLoader::load_asking` asks for its document
  without a relative path), nor is one that leads to another drive. The documents one schema
  reads hold at most 64 MiB in all (`jlens_lsp::config::MAX_LOAD_BYTES`), where 256 of 32 MiB
  could be read. `jlens check --config FILE` reads `FILE` as `jlens.json` is read, a regular
  file of at most 32 MiB. `exit` before `shutdown` now ends the server with exit code 1, as the
  protocol asks, where it kept running (`jlens_lsp::run` returns
  `jlens_lsp::ExitBeforeShutdown`); workspace folders added and removed are compared
  whatever their case on Windows; a path rooted on no drive (`\work`) has no `file:` URI on
  Windows; and completing `'it` no longer hides `"it's"` in VS Code, which filtered the item on
  a quote the text did not have.
- `$substring` with an undefined start (`$substring('abc', $missing)`) gives `""`, as
  jsonata-js 2.3.2 gives, where it gave the whole string, as jsonata-js did before 2.3.2.
- `jlens-regress` 0.35.4 refuses `\k` in a class of a pattern with named groups
  (`/[\k<a>](?<a>x)/`), as JavaScript does without `u` (`S0302`); it read it as `k`. Found by
  the release's regex differential (0.39 #31).
- The schema reader, found by the release's property tests (0.39 #31): a branch of `anyOf` or
  `oneOf` that may be anything (`{}`) leaves the value unknown with the fields and items of
  the other branches, which it kept without a type, so that the schema written back read them
  as an object or an array; and a definition that the load made for a recursive `$ref`, and
  that such a union then left without a reference, is no longer kept, as it was written back
  and not read again.

### Step counts

- A regular expression's loop counts a step of the backtracker for each entry an iteration adds
  to its backtrack stack (ADR 0009): `$contains("aaaaaaaaaaaaaaaaaa!", /^(a+)+$/)` takes 1,604
  steps, 772 before.
- The copies of arrays, the tuples, the items of a group-by and an order-by, the values of `*`,
  the keys of one object and the bytes copied by reading a joined string are visits (0.39 #14):
  `$boolean([[1..3000], 0])` and `$string([[1..3000], 0])` take 15 steps, 12 before, as the
  constructor copies the range's 3,000 items, and
  `($x := [[1..3000], 0]; $y := [[1..3000], 0]; $x = $y)` takes 31, 25 before. A step that
  reads a short array, or a string shorter than 16 KiB, takes the steps it took, as 1,024
  visits make a step.
- The slots an order-by's later terms take for the items their comparisons reach are visits
  (0.39 #15): 400 terms tied over 4,000 items take 22,408 steps, 20,845 before. A sort with
  few ties takes the steps it took, as 1,024 visits make a step.
- Audits of deep results on small stacks (0.39 #20): an audit tree serializes its captured
  values and its nodes a level at a time, on a stack grown as the evaluator grows it, and the C
  API, Python and WebAssembly drop the tree, the result and the input without recursion.
  Auditing a result 990 levels deep on a thread of 128 KiB overflowed its stack at every level,
  which in Java aborted the JVM. `explain`, `JsonlTracer` and `TracingTracer` write values the
  same way, and the input's hash reads it so.
- The fields a transform merges and shifts, the items `$reverse`, `$shuffle`, `$append`, the
  aggregates, `$sift` and `$each` copy or read, the bytes of `$pad` and of
  `$parseInteger(…, 'w')`, and an array a predicate gives, before it is scanned for numbers,
  are visits (0.39 #42): `$count([1..2000].{'a': $, 'b': 1, 'c': 2} ~> |$|{'d': 1}, 'a'|)` takes
  22,032 steps, 22,022 before. A call over fewer than 1,024 items takes the steps it took.

### Documentation

- The crate guide no longer says that the step limit leaves out a range, `$sort` and
  `$string`, which count their values since 0.39 #14; the Java guide says that a diagnostic is
  an `ERROR` for an invalid regular expression too; the audit guide lists the header's `steps`
  and `level`; the schema guide lists Java's `simplified()` and the CLI's warning line for the
  keywords simplified; the CLI guide's synopsis shows `-c` and `-r` with `--json`, and `--schema`
  optional in `schema complete`.
- The Java guide says which of jlens's allocations fail with an exception (the copies of text
  into native memory, the heap's, the size limits) and which end the process (a document's
  conversion, an evaluation's working memory); that under a container's limit, with Linux's
  usual overcommit, the OOM killer ends the process first; how to bound jlens's native memory
  and measure it, which the JVM's native memory tracking does not see; and that a document
  evaluated from virtual threads is converted once per carrier, up to one per core by default.

## [0.38.0]

The outside reviews' fixes. Four outside reviews of the code found where input could still
overflow the stack, run past the limits an application sets or give a wrong result, and each
case was fixed with a test that failed first: chains of closures and deep audits dropped without
recursion, signatures matched in polynomial time, values that hold the same arrays many times
walked within the timeout and the step limit, sizes checked before a result is allocated.
`jlens-regress` 0.35.3 runs no `unsafe` code, counts the steps of its loops and backreferences,
and compiles a pattern in time linear in its length. The JSON Schema reader reads `anyOf`,
tuples, `then` and `else` and keywords beside a `$ref` as one branch or another; the language
service and the VS Code extension read the language as the parser does; the WebAssembly,
Python and Java packages and the C API hold up under hostile values. A predicate on a tail call
is applied as in jsonata-js 2.3.1, whose suite jlens passes but for two documented differences.
Every benchmark is within 3% of 0.37.0 natively, but the shortest cases.

### Added

- `signature::match_arguments` matches arguments against a signature's parameters as the
  evaluator does, with `Param::symbols` and `Param::repeat` (a `Repeat`) for what each takes;
  `jlens-schema`'s call diagnostics use it.
- `Node::for_each_attr_child` visits the children of a node's predicates, stages and group-by
  without those of its kind.
- `Expression::hides_builtin` tells whether bindings hide a built-in the expression names,
  which `reads` and `reads_with` take as the built-in's: the input of that evaluation must not
  be cut by them.
- WebAssembly: `Document.toJSON()` returns the document as a JavaScript value, so that a
  `Document` given where a value is expected (the input of `evaluate`, a binding, `new
  Document`) reads as its contents; it read as `{"__wbg_ptr": …}`.

### Changed

- An error whose `message` its code's template does not take has that message: a host
  function's error with a code of the catalog, such as `T2002` from an evaluation it ran, kept
  its code and took the template's message, filled with the host function's name
  (`The right side of the "sub" operator…`), in `Error::message` and the audits.
- WebAssembly: lone surrogates next to each other in a level read as U+FFFD each, as a lone
  surrogate alone does; a high one merged with the low one after it, shifting the level's
  other strings and keys. More than 16 objects read with the fields an expression reads of them
  read a field that throws (a getter, a `BigInt`) only when the expression reads it, as 16 do.
  A level read whole calls no `toJSON` a second time on what the first returned.
- WebAssembly: an option getter that evaluates an expression keeps the outer call's options
  (`maxSteps` was lost); `registerFunction` refuses anything but a function with a
  `TypeError`, and may be called during an evaluation, which keeps the functions it started
  with (it panicked); `evaluateJson` parses its input whole when a binding hides a built-in the
  expression names (`$count(a)` with a function `count` gave `undefined`).
- WebAssembly: an exception thrown while the bindings are read (a Proxy, a function's `length`
  getter) or while an exception's `message` is read is rethrown after the evaluation is undone;
  it went through Rust, leaving the expression borrowed and its functions held.
- Python: input nested more than 1,000 levels deep fails with `U1004` where the evaluation
  reads the level past them, as in the Java package; a deeper list read down to its bottom
  overflowed the stack when its levels were dropped.
- A range with an end beyond ±(2^53 − 1) fails with `T2003` or `T2004`, as an end that is not an
  integer does: `[1e20..1e20]` gave `[9223372036854776000]`, and jsonata-js fails without a
  code.
- Java: `evaluate(null)` and `evaluate(null, options)` evaluate against JSON's `null`, as
  `evaluate((Object) null)` does; Java picks the `Document` overloads for them, which threw a
  `NullPointerException`.
- Java: `Options` refuses a `now` beyond the range of a JavaScript date (8.64e15 ms on either
  side of 1970) when it is built, where the first evaluation threw an `ArithmeticException` or
  gave a time no date has. `Reads.fromJson` reads strict JSON: it takes spaces around the
  object, and refuses text after it, members other than `input`, `bindings` and
  `everyBinding`, a non-boolean `everyBinding`, and escapes and numbers JSON does not write.
- The VS Code extension bundles `vscode-languageclient` 12.0.0 (protocol 3.18.7), which takes
  `minimatch` 11; its grammar test runs on `vscode-textmate` 9.4.0.

### Security

- The VS Code extension bundles `minimatch` 11.0.10 instead of 11.0.3, past
  [GHSA-cf2h-pxjq-68xw](https://github.com/advisories/GHSA-cf2h-pxjq-68xw), a pattern of many
  wildcard parts that took quadratic time to compile.

### Fixed

- A signature is matched in time polynomial in its parameters and the arguments, without
  recursion: twenty `n+` against forty arguments that did not match backtracked for hours, and
  a hundred thousand `n?` overflowed the stack. The language service's call diagnostics had
  the same backtracking.
- The items of a group-by's groups, those of `*` over an object and `$zip`'s tuples count
  against `max_array_length`, which they could pass; a range checks it before it is built.
- An order-by keeps the keys of a term once a comparison reaches it: a thousand terms over a
  hundred thousand items took gigabytes up front.
- A predicate, a group-by or `[]` on a block or a condition that ends in a call, in tail
  position of a lambda, and `[]` on such a call, are applied, as jsonata-js 2.3.1 does (pull
  request #885): `function($x){ ($append($x, 2))[0] }` gave the whole array, as jsonata-js 2.3.0
  does. The suite comes from jsonata-js 2.3.1, with the cases of #885, #886 and #887 (`$spread`
  returns a function unchanged, GHSA-hq59-fr42-mc8m), which jlens already passed; jlens passes
  1,985 of its 1,987 cases.

- A chain of closures or partial applications built by a tail-recursive function
  (`$f($n - 1, function() { $g() })`, `$pad(?, $acc)`) no longer overflows the stack when it is
  dropped: 400,000 of them aborted the CLI, and 10,000 the WebAssembly module. Functions and the
  frames of their closures are dropped without recursion past a hundred levels, as arrays and
  objects are.
- The audit of a deep recursion no longer overflows the stack when it is dropped or serialized,
  in Rust and in the packages: a tree nests at most 250 levels (`audit::MAX_TREE_DEPTH`), the
  nodes that would make it deeper dropped as those past `max_nodes` are, and `truncated` set.
- Items picked from an array of the input whose level fails to read (twenty or more, past
  those read alone) give the read's error, not a panic: in WebAssembly, a getter that threw
  trapped the module.
- `$replace` with a function whose match starts past the string replaces as jsonata-js does
  (`"helloX"`); a `start` of `1e30` wrapped around and gave `"helloXhello"`.
- The language service types an array constructor as the evaluator builds it: an item that is
  not itself a constructor adds the items of an array it gives. `[lines][0]`, with `lines` an
  array of strings, was typed as an array; it is a string.
- A value that holds the same arrays many times over is walked within the timeout, the
  cancellation token and the step limit: forty levels of `$a := [[$a], [$a]]` take little memory
  and 2^42 visits, and `$boolean`, `$keys`, `$lookup`, `$spread`, `*`, `**`, `$string`, `$clone`
  and `$distinct` ran past every limit (depth 18 took 220 to 445 ms against a 5 ms timeout).
  `=` compares a pair of arrays or objects the two values share once, so `$a = $b` over two such
  values is immediate. `$distinct` keeps many `NaN` without comparing them (8,000 took 265 ms in
  WebAssembly against a 5 ms timeout), and `$merge`, `$sort`, `$replace` with a string and the
  aggregates' fast paths read the clock as they loop. `$clone` reserves no more than its size
  limit allows.
- A binding in the predicate or group-by of a block or a lambda binds in the frame around it,
  as in jsonata-js: `($x := 1; ((1)[$x := 2]); $x)` gave 2, and is 1, as the parentheses
  around `(1)[$x := 2]` are a block with a frame of its own.
- `Document::from_serialize` counts a tuple or struct variant as the two levels it makes
  (`{"V": [...]}`) and bytes as an array, so a value nests at most 1,000 levels deep, as
  `Document::new` reads it: 2,000 levels of variants passed. On WebAssembly it stops before the
  stack runs out, as `Document::new` does.
- A field over an array, `$lookup` and `$spread` stop at `max_array_length` as they append,
  where they stopped after the whole result was built, or at the step limit or the timeout: an
  array that holds one object many times gives far more items than it holds. Writing a result
  reserves no more fields for an object than the size limit leaves room for.
- Java: a `List` of the input whose `size()` throws fails the evaluation with `U1004`, where
  `$count` gave the number of a native buffer. A host function that throws an error it kept
  from an earlier call, or an exception whose code is `U2002`, has the evaluation throw that
  same object, where it threw a bare `Exception` error or an `IllegalStateException`.
- Java: a function of an evaluation called from an evaluation nested in a host function reads
  its own input, where it read the nested one's.
- Java: `AuditNode`'s `equals` and `hashCode` walk the tree without recursion, where a deep tree
  overflowed the stack, and options used every few evaluations stay native among many used
  once, where they were let go and made again.
- The C API drops the expressions, bindings and options a thread found once they are freed, at
  that thread's next call, as it drops the documents: a thread that stopped evaluating kept
  them.
- `evaluate_json` in Python and `evaluateJson` in Java, with a binding named after a built-in
  the expression calls, parse the input whole: `$count(a)` with a host function `count` read
  `a` cut as the built-in reads it, and gave undefined where `evaluate` gave the field.
- Python: `register_function` drops the function it replaces after the lock, so that a
  `__del__` that evaluates the expression no longer deadlocks, and the collector's clearing does
  the same; the `limits` of
  `evaluate_with_audit` are read under the lock of their `dict`, as the input is.
- CLI: `eval --now -1000` takes the negative number as the time, where it took it for an
  option; `jlens schema infer`, `check -f`, `reads -f` and `test` read a file that exists as
  itself, though its name has `[`, `*` or `?` (`cases[1].json` matched no file); `jlens test`
  reads a case file nested up to 1,000 levels, as it reads input, where it stopped at 128.
- `jlens-regress` 0.35.3: a loop whose body matches one character counts a step for each code
  unit it walks, and a backreference for each its group holds, so that a match stops within its
  timeout: `$pad('', 300000, 'a') ~> /[a-z]{150000}b/` ran 125 ms against a 5 ms timeout, each
  of its attempts a single step; a loop that fails before its minimum counts the code units it
  read. A pattern compiles in time linear in its length, or fails with `S0302`: named groups are
  checked in one pass, and fail on the nesting limit before they are checked (2,000 groups in
  16 KB took most of a second); a backreference to a name that several groups share becomes one
  for each group, at most 10,000 in a pattern (3,000 groups and 3,000 backreferences took
  seconds); a `\u{` with no `}` in a group's name stops at the first character that is not a
  hexadecimal digit (it read to the end of the pattern, at each group). With the `v` flag,
  `[.,]` compiles and `[a&&&]` and `[\q{[a]}]` fail, as in V8; `\u{+41}` and `\u+041` are no
  escape of `A`, as in JavaScript; `NamedGroups::len`
  counts a name given to several groups once, as the iterator returns it; with the `utf16`
  feature, a literal is searched for by its first 16 code units, in time linear in the text.
  Nested disjunctions keep their alternations at most 256 deep before they balance them, and are
  optimized in time linear in their terms: 254 disjunctions of 64 terms, nested (33 KB),
  overflowed the stack of Wasm. With `utf16` and `u`, a backreference never splits a surrogate
  pair (`/(\uD83D)\1.*x/u` panicked). In a lookbehind, a string of a class of `v` matches
  backwards (`"ab" ~> /(?<=[\q{ab}])/vi` matched `"ba"` only), and named groups keep their names
  (`a` and `b` were swapped in `(?<=(?<a>x)(?<b>y))`). A loop of one character counts its
  steps as it walks, at least every 65,536 iterations (`/\p{L}{300000}/u` ran 96 ms under a
  5 ms timeout), a literal of more than 15 bytes and a lookaround's saved groups count theirs,
  and a backreference counts only what it may read (`/^(.+)\1$/` over 10,000 `a` counted
  50 million steps for 12.5 million compared). The lookarounds of a pattern save at most 2^20
  groups at once, or the pattern fails with `S0302` (250 nested around 65,000 groups took
  520 MB). A pattern compiles in time linear in its length: its properties of strings and
  `\q{...}` make at most 100,000 strings, or it fails with `S0302`; class sets look strings up
  in sorted order (232 bytes of `[[\p{RGI_Emoji}…]--[…]]` took 150 ms, and seconds a few times
  longer); out-of-line literals are reused through a map (16,000 literals took 160 ms); a
  lookbehind merges its literal from the end (`(?<=a{40000})` written out took 340 ms); classes
  sort their characters once and join sets in one walk (40,000 characters in descending order
  took 150 ms).
  It takes `regress`'s commit `b1f6521`, which reads the table of upper cases with a check under
  `prohibit-unsafe`, the feature jlens builds it with. jlens now builds it with
  `index-positions` too, so that no `unsafe` code runs: positions were pointers, whose
  arithmetic is `unsafe` (ADR 0009).
- JSON Schema: the items of a tuple are read as one position or another, as the branches of
  `anyOf` are: a closed tuple of `{"enum": ["a"]}` and `{"enum": ["b"]}` warned that `b` was
  not allowed (`W0206`), one with a position `{}` gave its items the other's type (`W0209`), and
  a field one position required was required of every item. A definition is copied where
  keywords beside its `$ref` say more than annotations (`required`, `properties`, `type`), and
  read with them: `required` was dropped, and `"type": "object"` opened the object to any
  field. `nullable` beside such a `$ref` adds `null` (a false `W0210`), and a definition or
  `null` is written back as `anyOf`, where it was both at once, which no value is. `allOf`
  merges `minItems`, `minimum`, `maximum`, `examples` and `x-jlens-hidden`, and `items` with
  those a `$ref` or a branch gives, which it replaced; a branch `{"type": "object"}` keeps
  another's `"additionalProperties": false` (no `W0201`, and written back as `true`). A field
  that `required` names and nothing lists has the shape `patternProperties` or
  `additionalProperties` give it. `x-jlens-hidden` on a definition hides the fields that refer
  to it, in completion and in `Schema::fields`. A definition named with `%` (`#/$defs/a%20b`)
  reads back as itself, and nothing inside an `x-` keyword is taken for an `$id` or an
  `$anchor`. An override whose path goes through a field that a definition has, beside a shape
  of its own, changes the definition's field rather than adding one that hid it. The export,
  `Shape::without_state` and `Shape::type_summary` walk deep shapes without overflowing the
  stack. A branch of `anyOf` that may be anything (`{}`, `true`) beside a `$ref` kept as a
  definition leaves the value open, where it stood for the definition alone (a false `W0201`,
  and dropped on export). `if` with `then` and `else`, `dependentSchemas`, `dependencies`,
  `unevaluatedItems`, `minItems`, `maxItems`, `minimum`, `maximum`, `format` and
  `x-jlens-domain` beside such a `$ref` hold for its definition too (the fields of `then` were
  unknown), and `minItems`, `minimum` and `maximum` beside a `$ref` or a branch narrow its
  bounds rather than replace them. A `$ref` with keywords beside it whose definition is being
  copied already is a definition of its own, where its keywords stood for another value (a
  lost `W0206`). A field that one branch of a union lacks is not required, in `uses` and
  `Schema::fields`; an override through a `nullable` `$ref` changes the definition, not the
  `null` beside it, and `x-jlens-hidden` on that definition hides the field. A branch that may
  be anything also leaves the value open beside a `nullable` `$ref` or one in a nested `anyOf`
  (a false `W0201`, and the `$ref` alone on export). The fields that `then` and `else` declare,
  the other fields of the branches of `anyOf` and `unevaluatedItems` beside the items of a
  branch are read as one branch or another, not merged: a `const` of each lists both values (a
  false `W0206`), a field under them that only one requires is not required, and a branch that
  says nothing of `additionalProperties` leaves the other fields unknown (a false `W0210`). The
  keywords beside a `$ref` to a `$ref` hold for the definition it leads to (`W0206` was lost,
  and `required` beside it dropped), and `then` or `dependentSchemas` beside `allOf: [{"$ref":
  …}]` keep their fields (a false `W0201`). Loading a schema nested as deep as the reader
  allows no longer overflows a small stack.
- `LanguageService` reads regular expression literals as the lexer does: nothing completes
  inside one, and its commas and brackets are not those of a call. Signature help reads an
  expression once (it read it again for each character before the cursor, minutes for a long
  one), skips escaped braces in templates (`«a \{ {x}»` lost the call), and counts the argument
  `~>` passes (`x ~> $replace('a', |` is at `$replacement`). A completion in a template stops
  at a guillemet (`«{cust|»` replaced `»` too), and one inside closed backquotes replaces the
  whole name (`` `foo|bar` `` became `` `foobar`bar` ``). A variable's schema is checked
  without an input schema (`$order.nane` gave no `W0201`), and hover on a variable that hides
  a built-in shows the variable. `#$i` and `@$v` are bound before the filters of their step,
  and a filter after `@$v` reads the context of the step, as jsonata-js evaluates it
  (`items[price > 10]#$i[$i < 5]` gave `W0204`). The paths of value requests write names as
  JSONata reads them (`` `a.b`.code ``), and so do renames of names that hold a guillemet.
  `and`, `or` and `in` are names where no operand ends before them, as the parser reads them:
  `/` and `<<` after `obj.in` divide and shift (`obj.in / 2 + cust|` completed nothing), and
  the operators are offered after one. A completion inside backquotes or a string beside a
  word or a guillemet completes (`` customer.`na|`and true ``, `x in"app|"`). Signature help
  closes only the bracket a `)`, `]` or `}` matches (`$substring(items[0]], |` lost the call)
  and skips comments before the function's name and its parenthesis.
- Language server: completion items carry the text they insert as their filter, so that VS
  Code shows those inside backquotes and quotes; a path through `..` (`"schema":
  "../x.json"`) or with a verbatim prefix (`\\?\C:\`) follows the schema's relative `$ref`s;
  on Windows, a folder holds its files whatever the case of their paths. The URI of a drive's
  root ends with its slash (`file:///C:/`, it was `file:///C:`, which named no folder), and a
  schema at the root of the file system resolves its `$ref`s from `file:///`, not `file:////`.
- VS Code: `/` and `<<` after `$in`, `obj.in`, a comment, a wildcard and `%` are division and
  less-than, `.<<…>>` and `./re/` open a template and a regular expression, and `obj.in` is a
  field; quotes and guillemets close inside a template's `{…}`, and a word ends at a guillemet.
  `and`, `or` and `in` after a closing quote, backquote or guillemet are operators
  (`` `a`and b ``, `"a"or"b"`, `«a»and /b/`), and so before an opening one.
- As in jsonata-js: `$max` and `$min` give NaN for an array holding NaN (they skipped it);
  `$replace` with a NaN limit replaces nothing; `$number` reads a hexadecimal, octal or binary
  literal past 2^64 (it gave NaN), rounded to the nearest double, and one with white space
  around it; `$toMillis` gives NaN for a time past 24:00, an offset of 24 hours or more, a
  numeric offset or fractional seconds without a time, and a day number beyond the range of
  dates (it gave a date); `S0401` and `S0402` after a character outside ASCII in a signature
  are at the right position.
- A block around a tail call that binds a variable has a frame of its own, as in jsonata-js:
  in `($g($x := 2))` at the end of a lambda, `$g` read the new `$x` (also through `$eval` and a
  condition). A choice of types that holds `]` in a signature matches no argument, as in
  jsonata-js: `<(s]+n)>` accepted strings. `$number` of a radix literal past the largest
  double fails with `D1001`, as any number that overflows (`"0x"` and 256 `f`s gave `null`).
- Work that ran past `timeout`, `max_steps` and the cancel token counts against them: a
  signature matched against many arguments (50,000 `n?` against 300 ran 2.8 s under 500 steps),
  the JSON of a result that holds an array many times, `$replace` with a regular expression and
  a replacement of many `$`, `$distinct` of distinct items, `$split` by a string, a predicate
  that gives many positions, `in`, a range, and what a transform stores and copies. An
  order-by allocates the keys of its later terms as the comparisons reach them (twenty tied
  terms over a million items took 512 MB under 100 steps), and a transform removes several
  fields in one pass. A constant predicate checks `max_array_length` (`[1][$z]` gave twenty
  items under a limit of ten). `$zip`, `$append`, `$keys`, `$reverse`, `$shuffle`, `$spread`,
  `$string`, `$encodeUrl`, `$encodeUrlComponent`, `$base64encode`, `$base64decode`,
  `$uppercase` and `$lowercase` fail with `U1001` before they allocate a result past the size
  limits, not once it is built. An aggregate of a field reads no item past the steps left (a
  level that failed to read there gave `U1004` for `U1006`). An audit writes its result within
  the size limit of the result, and the filters of the nodes it drops add to their parent's,
  one for each predicate (the root of `[1..12000].([1][false])` held 9,501).
- Python: a `str` with a lone surrogate is encoded as UTF-8 with CPython's own
  `surrogatepass`, so no error handler a program registers under that name runs while a level
  is read (one that changed the dict raised a `PanicException`, one that raised gave `""`).
- WebAssembly: a host function's `length` gives an arity of at most 65,535 (`Infinity` trapped
  in `$f(?)`, and the expression could no longer be used or freed), and a partial application
  of a host function checks `max_array_length`. An array's `length` is read once, as
  `JSON.stringify` reads it, inside the helper: a `Proxy` whose `length` was `2.5` gave one
  item, `17.5` read the items as an object's fields, and a `Symbol` threw through the module.
- Java: a lone surrogate in a string or key sent to the native library is U+FFFD, as in the
  other packages; it became `?` (`s = '?'` was true, and a key `"\uD800"` took the value of
  `"?"`), and `Read.toJson` wrote it as it was, which `Read.fromJson` refused. An error of a
  function called back from a nested evaluation has its `start` and `end` in its own
  expression, not in the nested one's.
- The C API's options and the CLI (`--now`, a test file's `now`) refuse a `now` past 8.64e15 ms
  either side of 1970, as the packages do: an audit's timestamp was `""`.

### Step counts

- A regular expression's loop of one character counts a step of the backtracker for each code
  unit it walks, and a backreference for each it compares (ADR 0009):
  `$contains("aaaaaaaaaaaaaaaaaa!", /^(a+)+$/)` takes 772 steps, 644 before, and
  `$contains($pad("", 3000, "a"), /[a-z]{1500}b/)` 3,310, 11 before. A loop that fails before
  its minimum counts the code units it read: `$contains($pad("", 10000, "c"), /a*b{1000000}/)`
  takes 28 steps. A search of fewer than
  1,024 steps, these among them, costs nothing beyond its node, as before.
- A walk over arrays and objects spends a step for each 1,024 values it visits, as a regular
  expression does for each 1,024 steps of its backtracking (ADR 0018). Walks of fewer than
  1,024 values count as before; `$boolean([[1..3000], 0])` takes 12 steps, 8 before.
- The items of a range, of an `a<n>` argument and of a result's JSON, the items `in` compares,
  the numbers a predicate gives when it gives several, a signature's table, the `$` of a
  replacement, the items of `$distinct` and the parts of `$split` are such visits:
  `($x := [[1..3000], 0]; $y := [[1..3000], 0]; $x = $y)` takes 25 steps, 20 before.

## [0.37.0]

What adopters need before they evaluate. jlens reads template strings (`«Hello {name}!»`), the
one feature of jsonata-js 2.3.0 that 0.36 left out, and passes 1,970 of the 1,972 cases of its
suite; the other two are documented differences. An application lists the fields of a schema
without walking it, and rewrites the expressions stored against one version of a schema when
the next renames or moves its fields, told where the rewrite cannot be sure. The size limits
stop a result while it is built, a regular expression literal is compiled once per expression
(`regex` 7 to 18% faster on every platform), and the Java package holds up under threads and
failures. `jlens-regress` 0.35.2 keeps the searches of `&str` fast under its `utf16` feature. The
release workflow drafts the GitHub release without waiting for the tools' channels.

### Added

- The fields of a schema, listed: `Schema::fields` and `LanguageService::fields` in Rust,
  `service.fields()` in the WebAssembly and Java packages (`ListedField`), and
  `jlens_service_fields` in the C API, give each path of the schema with what completion and
  hover tell of it (its type, whether it is required, its label and description, its values and
  open domain, its format) and its own `x-` keywords, overrides applied and hidden fields left
  out, so that an application builds its list of attributes, or matches the fields of two
  versions of a schema, without walking it. A JSON Schema's `x-` keywords that jlens does not
  read are kept (`Shape::extensions`) and written back.
- Fields renamed in an expression: `LanguageService::rename` in Rust, `service.rename(...)` in
  the WebAssembly and Java packages (`Renamed`) and `jlens_service_rename` in the C API take a
  table of paths, old to new, and rewrite the steps of an expression that read a renamed field
  of the input, found as `uses` finds them, keeping the rest of the text; the answer lists the
  places they cannot be sure of (a value holding a renamed field used whole, a field named by a
  string given to `$lookup`, a step over a renamed field and another, or over one and an object
  the expression builds or a function gives, `$eval`). In
  `jlens-core`, `Expression::sites_with` gives where an expression reads each field
  (`reads::Sites`).
- Template strings, as jsonata-js 2.3.0 reads them: `«Hello {name}!»`, or `<<Hello {name}!>>`.
  Each `{...}` holds an expression, whose value joins the text as `&` joins it; templates nest,
  their text takes the escapes of a string literal and `\{`, `\}`, `\<`, `\>`, `\«`, `\»`, and the
  new codes `S0107` (a template not closed) and `S0108` (a `}` not escaped in its text) report
  their errors. The syntax tree has a new `NodeKind::Template`. The language service completes,
  hovers and checks inside their expressions, and the VS Code grammar colours them. jlens now
  passes 1,970 of the suite's 1,972 cases.

### Changed

- `jlens_core::ast::NodeKind` has a new variant, `Template`: a `match` on it with no wildcard arm
  needs one more arm.
- A regular expression literal is compiled once per compiled expression, shared by its
  evaluations and their threads, where each evaluation compiled it again and looked it up by a
  copy of its text each time it was met; on the M1, a `$contains` filter with a regex is 15%
  faster. `$toMillis` without a picture and `$parseInteger` with a picture of words no longer
  compile a pattern of their own on each call: 92% and 35% faster.
- The workflows pin every action by commit SHA, with its version in a comment that Dependabot
  moves with it, so that a tag moved upstream changes nothing that runs here. A newer push to a
  pull request cancels its CI run in progress; runs on `main` are never cancelled, as the release
  workflow asks for the run of the tagged commit.
- The release workflow drafts the GitHub release once the libraries (crates.io, `jlens-wasm`,
  PyPI, Maven Central's deployment) and the binaries are uploaded, without waiting for the CLI's
  npm packages, the container image or the VS Code extension: one of those failing no longer
  holds the draft, nor Homebrew and Scoop, which follow it.
- `cargo xtask` fails with its usage on an unknown command, or none, where it exited 0;
  `cargo xtask help` prints the usage.
- The WebAssembly guide says how to serve the module: the `'wasm-unsafe-eval'` that a
  Content-Security-Policy needs, what fails without it and the error each browser gives, and how
  to send it small (brotli, 496 KiB against 673 KiB with gzip; `application/wasm`; `jlens.js`
  with the `.wasm` beside it rather than `jlens.global.js`). Its sizes were those of 0.27.
- A JSON Schema `enum` or `const` with no `type` gives the types of its values, as it did only in
  a branch of `anyOf` or `oneOf`: `{"enum": ["open", "closed"]}` is a string where it was of
  unknown type, so the diagnostics that need a type (`W0207` to `W0215`), completion, hover,
  `uses` and `fields` now see it.

### Fixed

- Language service: hover and `W0201` give the range of a field's name as it is written, with
  its backquotes or quotes. Hover left out the backquotes, and both cut a name written as a
  string short of its closing quote, so that the range could end inside a character
  (`` `café` `` gave bytes `0..5`); the LSP server and the packages, which count UTF-16 code
  units, were not affected.
- Schema paths (`shape_at`, overrides, a context path): a backquote that opens or closes no name
  (`` a` ``) and a dot with no name before it (`..a`, `a..b`, `a.`) make the path malformed.
  The backquotes were dropped and the empty names skipped, so `` a` `` and `..a` read `a`.
- JSON Schema: `required` is read wherever it is written. A field that one branch of `allOf`
  requires was optional when another branch listed it too, and so was a field that a `$ref`
  required when `properties` beside it listed it again, which also replaced what the `$ref` said
  of it; a `required` with no `properties` beside it (in a branch of `allOf`, beside a `$ref`, in
  a branch of `anyOf` or `oneOf`) was not read. A field that is required and listed nowhere is now
  a field of unknown shape, where it was warned about with `W0201`.
- JSON Schema: a tuple closed by `"items": false` (or `additionalItems`, `unevaluatedItems`) was
  written back with its items as the rest, which opens it to more items; it is now written with
  `"items": false`. `maxItems` is read, as `Shape::max_items`, at a tuple or not.
- `jlens-regress` 0.35.2: the `utf16` feature no longer slows the searches of `&str` in the same
  build, which tried every position of the text: up to 128 times slower on a literal that does
  not occur, 2 to 12 times on a pattern that begins with one. They find where a match can start
  again, and UTF-16 and UCS-2 searches now find it by code units, 48 to 90 % faster with a
  literal or a small class first, from upstream's commits `542243a`, `3e43472`, `c57833c` and
  `851f87b`; a literal gives its bytes to the search of `&str` under the feature, which
  upstream's code does not. jlens builds the crate without the feature: nothing changes there.
- Language service: a field name that begins with `«` is written between backquotes, by
  completion, `rename` and the paths of `uses` and `fields`, as it would otherwise open a
  template string; found by fuzzing.
- A string literal's escapes are read as jsonata-js 2.3.0 reads them: a `\` at the end of the
  expression is `S0103`, where it was `S0101`, and `\u` with fewer than four hex digits there is
  `S0104`.
- Python package: reading the input calls no method of its values, which a subclass may define
  and which ran while their list or dictionary was locked. The read of an `int` subclass beyond
  64 bits called the class's own `__float__`, and that of a `str` subclass with a lone surrogate
  its own `encode`: code there that changed the container made the read fail with `U1004`, or
  panic in a dictionary. Such an `int` now becomes the float of its value.
- The size limits stop a result while it is built, not once it is whole: `$replace` (a long
  replacement, or many `$0`s, for each match), `$split`, `$match`, `$pad` and `$fromMillis` built
  up to hundreds of times the limit before failing with `U1001`, and `$join`'s check could
  overflow on WebAssembly. A filter whose predicate gives a position many times
  (`[0..9][($i := $; [1..20].$i)]`) was not limited at all, and now fails with `U1001` past
  `max_array_length`.
- Java package, under threads and failures:
  - A thread that found a `Document` last no longer keeps the other threads from dropping
    their conversions of it once it is closed, nor its text from being freed, while it stays
    idle, as a pool's thread may.
  - `Bindings` closed during an evaluation serve it until it returns, where its host functions
    then failed with `IllegalStateException`.
  - No call into the C API holds the garbage collector off: the calls that read a reply, which
    may free a large one, or drop the conversions of a closed document, were critical
    (`Linker.Option.critical`), and a collection on another thread waited for them.
  - A reply whose copy fails, such as with `OutOfMemoryError`, is freed all the same.
  - The package's own JSON and `Read`s (making, `toJson`, `equals`, `hashCode`, `toString`)
    nest 1,000 levels deep on a thread of 128 KiB, without recursion. `Read.Fields.toString`
    now prints the read's JSON form.
  - `Options` used only once, such as a `now` per call, no longer fill the native options kept
    for good: past 64, those not used again are let go, so that options used again stay native,
    where every one past the first 64 made and freed its native object at each evaluation.

## [0.36.0]

What adoption asks. jlens follows jsonata-js 2.3.0, released during the plan, and takes the
fixes of its main branch that went into it: the date/time pictures rewritten, `$formatNumber`
from the shortest decimal digits, transforms that stay inside their copy, a step after a
group-by. It passes 1,901 of the 1,972 cases of 2.3.0's suite; the others are 2.3.0's template
strings, which jlens does not have yet, and two documented differences. No date/time or number
picture runs past an evaluation's timeout any more, and JSON text is read 1,000 levels deep.
`W0215` says which case it is and writes the rewrite. A Java `Document` needs its text's memory
once while it is made, and the Java guide says what a document costs a pool of threads.
`jlens-regress` has a version of its own, 0.35.1, with searches of UTF-16 text that an interrupt
stops. Releases now have a cadence and their channels two tiers.

### Added

- `jlens-regress` 0.35.1: searches of UTF-16 and UCS-2 text that stop when their interrupt says
  so, `find_from_utf16_interruptible` and `find_from_ucs2_interruptible`, with the `utf16`
  feature. They search as `find_from_utf16(text, start).next()` and
  `find_from_ucs2(text, start).next()` do, as `find_from_interruptible` does for `&str`, so a
  crate that searches UTF-16 text can bound a pattern that backtracks catastrophically. jlens
  does not use them.
- `jlens-regress` 0.35.1 also takes the 20 commits `regress` made after `95c0404`, up to
  `371ab39` (2026-11-22), each in a commit of its own, as its README lists them. A lazy loop of
  one character, such as `.*?`, tries one more character at each retry, where it first read as
  far as it could: `<.*?>` no longer reads to the end of the line at each attempt. A quantifier
  whose maximum overflows is unbounded, and a pattern too large for the bytecode fails to
  compile instead of panicking. Instructions and backtracking entries take 16 bytes. Each retry
  of a lazy loop counts toward the interrupt. On the M1, the engine's benchmark is unchanged
  overall: compiling a pattern is up to 6 % faster, a lookbehind 4 %, and `(\w+)\s+\1`, a
  backreference that never matches, 10 % slower (13 % with an interrupt), from the commits
  that let entries shrink; through jlens, the two regular expressions of its benchmark are 3 to
  5 % slower, outside the engine's search. Under the `pattern` feature, which needs a nightly compiler,
  `str::rfind`, `str::rsplit` and the other searches from the end no longer take a `&Regex`; the
  README now says that this feature, which follows the nightly standard library, is outside the
  crate's semantic versioning, so the change is a patch.

### Changed

- jlens follows jsonata-js 2.3.0, released on 2026-11-26, in place of 2.2.2. 2.3.0 ships the
  fixes that 0.35 and this release took from its main branch, so the compatibility notes no
  longer list them apart. Two differences stay: template strings (`«...»`), which jlens does not
  have yet, and a `$clone` bound at the top level of an expression, outside any block, which a
  transform in 2.3.0 still copies with. Two other rows are gone, as 2.3.0 gives jlens's result:
  `$formatNumber` with irregular grouping (`'#,##,##0'`), and the `next` of a match called more
  than once. The differential test runs against 2.3.0, without its rules for the fixes after
  2.2.2, and 20,000 cases agree; `benches/compare` and the VS Code extension's grammar test use
  2.3.0. Its fix of the advisory GHSA-3x2j-862j-x779, a function as a transform's update value,
  was already jlens's behaviour (`T2011`), now with a test.
- `W0215` tells an operand that is always an array from one that may be several values, and
  writes the fix. `tags = 'a'`, with `tags` an array, gets "The left side of = is an array, which
  never equals one value", as it is false for every document, where `items.qty = 2`, true for an
  order of one item, still "may be several values". For `=` and `!=` the hint is the expression
  written with `in`, the sides swapped where the array is on the left: `'a' in tags`, and for
  `!=` a form that keeps its answer where a side is undefined,
  `$exists(items.qty) and $not(2 in items.qty)`. The hint said "write `in`", which taken to the
  letter gave `tags in 'a'`. The code and severity are the same; the message template has a
  `reason` detail in place of `cause`.
- A Java `Document` needs its text's memory once instead of twice while it is made: the C API
  takes the native buffer the package copied the text into for the document's text
  (`jlens_document_take`), where `jlens_document_new` copied it again. With a document of 16 MB,
  the native peak of making and evaluating one falls from 150 to 133 MB, and from 56 to 49 MB
  for one cut to the fields an expression reads.
- `jlens-regress` has a version of its own, raised only when the crate changes (ADR 0020's
  amendment): a jlens release that changes nothing in it publishes no version of it, where each
  release published one with jlens's number. Its first such version is 0.35.1. `cargo xtask
  regress-version`, in CI and in the release workflow, fails when crates.io has its version with
  other contents.
- Releases have a cadence and their channels two tiers (`CONTRIBUTING.md`): a minor every two
  or three weeks, and patches in between only for fixes. The libraries on crates.io, npm
  (`jlens-wasm`), PyPI and Maven Central come first: a release is done when the four serve it.
  The tools follow it, and one that fails does not hold it: the binaries, `jlens-cli` on npm,
  the image on ghcr.io, Homebrew, Scoop, the VS Code extension and the site.

### Fixed

- `$formatInteger` in decimal digits writes a number from 1e21 in digits, as jsonata-js's main
  does since pull request #864, ahead of its release: `$formatInteger(1e21, '#,##0')` is
  "1,000,000,000,000,000,000,000", where it was "1e,+21", JavaScript's exponent notation through
  the picture. The digits are those of JavaScript's `String`, followed by zeros, as below 1e21.
- `$formatNumber` writes the decimal with the fewest digits that converts back to the number, as
  XPath F&O 3.1 §4.7.5 says and jsonata-js's main does since pull request #868, rounded half to
  even on those digits: `$formatNumber(1.1, '0.00000000000000000000')` is
  "1.10000000000000000000", where jlens wrote the exact binary value, "1.10000000000000008882",
  as jsonata-js 2.2.2 does. With an exponent picture, the mantissa stays below 10^N:
  `$formatNumber(10, '0.0e0')` is "1.0e1", not "10.0e0". `$formatInteger` writes the same
  digits. A number that `%` or `‰` scales past the largest double is the `infinity` option, and
  the options `infinity` and `NaN` are read. The number formatting case of the benchmark is 25%
  faster.
- An empty `minus-sign` option of `$formatNumber` writes no sign, as in jsonata-js:
  `$formatNumber(-5, '0', {'minus-sign': ''})` is "5", where jlens wrote "-5".
- `$split` and `$replace` with a missing separator or pattern give nothing whatever the limit,
  as jsonata-js 2.3.0 does (its pull request #831): a negative limit failed with `D3020` or
  `D3011`, as in 2.2.2, which read the limit first.
- A step after a group-by follows jsonata-js's pull request #838 as its main branch merged it:
  the grouped path is read as if it were in parentheses, so a `[]` in it no longer keeps the
  result of the step after it in an array (`items[]{k: v}.x` is `1`, not `[1]`), and in an array
  context it groups each item, as a block does (`orders{c: lines{p: $sum(q)}.w}` groups the lines
  of each order, where 0.35 grouped those of all the orders once).
- `$toMillis` reads two digits of minutes after the colon of a `[Z0]` or `[Z01]` offset, as
  jsonata-js's main does since pull request #856, so a component can follow them:
  `$toMillis('2020-01-02 11:00 -03:3012', '[Y0001]-[M01]-[D01] [H01]:[m01] [Z01][s01]')` reads
  -03:30 and 12 seconds, and `-3:3` matches no offset.
- A regular expression can start a block, an array constructor, an object constructor or a
  transform, or follow a prefix `-`, as in jsonata-js's main since pull request #860:
  `$match('xaby', (/ab/))` and `$count([/a/, /b/])` parse, where they failed with `S0211`, the
  `/` read as a division. A division after a value is still one (`(4/2)`). The suite's
  `regex/case041` and `case042` pass. Main's template strings, in the same pull request, are not
  taken.
- The result type of a path that starts with an array the expression builds, such as a variable
  bound to an array constructor, includes an array: `($p := ['a', 'b']; $p.($length($)))` is
  typed as a number or an array, where it was typed as a number, which its result `[1, 1]`
  contradicts. Found by a case of the new suite.
- The date/time pictures follow jsonata-js's pull request #869, which its main merged after
  2.2.2. `$toMillis` matches a picture with no regular expression, in time linear in the
  timestamp's length times the picture's parts, so a picture whose parts match the same
  characters (`'[f1][f1]…'`, jsonata-js#833) no longer backtracks until the timeout; a timestamp
  too short for its picture, or one whose length times the parts passes a million, gives no
  date. Simple pictures parse two to three times faster. A width modifier above 100 is `D3142`
  (`$fromMillis(0, '[f,150000000]')` took a minute and 4 GB to fail), roman numerals above ten
  million are written in decimal digits, `$parseInteger` removes any regular grouping separator
  (`'1.234.567'` with `'#.##0'` is 1234567, not 1), a picture in another digit family reads the
  digits of that family and leaves other characters (`'2018'` with `[Y١]`), two numbers with no
  literal between them get a fixed width only where the second is in digits (`'2018XI'` with
  `[Y][MI]`), and `[P]` reads only am and pm. jlens's own bugs in the same code are fixed too: a
  month or day name in another case than its title case gave January, an unknown `[P]` word was
  ignored, a width that is no positive number (`[Y,1--2]`) or a character outside a digit
  family gave NaN, and `[Z0101][s01]` misread `+053012`. Names, `am`, `pm` and roman numerals
  are read in any case, as jsonata-js's open pull request #875 reads names. The suite is
  vendored from main's `1ab3eec`.
- Transforms and `**` as jsonata-js's main reads them since pull requests #870, #871 and #873. A
  transform whose location reaches outside its copy, or matches a function, fails with the new
  `D1014` before it updates anything: `$ ~> | $$.foo | {'x': 1} |` changed the copy, where 2.2.2
  changes the input. A location that is a path of names, `$`, `*` or `**`, filters allowed, reads
  only the copy and is not checked. A transform copies with the built-in `$clone` or a host's,
  never one the expression binds, so no transform changes its input, and `Document`'s exception
  to that is gone; main still takes a `$clone` bound at the top level outside any block
  (`compatibility.md`). `**` gives no functions, as `*` does: `$count({'a': {'f': $sum, 'b':
  2}}.**)` is 3, not 4.
- A call that takes the context (`$string()`, `$not()`), in tail position of a lambda that a
  built-in function calls back, takes the context jsonata-js gives it: null, unless the lambda
  was an argument of a tail call or bound by a partial application, which pass it as it is, and
  it then takes the input it was made in. On the input 1,
  `$map([5], function($e){ $map([7], function($f){ $string() }) })` is `["1"]`, where jlens
  gave `["null"]`. `~>` applies a function with null, where it passed nothing:
  `5 ~> function($x){ $not() }` is `true`.
- JSON text is read up to 1,000 levels of arrays and objects, the limit of every other value,
  where `serde_json` stopped at 128: `Document::parse` and `parse_cut`, every package that
  evaluates JSON text, and the CLI's input, bindings and `--filter`. Deeper text fails as
  invalid JSON with no stack overflow, 100,000 levels included; `parse_cut` still checks the
  fields it skips as syntax alone, at any depth.
- `$formatNumber` with a long grouped picture takes linear time: `'0,'` 64,000 times took 3.3 s,
  past a 200 ms timeout, and now a few milliseconds.
- `S0302` from the regex engine, for invalid flags or an invalid pattern, reads
  `Invalid regular expression: /a/uv: the flags 'u' and 'v' cannot be given together`, where it
  read the lexer's "No terminating / in regular expression"; the error has the flags in `flags`.
- A host variable named as the place the transforms keep the host's `$clone`, or an expression
  that binds that name with a NUL character in it, no longer replaces the `$clone` a transform
  copies with.

### Documentation

- The official suite is vendored from jsonata-js 2.3.0, with the cases of the fixes made after
  2.2.2, which jlens passes, and of #860, template strings (`«...»`), a feature jlens does not
  have yet, whose cases fail and are not in the baseline.
- The Java guide says what a document costs: its conversion and its text, in native memory, which
  counts against a container's limit and not against the Java heap, once per thread that makes
  documents and once more per thread that evaluates a shared one.

## [0.35.0]

The choices of 0.34 reviewed. The expected result type and the path of the context are named
`resultType` and `contextPath` everywhere, and the WebAssembly `LanguageService` takes one object
of options: both break 0.34's forms, with no alias, and the migration notes below give each
change. The items of a tuple are typed by their position, and the load of a schema tells the
tuples that leave the items after them open. The Java package evaluates with documents as
variables, so that two documents received as JSON text, such as two versions of a record, are
compared with neither made into Java objects. jlens gives three results that jsonata-js 2.2.2
gets wrong as its main branch, or a pull request approved for it, fixes them, ahead of its next
release; the official suite now holds 1,736 cases. An evaluation with an array or an object as a
variable is about 15 ns faster in every package.

### Added

- The items of a tuple are typed by their position. A literal index inside a tuple
  (`prefixItems`, or `items` as an array until draft-07) has the type of that position,
  whether other items may follow the tuple or not: with `point` a tuple of two numbers,
  `point[1]` is a number, `point[1] > "a"` gets `W0208`, and completion and hover after
  `entry[1].` follow the second item. 0.34 left the items of a tuple that any item may follow
  unknown, so nothing was warned about there. An index from the end, one past the tuple or a
  computed one has the type of every item, as before. `Shape::prefix_items` holds the
  positions, `prefixItems` in the JSON form of a shape and in what `to_json_schema` writes,
  and an override at `point[]` sets each position too.
- The load of a JSON Schema tells the tuples that say nothing of the items after them: a
  tuple with no `items` after `prefixItems`, no `additionalItems`, no `unevaluatedItems` and
  no `maxItems` that keeps the array to it. JSON Schema allows any item after such a tuple, so
  its items are checked only at a literal index inside it, which may be less than its author
  meant. The report lists each with the place of its schema (`LoadReport::open_tuples`,
  `OpenTuple`), apart from the keywords not read, as the tuple is read. The JSON form of every
  package has them as `openTuples`; Java has `Schema.openTuples()` and `OpenTuple`; the CLI
  and the language server name them in one warning for each schema, which does not change the
  exit code. `false` for the rest or `maxItems` closes a tuple, and `true` for the rest says
  that it is open on purpose: neither is listed. `LoadReport::is_empty` is `false` for a
  report with such a tuple.
- Java: an evaluation takes documents as variables, as `evaluate_document_with` does in Rust
  since 0.21. `expression.evaluate(input, Map.of("before", before))`, and `evaluateJson` with
  the same arguments, bind each `Document` to its name, with or without bindings and options
  after them; the input may be `null`, and the expression then runs on its variables alone. A
  document bound to a variable is read where it is: it is not copied, no Java objects are
  built from it, and no evaluation converts it, where a variable of `Bindings` is converted at
  each evaluation as far as the expression reads it. An application that receives two
  documents as JSON text, such as two versions of a record, or a record and a table it refers
  to, compares them with neither made into Java objects, and each may keep only the fields
  that `reads().bindings()` gives for its name. A document takes the place of a variable or a
  host function of the same name in the bindings, for that evaluation.

### Changed

- The expected result type and the path of the context are named `resultType` and
  `contextPath` everywhere, in place of 0.34's `result` and `context`, which mean other things
  elsewhere: `result` is the value a case of `jlens test` expects and the value in the CLI's
  JSON output, and the context of JSONata is a value, not a path. The old names are removed
  with no deprecated alias. See the migration notes below.
- WebAssembly: the constructor of `LanguageService` takes one object of options, `{schema,
  variables, functions, sources, resultType, contextPath}`, each optional, in place of five
  positional arguments, of which the first four were often `null`. A call in the old form
  throws a `TypeError` instead of being misread: a JSON Schema in place of the options, as its
  keywords are not options, or more than one argument. `ServiceOptions` declares the object.
- Three results that jsonata-js 2.2.2 gets wrong are now the ones jsonata-js fixed after it,
  ahead of its next release (see "Fixed in jsonata-js after 2.2.2" in the compatibility
  notes). A predicate after a computed index that selects an array reads the items of that
  array, as after a literal index: `$arr[$i][$j]` is an item, where it was nothing (jsonata-js
  pull request #861). An array constructor as a step of a path that binds `@`, `#` or a parent
  gives one array for each tuple, where its arrays were flattened: `orders#$i.[items.sku]` is
  `[["p", "q"], [], ["r"]]` (#841). And a step after a group-by reads the object it builds, as
  the group-by ends its path: `items{k: $sum(v)}.x` is the sum, where it was `{}` (#838,
  approved and not merged). The diagnostics type `$arr[$i][0]` as an item or an array, and as
  an item where `$i` is known to be a number. The official suite is vendored from jsonata-js's
  main branch at `6d9d829`, with 46 cases more; `cargo xtask differential --jsonata-js
  <checkout>` runs the cases in a checkout of jsonata-js, such as its main branch.

### Migration from 0.34

| Where | 0.34 | 0.35 |
|---|---|---|
| `jlens.json`, and the language server's initialization options | `"result"`, `"context"` | `"resultType"`, `"contextPath"` |
| `jlens check`, `jlens schema result` | `--result`, `--context` | `--result-type`, `--context-path` |
| WebAssembly, the constructor of `LanguageService` | `new LanguageService(schema, variables, functions, sources, {result, context})` | `new LanguageService({schema, variables, functions, sources, resultType, contextPath})` |
| Java, `LanguageService.Builder` | `result(types...)`, `context(path)` | `resultType(types...)`, `contextPath(path)` |
| Rust, `jlens_schema::LanguageService` | `with_context`, `expected_result` | `with_context_path`, `expected_result_type` (`with_result_type` is unchanged) |
| Rust, `jlens_lsp::config::Settings` | the fields `result`, `context` | `result_type`, `context_path` |

An old setting in `jlens.json` fails the configuration with a message that names the new one,
as a misspelt setting does, and an old flag fails with exit code 2 and the new flag's name. The
WebAssembly constructor throws a `TypeError` for an old name, as for any option it does not
have, and for a call with positional arguments: `new LanguageService(schema)` becomes `new
LanguageService({ schema })`, and each argument after it a member of the same object.

### Fixed

- An index after an index reads an item of the item the first one took: with `rows` an array
  of arrays of numbers, `rows[0][1]` is a number, where the diagnostics took it for an array
  and warned that `rows[0][1] + 1` may be several values (`W0215`).
- `[]` before a filter outside a path types the result as the array it keeps: `1[][0]` is
  `[1]`, so `1[][0] + 1`, which fails with `T2001`, is warned about as `[1] + 1` is. The
  diagnostics took it for a number since before 0.34.
- An evaluation with a variable that holds an array or an object, bound in `Bindings` or to a
  document, is about 15 ns faster, in every package: the variables of the evaluation's first
  frame no longer go on the list of frames that may be part of a cycle, as a value of the
  input holds no frame.

## [0.34.0]

The types the diagnostics know. The diagnostics check the operands of operators, so that
`total > 1000` with `total` a string is warned about before it fails, and know whether a value
may be undefined or several values. An application declares the type an expression's result
must have, as the conditions of a rules engine must give a boolean, and the language service
tells a result that is never, or not always, of that type, at the operand that makes it so;
the expression may also be the body of a step, with an item as its context. The typing follows
the parent operator, the objects of a schema open to other fields, `anyOf` and `oneOf` as one
branch or another, and more of JSON Schema, and the load reports the keywords it leaves unread.
The result type and the context reach `jlens.json`, the CLI, the language server and the VS Code
extension, and the WebAssembly and Java packages. The diagnostics are faster than 0.33.0's, as
they run at each keystroke. Two date fixes of `$fromMillis` and `$toMillis` follow jsonata-js's
pull requests #855 and #856.

### Added

- The diagnostics check the operands of operators, where their types are known: `total > 1000`
  with `total` a string gets `W0208` (`T2009` when it runs), a side of an order comparison with
  no order `W0207` (`T2010`), a side of arithmetic that is not a number `W0209` (`T2001`,
  `T2002`) or of a negation `W0211` (`D1002`), and `active = true` with `active` a string `W0210`, as it is always false. An absent
  field passes, as for `W0205`.
- `W0215` for an operand that may be several values: `items.qty > 1` is true for an order of one
  item and fails with `T2010` for two, and `items.qty = 2` is false for two. The warning names
  the step that makes the sequence and says what to write instead (an aggregate such as `$max`
  or `$sum`, a filter, `in`). A field that holds an array is an array even of one item:
  `tags > 'a'` fails and `tags = 'a'` is false. A number filter, `items[0].qty`, keeps one item.
- The type an expression's result must have, declared to the language service
  (`LanguageService::with_result_type`), as the conditions of a rules engine must give a
  boolean. A result that is never of that type gets `W0212`, one that may be of another type
  `W0213`, and one that may be undefined `W0214`, at the operand that makes it so:
  `$contains(notes, 'urgent')` with `notes` optional, a filter that may keep nothing, a step
  over an array that may be empty. `LanguageService::result_type` gives what the typing knows of
  a result as a value (`ResultType`), and `ResultType::check` compares it with a list of types.
  The typing now tells a path over several items, which gives one value or an array, from an
  array, and knows the result types of built-in functions from their signatures.
- `minItems` in a schema: an array with at least one item is never empty, so a path over it
  gives a value. Inference writes `minItems: 1` for an array no sample had empty, marked with
  `x-jlens-min-items-inferred`.
- The parent operator in the typing: `items.%.` completes the fields of the parent (the order,
  for an item of `items`), and a field under `%` that the parent lacks gets `W0201`. Where the
  parent is not known, as for a step inside parentheses (`customer.(login).%`), nothing is
  warned.
- An expression that is the body of a step, as a rule on each item of an order is:
  `LanguageService::with_context("items[]")` completes and checks the text with an item as its
  context, at the offsets of the text, and `%` is the order, where alone it fails with `S0217`.
  `jlens_core::parse_recover_as_body` parses such a body, and `Slot::enclosing` tells which step
  a `%` refers to.
- Objects open to other fields: an object with `additionalProperties` other than `false`, with
  `patternProperties`, or with no field listed at all, such as `{"type": "object"}`, gets no
  `W0201` for a field it does not list, and `additionalProperties`, or the pattern a name
  matches, gives such a field its type: `totals.usd > 'a'` gets `W0208` when
  `additionalProperties` is `{"type": "number"}`. An object with `properties` alone is warned
  about as before. `Shape::other_fields` holds them, and the JSON Schema export writes them
  back.
- More of JSON Schema read, so that no field or type a schema allows is warned about: the
  fields of `then` and `else` (beside `if`), of `dependentSchemas` and of the schemas of
  draft-07's `dependencies`, each optional, at any depth; `prefixItems` with `items` after it,
  draft-07's `additionalItems`, and `unevaluatedItems`; `unevaluatedProperties` as
  `additionalProperties`; OpenAPI's `nullable`, which adds `null`. Keywords that only narrow
  what a place may hold, such as `not` or `maxLength`, are left out, as they cannot cause such
  a warning; the schema guide lists them.
- The load's report lists the keywords it did not read whose places it leaves unknown:
  `$dynamicRef`, `$recursiveRef`, and a `type` that names no JSON type (`"int"`), each with the
  place of its schema (`LoadReport::unread`, `UnreadKeyword`). The JSON form of every package
  has it as `unread`; Java has `Schema.unread()` and `UnreadKeyword`; the CLI and the language
  server warn about each.
- The expected result type and the context in `jlens.json`, for the language server, the VS Code
  extension and `jlens check`: `"result": "boolean"` (or an array of types) and `"context":
  "items[]"` for the files of a pattern; `jlens check --result` and `--context` replace them.
  `jlens schema result` prints the result's type as JSON, with `check` where a type is
  expected; `LanguageService::expected_result` gives the declared types.
- The expected result type and the context in the WebAssembly and Java packages: the fifth
  argument of `LanguageService` in WebAssembly, `{result, context}`, and `result(...)` and
  `context(...)` on the Java builder (`result` and `context` in the C API's declarations).
  `resultType(text)` gives the result's type as `jlens schema result` prints it, with spans in
  UTF-16 offsets: an object in WebAssembly, a `ResultType` record in Java (the C API's
  `jlens_service_result_type`). `JsonType::one_or_more` reads `result` as every end takes it.

### Changed

- `jlens_lsp::config::Settings` has two new public fields, `result` and `context`: a struct
  literal of it needs them, or `..Default::default()`.
- The language service describes a path over several items as one value or an array of them:
  `$sum(items.label)` with `label` a string gets `W0205` for "a string or an array of strings".
- A tuple of draft-07 (`items` as an array) with no `additionalItems`, or `prefixItems` with no
  `items`, allows any item after the first ones: its items are no longer taken as those of
  the tuple alone, but as unknown, unless `maxItems` keeps the array to the tuple.
- `anyOf` and `oneOf` in a JSON Schema are read as one branch or another, where they were merged
  as `allOf` is: a field that one branch requires and another does not may be absent (a result
  that needs it now gets `W0214`), a branch that gives no type (`{}`) leaves the type unknown
  instead of adding nothing (`anyOf: [{"type": "string"}, {}]` no longer warns `c = 1` with
  `W0210`), and an `enum` or a `const` lists the values of every branch, not those of the first.
- The diagnostics are faster, as they run at each keystroke: their fixed part, which copied the
  catalog of built-in functions, is gone (6.5 µs to 0.26 µs for `1` on an Apple M1), a
  condition such as `$count(items) > 2` takes 2.2 µs instead of 9 in 0.33.0, a field of an object
  with `patternProperties` no longer compiles the patterns at each look-up, and the suggestion
  for an unknown field among 2,000 takes 0.15 ms instead of 0.63.

### Fixed

- `$fromMillis` writes fractional seconds as the digits of the fraction, as the picture rules
  give: `[f01]` of 1,033 ms is "03", where it wrote "33", which reads as 330 ms; `[f]` writes up
  to three digits without the zeros at the end. `[f001]` is unchanged. As jsonata-js's pull
  request #855 fixes jsonata-js#853; jsonata-js 2.2.2 still writes "33".
- A negative timezone with minutes is no longer an hour off: `$fromMillis(0, '[H]:[m] [Z]',
  '-0330')` is "20:30 -03:30", where it was "19:30 -04:30", and `$toMillis` reads `-03:30`,
  `-00:30` and `-330` (`[Z001]`) with their sign on the minutes too. As jsonata-js's pull request
  #856 fixes jsonata-js#852; jsonata-js 2.2.2 still has the bug.

## [0.33.0]

Expressions checked again when their schema changes. The Java package reads a JSON Schema and
gives an expression's diagnostics, through the C API. Every package that reads a schema tells
what an expression uses of it, each field with its types, its enumeration and whether it is
required, and compares two such answers, so that an application that keeps expressions learns
which ones a new version of the schema changes, even when they still pass the diagnostics. A
recursive schema loads, and so does one whose `$ref` leads to another document, which the
application gives: jlens never fetches one. The evaluation did not change, and the tables of the
[performance page](docs/src/architecture/performance.md) moved by no more than 3.5%. The
breaking changes are in `jlens-schema` (`Shape::references`, `Schema::definitions`) and
`jlens-lsp` (`config::Made`), under Changed.

### Added

- The Java package checks expressions against a schema
  ([ADR 0023](docs/src/adr/0023-schema-through-the-c-api.md)): `Schema.fromJson` reads a JSON
  Schema, and a `LanguageService`, built of a schema, the variables and the host functions the
  expressions are evaluated with, gives the `diagnostics` of an expression's text as `Diagnostic`
  records, with the codes and messages of the other packages and spans in UTF-16 offsets. Both
  are shared between threads. Completion, hover, signature help and schema inference stay out
  of the Java package.
- `jlens-schema`: `LanguageService::uses` tells what an expression uses of its schema. Given the
  fields the expression reads (`Expression::reads`), it lists each path with what the schema
  says there: its types, its enumeration and whether it is closed, its domain, its format and
  whether it is required; a value read whole (`*`, `**`, `$eval`) comes with every path the
  schema has under it, and a field the schema does not declare is marked unknown. The answer
  (`Uses`) has one JSON form, written in order, which an application keeps beside the expression
  and compares when a new version of the schema arrives. The schema guide has "What an
  expression uses of its schema".
- `jlens-schema`: `Uses::changes` compares two of those answers, that of the schema an
  expression was written against and that of a new version, and gives the paths added, removed
  and changed (`UsesChanges`). A changed path lists each member that changed with its old and
  its new value; types and enumerations are compared as sets, and an enumeration also gives the
  values added and removed. Its JSON form is `{}` when nothing the expression uses changed.
  `Uses::from_json` reads an answer kept as JSON.
- What an expression uses of its schema, and what changed between two schemas, wherever the
  schema is, as the same JSON from each:
  - the CLI: `jlens schema uses` prints an expression's answer, with the schema, variables and
    host functions found as `jlens check` finds them, and `jlens schema changes OLD NEW`
    compares two answers, as text or with `--json`;
  - the WebAssembly package: `LanguageService.uses(reads)` and `usesChanges(old, current)`,
    with the types `Uses`, `Use`, `UsesChanges`, `PathChanges`, `UseChanges`, `Change` and
    `EnumChange`;
  - the Java package: `LanguageService.uses(expression)` returns a `Uses` record, and
    `Uses.changes` a `UsesChanges` record; both read and write the JSON form.
- A host function reads only its arguments in what an expression uses of its schema:
  `$describe(items[0])` uses `items`, where the call of a function the analysis does not know
  reads its context whole, the whole input at the top of an expression. `jlens-schema` has
  `LanguageService::uses_of`, which takes the expression and counts a call to a function
  declared to the service that way; `LanguageService.uses` in the Java package and
  `jlens schema uses` answer with it. In the WebAssembly package, give `uses` the reads of
  `expression.reads(bindings)`.
- The Java package: `Expression.reads(Bindings)` tells what an expression reads when it is
  evaluated with those bindings, a call to one of their host functions reading its arguments
  alone. `reads()` takes such a call as reading its context whole, which the guide did not
  say.
- The Java package: `evaluateJson` and `evaluateFromJson` with bindings that hold host
  functions parse the fields that `reads(bindings)` names, where they parsed the whole input
  whenever the expression called one at its top. Parsing a 23 KB order for
  `$tax(customer.name)` takes 27 µs where it took 69, on an Apple M1.
- A recursive JSON Schema loads ([ADR 0024](docs/src/adr/0024-recursive-schemas.md)): one
  whose `$ref` leads back to itself, as `"$ref": "#"` in a tree, a definition that refers to
  itself or two that refer to each other. It failed with `$ref nesting is too deep` before.
  Completion, hover and the diagnostics follow it as deep as the expression goes, and under a
  value read whole, what an expression uses lists what is under each definition once. In
  `jlens-schema`, such a `$ref` is a reference by name (`Shape::references`) to a definition
  of the schema (`Schema::definitions`), which `Schema::shape_at`, the overrides and
  `Schema::to_json_schema` follow; `Schema::members` gives the shapes one stands for, and
  `LanguageService::with_variable_schema` declares a variable with its schema, definitions
  included. Every package that reads a JSON Schema gains it: the CLI, the language server, the
  WebAssembly package and the Java package.
- A JSON Schema whose `$ref` leads to another document loads
  ([ADR 0025](docs/src/adr/0025-references-to-other-documents.md)). `jlens-schema` has
  `SchemaLoader`, which the application gives the other documents, each with its URI, as jlens
  never fetches one: `SchemaLoader::new().document(uri, &common).load(&order)` returns the
  schema and a `LoadReport`. A `$ref` is resolved against the `$id` of the schema it is in, or
  the URI its document was given with (`load_at`), and its fragment is a JSON Pointer or an
  `$anchor`. One that cannot be followed, to a document that was not given or to a place a
  document does not have, leaves its place unknown: nothing is completed or warned about
  under it, what an expression uses marks it `unknown`, and the report lists it
  (`UnresolvedRef`: its place, its text, the URI it resolves to and the document to give;
  `LoadReport::documents`). The schema guide has "A schema in several documents".
- The documents of a schema and the report of its load, wherever a schema is read, the report
  as the same JSON from each:
  - the CLI and the language server follow a `$ref` to a file, when it is at the same relative
    path from the schema's file as between the two URIs, and never read from the network; a
    variable's schema in `jlens.json` refers to files from the folder of `jlens.json`. Each
    document that was not found, and each `$ref` to a place its document does not have, is a
    `warning:` line on standard error of `jlens check`, `jlens schema uses` and
    `jlens schema complete`, and a message of the language server;
  - the WebAssembly package: `new LanguageService(schema, variables, functions, sources)`
    takes `{ uri, documents }`, and `schemaReport(schema, sources)` gives the report, with the
    types `SchemaSources`, `LoadReport` and `UnresolvedRef`;
  - the Java package: `Schema.loader().uri(…).document(uri, text).load(text)`, and
    `schema.unresolved()`, a list of `UnresolvedRef` records, with `schema.missingDocuments()`;
  - `jlens-schema`: `SchemaLoader::load_asking` asks a function for each document a load
    misses, and for those they refer to;
  - `jlens-lsp`: `config::load_schema` reads a schema file with the files beside it, and
    `config::notes` writes a report for a person.

### Fixed

- A JSON Schema whose definitions each refer several times to the next loads in a time
  bounded by its size. The target of a `$ref` is copied in the place of each one, so such
  definitions doubled the load at each level: 20 levels, 1.9 KB, took 2.2 s, and 30 did not
  end. Past a budget of 16 times the values of the schema (no less than 100,000), the targets
  copied most are kept once as definitions, as the recursive ones are; the same 20 levels load
  in 3 ms.

### Changed

- `Schema::from_json_schema` no longer fails with `cannot resolve $ref`: the place of such a
  `$ref` is unknown, in every package that reads a JSON Schema. A `$ref` inside a schema that
  has its own `$id` is resolved against that `$id`, as JSON Schema 2020-12 says, so its
  pointer starts at that schema, not at the root of the document; and a property named
  `$ref` or `$id` is read as a property.
- `jlens-lsp`: `config::Entry::service` and `config::Settings::service` return a `Made`
  (the service, its problems and the notes of its schemas) where they returned a pair, and
  `Settings::declare` takes the configuration's folder.
- `jlens-schema`: `Shape` has the public field `references` and `Schema` the public field
  `definitions`, so a `Schema` built field by field must give it (`..Schema::default()`). A
  schema nested more than 64 levels without recursion fails with `the schema is nested too
  deep`.
- `jlens-schema`: a path of `Schema::shape_at` and of the overrides takes a field name that
  holds a dot, between backquotes (`` customer.`odd.name` ``), and the empty name as ` `` `.
  Such a path was split at the dot before, and found nothing.

## [0.32.0]

What each node of an expression costs. One comparison of addresses checks the stack, a lambda's
call reuses a frame and a list of arguments, a variable in its body knows which parameter holds
it, a value's tag takes a word, a tuple stream reuses its frames, and `$sum`, `$count` and the
other aggregates read a field of each item without building the array. Against 0.31.0, on an
Apple M1, `recursion` is 35% faster, `names over items` 16 to 39%, the shipping rule 10 to 20%,
`tuples` 16 to 19% and `filter + aggregate` 15 to 26%; the Python and Java packages gain the
same, and in WebAssembly `recursion` is 16 to 18% faster. From this release the tables of the
[performance page](docs/src/architecture/performance.md) are measured on the M1. `jlens-core`
has one breaking change: `Attrs` is made with `Attrs::default()`.

### Changed

- Each node checks the stack with one comparison of addresses: the evaluation keeps the floor of
  the stack it runs on, and goes through `stacker` only below it, where it grows the stack as
  before. A source and a cancellation token take one test together. `recursion` is 11 to 17%
  faster, the shipping rule 2 to 7%.
- A lambda's call, and a block that binds a variable, reuse a frame whose scope has ended
  with nothing holding it, in place of allocating one: `recursion` is another 7 to 13% faster.
- `$sum`, `$average`, `$max`, `$min` and `$count` of a field of each item (`$sum(items.price)`),
  and `$count` of the items whose field is or is not a string (`$count(items[type = "x"])`),
  read the items without building the array the function would be given. The results, the
  errors and the steps counted are those of the general path, which still runs where a value
  is not a number, an item is an array, or `$sum` names another function.
- A variable read in a lambda's body knows, from the compiled expression, which parameter holds
  it, or that none does: in a call of that lambda it takes the argument at that place, or looks
  further up, without comparing its name with the parameters'. Any other frame, and a partial
  application, look the name up as before. `recursion` is another 5 to 6% faster.
- A value's tag takes a word instead of a byte, so that a value built in parts and copied whole
  no longer waits for its stores to reach the cache before it is read again. The value keeps
  its size. On the Ryzen and the M1, `recursion` is another 5 to 9% faster, the shipping rule 6
  to 16%, `filter + aggregate` and `group-by` 5 to 17%.
- A lambda's call takes the list of arguments that a call before it gave back, in place of
  allocating one, and on WebAssembly the evaluation of each node is inlined into its caller.
  In WebAssembly, `recursion` is 13 to 16% faster and the shipping rule 3 to 7%; natively,
  `recursion` is another 4 to 6% faster on the M1.
- A tuple step, a filter, a sort's key and a group-by give each tuple's frame back when the
  tuple is done, for the next one to take: `tuples` makes 539 allocations where it made 1,243
  and is 10 to 13% faster, a sort in a tuple stream 14 to 18%, `$map` over objects 7 to 17%.
- A position bound right after an order-by that follows a tuple step (`items#$i^(price)#$j`) is
  the item's place in the sorted order, as in `items^(price)#$j`. jsonata-js never binds it
  there, and jlens copied that without listing it; the difference is now a row of the
  [compatibility page](docs/src/language/compatibility.md), whose rows for an order-by in a
  tuple stream, a group-by that pushes into an empty array and the left side of `?:` name the
  cases the differential tests found.
- `jlens-core`: `Attrs` has a private field, so it is made with `Attrs::default()` and no longer
  with a struct expression.

### Fixed

- A transform whose update stores a function into its copy
  (`x ~> | $ | {'g': function(){1}} |`) no longer keeps the copy's memory after the evaluation:
  the function held the copy, which held the function. The fields of such an object are
  cleared when the evaluation ends, after the result is written.
- `Expression::reads` leaves out no binding that an assignment of the same name hides after it
  is read: in `$x := $x` the right side reads the binding `x`, which the result now lists whole.
  Evaluations were not affected: against a `Document`, an expression whose analysis gives up
  converts every binding.
- Against a `Document`, an argument past the parameters of `$append`, `$reverse` or `$shuffle`
  is converted whole, so that its `T0410` gives it as its `value`, as `evaluate` does. It was
  cut to what the rest of the expression read, and the error had no `value`.

### Documentation

- A page of the book for applications that call jsonata-js today,
  [Coming from jsonata-js](docs/src/getting-started/from-jsonata-js.md): the API of both side by
  side, what to check, and what jlens adds. The README shows an explanation and how to install
  each package.
- The tables of the [performance page](docs/src/architecture/performance.md) are measured on an
  Apple M1, which 0.31 found quieter than the Ryzen; x86_64 keeps a comparison with the release
  before, in the release's notes
  ([`perf-0.32.md`](docs/notes/perf-0.32.md)).
- The `Cargo.toml` snippets of the installation page and of the crate guide name the current
  version; they still said 0.15 and 0.2.

## [0.31.0]

A small map for objects. Every object, tuple and `$match` result keeps its fields in a vector,
searched in order, with an index only past 8 fields, in place of a hash table; two objects are
compared field by field; and an object constructor makes its literal keys and strings once for
each evaluation. `object constructor` is 7 to 25% faster, `transform` 6 to 15%, `tuples` 7 to 14%
and `distinct items` 5 to 21%, and the Python and Java packages follow. Nothing public changes.

### Changed

- Objects keep their fields in a private map of `jlens-core`'s own in place of `IndexMap`: a
  vector in insertion order, searched by length and then text, with an index of positions only past 8
  fields ([ADR 0022](docs/src/adr/0022-small-map.md)). Each object, tuple and `$match` result
  takes one allocation fewer, and a tuple step copies the tuple it extends with room for the
  fields it adds: `tuples` is 7 to 14% faster, `distinct items` up to 21% with a converted input.
- `=`, `!=` and `$distinct` compare two objects field by field while their keys match, and look
  a key up only from the first pair that differs: `$distinct` over 200 objects of 12 fields, each
  twice, is 44% faster against a `Document`.
- An object constructor makes its literal keys and literal string values once for each
  evaluation, not once for each object: `items.{'code': code, 'kind': 'item'}` allocates 2 times
  for each object instead of 6, and `object constructor` is 21% faster on the system heap.

### Fixed

- `Expression::reads` reads the arguments of `$merge` whole, since its `T0412` gives the whole
  argument as its `value`: against a `Document`, a binding cut by it showed an object's fields as
  `{}` there, in `($y := $merge($x); 1)`. The error code was right.

### Documentation

- The performance page gives the native table on an Apple M1 beside the Ryzen's, and the
  reference, the fastest engine and jlens on the M1 for each platform.

## [0.30.0]

Value requests with their context. A value request names the fields compared beside the value in
the same predicate, so that a domain can depend on another (group → subgroup), says whether the
value is an element of `in [...]`, and lists the literals that array already holds. The web editor
gains an "Open domains" example that uses them, and a schema override's `type` takes one type
name as well as a list.

### Added

- The web editor's "Open domains" example: fields name an open domain (customers, countries,
  products, category groups and subgroups), and the expression compares each with literals, so
  that typing a quote completes the values the application provides. The subgroups depend on the
  group compared beside them, which `domains.js` reads from the request's conditions.
- A value request carries its conditions, for a domain whose values depend on another value
  (group → subgroup, country → state): `ValueRequest::conditions` lists the fields compared with
  literals by `=` or `in` and joined to the value by `and`, in the same predicate, read from the
  unfinished expression; `ValueRequest::in_array` says whether the value is an element of
  `in [...]`, where several may be inserted, and `ValueRequest::listed` the literals that array
  already holds, not to offer again. Wasm: `conditions` (`ValueCondition[]`), `inArray` and
  `listed`. The web editor leaves the listed values out of a domain's completions.

### Changed

- A schema override's `type` takes one type name, `"type": "integer"`, as well as a list, as JSON
  Schema does and as the inferred schema writes it; a single name was rejected ("expected a
  sequence"). The Wasm API's `SchemaOverride.type` is `JsonType | JsonType[]`.

## [0.29.0]

Values in the language service. It completes the values of an `enum` or `const` on the right of
`=`, `!=` and `in`, warns about a literal outside a declared one (`W0206`), and lets the
application provide the values of an open domain that only it can fetch. The web editor gains a
schema overrides panel, which warns about override paths the samples lack, and
`jlens_core::Offsets` makes public the conversion between byte and UTF-16 offsets.

### Added

- The language service completes values: on the right of `=`, `!=` and `in`, a new completion
  kind, `value`, offers the values of the left-hand side's `enum` or `const` (declared, set in the
  overrides or inferred), inserted as JSONata literals. Inside quotes, `type = "ap`, the whole
  literal is replaced. The language server reports them as enum members and completes on a
  quote; the Wasm API's `CompletionKind` gains `"value"`, and the web editor opens the list after
  `=` and on a quote.
- `W0206`: the language service, `jlens check` and the editors warn about a literal compared
  with `=`, `!=` or `in` that is outside the left-hand side's declared `enum` or `const`, with the
  nearest string value as a suggestion. `Shape::enumeration_inferred`, written to JSON Schema as
  `x-jlens-enum-inferred`, marks an enumeration inferred from samples, which is never warned
  about.
- Open domains: a field whose values only the application can fetch names its domain, with
  `x-jlens-domain` in JSON Schema or `domain` in the overrides (`Shape::domain`). Where values are
  completed, `Completions::value_request` (Wasm: `valueRequest`) gives the domain, the field's
  path, the prefix typed, the range to replace and the quote; the application fetches the values
  and writes them with `ValueRequest::literal` or `jlens_schema::value_literal` (Wasm:
  `valueLiteral`). Such a field is never warned about by `W0206`, and hover names its domain. The
  web editor's CodeMirror module takes an asynchronous source for them.
- The web editor has a Schema overrides panel: settings by path, passed to `inferSchema` with the
  input document, so that labels, descriptions, hidden fields and domains survive changes to the
  document. The "Free shipping" example uses each, with an open domain of customer logins that a
  stand-in source answers. Shared addresses carry the overrides; older ones open with none.
- `jlens_core::Offsets` converts offsets into a text between UTF-8 bytes, the unit of the Rust
  crates' spans, and UTF-16 code units, the unit of browser editors, in both directions. An
  application that builds the language service into its own WebAssembly module no longer needs
  to write it; the Wasm package now uses it.
- Override paths the samples lack, which declare new fields as a misspelt path also does:
  `Schema::missing_override_paths` (Wasm: `missingOverridePaths`) lists them before they are
  applied, each with the existing path it most likely meant (`items[].type` for `items.type`,
  `customer.login` for `custmer.login`). `jlens schema infer` warns about them, and the web
  editor's overrides panel shows them as warnings.

### Changed

- `jlens schema infer` and `Schema::to_json_schema` add `x-jlens-enum-inferred` to inferred
  enumerations. A schema inferred by an earlier version lacks it, so its enumerations count as
  declared: infer it again, or add the keyword, if `W0206` warns about values the samples did not
  contain.

## [0.28.0]

What 0.27 left in `$distinct` and `$match`, and Unicode in regular expressions. `$distinct`
follows the fields its items share into the levels below them, 800 times faster on records that
differ there, and compares numbers and short strings inline, seven times faster on many items of
few values; the searches of a text keep their storage, so `$match` and the other regex functions
take 20 to 36% less on long texts. The regex flags `u` and `v`, an extension, give patterns the
Unicode properties, such as `\p{L}` and `\p{Script=Greek}`, and with `v` the set operations on
classes.

### Added

- The regex flags `u` and `v`, an extension that jsonata-js rejects: `\p{L}`, `\p{Script=Greek}`
  and the other escapes of Unicode properties, for text in any script, and with `v` the
  difference and intersection of classes and the properties of strings such as `\p{RGI_Emoji}`.
  The [regular expressions page](docs/src/language/regex.md#unicode-text) has a section on
  Unicode text.

### Changed

- `$distinct` follows the first fields of its items into the levels below them when the items
  share a field, or are arrays: 25 records of 100 KB that differ below a shared `kind` take 15 µs
  against a `Document`, where they took 12 ms, and 6 ms with `evaluate`, where they took 51 ms, as
  comparing them one by one does. Records whose first fields differ take what they took.
- `$distinct` compares numbers and strings without a call, and short strings without `memcmp`:
  100,000 items of eight distinct values take 312 µs against a `Document`, where they took
  2.2 ms.
- The matches of a text keep the regular expression's backtracking storage from one to the next,
  and the matches of a regex without groups share one empty `groups` array: `$match`,
  `$split` and `$replace` with a regex take 20 to 36% less on long texts.

### Fixed

- A regex flag given twice (`/a/ii`) is a syntax error, `S0302`, as JavaScript makes it; jlens
  took it as given once.
- `jlens-regress`: a property of strings outside a class, such as `\p{RGI_Emoji}`, tries its
  longest strings first, as inside one, and matches `👍🏽` whole, not its `👍` alone.
- The `D2016` error of `$pad` gives the padding it refused as an integer, `19999999` where it gave
  `19999999.0`, as jsonata-js does.

### Documentation

- The performance page is shorter, with a summary per platform on top; how each change was
  measured moved to `docs/notes/`, outside the book. gnata-js and `jsonata-rs` left the
  comparisons, and the harnesses.
- The roadmap holds what comes next; finished plans are condensed into a new
  [roadmap history](docs/src/architecture/roadmap-history.md).

## [0.27.0]

Linear where the square of the input showed: `$match`, `$replace` and `$split` on long texts,
`$distinct`, `$keys`, `$substring`, `&` in a loop and `in` took seconds to minutes on inputs that
now take milliseconds, found in use and by a new sweep of the built-ins at growing sizes. Variables
against a `Document` convert only what the expression reads of them, and the Java and WebAssembly
packages are built with link-time optimization, which Cargo had left out of every release: field
reads from Java take 5 to 16% less, evaluations in WebAssembly 2 to 24% less.

### Added

- `Document::undefined()`, a document that stands for no input, so that an expression over
  variables alone can run through `evaluate_document_with`.
- `jlens.global.js` in the WebAssembly package: the package as one classic script, with the
  `.wasm` embedded, so that a page opened from disk, a classic worker or a bundler that does not
  resolve the `.wasm` loads it. It sets the global `jlens`, with the exports of `jlens.js` and
  `init` for its default export; `init()` and `initSync()` need no argument. A module imports it
  as `jlens-wasm/global`, with its TypeScript declarations. It is about 1.8 MiB, 745 KiB gzipped;
  `jlens.js` does not change.
- `cargo xtask growth` times the cases of `benches/growth.json`, 133 uses of the built-ins and
  operators, at sizes of their input from 1,000 to 64,000, and prints the exponent of how their
  time grows, so that one that grows with the square of its input shows; `benches/compare/growth.mjs` times the same cases in jsonata-js.
- The comparisons on the performance page include three engines new to them: jsonata2js and
  gnata-js in Node.js, and `jsonata2py` in Python.

### Changed

- An evaluation against a `Document` converts what the expression reads of each variable of its
  `Bindings`, not the whole variable, in Rust and in the Python, Java and WebAssembly packages,
  which evaluate that way. The analysis of `reads()` runs once for each expression, the first
  time it is evaluated with variables; an evaluation with none does not pay for it. One field of
  a variable of 1,000 records takes 0.64 µs, where it took 1,050 µs, and a variable the expression
  does not read costs nothing. A binding named after a built-in that the expression names keeps
  the whole conversion.
- `$distinct` takes time linear in its array, past 16 distinct items: each item is looked up by
  the first fields of an object, or by a hash of its whole value when those do not tell the items
  apart, where it was compared with every item kept. 100,000 numbers take 9.5 ms, where they took
  17.5 s, 100,000 objects 85 ms, where they took 392 s, and records with an `id` take no longer for
  what they hold below it; arrays with few distinct values and short arrays take what they took.
  Items that differ only below a field they share, or arrays, are read whole, one walk of the
  input. Its result and errors do not change. From a `Source`, such an item is now read whole; a
  level that cannot be read is left unread, and fails the evaluation only where comparing the
  items reaches it, as before.
- A name of up to 14 bytes bound in a block or a tuple, a host variable and a built-in looked up
  no longer allocate a copy, and a frame with one name no longer allocates a list. A block at the
  top takes 9% less, a block of one name in a lambda 5% less, and threads sharing such an
  expression evaluate 6 to 8% more.
- A predicate that picks more than 16 items of an array of the input, such as `items[[0..19]]`,
  reads those items, not the whole array, when they are at most one item in ten of it. Over 200
  items it takes 19% less with `evaluate`, 42% less over Java maps, 21% less with Python values
  and 5% less in WebAssembly, and more the longer the array. An item it does not pick is no longer
  read, so one that cannot be read fails nothing.
- A path with `@`, `#` or an ancestor label makes the keys of its tuples once for each step, where
  each tuple allocated its own, builds no list for a step's result that is not an array, and makes
  the frame of a tuple at its size. Over 200 items, a third fewer allocations, and 8 to 12% less
  time.
- `$match`, `$replace`, `$split` and `$contains` with a regular expression literal run its
  searches themselves, where they built a match object for each match and called its `next()`.
  Each match of `$replace` with a replacement string and of `$split` takes about 0.22 µs, where it
  took 1.3 to 1.5 µs, and of `$match` 0.70 µs, where it took 1.8 µs; a function as the replacement
  is still given the match object, whose keys are now made once, 1.14 µs, where it took 1.48 µs.
  Results, errors, limits and the steps counted do not change.
- `$substring` reads its text only as far as its start and length need, from the start or back
  from the end, where it collected every character of it into a list at each call, and returns
  the text itself when the result is all of it. `$substring(t, 100, 100)` on 640 KB takes 1 µs
  against a `Document`, where it took 745 µs; a call at each place of a text of 64,000 characters
  166 ms in all, where it took 70 s. A negative start or a length that is not a whole number
  still counts the text's characters, without the list.
- `&` takes time linear in what it builds when a loop grows a string: a result of 256 bytes or
  more holds its two sides, and is made into one text, once, when something reads it, where each
  `&` copied both. A short piece added to such a string goes into the short text next to it, so
  that a string holds a node for each 256 bytes or so, not one for each piece.
  `$reduce(strs, function($a, $b){ $a & $b }, '')` over 64,000 short strings takes 31 ms, where it
  took 1,062 ms. A short `&` copies its sides once, where it copied them three times.
- `$encodeUrlComponent` and `$encodeUrl` look each byte up in a table and copy the runs they keep
  whole, where they formatted each escape into a new string; `$decodeUrlComponent` and
  `$decodeUrl` copy the text between escapes whole. On 640 KB of accented, Greek and Japanese
  words, encoding takes 2.8 ms, where it took 82 to 87 ms, and decoding 3.4 to 3.7 ms, where it
  took 29 to 30 ms.

### Fixed

- The Java package's native library is built with the release profile's link-time optimization,
  which Cargo left out of every JAR since 0.25.0, as the C API's crate is also an `rlib`. Against
  0.26.0, under Linux, reading fields of a `Document` takes 5 to 16% less, `recursion` 5 to 9%
  less, and threads evaluate 7 to 12% more each second.
- The WebAssembly module of `jlens-wasm` is built with link-time optimization too, which Cargo
  left out of every package so far for the same reason. In Node.js, evaluations take 2 to 24%
  less, parsing a `Document` 17 to 21% less, and the module is 4% smaller (518 KiB gzipped). Its
  frames are larger: a deep recursion overflows V8's stack 4 to 9% sooner, still past the default
  `maxDepth` of 500 with a third to spare.
- `$replace` with a regular expression and an undefined replacement removes the matches, as it
  did with a string pattern, where it failed with `T1006` (invoke a non-function). jsonata-js
  writes "undefined" for a string pattern and fails with a JavaScript `TypeError` for a regex;
  [compatibility](docs/src/language/compatibility.md) says why jlens does neither.
- `$decodeUrlComponent` and `$decodeUrl` raise `D3140` for an escape whose first digit is a `+`,
  as jsonata-js does: `%+1` decoded to U+0001.
- `reads()` left out a binding that an expression may read when the same name is assigned in a
  branch that does not run: in `a ? $x := 1 : $x`, the second `$x` read nothing of the binding `x`.
  Bindings cut by it gave another result.
- `$match`, `$replace` and `$split` with a regular expression take time linear in the text. They
  grew with its square, as each match counted its UTF-16 offsets from the start of the text and
  `$replace` and `$split` encoded the whole text again for each piece: on 320 KB of accented,
  Greek and Japanese words, 6.5 to 19 s, now 32 to 40 ms.
- `jlens-regress`: `find_from_utf16` from the low surrogate of a pair starts at the pair's high
  surrogate, as JavaScript engines do, and never matches half of a pair there. A fix ported from
  `regress`, whose commits are reviewed up to `95c0404`. jlens searches `&str` and does not use
  this search.
- A regular expression with thousands of alternatives, such as `/k0|k1|...|k9999/`, overflowed
  the stack and aborted the process. `jlens-regress` now makes a disjunction of more than 64
  terms a balanced tree, which also makes compiling it linear: 64,000 terms compile in 40 ms.
- `$keys` took time that grew with the square of the keys it found, as each key was looked for
  in the list of those found; past 16 keys, those of an array of objects are looked up in a set,
  and those of one object, which are distinct, not at all. The keys of 64,000 objects of a key
  each take 26 ms, where they took 5.4 s, and those of an object of 64,000 keys 7.5 ms.
- `in` no longer copies its list of items each time it is evaluated: `items[code in $codes]`
  with 64,000 codes took 25.6 s, now 1.03 s, as in jsonata-js.

## [0.26.0]

Faster where measuring 0.25 left work: a recursion through a lambda takes 21 to 25% less time than
in 0.25.0, a transform 40 to 52% less, and in WebAssembly and Java the cases that read an order's
items up to 85% and 33% less. Java threads no longer wait for each other, and musl's main thread
no longer pays for a new stack at each evaluation. Dependencies moved to their newest versions,
which closes a moderate advisory in what the VS Code extension bundles.

### Added

- `cargo xtask bench-table` measures the native table of the performance page: it runs the
  native benchmark three times (`--runs`), each run on a new copy of its program, as a time
  follows its file, and prints each case's median and spread, marking a case whose runs mostly
  disagree with the median by more than 2%.
- `python.py ab` and `cargo xtask java-compare ab` compare two builds of the Python and Java
  packages, wheel against wheel and JAR against JAR, as `cargo xtask ab` compares native ones:
  runs in alternation, each run on a new copy of the native library, as a time follows its file;
  each number's median, spread and difference to the nanosecond, marking a difference that the
  runs agree on, above 3.5% in Python and 5% in Java. `cargo xtask ab` gives each run a new copy
  of its program too, so that a revision compared with itself now shows that noise.
- `Output::is_array_or_object` in `jlens-core`: whether a result is an array or an object,
  before it is written, so that a host can build any other result after the evaluation has
  returned.

### Changed

- A frame holds up to eight variables in a list, and in a hash table past that, so that a call
  of a lambda makes no table for its parameters. A recursion through a lambda takes about 21%
  less time under Linux and 4.6% less on Windows, and from Python it no longer depends on
  whether the call passes keyword arguments.
- A call of a lambda makes two allocations instead of four, or five with two parameters: its
  frame keeps the list of arguments and takes their names from the function. A recursion through
  a lambda takes 18 to 20% less time on Windows and 8 to 10% less under Linux. A call also no
  longer counts on the shared expression: on eight threads that evaluate one expression, it made
  44% more evaluations of that recursion.
- Variables are looked up as fast as in 0.24.0 again: the root frame of an evaluation holds the
  host functions, shared with the `Bindings`, instead of every lookup carrying the bindings to
  reach them. A recursion through a lambda, which ran up to 4% slower in 0.25.0, is back
  within about 1% of 0.24.0; host functions cost what they did in 0.25.0. Cloning `Bindings`
  no longer copies its functions.
- `Bindings::new()` allocates nothing: empty bindings, which the Python package builds at each
  call, took 26 ns to build and release with mimalloc. From Python, `customer.name` against a
  `Document` takes 0.44 instead of 0.47 µs, and `1` 0.31 instead of 0.35 µs.
- The WebAssembly package's `evaluate` reads the one field a path step looks up in a
  JavaScript object, rather than the object's whole level: a path into the input takes about
  a third less time (`customer.name`: 4.9 against 7.3 µs). A field whose getter throws, or
  that holds a cycle, now fails only when it is read, not when another field of its object is.
  An array of more than 16 values is still read whole.
- The WebAssembly package's `evaluate` reads a long array of JavaScript objects with the fields
  the expression reads of its items (`Expression.reads()`), in one call, rather than whole
  through `JSON.stringify`: `$sum(items.quantity)` over 200 items takes 52 instead of 337 µs,
  faster than jsonata-js, and the cases that read an order's items 30% to 85% less. An
  evaluation that takes a few microseconds pays about 0.3 µs more. A field of an item that
  holds a cycle, or whose getter throws, now fails only when it is read.
- The Java package reads Java objects with fewer calls back into Java: a map or list met in a
  level is written with what the expression reads of it (`Expression.reads()`), the fields it
  reads, or the whole map or list when it is small and read whole. Over Java maps, `names over
  items` takes 30 instead of 67 µs, the shipping rule 235 instead of 484 µs, and the other
  cases that read the order's items 22% to 42% less time; `$sum(items.price)` over 100,000
  items 19.6 instead of 43.9 ms. Number formatting, which reads 20 items of 200, takes 16%
  longer, and `$` 1.0 instead of 0.75 µs. A field the analysis misses is still read, through a
  call back, so results do not change.
- The Python package's `evaluate_document` builds a result that is not an array or an object
  once the evaluation has returned, attaching to the interpreter once instead of twice:
  `customer.name` takes 0.49 instead of 0.55 µs, and an evaluation that returns a number, a
  string, a boolean or `null` about 70 ns less.
- The Java package reads a reply with critical downcalls (`Linker.Option.critical`), which skip
  the thread's transition out of Java: `customer.name` against a `Document` takes 0.44 instead
  of 0.48 µs.
- The Java package reads a short result with no call after the evaluation, and evaluations on
  many threads no longer wait for each other in the C API. An evaluation replies into a buffer
  Java keeps from one evaluation to the next, and each thread finds the expression and document
  again without taking a lock that every thread shared: `customer.name` against a `Document`
  takes 0.34 µs, and 16 threads sharing a `Document` make 20.8 million evaluations of it per
  second instead of 1.0 million, fewer than one thread made before. The C API's evaluations take
  the scratch buffer as a last argument.
- `$clone`, which a transform calls to copy its input, copies the value itself instead of
  writing its JSON text and parsing it back. The copy has the values the text gave, as in
  jsonata-js (numbers rounded to 15 significant digits, functions as `""`), and fails where
  the text would have been longer than `max_string_length` or nested too deeply. The
  benchmark's transform over 200 items takes 543 µs instead of 921 against a `Document`, and
  568 µs instead of 1.14 ms with `evaluate`.
- On musl (Alpine, and the Linux release binaries), an evaluation on the process's main thread
  no longer costs about 13 µs more: musl reports only the part of the main thread's stack
  mapped so far, so every evaluation ran on a new stack segment. jlens now uses 1 MiB of the
  main thread's stack first. `path` takes 0.59 instead of 11.4 µs in a static musl build, and
  0.41 instead of 13.9 µs from Python on Alpine; Java, whose `main` runs on a thread of its
  own, and other threads were not affected.
- Dependencies at their newest versions: 25 packages in `Cargo.lock`, `wasm-bindgen` 0.2.130
  among them, which the WebAssembly package is built with; `vscode-languageclient` 11, `@vscode/vsce`
  4.1 and TypeScript 7 in the VS Code extension.

### Security

- The VS Code extension bundles `minimatch` 11.0.3 instead of 10.2.6, past
  [GHSA-g3hv-75wg-m249](https://github.com/advisories/GHSA-g3hv-75wg-m249), a denial of service by
  a crafted pattern.

### Fixed

- The C API no longer reads a host's input for ever when a level holds its own array or object,
  which made a path such as `a.b` flatten the same array again and again. Reading an array or
  object nested more than 1,000 levels deep now fails with `U1004`; a node is one level deeper
  than the level that last wrote it, so a node inside itself gets deeper at each read and stops
  there. The Java package, which refuses a map or list inside itself, was not exposed; over
  Java objects, a map or list nested more than 1,000 levels deep now fails with `U1004` when it
  is read.
- `$clone`, and a transform, of a value nested more than 128 levels deep failed with `D3141`:
  the JSON text was parsed with a limit of 128 levels. A value is copied up to the 1,000 levels
  that `$string` writes, as jsonata-js copies it.

## [0.25.0]

The Java package, in beta: `io.github.thkprado:jlens` on Maven Central, for Java 25 and later,
one JAR with the native libraries of seven targets. Host functions are looked up when an
expression names them, so an evaluation no longer pays for each one bound, and an audit cut
short by `max_nodes` keeps the nodes it counts.

### Added

- The Java package, `io.github.thkprado:jlens` on Maven Central, in beta, for Java 25 and later
  ([Java guide](docs/src/guides/java.md), [ADR 0021](docs/src/adr/0021-java-package.md)). It
  calls a C API of the engine through Panama, and its one JAR carries the native libraries of
  seven targets: Linux x86-64 and ARM64 (glibc 2.28 or later, and musl), macOS x86-64 and ARM64,
  and Windows x86-64. Expressions evaluate Java objects, read a level at a time as the expression
  reaches them, JSON text, parsed for the fields the expression reads, or a `Document` parsed
  once; results come back as maps, lists and boxed values, or as JSON text. Host functions are
  written in Java, and audits and explanations are records. Expressions, documents and bindings
  are shared between threads, virtual ones included.
- `output::Builder::input` and `output::Member`: a builder can return an array or object of
  its input, read through a `Sources` and unchanged by the evaluation, as its own object instead
  of building a copy (ADR 0017, amended). The Java package returns its input's maps and lists
  this way.

### Changed

- Host functions are looked up when no frame holds a name, instead of being bound before each
  evaluation, so an evaluation pays only for those it names (ADR 0006, amended). Each function
  in `Bindings` cost about 0.15 µs per evaluation, called or not: `$a + $b` took 2.82 µs with
  sixteen bound and now takes 0.40 µs, as with none. Variables still take the place of host
  functions of the same name, and host functions the place of built-ins. In every package.

### Fixed

- An audit cut short by `max_nodes` keeps the nodes it counts. A node dropped for the limit
  took with it the nodes already recorded under it, so a tree could hold its root alone with a
  `node_count` of 5; such a node is now collapsed, its parent adopting its recorded descendants
  and filters, as a node not recorded at level `decisions` is. In every package and in
  `jlens eval --audit json`.

## [0.24.1]

The Python package no longer crashes on Linux when the thread that imported it has ended. The
code is as in 0.24.0 but for the package's allocator.

### Fixed

- The Python package no longer crashes on Linux when the thread that imported it has ended:
  with 0.24.0, a later thread's evaluation could end the interpreter with a segmentation fault.
  mimalloc 3.3, its allocator, loses its thread data on glibc once the thread that loaded the
  module ends. The package now uses mimalloc 2 on every target but Windows, as fast there;
  Windows keeps mimalloc 3, which has no such fault and is up to 18% faster there on JSON text
  ([ADR 0014, follow-up](docs/src/adr/0014-python-package.md#follow-up-mimalloc-2-outside-windows-0241)).

## [0.24.0]

An index into a long array reads the items it picks instead of the whole array, whether it is a
number or held in a variable. Over 10,000 items, `items[0].code` and
`($i := 0; items[$i].code)` take 0.7 to 2.3 µs on the engine's benchmark, against 40 µs to
2.4 ms in 0.23.0, 1.3 to 1.7 µs in the Python package instead of 0.4 ms, and 6.7 to 7.3 µs in
the WebAssembly package instead of 6.19 ms. Reading values through a `Source` allocates less, and a
group-by on a call in tail position of a lambda is now applied. No other case of the engine's
benchmark is more than 2 % slower than in 0.23.0.

### Added

- `Source::length` and `Source::read_item`, and the same in `Sources`, let an index into an
  array read the items it picks instead of the whole array, as `read_field` reads one field of
  an object (ADR 0010, amended). Lazy JSON reads its items this way too: `items[0].code` over
  10,000 items takes 1.31 µs instead of 618 µs with `evaluate`, and 1.95 µs instead of 609 µs
  through a source that implements both methods. On the engine's benchmark, every other case is
  within 2%.
- `cargo xtask ab --mode source` measures the workload read through a `Source`, one level at a
  time, as the Python package reads its values. The workload has a case that indexes an array
  of 10,000 items, `items[0].code`, which the WebAssembly and Python comparisons run too.

### Changed

- Python: `evaluate` reads the items an index into a `list` or a `tuple` picks, alone, instead
  of the whole list. With Python values in, `items[0].code` over 10,000 items takes 1.3 µs
  instead of 413 µs, and `($i := 0; items[$i].code)` 1.7 µs instead of 414 µs; the other cases
  of the comparison with the Python packages are within 2.3%.
- jlens-wasm: `evaluate` reads the items an index into an array picks, alone, instead of the
  whole array, and the arrays and objects of a level cost one allocation each instead of two.
  `items[0].code` over 10,000 items takes 6.7 µs instead of 6.19 ms, and
  `($i := 0; items[$i].code)` 7.3 µs instead of 6.19 ms; the other cases of the comparison
  with jsonata-js are between 3.6% faster and 0.4% slower.
- An index held in a variable, as in `items[$i]` or `$map([0..9], function($i) { items[$i] })`,
  is evaluated once instead of once per item, and reads the items it picks as a number index
  does. `($i := 0; items[$i].code)` over 10,000 items takes 1.97 µs instead of 2.29 ms with
  `evaluate`, 2.30 µs instead of 2.31 ms through a source, and 1.28 µs instead of 1.70 ms
  against a `Document`. A predicate that reads a variable is still tested against each item of
  a tuple stream, whose `#$i` and `@$o` change from item to item, and so is one that reads `$`.
  A predicate that gives the same value for each item no longer reads the first item to be
  evaluated.
- A predicate reads its array where it is instead of copying it first, so an index such as
  `items[0]` no longer costs time in proportion to the array. `items[0].name` on a `Document` of
  100,000 items takes 1.3 µs instead of 2.6 ms, and 1.3 µs instead of 4.8 µs on 1,000 items;
  filters that test every item save the copy too. The Python and WebAssembly packages gain the
  same. On the engine's benchmark, no case moves by more than 2.5 %: `items[[0..19]]` takes
  2.4 % less time.
- Reading the input lazily, from a `serde_json::Value` or through a `Source`, no longer draws a
  new hasher seed for each object, and the table of keys makes room for an object's fields at
  once instead of growing to them. `$sum(items.quantity)` over 200 items takes 4.8 % less time
  with `evaluate` and 4.0 % less through a `Source`; on the engine's benchmark, built with its
  code aligned, every case of `evaluate` is between 4.8 % faster and 1.1 % slower. In Python,
  `items[0].code` over a list of 10,000 `dict`s takes 9 % less time. Profiling
  the `Sink` found that most of what a level costs is allocating and freeing a lazy value for
  each of its arrays and objects; the performance page has the details.

### Fixed

- Under a timeout, a predicate that gives the same value for each item, such as `[0 + 0]`, could
  fail with `U1006` although no step limit was set, when the timeout's read of the clock fell
  inside it; with a step limit, it could also count the wrong number of steps. A debug build
  panicked. The bug came with the step limit, in 0.20.0.
- `Expression::reads` reads the argument of `$merge` even when its value is not used, as
  `$merge` fails with `T0412` on an item that is not an object: `($y := $merge($x); a)` no
  longer leaves `$x` out of its reads (ADR 0016, amended).
- `Expression::reads` needs the value of a step that binds `@`, which makes a tuple for each of
  its items: `$x@$v#$j` no longer leaves `$x` out (ADR 0016, amended).
- A group-by on a call in tail position of a lambda is applied, as it is outside a lambda:
  `($f := function() { $zip(items){'k': $} }; $f())` gives `{"k": [...]}` instead of the result
  of `$zip`. The call ran as a tail call, which made the call alone, as jsonata-js does; a call
  with a group-by is no longer one, as a call with a predicate was not. jsonata-js still drops
  the group-by (see "Compatibility").

## [0.23.0]

Regular expressions with a lookahead or a lookbehind take less than half the time they did on
Windows, where allocating was most of their cost, and 5 to 8 % less on Linux; on the engine's
benchmark they now take 5 times V8's time instead of 10. No case of the benchmarks is more than
2 % slower than in 0.22.0, once code placement is set aside.

### Changed

- Regular expressions with a lookahead or a lookbehind are faster: a lookaround no longer
  allocates a backtracking stack and a copy of its groups each time the match reaches it.
  `\w+(?=,)` and `(?<=the )\w+` over prose take 55 % and 52 % less time on Windows, and 5 % and
  8 % less on Linux, whose allocator is faster.

## [0.22.0]

Regular expressions behave more like JavaScript's: `jlens-regress` becomes jlens's own fork of
`regress` for good (ADR 0020), ports upstream's fixes, and is checked against V8 with a corpus of
test262's answers and a differential test of generated patterns, which found ten bugs, among
them case-insensitive matching without the `u` flag, the mode jsonata-js uses. The engine has a
benchmark of its own, and the interrupt that bounds a match costs 1.7 % on it instead of 2.5 %.
Patterns with a backreference are about 15 % slower, the cost of a correctness fix; no other
case of the benchmarks is more than 2 % slower than in 0.21.2.

### Added

- `jlens-regress` is tested against a corpus of V8's answers: the patterns and `exec` calls of
  test262's RegExp tests and of the crate's own tests, 19,108 cases replayed in Node.js 24.19.
  `cargo xtask regex-corpus` rebuilds it; `cargo test` checks every case. The cases where the
  crate differs from V8 are listed with their reason.
- `cargo xtask regex-differential` compares `jlens-regress` with V8 on generated regular
  expressions: whether each compiles, and every match of a few inputs with its groups. Most
  patterns have neither `u` nor `v`, as in jsonata-js. The `Differential` workflow runs 20,000
  of them every week.
- `jlens-regress` has a benchmark of its own (`cargo bench -p jlens-regress --bench engine`):
  17 searches and 3 compilations, with and without an interrupt, and V8's times for the same
  through Node.js. The performance page records them, and how to measure a change to the
  engine.

### Changed

- `jlens-regress` is jlens's own fork of `regress`, no longer a temporary one (ADR 0020): jlens
  no longer plans to go back to `regress`, and ports upstream's fixes one commit at a time instead
  of rebasing the fork onto new versions. Report every problem with the crate at jlens.
- `jlens-regress` ports 11 of the 22 commits that `regress` made after 0.12.0, reviewed up to
  `4f2bfeb`. The others are upstream's CI and its backtracking budget (`find_from_budgeted`),
  which jlens does not need. The fork's README lists every commit, ported or skipped, with its
  reason. Patterns with a backreference are slower, by about 15 % for `(\w+)\s+\1` over prose:
  this is the cost of the fix to the capture state below.
- A regular expression matched under a timeout or a cancellation token counts its steps in a
  register instead of in memory. The check costs 1.7 % on average on the engine's benchmark,
  against 2.5 % before, and no longer 7 to 11 % on lookaheads or case-insensitive Unicode text.

### Fixed

- Regular expressions, from the commits ported from `regress`:
  - Some nested loops, such as `/(?:(?:a?)*)*b/` against `"aa"`, no longer hang, and no longer
    fail to match where they should, such as `/^(?:(?:x(?:a??))+)+$/` against `"xa"`.
  - A backreference no longer sees the capture of a path that was backtracked out of:
    `/(a|a\1)c/` against `"aac"` matches `"ac"` with the group `"a"`, as in JavaScript, not
    `"aac"`.
  - A backreference to a duplicate named group refers to whichever group matched:
    `/(?:(?<a>x)|(?<a>y))\k<a>/` matches `"yy"`.
  - Class sets with the `v` flag: a single `&` keeps its first operand, negated sets that contain
    strings are corrected, and case is folded before a nested set is inverted. jsonata-js never
    uses the `v` flag, but `jlens-regress` users may.
- Regular expressions: `\u{...}` is no longer a code point escape, as in jsonata-js, which never
  sets the `u` flag: `\u` is the letter `u` and the braces a quantifier or themselves, so
  `/\u{2}/` matches `"uu"` and `/\u{41}/` no longer matches `"A"`. Found by the corpus of V8's answers.
- Regular expressions, found by the differential test against V8:
  - Case-insensitive matching follows JavaScript's rules without the `u` flag, as in jsonata-js:
    a character matches another when both have the same uppercase, except that a non-ASCII
    character never matches an ASCII one, and a character whose uppercase is two characters
    matches only itself. `/ı/i` no longer matches `"I"`, nor `/ſ/i` `"S"`; `/[a-z]/i` and `/\w/i`
    no longer match `"ſ"` or the Kelvin sign (U+212A), which classes matched through Unicode's case
    folding; `/[\W]/i` no longer matches `"k"`.
  - `\b` and `\B` take no quantifier: `/\b+/` is a syntax error, as in JavaScript.
  - A lone surrogate written as an escape, under a quantifier that allows none of it, no longer
    makes every search fail: it matches nothing in a string, so its loop matches zero times.
  - Two groups of the same name are rejected when both can take part in a match, also when one
    is in an alternative of a group the other is not in: `/(?<a>x)(y|(?<a>z))/`.
  - For `jlens-regress` users, who may set the `u` and `v` flags that jsonata-js never sets: the
    `v` flag is Unicode mode, with the syntax of `u` (no Annex B escapes, lone braces or octal
    escapes) and its matching by code point and Unicode case folding; with `u` and `i`, `\W` in
    a class leaves out the Kelvin sign and the long s, which are word characters there; with `v`
    and `i`, complements (`\P{...}`, `\W`, a negated class) are taken after case folding, and the
    operands of `&&` and `--` are folded before they are combined; with `v`, `\b` in a class is
    the backspace; a lead surrogate escape followed by `\u{...}` compiles; `Match::named_group`
    gives, of groups with the same name, the one that took part in the match.

## [0.21.2]

The npm packages are published through trusted publishing, without a token. The code is as in
0.21.0.

### Changed

- `jlens-wasm`, `jlens-cli` and the five `jlens-cli-<os>-<cpu>` packages are published by the
  release workflow through npm's trusted publishing (OIDC), from the GitHub environment `npm`,
  with provenance as before. No npm token is stored in the repository any more, and once this
  release validated the publishers, the packages refuse tokens that bypass two-factor
  authentication.

## [0.21.1]

The `jlens` command is on npm at last: npm allowed the name `jlens-cli-win32-x64`, which it had
held back since 0.14.0. The code is as in 0.21.0.

### Added

- `npx jlens-cli` and `npm install --save-dev jlens-cli` run the release binary of the
  platform, as 0.14.0 described (ADR 0012): `jlens-cli` and the five `jlens-cli-<os>-<cpu>`
  packages are published with provenance from this release on.

## [0.21.0]

An application that keeps its state in Rust types gets a document without a
`serde_json::Value` in between: `Document::from_serialize` serializes the state straight into
it, in less than half the time, and `evaluate_document_with` binds names to documents, or to
parts of one, without converting them (ADR 0019). Both are in `jlens-core` only; the
WebAssembly and Python packages are as in 0.20.0. No case of the benchmarks is more than 2%
slower than in 0.20.0. The CLI is still not on npm (see 0.14.0).

### Added

- `Document::from_serialize` serializes any `serde::Serialize` value straight into a document
  (ADR 0019). It builds the document that `Document::new(&serde_json::to_value(value)?)` builds
  and fails where `to_value` fails, except for a value nested more than 1,000 levels deep, which
  fails instead of overflowing the stack. For ten records of twenty fields it takes 17.1 µs,
  against 40.2 µs through `to_value` and `Document::new`. The benchmark `host_state` measures
  it, and the crate guide shows when `evaluate_source` is the faster choice.
- Variables bound to documents (ADR 0019): `Expression::evaluate_document_with` binds names to
  `Document`s, which are not converted, where a variable of `Bindings` is converted whole at
  each evaluation; `Document::pointer` takes a part of a document (a JSON Pointer, as
  `serde_json::Value::pointer` reads it) without copying it. `evaluate_document_with_to`
  writes the result with a builder.

## [0.20.0]

jlens gets a ceiling on what one evaluation may cost that gives the same answer on every
machine: a budget of evaluation steps, `max_steps`, which stops an evaluation with `U1006`
once spent, in Rust, WebAssembly, Python and the CLI, with or without a tracer (ADR 0018).
A timeout now reads the clock every 256 steps, `$eval` lets the limits of its text through,
and the WebAssembly package reads its options without JSON. Without a limit, every case of
the benchmarks stays within 2% of 0.19.0. The CLI is still not on npm (see 0.14.0).

### Added

- A deterministic step limit (ADR 0018): `Options::max_steps` stops an evaluation with the new
  code `U1006` once it has taken that many steps. A step is each node evaluated, each function
  a built-in or a host function calls back, and each 1,024 steps of a regular expression's
  backtracking, so a catastrophic pattern stops too. The same expression, input and options
  take the same steps on every machine, with or without a tracer: the fast paths charge the
  steps they skip. Without a limit, evaluation is as fast as before.
- The audit header reports `steps`, the steps the evaluation took, given to tracers by the new
  `Tracer::steps`. The WebAssembly and Python audits have it too.
- The WebAssembly package takes the step limit as the option `maxSteps`, and takes the same
  steps as the native engine: its tests run the table of exact counts of `jlens-core`, now in
  `crates/jlens-core/tests/steps.json`, in Node.js and in the browser.
- The Python package takes the step limit as the keyword argument `max_steps`, and its tests
  run the same table. `jlens eval` and `jlens test` take it as `--max-steps N`.
- The error envelope of `jlens eval --json` and `jlens test --json` carries the error's `token`
  and `value` when it has them, as the WebAssembly and Python packages do: the step budget of
  `U1006`, or the value at fault of a type error.
- `cargo xtask ab --timeout MS` measures both revisions with a timeout.

### Changed

- A timeout reads the clock every 256 steps instead of at every step, so it fires at most 256
  steps late. On a loop of small steps it cost 47% natively and 149% in WebAssembly; it now
  costs about 1%. On the benchmark workload with a timeout, every case is 3 to 37% faster.
  The cancellation token is still checked at every step.
- `$eval` no longer hides the limits of the evaluation in `D3121`: when its text reaches the
  depth (`D1011`), the timeout (`D1012`), a size limit (`U1001`), a cancellation (`U1003`) or
  the step limit (`U1006`), the error keeps its code, located at the call of `$eval`. Other
  errors of the text are still `D3121`, as in jsonata-js, which wraps the limits too.
- The WebAssembly package reads the options of `evaluate`, `evaluateJson`, `evaluateDocument`
  and `evaluateWithAudit` from the object itself instead of through `JSON.stringify` and a
  parse. `{}` costs about 0.2 µs instead of 0.6 µs, one option 0.4 µs instead of 1.1 µs, and
  `now` given as a `Date` 0.6 µs instead of 31 µs. What `JSON.stringify` decided is now decided
  on purpose:
  - `NaN`, `Infinity` and `-Infinity` are a `TypeError` for every option, as an invalid `Date`
    is for `now`; `JSON.stringify` made them `null`, which silently meant the default.
  - Each option is read once, as a property: a getter is called, an inherited option is read,
    and an exception a getter throws is rethrown as it is. `toJSON` is not called, on the
    options or on an option, and the other properties of the object are not read, so a cycle
    among them is no longer an error.
  - Options must be an object, not an array or a function (a function meant no options).
  - A timeout too long for the clock (above about 10¹⁹ seconds) no longer panics: it never
    expires. A count beyond the address space, such as `maxDepth: 2 ** 40`, limits as much as
    the largest one instead of being a `TypeError`.

## [0.19.0]

jlens gets faster where `jsonatapy`, the Python package of jsonata-core, was ahead: a
result is written straight into Python and JavaScript values, a predicate of literals is
evaluated once, an object constructor over one item skips grouping, `$formatNumber` takes
half the time, and the Python package reads `dict` fields with interned keys and allocates
with mimalloc. With Python values in, jlens is now the fastest on ten of the twelve cases of
`benches/compare/python.py`. The CLI is still not on npm (see 0.14.0).

### Added

- Results written straight into another representation (ADR 0017): implement
  `output::Builder`, and evaluate with `Expression::evaluate_source_to` or
  `evaluate_document_to`, whose closure writes the result with it, within the size limit of a
  result. `evaluate` and the other entry points write their `serde_json` result through the same
  walk, which makes the object constructor case about 6% faster natively.
- `input::Sources`, with `Sink::array_of` and `Sink::object_of`: a source can write the
  arrays and objects of a level as members of one value, so that each costs one allocation
  instead of two (ADR 0010, amended).

### Changed

- A predicate built from literals alone, such as `[[0..19]]`, is evaluated once instead of
  once per item: the number formatting case of the benchmarks takes less than half the time.
- An object constructor over a single item, as in `items.{...}`, builds its object without
  grouping: the object constructor case of the benchmarks takes 22% less time (25% against a
  `Document`), and 20% in Python (24% against a `Document`).
- Python: `evaluate` and `evaluate_document` build their result as Python objects directly,
  without a `serde_json` value in between, and create each key once per result. The object
  constructor case of `benches/compare/python.py` takes 27% less time (31% against a
  `Document`), the transform 14% (24%).
- WebAssembly: `evaluate` and `evaluateDocument` build their result as JavaScript values
  directly (ADR 0017), through one call to a JavaScript helper that decodes each key once,
  instead of printing JSON text for `JSON.parse`. Against a `Document`, the object constructor
  case of `benches/compare/compare.mjs` takes 35% less time and the transform 24%; returning
  the whole input, `$`, 70%. `evaluateJson` still writes JSON text through `serde_json` values.
- Python: the arrays and objects of a level read from Python values cost one allocation each
  instead of two: `$count(items)` over 200 `dict`s takes 19% less time, names over items 6%.
- `$formatNumber` parses its picture once per evaluation, rounds without heap strings and
  detects ties from the bits of the number: the number formatting case of the benchmarks takes
  51% less time (58% against a `Document`), and 41% in Python (53% against a `Document`).
  `$round` with decimals is about three times faster.
- Python: the options of `evaluate`, `evaluate_json`, `evaluate_document` and
  `evaluate_with_audit` are keyword-only parameters instead of `**options`, so that a call
  builds no `dict` for them: two options cost 0.04 µs per call instead of 0.19 µs, and `path`
  of `benches/compare/python.py` takes 0.9 µs instead of 1.1. An unknown keyword is still a
  `TypeError`, whose message now names the method.
- Python: each `Expression` keeps an interned `str` for every field name it reads, made on its
  first evaluation, so that a step into a `dict` neither builds nor hashes a `str`. In
  `benches/compare/python.py`, `names over items` takes 18% less time, the object constructor,
  `group-by`, `filter + aggregate` and `strings` 11% to 15% less, and the shipping rule 20% less.
- Python: the package uses mimalloc as its allocator, as the `jlens` command does (ADR 0014,
  amended). In `benches/compare/python.py` on Linux, ten cases take 4% to 19% less time,
  `recursion` 7% more and the smallest evaluations 0.02 to 0.07 µs more; a wheel is 60 to 70 KB
  larger.

### Fixed

- `$formatNumber` with a `zero-digit` just below U+D800, whose digits would be lone
  surrogates, panicked; those digits are now U+FFFD, as a lone surrogate in a string literal is.
- `$fromMillis` fails with `D1001` for NaN, which `$toMillis` returns for a date that does not
  exist (`$fromMillis($toMillis('2024-13-01'))`), as for a date beyond JavaScript's range. It
  wrote the epoch, "1970-01-01T00:00:00.000Z"; jsonata-js writes "NaN" in every component.
- An order-by whose keys are NaN (`$^(0 / 0)`) orders its items as jsonata-js does, which
  reads NaN as neither equal to nor less than another key and swaps both ways; jlens read it as
  equal and kept the order.

## [0.18.0]

jlens tells an application which fields an expression reads, worked out from the expression
alone: in Rust, JavaScript, Python and on the command line, for one rule or the union of
several. The same answer lets it parse JSON text without the fields no evaluation reads, which
`evaluateJson`, `evaluate_json` and `jlens eval` now do on their own. The CLI is still not on
npm (see 0.14.0).

### Added

- The fields an expression reads (ADR 0016): `Expression::reads` returns a `Reads`, what the
  input and each binding need, as a tree of fields whose leaves are read whole, with the items
  of an array sharing a node. Where the analysis cannot follow (`*`, `**`, `$keys`, `$string`,
  `$eval`, a value given to a host function, a transform, an object in the result), it reads
  the value whole, so the answer is an upper bound: every case of the suite gives the same
  result or error on its input cut down to it. `Reads::union` combines the reads of several
  expressions, `Read::cut` cuts a value down to a read, and both have a JSON form.
- `HostFunction::without_input` marks a host function that does not read the context of its
  call, and `Expression::reads_with` takes the bindings into account, so that a call to a
  marked function reads only its arguments.
- `Expression.reads` and `unionReads` in the WebAssembly package, `Expression.reads` and
  `union_reads` in the Python package, and `jlens reads`, given an expression or several files
  (a result for each, or their union with `--union`). JavaScript and Python functions cannot
  read the context of their call, so both packages mark every one.
- `Document::parse_cut` parses JSON text without the fields a read leaves out: a 1 MB document
  cut to two fields of each record parses in a quarter of the time. `Document.fromJson` in the
  WebAssembly package and `Document.from_json` in the Python package take a read too, so that
  one document serves the union of several expressions.

### Changed

- `evaluateJson`, `evaluate_json` and `jlens eval` parse their input without the fields the
  expression does not read: `jlens eval '$sum(items.price)'` on a 10 MB document runs in 27 ms
  instead of 76, and `--ndjson` in about half the time. The fields skipped are still checked
  for syntax, but a number too large for a float or a lone surrogate escape (`"\ud800"`) in
  one of them no longer fails the parse. `--explain`, `--audit` and `--trace-log` still parse
  the whole input, since they show the values.

## [0.17.0]

jlens comes to Python: the package `jlens` on PyPI evaluates expressions against Python values,
reading only what the expression reaches. A path step now reads its one field of an input object
instead of the whole object, and values nested thousands of levels deep no longer overflow the
stack. The CLI is still not on npm (see 0.14.0).

### Added

- The Python package `jlens` on PyPI (ADR 0014): `Expression` compiles an expression and
  evaluates it against Python values, read as the evaluation goes (`evaluate`), JSON text
  (`evaluate_json`) or a `Document`; bindings, Python functions as host functions, options and
  limits, audits (`evaluate_with_audit`), and `JlensError` with the JSONata code, position and
  token. `abi3` wheels for Python 3.10 and later and `abi3t` wheels for free-threaded Python
  3.15, on the seven release targets, and a source distribution. A guide in the book.
- `input::Source::read_field`: a source can write one field of an object, by its key, which a
  path step reads without the rest of the object.

### Changed

- A path step reads its one field of an input object not read yet, instead of the object's
  every field (ADR 0010, amended): `evaluate` on a `serde_json::Value` takes 18.5 µs on the
  benchmark's names over items, against 152 µs, and 151 µs on the shipping rule, against
  216 µs. Python's `evaluate` reads a `dict` the same way. Arrays and objects read so are kept
  and read once; a scalar is read again each time.

### Fixed

- Values nested thousands of levels deep, read from the input or built by a tail-recursive
  function, no longer overflow the stack. Returning, comparing, serializing, cloning or passing
  one to a host function fails with `U1001` beyond 1,000 levels; dropping one never fails.
- `evaluateWithAudit` in the Wasm package converts to UTF-16 only the spans of the audit's
  nodes: a captured value with a `span` or `range` field (`{start, end}`) was rewritten too
  when the expression held non-ASCII text.

## [0.16.0]

jlens closes its last speed gaps with jsonata-core, another JSONata engine in Rust: group-by is
no longer quadratic in the size of a group, and paths of names and names mapped over many
items take a fraction of the time they did. The CLI is still not on npm (see 0.14.0).

### Changed

- Group-by (`items{type: ...}`) joins the items of each group once, instead of copying the
  group at every item, which made it quadratic in the size of the group. The group-by case of
  the benchmark runs 64% faster, and a group of 200 items 8 times faster.
- A path of names, such as `customer.name` or `$i.code`, looks its fields up directly while no
  array is met, instead of building a sequence at each step: the path case of the benchmark
  runs 67% faster (0.68 to 0.23 µs), sort + map 33%.
- A grouping with a literal key, such as `'total'` in `items{type: {'total': ...}}`, finds its
  group by the literal's text instead of building a string per item: group-by runs 12% faster.
- A path step that reads an array passes it on without copying it, and the step after it maps
  over its items in place: `$sum(items.quantity)` runs 28% faster, `$count(items)` 29%.
- The benchmark has two new cases: a name mapped over the items, and an object constructor.

## [0.15.0]

jlens comes to VS Code: an extension on the Visual Studio Marketplace and Open VSX highlights
JSONata and runs the language server from the bundled release binary. The `jlens` command
itself is faster, with mimalloc as its allocator. The CLI is still not on npm (see 0.14.0).

### Added

- A VS Code extension, `thkprado.jlens` on the Visual Studio Marketplace and Open VSX
  (ADR 0013): highlighting of `.jsonata` files, and the diagnostics, completions and hovers of
  `jlens lsp`, which it starts from the release binary bundled in the package of each release
  platform, from `jlens.server.path`, or from the `PATH`. VS Code checks `jlens.json` against
  its JSON Schema as it is edited. Each release publishes the extension with the same version.
- `cargo xtask ab --b-allocator mimalloc` measures the allocator alone, and `--target` builds
  for another local target, such as musl.

### Changed

- The `jlens` command uses mimalloc as its global allocator on every platform. Evaluations that
  allocate run 28 to 91% faster with the Linux release binaries, which are static musl
  binaries, and 14 to 56% faster on Windows. The library still leaves the choice of allocator
  to applications.

## [0.14.0]

The `jlens` command installs from the package managers people already use: npm
(`npx jlens-cli`, not published yet: see below), Homebrew, Scoop and a container image on ghcr.io. Each channel carries the
attested release binaries, never rebuilt.

### Added

- The pages of the crates on crates.io and of `jlens-wasm` on npm link the book and the web
  editor; `jlens-cli` names the CLI guide as its documentation.
- The `jlens` command on npm (ADR 0012): `npx jlens-cli` or `npm install --save-dev jlens-cli`
  runs the release binary of the platform, which npm installs from one of the packages
  `jlens-cli-<os>-<cpu>` (Linux x64 and arm64, macOS x64 and arm64, Windows x64), published
  with provenance and without install scripts. Not available yet: npm's spam detection held
  back `jlens-cli-win32-x64` at the release, so `jlens-cli` is not published; the four other
  platform packages are.
- The `jlens` command on Homebrew, for macOS and Linux: `brew install thkprado/jlens/jlens`
  installs the release binary from the tap `thkprado/homebrew-jlens`, which each published
  release updates.
- The `jlens` command on Scoop, for Windows: after
  `scoop bucket add jlens https://github.com/thkprado/scoop-jlens`, `scoop install jlens/jlens`
  installs the release binary, and each published release updates the bucket.
- A container image, `ghcr.io/thkprado/jlens`, for `linux/amd64` and `linux/arm64`: the static
  release binary and nothing else, tagged with the version, the minor version and `latest`, and
  attested like the archives.

## [0.13.0]

Host functions call the functions they receive (ADR 0011), in Rust and in WebAssembly: a helper
written in the host language can apply a lambda, a built-in function or a partial application
passed to it, within the evaluation's limits.

### Added

- The site links the repository: the book from its menu bar, the web editor from its header.
- Host functions call the functions they receive (ADR 0011). In Rust, `HostCall::function(i)`
  gives a `Callable` for an argument that is a function (a lambda, a built-in function, a
  partial application, a chain or a host function); `Callable::call` applies it to JSON
  arguments, within the evaluation's depth, timeout, cancellation and size limits.
- In WebAssembly, a JavaScript host function receives a JSONata function argument as a
  JavaScript function that calls it, with an `arity` property, as in jsonata-js (`Callable` in
  the TypeScript declarations). It is synchronous, and calling it after the host function has
  returned throws the new error `U1005`.
- The web editor offers a host function, `$try(step, fallback)`, which calls the function it
  receives and catches its error, and a Host functions example that uses it.

### Changed

- In WebAssembly, a function passed to a host function no longer arrives as `undefined`: a host
  function that tested for `undefined` sees a function instead.

## [0.12.0]

jlens is online: the book and the web editor are published at
<https://thkprado.github.io/jlens/>, built from each release tag. The editor evaluates in a Web
Worker and shares expressions by address, without a server.

### Added

- `cargo xtask site` builds the book and the web editor as one static site in `target/site`,
  with the editor in `editor/`; `cargo xtask serve --site` previews it. The web editor imports
  the package by its name, `jlens-wasm`, through its import map.
- The book and the web editor are published at <https://thkprado.github.io/jlens/> by the new
  `Pages` workflow, at each release tag. The crates and the npm package name the site as
  their homepage.
- The web editor shares expressions: its Share button puts the expression, the input document
  and the bindings in the address (`#s=`, compressed), so that no server stores them, and
  opening that address restores them. Its header links the book.

### Changed

- The web editor evaluates in a Web Worker, so a slow expression no longer blocks typing; an
  evaluation still running when the expression changes is dropped.

## [0.11.1]

A fix for dates formatted with a timezone that is not a number.

### Fixed

- `$fromMillis` and `$now` fail with the new code `D3150` when the timezone does not start with
  a number (`$fromMillis(0, undefined, "two")`). They wrote a date with a garbled offset
  ("1970-01-01T00:00:00.0000N:aN"), where jsonata-js writes "NaN" in every component (see the
  [compatibility page](docs/src/language/compatibility.md#evaluation)).

## [0.11.0]

Common expressions evaluate up to three times faster: a field of a single value is a lookup,
comparisons with a string literal build no value, order-by evaluates each key once, and an
evaluation sets up only what it uses. Against a `Document` converted once, the WebAssembly
package is faster than jsonata-js on every case of the
[performance page](docs/src/architecture/performance.md).

### Changed

- The order-by operator (`items^(price)`) evaluates each item's keys once, on first use, instead
  of evaluating both items' keys at every comparison: the sort + map benchmark takes 842 µs
  instead of 1.90 ms. Results and errors are unchanged; a key with a side effect, such as one
  using `$random`, is drawn once per item (see the
  [compatibility page](docs/src/language/compatibility.md#evaluation)).
- A block (`(...)`) creates a frame for its variables only when its expressions may bind one:
  `items.(unitPrice)` takes 77 µs instead of 83 µs. `NodeKind::Block` has a new field, `frame`,
  set by post-processing.
- A field name evaluated on a single value (`price` in `items[price > 10]`) is a lookup, without
  the sequences of a general path: the filter + aggregate benchmark takes 56 µs instead of
  161 µs, the shipping rule 152 µs instead of 414 µs, group-by 575 µs instead of 842 µs.
- `=` and `!=` with a string literal (`type = 'electronic'`) compare with the literal's text
  instead of building a string value each time: the filter + aggregate benchmark takes 44 µs
  instead of 56 µs, the shipping rule 127 µs instead of 150 µs.
- The result is converted to JSON in one pass, counting its size against
  `Options::max_result_size` while converting it, instead of measuring it first: returning the
  whole 200-order input (`$`) takes 236 µs instead of 271 µs.
- An evaluation sets up less before it starts: the system clock is read once, the first time
  `$now`, `$millis`, `$random` or `$shuffle` needs it, instead of twice at the start; the start
  time only with a timeout; and the input (`$$`) is kept in the root frame instead of being bound
  as a variable. Evaluating `1` takes 106 ns instead of 350 ns, the path benchmark 676 ns
  instead of 927 ns. Without `Options::now`, the timestamp is the clock when the evaluation
  first needs it rather than when it starts.

## [0.10.0]

Deep recursions fail with `D1011` instead of overflowing the stack: a recursion through a
higher-order function counts its depth, and WebAssembly's default depth limit leaves room for
V8's optimized frames.

### Changed

- `jlens-wasm`: the default evaluation depth limit (`maxDepth`) is 500 instead of 800. Once V8
  has optimized the module, its frames are about 1.6 times larger, and an audited recursion
  through an order-by, an object constructor, a group or a transform overflowed V8's stack below
  depth 800 with a `RangeError`, which leaves the instance unusable, instead of failing with
  `D1011`. The [WebAssembly guide](docs/src/guides/wasm.md#limits-and-memory) lists the depths
  measured.

### Fixed

- A recursion through a higher-order function whose lambda ends in a tail call
  (`function($n){ $map([$n], function($v){ $f($v) }) }`) overflowed the stack instead of failing
  with `D1011`: it aborted a native process, and raised a `RangeError` in WebAssembly. No
  expression stayed on the stack between two levels, so the depth never grew. Each call back
  from a native function (`$map`, `$filter`, `$reduce`, `$sort`, `$replace`...) now counts as a
  level of depth.

## [0.9.0]

Numbers and dates at the edges: a number that overflows to infinity and a date beyond
JavaScript's range fail with `D1001` where they arise, large numbers are formatted with every
digit, and the loops and recursions over floating-point numbers end on NaN and infinity.

### Changed

- A number that overflows to infinity fails with `D1001` where it overflows: the arithmetic
  operators (`1e308 * 10`, `1 / 0`), `$sum`, `$round` and `$parseInteger`. jsonata-js passes the
  infinity on, and JSON writes it as `null` in a result. `$average` of numbers whose sum
  overflows now gives their mean
  ([compatibility notes](docs/src/language/compatibility.md#evaluation)).
- `$fromMillis` fails with `D1001` for a date beyond JavaScript's range (±8.64e15 ms after the
  time zone), where jsonata-js writes "NaN" for every component. jlens used to write a year
  computed past the range (`$fromMillis(1e17)` was "0843-11-07T09:46:40.000Z") with NaN for the
  day of the year and the week. Within the range every component is exact, also near its ends,
  where jsonata-js writes NaN for the day of the year and the week
  ([compatibility notes](docs/src/language/compatibility.md#evaluation)).

### Fixed

- `$formatNumber` writes the digits of a number from 1e21 (`$formatNumber(1e21, '#,##0.00')` is
  "1,000,000,000,000,000,000,000.00"), where jsonata-js passes JavaScript's exponent notation
  through the picture ("1e,+21.00"). `$formatBase` writes every digit of a large number exactly:
  it used to stop at 2^128 (`$formatBase(1e300, 16)` was a run of `f`), and jsonata-js writes
  zeros below the number's precision in a radix that is not a power of two
  ([compatibility notes](docs/src/language/compatibility.md#evaluation)).
- `$formatNumber` with an exponent picture no longer loops forever on an infinite number (from a
  `Source`, or `1e308 * 10` before the change above), found by reviewing every loop and recursion
  over floating-point numbers.
- Parsing no longer overflows the stack on a lambda whose body is a long chain of conditions
  (`? :`, `?:`, `??`) when the lambda itself sits deep in the expression; found by fuzzing.

## [0.8.0]

Proven robustness and fast single evaluations: coverage-guided fuzzing found and fixed panics,
stack overflows and slow cases, and `evaluate` now reads only the parts of its input that an
expression reaches, natively and in WebAssembly.

### Added

- `Expression::evaluate_source` and the `jlens_core::input` module evaluate an input in another
  representation than `serde_json`: a `Source` writes one level at a time to a `Sink`, when the
  evaluation reaches it. A level that a source fails to read stops the evaluation with the new
  code `U1004` ([ADR 0010](docs/src/adr/0010-lazy-input.md)).

### Fixed

- `jlens lsp` keeps running when a bug makes a request panic: it answers that request with an
  `InternalError`, and logs a notification that panics, instead of stopping.
- Panics found by fuzzing: a date/time picture marker that starts with a comma
  (`$fromMillis(0, '[,2]')`) or gives fractional seconds a name presentation
  (`$fromMillis(0, '[fn]')`, now `D3133`) or a width beyond the string size limit
  (`'[Y,99999999999]'`, now `U1001`), `$parseInteger` with a picture whose digits are not
  ASCII on text with other characters (`$parseInteger('12', '##０')`), `$toMillis` with a year
  of dozens of digits (dates beyond JavaScript's range, ±8.64e15 ms, now give undefined, as in
  jsonata-js), and `$formatNumber`
  rounding a very large number to many decimals (`$formatNumber(1e300, '#.000…')`).
- A stack overflow and an endless loop found by fuzzing: numbers in words of a date field that a
  date beyond JavaScript's range leaves NaN (`$fromMillis(1e17, '[dw]')`, or a huge time zone
  offset), and letters for infinity (`$formatInteger(1e308 * 10, 'a')`). Both now write
  nothing, as roman numerals do; jsonata-js overflows its stack and loops forever.
- A long width with a grouping separator (`$fromMillis(0, '[D0:0,1000000]')`) took quadratic
  time: separators are now inserted in one pass. Found by fuzzing.
- Stack overflows found by fuzzing: recovering from hundreds of unclosed brackets
  (`parse_recover("((((…")`) copied the tree once per level, and a chain of thousands of
  operators (`1 + 1 + … + 1`) built a tree deep enough to overflow the stack when dropped.
- Nested `??` and `?:` no longer make the syntax tree grow exponentially: each copied its left
  side into a condition, so 22 levels of `((a ?: 1) ?: 1)…` built 29 million nodes. They now
  evaluate their left side once (jsonata-js evaluates it twice).

### Changed

- `Expression::evaluate` and the other entry points that take `serde_json` input read it
  lazily, one level at a time, converting only the objects and arrays the expression reaches
  ([ADR 0010](docs/src/adr/0010-lazy-input.md)). A path into the benchmark document takes 1.9 µs
  instead of 115 µs; expressions that read every item cost about as much as before. Variables
  given in `Bindings` are read the same way. `evaluate_document` is unchanged.
- `jlens-wasm`: `evaluate` reads its input object during the evaluation, one object or array at a
  time, instead of converting it through `JSON.stringify` first. A path into the benchmark
  document takes 8 µs instead of 310 µs; the other cases cost the same, within 3%. The input is
  still read as `JSON.stringify` reads it, but a cycle or a `BigInt` throws only when the
  expression reads the object or array that holds it. The package has a `snippets/` directory,
  for the JavaScript that reads the input.
- Converting an input document is about 20% faster, natively and in WebAssembly: the objects of
  a document share their keys instead of allocating each. `$each`, `$sift`, `$keys` and
  transforms no longer copy keys either.
- `jlens-wasm` is built with `opt-level = "s"` and `wasm-opt -Os` instead of `"z"` and `-Oz`:
  evaluations are 5–38% faster, and the module grows from about 410 to 460 KiB gzipped.
- `jlens-wasm`: the default evaluation depth limit (`maxDepth`) is 800 instead of 1,000. While V8
  recompiled the module, an audited recursion near 1,000 levels could overflow the JavaScript
  stack with a `RangeError` instead of failing with `D1011`. An expression nested more than 800
  levels deep needs a larger `maxDepth` to evaluate.
- `$fromMillis` fails with `D3132` for a picture marker whose component is unknown, also when it
  has a presentation (`'[Qx]'`), where it wrote nothing; jsonata-js writes "undefined".
- The nesting limit (1,000 levels, `U1001`) also counts the operators of a chain: a chain of
  more than 1,000 terms, such as `1 + 1 + … + 1`, is rejected. jsonata-js accepts about 2,000
  before its stack overflows.
- `$round` returns a very large number unchanged when rounding it to many decimals overflows
  (`$round(1e300, 20)` is `1e300`); jsonata-js returns `null`.
- `jlens-core`: `??` and `?:` parse to the new `NodeKind::Fallback` (with `FallbackOp`) instead
  of a `NodeKind::Condition`.

## [0.7.0]

Closer to the JSONata documentation: jlens stops reproducing three jsonata-js behaviours that
come from JavaScript rather than from the language.

### Changed

- Three jsonata-js quirks that expose JavaScript are no longer reproduced; the compatibility
  notes list them as differences. A regular expression applied to a value that is not a string
  (`x ~> /re/`) gives undefined again, instead of matching JavaScript's `String(value)`
  (`undefined`, `[object Object]`). `$formatNumber` with irregular grouping writes a separator
  only with a digit on its left: `$formatNumber(1234, '#,##,##0')` is "1,234", not "12,34,".
  `$substringBefore` and `$substringAfter` without `chars` give the string unchanged, instead of
  searching for the text "undefined".

## [0.6.0]

Bounded regular expressions and signed packages: a catastrophic regular expression now stops
within the timeout, the differential tests against jsonata-js reach regular expressions,
pictures and decoders, and the released packages prove where they were built.

### Added

- Released packages prove where they were built. The npm package `jlens-wasm` is published
  with provenance, and each binary archive of a GitHub release has a build attestation
  (`gh attestation verify <archive> --repo thkprado/jlens`); see the installation page.

### Fixed

- A regular expression that backtracks catastrophically, such as `/^(a+)+$/` on a long run of
  `a` followed by `!`, now stops within the evaluation's timeout (`D1012`) or when its
  cancellation token is cancelled (`U1003`). Before, a single match could outlast the timeout by
  minutes or more, in Rust, in the CLI and in WebAssembly. Matches run on `jlens-regress`, a
  fork of `regress` whose backtracker polls the limits (ADR 0009); without a timeout or a
  token, nothing changes.
- Regular expressions run on `regress` 0.12.0 instead of 0.10.5, with upstream's fixes: the
  position restored when a lazy loop backtracks, `i` case folding, nested and negated character
  classes, `\x` without hex digits. A pattern nested tens of thousands of levels deep overflowed
  the stack; patterns nested more than 256 levels are now a syntax error (`S0302`).
- Three differences from jsonata-js found by the differential tests. A regular expression
  applied to a value that is not a string (`x ~> /re/`) now matches the value converted to a
  string as JavaScript does (`undefined`, `[object Object]`, array items joined by commas),
  instead of giving undefined. `$formatNumber` with irregular grouping (`'#,##,##0'`) places the
  separators as jsonata-js does when the number has fewer digits than a grouping position.
  `$formatInteger` in letters (`'a'`, `'A'`) counts in floating point, so numbers above
  2^53 give jsonata-js's letters.
- `$formatInteger` in Roman numerals (`'I'`) of a huge number (`1e21`) tried to write an `M`
  per thousand, which ran past the timeout until memory ran out; it now fails with `U1001`
  beyond `Options::max_string_length`. jsonata-js overflows its stack.
- `$base64decode` reads each UTF-16 code unit of its argument as its low byte, as jsonata-js
  does in Node: a character outside Latin-1 may count as a Base64 digit (`Ĵ` as `4`) instead of
  being ignored.

## [0.5.0]

Guardrails for untrusted expressions and checked compatibility: a cap on the size of a result,
every size cap in the WebAssembly package and the CLI, safer releases, and fixes found by
comparing generated expressions with jsonata-js.

### Added

- A size limit on the result (`jlens-core`): `Options::max_result_size` (256 MiB of compact
  JSON by default) counts a value each time it appears, so an expression that nests the same
  object many times fails with `U1001` instead of exhausting memory when the result is
  converted. It also limits the arguments of host functions; `$string`, `$clone` and the
  transform operator check the JSON text they write against `Options::max_string_length`.

- The WebAssembly package takes every evaluation option of `jlens-core` except cancellation:
  `maxStringLength`, `maxArrayLength` and `maxResultSize` (`U1001`), `now` (milliseconds, a
  `Date` or an ISO 8601 timestamp) and `seed`.

- `jlens eval` and `jlens test` take the size caps: `--max-string-length`,
  `--max-array-length` and `--max-result-size` (`U1001`).

- A security policy, `SECURITY.md`: vulnerabilities are reported privately through GitHub.
  CI now checks the minimum Rust version (1.88) and, with `cargo-deny`, the advisories and
  licenses of the dependencies.

### Fixed

- `*` and `**` over an array nested in itself many times fail with `U1001` beyond
  `Options::max_array_length`, instead of aborting the process when memory runs out.

- Found by differential testing against jsonata-js: `$power(1, x)` and `$power(-1, x)` fail
  with `D3061` when `x` is missing, as `Math.pow` gives NaN there. `$substringBefore` and
  `$substringAfter` without `chars` search for the text "undefined", as jsonata-js does.

## [0.4.0]

Catching mistakes before they run: `jlens check` finds unknown functions, wrong arguments
and undeclared variables with the configuration the editors use, `jlens test` runs test cases,
and each release has prebuilt binaries.

### Added

- `jlens check` and the language service warn about calls of unknown functions (`W0202`, with a
  "did you mean" suggestion) and about calls with a number of arguments the function's
  signature does not accept (`W0203`). Host functions declared to the service, or in
  `jlens.json`, are known.
- They also warn about arguments whose known type the function's signature does not accept
  (`W0205`, as in `$length(1234)` or `$sum(items.name)` with string names), and, when variables
  are declared, about references to variables that are not (`W0204`).
- `jlens check` reads the `jlens.json` of the current directory, or the file given with
  `--config`: files get the schema, variables and host functions that the language server gives
  them. `--schema` replaces the configured schema, and `--path` gives an expression of the
  argument the configuration of a file path. The `config` module of `jlens-lsp` is public.
- `jlens test` runs files of test cases: an expression, and for each case an input, bindings
  and the expected result, undefined result or error code. It reports the failures as text, or
  with `--json` as one JSON object whose expected and actual outcomes have the shape of the
  `eval --json` envelope. A case file may fix `now` and `seed`.
- Each GitHub release has prebuilt `jlens` binaries for Linux (x86-64 and ARM64, static musl
  builds), macOS (Intel and Apple silicon) and Windows (x86-64), with a `SHA256SUMS` file;
  `cargo binstall jlens-cli` installs them.

## [0.3.0]

A language server for editors, reproducible evaluations, and a command line made for scripts
and other programs.

### Added

- Language server: `jlens lsp` (crate `jlens-lsp`) offers completion, diagnostics, hover and
  signature help to editors. A `jlens.json` per workspace folder maps file patterns to a
  schema, variables and host functions. See the editors guide and ADR 0007.
- Reproducible evaluations (`jlens-core`): `Options::now` fixes the timestamp of `$now()` and
  `$millis()`, and `Options::seed` seeds `$random()` and `$shuffle()`.
- `jlens eval --json` prints one JSON envelope per evaluation on standard output:
  `{"ok":true,"result":…}`, `{"ok":true,"undefined":true}` or `{"ok":false,"error":{…}}`,
  with the error's code, message, position, line and column. An input document that is not
  valid JSON is reported with the new code `U2001`. With `--ndjson`, each envelope also
  carries `line`, the number of its input line. See ADR 0008.
- `jlens eval --now TIME` and `--seed N` fix the clock and the random generator, so that a
  command can be replayed with the same output.
- `jlens check -f` takes several files and glob patterns (expanded by `jlens`), and
  `--deny-warnings` makes warnings fail with exit code 1.
- `jlens errors [CODE] [--json]` lists the error and warning codes, or describes one.
- Cancellation (`jlens-core`): a `CancelToken` passed in `Options::cancel_token` stops an
  evaluation from another thread, with the new code `U1003`.
- Size limits (`jlens-core`): an evaluation that builds a string longer than
  `Options::max_string_length` (256 MiB by default) or an array longer than
  `Options::max_array_length` (16,777,216 items) fails with `U1001` instead of running out
  of memory.

### Changed

- `Options` (`jlens-core`) is `#[non_exhaustive]`, so new options can be added without a
  breaking change. Build it with `Options::new().timeout(..).max_depth(..)` instead of a struct
  literal; its fields stay public.
- `jlens check --json` prints one compact array for all the files, and each diagnostic
  carries `file`, `line` and `column`.
- `jlens eval` fails with exit code 2, instead of waiting, when it would read its input from a
  terminal.

## [0.2.0]

Host functions: the application can give expressions its own functions, in Rust, in the
language service and in JavaScript.

### Added

- Host functions (`jlens-core`): the application provides its own functions through
  `Bindings::function`, with an optional signature that is checked like a built-in function's.
  They work with higher-order functions, partial application and `~>`, and take precedence over
  built-in functions of the same name. See ADR 0006.
- Language service (`jlens-schema`): `LanguageService::with_function` declares host functions
  (`FunctionDecl`), which completion, hover and signature help show like built-in functions.
- WebAssembly: JavaScript functions in the bindings, and `Expression.registerFunction`, are
  called as host functions. Their exceptions are rethrown as is; a function that returns a
  promise fails with the new code `U1002`. `LanguageService` takes host function declarations
  as a third argument.
- Web editor: an example selector, with the samples of try.jsonata.org (Invoice, Address, Schema,
  Library and an adapted Bindings) next to the store order rule. The chosen example is kept in
  the address (`#invoice`).

### Changed

- Language service: a call to a declared variable or host function that has the name of a
  built-in function is no longer typed as the built-in's result.
- WebAssembly: bindings that are a function, rather than an object, are a `TypeError`.

## [0.1.1]

No change to the language or the APIs.

### Changed

- The examples in the API documentation (`jlens-core` annotations, the `jlens-schema` overview),
  the book, the fixtures and the web editor use an online store order.
- `cargo xtask wasm-test` prints the browser's console when the browser tests hang.

### Fixed

- Web editor: the text cursor is visible in dark mode.

## [0.1.0]

The first release.

### Language (`jlens-core`)

- A complete JSONata 2.2 engine, ported from jsonata-js 2.2.2: paths, predicates, sorting,
  grouping, the parent operator, positional and context bindings, functions and closures,
  partial application, function composition, transforms, regular expressions (ECMAScript
  syntax), and every built-in function. It passes 1,688 of the 1,690 cases of the official test
  suite; the other two are documented overrides.
- Recovering parsing (`parse_recover`) with diagnostics, and a public syntax tree with node ids
  and spans.
- Evaluation audits: a `Tracer` trait, audit trees at the `decisions` or `full` level with
  capture bounds, explanations, JSON Lines event logs, and an optional `tracing` integration.
  Labels and messages for checks come from `/** @label ... @message ... */` annotations.
- `Document`, to convert an input once and evaluate many expressions against it.
- Guardrails: timeouts, depth limits, a nesting limit, and stack checks, so deep recursion
  fails with an error instead of crashing.

### Schemas and editor support (`jlens-schema`)

- Schema inference from sample documents, overrides, and JSON Schema 2020-12 import and export.
- A language service: completion, diagnostics (including unknown fields, with suggestions),
  hover and signature help.

### Command line (`jlens-cli`)

- `jlens eval` (with NDJSON streaming, `--filter`, `--explain`, `--audit` and `--trace-log`),
  `jlens check`, `jlens functions`, `jlens schema infer` and `jlens schema complete`, and
  `jlens ast`.

### Browser (`jlens-wasm` on npm)

- An ES module with TypeScript declarations: `Expression`, `Document`, `LanguageService`,
  `inferSchema`, `parseRecover` and `functions`. Offsets are in UTF-16 code units.
- `examples/web-editor`: a CodeMirror 6 editor with completion, diagnostics, live results,
  explanations and an audit tree viewer.

### Documentation

- The jlens book: a language reference with verified examples, and guides for the CLI, the
  crates, WebAssembly, auditing and schemas, plus the architecture, performance and decision
  records.

[Unreleased]: https://github.com/thkprado/jlens/compare/v0.41.0...HEAD
[0.41.0]: https://github.com/thkprado/jlens/compare/v0.40.0...v0.41.0
[0.40.0]: https://github.com/thkprado/jlens/compare/v0.39.0...v0.40.0
[0.39.0]: https://github.com/thkprado/jlens/compare/v0.38.0...v0.39.0
[0.38.0]: https://github.com/thkprado/jlens/compare/v0.37.0...v0.38.0
[0.37.0]: https://github.com/thkprado/jlens/compare/v0.36.0...v0.37.0
[0.36.0]: https://github.com/thkprado/jlens/compare/v0.35.0...v0.36.0
[0.35.0]: https://github.com/thkprado/jlens/compare/v0.34.0...v0.35.0
[0.34.0]: https://github.com/thkprado/jlens/compare/v0.33.0...v0.34.0
[0.33.0]: https://github.com/thkprado/jlens/compare/v0.32.0...v0.33.0
[0.32.0]: https://github.com/thkprado/jlens/compare/v0.31.0...v0.32.0
[0.31.0]: https://github.com/thkprado/jlens/compare/v0.30.0...v0.31.0
[0.30.0]: https://github.com/thkprado/jlens/compare/v0.29.0...v0.30.0
[0.29.0]: https://github.com/thkprado/jlens/compare/v0.28.0...v0.29.0
[0.28.0]: https://github.com/thkprado/jlens/compare/v0.27.0...v0.28.0
[0.27.0]: https://github.com/thkprado/jlens/compare/v0.26.0...v0.27.0
[0.26.0]: https://github.com/thkprado/jlens/compare/v0.25.0...v0.26.0
[0.25.0]: https://github.com/thkprado/jlens/compare/v0.24.1...v0.25.0
[0.24.1]: https://github.com/thkprado/jlens/compare/v0.24.0...v0.24.1
[0.24.0]: https://github.com/thkprado/jlens/compare/v0.23.0...v0.24.0
[0.23.0]: https://github.com/thkprado/jlens/compare/v0.22.0...v0.23.0
[0.22.0]: https://github.com/thkprado/jlens/compare/v0.21.2...v0.22.0
[0.21.2]: https://github.com/thkprado/jlens/compare/v0.21.1...v0.21.2
[0.21.1]: https://github.com/thkprado/jlens/compare/v0.21.0...v0.21.1
[0.21.0]: https://github.com/thkprado/jlens/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/thkprado/jlens/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/thkprado/jlens/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/thkprado/jlens/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/thkprado/jlens/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/thkprado/jlens/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/thkprado/jlens/compare/v0.14.0...v0.15.0
[0.14.0]: https://github.com/thkprado/jlens/compare/v0.13.0...v0.14.0
[0.13.0]: https://github.com/thkprado/jlens/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/thkprado/jlens/compare/v0.11.1...v0.12.0
[0.11.1]: https://github.com/thkprado/jlens/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/thkprado/jlens/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/thkprado/jlens/compare/v0.9.0...v0.10.0
[0.9.0]: https://github.com/thkprado/jlens/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/thkprado/jlens/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/thkprado/jlens/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/thkprado/jlens/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/thkprado/jlens/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/thkprado/jlens/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/thkprado/jlens/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/thkprado/jlens/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/thkprado/jlens/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/thkprado/jlens/releases/tag/v0.1.0
