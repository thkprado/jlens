# Rust crate

`jlens-core` is the JSONata engine. `jlens-schema` adds schema inference and the language
service; see the [schema guide](schema.md). This chapter covers `jlens-core`. Its API reference
is on [docs.rs](https://docs.rs/jlens-core).

```toml
[dependencies]
jlens-core = "0.41"
serde_json = "1"
```

The snippets in this chapter come from `crates/jlens-core/tests/guide.rs`, which runs them as
tests.

## Compile once, evaluate many times

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:quick_start}}
```

[`Expression::compile`](https://docs.rs/jlens-core/latest/jlens_core/struct.Expression.html#method.compile)
parses the expression and prepares it for evaluation. A compiled expression is immutable and
cheap to clone. Keep it, and evaluate it as often as needed, from any thread (see
[Threads](#threads)).

Documents and results are `serde_json::Value`s. Object fields keep their order (jlens enables
`serde_json`'s `preserve_order`). Variables come from
[`Bindings`](https://docs.rs/jlens-core/latest/jlens_core/struct.Bindings.html): `$kind` above.
Bindings can also be collected from `(String, Value)` pairs, such as the fields of a JSON object.

### Undefined

JSONata distinguishes *nothing* (an empty sequence) from `null`. In the API, nothing is `None`,
both for the input and for the result:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:undefined}}
```

## Guardrails

Expressions can recurse and loop. Bound their cost with
[`Options`](https://docs.rs/jlens-core/latest/jlens_core/struct.Options.html), especially for
expressions that users write:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:options}}
```

The default depth limit is 50,000 levels natively; the stack grows as needed. There is no
default timeout. Expressions nested more than 1,000 levels deep (counting each operator of a
chain such as `1 + 2 + 3`) are rejected when compiled (`U1001`), and so is a value nested more
than 1,000 levels of arrays and objects deep when it is returned, compared, serialized or searched
by `**`. A string longer than `Options::max_string_length` (256 MiB), an array longer
than `Options::max_array_length` (16,777,216 items) or a result larger than
`Options::max_result_size` (256 MiB of JSON text) stops the evaluation with `U1001`
instead of exhausting memory, and so does a regular expression's match that holds more entries
to backtrack to than `Options::max_backtrack_stack` (7,864,320). See [Guardrails](../architecture/evaluator.md#guardrails).

A timeout reads the clock every 256 steps (defined below), so it costs almost nothing, and
fires at most 256 steps late; a regular expression reads it at each of its checks. It is read too
after each call of a host function, and after the reads of a [`Source`](#other-input-representations),
up to 16 of them together while they are quick, as those take as long as your code does. Being a
clock, it lets the same evaluation pass on a fast machine and fail on a slow one. `Options::max_steps` is a budget that does not depend on the machine: each node
evaluated is a step, and so is each function a built-in or a host function calls back, each
1,024 steps of compiling or matching a regular expression, and each 1,024 values a walk over arrays
and objects visits (`=`, `$string` or `**`, for example). The same expression, input and options take
the same steps everywhere, natively and in WebAssembly, with or without a tracer, and fail with
`U1006` once the budget is spent. The header of an [audit](#explaining-results) reports the
steps an evaluation took (`steps`), to set a budget from. A range, `$sort` and `$string`
count the values they build or visit in the same way, and `$eval` the bytes and the syntax tree of the
text it parses. The limit does not bound the work inside one step, which
the size limits bound: a string built within `max_string_length` (`$join`, `$pad`), a copy such
as `$reverse`'s, reading the input; nor the work a host function does in its own code.
For the same outcome on every platform, set `max_depth` too, since its default differs in
WebAssembly. See [ADR 0018](../adr/0018-step-limit.md).

### Cancellation

A [`CancelToken`](https://docs.rs/jlens-core/latest/jlens_core/struct.CancelToken.html) stops an
evaluation from another thread, for example when the request that started it goes away. Clones
of a token share one flag:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:cancel}}
```

