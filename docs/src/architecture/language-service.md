# Schema inference and the language service

The `jlens-schema` crate has these modules:

| Module | Role |
|---|---|
| `shape.rs` | The `Shape` model, incremental inference, overrides |
| `jsonschema.rs` | Conversion to and from JSON Schema 2020-12 |
| `uri.rs` | URI references, as a JSON Schema's `$id` and `$ref` need them |
| `typing.rs` | Static typing of expressions against shapes |
| `service.rs` | Completion, diagnostics, hover and signature help |
| `uses.rs` | What an expression uses of its schema, and the list of its fields: `uses/places.rs` finds the places, and `uses/says.rs` gathers what the shapes of each say |
| `room.rs` | How much the entries of an answer may say again |
| `changes.rs` | What changed for an expression between two schemas |
| `rename.rs` | Fields renamed in an expression |
| `values.rs` | JSON values compared as JSON Schema compares them, and sets of them |
| `counted.rs` | What the tests count of the work ([below](#how-the-work-grows)) |

## Inference

A `Shape` describes all the values found at one place in the documents. `Shape::observe` folds
one more value into it:

- **Types.** Each value adds its JSON type. A number written without a fraction is an
  `integer`; one with a fraction or an exponent turns the shape into `number`. The
  `float_roundtrip` feature of `serde_json` preserves that distinction.
- **Objects.** Every field gets a sub-shape, and every object observed increments a counter.
  `required` is `field observations == objects observed`, and `presence` is the ratio of the
  two.
- **Arrays.** All items of all arrays observed here fold into one `items` shape.
- **Scalars:**
  - numbers update the minimum and the maximum;
  - strings narrow a common format;
  - up to ten distinct scalar values are tracked. They become an enumeration once at least two
    distinct values exist and some value repeats, which keeps unique identifiers out of
    enumerations.

Inference never looks back at earlier samples, so `Schema::observe` can process a stream of
documents in constant memory per distinct field. What `required` and `presence` tell of every field
of an object is counted after each call: `Schema::observe_all` takes many documents and counts it
once.

## Static typing

A type `Ty` is a set of shapes plus a `partial` flag. The flag means that something unknown
contributed: a user function, an object constructor, or a missing schema. A shape that refers
to definitions of its schema, as the recursive `$ref`s of a JSON Schema do
([ADR 0024](../adr/0024-recursive-schemas.md)), is replaced in the set by the shapes it stands
for when a type is made of it, so each shape of a type is read with the definitions of its
schema, and a walk over every shape below (`**`) visits each once. `Walker::walk`
computes the type of each node and applies the evaluator's context rules.

What a schema tells of some of the values of a place, where nothing tells what they all are
(`Shape::some_values`), is beside the shapes of the type, in `Ty::some`, and each step takes it along
as it takes the shapes: a field of these, the items of their arrays. A type that has any is always
`partial`. Only completion, hover and the values offered after a comparison read it: a diagnostic, a
result type or `uses` that did would tell what is not so of another value, and a property compares
them over the same schema with and without it. The rules:

- A **path** evaluates each step against the *elements* of the previous step's result. Elements
  are the shapes with arrays replaced by their items, recursively, which is the flattening the
  evaluator applies.
- **Stages** of a step (predicates and index bindings) see the step's elements. A group-by sees
  the elements of the path's result.
  The values of a group-by are evaluated against the items of their group, so where the path may
  give several they are typed against one of them *or* an array of them (`Ty::grouped`), as is
  each variable the path binds for an item; its keys are evaluated against each item.
- `@$var` binds the step's elements and leaves the context unchanged: what follows is evaluated
  against the item that the step was. `#$i` binds an integer, and `%` the item that the step it
  refers to was evaluated against. For a first step that is an item of an array, but the document
  whole. From the first step that makes such *tuples* on (`tuples_from`), a step runs for each
  tuple, in a frame that holds what the steps before bound for it: what it assigns, no other step
  finds. The path gives the item of each, an array among them as it is.
- `*` gives the values of an object's fields, or the items of an array. Where one of them is an
  array, it gives an array of what they all hold, at every level, and otherwise a sequence of them
  (`Ty::wildcard`).
- `$x := e` binds `x` to the type of `e` until the end of the enclosing block or function: an
  assignment inside a filter, an array, an argument or a branch is one of the block around it.
  Where the assignment may not be evaluated (a branch, a filter, a step, the right side of
  `and`), the names it bound stay known after it, with no type (`perhaps`). `Frames` keeps the
  names a block assigns, collected before it is walked: a function's body sees those assigned
  after it, as it runs later, but for the callback of a built-in function that calls it at once
  (`$map`, not `$append`, which keeps it); and a part that runs for each item, such as a step or the
  keys of a group-by, sees those it assigns itself, which the item before may have made; both with
  no type. The tuples of a block around a path that a `%` after it reaches (`(a@$v.b).{'k': %.c}`)
  bind their variables outside the block, as the evaluator does.
- **Lambdas** are walked with their parameters bound to unknown types. When a lambda is the
  callback of `$map`, `$filter`, `$single`, `$sort` or `$reduce`, its parameters get the element
  type of the array argument.
- **Calls** to built-ins that return their first argument (`$sort`, `$filter`, `$reverse`,
  `$distinct`, `$shuffle`, `$single`, `$clone`) keep its type, and so does `$sift`, whose objects may
  lack any field (`Ty::sifted`). `$append` returns the
  union of its arguments' types. Other built-ins return scalars, except those whose structure is
  opaque, such as `$map` and `$lookup`, which return unknown types. A declared host function
  that no variable of the expression or declared variable of its name hides returns the type of
  its signature's result (`n`, `s`, `b`, `l` or a choice of them), never undefined; another
  result, no signature, or a name bound otherwise outside the expression gives unknown types.
- **Transforms** are walked where they are applied: the pattern of `x ~> |pattern|update, delete|`
  runs against `x`, or against each item of the array beside it in `$map`, `$filter` and `$single`.
  The update runs against the objects the pattern gives, with the fields the value had where the
  pattern gives each once, and before those inside it (`gives_each_once`), and fields not known
  otherwise, as an update before it may have changed them; the delete, after the update, against
  fields not known. The copy they give may have any field. A transform held as a value runs
  against what is not known.
- **Numbers.** A type tells an `integer` from a `number`, which may have a fraction: a literal
  without one, what `+`, `-`, `*` and `%` give of integers, a position, and what a few built-ins give
  (`gives_whole`) are integers.

A type also tells whether its value may be undefined, by the span of the operand that makes it
so; nothing is warned by this alone. The context a node is walked against is always there, as
each item of a path is. A field step is undefined where the objects may lack the field (it is
not `required`), an item may not be an object, or the value it steps over may be an empty
array; `*` where there is no value, or none but empty arrays beside others that are none; `**`
always, as far as is told. A path is undefined where one of its steps is, a filter may keep
nothing, or a step before the last gives an array, which may be empty. The array of the last
step is the result, empty or not, unless an earlier step gave several items, whose arrays are
flattened into a sequence, undefined when empty. A path that starts with an array constructor
is never flattened. Arithmetic, order comparisons and negation are undefined where an operand
is; `=`, `!=`, `in`, `and`, `or` and `&` are always there, and so is an array constructor. A
condition without `else` is undefined where its condition is false, `?:` where its fallback is,
and `??` where both sides are. A built-in's result follows a table in `typing.rs`, which a test
checks covers the catalog: never undefined (`$exists`, `$count`), undefined where its first
arguments are (most, as in jsonata-js), or also for some values (`$lookup`, `$filter`,
`$keys`, and `$max`, `$min` and `$average` of an array that may be empty). An array whose
`Shape::min_items` is at least 1 (`minItems`, given by inference to an array no sample had
empty, `x-jlens-min-items-inferred`) is never empty. A value computed from a value not fully
known (an operand of arithmetic or an order comparison, the argument of a built-in) is not
fully known either: it may be undefined.

A type also tells a sequence from an array. `Ty::sequence` is the span of the operand that may
make the value several values gathered in an array: a step that runs over several items (after a
step that gave arrays, but for one whose filters are all numbers, `items[0]`), a filter that may
keep several, `$filter`, `$keys`. `Ty::form` tells whether the value is the shapes themselves or
an array of them (an array constructor, a range, `$sort` of the items of its argument, `$append`
of the items of each, one level, `$split`), or either, and `Ty::empty` whether that array may be
empty. `[]` is an array with no shapes, which no value's type is otherwise (`Ty::never_there`).
It has one level: an array built of arrays has items that are arrays, whose own items are not
told. `$filter` gives a sequence of the items of its argument.

Paths read the items of both, one level down (`Ty::read_items`), but for what the evaluation keeps
whole (`Ty::whole`): an array that a constructor builds inside a path, one for each item
(`(meta.[a, b]).$count($)` is 2), and an array among those a test kept, whose items are read only
where it is the one kept (`(rows[test])[0]`), and those a sort orders. An array that `[]` keeps
(`Ty::kept`) is a sequence,
and loses its brackets again as the last step of a path, or in `$distinct`. The document is
wrapped by the engine where it is an array (`Ty::document`), so that a path which starts with a
block or a call runs once over it, and over each item of any other array. A filter's result is the
items of its value, one level down (not every level, as a step's context is). A literal index
takes one item, and an index after it an item of that item (`rows[0][1]`); of a tuple it takes the
item at its position (`Shape::prefix_items`, `Ty::item_at`), where the value is one array: not a
sequence, nor the result of a step over items that are arrays themselves, which reads the values
of them all. A path with a tuple stream (`@$v`, `#$i`) gives what its steps run against, which the
walker does not follow: its type is unknown. A built-in's result has the type of its signature
(`n`, `s`, `b`).

`Ty::function` tells whether a value may be a function or hold one: a built-in's name, a lambda,
a regular expression, a variable not known. `~>` composes two functions, so what it gives after
such a value is not known; a value of the documents, known or not, never is one.

`LanguageService::result_type` turns the root's type into a `ResultType`: the JSON types it may
have (an array for a sequence or an array form, and the values of a sequence), and the spans
that make it undefined or a sequence. With an expected type declared
(`LanguageService::with_result_type`), the diagnostics add `W0212` (never one of the types,
over the whole expression), `W0213` (another type too: at the sequence's operand when the other
type is only the array a sequence makes, over the whole expression otherwise) and `W0214`
(undefined, at its cause). A text with a syntax error gets none. The suite test checks every
result the typing knows against the result of the case (1,311 of 1,679 expressions are typed,
975 always defined), and two properties do the same for random expressions: one joins tokens
over a sample, the other (`tests/results.rs`) joins expressions, so that each function reads
what paths, constructors and other functions give, over documents whose arrays are empty or
not and whose root is an object or an array. Three more properties there look for warnings that
are false, and for those that are missing: an argument that gets `W0205` is never one that the
function took; a variable gets `W0204` where the evaluation does not find it bound, as the reads
of the expression tell it too; and two schemas of which [`uses`](../guides/schema.md#what-an-expression-uses-of-its-schema)
gives the same answer give the expression the same warnings and the same type.

While walking, the walker reports *events* to a visitor:
- a field reference, with the context it is looked up in;
- a variable reference, with its type and the scope.

The services are all visitors over the same walk.

## Completion

Completion has to work on text that does not parse yet, so it proceeds in four steps:

1. **Lexical check.** The text before the cursor is read once, as the lexer reads it: a `/`
   or `<<` after an operand is division or less-than, elsewhere it opens a regular expression
   or a template. Inside a comment, a regular expression or a template's text, nothing is
   suggested; inside a string, the values it may be compared with. Inside a backquoted name, a
   quoted field name is completed, and the whole name is replaced. A text or a name that is not
   closed yet is replaced up to the cursor alone: the next quote opens another, where it is on
   another line, or where the line reads so (`replaced_to`).
2. **The word at the cursor** becomes the replacement range. If the previous token ends an
   operand (a name, a literal, or a closing bracket) and is not `and`, `or` or `in`, and there is
   whitespace before the cursor, operators are suggested instead.
3. **The placeholder trick.** The word is replaced with a sentinel identifier
   (`__jlens_cursor__`, or `$__jlens_cursor__` for variables), and the text is parsed with error
   recovery. The parse succeeds whenever the expression before the cursor is well formed,
   because the sentinel completes it. Anything broken after the cursor becomes an error node.
4. **The walk** finds the sentinel's event. For a field, it yields the context type, whose
   fields are the suggestions. It also yields the scope, whose variables are suggested with the
   declared host functions and the built-in functions.

The two field paths that matter most, `items.` and `items[`, are therefore handled by the same
machinery as `$map(items, function($i){ $i.`.

## Diagnostics, hover and signature help

- **Diagnostics** combine the recovering parser's errors and warnings with `W0201`
  for every field reference whose context is fully known (`Ty::is_known_objects`) but lacks the
  field. A Levenshtein distance of at most 2 picks the "did you mean" suggestion, of 2²¹ names
  compared at most in an expression (`Met`). The walk also
  reports every call of a `$name`, with whether the name is bound where it is called, and every
  name it binds (`:=`, parameters, `@`, `#`). A name bound in the scope hides the built-in or the
  declared function of its name there, and nowhere else.
  Calls of unknown names get `W0202`, and calls whose argument count the signature rejects get
  `W0203`: parameters marked `?` or `-` are optional, and `+` accepts any number.
- The call events carry the type of each argument. Literals and operators have a JSON type
  (`Ty::literal`), schema fields have theirs, and anything else is unknown. `Ty::symbols` turns
  a fully known type into signature symbols, keeping the items of arrays apart, and the
  signature is matched as jsonata-js matches it (greedy, with backtracking), except that an
  argument whose type is unknown matches any parameter. The arguments of a partial application
  are matched each with the parameter in its place, up to one that takes several. A sequence of one value is that value,
  so a sequence matches what its values match, the items of the arrays it flattens included; an
  array is passed whole, even of one item, and matches only what takes an array (as jsonata-js,
  `$uppercase(["a"])` fails with `T0410`). An array whose items the schema does not tell
  (`{"type": "array"}`) is still an array: its items match any subtype (`Symbols::open`). When
  no match exists, `W0205` names the
  argument jsonata-js would report in `T0410` or `T0412`. Undefined is left out: a field that is
  absent passes any signature, but one that is present cannot.
- When variables are declared, the declarations are taken to be complete, and references to
  names that are neither declared, bound in the scope, nor functions get `W0204`. The names bound
  elsewhere in the expression are kept for the message alone, which says so.
- A filter, an index or a group-by after a call on the right of `~>` gets `W0216`: `~>` calls the
  function and gives its result, and nothing evaluates what was written after the call. The hint
  is the application between parentheses with the clauses after them. `[]` there is not warned
  about, as it changes nothing after any call.
- The comparison events (`=`, `!=`, `in`) carry the left-hand side's type and the right-hand
  side's node, as for value completion. When every shape of that type declares an enumeration,
  directly or through its arrays' items, a literal on the right outside it gets `W0206`; values
  are compared as JSONata compares them, so `2.0` is `2`. `Shape::enumeration_inferred` marks an
  enumeration inferred from samples (in JSON Schema, `x-jlens-enum-inferred`), which never warns,
  and so does a type that may come from something unknown, or an enumeration that holds an array
  or an object. A literal with a predicate, `"a"[false]`, is not checked. The nearest string
  value, by the same Levenshtein distance, is suggested for a string. A shape with an open domain
  (`Shape::domain`, `x-jlens-domain`) never warns either.
- Without a declared enumeration, a literal on the right whose JSON type the left-hand side never
  has gets `W0210`, unless the left-hand side is a literal too. The operand events (`<`, `<=`,
  `>`, `>=` and arithmetic) carry both sides' nodes and types. A side whose present types, an
  array's replaced by its items, include none the operator takes gets `W0207` (no order) or
  `W0209` (not a number), the operand of a negation `W0211`, and two orderable sides with no type in common get `W0208`. A type that
  is not fully known, holds arrays of arrays, or arrays whose items are not told, is not
  checked. The suite test runs these over
  the official suite, which has one expected warning: a comparison guarded by `$type`, which
  the typing does not read.
- An operand that may be several values gets `W0215`: its type is a sequence (`Ty::sequence`,
  the span of the step over an array, the filter that may keep several items, `*` over an object
  of more than one field, `**`, `$keys`), or its known types include an array, which a path
  gives whole even of one item. The comparison events also carry the right-hand side's node and
  type for it: `=` and `!=` warn only where the other side is one value, `in` only on the left.
  A filter of a value that holds one value (no array, no sequence) keeps it or nothing, but for
  a test that is an array of numbers, positions that may take it twice (`name[[0, 0]]`), and a
  number filter anywhere among a step's filters keeps one item. An operand that is never there,
  with no shapes, is not warned about. A service test checks every operand built from a set of
  steps and filters against documents of one and two items: the warning is reported exactly
  where the operand evaluates to an array on one of them. The text says "is an array" where the
  type is known to be an array and no sequence, and "may be several values, because of" the
  cause otherwise. For `=` and `!=`, the hint is the expression written with `in` from the sides'
  source (each cut to `…` past 40 characters), and for `!=` with `$exists` of each side whose
  type may be undefined; another test evaluates each rewrite against documents and checks that
  it gives the comparison's answer wherever the operand is not an array. For the others, it names
  `$max` or `$sum` where the values are all known to be numbers, and a sort for the last of strings.
  In the values of a group-by, `Ty::by_group` marks a value that is several only because the
  context is an array of the group's items, and one for a group of one: a path keeps it unless
  a step of its own gives several, whose span then takes the place of the group's as the cause. The
  hint puts the operation in a step, `$.(price * qty)`, where all that it reads of the context are
  fields of an item; not where it holds a call or a filter, which may read the whole group
  (`price / $sum(price)`), nor a variable that the group makes several values. An operation inside
  another whose hint does so has no warning of its own. Tests evaluate the rewrites against groups of
  one item and of several, and check that the group is the cause exactly where one item gives one value.
- **Value requests**: where values are completed, the first shape of the left-hand side (or of
  its arrays' items) with a domain becomes a `ValueRequest` beside the items. Its path is found
  by identity in the schema's tree of shapes, iteratively; a variable's shape has none. Its
  conditions come from the same probe: before the walk, an iterative search of the tree finds
  the comparison whose right-hand side is the placeholder and goes up through `and`, `or` and
  parentheses around one expression, keeping the comparisons (`=`, `in`) of each `and`'s other
  operand; the walk then types their left-hand sides, matched by address, and a field of the
  schema compared with literals becomes a `ValueCondition`. The service never fetches anything:
  the request is all it returns.
- **Hover** keeps the innermost field or variable event whose span contains the offset, and
  renders its type and documentation as Markdown.
- **Signature help** reads the text before the cursor once, as the lexical check does, and
  keeps the brackets left open, with the commas read in each: the braces of a template's
  expression are an object's, and nothing in a string, a comment or a regular expression
  counts. The innermost one must be the `(` of a call; its commas give the active parameter, one
  more after `~>`, which passes the first argument. The function is looked up among the
  declared host functions, then in the built-in catalog.

## How the work grows

A schema may list thousands of values, branches or definitions, and an expression name thousands
of fields, so loading, inference and each service take about twice the time for twice the input.
What makes it so:

- Each of many is looked for in a set, not among all those found before it: values
  (`values::Values`), the shapes of a type (`Gathered`), the names in scope (`Places`), the shapes
  that list a field (`Having`). The set is made only past a few of them, from 16 to 128: most
  schemas have a value or two in a place, and a set of these takes longer to make than to search.
- What many say of one thing is gathered and joined once. The load joins the branches of an
  `anyOf` at once, and what they say of one field, of one pattern or of any other field, as joined
  one by one, each would be compared with all that those before it said. A long list of a
  definition's references or examples takes what is added without a look, and loses what it has
  twice once the definition is read (`FEW_LISTED`).
- A definition is read once for an answer, however many places refer to it (`shape::Once`, and
  `Joined`, `Given` and `Below` in `typing.rs`): in a syntax tree each field may be any of hundreds
  of definitions, whose fields may each be any of them again. `Summaries` keeps the types in words
  likewise, as each may be an array of any of them, eight levels deep.
- What is a product by nature is bounded: names tested against patterns, and the copies that a load
  makes of what one part of a schema says for another, by [the load's
  budget](../guides/schema.md#1-infer-a-schema-from-samples); names compared for a "did you mean";
  the length of a type in words (`Words::ROOM`); and the paths that `uses` lists. Each name that an
  expression reads doubles those of a recursive schema whose values may be arrays of one another
  (`a.b`, `a[].b`, `[].a.b`, `[].a[].b`), so past a weight (`Found::MOST`) what is under a
  definition is listed once, at the nearest path.
- An answer has an entry for each place, and a definition says once what thousands of places have, so
  an answer too is a product, which [two
  limits](../guides/schema.md#how-large-an-answer-may-be) keep in proportion to the schema. What an
  entry may say again is counted by `room::Room`, by where in the schema's memory it is said: nothing
  is compared, and what several definitions say together counts as each of them does. What is left out
  has a digest (`values::digest`), the same on every platform, as an application keeps an answer and
  compares it later. What all that is found takes is counted by `Reading::hold`, and past the limit the
  walk starts again with the nearest first. What a definition of many shapes stands for is gathered once
  and shared (`Shared`), with what is asked of it: where it lists a name, what its shapes say together.

The forms that grew faster, or could, are under `schemas` in `benches/growth.json`. A unit test runs
each at one size and at twice it, and counts what is looked at (`counted::looked`), which is the same
on any machine, and the bytes of the answer: twice the input may take at most 2.25 times the looks, and
give 2.25 times the bytes. A form whose work is a product says why, and is left out. `cargo xtask growth
--schema .` gives the times.
