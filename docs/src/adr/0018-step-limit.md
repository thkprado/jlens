# 0018 — A deterministic step limit

**Status:** Accepted.

## Context

An application that evaluates expressions written by others needs a ceiling on what one
evaluation may cost. jlens has three ceilings, and none is both general and reproducible:

- `max_depth` (`D1011`) stops a deep recursion, and the size limits (`U1001`) stop a huge
  value, the same way on every machine. Loops over small arrays nested a few times pass both:
  `$sum($map([1..1000], function($i) { $sum($map([1..1000], function($j) { $i * $j })) }))`
  builds no array longer than 1,000 items and runs a million multiplications.
- The timeout (`D1012`) stops them, but it reads the clock. The same expression on the same
  input passes on a fast machine and fails on a slow one, or passes natively and fails in
  WebAssembly. A replay, a test that compares two platforms, or a quota charged to a user
  cannot rely on it.
- A cancellation token (`U1003`) is driven by the application, so it is as reproducible as
  whatever drives it. Counting the `enter` events of a tracer and cancelling after *n* of them
  is today's workaround; it forces the traced evaluation, which is slower (ADR 0004).

The evaluator already has the place where such a limit belongs. `Evaluator::guardrails` in
`eval.rs` checks the depth, the input's read failures, the timeout and the token. It runs for
each node the general path evaluates (`eval_inner`, where a tracer gets its `enter` event), and
for each function a built-in or a host function calls back (`Evaluator::callback`). A few fast
paths skip evaluating a node, and so skip the check, but only when no tracer is set:

- a plain field looked up in each item of a path step (`Evaluator::step`), which calls
  `guardrails` in place of the step's evaluation;
- `=` and `!=` with a string literal, which calls `literal_guardrails` in place of the
  literal's evaluation;
- a literal key of a group (`Evaluator::group` and the single-item object constructor), which
  checks nothing for the key;
- a constant predicate (`filter_constant`), evaluated against the first item only instead of
  once per item.

A prototype that decrements a counter at each check measured no cost (`cargo xtask ab`: every
case between 3.4% faster and 1.3% slower than `HEAD`, which is noise). The same prototype found
that a timeout costs a clock read at every step: `$sum($map([1..300000], function($x) { $x * 2 +
1 }))` took 189 ms with `jlens eval --timeout` against 127 to 153 ms without (Windows).

Choices to make:

1. What a step is, so that the count is the same on every machine, with or without a tracer,
   whatever the optimizations.
2. What a regular expression costs, since one match can backtrack for years (ADR 0009).
3. The error, and what the limit does not bound.
4. Whether counts may change between versions, and whether an evaluation reports its count.
5. How the counter changes the timeout.

## Decision

`Options::max_steps: Option<u64>` (builder `Options::max_steps(n)`), with no default: like the
timeout, a limit an application does not set changes nothing.