The evaluation checks the token at every step and fails with `U1003`. A host function that is running finishes first. A cancelled token stays cancelled, so
create one per job.

### Reproducible results

`$now()` and `$millis()` read the system clock once per evaluation, and `$random()` and
`$shuffle()` draw from a generator seeded from it. Fix both in `Options` to get the same result
from the same expression, input and options, for tests or for replaying a decision:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:reproducible}}
```

A seed reproduces results with the same version of jlens, on any platform; it does not
reproduce the numbers jsonata-js draws from `Math.random()`.

## Errors

Every error has a stable [code](../language/errors.md): `S0xxx` for syntax errors, `T` for
type errors, `D` for dynamic errors, `U1001` for size limits and `U1006` for the step limit.
Match on the code, not on the message:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:errors}}
```

`position` matches jsonata-js: a UTF-16 offset, usually just after the offending token. `span`
is a byte range, for slicing the source in Rust. Errors serialize to JSON with their code,
message and details.

## Host functions

The application can provide its own functions, called from expressions like built-in ones. Bind
a [`HostFunction`](https://docs.rs/jlens-core/latest/jlens_core/struct.HostFunction.html) with
`Bindings::function`:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:host_functions}}
```

- **Arguments and results are JSON.** `None` stands for *undefined*. A function passed as an
  argument (such as a lambda) arrives as `None`; `HostCall::function` gives a handle to call it
  ([below](#functions-as-arguments)).
- **Arguments in a form of your own.** A `serde_json::Value` takes 72 bytes for each number, which
  shows in a list of millions. A function made with `HostFunction::from_call` takes its arguments
  from the call instead: `HostCall::argument_to` writes each with an
  [`output::Builder`](https://docs.rs/jlens-core/latest/jlens_core/output/trait.Builder.html), as
  `evaluate_document_to` writes a result, and `Callable::call_to` the result of a function it
  calls. The packages for the other languages give theirs so.
- **Signatures** use the [notation of the built-in functions](../language/programming.md#signatures).
  `HostFunction::with_signature` checks the arguments before each call, with the same errors
  (`T0410`, `T0412`). A parameter with `-` takes the context value when the argument is missing.
  `HostFunction::new(arity, ...)` skips the check and passes the arguments as given.
- **The arity** tells higher-order functions how many arguments to pass: `$map` passes the index
  only to functions with two parameters or more. Partial application (`$shipping(?, 'north')`)
  uses it too.
- **The context value** is available through `HostCall::input`, which converts it to JSON only
  when called.
- **Errors** returned by the function stop the evaluation. Give them a code of your own and a
  `message` detail. Like other errors, they get the position and token of the call.
- **Bindings take precedence** over built-in functions of the same name, as in jsonata-js. A
  name holds a value or a function: binding one replaces the other.

Host functions are `Send + Sync`, so bindings that hold them can be shared between threads. A
host function runs to completion: a [timeout](#guardrails) is checked again once it returns, and
each time it calls a function it received.

### Functions as arguments

A host function can call a function it receives, such as a fallback or a step to retry.
`HostCall::function(i)` gives a
[`Callable`](https://docs.rs/jlens-core/latest/jlens_core/struct.Callable.html) for argument `i`
when it is a function: a lambda, a built-in function, a partial application, a chain or another
host function.

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:host_callbacks}}
```

- **The call is part of the evaluation**, as when `$map` calls its function. The context value
  is `null`, and a lambda keeps the variables of its definition. The call counts as a level of
  depth, so a recursion through a host function ends with `D1011`; it checks the timeout and the
  cancellation token; its result is limited by `max_result_size`. An audit shows its steps under
  the host function's call.
- **Arguments and the result are JSON**, as for the host function itself. A sequence comes back
  as an array or a single value; a function crosses as `None`, in both directions.
