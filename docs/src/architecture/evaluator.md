# Evaluation

The evaluator (`crates/jlens-core/src/eval.rs`) is a tree-walking interpreter over the
processed [syntax tree](parser.md). It is a function-by-function port of `src/jsonata.js` in
jsonata-js. That code effectively *defines* JSONata's subtler behaviour, such as when a result
is a sequence or an array, so jlens keeps its structure recognisable. Unlike jsonata-js,
evaluation is synchronous.

```text
Expression::evaluate(input, bindings)
  └─ eval::evaluate          converts input JSON, wraps an input array, binds $$ and bindings
       └─ Evaluator::eval    one call per node: dispatch, predicates, group-by, sequence unwrapping
            ├─ path / step / tuple_step / filter / stages      location paths
            ├─ binary / array_constructor / group / sort       operators and constructors
            └─ call / apply / partial / apply_expression       functions
```

## Values

See [ADR 0003](../adr/0003-value-model.md) for the reasoning. The short version:

| `Value` | Notes |
|---|---|
| `Undefined` | Never escapes the API: results become `Option<serde_json::Value>` |
| `Null`, `Bool`, `Number(f64)`, `String(Rc<str>)` | Numbers are IEEE doubles, as in JavaScript |
| `Array(Rc<Array>)` | Items plus flags: `SEQUENCE`, `KEEP_SINGLETON`, `OUTER_WRAPPER`, `CONS`, `TUPLE_STREAM` |
| `Object(Rc<RefCell<Map>>)` | Insertion-ordered. Shared and mutable because transforms update matches in place |
| `Function(Rc<Function>)` | A lambda closure, a built-in, a host function, a partial application, a transformer, or a regex |

### Sequences

A *sequence* is the result of navigating a path. After evaluating any node, a sequence of
length 0 becomes undefined, and a sequence of length 1 becomes its only item, unless
`KEEP_SINGLETON` is set by the `[]` modifier. Arrays that come from the input, and arrays built
with `[...]`, are not sequences, so they never collapse. This single rule, applied at the end of
`Evaluator::eval`, is why `Account.Order.Product.Price` returns a number for one product and an
array for several.

When the input document is itself an array, it is wrapped in a one-item sequence flagged
`OUTER_WRAPPER`, so that the array counts as a single context value. `$` unwraps it again.

## Paths and tuple streams

`path` evaluates its steps left to right. Each step maps over the current sequence and flattens
the results by one level. Array constructors flagged `CONS` are not flattened.

Steps that bind variables switch the path into *tuple-stream* mode from that step on. These are
`@$focus`, `#$index`, and steps marked as the ancestor for a `%`. In this mode each item is
carried as a tuple, an object holding `@` (the current value) and the bound variables. Later
steps, predicates, sort keys and group-by expressions are evaluated in a frame created from the
tuple. At the end of the path the tuples are mapped back to their `@` values, unless an
enclosing path still needs the ancestry.

## Functions and the trampoline

A lambda value captures its definition (`Arc<LambdaDef>`, shared with the tree), the
environment frame in which it was created, and the context value. Applying it:

1. validates the arguments against the lambda's signature, if it has one;
2. creates a child frame of the captured environment that holds the arguments, in the order of the
   parameters (one left out is undefined, so it shadows an outer variable, and takes no room);
3. evaluates the body.

When post-processing marked a call as being in tail position, the body evaluates to a
*thunk* instead of making the call. `Evaluator::apply` runs thunks in a loop, so tail-recursive
functions run in constant stack depth. `$loop(100000, 0)` in the test suite exercises this.

Built-in functions are `Native` entries in `functions/mod.rs`, each with its signature and declared
parameters. Host functions (`HostFunction`, from the bindings) have an optional signature and an
arity; their arguments and results are converted to and from JSON
([ADR 0006](../adr/0006-host-functions.md)). Partial application (`$f(?, 2)`) works for lambdas,
built-ins and host functions: it keeps the arguments by their places, which its call fills, and which
the signature of a built-in or of a host function then checks. One of another partial application
holds the arguments of both and the function itself, so that chaining them adds no frame.

## Signature validation

