# 0004 — Audit evaluations through a tracer interface in the evaluator

**Status:** Accepted. Amended in 0.41: an audit
[bounded as a whole, and read back](#amendment-an-audit-bounded-as-a-whole-and-read-back-041-18).

## Context

The original rule-engine design produced an **audit tree** for every evaluation. It recorded what
each condition checked, the actual and expected values, and whether the condition passed. jlens
keeps the language pure JSONata, with no separate rules layer, but it must still explain *why*
an expression produced its result. JSONata itself only returns the final value.

Options considered:

1. **Re-evaluate sub-expressions after the fact.** This is simple, but it doubles the cost, and
   it cannot see the state inside the evaluation: per-item filter outcomes, short-circuits and
   bound variables.
2. **Rewrite the expression** to emit diagnostics. This is brittle and changes semantics.
3. **Instrument the evaluator** with a tracer that receives events as evaluation proceeds.

## Decision

The evaluator is generic over a `Tracer` trait. The trait receives these events:
- `enter` and `exit` per node;
- `predicate` per filtered item;
- `branch`, `bind`, `call` and `short_circuit`.

Two implementations exist:

- **`NoopTracer`** is the default. All of its methods are empty and inlined, so tracing costs
  close to nothing when it is off. The budget is under 3%, checked by benchmarks.
- **`AuditCollector`** builds a serializable `AuditTree`. It offers capture levels (`Off`,
  `Decisions`, `Full`) and capture limits: value size, items per sequence, depth and node count.

An `Explanation` is derived from the tree: which operands made an `and` fail, which items a
filter rejected, and so on. It renders as text for the CLI or as JSON for user interfaces.
Optional `tracing` integration and JSONL event export cover operational logging.

## Measurement

The untraced hot path stays the same as before: when no tracer is attached, `Evaluator::eval`
checks for one and calls the original code, while the traced variant is a separate, cold
function. Interleaved A/B runs of a throughput example (since replaced by the criterion
benchmarks in `crates/jlens-core/benches`) against the evaluator before
tracing measured between −5.7% and +2.7% across five workloads, which is within the machine's
noise and inside the 3% budget.

## Consequences

- Auditing reuses the real evaluation, so what the audit shows is exactly what happened.
- The evaluator code has to emit events consistently. This adds work that is comparable in size
  to the core evaluator, and the roadmap plans for it as its own phase.
- Audit trees for large inputs are bounded by the capture limits, so audits stay usable in
  production.

## Amendment: an audit bounded as a whole, and read back (0.41 #18)

Applications keep an audit beside the decision it explains. An outside review found what such an
application meets: the audit of a small input that takes gigabytes, one that jlens writes and does not
read, and an expression, an operand and a filter shown as they were not.

1. **What an audit captures has one bound more, for all of it**: `CaptureLimits::max_captured`, 8 MiB. The
   other limits bound a value, and each of 10,000 nodes may capture several: 1,000 comparisons with an
   input of 290 KB took 1.06 GB, and 292 MB of JSON. It counts the bytes of the JSON text, which is what an
   application keeps: a count that costs little and is the same on every platform, as what a value takes in
   memory is not; and 8 at the least for a value, as memory is what it is there to bound too, and an empty text
   takes as much of it as a short one. The names, labels, messages and errors that
   a node copies count too: a message of 100 KB is copied for each evaluation of its node.
2. **Past the bound, each value keeps what begins in its first 256 bytes.** The nodes that end last are the
   outermost, which say the most of why a result was reached: an audit that kept nothing past its bound
   would lose the root's value, and one that dropped nodes, the root's decision. `truncated` tells of it, as it tells of
   nodes dropped, so that an application that looks at it needs nothing new.
3. **The JSON keeps its form, with a field beside what is there.** An undefined operand is written `null`, as
   one that is `null` is, and read back, both were undefined: the explanation of a decision kept as JSON
   said of a field that was `null` that it was not there. `undefinedOperands` tells which are, and is written only
   where one of the two is `null`, so that other audits have the text that they had. An operand left out, or an object
   in its place, would break what reads `operands` as two values. An audit written before has no such
   field, and its `null` operands are undefined, as they were read.
4. **`AuditTree::from_json` reads all that an audit may hold**: 250 levels of nodes, each of them two of the
   JSON, and in the last a value of 1,000. `serde_json` stops at 127 levels, which 64 conditions joined by
   `and` pass. A node reads its JSON whole, by the reader that counts the levels and grows the stack, and
   then takes the nodes out of it with a list of its own, never by recursion, as they are dropped.
5. **The text of a node says what the expression says.** Its white space was collapsed everywhere, so that a
   string of two spaces was shown with one, and a comment that alone separated two words joined them.
   Only the lexer knows what is inside a literal: it notes those with white space of their own beside the
   comments, which it noted already, and an expression with neither pays nothing for it. A line break in a string is
   shown as `\n`, as each line of an explanation is one node's.
6. **An undefined value is no item of a filter.** The evaluation tests it, as jsonata-js does, and a tracer is
   told so, but `0 of 1 items passed` reads as an item that failed. The collector leaves it out, and the log
   says that it was undefined.

What no limit of the audit bounds is the result and the error in its header, which have the limits of the
evaluation, and the log of events, which keeps nothing.
