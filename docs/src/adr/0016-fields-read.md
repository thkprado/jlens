# 0016 — The fields an expression reads

**Status:** Accepted.

## Context

An application that evaluates rules builds their input first, often from a database or a
service. Knowing which fields a rule reads, it could fetch only those, and show which rules
depend on a field. Roadmap 0.18 asks jlens to answer from the expression alone, for one
expression or for several evaluated on the same input, and later to skip, when it parses JSON
text, the fields no evaluation will read.

[ADR 0010](0010-lazy-input.md) already reads an input lazily, one level or one field at a time.
That serves an input the application holds in memory. It cannot tell the application, before
the input exists, what to fetch, and it reads JSON text whole.

Three facts bound the design:

- **JSONata is dynamic.** A field name can be computed (`$lookup($, $name)`), a value can reach
  a function whose body is unknown, and `$eval` runs an expression given as a string. The
  answer is an upper bound: everything the evaluation may read, and as little more as the
  analysis can manage.
- **A wrong answer is silent.** A field left out reads as undefined, and the rule gives another
  result without failing. The analysis needs a test over every expression jlens has, not a few
  examples.
- **The analysis knows no types.** `items.quantity` reads `quantity` in `items` when `items` is
  an object, and in each of its items, at any depth, when it is an array: the path step maps
  over arrays (`lookup` in jsonata-js). The analysis cannot tell which, so its answer must hold
  for both.

## Decision

### 1. What the analysis returns

`Reads` holds what an expression reads of its input and of each binding: a `Read` for the input
(none when the expression does not read it), a `Read` for each binding it reads, by name, and a
flag, *every binding*, that `$eval` sets (decision 7). A `Read` says what is needed of a value,
whatever its type:

- **`Whole`**: the value as it is.
- **`Fields`**, a map from field names to their own `Read`: of an object, only these fields; of
  an array, its items, each needing the same `Fields`, at any depth; of a scalar, the scalar.
  An empty map needs the value but none of its fields: what `$count`, `$exists` and `$type`
  read.

A field absent from a map is not read. The items of an array share the node of the array
because a path step does not distinguish them; the analysis never tracks indices.

Its JSON form, which the WebAssembly and Python packages and the CLI use, writes `Whole` as
`true` and `Fields` as an object:

```text
$sum(items[type = "book"].(price * quantity)) * (1 - $discount)

{"input": {"items": {"type": true, "price": true, "quantity": true}},
 "bindings": {"discount": true}}
```

**Cutting** a value by a `Read` keeps what it says: `Whole` keeps the value; `Fields` keeps an
object's listed fields, each cut by its own `Read`, cuts each item of an array by the same
`Fields`, and keeps a scalar. **The guarantee**: an expression evaluated on its input and
bindings cut by its `Reads` gives the same result, or the same error code, as on the whole
ones. Truthiness is the reason a test reads its value whole: cutting every field of an object
makes it `{}`, which is false.

### 2. The union

`Reads` and `Read` have a union: what either reads. `Whole` absorbs everything; two `Fields`
merge their maps, uniting the `Read`s of a field present in both; the input and each binding
unite the same way, and the flag is or-ed; where it is set, every binding is whole, as an
expression's own `Reads` gives them (0.40 #34). The union is commutative, associative and
idempotent. An input cut by the union of several expressions' `Reads` gives each of them its
result, since each `Read` of the union contains that expression's own. The analysis stays per
expression; an application unites the results it needs, and decision 9's parse takes a result,
not an expression, so that one `Document` serves several rules.

### 3. How the analysis works

It walks the processed tree once (`Expression::ast`, where `%` slots, stages and groups are
resolved), as an abstract evaluation. The abstract value of an expression is a set of
*places*: the input or a binding, followed by field names. Reading field `f` of a value
extends each of its places by `f`; *using* a value, as an operand, an argument or the result,
marks its places `Whole`. Literals and computed values (a sum, a string, a new object) have no
places: whatever they were computed from was marked when they were computed. The context `$`
starts as the input's place, `$$` is always that place, a local variable has the places of its
value, and a variable bound nowhere in the expression that is not a built-in is a binding.
The value of the whole expression is used.

The places stay finite: they grow by one name per step of the tree, and decision 6 cuts every
cycle through functions. Recursion goes through `stack::grow`, and the parser's cap of 1,000
levels bounds the depth.

| Construct | Reads | Places of its value |
|---|---|---|
| A literal: string, number, boolean, `null`, regex | — | none |
| `$` | — | the context's |
| `$$` | — | the input's |
| `$x`, bound in the expression | — | those of its value |
| `$x`, bound nowhere and not a built-in | — | the binding `x` |
| A field name `f` | — | the context's, each extended by `f` |
| A path `a.b.c` | each step with the previous step's value as context | the last step's |
| A filter `[p]` | `p`, with the item as context, used | the step's |
| A sort `^(k, …)` | each key, with the item as context, used | the step's |
| A group `e{k: v}` | `k`, with the item as context, used; `v`, with the group (the places of `e`) as context, used | none |
| `*`, `**` | the context, whole | none |
| `%` | — | decision 4 |
| `-x`, `+ - * / %`, comparisons, `&`, `in`, `..`, `and`, `or` | the operands, used | none |
| `c ? t : e` | `c`, used | the union of `t`'s and `e`'s |
| `a ?: b` | `a`, used | the union of `a`'s and `b`'s |
| `a ?? b` | `a`, needed (an empty `Fields`) | the union of `a`'s and `b`'s |
| `[a, b, …]` | — | the union of the items' |
| `{k: v, …}` | keys and values, used | none |
| `(a; b; …)` | each expression, in a scope of its own | the last expression's |
| `$x := v` | `v` | `v`'s, which `$x` takes |
| A function call, `x ~> f(…)` | decision 5 | decision 5 |
| `function(…) {…}`, a partial application | decision 6 | none |
| A transform `\| p \| u, d \|` | decision 6 | none |