Signatures such as `<s-nn?:s>` are checked by the type of each argument, a symbol (`s`, `n`, `b`,
`l`, `a`, `o`, `f`, or `m` for undefined). In most calls each argument goes to the next parameter,
from the first, or from the second when the first takes the context value. `Signature::check` looks
for that before anything else, and takes no memory for it. In any other call, the symbols are matched
against the parameter patterns by a small backtracking matcher, equivalent to the regular
expression jsonata-js builds, but without a regex engine. The check then:
- fills in the context value for `-` parameters (`T0411` if its type is wrong);
- wraps single values for `a` parameters;
- checks array subtypes (`T0412`).

The arguments of a partial application stand each in the place of its parameter: one that its
parameter does not take fails (`T0410`), and one left out is undefined, never the context value.

## Environments and memory

Frames form a chain from the innermost scope to the root; the built-ins sit behind the root. A
closure stored in the frame that it captured creates a reference cycle, as in
`$f := function(){ $f() }`. Reference counting cannot reclaim such a cycle on its own. The
evaluator therefore records every frame that a variable binding (`:=`) gives a function, array or
object, and clears those frames when the evaluation ends. The frame of a call or of a tuple is not
recorded for its arguments or fields: they existed before it, so none can reach it, and it goes
back to the evaluator for the next call or tuple once its scope ends. A value only gains a
reference later when a transform stores into an object, and every cycle such a store closes
passes through that object. A closure reaches it by its input, since the update runs with the
object as input, or through a frame, so a transform that stores something holding a function
records the object, and the evaluator clears its fields when the evaluation ends, after the
result is written.

## Guardrails

| Limit | Option | Error | Default |
|---|---|---|---|
| Evaluation depth | `Options::max_depth` | `D1011` | 50,000 native, 500 in Wasm |
| Wall-clock time, read every 256 steps, after each call of a host function and after the reads of a `Source` | `Options::timeout` | `D1012` | none |
| Steps: nodes evaluated, functions called back, and 1,024 steps of regular expression backtracking or 1,024 values visited by a walk each ([ADR 0018](../adr/0018-step-limit.md)) | `Options::max_steps` | `U1006` | none |
| Cancellation from another thread | `Options::cancel_token` | `U1003` | none |
| Expression nesting | (fixed) | `U1001` | 1,000 levels of syntax tree, checked by the parser |
| Value nesting | (fixed) | `U1001` | 1,000 levels of arrays and objects, checked where a value is converted to JSON, compared or serialized |
| Length of a built string | `Options::max_string_length` | `U1001` | 256 MiB (in bytes of UTF-8) |
| Items of a built array (of a group as it fills; of the list of a match's groups; of a function's result when the call made it, not an array of the input it gives back) | `Options::max_array_length` | `U1001` | 16,777,216 |
| Size of the result, and of the arguments of a host function | `Options::max_result_size` | `U1001` | 256 MiB (in bytes of compact JSON) |
| Entries of a regular expression's backtrack stack, its lookarounds' included, checked at each iteration of a loop | `Options::max_backtrack_stack` | `U1001` | 7,864,320 (24 bytes each) |
| Table that matches a call's arguments against a signature, a bit per parameter and argument | (fixed) | `U1001` | 16 MiB |
| The `value` of an error | `Options::max_result_size`, and a fixed 64 KiB | left out, or cut when it is the message `$eval` quotes | 64 KiB of JSON text |

jsonata-js has no depth limit of its own; it stops when the JavaScript stack overflows. jlens
needs limits so that it fails with an error instead of crashing the process.

- **Native targets.** The parser, the post-processing pass, the evaluator and the schema typing
  walker grow their stack on demand (with the `stacker` crate), so the default depth limit is
  generous. The CLI also runs on a thread with a 64 MiB stack, which covers the other recursive
  walks of the tree (printing it as JSON, for example).