- **Errors come back as `Err`**, with their codes and positions. The host function can handle
  them, or return them, which ends the evaluation.
- **The handle borrows the call**: it cannot be kept and called after the host function returns.

## Many expressions, one document

Each `evaluate` call converts the parts of its input document that the expression reads into
jlens's internal representation, one level at a time: a path step reads its one field of an
object, other operations the object's whole level. An expression that reads most of a document of a few dozen kilobytes (a filter over
every item, say) spends more on that conversion than on the rule. To evaluate several rules
against the same document, convert it once into a
[`Document`](https://docs.rs/jlens-core/latest/jlens_core/struct.Document.html):

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:documents}}
```

`Document::parse` reads JSON text straight into the internal representation, and
`Document::new` converts a `serde_json::Value`. A `Document` is not `Send`: use it on the thread
that created it. [Performance](../architecture/performance.md) has measurements.

A `MemoryBudget` limits what the documents of all threads hold together:
`Document::parse_within` counts what a conversion allocates before it does, and fails with `U1001`
on the one that would pass the limit. Where each thread keeps its conversions of the documents that
the threads share, for its next evaluations, a budget made with `MemoryBudget::shedding` has them
make room before it refuses: the thread it would refuse drops some of its own, and then the others
do, each where it calls `MemoryBudget::give_way`.

### Fields that are `null`

JSONata tells a field whose value is `null` from a field that is not there: `discount > 10`
fails with `T2010` when `discount` is `null`, and gives nothing when the document has no
`discount`. An application whose documents write `null` for "no value" can have them read
without those fields, rather than rewrite their text first:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:document_nulls}}
```

`Document::parse_with` reads JSON text as its `DocumentOptions` say: `cut` by what the
expressions [read](#the-fields-an-expression-reads), as `Document::parse_cut` does, counted
`within` a `MemoryBudget`, as `Document::parse_within` does, and with `drop_null_fields`. An
object's member whose value is `null` is then not kept, at any depth, in a part read whole or
cut, as if the text did not write it: `$exists(discount)` is `false`, `$keys` does not list it,
it holds no memory, and of a key the text repeats, the last value that is not `null` is kept. A
`null` item of an array stays, as its place counts, and so does a document that is `null`; an
object left with no member stays, as `{}`. Only JSON text is read so: `Document::new` and
`Document::from_serialize` keep what their values hold, as do the inputs that are not documents.

### Documents built from Rust values

An application that keeps its state in Rust types and evaluates a few expressions each time it
changes needs no `serde_json::Value` in between: `Document::from_serialize` serializes any
`Serialize` value straight into a document
([ADR 0019](../adr/0019-documents-from-rust-values.md)). It builds the document that
`Document::new(&serde_json::to_value(&state)?)` builds, in about half the time, and fails
where `to_value` fails (a map key that is not a string, number or boolean, say).

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:from_serialize}}
```

An application that evaluates only a few times per state can skip the document: a
[`Source`](#other-input-representations) written over its types reads only the fields an
expression reaches, and `Expression::evaluate_source` evaluates against it. For ten records of
twenty fields, one expression takes 1.5 µs that way, against 11.6 µs for building the document and
evaluating; four take half the time that they take with the document, and ten take about the same
([Performance](../architecture/performance.md#documents-built-from-rust-values)).

A variable of `Bindings` is a `serde_json::Value`, and each evaluation against a document converts
what the expression reads of it ([what an expression reads](#the-fields-an-expression-reads), analysed
once for each expression): nothing of a variable it does not read, and all of one it uses whole.
To bind a value that is already in a document (each record in turn, as `$self`), take its part
with `Document::pointer`, a JSON Pointer as `serde_json::Value::pointer` reads it, and bind it
with `Expression::evaluate_document_with`. The part shares the document's values, so binding it
costs nothing, and the evaluation leaves it as it was, transforms included:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:document_variables}}
```

For an expression that runs on its variables alone, `Document::undefined()` stands for no input,
as `None` does in `Expression::evaluate`.