### 4. `@`, `#` and `%`

- **`step@$v`** gives `$v` the places of the step's value; the next step keeps the step's
  context, as the evaluator does.
- **`step#$i`** gives `$i` no places: it is a number.
- **`%`** has the places of the context of the step that binds its slot: the evaluator binds
  the slot's label to that context (`ancestor_label`). `Order.Product.{"order": %.OrderID}`
  reads `OrderID` of each order, not the order whole. The roadmap listed `%` among the
  constructs that read whole; following the slot costs no more than following a variable.

### 5. Functions

A function call uses its arguments and returns a value without places, except for the
built-ins below. A built-in whose signature takes the context when an argument is missing
(`-`) reads the context as that argument.

| Function | Reads | Places of its value |
|---|---|---|
| `$count`, `$exists`, `$type` | the argument, needed (an empty `Fields`) | none |
| `$lookup(x, "k")`, with a literal key | — | `x`'s, each extended by `k` |
| `$append`, `$reverse`, `$shuffle`, `$zip`, `$merge` | — | the union of the arguments' |
| `$filter(a, λ)`, `$single(a, λ)`, `$single(a)` | `λ`'s body, its value used | `a`'s |
| `$map(a, λ)` | `λ`'s body | those of `λ`'s body |
| `$sort(a, λ)` | `λ`'s body, its value used | `a`'s |
| `$reduce(a, λ, init)` | `init` and `λ`'s body, used | none |
| `$reduce(a, λ)` | `λ`'s body, used | `a`'s |
| `$eval` | decision 7 | none |
| Every other built-in, `$lookup` with a computed key among them | the arguments, used | none |
| A binding: a host function | the arguments and the context, used | none |
| Another function: a local variable, a computed value | the arguments, used, and the context where the function may read it (below) | none |

Here `λ` is a lambda written as the argument. Its body is analysed where the call is, with the
call's context, and its parameters take places: the item parameter of `$filter`, `$single`,
`$map` and `$reduce`, both parameters of `$sort`, and the array parameter, have the places of
`a`; the index and `$reduce`'s accumulator have none, which is sound because what flows into
them is used. Without `init`, `$reduce` starts from the first item and returns it when it is
the only one, so its accumulator and its value have the places of `a`. When the function
argument is anything else, `a` is used whole.

