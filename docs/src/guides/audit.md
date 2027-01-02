# Audit and explainability

A JSONata expression returns a value. jlens can also tell you **why** it returned that value:
- which checks passed and which failed;
- what the compared values were;
- which items a filter rejected;
- which values were bound to variables.

The same evaluation, with the same result, produces an *audit tree*. An *explanation* is a
readable summary of that tree.

## A complete example

`fixtures/shipping-rule.jsonata` decides whether a store order gets free shipping.
Its conditions carry [annotations](../language/annotations.md):

```jsonata
$approved := (
  /** @label "Authorized customer" @message "The customer login must be on the approved partners list." */
  customer.login in ["alice.walker99", "bob.harrison42"]
  and
  /** @label "Minimum order grand total" @message "The order grand total must exceed 50,000.00." */
  $total > 50000
  and …
);
```

For [an order](https://github.com/thkprado/jlens/blob/main/docs/examples/guides/audit/order.json) whose
grand total is only 37,000, `jlens eval --explain` prints this, where `…` is what the page leaves out:

```text
$ jlens eval -f fixtures/shipping-rule.jsonata -i order.json --explain
result: {"action":"REGULAR_FEE","code":"SHIP_FEE_402","delivery":"SLOW"}
• $total := $sum(items.(unitPrice * quantity)) = 37000
• $electronics := $sum(items[type = 'electronic'].(unitPrice * quantity)) = 17000
  • [type = 'electronic']: 2 of 3 items passed; rejected: {"code":"1","color":"blue",…}
• $blueTax := $sum(items[color = 'blue'].tax) = 1500
  • [color = 'blue']: 1 of 3 items passed; rejected: {"code":"2","color":"black",…}, {"code":"3","color":"white",…}
• $averageTax := $average(items.tax) = 2833.3333333333335
✘ $approved := ( customer.login in ["alice.walker99", "bob.harrison42"] and … = false
  ✘ Minimum order grand total — $total > 50000 → false (37000 > 50000)
      The order grand total must exceed 50,000.00.
• $approved ? { … } : { … } → {"action":"REGULAR_FEE",…} [else]
```

The explanation follows only the decisions that mattered. The `and` chain failed, so it shows
only the operand that failed, with its business message. The checks that passed are left out.
An operand need not be a boolean: it decides by the value `$boolean` gives it, so `items and …`
with no items shows `✘ items → []` as the operand that failed, with its `@label` and its
`@message` when it is annotated. In parentheses, or in the branch a conditional took, the
annotated part that gave the operand its value takes the same mark.
For an approved order, every check is listed with `✔`.

## In Rust

```rust
use jlens_core::audit::{AuditOptions, explain};
use jlens_core::{Bindings, Expression, Options};

let rule = Expression::compile(&rule_source)?;
let (result, audit) = rule.evaluate_audited(
    Some(&document),
    &Bindings::new(),
    &Options::default(),
    &AuditOptions::decisions(),
);
println!("{}", explain(&audit));              // text
let json = serde_json::to_string(&audit)?;    // the full tree, e.g. to store with the decision
```

`evaluate_audited` returns the audit even when the evaluation fails. The error is in
`audit.header.error`, and on the node that raised it.

### An audit kept as JSON

An application that keeps the audit beside the decision reads it back later, and `explain` gives of
it the explanation that it gave then:

```rust
{{#include ../../../crates/jlens-core/tests/guide.rs:stored_audit}}
```

It reads what `serde_json::to_string`, `jlens eval --audit json` and the packages write, in this version
or in an earlier one. `serde_json::from_str` stops at 127 levels, and each level of the tree is two of its
JSON: the audit of 63 conditions joined by `and` is too deep for it. The spans are those that were written:
Rust and the command line count bytes in them, the Python package code points, and the WebAssembly and
Java packages UTF-16 units.

## What is recorded

The audit tree mirrors the evaluation, not the syntax: a node evaluated three times (once per
item, or once per function call) appears three times. Each `AuditNode` has these fields:

| Field | Meaning |
|---|---|
| `node`, `kind`, `op`, `span`, `source` | The syntax-tree node, its type, its operator or function, its location and text: the text at its span without comments, the white space between its words collapsed, shortened to `max_source` characters (an ellipsis marks the cut). A string, a quoted name and a regular expression keep their white space, a string's line breaks and tabs written as escapes (`\n`, `\t`) |
| `label`, `message`, `checkId` | From the node's annotation |
| `output`, `outcome` | The value produced, and whether it was `true`, `false`, another value, `undefined`, or an `error` |
| `operands` | For comparisons: the two values compared. In JSON, one that was undefined is `null`, as one that was `null` is |
| `undefinedOperands` | In JSON, where one of the operands is `null`: which of the two were undefined, such as `[true, false]`. An audit written before 0.41 does not say it, and its `null` operands are read as undefined |
| `shortCircuited` | For `and`/`or`: the right side was not evaluated |
| `branch` | For conditionals: `then`, `else` or `none` |
| `binding` | For `$x := …`: the variable bound |
| `filters` | Predicate filters applied: the predicate's node, `source`, and `label` and `checkId` from its annotation; items tested, items passed, and a sample of rejected items, each the item the predicate tested (in a tuple stream, `items#$i[…]` or `items@$o[…]`, the item, not the tuple that carries its variables). A field that is not there has no items to test: 0 of 0 pass |
| `input` | The context value (level `full` only) |
| `children` | Recorded evaluations nested inside this one |

The header records:
- the engine version;
- FNV-1a hashes of the expression and of the input document, so you can tell later exactly
  what was evaluated;
- the evaluation timestamp (the value of `$now()`) and its duration;
- the steps the evaluation took (`steps`), the number to compare with a
  [step limit](crate.md#guardrails);
- the level it was recorded at (`level`);
- the result, or the error, whole.

### Levels

| Level | Records | Typical use |
|---|---|---|
| `decisions` (default) | The root, plus nodes that decide: comparisons, `and`/`or` and their operands, conditionals, bindings, nodes producing booleans, nodes with filters, annotated nodes | Explanations, storing the reasons for a decision |
| `full` | Every evaluated node, with its input | Debugging an expression |
| `off` | Only the header | Recording what was evaluated and the result |

At level `decisions`, nodes that decide nothing are collapsed: their recorded descendants move
up to the nearest recorded ancestor. Inside a filter, the per-item evaluations are summarized
into the filter's statistics instead of being recorded one by one. Values are captured only for
the nodes recorded. At level `full`, every node inside a filter is recorded, and a filter
nested in another's predicate records its own statistics on the node that applies it.

A call in tail position of a function's body, which jlens makes in a loop so that a recursion
does not grow the stack, is recorded where it stands, with its annotation, nested in the call
before it, and with the value of the last call, which is its own.

### Bounds

Audits of large documents stay bounded. `CaptureLimits` sets:

| Limit | Default | Effect |
|---|---|---|
| `max_items` | 10 | Items (or object fields) kept per captured value; the rest becomes `"… N more"` (a field `"…": "N more"`, unless a field kept has the key `…`) |
| `max_string` | 200 | Characters kept per string and per object key; longer ones end with `…` |
| `max_depth` | 4 | Nesting depth kept in captured values |
| `max_rejected` | 5 | Rejected items kept per filter |
| `max_nodes` | 10,000 | Recorded nodes, the root included; past it, a node is dropped, its recorded descendants and filters going to its parent, and `truncated` is set. A cut tree holds `node_count` nodes, all reached from the root |
| `max_source` | 200 | Characters of source text kept per node |
| `max_captured` | 8 MiB | Bytes captured by the whole audit, about those of its JSON: the values of its nodes and filters, and the names, labels, messages and errors beside them. Past it, each keeps what begins in its first 256 bytes, the rest of an array or an object becoming `"… N more"`, and `truncated` is set |

The limits before the last bound each value, and many nodes may capture the same one. `max_captured` is
taken in the order of the evaluation: what was captured first stays whole, and the values of the outermost
nodes, which end last, are cut short. With these defaults, the largest audit takes some 170 MB of memory, and
20 MB of JSON, or more where its texts are full of quotes and line breaks, which JSON escapes. The header has
the result whole, which is not counted, and an explanation shows its first 8 MiB.

Whatever the limits, a tree nests at most `MAX_TREE_DEPTH` (250) levels, the root included, so
that code walking it by recursion, its serialization and the packages' conversions among it,
stays within the stack. In the audit of a deep recursion, a node that would make it deeper is
dropped as one past `max_nodes` is, and `truncated` is set: the deepest levels are kept.

The nodes being evaluated at once, each holding what its events told until it ends, are bounded
too, at `max_nodes` or 10,000, whichever is more. A recursion in tail position, which has no
depth limit, nests each call in the one before; past that bound, the nodes a call evaluates are
not recorded, their filters' statistics go to the deepest node kept, and `truncated` is set.
Two million calls audited take 25 MiB, as they took 834.

## Event logs and custom tracers

Auditing is built on a lower-level interface, the `Tracer` trait. The evaluator calls a
tracer's methods as it goes:
- `enter`/`exit` for each node;
- `operands` for each comparison;
- `short_circuit`, `branch` and `bind`;
- `filter_begin`, `filter_item` and `filter_end` for filters.

You can implement your own tracer, for example to collect metrics, and pass it to
`Expression::evaluate_traced`. jlens provides three:

| Tracer | Output |
|---|---|
| `AuditCollector` | The `AuditTree` described above |
| `JsonlTracer` | One JSON object per event (`jlens eval --trace-log events.jsonl`). Each value is bounded by itself, as the log keeps none, whatever `max_captured` is. An undefined one is `null`, with `"undefined": true` beside it, or `undefinedOperands` as in the tree |
| `TracingTracer` (feature `tracing`) | Events on the `tracing` target `jlens::eval`: entries and exits at `TRACE`, decisions at `DEBUG` |

## Performance

When no tracer is attached, auditing costs one check per evaluated node. Compared with the
evaluator before tracing existed, interleaved benchmark runs measured between −5.7% and +2.7%
across five workloads, within the noise of the machine. With a tracer attached, evaluation does
more work in proportion to what is recorded. Level `decisions` is the cheapest useful level,
and `full` records every node with its input; [Performance](../architecture/performance.md)
gives the shipping rule's times at each level, which `cargo bench -p jlens-core -- audit`
measures.

## Limitations

- The nodes of a text evaluated by `$eval`, and of the internal helper behind function
  composition (`$f ~> $g`), are left out, as their spans would not be the expression's: the
  `$eval` call is recorded with its value, and the expression's own functions they call are
  recorded where they run.
- The audit captures values as JSON. Functions appear as `"<function>"`, and undefined values
  are omitted, but for an operand, which `undefinedOperands` tells from one that is `null`.