1. **A step is a check of the evaluation's limits on the general path.** Concretely:
   - each node the general path evaluates: one call to `eval_inner`, which is one `enter`
     event for a tracer;
   - each function called back through `Evaluator::callback`: by a built-in that takes a
     function (`$map`, `$filter`, `$sort`, `$replace` with a function, …) and by a host
     function through its `Callable` (ADR 0011). The body of a lambda called back then counts
     its own nodes;
   - one step for each check that the regular expression backtracker makes (point 2).

   The fast paths charge the steps they skip, so that the count is the one the general path
   would take:
   - the field looked up in each item charges one step, as the evaluation of the `Name` node
     would (it does today, through `guardrails`);
   - `=` and `!=` with a string literal charge one step for the literal (they do today,
     through `literal_guardrails`);
   - a literal key of a group charges one step for each item it is looked up for;
   - a constant predicate charges, after its one evaluation, the steps of that evaluation
     once more for each further item. The predicate gives the same value for each item and
     reads nothing from it, so its count is the same for each. Since 0.40 #55 it charges what
     is too little for a step as well, and all that testing each item would read (point 2).

   `$eval` runs in the same evaluator, so the text it evaluates spends the same budget.
   Parsing that text costs what reading it and making its tree do (point 2, 0.40 #71), less
   than a step for a short one. A tail call run by the trampoline counts the nodes of the
   body it evaluates, like any other evaluation. A budget of *n* allows exactly *n* steps: the
   evaluation that takes *n* steps succeeds with `max_steps(n)` and fails with
   `max_steps(n - 1)`. A fast path that charges several steps at once fails when fewer remain,
   so the outcome at any budget is the general path's.

2. **A regular expression costs one step per 1,024 steps of the backtracker.** The backtracker
   of `jlens-regress` already counts its own steps and calls an interrupt check every
   `INTERRUPT_INTERVAL` (1,024) of them, counting afresh for each search (ADR 0009). With a
   step limit set, every match takes the interruptible path, as it does with a timeout or a
   token, and each check charges one step. A search that backtracks less than 1,024 times
   costs nothing beyond the node that called it. The backtracker's count depends only on the
   pattern, the text and the start, so it is the same on every platform (`memchr` finds the
   same positions with or without SIMD). A catastrophic pattern therefore stops under a step
   limit alone, about every 10 µs of matching per step charged (ADR 0009's measurements).

   Compiling the pattern costs steps too, since 0.40 #64: one per 1,024 of the compiler's own,
   which are the characters it reads, the nodes its passes visit and, for eight each, the
   ranges of the classes it merges. A literal is compiled by the first evaluation that meets
   it, for all, so the count is kept with the compiled pattern and every evaluation spends it
   the first time it meets the literal: a budget is enough for the first evaluation when it is
   enough for the others. Most short patterns cost nothing; `/\p{L}/iu` costs two steps, and
   `\p{C}` written 50,000 times 28,000. Leaving it uncounted, since the compiled pattern is
   shared, was the other choice: `$eval` compiles a pattern the expression builds at each
   iteration of a loop, which the step limit would not have seen, and an application that sets
   no timeout would have had no limit on it.

   A walk over values costs the same way, one step per 1,024 visits (0.38 #5). A value can hold
   one array many times over, so forty levels of `[$a, $a]` take forty arrays of memory and
   2^40 visits to walk, all within a single node's step. The walks of `$boolean`, `$keys`,
   `$lookup`, `$spread`, `$merge`, `$sort`'s comparisons, `$distinct`, `$string`, `$clone`, `=`,
   `*` and `**` count each item, field or pair they visit, and at every 1,024th they charge a
   step, read the clock and the token, as the backtracker's checks do. `$zip` counts each item
   of its tuples, and the JSON of a result, of a host function's arguments and context and of
   what a function it calls back returns counts the fields it leaves out, functions and
   undefined, which spend nothing of the size limit (0.38 #23). Since 0.38 #31 the JSON of a
   result counts every item and field it writes; a signature's match counts its table, a word
   per 64 cells before it is allocated and a cell per cell it fills, and the items of an
   `a<T>` argument; and the items of a range, those `in` compares, the numbers a predicate
   gives when it gives several, the comparisons of an order-by, the `$` of a replacement, the
   items `$distinct` hashes, the parts of `$split`, and what a transform walks, stores and
   deletes are visits too. A walk of fewer than 1,024 visits costs nothing beyond its node,
   and the count depends only on the values, so it is the same on every platform. The fast
   paths of the aggregates, which charge a step for each item, read the clock once for every
   1,024 items too, and read a chunk of items only when the steps left pay for it: otherwise
   they give way to the general path, which reads no level past the budget (0.38 #31).

   Since 0.39 #14 the bulk operations of the evaluator count as they work, so that a long one
   reads the clock while it runs: the items an array constructor or a step copies from an
   array, a chunk at a time, the tuples a step makes and reads, the items of a group-by, the
   values of `*`, the index of an order-by, the items `in` compares, a chunk at a time, and the
   keys of a single object given to `$keys`; a range counts its items before it allocates
   them. A string that `&` joins into a rope is made when something reads it, wherever that
   is, out of the evaluation's sight: the bytes each read copies are counted on the thread,
   and the evaluation counts them, a visit for each 16, at its next step and when it ends (in
   an error too since 0.40 #14, as a predicate evaluated once counts them before the error),
   once it has made a rope. An audit captures a rope's prefix without making its text, so
   that it moves no read and counts the same steps.

   Since 0.39 #15 the hash of `$distinct` counts the items and fields it walks as it reaches
   them, where it counted them once an item's hash was done: within the budget it walks a value
   that holds one array many times along every path, and it ran to the end of that budget, a
   second and more, before a limit could stop it. An order-by's later terms, which break ties,
   take a slot for each item up to the last their comparisons reach, and the slots each adds
   are visits: a tie between the last items reaches every term at the end.

   Since 0.39 #41 the text a built-in reads or copies counts too, a visit for each 16 bytes,
   before the work: the parts `$join` copies, checked by their lengths before any is read; the
   bytes `$sort` may compare of two strings, those `$distinct` hashes or compares of two of one
   length; the short parts of a template string, which joins a long value as `&` does, without
   a copy; the ropes a result or a host function's arguments make as they are written; and the
   text `$eval` parses, a visit for each byte, as the parser polled nothing until 0.40 #71
   (below). An evaluation that a
   host function runs puts the thread's count back when it ends, so the evaluation that called
   the function does not count that one's reads.

   Since 0.40 #29 the bytes of strings are counted where every path that reads them meets,
   not at each site: comparing two strings (`=`, `in`, `$distinct`, the keys of objects
   compared), ordering them (`<`, `^()`, `$sort`), hashing them (values and keys), writing them
   as JSON (a result, `$string`, `$clone`, a host function's arguments), and the strings a
   built-in takes for its parameters typed `s` and the text a regular expression is called on,
   which cover the text, date and number functions and the UTF-16 offsets they convert. Where
   no walk runs the evaluation keeps what is too few for a visit from one comparison to the
   next, so that many short reads add up. Strings are compared byte by byte only when their
   lengths match, and a comparison of two strings of fewer than 16 bytes costs a test of
   lengths. A transform counts its matches before it indexes them, `$toMillis` with a picture
   counts each move of its matcher, and a string or regex literal of 1,024 bytes or more counts
   its comparison with the one kept for its node at the next step, as a rope's read is counted:
   a literal of a tree `$eval` evaluates may share its node's id with another, and a literal's
   evaluation in `eval_inner` cannot return an error without slowing every path of arithmetic
   by 20% (an added `Result` there). The aggregates' fast paths count the polls of the two walks the
   general path takes over the values, the signature's check of `a<n>` and the function's
   own, so that `$sum(items.p)` takes the same steps with and without a tracer.

   Since 0.40 #55 the other fast paths count what the general path counts too, not only the
   nodes they skip. `=` with a string literal, and the count of a filter by it, count the bytes
   they compare; a literal of 1,024 bytes or more, an operand or a group's key, is evaluated,
   which counts it, not skipped. A constant predicate charges for each further item all that
   its evaluation took, the visits and the bytes too few for a step among them, and what each
   item would read of its value, whether it holds numbers or anything else; it is evaluated a
   second time when the first made the text of a joined string, which only a first read
   copies. A property compares the count with an audit's, at the limits beside it, over
   literals, keys and values of 40,000 bytes and positions among other values. It charges every
   item before it counts the positions its value selects, so where an evaluation passes
   `max_array_length` and the step limit at once, `U1006` may come without a tracer where an
   audit gives `U1001`.

   Since 0.40 #14 what a transform stores in a match is not walked, in search of the match
   itself or of a function, where it is a value of the input, which can hold neither. Only one
   not read yet was skipped, and an audit reads what it records, so the count depended on it.
   Against a `Document` nothing tells the values of the input from those the evaluation made, and
   the walk counts them.

   Looking up a key of the input among a group-by's groups or an object's fields counts its
   bytes twice, as it is hashed and compared: in a group-by, an object constructor, `$merge`,
   `$sift` and a transform. Each search of a regular expression counts the bytes it goes over,
   to the end of its match or of the text, after it: applying one counted its whole text, and a
   match's `next()`, which can be called many times from one place, nothing. `$replace` and
   `$split` with a function as the matcher count the text they walk to find its offsets and
   the pieces they copy.

   Since 0.40 #70 a match counts a visit for each of its groups, and the bytes of their texts,
   where the search finds it, whether what called it makes a list of them or not: the backtracker's
   steps do not tell them, as one step leaves 65,535 groups set, or 250 that each hold the whole
   text.

   Since 0.40 #71 the lexer, the parser and the processor count the text `$eval` evaluates as
   they work, and so ask the limits, as the compiler of a regular expression does. The text was
   counted whole before its parse, a visit for each byte, and its tree, which takes far more time
   and memory than its bytes, not at all. A byte is still a visit, counted as it is read. A node
   is 16, and 16 again when the processor makes the evaluator's node of it: one for each 16
   bytes it takes, with the room a list keeps to grow. So is a parameter of a signature. Each
   pass over the tree that follows is a visit for each node, and each ancestor that a level
   passes on to the one around it is one too. The weights are constants, not the sizes of the
   types, which are smaller on a 32-bit target, so that a text takes the same steps everywhere.
   The visits left over from one call of `$eval` go on in the next, so short texts parsed many
   times count as one long text does. A node takes a step when it is evaluated, so a text
   evaluated once and whole takes some 3 to 4% more steps than before. Compiling an expression
   counts nothing: no evaluation, and no limit of one, is there yet.

   Since 0.41 #11 a call counts what it copies where no step did. Evaluating the arguments of a
   call takes steps, which pay for a few; a partial application counts a visit for each that it is
   given or leaves to supply (`?`), when it is made and each time it is called, past eight. A
   parameter whose argument is left out takes no room, and so no count: with room for each, the
   steps told nothing of a call of a function of 33,000. A lookup of a variable counts one visit for
   each frame that it looks into, and for each parameter of those that are calls, past 64. Counting
   in every lookup took 6% of a recursion's time, so an evaluation counts them only once something
   can make so many: a function of more parameters, or `$eval` in a frame that deep, since the
   functions of the text it was given nest their frames in one another, where an expression nests a
   thousand at most.

3. **The error is `U1006`**, with the limit as `value`: "The evaluation exceeded its budget of
   {{value}} steps". It is a new code because an application must tell an exhausted budget from
   a size limit (`U1001`, which carries only a message) without reading the message, as it
   already can for `D1011` and `D1012`; `U1005` is taken. The rule "limits use `U1001`" of
   `AGENTS.md` becomes "size limits use `U1001`; the step limit uses `U1006`". The error's
   position is the node being evaluated when the budget ran out, which, after a fast path
   charged in bulk, may be an enclosing node, and may differ with a tracer. The code and value
   are what is reproducible.

   **What the limit does not bound** is the work inside one step, which the size limits
   already bound: a string built within `max_string_length` (`$join`, `$pad`, a case
   conversion), a rope's read until the next step counts it, a copy such as `$reverse`'s,
   reading the input and parsing a `Document`; the walks and copies above were in this list
   until 0.38 #31 and 0.39 #14 counted them. The work a host
   function does in its own code is the application's to bound; only its calls back count.
   Under a step limit, the time of one evaluation is bounded by the steps times the largest
   step, not by the steps alone.

   Reproducible across platforms means within the other limits: the default `max_depth` is
   50,000 natively and 500 in WebAssembly, and the stack can run out at different depths. An
   application that needs the same outcome everywhere sets `max_depth` too, and the guides say
   so. With a timeout and a step limit set, whichever is reached first stops the evaluation;
   only `U1006` is reproducible.

4. **Counts change only on purpose, and are reported by audits.**
   - The table test of exact counts (#2) makes any change visible in review. A version that
     changes counts says so in its changelog, under its own heading, with the cases that
     changed. Before 1.0 that is not a breaking change; the API work (ADR 0015) decides what
     1.0 promises. An upgrade of `jlens-regress` can change the counts of regular
     expressions, and is reviewed the same way.
   - An evaluation does not return its count: the `evaluate*` methods keep their return types
     until the API work settles the API. The audit header gets a `steps` field, the steps the
     audited evaluation took, which equal the untraced count by point 1. An application measures an
     expression with an audit and sets its budget from that; the Wasm and Python audit types
     gain the field with their `maxSteps` / `max_steps` (#4, #5). Whether 1.0 returns the count
     of every evaluation, for a quota that charges what was used, is a question for the API work.

5. **The counter paces the timeout.** The cancellation token, an atomic load, is still read at
   every step. The clock is read only every *N* steps of the same counter. Proposed: a mask
   on the remaining count. Settled in #3: the counter counts down to the next checkpoint,
   the end of the budget or, with a timeout, the next read of the clock, and the rest of the
   budget waits in a reserve. A step then costs one comparison, as without a timeout, and the
   checkpoint is the branch already taken when the budget runs out. A mask was measured too:
   the fast paths spend several steps at once and can step over every multiple of *N*, and
   testing for that on each step made two cases of the workload 5% slower. *N* is 256.
   Target: the `$map` above with a timeout within 2% of the time without one, natively and in
   WebAssembly; measured, 0.8% natively (47% before) and 1.3% in WebAssembly (149% before).
   A timeout then fires up to *N* steps late, which is at most *N* times the largest step;
   regular expressions keep reading the clock at each of their checks.

   A step that waits for the host has no largest: 256 calls of a function of 20 ms take five
   seconds. So since 0.41 #11 the clock is also read after each call of a host function, before
   each call back of a function it was given, and after the reads of a source
   ([ADR 0010](0010-lazy-input.md)). None of them counts a step.

## Alternatives considered

- **Counting only the general path,** with the fast paths free. Simpler, but the count would
  depend on the tracer (a traced evaluation takes the general path) and on every future
  optimization: the audit could not measure the budget, and a faster release would change
  every count.
- **Weighted steps,** charging a range or a sort in proportion to its size, closer to CPU time.
  The weights are arbitrary, every built-in would need one, and the size limits already bound
  the work inside a step. A count of evaluations is simple to explain and to keep exact.
- **The tracer workaround,** counting `enter` events in the application. It already works but
  forces the slower traced path, misses callbacks of built-ins and regular expressions, and
  every binding would reimplement it.
- **Reusing `U1001`** with a message, or `D1012`. An application could not tell a budget from
  a size limit, or from a clock, without matching messages, which `AGENTS.md` forbids.
- **Returning the count from every evaluation** now. It changes the signatures of every
  `evaluate*` method in Rust, Wasm and Python before the API work decides the API.
- **Fuel from the runtime,** as `wasmtime` meters WebAssembly instructions. It exists only for
  one runtime, not natively nor in browsers, and instruction counts change with the compiler.

## Consequences

- A loop that the depth and size limits let through stops with `U1006` at the same step on
  every machine, natively and in WebAssembly, with or without a tracer, including inside a
  catastrophic regular expression.
- Without a limit the untraced path does one more decrement and comparison per step, which the
  prototype measured as noise; #2 confirms it with `cargo xtask ab`, against `HEAD` and with
  `--b-max-steps`, no case more than 2% slower.
- With a step limit set, matches take the interruptible path of `jlens-regress`, measured in
  ADR 0009 as within the noise except one backreference case (10% slower).
- The fast paths gain a charge each, and every future fast path must charge what it skips:
  the test that runs every case of the suite with and without a tracer and compares the counts
  catches one that does not.
- jsonata-js has no such limit; the compatibility page lists `U1006` next to the timeout.
- `U1006` joins `error.rs` and the generated error page; `AGENTS.md` changes as point 3 says.