A host function can read the context of its call (`HostCall::input`), so a call to a binding
uses the context: `$tax(price)` at the top of an expression reads the whole input, and
`price.$tax()` reads `price`. A call through a local variable or a computed value uses the
context only when the function it may reach reads it: a binding, a lambda with a `-` in its
signature, or such a built-in taken as a value. Where the analysis does not follow the function,
it decides once it has seen the whole expression, by whether one of those went where the call may
find it (amendment of 0.41 #3).

A call to a binding reads the whole input when it stands at the top of an expression, and
`Whole` absorbs the rest of a union: one such rule would keep a whole document for every rule
evaluated on it. So an application can mark a host function as not reading the context of its
call. `HostCall::input` then gives nothing, so the mark is a guarantee rather than a promise,
and the analysis, given the bindings (`Expression::reads_with`), reads only the arguments of a
call to a marked function. Without the mark a host function reads its context, as before.
Making that the default instead would change the API, a question for the API work
(ADR 0015).

*Amended with the implementation (roadmap 0.18, item 2): the rows for a binding and for
`$reduce` without `init` were found then.*

Every built-in not in the table falls in the default row, which is always sound: a new built-in
needs no entry to be safe, only to be precise. The table lives next to the catalog in
`functions/`.

A binding or host function named after a built-in shadows it during the evaluation, but the
analysis takes the name as the built-in's. The guides say so: such an application cannot cut
its input by the analysis for the rows above. `Expression::input_read` tells it to keep the input
whole (amendment of 0.41 #3).

### 6. Lambdas and transforms

A lambda that is not the argument of decision 5's table is analysed once, where it is defined:
its parameters have no places, its context is the context of its definition (as the evaluator
binds it), and its body's value is used. Its calls use their arguments. A value passed to a
function the analysis does not follow is therefore read whole, and the function's body adds
only what it reads by other ways: the context of its definition, `$$`, outer variables,
bindings. This holds for recursion without a fixed point.

A transform is a function: what it is applied to is used (its copy is made from the whole
value), and its pattern, update and delete are analysed as a lambda's body, with a context of
no places, which the analysis does not follow (follow-up of 0.41.1).

### 7. Where it gives up

The analysis reads a value whole where it cannot follow it: `*` and `**`, `$keys`, `$string`,
`$each`, `$sift`, `$spread`, `$lookup` with a computed key, a value passed to a function other
than decision 5's lambdas (a lambda bound to a variable, a host function, a transform), the
values of a constructed object, and the result.

`$eval` gives up on everything: the expression it parses can read any variable of the
environment in which it is called, the bindings included. Its `Reads` is the input whole, every
binding the expression names whole, and the *every binding* flag, which tells the application
to keep all its bindings.

A transform whose pattern, update or delete assigns a variable, outside a lambda or a block of
its own, gives up on the input and the bindings named in the same way (amendment of 0.38): the
assignment runs in the frame of the transform's definition, where code after any of its calls
sees it, and the analysis does not place those calls.

### 8. The API

- **Rust:** a module `jlens_core::reads` with `Read` and `Reads`; `Expression::reads()`, and
  `Expression::reads_with(&Bindings)`, which knows the host functions marked as not reading
  their context (decision 5), and since 0.41 #3 `reads_knowing` and `input_read` (below);
  `union` on both; `Read::cut` on a `serde_json::Value`; accessors for the input, a binding and
  the flag; `Serialize` and `Deserialize` to the JSON form. The exact names are settled with
  the implementation, and `cargo-semver-checks` reviews them.
- **WebAssembly:** `Expression.reads(bindings?): Reads` and `unionReads(reads: Reads[]): Reads`,
  with `type Read = true | { [field: string]: Read }` and `interface Reads { input?: Read;
  bindings: Record<string, Read>; everyBinding?: true }`. A JavaScript function cannot read the
  context of its call (`this` is `undefined`), so the package marks every one, and `reads` takes
  the bindings, as `reads_with` does.

  *Amended with the implementation (roadmap 0.18, item 3): `reads` takes the bindings. Amended by
  0.40 #76: `Reads` has `locals?: string[]`, the names the expression binds itself (below).*
- **Python:** `Expression.reads(bindings=None)`, a `dict` in the JSON form, and
  `jlens.union_reads(reads)`, with the stubs typing both. A Python function does not receive the
  context of its call, so the package marks every one, as the WebAssembly package does.

  *Amended with the implementation (roadmap 0.18, item 3): `reads` takes the bindings.*
- **CLI:** `jlens reads`, given an expression or one or more `--file`s, prints the JSON form on
  stdout: one `Reads` for one expression, an object keyed by file for several, or their union
  with `--union`. It follows [ADR 0008](0008-cli-machine-contract.md): a parse error fails as
  `check` does.

  *Amended with the implementation (roadmap 0.18, item 3): `-f` prints an object keyed by file
  even when it is given one file, so that a glob pattern's output does not change shape with
  the number of files it matches.*

### 9. Parsing only the fields read

Roadmap 0.18, item 4, gives `Document::parse` a `Read` (one expression's, or a union's) and
skips, while it parses, the fields it does not list, building the document cut by it. It is
kept only if the parse of wide documents measures faster; the performance page records the
outcome either way.

*Amended with the implementation (roadmap 0.18, item 4): `Document::parse` keeps its signature,
and `Document::parse_cut` takes the `Read`. It is kept: a 1 MB document cut to two fields of
each record parses four times as fast. The fields it skips are checked as JSON syntax only, so
a number too large for a float or a lone surrogate escape passes there, where `parse` rejects
it. In the WebAssembly and Python packages, `Document.fromJson` and `Document.from_json` take
a `Read`, and `evaluateJson` and `evaluate_json` parse their input cut by the expression's own
`reads()`, without bindings, which reads at least what it reads with any. So does `jlens eval`,
except with `--explain`, `--audit` or `--trace-log`, which show input values; with `--filter`, it
parses a matching document again, whole, to print it.*

## Alternatives not taken

- **Reusing the language service's typing** (`jlens-schema`). It types an expression against a
  schema to complete and check it, where being approximate is harmless; it lives above the
  core, and decision 9 needs the analysis in the core.
- **Recording what evaluations read**, through the tracer of [ADR 0004](0004-audit-tracer.md),
  on sample inputs. It gives a lower bound, the opposite of what cutting needs: an input unlike
  the samples reads fields they never reached.
- **Separate nodes for an array and its items, or for indices.** The path step treats an array
  and its items alike, and the analysis knows no types; two nodes would always be merged.
- **A flat list of dotted paths.** Field names may hold dots and any character, and the tree
  gives such a list easily.
- **Following every lambda into each of its calls**, with a cap on recursion. More precise for
  functions bound to variables, at the cost of an analysis that grows with the calls. It can
  come later if rules ask for it.

## Consequences

- The paths, comparisons, filters and aggregations rules are mostly made of are exact.
  Expressions that use `*`, `**`, `$string`, `$eval` or their own functions on input values
  read much of it whole.
- The analysis follows the evaluator: a new construct, or a change in how one reads its
  operands, must change it. The default for functions keeps new built-ins sound. The test is
  the suite: every case evaluated on its input and bindings cut by its `Reads` gives the same
  result or error code. Property tests check that random expressions never panic, that deep
  ones stay within the nesting cap, the laws of the union, and that an input cut by the union
  of several results gives each expression its result.
- An application that shadows a built-in with a binding or a host function cannot rely on the
  rows of decision 5 for it.
- The analysis runs on demand, not when an expression compiles; its cost is linear in the tree
  times the places it carries.
- Implementation, in order: the analysis, the cut and the Rust API, with the tests above
  (roadmap 0.18, item 2); the WebAssembly and Python packages and the CLI (item 3); the pruned
  parse (item 4).

## Amendment: `$merge` needs its arguments (0.24)

The row of decision 5 for `$append`, `$reverse`, `$shuffle`, `$zip` and `$merge` read nothing
of their arguments: what reads them is whatever uses the value. But `$merge` fails with `T0412`
on an item that is not an object, whether or not its value is used. `($y := $merge($x); a)`
read nothing of `$x`, so the bindings cut by its `Reads` dropped `$x`, and the expression gave
`a` where the whole bindings gave `T0412`. A run of the property tests with
`PROPTEST_CASES=100000` found it (roadmap 0.24 #6).

`$merge` now reads its arguments as `$count` does, needed: a cut keeps each item and its kind,
which is all the check looks at. The places of its value are unchanged. The other four accept
any value.

That kept the error code, not its text: the `T0412` gives the whole argument as its `value`, and
against a `Document` the bindings cut by that `Reads` showed `{"p": [...]}` as `{}` there. The
property tests found it in 0.31 (`a[($y := $merge($x); 1)]`), and `$merge` reads its arguments
whole since.

## Amendment: a focus and a tail call (0.24)

A run of the property tests with `PROPTEST_CASES=100000` found two more expressions whose
input, cut by their `Reads`, gave another result (roadmap 0.24 #7). Two rules change.

- **`step@$v`** (decision 4) now needs the places of the step's value. The path makes one
  tuple for each of its items, whether `$v` is used or not, and the next step goes on with the
  context once for each. `$x@$v#$j` read nothing of `$x`, so the cut bindings left it out, and
  the expression gave nothing where it gave the input once for each item of `$x`. A cut that
  keeps each item, as `$count` needs, is enough.
- **A tail call** of a lambda's body is what the trampoline evaluates: the function and its
  arguments, and nothing else. A group-by written on the call is not applied, in jsonata-js as
  in jlens: in `function($y) { $zip(items){1: 1} }` the value is the result of `$zip`. The
  analysis applied the group-by, so the value had no places, and `items` was only needed where
  the result held it whole. It now analyses the call alone, as the evaluator runs it.

### Follow-up: a group-by on a tail call (0.24 #8)

jlens now applies a group-by written on a call in tail position, as it does outside a lambda
([compatibility](../language/compatibility.md#evaluation)): `tail_call_optimize` leaves such a
call out, as it leaves out a call with a predicate. A tail call is then the call alone, so the
analysis evaluates the thunk's body again, as it did before #7, and applies the group-by where
the evaluator does: `function($y) { $zip(items){1: 1} }` gives one object, and needs `items`.

### Follow-up: a callback's own context (0.39 #10)

The trampoline applies a tail call's function with the context of the lambda's call. A built-in
that calls back a lambda passed to it as it is gives the lambda the input it was made in, as
jsonata-js does (0.36 #19), so a tail call of its body reads that input too: in
`$map([1], function($e) { $map([2], function($f) { $string() }) })`, `$string()` gives the whole
input. The analysis counted only the contexts of calls, so the cut input gave `["{}"]`. A function
called in tail position now also reads the context the lambda's body is analysed with, as it
would outside a tail call.

## Amendment: the evaluation reads its variables by the analysis (0.27)

Until now the analysis served applications: jlens did not act on it, but for the CLI, which parses
its input cut. An evaluation against a `Document` now does (roadmap 0.27 #5). It cannot read a
variable lazily, as `evaluate_with` does, since a lazy value borrows the `Bindings` and a
document's values are `'static`
([ADR 0019](0019-documents-from-rust-values.md#variables-of-evaluate_document)), so it converted
each variable whole. It now converts each variable as far as `Reads` says, with what makes that
safe in the crate rather than in the application:

- The analysis runs once for each expression, on the first evaluation with variables to convert,
  and is kept with it. An evaluation with none does not run it. It runs without the bindings, so
  it holds for all of them: a host function marked `without_input` only narrows what `reads_with`
  says of the input.
- The rule above that this cannot follow, a binding named after a built-in, is checked at each
  evaluation. The analysis notes the built-ins the expression names, as a variable or as a field,
  since `count()` looks up a variable `count`, and `clone` when it holds a transform, which
  calls it by name. When a variable, a document or a host function takes one of those names, the
  variables are converted whole, as before.
- Where the analysis gave up (`$eval`, or a variable bound where it could not follow), they are
  also converted whole, not only the ones it names.
- The fields of an object are looked up, not walked, so that a wide object costs what is read
  of it, and come out in the order of the `Read`. An expression that reads an object in a way that
  can show its order reads it whole.

What was promised is the result and the error code, and an evaluation promises more: the same
error text as well. The property test that compares `evaluate_document` with `evaluate_with`
compares the text, and finds no difference, as a value that reaches an error has been used, and
so read whole. One error shows a value that was not (0.40, found by that property): the `T0411` of
a built-in that takes its context where an argument is missing, as `$x[2].$uppercase()` with an
object. The analysis reads the context's kind alone, which is what the check looks at, so the
code, the message and the position are the same, and the error's `value` shows of a variable only
what was converted, `{}` there. Reading the context whole would convert it, or in `Reads` keep the
whole input, for every call whose arguments may leave the parameter empty, such as
`$substring(name, 0)`, whose first argument the analysis does not know to be a string.

Comparing the two in the differential tests found a hole in the analysis itself, which every
`Reads` had: a variable assigned in a branch counted as assigned from then on, so that in
`a ? $x := 1 : $x` the second `$x` read nothing of the binding `x`, and the bindings cut by the
`Reads` gave another result when `a` was false. An assignment now counts as sure only when
nothing around it in its scope but blocks and assignments can leave it out. Otherwise a later
read reaches the variable and what is outside it, the binding included. That is an upper bound:
`$f($x := 1); $x` also reads the binding `x`.

A lazy read still does less where an expression reaches a few items of a long array:
`$v.items[3].price` converts `price` of every item, since `Read` has no items. Roadmap 0.27 #8
looked at that, and `Read` stays without them. Inputs read on demand did not need them: the
evaluation knows what it picks when it picks it
([ADR 0010](0010-lazy-input.md#follow-up-a-predicate-that-picks-many-items-027-8)). A variable
would, as it is converted before the evaluation, but items need more than a new field. A position
holds only where no array lies above the array it picks from, since a path flattens those, and it
would have to hold for every other use of the place, whichever of the analysis's paths reads it,
where a wrong answer is silent. The items left out would need a stand-in to keep the positions. A
`Read` of the public API cannot say any of this without changing its JSON form. An application
that reads a few items of a long variable has two ways that convert nothing: the variable as a
`Document` of `evaluate_document_with`, or `evaluate_with`, which reads it lazily.

## Amendment: the union of `Read`s in the packages (0.40)

A value can be the input of some expressions and a variable of others, as a Java `Document` is
when it is passed both ways. What to keep of it is the union of a `Read` from each: the `input`
of some answers and an entry of the `bindings` of others. Rust had `Read::union`; the packages
had only the union of whole `Reads`, which an application met by wrapping each `Read` as the
input of a `Reads` of its own (roadmap 0.40 #22). Each package now unites `Read`s:
`jlens_union_read` in the C API, `Read.union` in Java, `union_read` in Python and `unionRead` in
WebAssembly, each taking a list of `Read`s. The union of none is `{}`, the value with none of its
fields, which unites with any `Read` to that `Read`; `Read` has no form for reading nothing.

## Amendment: the order the evaluation runs in (0.40 #25)

Decision 3 walks the tree once, in the order of the source. The evaluation does not always run
in that order, and the review of `ab70df7` found four places where `reads` then left out what
it read, so that `Document::parse_cut` and `evaluate_document`, as `jlens eval` runs them, gave
a wrong result with no error (roadmap 0.40 #25):

- **A body run for each item.** A step, a predicate, a sort's keys and a group's keys and values
  run once for each item, or each group. An assignment among them that is not in a block or a
  lambda of its own (`$count($x := $$.a)`) runs in the frame around them, and the next item reads
  it before its own assignment: `[1, 2].[$x.c, $count($x := $$.a)]` reads `a.c`. Such a body is
  analysed again while a run changes a variable of a scope around it, so that each read sees
  every value an item before could assign; the places only grow, so the runs end. A chain of
  assignments moves a value one variable per run: past eight runs, or once the analysis has met
  16 times the expression's nodes, it gives up on the input and the bindings named, as `$eval`
  does without the flag. A function defined in such a body and analysed again is analysed once,
  with the contexts of both definitions.
- **A group's keys before its values.** The evaluation computes every key, for every item,
  before any value: a key's assignment is seen by every value.
- **A partial application's arguments before its function.** `f(?, $count($x := a))` evaluates
  its arguments, then `f`, which sees `$x`.
- **A step that gives tuples.** `(a.b)@$v` before a `%` makes its block give the tuples of
  `a.b`: their `@` is the next step's context, and the evaluation binds neither `$v`, nor an
  index nor an ancestor. The analysis takes the step's value as a context too, and binds those
  variables as maybe bound, so that a read of `$v` also reads a binding `v`; it does so even if
  the block should give no tuples, which costs a field or a binding read in that case only.
  A later amendment says where a path binds them (0.40 #51).

A variable of the expression named after a built-in, met where the analysis has not seen it
bound, was taken for the built-in, which in the wrong order it may not be. The analysis gave up on
one after this change, as on any variable it had not seen bound, until a later amendment (0.40
#78). A binding named after a built-in still reads as the built-in (decision 5).

A property test checks the whole: each expression generated, its generator writing these
forms, gives the same result on the input parsed cut by its reads and its bindings cut, as on
the whole ones.

## Amendment: the frames of a path of tuples (0.40 #51)

A path that binds an `@`, `#` or `%` label had one scope for all its steps, and a step that
assigns a variable was analysed again there, as any body run for each item. The second run then
found the step's own `#$i` bound, where no item's run does: a step runs before it binds. A
function defined in the step read the step's `$i` alone, and a variable given a copy of the outer
`$i` held nothing, so `reads` left the outer one's fields out:
`($i := a; items.[(function() { $i.c })(), $x := 1]#$i)` gave `reads` without `a.c`. Keeping the
clock of the function's first definition would mend the first form only. The analysis now follows
the frames the evaluation makes:

- **Before the tuples.** The steps before the first that binds a label run in the frame around the
  path, for each item, so what they assign is seen after the path:
  `($x := a; items.[$x := $$.b].$#$i; $x.c)` reads `b.c`. A sort that makes the tuples compares in
  that frame too. They are analysed in the scope around the path, again while they change it.
- **With the tuples.** From that step on, what runs for a tuple runs in a frame of its own, which
  binds what the tuple carries and is dropped with what was assigned in it. Such a step is
  analysed once, and what it binds is bound after that, in the scope the path's tuples have.
- **An array constructor that starts the path** is evaluated for no tuple, and jsonata-js never
  binds its `#$i` or `@$i`: `[1, 2]#$i.[$i.c]` reads the outer `$i`. They are bound as maybe
  bound.
- **Tuples no path takes.** The parser refuses most (`S0217`), but a function's body can give
  them, and `~>` pass them on, as in `(items.a)[%.p = 1] ~> $string`. They are then objects whose
  fields are what they carry, or bring their variables to a path elsewhere, and the analysis gives
  up.

A body analysed again thus never surely binds a variable of a scope around it, which a debug
assertion checks as the property tests run; that is what makes the places only grow from one run
to the next. The property's generator writes these forms: the analysis before failed after 12 to
540 cases, in ten runs.

## Amendment: a path that ends before its labels (0.40 #74)

A step that gives nothing ends its path. Where it comes before the step that binds a label, there
are no tuples, and the evaluation runs what would run for each of them once, for no item, in the
frame around the path: the group of the path, but for the pairs whose key is then undefined, and
the predicates and the group of a block around it. A label there names what it did before the path:
with no orders, `orders.items@$i{"k": $i.name}` gives the name of the variable `i` around it, or of
the bindings. The analysis looked at them in the scope of the tuples alone, and `reads` left out
what they read outside and what they assign there. They are now analysed for both frames at once:

- **A read reaches both.** What the path bound is taken as maybe bound, by the clock that a
  function's body uses for a variable assigned after its definition, so that a read of `$i` goes
  on to the scopes outside and to the binding. A function defined there keeps that.
- **An assignment is made in both**: in the scope of the tuples and, as maybe assigned, in the one
  around it, as far out as the paths around may have ended too.
- **Only where the path may end.** A path whose first step makes the tuples has them, or nothing
  to group. The value of a pair whose key is a field of the item, the item, or `$string` of one
  (`{sku: $i.name}`) is not evaluated for no item. What runs in a step after the label runs for a
  tuple, or not at all.
- **A label on what never gives tuples** (`$@$x[...]`) binds nothing: its predicates run in the
  frame around it, and are analysed there.

Analysing these parts twice, once in each scope, finds the same omissions, but a label was then a
variable the analysis had not seen bound, on which it gave up (until 0.40 #78): a group as common
as `Account.Order@$o.Product{Name: $o.OrderID}` would have read the whole input. The time doubles
with each group inside another, too: 18 of them took 172 ms, where one analysis takes 0.13.

`reads` may so list the name of a label among the bindings. An application that reads its variables
by those names ignores one it does not have. One that refuses an expression for the names it does
not know needs to tell a label from them, which the next amendment gives it.

A read looked at every function being defined around it once for each scope around it. The two are
now followed outwards together, and a definition keeps no copy of the list: 20,000 reads under 240
functions, one inside another, take 19 ms on an Apple M1 where they took 1,450.

The initial value of `$reduce` was not read when its function does not use its accumulator, though
whether there is one decides if the function is called for the first item. It is now needed, with
none of its fields.

The property's generator writes eight of these forms, each of which finds an omission in the
analysis before within 1,000 cases.

## Amendment: the names the expression binds itself (0.40 #76)

An application that lets its users write expressions refuses one that names a variable it does not
have, by the bindings of the expression's reads (roadmap 0.40 #20). Among them there may be names
that the expression binds itself, where a read may come before the name is bound: a variable
assigned in a branch, or after a function that reads it; and, since #74, a label of a path that
may end before it. The last is how a group-by over a join is written: that check refused
`orders.items@$o{$o.id: $sum($o.price)}`, in which nothing is wrong.

`bindings` must keep those names, as an application may cut its variables by it, and one of theirs
is read where the expression has not bound its own. So `Reads` also says which they are:

- **`locals`** lists the names of `bindings` that the expression binds itself wherever it reads
  them: each read finds a label or an assignment of the expression's that may have bound the name.
  One read that finds none, as in `(orders.items@$o.sku; $o.id)`, makes the name the application's
  alone, whatever the other reads find. A name of a built-in is in neither list: a read that finds
  none finds the built-in.
- **The JSON form** has it after `bindings`, left out when empty: that of most expressions is the
  text it was, and a `Reads` written before is read as one with no locals. A name that is not
  among the bindings is dropped, as an application may have left out the bindings it does not have.
- **In a union** a name is local where it is to each expression that reads it.
- **`uses`** leaves a local out, unless the service declares a variable of that name.
  `LanguageService::rename` counts one by the same rule, where it looked for labels in the syntax
  tree: a field read through a variable assigned in a branch is renamed too.

The mark covers any variable, not labels alone, since the question is the same, and so the check
agrees with the editor: an expression is refused for a name where the language service warns that
the name is not defined (`W0204`), and a generator of the language service's tests compares the
two. A list beside `builtins()` would say it as well, but `uses` may be given the reads alone, and
several expressions are looked at through their union.

It errs by accepting. After a transform that assigns variables, which the analysis does not follow,
every name the expression binds counts as bound; the values of an object's pairs are analysed in
any order; and a function defined in a block whose last expression gives tuples sees their labels.
A name accepted so and not bound gives nothing, as any variable the application does not have.

**A local is no guard.** With no orders, `orders.items@$secret{"k": $secret}` reads the
application's `$secret`. One that gives a variable its users may not name looks for it in
`bindings` alone, as the guides say.

## Amendment: a name read before the expression binds it (0.40 #78)

The analysis gave up, the whole input and every variable named, where it read a name that the
expression binds somewhere and that no scope had: a net from the time it did not follow the order
of the evaluation, when a name it did not find could be one it had not seen bound. It caught what
is right to write:

- a result named after the built-in that gives it, once #25 had put the names of built-ins in the
  net: `($count := $count(items); $count > 3)`, which 0.39.0 reads as `items`;
- a new value given to a variable of the application's, `$x := $x + 1`;
- a function's parameter with the name of a variable of the application's that is read outside the
  function: `($f := function($rate) { $rate * 2 }; $f(price) * $rate.eu)`.

No result was wrong, but the text was parsed whole, a document cut by what many rules read kept
everything for one of them, and `rename` said that it had lost track of the expression.

**The net is gone.** Since #25, #51 and #74 the analysis binds each name where the evaluation does,
and says that one is maybe bound wherever the order is not known: in a function, one assigned
after its definition; in a body run for each item, one that an item before may have assigned; past
the end of a path, its labels. A name that it does not find is thus not bound, and is what it is
without the expression: the built-in, or the application's variable. What the analysis cannot
follow still makes it give up where it is met, whatever the names: a transform that assigns, tuples
that no path takes, a `%` that finds none, and `$eval`.

- **A call of a built-in's name** is the built-in's unless a variable that the scopes have may hide
  it there, and not wherever the expression binds that name: `$count(items)` above needs `items`
  and none of its fields. Where one may, the call reads what either would.
- **The name in an error** (`foo()` for `$foo()`) is looked up after the step it calls is
  evaluated, as the evaluation does: the step's predicate may bind it.

A variable of the application's used whole still made a call of a function that the expression
defines read its context whole, as if it were a host function that the call reaches: with `$rate`
for `$rate.eu`, the last expression above read the whole input, until the amendment of 0.41 #3.

The property's generator names the variables of a quarter of its expressions after built-ins, and
writes two forms that nothing tested: a function under the name of the `$string` that a group's
key calls, and a built-in taken as a value, then called with its context. Of nine defects put in
the analysis, each of a kind that the net hid or this change could make, the unit tests or the
property find every one. In 265,000 random expressions on which the analysis did not give up
before, its answer is the same in each.

## Amendment: a value worked on and left (0.41 #11)

The analysis answered for the result alone, so a value that the expression copies and leaves had no
place in it: `([$p]; 1)` named no binding. An evaluation against a `Document`, or of a JSON text in
the packages, converts the bindings that the analysis names, and so copied nothing there, where the
other evaluations copied every item. The limits told the two apart: with 200,000 numbers in `$p`,
`max_array_length(1)` failed with `U1001` or let `1` out, and the expression took 199 steps or 4.

**What works on a value needs it** (an empty `Fields`, which keeps each item and its kind),
whatever becomes of what the work gives: an array constructor, its items; `$append`, `$reverse`,
`$shuffle` and `$zip`, their arguments; a path, what its last step gives for each item of its
context; and `$map`, what its function gives for each, as the items for which it gives nothing are
not in the result. Reading a variable, assigning its value to another, or giving it as the value
of a block copies nothing and needs nothing, so `($q := $p; 1)` still names no binding.

A property compares what an expression gives whole and cut under a limit on the length of arrays and
one on steps, most of its expressions leaving the value of a part of them. It found the paths and
`$map` once the first two were done, fails at once on the analysis as it was, and passes 2.5
million expressions.

## Amendment: what a call may reach (0.41 #3)

Decision 5 took every variable of the application's used whole, wherever it was used, for a host
function that any call of a function of the expression's may reach. A common way to write a rule
then read the whole input:

```text
($net := function($p) { $p * 2 }; $net(price) * $rate)
```

So did `> $limit`, `& $currency` or `$round($net(price), $digits)` in its place, and
`($r2 := $round(?, 2); $r2(price))`, though a function applied in part never takes the context of
its call. No result was wrong, but `evaluateJson` parsed the whole text, and a document cut by what
many rules read kept everything for one of them.

**A value now says what it may be**, beside its places: a function that is not the application's, one
that reads the context of its call by its signature, or one that the analysis does not follow, which
is a parameter or the result of a function, a value of an object that the expression builds, or what
`*` gives.

- **A call reads what its function may read.** One of a variable of the application's reads its
  context whole, or what the signature may take where the function is known. One of a function of the
  expression's reads it when a `-` of its signature may take it.
- **A function goes out of sight** in an object, as an argument of a function of the expression's or
  of a built-in that may give it back, and as the result of a function. A call of a value that the
  analysis does not follow reads its context whole when, anywhere in the expression, a function that
  reads its own went out of sight. An operator, or a built-in that takes no function, uses a value and
  leaves it nowhere; one that calls it back, as `$map` does, gives it no context.
- **A tail call hands its context on.** The trampoline applies the function that a lambda calls last
  with the context of the lambda's call. What any such function reads of it, a call of any function
  of the expression's reads of its own: `($f := function($x) { $rate($x) }; $f(price))` still reads the
  whole input.

**Who knows the functions.** The analysis is asked three things, which the bindings tell apart:

- `reads()` holds for any bindings: any variable of the application's may be a function.
- `reads_with(bindings)` takes the functions of the bindings for all there are, and any other name for
  a value, wherever it goes. A call of a name that is none of them, `$tax(price)`, still reads its
  context whole, as the application may have forgotten it. The packages' `reads(bindings)` is this.
- `reads_knowing(bindings)` knows those functions, and takes any other name for one that may be a
  function too. The WebAssembly and Python packages' `reads()` with no bindings is this, for the
  functions registered on the expression.

`input_read(bindings)` gives what to keep of the input of an evaluation: what `reads_with` gives, or
all of it where a binding hides a built-in that the expression names. `evaluateJson` cut its text by
`reads()` in the WebAssembly and Python packages; in the Java package by `reads()` too, which ran as
each expression was compiled, or by `reads_with` where a binding was a function. They all now ask for
this one, at the first evaluation, and so does `evaluate` over the objects of a language, which takes
ahead the fields that the expression reads. The expression keeps the answer for no host function and
for the first four sets of them that it is given, by their names, their signatures and whether each
reads its context. An application has one set for all its evaluations, or a few.

**Twice the expression, about twice the time.** Two expressions of 7 and 28 KB took 0.67 and 0.60 s to
analyse on an Apple M1, and take 1.3 and 1.2 ms. A place was the names that lead to it, copied for each
step, and the places of a value were compared one with all. A place now has a number, and knows the
place it is a field of; a variable's values are united once where they are the same; and the tuples
that leave a block share its table of variables, which was copied at each level. Two limits bound the
size of the answer, as the 256 places of a value bound each step:

- Past 65,536 places in all, a field that the expression has not read yet reads its object whole.
- Past a million names in the paths that `Sites` tells, besides 16 for each node of the expression, some
  are left out, and `complete` is false: `rename` says that it has lost track of the expression.

A unit test counts the places, the variables and the nodes that each of the forms under `reads` in
`benches/growth.json` looks at, and fails where twice the expression takes more than 2.25 times as many;
`cargo xtask growth` times them. Two forms there are products, which a limit bounds: a read under many
blocks, one inside another, looks in each for its variable, as the evaluation does, and the parser
stops at 1,000 of them; and a value to which each block adds places holds up to 256.

**Two names that the expression binds** were told as the application's, so that an application that
refuses the names it does not declare refused what is right to write:

- **What the tuples of a block carry out of it.** `($b := 1; items@$a.price).{"k": $a, "p": %.price}`
  told `$a`, as the block has a frame of its own for `$b`. The labels go out with the tuples, and what
  the block assigns stays in it. A block that starts with an array constructor, as
  `([1].[0]; items@$a.price)`, is one itself where it starts a path, in jsonata-js too: the path has
  its values and no label, `$a` is the application's there, and the language service warns so
  (`W0204`).
- **What a transform assigns in a group over tuples.** Where there is no tuple, the group runs in the
  frame around the path, and the assignment too:
  `(note.items#$a{"k": $$.meta ~> |$|{"z": $a := 1}|}; $a)` gives 1 with no note.

The property's generator writes scenes in which a function goes by each of the ways above, among
them those that must still read the whole context, and the evaluation says which. Of 23 defects put
in the analysis, each of which leaves out one of the rules, the unit tests find every one, and so
does the property.

**What the reads leave out may change.** By the guarantee, two inputs with the same cut give the same
result, and an application that asks which rules depend on a field takes it so. The properties
evaluated an expression whole and cut alone. They evaluate it once more now, with other values
wherever the reads do not look, and fields that the input does not have: a field left out by mistake
may give, where it is missing, what it gives where it is not, and seldom gives the same with another
value.

### Follow-up: what a transform stores (0.41.1 #1)

Decision 6 gave the three parts of a transform a context of nothing, which cannot hold a function. An
update may store one in the object, where it is found again: by the delete, which runs after the update;
and by the update, for an object that the pattern gives again, as `[$, $]`, or one that holds another, as
`[k, $]`. Its call was taken for that of a value which is no function, and read nothing of its context:
`evaluateJson` then left out of the text what the function read, and an evaluation of a `Document` out of a
variable, where 0.40 kept it. This gave `"{}"` for any object `a`:

```text
({} ~> |[$, $]|{"f": $string, "r": $exists(f) ? ($q := f; $$.a.$q())}|).r
```

The three parts now have for context a value that the analysis does not follow, as an object that the
expression builds is: it may be any function that went out of sight. The pattern meets none, as `$clone`
copies no function, but its names read that copy too. `Sites` tells so of the names in the three parts:
`rename` took `name` in `b ~> |$|{"c": (x ? $$.a : $).name}|` for a field of `a` alone.

One form that stores no function reads more than in 0.41.0: `name ~> $label` in a transform, for a
`$label` that may read the context of its call. Where `name` holds a function, `~>` composes the two, and a
call of what it gives hands its context to `$label`; so, as in 0.40, a call of any function of the
expression's then reads its own whole. No expression of the suite reads more.

The property's generator stores the function by a transform in four of nine expressions, in each of the
ways above and composed there. Each way alone fails within ten cases on the analysis as it was.