- **WebAssembly.** The stack cannot grow, and an overflow traps, which leaves the module instance
  unusable. jlens links the module with a 4 MiB stack and checks the space left before each
  recursive step (`jlens_core::stack`), failing with `D1011` (evaluation, the parse of the text of
  `$eval` included) or `U1001` (parsing an expression) instead. WebAssembly frames also use the
  JavaScript engine's own stack, 400 KiB to 5 MiB of it, which no instruction measures, and whose
  overflow throws through the module without running a destructor. So the package gives the core a
  function that asks the engine for room (a call to a JavaScript function with thousands of arguments,
  which the engine refuses with an exception that JavaScript catches). It costs microseconds, so the
  check of the space left asks it only once an evaluation has used 256 KiB of the module's stack, or
  another call 32 KiB, then every 32 KiB, and at one entry in four once eight evaluations, calls
  back or calls that read a value are nested: a getter or a `toJSON` of the value may make the same
  call again. Those are for an engine's stack of 1 MiB or more, which the package measures, once,
  before the first evaluation: under it, each is in proportion. Refused, it asks for half as much, down
  to an eighth, so that an evaluation comes near the end of the stack before it fails. What a look
  found holds down to the next and half as far above it, no further up: the levels that come next may
  be of others, which take more of the engine's stack. The common path compares one address with that
  range. The lower default depth limit (500) ends most recursions before that. The
  [WebAssembly guide](../guides/wasm.md#limits-and-memory) says how deep evaluations fit.

  The module's stack stands for the engine's, so the two have to go down together. An engine keeps
  a function's variables in its own frames, where only what is borrowed is in the module's: a level
  of `$sum($f($n - 1))` took 3.7 bytes of V8's stack for each of the module's, and one of `$map` 1.6.
  Each level of an evaluation now takes 384 bytes more of the module's 4 MiB (`stack::Level`), so
  that no form of the language takes more than two bytes of V8's for each on x86-64, 2.3 on ARM64,
  whose frames are a fifth larger, and 2.8 of Firefox's; a look asks for two, and 48 KiB. Safari's
  baseline compiler, which keeps every variable of a function in its frame, takes up to twelve, so
  there the package asks for six times as much, and counts the stack as a sixth of what it is.

  The walks over values take next to none of the module's stack, and up to 240 bytes of V8's a level.
  They look at the engine's every 64 levels instead, or 10 in Safari, and a quarter as often while the
  call has taken little of it (`value::Visits`).

  The walks over an expression's tree, after the parser, keep 50 to 270 bytes of the module's stack a
  level, for which that baseline compiler took 1,000 to 3,000 of its own, up to 28 for each. What the
  parser found does not stand for them, though its frames are larger: Safari optimizes it first, and the
  walks then ran in frames that it had not tried, and out of the stack (0.41 #30). So `stack::grow`, which
  runs each level of a recursion, takes 112 bytes more of the module's there, for at most twelve for each
  again. The parser, and a walk over values, tell how deep they are without it (`stack::grow_natively`).

  Every other recursion that the package can reach looks too, which `cargo xtask stack-check` checks. One
  that has no error to give, such as the analysis of what an expression reads, stops and gives less than
  the whole, and what called it then fails with `D1011` (`stack::whole`, `Entry::ran_short`). The drop of
  a tree, which cannot stop, leaves what is too deep to the outermost drop, in a list
  (`stack::drop_held`).
- **Calls from native functions.** A lambda whose body is a tail call leaves no expression on
  the stack, so a recursion through a higher-order function
  (`function($n){ $map([$n], function($v){ $f($v) }) }`) deepens only through the native
  function's calls back. Each of those calls counts as a level of depth and checks the stack
  too.

The nesting limit bounds every recursive walk of the syntax tree, including the ones that do
not grow the stack, such as cloning and dropping it. Both nested subexpressions and the operators
of a chain count: `1 + 2 + 3` is a tree two levels deep, built by a loop rather than by
recursion. 1,000 levels is far more than any hand-written expression uses.

Values can nest much deeper than expressions: an input read from a `Source` (or from JavaScript
in Wasm) has no depth limit, and a tail-recursive function can wrap a value in an object at each
of its steps, without deepening the evaluation. So the walks over values are bounded in three
ways:

- **Walks that only enter arrays** (`**`'s and `*`'s flattening, field lookups across nested
  arrays, `$boolean`, `$keys`, `$spread`) keep their own stack, and walk any depth.
- **Walks that enter objects too** fail with `U1001` beyond 1,000 levels of arrays and objects:
  converting the result or a host function's arguments to JSON, `=` and `$distinct`, `**`,
  `$string` and `$clone`. They also grow the stack natively. The limit protects the caller as
  well: the JSON returned is dropped and printed by recursive code (`serde_json`), and in Wasm
  the walks run on the JavaScript engine's stack. jsonata-js works at 2,000 levels and raises a
  `RangeError` before 5,000. Audits truncate the values they capture at the same depth.
- **Dropping** counts how deep the drops of arrays and objects nest. Past 100 levels, the
  arrays and objects that only the dropped one holds are emptied from a list, instead of each
  inside the drop of its parent. Those that hold no array or object of their own, most of them,
  skip the count.
- **Recursive walks** grow the stack natively every 16 levels rather than at each value.

The size limits stop an expression that doubles a string or an array on each step, or a path
whose steps multiply the length of a sequence, before it runs out of memory, which would abort
the process. They are checked by the operators that build strings and arrays (`&`, ranges,
array constructors, path steps) and on the value that each built-in or host function returns;
`$join` checks the length before joining. The operators check before they build the value; a
function's result is checked once it has returned. `*` and `**`, which flatten nested arrays,
count the items as they go.

The string and array limits apply to each string and array on its own, and values are shared
rather than copied: an object bound to a variable can be nested in a new object twice, then
that object twice, and so on. Thirty such steps stand for about a billion copies of the first object while
using little memory, until something writes them all out. So everything that writes a value
out is limited too:

- **The result**, which becomes JSON when the evaluation ends, is measured as it is converted:
  its size is the length of its compact JSON text, counting a shared value each time it
  appears. The conversion stops once the size passes `Options::max_result_size`, and the
  evaluation fails with `U1001`. Escaped characters count as one byte, so the size is slightly
  below the length of the text that `format_json` prints.
- **The arguments of a host function** are measured together in the same way, each as it is
  written for the function (`HostCall::argument_to`), and so is its context value
  (`HostCall::input`).
- **`$string`** and `&` write JSON text, which is a string: the text is checked against
  `Options::max_string_length` as it is written. **`$clone`** (and the transform operator, which
  clones its input) gives the values jsonata-js gets by writing that text and parsing it, but
  copies the value without the text; it counts the length the text would have, and fails where
  `$string` would. A text that a partial application passes it (`$clone(?)`) is read as JSON,
  within the limits on strings, arrays and nesting.
- **Functions whose result can be many times their input** check the limits while they build it,
  so that they stop at the limit instead of building past it: `$replace` (a long replacement, or
  many `$0`s, for each match), `$split` and `$match` (a part or a match per character), `$pad`,
  `$join` and `$fromMillis` (a marker writes up to 100 characters). So does a filter whose
  predicate gives a position many times, which selects its item as many times
  (`[0..9][($i := $; [1..20].$i)]` is 200 items). `$formatNumber`, `$formatInteger` and
  `$fromMillis` count the digits and the separators a picture asks for before they write them,
  and read the picture where it is, so that a picture of 10 MB fails holding little more than itself.
- **The `value` of an error** (`T2001`, `T0410` and others) is left out when it is longer than
  64 KiB of JSON text, or than `Options::max_result_size` when that is less. The one of `$eval`
  (`D3120`, `D3121`) is the message of its text's error, written no further than that limit: a
  longer one is cut there. Where the text calls `$eval` in turn, a `D3121` whose message does not
  fit is given as it is, and not quoted, so that the error tells what the innermost calls met.

The text that `$eval` evaluates becomes a syntax tree of up to 240 times its bytes. The lexer, the
parser and the processor that make it ask the evaluation's timeout, cancellation token and step
limit as they go, counting the bytes they read and the nodes they make
([ADR 0018](../adr/0018-step-limit.md)). Where an application sets none of the three, only
`Options::max_string_length` bounds the tree, as it bounds the text.

## Tracing hooks

The evaluator reports its work to an optional `Tracer`; [ADR 0004](../adr/0004-audit-tracer.md)
records why. The hooks sit at these points:

| Hook | Where |
|---|---|
| `enter` / `exit` | `Evaluator::eval`, around every node, including errors |
| `operands` | `binary`, before a comparison or `in` |
| `short_circuit` | `binary`, when `and`/`or` skips its right side |
| `branch` | the conditional, after the condition |
| `bind` | `:=`, before binding |
| `filter_begin` / `filter_item` / `filter_end` | `filter`, around expression predicates (numeric indexes are not reported) |

When no tracer is attached, `eval` calls the untraced code directly. The traced variant is a
separate function marked cold, so the hot path does not change. The
[audit guide](../guides/audit.md) describes the tracers built on these hooks.
