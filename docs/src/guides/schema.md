# Schema and autocomplete

jlens can learn the structure of your documents from samples and use it to help people write
expressions. The language service then provides:
- completion of field names that knows which object you are in;
- warnings for fields that do not exist;
- hover documentation;
- signature help for functions.

The `jlens-schema` crate provides both parts, and the CLI and the WebAssembly package expose
them. The commands of this page run beside
[its files](https://github.com/thkprado/jlens/tree/main/docs/examples/guides/schema).

## 1. Infer a schema from samples

```text
$ jlens schema infer samples/*.json -o order.schema.json
inferred from 3 sample(s): order.schema.json
```

Glob patterns are expanded by `jlens` itself, so they also work in Windows shells. With `--each`,
a sample file holding a top-level array counts as one sample per item.

Inference records, for every place in the documents:

| What | How |
|---|---|
| Types | Every JSON type seen. `integer` is used while all numbers are written without a fraction; `1500.0` makes it `number` |
| Fields | In first-seen order, with `required` when every object had the field, and the fraction of objects that had it otherwise |
| Array items | The merged shape of all items of all arrays seen at that place |
| Arrays never empty | `minItems: 1` when no array seen at that place was empty |
| Numbers | Minimum and maximum. For an integer that no double holds, past 2⁵³, the nearest double beyond it |
| String formats | `date-time`, `date`, `time`, `email`, `uuid` or `uri`, when every string seen has that format |
| Enumerations | When the values come from a small set (at most 10) and repeat; `null` is listed last where some are `null` |
| Examples | Up to three distinct values |

It describes 64 levels of fields and items, as many as jlens reads of a schema: what is deeper in a
sample is left unknown, so that nothing is completed or warned about there.

Every sample is valid for the schema that comes from them all. Only a validator told to check
`format`, which by default says what a string is and refuses none, may refuse one: a string is a
`date-time` here without an offset too.

The result is a standard **JSON Schema 2020-12** document. [JSON Schema](https://json-schema.org/)
is a specification for describing the shape of JSON documents; new to it, start with its
[step-by-step introduction](https://json-schema.org/learn/getting-started-step-by-step) or the
guide [Understanding JSON Schema](https://json-schema.org/understanding-json-schema). Fields that are not required carry
`x-jlens-presence`, the fraction of objects that had them, and an inferred `enum` carries
`x-jlens-enum-inferred`: it lists the values seen, not every value allowed, so the language
service completes them but never warns about another one. Remove the keyword once the list is
complete, or set the values in the overrides (below). An inferred `minItems` carries
`x-jlens-min-items-inferred`: the language service takes it as it takes an inferred `required`
(the [result's type](#the-type-of-the-result) counts on it), so review both, and remove a
`minItems` where an empty array is allowed. You can commit the file, review it,
and edit it like any JSON Schema. jlens also reads JSON Schemas written by hand or by other
tools: it follows `$ref`, by JSON Pointer, `$id` and `$anchor`, merges the branches of `allOf`,
and reads those of `anyOf` and `oneOf` as one branch or another
([the keywords jlens reads](#the-keywords-jlens-reads) lists the others).

A schema may be recursive: a tree whose `children` are `{"$ref": "#"}`, a definition that
refers to itself, definitions that refer to each other. Completion, hover and the diagnostics
follow it as deep as the expression goes, so that `children.children.children.nane` is warned
about as `nane` is. A `$ref` that leads nowhere but to itself says nothing of its place:
nothing is completed or warned about under it. In the Rust crate such a `$ref` is kept as a
reference to a definition of the schema
([ADR 0024](../adr/0024-recursive-schemas.md)): `Schema::shape_at` follows it, and
`Schema::members` gives the shapes that one stands for. A path of the overrides that goes
through it changes the definition, and so every place that refers to it: in that tree,
`children[].label` describes the `label` of every node.

Any other `$ref` is read as a copy of what it leads to, while the load has the budget for it: 16
values for each of its documents', 100,000 at least, and at most half a million over their own,
which take some 300 MB. Past it, what many `$ref`s lead to is kept once, as a definition too, and
the place where it is written may refer to that definition as they do.

### A schema in several documents

A `$ref` may lead to another document (`"$ref": "common.json#/$defs/person"`). jlens never
fetches one: the application gives the documents, each with its URI, and the load reads only
those ([ADR 0025](../adr/0025-references-to-other-documents.md)).

```rust
use jlens_schema::SchemaLoader;

let (schema, report) = SchemaLoader::new()
    .document("https://example.com/schemas/common.json", &common)
    .load(&order)?;
for unresolved in &report.unresolved {
    eprintln!("{}: {} was not followed", unresolved.place, unresolved.uri);
}
```

A `$ref` is resolved against the `$id` of the schema it is in, or the URI its document is given
with (`load_at`), and a document is known by that URI and by each `$id` in it. With neither, a
reference is taken as written: `common.json#/$defs/person` is a place of the document given as
`common.json`.

A `$ref` the load cannot follow does not fail it. Its place is left unknown, so that nothing
is completed or warned about under it, and the rest of the schema is checked as usual. The
report beside the schema lists each one: where it is written, what it resolves to, and the
document that was not given (`report.documents()` lists them, each once). What an expression
uses marks such a place `unknown`, so a document given later shows as a change. Only a
document that is not a schema, or one whose fields and items nest more than 64 levels deep (or
its branches, `allOf` inside `anyOf` and so on, more than 128), fails to load; so does a value
the schema keeps (one of `enum` or `examples`, `const`, or a keyword of the application's own)
nested more than 64 levels deep, in an override too. Each definition and each document has levels
of its own, so `$ref`s may lead through any number of them.

`Schema::from_json_schema` is that load with no other document and without the report. The text of a
schema nests about twice as deep as its values, and that of 64 levels past the 127 that `serde_json`
reads: `jlens_core::parse_json` reads it.

The texts of the report repeat what the schema writes once: every place under a field has the
field's name in its own. One of up to 256 bytes is always whole. The longer ones count in a budget
of 25 MB, more for a large schema, and past it one keeps its first and its last 100 bytes, with `…`
between them: only a schema made for that gets there.

Every package that reads a schema takes its documents and gives the report, in the same JSON
form (`{"unresolved": [{"place", "reference", "uri", "document"}], "unread": [{"place",
"keyword"}], "openTuples": [{"place"}], "simplified": [{"place"}]}`, `{}` when every `$ref` was
followed, every keyword read, no tuple open and every schema read whole; `unread`, `openTuples`
and `simplified` are described
[below](#the-keywords-jlens-reads)):

| Where | The documents | The report |
|---|---|---|
| Rust | `SchemaLoader::document`, or `load_asking` with a function that gives them | `LoadReport` |
| [WebAssembly](wasm.md#a-schema-in-several-documents) | `new LanguageService({ schema, sources: { uri, documents } })` | `schemaReport(schema, { uri, documents })` |
| [Java](java.md#a-schema-in-several-documents) | `Schema.loader().document(uri, text).load(text)` | `schema.unresolved()`, `schema.missingDocuments()`, `schema.unread()`, `schema.openTuples()`, `schema.simplified()` |
| CLI and language server | the files beside the schema's | a warning for each document not found and for each keyword not read, one for the open tuples and one for the schemas simplified |

The CLI and the language server read a document from a file, and never from the network. The
file is the one at the same relative path from the schema's file as between the two URIs:
beside `schemas/order.json`, `"$ref": "common.json"` is `schemas/common.json` and
`"$ref": "../shared/money.json"` is `shared/money.json`, whether the schema has an `$id` (the
path between `https://example.com/schemas/order.json` and
`https://example.com/schemas/common.json` is `common.json`) or not. A document on another
host or drive, one that a `$ref` names only by an absolute path (`/etc/common.json`,
`file:///etc/common.json`) or resolves against an `$id` written as one (a subschema's
`"$id": "file:///etc/anchor.json"` above `"$ref": "common.json"`), or one with no file there,
is not read, and one schema reads at
most 64 MiB of documents. In a workspace the editor does not trust, the language server reads
no file outside the workspace folder ([editors guide](editors.md#configuration-jlensjson)). A variable's schema in `jlens.json` refers to
files from the folder of `jlens.json`. For each document that was not found, each `$ref`
to a place its document does not have, and each keyword not read, `jlens check`, `jlens schema
uses`, `jlens schema result` and `jlens schema complete` print a `warning:` line on standard error, one more that names the
open tuples and one that names the schemas simplified, and the language server shows a message for each line; the exit code does not change, and `--deny-warnings` counts the warnings of
expressions only. A file that is there and is not JSON fails the command, as a schema that
is not JSON does.

In the Rust crate, `SchemaLoader::load_asking` does the same: it asks a function for each
document the load misses, with its URI and its relative path from the schema, then for the
documents those refer to, each URI once and no more than 256, and reads the schema once it has
them all. A `file:` document that only
`$ref`s written as absolute paths lead to, or resolved against an `$id` written as one, comes
without a relative path.

What JSON Schema has no keyword for travels in jlens's own `x-jlens-*` keywords, which other
tools ignore. jlens writes them and reads them back, so they can also be written by hand:

| Keyword | Meaning |
|---|---|
| `x-jlens-presence` | On a field that is not required: the fraction of objects that had it, from 0 to 1 |
| `x-jlens-enum-inferred` | The `enum` lists the values seen in the samples, not every value allowed: completion offers them, but a value outside them is not warned about |
| `x-jlens-min-items-inferred` | The `minItems` comes from the samples: no array seen there was empty |
| `x-jlens-domain` | An [open domain](#open-domains): an identifier naming a list of values only the application can fetch |
| `x-jlens-hidden` | `true` hides the field from completion, in the schema as in the overrides (below); it is still known, so it is not reported as unknown, and hover shows it. On a definition that a `$ref` leads to, it hides each field that refers to it |
| `x-jlens-samples` | At the root: the number of sample documents the schema was inferred from. For information only: nothing depends on it |

A field's `label` is written as the standard `title`, and its `description` as `description`.

### The keywords jlens reads

The diagnostics warn about what a schema does not allow: a field it does not list, a type it
does not give. A keyword that allows more, left unread, would make them warn about what the
schema allows; a keyword that only narrows what a place may hold cannot, and jlens leaves those
out. So each keyword of JSON Schema (2020-12 and the drafts before it) and of OpenAPI 3.0 is
read, left out because it only narrows, or reported. What each keyword means is in the
[JSON Schema reference](https://json-schema.org/understanding-json-schema/reference).

| | Keywords |
|---|---|
| Read | `type`, `properties`, `required`, `patternProperties`, `additionalProperties`, `unevaluatedProperties` (where `additionalProperties` is absent), `items`, `prefixItems`, `additionalItems`, `unevaluatedItems`, `minItems`, `maxItems`, `enum`, `const`, `format`, `minimum`, `maximum`, `$ref`, `$id`, `$anchor`, `$defs`, `definitions`, `allOf`, `anyOf`, `oneOf`, `if` with `then` and `else`, `dependentSchemas`, `dependentRequired`, `dependencies`, `nullable`, `title`, `description`, `examples`, `x-jlens-*` |
| Left out: they only narrow | `not`, `minLength`, `maxLength`, `pattern`, `multipleOf`, `exclusiveMinimum`, `exclusiveMaximum`, `uniqueItems`, `contains`, `minContains`, `maxContains`, `minProperties`, `maxProperties`, `propertyNames`, `contentEncoding`, `contentMediaType`, `contentSchema` |
| Left out: they describe | `default`, `deprecated`, `readOnly`, `writeOnly`, `$comment`, `$schema`, `$vocabulary`, `$dynamicAnchor`, `$recursiveAnchor`, `discriminator`, `xml`, `externalDocs`, `example` |
| Reported | `$dynamicRef` and `$recursiveRef`, which the scope of a validation resolves; a `type` that names no JSON type, such as `"int"` |

Some keywords hold schemas that speak of some of the values only: the branches of `anyOf` and
`oneOf`, `then`, `else`, `dependentSchemas`. What one of these says narrows nothing that holds for
all the values: where another leaves a value, a field or an item to be anything, it is not known,
and nothing is warned about it. Where the value is known to be an object, the fields that one of
them lists or requires are fields that it may have, which completion offers and no diagnostic
takes for unknown. Where it is not known, completion still offers what they say of it, as [what
some of the values have](#what-some-of-the-values-have).

How some are read:

- **`allOf`**: every branch holds, so its branches are merged with the rest of the schema: a
  field that one branch requires is always there, even where another branch lists it and does
  not require it, the most `minItems` and the narrowest `minimum` and `maximum` of any branch
  hold, and the `examples` of each are kept. A branch `{"type": "object"}` says nothing of the
  fields, so another's `"additionalProperties": false` still closes the object. So do a `$ref`
  and the keywords beside it: even a recursive target is copied in the place of the `$ref` when
  keywords beside it say more of the value than annotations do, such as `required`,
  `properties` or `type`, so that `{"$ref": "#/$defs/node", "required": ["id"]}` is a node
  whose `id` is always there, at any depth. A target that is only a `$ref` itself is looked
  through: the keywords hold for the definition it leads to.
- **`required`** holds wherever it is written: beside `properties`, in a branch of `allOf` or
  beside a `$ref` whose other parts list the field, or with no `properties` at all. A field it
  names that nothing lists has the shape that `patternProperties` or `additionalProperties`
  give it, or else a shape that is not known, so `"required": ["id"]` makes `id` a field that is
  always there; an object that lists no field otherwise still has any other.
  In the branches of `anyOf` and `oneOf`, a field is required only where every branch requires it;
  one that some of them require is a field that the object may have. So are those that
  `dependentRequired` names, and those that an `if` lists or requires. To name a field is not to
  give it: one that no schema gives has the shape of `unevaluatedProperties`, below.
- **`anyOf` and `oneOf`**: a value has the shape of one branch or another. It may have the
  types of any branch, and a field is required only where every branch requires it: with
  `anyOf` of a person with a `name` and a company with a `tax`, `name` may be absent, and a
  result that needs it gets `W0214`. A field that several branches declare has the types of
  any of them, and an `enum` or a `const` lists the values of every branch, where each lists
  them (a branch of `null` alone lists `null`). A branch that gives no type, such as `{}` or
  `{"minLength": 1}`, leaves the value unknown, as any value may match it, even beside a branch
  that refers to a definition, but for one with `const` or `enum`, whose type is that of its
  values; what the other branches say is then of [some of the
  values](#what-some-of-the-values-have). A `type` beside the `anyOf` still holds, and the fields that the other branches declare
  are then fields that the object may have. The other fields of the branches
  (`additionalProperties`, `patternProperties`) are read the same way: a branch that says
  nothing of them leaves them unknown. A field that one branch declares may be another's other
  field: with `anyOf` of an object whose `a` is a number and one whose
  `additionalProperties` are strings, `a` is either.
  A field that only some of the branches declare has the type that they give it, as a branch that
  lists its fields is read as listing them all; but where the others have it too, it is not known
  what it is in them. With `"required": ["name"]` beside that `anyOf` of a person and a company, a
  company has a `name` of any type, and `name + 1` is not warned about.
  `oneOf` is read as `anyOf`: that only one branch matches only narrows.
- **`then` and `else`**, read only beside `if`, and the schemas of **`dependentSchemas`** and
  of draft-07's **`dependencies`** hold for some of the values only. The fields they declare,
  at any depth, are fields the object may have, none required, read as the branches of `anyOf`
  are: a field that `then` makes a string and `else` a number is either, one that each gives a
  `const` has both values, and a field under it that only one of them requires is not
  required. A field that the rest of the schema lists stays as it is there, unknown where nothing
  tells what it is; one that it only requires is what `then` and `else` say, where both declare it.
  Beside a reference kept as a definition (`allOf: [{"$ref": …}]` with `then`),
  they make an object of their own that the value may be too; beside a schema that may be any
  value, their references leave it so. What else they say only narrows, and is left out.
- **`unevaluatedProperties`** speaks of the fields that no schema of the value gives: those that a
  `$ref`, a branch, `then` or `dependentSchemas` lists, or gives by a pattern or by its
  `additionalProperties`, are what these say, and `false` closes the object to the others. A field
  that one of them only names, in `required` or `dependentRequired`, is among the others: with
  `"unevaluatedProperties": {"type": "string"}`, an `email` that a branch requires and none declares
  is a string. One that only some of them declare is what they say or what `unevaluatedProperties`
  does, and what they say alone where that is `false`, as no object has it but those that they hold
  for. It is not known what the field is where one of them declares it without saying what it is,
  where an `if` declares it, as one that is a `$ref` or has a pattern may, or where a branch refers
  to a definition that refers to itself and only requires it.
- **A tuple**, `prefixItems` or draft-07's `items` as an array, has items of one position or
  another, or of the rest (`items` after `prefixItems`, `additionalItems`,
  `unevaluatedItems`), as a step over the array takes them all, read as the branches of
  `anyOf` are. `unevaluatedItems` beside the items or the tuple of a branch of `allOf` is read
  as one more such branch. With no schema for the rest, any item may follow, and
  the items are not known, so that what the positions say is of [some of
  them](#what-some-of-the-values-have), unless `maxItems` keeps the array to the tuple or the rest is
  `false`; the schema keeps that bound, and writes such a tuple back with `"items": false`. A literal index inside the tuple has the type of its position, whether items may
  follow or not: with `point` a tuple of two numbers, `point[1]` is a number and `point[1] >
  "a"` gets `W0208`, and after `entry[1].` completion offers the fields of the second item.
  An index from the end, one past the tuple or a computed one (`point[-1]`, `point[2]`,
  `point[$i]`) has the type of every item. Beside a tuple that holds too (a branch of `allOf`,
  a `$ref`), the `items` of another hold at its positions; of tuples in `anyOf`, one closed
  before a position has no item there. An [override](#2-describe-the-fields) at `point[]`
  sets each position as well.
- **`enum` and `const`** with no `type` give the types of their values, as every value is one
  of them: `{"enum": ["open", "closed"]}` is a string, and `{"enum": [1, "a", null]}` a
  number, a string or `null`. A `type`, or one that a `$ref` or a branch of `allOf` gives,
  holds as written.
- **`type`** beside the types of a `$ref` or of the branches of `allOf` or `anyOf` keeps those
  both give, an integer being a number: `allOf` of `["string", "null"]` and `"string"` is a
  string. Types with none in common are read as either, as a schema no value matches says
  nothing a warning could use.
- **`properties`** with no `type` anywhere tells that the value is an object, and **`items`** that it
  is an array. Beside a `type`, wherever it is written, they speak of the objects and of the arrays
  alone: a value of `["string", "object"]` with `properties` is still a string or an object.
- **`false` for a property**, `"properties": {"marker": false}`, says that the object does not have
  it. In a branch of `anyOf` it is a field of the objects of the other branches, with the type that
  these give it. One that no other part of the schema gives is a name that the schema does not
  have, which gets `W0201` where the object lists other fields and leaves no more open.
- **`patternProperties: {}`** says nothing: the object is read as it is without it.
- **`nullable: true`** adds `null` to the types a schema gives, or to those of the definition
  its `$ref` leads to, and to its `enum`.

A reported keyword leaves the place of its schema unknown, as a `$ref` that was not followed
does: nothing is completed or warned about under it. The report beside the schema lists each
one under `unread`, with `place`, the schema that has it (`#/properties/children/items`), and
`keyword`. The CLI and the language server warn about each, as they do about a document not
found.

A tuple with no schema for the rest and no `maxItems` that keeps the array to it is read, and
its positions are typed, but it may say less than its author meant: JSON Schema allows any item
after it, so `point.($ > "a")` and `point[2]` are not checked for a `point` meant as two
numbers. The report lists each one under `openTuples`, with its `place` (`#/properties/point`),
and the CLI and the language server name them in one warning. `"items": false` after
`prefixItems`, `"additionalItems": false` in draft-07, or `maxItems` closes the tuple; `true`
in place of `false` says that it is open on purpose, and it is no longer listed. Nor is a tuple
whose schema knows its items by a `$ref` or a branch of `allOf`.

A few shapes repeat a part of their own: a closed tuple has its positions again as its items, a
pattern beside a branch of `allOf` takes that branch's other fields too, a tuple that is a branch of
`anyOf` takes the items of another at each position, a field that one branch of `anyOf` lists takes
what another says of the fields it does not list, and each field of an object what `then` says of
those that it does not list. Nested, each repeats the copies inside it, so a schema of a few hundred
bytes would copy millions of shapes. A load copies no more than its budget allows, one as large as
that of the [copies of `$ref`s](#1-infer-a-schema-from-samples), and counts the text each copy keeps
(a long `description`, a large `enum`) and the time that testing names against the patterns of
`patternProperties` takes; past it, the copies are left out, and the places they stood for are
unknown, so that nothing is warned there. The report lists the schemas read this way under
`simplified`, each with its `place`, and the CLI and the language server name them in one warning.
Only a schema nested this way, or one with hundreds of branches or of patterns side by side, comes
near the budget: that of AWS CloudFormation, 7 MB, does not.

Left out, a narrowing keyword can still leave the typing less sure than the schema is: with
`not: {"type": "null"}`, a field may still be `null` to it, and a field that `then` requires
may still be absent.

### What some of the values have

A schema may tell what some of the values of a place are, and nothing of the others: by an `if` with
its `then` and no `else`, or by a branch of `anyOf` beside one that takes any value.

```json
{{#include ../../examples/guides/schema/package.schema.json}}
```

A `component` of another version may be anything, so its type is not known, and neither is that of
`component.kind`: no diagnostic, result type or answer of `uses` says otherwise. But whoever writes
`component.` most likely means one of version 1. Completion, hover and [the list of
fields](#the-fields-of-a-schema) therefore have what is told of some of the values, at any depth,
and say that it is so:

```text
$ jlens schema complete --schema package.schema.json "component."
kind                     field     string (some values)
images                   field     array<string> (some values)
apiVersion               field     unknown (some values)
```

- **What is known of every value comes first**, and has no mark. A place whose type is told has
  only what is known: the fields that a branch adds to it are fields that it may have, as above.
- **Values are offered too**: after `component.kind = `, `"image"` and `"chart"`, with `some
  values` beside each. Another is not warned about.
- **An override reaches these fields** by their paths, `component.kind`, and
  `Schema::missing_override_paths` finds them. One that gives `component` a `type` tells what every
  value is, and drops what was told of some.
- **The items of a tuple** that any item may follow are what its positions say, some of them: with
  `prefixItems` of two objects and nothing for the rest, `entry.` offers the fields of both, marked,
  and `entry[0].` those of the first, which are known.

In Rust they are the shapes of `Shape::some_values`, `someValues` in the JSON form of a shape. The
schema written back has them as branches of `anyOf` beside `{}`, which takes any value, so that
another validator accepts what the first schema did.

## 2. Describe the fields

Samples tell jlens what fields exist, but not what they mean. Overrides add that information.
An overrides file maps paths to settings; `[]` steps into array items. A path takes at most
64 steps, its fields and its `[]` together, the levels a schema is read down to. The settings of a path
are a fragment of JSON Schema, with the keywords of the schema jlens writes, so that an override
and the schema written from it say the same:

```json
{{#include ../../examples/guides/schema/overrides.json}}
```

| Setting | Effect |
|---|---|
| `description` | Shown in completion and hover |
| `title` | A display name, shown in bold |
| `enum` | The allowed values, `null` among them where the place may be `null` |
| `x-jlens-domain` | An open domain: values the application provides (see [Open domains](#open-domains)) |
| `examples` | Example values |
| `format` | A format name |
| `type` | Replaces the inferred types, and with them what the samples say of values of other types, such as the fields of an object that is now a string: one name such as `"integer"`, or a list such as `["string", "null"]`, as in JSON Schema. The names are JSON Schema's: `null`, `boolean`, `integer` (a number without a fraction), `number`, `string`, `array` and `object`. A list is kept as the schema keeps its types, each once and in that order, `integer` within `number`; an empty one is refused |
| `x-jlens-hidden` | Never suggested by completion |
| `x-` keywords outside `x-jlens-` | An application's own, such as a stable key for a field (`x-acme-id`): written into the schema as given, replacing the keyword of the same name, and read by nothing else |

Any other key is an error: a misspelt one, the other `x-jlens-` keywords (which jlens writes
itself), and the names overrides took before 0.40, `label`, `hidden` and `domain`, whose error
names the keyword that replaced them.

```text
$ jlens schema infer samples/*.json --overrides overrides.json -o order.schema.json
inferred from 3 sample(s): order.schema.json
```

A path that does not exist yet is created, so overrides can also declare fields that are absent
from the samples. A misspelt path does the same, so `jlens schema infer` warns about each such
path, naming the existing path it most likely meant:

```text
warning: override path items.type is not in the samples; declared (did you mean items[].type?)
```

In Rust, `Schema::missing_override_paths` lists them before `apply_overrides` creates them
(`missingOverridePaths` in the Wasm package).

## 3. Use it

### In the terminal

```text
$ jlens check --schema order.schema.json -f rule.jsonata
warning[W0201]: Field "unitprice" is not in the schema; did you mean `unitPrice`?
 --> rule.jsonata:4:28
  |
4 |   $sum(items[type = 'toy'].unitprice)
  |                            ^^^^^^^^^
rule.jsonata: 0 error(s), 1 warning(s)

$ jlens schema complete --schema order.schema.json "items[type = 'electronic']."
code                     field     string
color                    field     string
type                     field     string
unitPrice                field     number
quantity                 field     integer
tax                      field     number
```

`--cursor N` sets the cursor position in characters, and `--json` prints the full completion
items, with the `range` of the text that an item replaces, in byte offsets, as [every
span](cli.md#for-scripts-and-agents) that the command line prints.

### In Rust

```rust
use jlens_schema::{FunctionDecl, LanguageService, Schema};

let schema = Schema::from_json_schema(&jlens_core::parse_json(&schema_text)?)?;
let service = LanguageService::new(Some(schema))
    .with_variable("approved", None)         // variables the rule is evaluated with
    .with_function(                          // and its host functions
        FunctionDecl::new("shipping", "Shipping cost of a weight to a region")
            .signature("<ns?:n>")
            .params(["weight", "region"]),
    );

let completions = service.complete(text, cursor_byte_offset);
let diagnostics = service.diagnostics(text);
let hover = service.hover(text, cursor_byte_offset);
let help = service.signature_help(text, cursor_byte_offset);
```

Declare the [host functions](crate.md#host-functions) the expressions are evaluated with:
they are completed first, and hover and signature help show their signature, parameters and
summary. A declared function replaces a built-in function of the same name, as it does during
evaluation.

All offsets and spans in the Rust API are **byte** offsets into the expression text. The
WebAssembly package converts them to and from the UTF-16 offsets that browsers and editors use;
an application that builds the service into a module of its own converts them with
[`jlens_core::Offsets`](crate.md#tools-for-editors).

### In the browser

The WebAssembly package exposes the same service for editors such as CodeMirror and Monaco; see
the [WebAssembly guide](wasm.md).

## What completion understands

Completion knows the *context* at the cursor, that is, which object the next field name will be
looked up in. It follows the evaluator's rules:

| You type | Suggested |
|---|---|
| `items.` or `items[...].` | Fields of an item (arrays are flattened, as during evaluation) |
| `items[` … `]` | Inside the predicate: fields of an item |
| `items{` … `}` / `items^(` … `)` | Fields of an item, in group-by keys and values and in sort keys |
| `$sum(items.(` … `))` | Fields of an item, inside a block applied to each item |
| `($i := items[0]; $i.` | Variables keep the type of what was assigned to them |
| `items@$it.` … `$it.` | Focus variables bind the items of their step |
| `$map(items, function($i){ $i.` | Callback parameters of `$map`, `$filter`, `$single`, `$sort` and `$reduce` get the item type |
| `$sort(items, …)[0].` | Functions that return their input (`$sort`, `$filter`, `$reverse`, …) keep its type |
| `items.%.`, `items[%.` … `]`, `items.code.%.` | The parent: fields of the object the step that `%` refers to is evaluated against, the order for an item of `items` |
| `` items.`ty `` | Field names that need backquotes |
| `$su` | Variables in scope, then declared host functions, then built-in functions |
| `customer.login ` (after a space) | Operators: `and`, `or`, `in` |
| `type = `, `type != `, `type in [`, `type in ["toy", ` | The values of `type`'s enumeration first, then fields, variables and functions |
| `type = "ap` | The string values of `type`'s enumeration that start with `ap` |

Each field suggestion carries:
- its type (`string`, `array<object>`, `integer | null`, …), with `(some values)` after it where
  only [some of the values](#what-some-of-the-values-have) are known to have the field;
- its label and description;
- its presence, for optional fields;
- its allowed values or examples.

Field names that are not plain identifiers are inserted with backquotes, and hidden fields are
never suggested. Where many fields refer to one definition, what it says at length would be in each
suggestion: past 1 MiB of what one list says again, a suggestion has the first 256 bytes of each such
part, with `…` after them. Hover shows all of it.

Values (kind `value`) come from the enumeration of the left-hand side of `=`, `!=` or `in`: a
schema's `enum` or `const`, one set in the overrides, or one inferred from samples. `examples`
are not offered, as they are not every value. A value is inserted as a JSONata literal, a string
quoted and escaped. Inside quotes the whole literal is replaced, and the string keeps single
quotes when it can (JSONata has no `\'` escape). In an array after `in`, the values already
listed are left out.

### Open domains

An `enum` is a closed list, written with the schema. Some fields take their values from a list
only the application can fetch, often a large one, such as customers or products. Such a field
names its *domain*, an identifier only the application understands: `x-jlens-domain` in the
JSON Schema and in the overrides:

```json
{ "customer.login": { "x-jlens-domain": "customers" } }
```

At the positions where values are completed, the completions then carry, beside their items, a
value request (`Completions::value_request`): the domain, the field's path in the schema
(`customer.login`; none for a variable), the prefix typed so far, the range a value replaces and
the quote it is written with. The service stays synchronous: the application fetches the values
that match the prefix, caches them as it sees fit, and writes each as a JSONata literal with
`ValueRequest::literal` (`valueLiteral` in the Wasm package). Values the field also declares in an
`enum` are still completed as items. A value outside an open domain is never warned about, and
hover names the domain.

The values of one domain often depend on another value: the subgroups of a group, the states
of a country. The request carries the fields already fixed beside the value, its *conditions*:
each field compared with a literal by `=`, or with an array of literals by `in`, that is joined
to the value's comparison by `and`, in the same predicate or, outside any, in the whole
expression. In `items[categories[group = 'Electronics' and subgroup = '|`, the request for
`subgroup` has the condition `items[].categories[].group` = `["Electronics"]`, read from the
expression as it is typed, unfinished. A comparison on one side of `or`, by `!=`, with something
that is not a literal, inside a call such as `$not(...)` or in another predicate is not a
condition. The request also says whether the value is an element of the array of `in [...]`
(`in_array`), where the application may insert several values, separated by commas, and which
literals that array already holds (`listed`), so that the application does not offer them again,
as the service does not complete a declared value twice.

Completion works on incomplete expressions too, such as `$count(items[` or
`items[type = 'x' and `. That is the normal state of an expression while someone types it.

## Diagnostics

`LanguageService::diagnostics` returns:
- syntax errors, from the recovering parser;
- `S0302` errors for a regular expression literal whose pattern or flags the engine refuses
  (`/a{2,1}/`), at the literal;
- [annotation](../language/annotations.md) warnings;
- `W0104` for a text that starts with a byte order mark, as one read from a file may. The rest is
  checked as if it were not there, but an evaluation reads it as part of the first name;
- `W0201` warnings for field names the schema does not have, with a "did you mean" suggestion
  when a field name is close. For all its suggestions, an expression has names compared up to two
  million times, as those of a thousand wrong names over an object of two thousand fields are; past
  that, warnings come without one. Under the parent operator, `items.%.custmer`, the field is looked
  up in the parent: the order here, and the customer in `customer.(login).%.nme`. The fields of a
  transform, those of its pattern, its update and its delete, are looked up in what it is applied to:
  in `order` for `order ~> |items|{"total": price * qty}|`, and in each item for
  `$map(items, |$|{"total": price * qty}|)`;
- `W0202` warnings for calls of unknown functions, with the same kind of suggestion, and `W0203`
  warnings for calls with too few or too many arguments for the function's signature. These need
  no schema. A function is known when it is built in, declared with
  `LanguageService::with_function` (or in `jlens.json`), or bound by the expression
  [where the call is](#where-a-name-is-known); a variable declared with `with_variable` may hold
  a function, so its calls are not checked;
- `W0205` warnings for arguments whose type the function's signature cannot accept, such as
  `$sum(items.name)` when `name` is a string. Only types that are known count: literals, the
  results of operators, and fields of the schema. A field that is absent passes any signature;
  the warning means that the call fails whenever the field is present. So do the calls of a
  function applied in part, whose arguments are checked too: `$round(name, ?)`;
- `W0204` warnings for variables that are not declared, with a suggestion, when at least one
  variable is declared with `with_variable` (or in `jlens.json`): the declarations are then
  taken to be complete. Names the expression binds, [where they are known](#where-a-name-is-known),
  and functions are not warned about;
- `W0206` warnings for a literal compared with a field, by `=`, `!=` or `in`, that is not one of
  the field's declared values, such as `items[type = "aparel"]`: the comparison is always false.
  A string gets the nearest value as a suggestion (`did you mean "apparel"?`). Only an `enum` or
  `const` of the JSON Schema, or an `enum` set in the overrides, counts: one inferred from samples
  (`x-jlens-enum-inferred`) is a guess, and is never warned about, and neither is a field with an
  [open domain](#open-domains). Values that are not literals, such as `type = color`, are not
  checked;
- warnings for the operands of an operator whose types it cannot take, so that the expression
  fails whenever they are present, or a comparison is always false. With `total` a string,
  `total > 1000` gets `W0208`: strings and numbers are not compared with each other (`T2009`
  when it runs). A side of `<`, `<=`, `>` or `>=` that is a boolean, null, an object or an array
  of them has no order, `W0207` (`T2010`), and a side of `+`, `-`, `*`, `/` or `%` that is not a
  number gets `W0209` (`T2001`, `T2002`), as does the operand of a negation, `-x`, with `W0211`
  (`D1002`). With `active` a string, `active = true` gets `W0210`:
  a field compared by `=`, `!=` or `in` with a literal of another type is never equal to it. A
  field with a declared enumeration gets `W0206` there instead, and two literals compared are
  left alone. As for `W0205`, only types that are known count, an absent field passes, and an
  array stands for its items: `scores > 1` gets none of these when `scores` is an array of
  numbers, but `W0215`, below;
- `W0215` for an operand that may be several values. A path over several items gives a
  [sequence](#the-type-of-the-result): `items.qty > 1` is true for an order of one item and fails
  for two (`T2010`), `items.qty + 1` fails too (`T2001`), and `items.qty = 2` is false for two,
  as `=` compares the array. A field that holds an array is an array even of one item: `tags >
  'a'` fails, and `tags = 'a'` is false. The warning names the step that makes the sequence (the
  step over an array, a filter that may keep several items, `*`, `**`, `$keys`) and says what to
  write instead: an aggregate, `$max(items.qty) > 1` or `$sum(items.qty) + 1`, or the last of a sort
  for strings, which those functions refuse, `$sort(items.due)[-1] > '2026-06-30'`; a filter that tests
  each item, `$count(items[qty > 1]) > 0`; `in` to find a value among them, `2 in items.qty`. A
  number filter keeps one item, so `items[0].qty > 1` gets nothing, nor does a filter of an object,
  `order[qty > 1]`. `=` and `!=` are warned about only where the other side is one value.
  The text tells the two cases apart: an operand that is always an array, such as `tags`, "is an
  array, which never equals one value", so `tags = 'a'` is false for every document that follows
  the schema; one that is an array only for some documents, such as `items.qty`, "may be several
  values", and passes a test with one item. For `=` and `!=` the hint writes the expression again,
  with the other side looked for in the array: `'a' in tags` for `tags = 'a'`, and `$not('a' in
  tags)` for `tags != 'a'`. As `!=` is false where a side is undefined and `$not(… in …)` true,
  that form starts with `$exists` of each side that may be undefined: `items.qty != 2` gives
  `$exists(items.qty) and $not(2 in items.qty)`. The rewrite gives the same answer wherever the
  operand is one value or undefined, and changes it only where it is several values;
- `W0216` for a filter, an index or a group-by written after a call that `~>` applies, which is
  never evaluated, in jsonata-js either: `items ~> $sort()[0]` gives every item. The hint writes
  it as it was meant, `(items ~> $sort())[0]`;
- with the type the result must have declared, `W0212`, `W0213` and `W0214` for a result that
  never has it, may have another, or may be undefined ([below](#the-type-of-the-result)).

The typing does not read the guards of an expression: in `$type(x) = 'number' and x > 10`, with
`x` a string in the schema, `x > 10` is warned about, though the left side, always false, keeps it
from running.

The values of a group-by, `items{type: qty * 2}`, are evaluated against the items of their group:
one item, or an array of them. An operand there may then be several values, and gets `W0215` where
that fails or is false, even where the groups happen to have one item each. The warning says that the
group is the cause, once for the whole operation, and writes it for each item: for
`items{type: price * qty}`, the step `$.(price * qty)` gives the product of each item, and
`$sum($.(price * qty))` their total. An aggregate of each side, `$sum(price) * $sum(qty)`, gets no
warning and is another number. What reads the whole group stays outside the step, which reads one
item at a time: the share of each item is `($all := $sum(price); $.(price / $all))`.

### Where a name is known

A name is known from where the expression binds it to the end of the block, `( … )`, or of the
function it is bound in, as the evaluation finds it. `(($tmp := 1); $tmp)` gets `W0204` where
variables are declared, and `(($sum := 1); $sum(code))` calls the built-in `$sum` and has its
arguments checked. The message tells a name that is bound elsewhere in the expression. The parameters of a function are
known in its body, and `@$v` and `#$i` in the rest of their path.

An assignment inside a filter, a step, an array or a branch belongs to the block around it, so
`(items[$last := price]; $last)` is not warned about, though `$last` has no value when there is no
item. The body of a function runs when it is called, so it also knows the names its blocks
assign after it: a function may call itself, or one defined later in the block.

### An expression that is the body of a step

An application may evaluate an expression against each item of an array, as the body of
`items.( … )`: a rule on each line of an order. Declare the path of the items, and the service
completes and checks the text with an item as its context, at the offsets of the text, without
the application wrapping it:

```rust
let service = LanguageService::new(Some(schema)).with_context_path("items[]");
let diagnostics = service.diagnostics("price > 10 and %.customer.vip");
```

`%` is then the value the last step of the path was evaluated against, the order, where alone
it fails with `S0217`; `%.%` is the one before, for a path of two steps such as
`orders[].items[]`. For the first step it is the document whole, as the evaluation has it, one
that is an array too. `$$` stays the document. The path is written as for `Schema::shape_at`;
`items` and `items[]` are the same context, as a step reads the items of an array. It reads them
one level down, as a step does: the context of `matrix[]` is a row, and that of `matrix[][]` a
value of one. A path the schema does not have gives an unknown context, where no field is warned
about. In an editor and in `jlens check`, the [`contextPath`](editors.md#configuration-jlensjson)
of `jlens.json` declares it, or `jlens check --context-path 'items[]'`; in the
[WebAssembly](wasm.md#the-type-of-the-result-and-the-context)
and [Java](java.md#the-type-of-the-result-and-the-context) packages, the service's options.

What is not written as a path, such as `items..price`, is a mistake of the configuration, and each
package refuses it: `jlens.json` as a problem the editor and `jlens check` show, `--context-path`
as an invalid argument, WebAssembly with a `TypeError` and Java with a `JlensException`, `U2005`.
In Rust, `LanguageService::check_context_path` tells it, and `with_context_path` gives such a path
an unknown context.

Missing fields are reported only where the context is fully known. Nothing is reported after a
user-defined function, an object constructor or `$lookup`, so the warnings do not produce false
alarms. Schemas inferred from samples can miss optional fields that the samples did not contain.
Add those fields with overrides, or treat `W0201` as advice.

### Objects open to other fields

JSON Schema lets an object have fields its `properties` do not list, unless
`additionalProperties` is `false`. jlens takes an object that lists its fields in `properties`
to have those alone, and warns about another one: it is most often a typo, and the warning is
what the schema is there for. An object that says it has others is not warned about: one with
`additionalProperties` other than `false` (`true` or a schema), with `patternProperties`, or
with no field listed at all, such as `{"type": "object"}`, often a map whose keys are data. An
object always empty in the samples a schema is inferred from lists no field either.

`additionalProperties` gives such a field its type, and each pattern of `patternProperties` the
fields whose names it matches (an ECMAScript regular expression, which may match anywhere in the
name). With `"additionalProperties": {"type": "number"}` on `totals`, `totals.usd + 1` gets
nothing and `totals.usd > 'a'` gets `W0208`. A field the object does not list may be absent,
which counts for the [result's type](#the-type-of-the-result). Patterns alone leave the other
fields unknown; with `"additionalProperties": false` beside them, a name no pattern matches is
warned about. A name that several patterns match, or that a pattern takes too long to match, has
a type that is not known, and so has a field of `{"type": "object"}`.

## The type of the result

An application often knows the type an expression must give: the conditions of a rules engine
must give a boolean. Declare it, and the diagnostics compare the result with it:

```rust
use jlens_schema::{JsonType, LanguageService};

let service = LanguageService::new(Some(schema)).with_result_type([JsonType::Boolean]);
let diagnostics = service.diagnostics("$contains(notes, 'urgent')");
// W0214: The result may be undefined, not a boolean, because of notes
```

There are three answers. The result is always one of the types, and nothing is reported. It
is never one of them, `W0212`, as `total` is a number. Or it may not be: `W0213` when it may
have another type, with the types it may have, and `W0214` when it may be undefined, pointing
at the operand that makes it so. `Number` accepts an integer. Where an `Integer` is expected, for
a quantity, say, a number that may have a fraction gets `W0213`: a field of type `number`, a
division, `$average`. What surely has none passes: an `integer` of the schema, a literal such as
`3`, what `+`, `-`, `*` and `%` give of integers, and `$sum`, `$max`, `$min` and `$abs` of them,
`$count`, `$length`, `$floor`, `$ceil`, `$round` to the unit. `a / b` where both are zero, and `a % b`
where `b` is, count as numbers too, though they [give `null`](../language/operators.md#arithmetic).

Most conditions are proved without a document: `=`, `!=`, `in`, `and`, `or` and `$exists`
always give a boolean. An order comparison, arithmetic and most functions are undefined
where an operand is, and these may be undefined:

- a field that is not required, and what is under it: `$contains(notes, 'urgent')`;
- a filter, which may keep nothing: `items[type = 'gift'].price > 10`;
- a step over an array that may be empty, as `$sum(items.price) > 100` is when `items` is `[]`
  (`$sum` of nothing is undefined). An array with `minItems` of at least 1 is never empty, and
  inference gives `minItems: 1` to an array no sample had empty;
- a function that may give nothing, such as `$lookup`, `$max` of an array that may be empty
  (`$max([1, total])` is always there) or `$keys` of an object without fields, and a condition
  without `else`;
- a step of no known type, such as a variable declared without a shape, followed by a step
  that does not read it: `$v.$$.total > 100` is undefined where `$v` gives nothing, and points
  at `$v`.

A call to a [declared function](#in-rust) has the type its signature's
result names: with `$valid` declared `<jj:b>`, `$valid(code, ['1'])` and
`$not($valid(code, ['1']))` always give a boolean. `n`, `s`, `b`, `l` and a choice of them,
`(sl)`, are known; another result, an array or an object, is not. The call is taken as declared,
never undefined: the evaluation does not check a host function's result against its signature,
so the signature is the application's promise. Declare a function that may give nothing, as one
that cannot read its argument, without a result type (`<jj>`), and its calls are not known. A
variable of the expression of the same name hides the function, as it does during evaluation, and
so does a variable declared to the service, in the typing, the checks of calls, hover and `uses`.
`x ~> $f` is the call `$f(x)`, typed as one, unless `x` may be a function: `~>` then composes the
two, and the result, a function, is not known. A field, and what a declared function gives, never
is a function; a variable that the service does not know may be one.

A path over several items gives a **sequence**: one value alone, or several in an array.
`lines.price` is a number for an order of one line and an array for an order of two, so a
result expected to be a number gets `W0213`, pointing at `lines`; `$sum(lines.price)` is one
number. An array constructor, `[price]`, `[]` after a path, `lines[]`, and functions such as
`$sort` always give an array; one that may be empty has no greatest or average value.

Where the typing does not know the type, nothing is reported: a function the expression
defines, a declared function whose signature gives no result type it knows, an object constructor,
the copy that a transform changes, a path that binds `@$v` or `#$i`, a variable declared without a
shape, a field without a schema.
`LanguageService::result_type` gives what it knows as a value, with no expected type: the types the
result may have (`None` where they are not known), `Integer` for a number that has no fraction and
`Number` for one that may have, and the spans of the operands that may make it undefined or a
sequence. `ResultType::check` compares it with a list of types, and answers `Always`, `Never`,
`Maybe` or `Unknown`.

In an editor and in `jlens check`, the [`resultType`](editors.md#configuration-jlensjson) of
`jlens.json` declares the type for the files of a pattern, as `"resultType": "boolean"`, or
`jlens check --result-type boolean`; the [WebAssembly](wasm.md#the-type-of-the-result-and-the-context)
and [Java](java.md#the-type-of-the-result-and-the-context) packages take it when a service is
made, and their `resultType` gives the result's type in this JSON form, with UTF-16 spans.
`jlens schema result` prints the result's type as JSON, with `check` where a type is expected:

```text
$ jlens schema result --schema order.schema.json --result-type boolean '$contains(customer.name, "VIP")'
{
  "types": [
    "boolean"
  ],
  "undefined": {
    "start": 10,
    "end": 18
  },
  "sequence": null,
  "check": "maybe"
}
```

An expression with a syntax error has no answer from the command: it prints the error on
standard error and ends with exit code 1, as `jlens check` and `jlens schema uses` do. The
`resultType` of the packages does not fail: its types are not known, and the service's
diagnostics have the error.

## What an expression uses of its schema

An application may store expressions written against a schema that changes. When a new version
of the schema arrives, the diagnostics tell whether each expression still passes: a field that
went from a boolean to a string gets `W0210` under `active = true`. They do not tell whether
something it uses changed while the expression stays valid: an enumeration that gained `held`
leaves `status = 'open'` passing, and the expression may need a case for it.

`LanguageService::uses` answers that. It takes [the fields an expression
reads](crate.md#the-fields-an-expression-reads) and gives what the schema says of each:

```rust
use jlens_core::Expression;
use jlens_schema::{LanguageService, Schema};

let service = LanguageService::new(Some(schema));
let expression = Expression::compile(r#"$sum(items[type = "book"].price)"#)?;
let uses = service.uses(&expression.reads());
let json = serde_json::to_string(&uses)?;   // kept beside the expression
```

```json
{
  "input": {
    "$": {"types": ["object"]},
    "items": {"types": ["array"], "required": true},
    "items[]": {"types": ["object"]},
    "items[].price": {"whole": true, "types": ["number"], "required": false},
    "items[].type": {"whole": true, "types": ["string"], "enum": ["book", "toy"],
                     "closed": true, "required": true}
  },
  "bindings": {}
}
```

`input` holds the paths read of the input, and `bindings` those of each variable, by name;
`input` is left out when the expression does not read its input. A path is written as the
overrides write it: `$` is the value itself, `[]` steps into the items of an array, and a name
that is not a plain one is written between backquotes, as in an expression (``customer.`odd
name` ``). Every value on the way to a field has its own path, and so do the items of an array.

Three more forms stand for what the schema describes without a name:

| Path | What it is |
|---|---|
| `prices.*` | The fields that `prices` does not list and [may have](#objects-open-to-other-fields): what `additionalProperties` says of them |
| `headers./^x-/` | The fields whose name a pattern of `patternProperties` matches |
| `point[0]` | The item at a position of a tuple (`prefixItems`), beside `point[]`, its items at any |

The first two are listed under a value read whole. The positions of a tuple are too, and where the
expression reads a field of its items (`point[1].name`), as an index may take one of them.
`Schema::shape_at` reads every path of an answer, but those with a pattern or a position, and a
name that itself holds a backquote.

What the schema says of a path:

| Member | Meaning |
|---|---|
| `types` | The types the schema gives the value, as JSON Schema names them; left out when it gives none |
| `enum` | The values it lists |
| `closed` | `true` when the enumeration is declared and has no open domain, so that a value outside it is warned about (`W0206`); left out for one inferred from samples |
| `domain` | Its [open domain](#open-domains) |
| `format` | Its string format |
| `required` | Whether the object that holds the field requires it. Left out for `$` and for the items of an array. A field is always there only when the fields on its way are required too, and the arrays among them have an item |
| `minItems` | The fewest items an array has; left out where it may be empty |
| `whole` | `true` when the expression reads the value whole, not only some of its fields |
| `unknown` | `true` when the schema says nothing there: the value has no schema, or the field is not one it declares. With `"required": false`, the object may have the field all the same; without it, no object of the schema has it (`W0201`), or the object itself is not known |
| `omitted` | What this entry leaves out, in an answer over a schema that says the same in very many places ([how large an answer may be](#how-large-an-answer-may-be)) |

The paths are those of the analysis of the reads, which is an upper bound. Where it follows a
value, they are the fields the expression names, those of a predicate included. Where it does
not (`*`, `**`, `$eval`, a value given to a host function), the value is read whole, and every
path the schema has under it is listed. `$eval` can also read any variable: the answer then has
`"everyBinding": true`, and every variable declared with a schema, whole, as is a variable it
reads in part (in the union of the reads of several expressions, or in `Reads` given as JSON). The
host functions declared to the service are not values, and are left out of `bindings`, unless a
variable declared of the same name hides them. So are the names that the expression binds itself
wherever it reads them (the `locals` of its reads), as `o` in
`orders.items@$o{$o.id: $count($)}`, unless the service declares a variable of that name, which
is read when there are no orders.

The call of a function that is not built in reads the context of its call whole, as a host
function written in Rust can read it: `$describe(items[0])` at the top of an expression uses the
whole input, and every change of the schema is then a change for the expression. The host
functions of the WebAssembly, Python and Java packages receive their arguments and nothing
else, and so do those marked `HostFunction::without_input` in Rust. `LanguageService::uses_of`
takes the expression itself, and counts a call to a function declared to the service
(`with_function`) as reading its arguments alone, and the context that a `-` of its signature
may take: the call above uses `items`, whole, and nothing else. The functions declared are then
all there are, and any other variable is a value, wherever the expression puts it.

```rust
let uses = service.uses_of(&expression);
```

Give `uses` the reads when a declared function reads its context, or when the application
knows better which functions do (`Expression::reads_with`).

Under a value read whole, a recursive schema is listed down to where it repeats: what is
under a definition is listed once, at the place nearest to the value read whole, and another
value of that definition is the last path on its way. Read whole, a tree whose `children` are
the document itself gives `$`, its fields, `children` and `children[]`. A change inside the
definition shows in the paths listed.

The answer depends on nothing else in the schema, and its paths and names are written in order:
two schemas that give an expression the same text give it the same type and the same warnings, and
differ in nothing it uses. Four things are not in the answer: the names that `W0201` suggests,
which definition a place has where a recursive schema repeats, whether the items that a path
goes over and does not read, those of `rows` in `rows.%.id`, are arrays themselves or may be empty
ones, and the fields in a part that is never evaluated (`W0216`), which are warned about all the same.

A new version of jlens may tell more of the same schema, as 0.41 does with `minItems` and the paths of
what has no name, or that an expression reads less of it, as 0.41 does of one that calls a function of
its own. Make the answers again before comparing them, those kept with the older version too.

### What changed between two schemas

When the answers differ, `Uses::changes` tells where. It compares the answer kept beside the
expression with that of the new schema:

```rust
let old: Uses = serde_json::from_str(&kept)?;
let new = LanguageService::new(Some(new_schema)).uses(&expression.reads());
let changes = old.changes(&new);
if !changes.is_empty() {
    let json = serde_json::to_string(&changes)?;   // shown to who reviews the expression
}
```

With `price` now an integer or a string, `type` no longer required and with one more value, and
a field `weight` added to the items, an expression that reads the items whole
(`items[type = "book"]`) gets:

```json
{
  "input": {
    "added": {
      "items[].weight": {"types": ["number"], "required": false}
    },
    "changed": {
      "items[].price": {"types": {"old": ["number"], "new": ["integer", "string"]}},
      "items[].type": {
        "enum": {"old": ["book", "toy"], "new": ["book", "game", "toy"], "added": ["game"]},
        "required": {"old": true, "new": false}
      }
    }
  }
}
```

`input` and `bindings`, by variable, hold the changes as the answers hold the paths, and each is
left out when nothing changed there: `{}` means that nothing the expression uses changed.

| Member | Meaning |
|---|---|
| `added` | The paths that only the new answer has, with what the new schema says of each: a field added under a value the expression reads whole |
| `removed` | The paths that only the old answer has, with what the old schema said: a field removed under a value read whole |
| `changed` | The paths of both answers of which the schemas do not say the same. Each has the members that changed, under their names in the answer, as `{"old": …, "new": …}`; a side on which the member was left out is left out here too |

A field that the expression names stays in the answer when the new schema drops it. It is then
under `changed`, with `"unknown": {"old": false, "new": true}` and what the old schema said of
it. A path is compared with the same path, so a field that was renamed is one path that became
unknown, or was removed, and another that was added.

The types and the values of an enumeration are compared as sets: their order is not a change.
An enumeration that changed also has `added` and `removed`, the values that only one side
lists, so that an application can tell a value that was added, which leaves the expression's
comparisons as they were, from one that was removed.

### How large an answer may be

A schema says once, in a definition, what every place that refers to it has, and an answer has an entry
for each place. That of a schema of 40 KB whose 1,000 fields refer to one list of 1,000 values would
have a million values. So an answer has two limits. None of the 1,084 schemas of
[SchemaStore](https://www.schemastore.org/) reaches either, and most applications need not look for
them: `omitted` tells where one was reached.

**What is said again.** The values of an enumeration, a domain or a format that take more than 256
bytes are in the first entry that has them, and in the others while what these say again takes no more
than 8 MiB. Past that, an entry leaves them out, and `omitted` has their names, each with a digest of
what the schema says:

```json
"items[].country": {"types": ["string"], "closed": true, "required": true,
                    "omitted": {"enum": "f6526d554c7eb199"}}
```

Two entries with the same digest say the same, whatever the order of the values, and `changes` knows
the digest of what an entry tells. So it compares an entry that has its values with one that leaves
them out, and where the two schemas do not say the same, the change has the names alone:
`{"omitted": ["enum"]}`. The values themselves are in the schema, which `Schema::shape_at` reads by the
path in Rust.

**How many paths.** Where the same definition is in many places, all that is under it is listed under
each. An answer holds up to 256 MiB, some 500,000 paths, or 16 times the bytes of the schema where
that is more; one that comes to it takes from 0.2 to 2 s on an Apple M1, and up to 4.5 over a schema
of 64,000 definitions. Past it, the paths nearest to the value are listed, and `$` has a digest of the
whole schema, `"omitted": {"paths": "…"}`: where the schema changed, `changes` tells
`{"omitted": ["paths"]}` at `$`, as what changed may be at a path that is not listed, and does not take
for added or removed a path that one of the answers lists alone.

Both count for the input and for each variable on its own, and the [list of
fields](#the-fields-of-a-schema) has them too, where labels, descriptions and the keywords of an
application may be left out as well. What a load copied, [within its
budget](#1-infer-a-schema-from-samples), is told at each place that has a copy: so what is long takes at
most as many bytes in an answer as in the schema as it was loaded, and 8 MiB more.

### In the CLI and the other packages

Every place that has the schema gives the two answers, as the same JSON:

| Where | What an expression uses | What changed |
|---|---|---|
| Rust | `LanguageService::uses(&reads)`, `uses_of(&expression)` | `Uses::changes(&new)` |
| CLI | `jlens schema uses <EXPR>` | `jlens schema changes OLD NEW` |
| [WebAssembly](wasm.md#what-an-expression-uses-of-its-schema) | `service.uses(expression.reads(bindings))` | `usesChanges(old, current)` |
| [Java](java.md#what-an-expression-uses-of-its-schema) | `service.uses(expression)` | `uses.changes(current)` |

The comparison takes the two answers and nothing else, so the answer kept beside an expression
is compared when its schema is gone. In Rust, `Uses::from_json` reads an answer kept as JSON; it
refuses what is not in the form above, where the derived `Deserialize` would take an array for
an object.

`jlens schema uses` prints the answer of an expression, given as an argument or with `-f`. It
takes its schema, variables and host functions as [`jlens check`](cli.md#jlens-check) does:
from `--schema`, and from the `jlens.json` of the current directory or of `--config`, which
`--path` applies to an expression given as an argument. A host function the configuration
declares reads its arguments alone, as `uses_of` takes it. `jlens schema changes` compares two
files it wrote:

```text
$ jlens schema uses -f rules/books.jsonata --schema order-v1.schema.json > books.uses.json
$ jlens schema uses -f rules/books.jsonata --schema order-v2.schema.json > books.new.json
$ jlens schema changes books.uses.json books.new.json
input
  added    items[].weight: number, optional
  changed  items[].price: types number -> integer | string
  changed  items[].type: enum added "game"; required true -> false
```

What changed and is [left out of an answer](#how-large-an-answer-may-be) is told by its name alone, as
`enum (left out)`. The command prints `no change` when nothing the expression uses changed, and with
`--json` the JSON form, `{}` then. Both commands exit with 0 whether something changed or not; a file
that is not an answer is a usage problem, 2.

## The fields of a schema

An application that builds its own list of attributes from a schema, as a rules editor does for
its menus, or that matches the fields of two versions of a schema to see which moved, needs each
field with what jlens knows of it. `Schema::fields` lists them, so that the application does not
walk the schema itself, through its `$ref`s, branches and tuples:

```rust
use jlens_schema::Schema;

let schema = Schema::from_json_schema(&serde_json::json!({
    "type": "object",
    "required": ["status"],
    "properties": {
        "status": {"type": "string", "title": "Status", "enum": ["open", "closed"],
                   "x-attribute-id": "A17"},
        "lines": {"type": "array", "items": {"type": "object", "properties": {
            "sku": {"type": "string", "x-jlens-domain": "products"}}}},
        "internal": {"type": "string", "x-jlens-hidden": true}
    }
}))?;
let fields = schema.fields();
```

```json
[
  {"path": "$", "typeSummary": "object", "types": ["object"]},
  {"path": "lines", "typeSummary": "array<object>", "types": ["array"], "required": false},
  {"path": "lines[]", "typeSummary": "object", "types": ["object"]},
  {"path": "lines[].sku", "typeSummary": "string", "types": ["string"], "required": false,
   "domain": "products"},
  {"path": "status", "typeSummary": "string", "types": ["string"], "required": true,
   "label": "Status", "enum": ["open", "closed"], "closed": true,
   "extensions": {"x-attribute-id": "A17"}}
]
```

Each entry tells what completion and hover tell of its path:

- **`path`**, written as the answers of `uses` write it, and in their order: `$` is the value
  itself, `[]` the items of an array. A recursive schema is listed down to where it repeats, as
  `uses` lists a value read whole. What the schema describes without a name, which `uses` writes
  as `prices.*`, `headers./^x-/` or `point[0]`, is not in the list.
- **`typeSummary`**, the types as completion shows them, and **`types`**, as JSON Schema names
  them; `unknown` and no types where the schema says nothing, as under a `$ref` that was not
  followed.
- **`someValues`**, `true` where the entry tells what [some of the
  values](#what-some-of-the-values-have) are, or what these alone have, and nothing tells what the
  others are; left out elsewhere. Such an entry is never `closed`, and its `required` is `false`
  under a value of which only that is told.
- **`required`**, for a field only, wherever the schema says it ([the keywords jlens
  reads](#the-keywords-jlens-reads)); **`label`** (`title`) and **`description`**; **`enum`**,
  with **`closed`** when a value outside it is warned about; **`domain`** and **`format`**.
- **`extensions`**: the field's own `x-` keywords, as written, which jlens keeps and does not
  read, such as a key that the application gives each field and that stays the same when the
  field is renamed. Those of a `$ref`'s place come before those of its target. A schema written
  back by `to_json_schema` keeps them.
- **`omitted`**, what the entry leaves out of what a definition says for very many fields, as [the
  answers of `uses`](#how-large-an-answer-may-be) do. Those of the `x-` keywords that are short stay:
  an application's key for a field is always there.

The overrides applied to the schema are in the list, and a hidden field is left out with what is
under it, as completion leaves it out. `LanguageService::fields` lists the fields of the schema of
the service's input; the [WebAssembly](wasm.md#the-fields-of-a-schema) and
[Java](java.md#the-fields-of-a-schema) packages call it `service.fields()`, with the same JSON.

## Fields renamed by a new version

When a new version of a schema renames fields, the expressions written against the old one still
name the old fields. `LanguageService::rename` rewrites them: given a table of paths, each old
path to its new one, it replaces each step that reads a renamed field, found as `uses` finds the
fields an expression reads, and keeps the rest of the text as written. A rule migrated to a new
version takes four steps: what changed, the table, the rename and the check.

```rust
use std::collections::{BTreeMap, HashMap};

use jlens_core::Expression;
use jlens_schema::{LanguageService, ListedField};

// Two versions of the schema of an order, each field with a key of the application's:
// `lines` became `items`, and `qty` `quantity`.
let before = LanguageService::new(Some(version_1));
let after = LanguageService::new(Some(version_2));
let rule = Expression::compile("status = 'open' and $sum(lines.(qty * price)) > 100")?;

// 1. Does the rule use anything the new version changed? `lines` and `qty` are gone.
let changes = before.uses_of(&rule).changes(&after.uses_of(&rule));
assert!(changes.input.removed.contains_key("lines[].qty"));

// 2. The table: each old path to the new one with the same key.
let key = |field: &ListedField| field.extensions.get("x-attribute-id").cloned();
let new_paths: HashMap<_, _> = after.fields().into_iter()
    .filter_map(|field| Some((key(&field)?.to_string(), field.path)))
    .collect();
let table: BTreeMap<String, String> = before.fields().into_iter()
    .filter_map(|field| Some((field.path.clone(), new_paths.get(&key(&field)?.to_string())?.clone())))
    .collect();

// 3. The rename.
let renamed = before.rename(&rule, &table)?;
assert_eq!(renamed.text, "status = 'open' and $sum(items.(quantity * price)) > 100");
assert!(renamed.unsure.is_empty());

// 4. The rewritten rule uses nothing the new version does not have.
let migrated = Expression::compile(&renamed.text)?;
assert!(after.uses_of(&migrated).input.iter().flatten().all(|(_, used)| !used.unknown));
```

**Do not leave the fourth step out**: it finds the [places that the
table misses](#places-that-the-table-misses), of which `rename` says nothing.

A step is renamed where it reads the field, whatever the path that leads there: a relative path
in a predicate, a parent kept in a variable (`$o := order; $o.total`), the parent of `%`, a step
written as a string (`customer."name"`). The same name under another parent, or of an object the
expression builds, is left alone. A new name that is not a plain one is written between
backquotes, and so is one the text beside it would run into (`` `a`and b `` with `a` renamed `x`
gives `` `x`and b ``). A field called as a function and renamed `function` or `λ` is written
between parentheses, `(function)(1)`, which defines no lambda. An entry renames the last name of its path. A field under a renamed parent
follows it without an entry of its own, and an entry for it gives it under the new parent
(`lines[].qty` to `items[].quantity`), as a table built from the two versions' fields does; an
entry that moves a field to another parent fails, and so do a field renamed twice, two fields
renamed to the same path, a path with a backquote that opens or closes no name or a dot with no
name before it (`a..b`), and a name that holds a backquote, which JSONata cannot write.

The answer gives the rewritten `text`, each edit with its span, and the places the rename cannot
be sure of, in `unsure`, where it leaves the text as written for someone to look at:

| `reason` | The place |
|---|---|
| `whole` | A value that holds a renamed field is used whole: given to a function that may read the field or its name (`$keys(customer)`, `$sift`, `$string`, a function of the expression's own or a host function the service does not declare), iterated by `*` or `**`, an operand. `path` is the value |
| `string` | A renamed field named by a string given to `$lookup`, as in `$lookup(customer, 'vip')` |
| `mixed` | A step that reads a renamed field and another one, which keeps its name: `(x ? a : b).name` with `a.name` renamed alone, or `(x ? a : $sift(b, $f)).name`, where the other is a field of an object the expression builds or a function gives (a group-by, `$spread`, a function of the expression's), or of the copy that a transform updates. So does `$i.name` in the group of `orders.items@$i{'k': $i.name}` where `$i` is a variable too, assigned around the path or declared to the service: with no orders the group runs once, with that variable |
| `lost` | The analysis gave up on part of the expression, as for `$eval`: a renamed field may be read anywhere |

The result of the expression is not listed: an expression that returns an object holding a
renamed field returns it with its new name. Only the fields of the input are renamed, not those
of variables. As for `uses`, the input is the value the expression is evaluated against, which
a [context path](#an-expression-that-is-the-body-of-a-step) does not change: a rule evaluated
as the body of `items.( … )` is renamed as the application compiles it, prefix included, so
that `price` is read as `items[].price` and `$$.items[0].price` as well; the edits inside the
body are its own, their spans moved back by the prefix's length. The
[WebAssembly](wasm.md#fields-renamed-by-a-new-version) and
[Java](java.md#fields-renamed-by-a-new-version) packages call it `service.rename(...)`, with the
spans in UTF-16 code units.

### Places that the table misses

`rename` changes a field at the paths that the table has, and the table above has those that `fields`
lists, each matched by its key. For the order, those are all the places of each field. For other schemas
they are not, and `unsure` is empty all the same:

- **A definition that refers to itself** is listed in one place, the nearest to the value, and what an
  object holds without naming it (`additionalProperties`, `patternProperties`) is not listed. Take a tree
  whose `sub` is an array of the same definition, with `name` renamed `title`: the table has `name`, and not
  `sub[].name`, so `sub[0].name` stays as it was. The fourth step tells it, as the new version does not
  know `sub[].name`. Give the table an entry for each such place, by its path in the old version, as
  `sub[].name` to `sub[].title` or `byId.k1.login` to `byId.k1.email`, and rename the rule again.
- **A value read whole** hides the place from the fourth step, as in `$keys(sub[0])`, `byId.*.login`
  and `$each(byId, function($v) { $v.login })`. The first step has it: `changes.input.removed` lists
  `sub[].name`, or `byId.*.login`. Once the table has an entry for that path, `unsure` tells where the
  rule reads it.

Nor is the key always enough. A definition that two places refer to, as `billing` and `shipping` do to an
address, has its fields listed under both, with the same keys. Match the parents too: `rename` refuses a
table that moves a field to another parent, as `billing.street` to `shipping.road`.
