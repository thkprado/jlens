# 0006 — Host functions with a JSON boundary

**Status:** Accepted; extended by [ADR 0011](0011-host-callbacks.md), which lets host functions
call the functions they receive. Amended in 0.25: host functions are looked up when no frame
holds a name ([below](#amendment-host-functions-looked-up-on-a-miss-025)); and in 0.41: a function
may take its arguments from the call, and a package keeps few errors
([below](#amendment-what-a-calls-arguments-and-errors-keep-041-15)).

## Context

jsonata-js lets applications pass their own functions in the bindings of an evaluation, or
register them on an expression with `registerFunction`. Rule engines use this to reach data and
services the document does not hold: rate tables, currency conversion, lookups. jlens had no
equivalent, because `Bindings` held only JSON values.

A host function has to fit four constraints:

- `Expression` is `Send + Sync`, and `Bindings` is too. Applications share both between threads.
- The run-time `Value` (ADR 0003) is internal. It is built on `Rc`, so it is not `Send`. It also
  carries the sequence flags of jsonata-js, which a host should not have to know about.
- Evaluations never mutate their input, and a `Document` is shared between evaluations.
- Without a tracer, the evaluator must not get slower (ADR 0004).

Options considered for the values that cross the boundary:

1. **Expose `Value`**, with accessors. This is the fastest option, with no conversion, and
   callbacks are possible. But it makes the internal model, its flags and its `Rc`s a public API.
2. **A new public value type.** It needs a conversion anyway, and adds a third value model next
   to `serde_json::Value` and the internal one.
3. **`serde_json::Value`**, with `None` for *undefined*. This is the type of documents, results
   and variable bindings already, and every Rust JSON tool works with it.

## Decision

- **The boundary is JSON.** A `HostFunction` wraps an
  `Arc<dyn Fn(&[Option<JsonValue>], &HostCall) -> Result<Option<JsonValue>> + Send + Sync>`.
  Arguments are converted with the same rules as results (`JSON.stringify`): a function argument
  arrives as `None`. The context value is converted only when the function asks for it
  (`HostCall::input`), since it can be the whole document.
- **Optional signatures** reuse the parser and validator of the built-in functions. A validated
  call behaves like a call to a built-in: same type errors, same context substitution. A
  function without a signature declares its arity, which plays the part of a JavaScript
  function's `length` for higher-order functions and partial application.
- **Bindings hold values and functions.** A name holds one or the other: binding one replaces the
  other. Each evaluation binds the host functions in its root frame next to the variables. So they
  take precedence over built-in functions of the same name, as in jsonata-js. (Since 0.25 they
  are looked up when no frame holds a name, with the same precedence: see the amendment.)
- **Function values** gain a `Host` variant. Partial application of built-in functions is
  generalized to host functions: `Partial` holds the target function.
- **Errors** are `jlens_core::Error`s with a code chosen by the host. As for any error, the call
  site fills in the position and token when the error has none.

## Consequences

- `Bindings` and `HostFunction` are `Send + Sync`. In WebAssembly, JavaScript functions are not
  `Send`, so the bindings refer to them indirectly, through a registry local to the evaluation.
- In WebAssembly, `this` is `undefined`, where jsonata-js passes the context value. Passing it
  would convert the context value to JavaScript at every call, which is the whole document for
  a call at the top of the expression. A signature with `-` passes it as an argument instead.
  An exception thrown by a JavaScript function is kept, and the evaluation rethrows it as is. A
  promise is refused (`U1002`), since evaluation is synchronous.
- Each call copies its arguments and its result. For the functions that rule engines call, which
  take a few scalars, the cost is small. It is large only for a function that receives a large
  array or object.
- A host function cannot call a JSONata function it receives as an argument. A later decision can
  add a callable handle, or a public value type, without changing the functions written against
  this API. [ADR 0011](0011-host-callbacks.md) added that handle (`HostCall::function`) in 0.13.0.
- The evaluator's hot path only gains match arms. Tracing needs no new event: a host call is a
  function call node, with its `enter` and `exit` events.
- Host functions run to completion. The evaluation's timeout is checked again once they return: at
  each return since 0.41 #11, where it waited for the next of its reads of the clock, 256 steps
  apart ([ADR 0018](0018-step-limit.md)). An error of the function's own comes before it.

## Amendment: host functions looked up on a miss (0.25)

### Context

Each evaluation bound every host function in its root frame before it started, a
`HostFunction` cloned and its name allocated, called or not. The Java package measured it
(ADR 0021, 0.25 #7): about 0.09 µs per function per evaluation, and in Rust `$a + $b` took
2.82 µs with sixteen functions bound against 0.39 µs with none. A rule engine that binds dozens
of functions paid microseconds for each rule, in every package.

### Decision

The root frame looks a name up among the bindings' host functions when no frame holds it,
before the built-ins, and keeps the value it finds, as it keeps a built-in's. The precedence
does not change: a variable, of the bindings or a document bound by `evaluate_document_with`,
is in the root frame and found first; then the host functions; then the built-ins. A function
bound by the expression or by a lambda's parameter is in a nearer frame. The value kept makes
`$f = $f` hold, wherever in the expression each `$f` is.

### Consequences

- An evaluation pays only for the host functions it names, once each. On the maintainer's
  Windows machine, `$a + $b` takes 0.40 µs with one, four or sixteen functions bound, against
  0.39 µs with none; `$add(1, 2)` with sixteen bound 0.75 µs instead of 3.11.
- A name that no frame holds costs a lookup in the bindings' functions before the built-ins,
  once per evaluation and name, since the value is kept.
- Every lookup carries the bindings to the root frame, which a name found in a nearer frame
  never reaches, yet costs: `cargo xtask ab` against 0.24.0, built aligned, put `recursion`
  (`$f(15)`, about 2,000 calls of a lambda) 2.5 to 5.6% slower in every mode, the other cases
  within 2% (0.25 #15). Inlining `Frame::lookup` and `variable` brings it to about 2% (between
  1.2 and 2.6% over nine builds, by the fastest round); 0.24.0 rebuilt is within 1.1% of
  itself. The rest stays: keeping the functions in the root frame instead would tie the
  bindings to the lifetime of the values. (Undone in 0.26, below.)

### Follow-up: the functions in the root frame (0.26 #2)

Built as an application builds it, without the alignment flags, the 0.25 code ran `recursion`
4.0% slower than 0.24.0 with `evaluate` and 2.9% against a `Document`. The root frame now holds
the host functions itself: `Bindings` keeps them behind an `Arc`, which the root frame clones,
and holds `None` when there are none. The lifetime of the values is not involved, since the
frame owns its share of them. `Frame::lookup` and `variable` take no bindings again and are no
longer marked `#[inline]`, as in 0.24.0. The precedence and the value kept do not change.
Since 0.26 #11, `Bindings` itself holds `None` until its first function, so that empty bindings,
which a host may build at each call, allocate nothing (26 ns with mimalloc).

- `cargo xtask ab v0.24.0 .` puts `recursion` within 1.1% in both modes, built aligned or not
  (`evaluate` +0.7% unaligned and +1.0% aligned, `document` +0.5% and +1.1%), and every other
  case within 2.3%. One unaligned run against a `Document` gave `recursion` +8.8%; two more
  runs of the same build gave +0.1% (the case alone) and +0.5%.
- An evaluation with host functions pays one atomic increment and decrement of the `Arc`;
  `$a + $b` still takes 0.38 to 0.39 µs with none, one or sixteen bound, and `$add(1, 2)` with
  sixteen 0.72 µs, as before within 1%.
- Cloning `Bindings` shares the functions' map instead of copying it; adding or removing a
  function on a clone copies the map then, as cloning did before.

### Follow-up: the variables of a frame (0.26 #18)

A call of a lambda makes a frame, and each frame held its variables in a hash table: a seed for
its hasher, read through a thread-local, an allocation, control bytes to set and a hash per name,
for one or two names. A frame now holds up to eight variables in a list and moves them to a table
at the ninth, as the root frame does when a host binds many. `recursion` takes about 21% less
time under Linux and 4.6% less on Windows, and the difference between two calls that [0.26 #17
could not explain](https://github.com/thkprado/jlens/blob/main/docs/notes/perf-0.26.md#recursion-and-the-frames-026-18) is gone.

The cost falls on frames with many names: a block with eight or more takes 4 to 12% longer, 0.1 to
0.2 µs on twenty lookups, as searching eight names of one length costs more than hashing one,
while up to four names take 7 to 8% less. Eight was kept for that: most frames hold far fewer.

### Follow-up: a lambda's frame (0.26 #20)

A frame of a call now holds the list that carried the arguments and a reference to the function,
whose parameters name them, instead of a list of its own with a copy of each name. The function is
an `Rc` of the evaluation, not the `Arc<LambdaDef>` of the syntax tree, as a count on the tree is
one cache line for every thread. A name the body binds in that frame moves it to the list of
names. Of two parameters of one name the last holds, as when they were bound in turn. A call makes
two allocations instead of four, and takes no share of the tree: `recursion` takes 18 to 20% less
time on Windows, 8 to 10% less under Linux, and 44% more evaluations on eight threads
([performance notes](https://github.com/thkprado/jlens/blob/main/docs/notes/perf-0.26.md#a-lambdas-frame-026-20)).

The new reference from a frame to its function makes no new cycle that an evaluation would keep:
the function reaches the frame's parent, which the frame holds anyway, and its input, made before
the frame. Any other way back goes through a frame's variables, and a frame holding a function, an
array or an object is on the list that is cleared when the evaluation ends.

### Follow-up: names kept in place (0.27 #7)

The other frames kept a copy of each name, an allocation per binding. A name of up to 14 bytes now
stays in the list's entry, and a frame with one name holds it with no list, so that a block of one
name makes no allocation for its frame's variables. An `Arc<str>` in the syntax tree, the other
candidate, was not built: it would count on one cache line for every thread at each binding, what
0.26 #20 took out. A name of 15 bytes or more takes one pointer, so one allocation more than
before; the list a one-name frame no longer makes pays it back. The name is 16 bytes, not 24 as a
`Box<str>` beside 22 bytes would take: at 24, a frame's variables fill their type and `recursion`,
which binds no name, took 3.5% more with `mimalloc`
([performance notes](https://github.com/thkprado/jlens/blob/main/docs/notes/perf-0.27.md#names-in-a-frame-027-7)).

## Amendment: what a call's arguments and errors keep (0.41 #15)

### Context

A review of the packages found three faults at this boundary, each in more than one of them:

- **The arguments took memory that no limit counts.** Each was made a `serde_json::Value`, which the
  package then turned into a value of its language. One takes 72 bytes here, a number too, as the
  objects keep the order of their fields. An object of ten lists of a million ones, 20 MB of JSON
  text where `max_result_size` allows 256 MiB, took 1,176 MiB of native memory as the argument of a
  Java function, and 392 as the evaluation's result.
- **The errors that a host function caught were kept until the evaluation ended.** A package keeps
  the exception that an error on its way through the evaluation stands for, and kept them all:
  400,000 caught by a Java function held 406 MiB of the heap and 192 of native memory. Python and
  WebAssembly compared each new one with all of those, so that twice as many took four times as long.
- **An error of the evaluation's own, let through by a host function, had no place** in Python and
  WebAssembly. A function called with arguments that its signature refuses fails with an error that
  gets its position, its token and the function's name on its way through the expression, and a host
  function that calls it is not in the expression: its exception was made before the error had any.

### Decision

1. **A function may take its arguments from the call.** `HostFunction::from_call` and
   `from_call_with_signature` make one that is given nothing but the call: `HostCall::argument_to`
   writes an argument with a `Builder` ([ADR 0017](0017-result-builder.md)), as `evaluate_document_to`
   writes a result, and `Callable::call_to` so writes the result of a function that it calls. The
   packages make theirs this way. A function made by `HostFunction::new` or `with_signature` is
   still given JSON, which the call writes in the same way, with the builder of JSON values, before
   the function runs. The arguments written count together against `max_result_size`, as they did.
2. **A package keeps the last exception, and the last eight errors of the functions that its host
   functions called.** An evaluation has one error on its way at a time, so the exception that an
   error stands for is the last that a host function threw. An error of a function that a host
   function called may be thrown again by it later: among the last eight it is that error, with its
   code and its place; an older one is an exception of the host function's own.
3. **Such an error that is let through gets the place of the host function's call**, and its message
   the function's name, if it has none. In Python and WebAssembly it is the same object. A Java
   exception does not change once made, so that one which lacks a place is thrown anew.

Set aside: a weak reference to each error, which would keep one for as long as the host function
does. Python's own exceptions take none, and what they hold waits for the collector in the others.

### Consequences

- That object takes 392 MiB as an argument too. A list of ten million numbers takes 564 in Java, where
  it took 1,280, and 536 in Python, where it took 992; one of three million in WebAssembly makes the
  module grow to 144 MiB, where it grew to 234. A Rust application gains the same with a builder of
  its own.
- What a host function *gives* still goes through a `serde_json::Value`: its result, and the arguments
  of a function that it calls. Ten million numbers take 992 to 1,084 MiB there, in Java and in Python.
  The core would read them into its own values with a reader that the application drives, as
  `input::Source` is for the input; no use is known where it shows.
- A host function that keeps more than eight errors, to throw an old one again, has it told as its own:
  the same object, without a place that it did not have.