## Other input representations

An input held in another representation than `serde_json` (another JSON library, a database
row, a host language's objects) can be read the same way, one level at a time, without being
converted first. Implement
[`input::Source`](https://docs.rs/jlens-core/latest/jlens_core/input/trait.Source.html) for
it, and evaluate with `Expression::evaluate_source`; implement its `read_field` too when the
representation looks up one field for less than it reads a whole object, and its `length` and
`read_item` when it reads one item of an array for less than the whole array. The documentation of the
[`input`](https://docs.rs/jlens-core/latest/jlens_core/input/index.html) module has an
example. A level that the source fails to read stops the evaluation with `U1004`. Under a timeout, a
read that may take long can ask `Sink::time_left` how long it has, and return the error of
`Sink::check_limits` once that has passed, for the evaluation to fail with `D1012`. The WebAssembly
package reads JavaScript objects this way.

A result can be written into another representation the same way, without building a
`serde_json::Value` first ([ADR 0017](../adr/0017-result-builder.md)). Implement
[`output::Builder`](https://docs.rs/jlens-core/latest/jlens_core/output/trait.Builder.html), and
evaluate with `Expression::evaluate_source_to` or `evaluate_document_to`: they give the result to
a closure, which writes it with the builder, within the size limit of a result. The
documentation of the
[`output`](https://docs.rs/jlens-core/latest/jlens_core/output/index.html) module has an
example.

## The fields an expression reads

`Expression::reads` tells which fields of its input and of each binding an expression may read,
without evaluating it ([ADR 0016](../adr/0016-fields-read.md)): an application can fetch only
those from a database, or know which rules depend on a field. The answer is a
[`Reads`](https://docs.rs/jlens-core/latest/jlens_core/reads/struct.Reads.html), a tree of field
names for the input and for each binding; `union` combines the answers of several expressions.

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:reads}}
```

- **The answer is an upper bound.** On its input and bindings cut by its reads (`Read::cut`), an
  expression gives the same result, or fails with the same error code. Where the analysis cannot
  follow a value, under `*` or `**`, in a constructed object or in the result, it reads the value
  whole (`true` in the JSON form).
- **A host function can read the context of its call** through `HostCall::input`, so a call to
  one reads that context whole: the whole input, at the top of an expression. Mark a function
  that does not with `HostFunction::without_input`, and analyse with `Expression::reads_with`,
  given the bindings: a call to it then reads only its arguments, and `HostCall::input` gives
  `None`. A parameter with `-` in its signature still reads the context it may take.
- **Without the bindings, any variable of yours may be a function.** One that the expression puts
  in an object, or passes to a function of its own, may be what a later call reaches, which then
  reads its context whole: `($by := {'net': $net, 'in': $currency}; ($by.net)(price))` reads the
  whole input. For `reads_with` every name that is not a function of the bindings is a value: give
  it all the functions that the evaluations will have. Its variables do not matter.
- **`Expression::input_read`** gives the `Read` to cut the input of an evaluation by, with the
  bindings of that evaluation: as `reads_with` does, and the input whole where a binding takes the
  name of a built-in function that the expression names. The expression keeps the answer for the
  first few sets of functions, so that an application can ask at each evaluation.
- **`Document::parse_cut`** parses JSON text cut by a `Read`, skipping the fields it leaves
  out: given the union of several rules' reads, one document serves them all, and the parse
  takes less time the less the rules read ([Performance](../architecture/performance.md#reusing-documents)).
- **A binding named after a built-in function** shadows it during the evaluation, but the
  analysis takes the name as the built-in's: such an application cannot cut its input by it.
- **A name the expression binds itself may be among the bindings**, as a read of it may come
  before it is bound: with no orders, the path of `orders.items@$o{$o.id: $count($)}` ends before
  the step that binds `$o`, and its group runs once, for no item, with the variable `o` of the
  bindings. `Reads::locals` lists such names: labels, and variables assigned in a branch, or after a
  function that reads them. An application that has no variable of that name can ignore it.

## The functions an expression names

An application that lets its users write expressions may allow only some built-in functions.
`Expression::builtins` gives those an expression names, without the `$`, and its reads the
variables it takes from the application: `Reads::bindings` without `Reads::locals`, which
[are its own](#the-fields-an-expression-reads). An expression that names others can be refused
before it runs.

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:builtins}}
```

- **A name counts wherever it is a variable**, called or not: `$map(xs, $string)` names
  `string`, and `($f := $millis; $f())` names `millis`. It counts also where a variable of the
  expression's, or a binding, of the same name takes the built-in's place
  (`($sum := function($x) { $x }; $sum(1))` names `sum`). A step's name never calls a built-in
  (`sum(a)` fails with `T1005`), and the copy a transform makes with `$clone` is not named.
- **A variable of yours that users may not name** is refused wherever `Reads::bindings` has it,
  among the `locals` too: with no orders, `orders.items@$secret{"k": $secret}` reads the
  application's `$secret`. The check above suits an application that gives only the variables
  its users may name.
- **`$eval` evaluates a string**, whose names are known only then: an expression that names
  `eval` may call any built-in, and `Reads::every_binding` says it may read any binding. To
  allow it, refuse the other built-ins at evaluation too, as above: a host function of a
  built-in's name takes its place, in the string as in the expression.

## Explaining results

`evaluate_audited` records an audit tree of the evaluation: comparisons and their operands,
`and`/`or` short circuits, conditionals, bindings, filters, and the labels of
[annotations](../language/annotations.md). `explain` summarizes it:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:audit}}
```

The [audit guide](audit.md) describes the tree, the levels and the bounds that keep audits of
large documents small.

### Custom tracers

Audits are built by a tracer, an implementation of the
[`Tracer`](https://docs.rs/jlens-core/latest/jlens_core/audit/trait.Tracer.html) trait that
receives evaluation events. Every method has a default that does nothing, so a tracer
implements only what it needs:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:tracer}}
```

jlens provides three tracers:
- `AuditCollector` builds audit trees;
- `JsonlTracer` writes every event as a line of JSON;
- `TracingTracer`, with the `tracing` feature, emits [`tracing`](https://docs.rs/tracing)
  events.

Without a tracer, the evaluator runs its fast path, so tracing costs nothing when unused.

## Tools for editors

[`parse_recover`](https://docs.rs/jlens-core/latest/jlens_core/fn.parse_recover.html) keeps
going after syntax errors. The syntax tree is public, with node ids, spans and annotations:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:tooling}}
```

The function catalog describes every built-in function, for completion lists and
documentation:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:functions}}
```

Spans, here and in `jlens_schema`, are byte offsets into the expression text. A browser editor
counts UTF-16 code units, as does an error's `position`. Built once per text,
[`Offsets`](https://docs.rs/jlens-core/latest/jlens_core/struct.Offsets.html) converts both
ways; an offset inside a character maps to the start of that character:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:offsets}}
```

For completion, diagnostics and hover against a schema, use `jlens_schema::LanguageService`;
see the [schema guide](schema.md#in-rust).

## Threads

`Expression` is `Send + Sync`. Share one compiled expression between threads, for example
behind an `Arc`:

```rust,ignore
{{#include ../../../crates/jlens-core/tests/guide.rs:threads}}
```

Each evaluation is independent and single-threaded. Values created during an evaluation never
leave it, except as the `serde_json::Value` result.

## Features

| Feature | Effect |
|---|---|
| `tracing` | Adds `audit::TracingTracer`, which reports evaluations as `tracing` events |

The minimum supported Rust version is 1.88. jlens-core compiles to `wasm32-unknown-unknown`;
the [WebAssembly guide](wasm.md) covers the browser package built on it.
