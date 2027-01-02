# Command-line interface

The `jlens` binary evaluates, checks, explains and inspects JSONata expressions.

```text
jlens eval      <EXPR> | -f FILE  [-i INPUT | --no-input] [--ndjson] [--filter]
                [-b BINDINGS] [-c] [-r | --json] [--timeout MS] [--max-depth N]
                [--max-steps N] [--max-string-length BYTES] [--max-array-length N] [--max-result-size BYTES]
                [--max-backtrack-stack N] [--now TIME] [--seed N]
                [--explain | --audit json|text] [--audit-level decisions|full] [--trace-log FILE]
jlens check     <EXPR> | -f FILE...  [--json] [--deny-warnings] [--schema SCHEMA]
                [--config FILE] [--path FILE] [--result-type TYPES] [--context-path PATH]
jlens reads     <EXPR> | -f FILE...  [--union]
jlens test      FILE...  [--json] [--timeout MS] [--max-steps N]
                [--max-string-length BYTES] [--max-array-length N] [--max-result-size BYTES]
                [--max-backtrack-stack N]
jlens functions [NAME] [--json]
jlens errors    [CODE] [--json]
jlens schema infer    SAMPLES...  [--each] [--overrides FILE] [-o SCHEMA]
jlens schema complete <EXPR> | -f FILE  [--schema SCHEMA] [--cursor N] [--json]
jlens schema uses     <EXPR> | -f FILE  [--schema SCHEMA] [--config FILE] [--path FILE]
jlens schema result   <EXPR> | -f FILE  [--schema SCHEMA] [--config FILE] [--path FILE]
                      [--result-type TYPES] [--context-path PATH]
jlens schema changes  OLD NEW  [--json]
jlens lsp       [--untrusted]
jlens ast       <EXPR> | -f FILE  [--tokens | [--raw] [--recover]]
```

A command that takes an expression takes it as an argument or from a file with `-f`. Prefer `-f`
for anything longer than a one-liner. Shells interpret `$`, `"` and `*` differently, and Windows
shells (`cmd.exe`, PowerShell) in particular make quoting expressions awkward. In `bash` and the
shells like it, write an expression between single quotes, as this page does: between double quotes
the shell puts a variable of its own, or nothing, in the place of `$sum`. One that starts with `-`
goes after `--`, as in `jlens eval -i order.json -- '-total'`. Glob patterns in
`jlens check -f`, `jlens reads -f`, `jlens test` and `jlens schema infer` are expanded by `jlens` itself, so they
work in every shell; a file that exists is read as itself, though its name has `*`, `?` or `[`.

Files and standard input are UTF-8. A byte order mark at their start, which some editors and shells
write, is left out, and after the mark of UTF-16 they are read as such: the `>` of Windows
PowerShell 5.1 writes it. That shell also reads what a program prints by the console's code page, so
that a name such as `preço` in the output of `jlens schema uses … > uses.json` is another in the file;
set `[Console]::OutputEncoding = [Text.UTF8Encoding]::new()` first, or use PowerShell 7.

The commands of this page run where the
[`fixtures/`](https://github.com/thkprado/jlens/tree/main/fixtures) of the repository are, beside
[the page's own files](https://github.com/thkprado/jlens/tree/main/docs/examples/guides/cli).

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success. `check` may still have printed warnings (unless `--deny-warnings`) |
| `1` | The expression has errors: a syntax error, an evaluation error, or (with `--ndjson`) at least one line that failed; `test`: at least one case failed |
| `2` | Usage or I/O problem: an unreadable file or folder, invalid JSON input, an invalid case file, bad arguments, a terminal on standard input |

A syntax error ends with code 1 every command that needs the whole expression: `eval`, `check`,
`reads`, `ast`, `jlens schema uses` and `jlens schema result`. The two of `jlens schema` then
print the error on standard error and nothing on standard output, as their JSON has no place
for an error. `jlens schema complete` is the exception: it completes an unfinished expression,
and ends with 0.

Writing to a closed pipe, as in `jlens functions | head`, ends quietly with code 0.

## For scripts and agents

`jlens` keeps a contract with the programs that run it, recorded in
[ADR 0008](../adr/0008-cli-machine-contract.md):

- **Standard output is data**: results, JSON from `--json`, catalogs. **Standard error is for
  people**: rendered diagnostics, summaries, usage errors. Never parse standard error.
- **Decide on the exit code** (see the table above), not on whether anything was printed: an
  undefined result prints nothing and still exits with 0.
- **Match errors by code** (`S0202`, `T2001`, `D1012`…), never by message. Codes are listed in
  the [error reference](../language/errors.md).
- **A span counts bytes**: each `start` and `end` in the JSON of a command (`check`,
  `schema complete`, `schema result`, `ast`, the audits and the trace of `eval`) is an offset into the
  expression's text in UTF-8. A `line`, a `column` and the `--cursor` of `schema complete` count
  characters, and an error's `position` UTF-16 code units, as in jsonata-js.
- **The format never depends on the terminal.** A command prints the same thing when an agent
  runs it and when a person copies it into a shell. Ask for machine output with a flag.
- **Pass the expression with `-f FILE`** and the input with `-i FILE` or `--no-input`. This
  avoids shell quoting. An `eval` that would read its input from a terminal fails with code 2
  instead of waiting.
- **Use `eval --json`** to get every outcome, errors included, as one line of JSON on standard
  output (see [below](#machine-output---json)), and `check --json` for the diagnostics of
  every file as one JSON array.
- **Test the expressions you write** with `jlens test` and a file of cases, and read the
  failures from `test --json` (see [below](#jlens-test)).
- **Fix the clock and the seed** with `--now` and `--seed` when a result depends on `$now()`,
  `$millis()`, `$random()` or `$shuffle()`, so that the same command prints the same bytes when
  it is run again.

## `jlens eval`

Evaluates the expression against a JSON document and prints the result. The document comes from
`-i FILE`, or from standard input. An undefined result prints nothing. When standard input is a
terminal and neither `-i` nor `--no-input` is given, `eval` fails with exit code 2 instead of
waiting for a document.

```text
$ jlens eval -f fixtures/shipping-rule.jsonata -i fixtures/online-store-order.json
{
  "action": "FREE_SHIPPING",
  "code": "OK_200"
}
```

| Option | Effect |
|---|---|
| `-i, --input FILE` | The input document (default: standard input) |
| `--no-input` | Evaluate without an input document (`$` is undefined) |
| `-b, --bindings FILE` | A JSON object whose fields are bound as variables: `{"limit": 10}` makes `$limit` available |
| `-c, --compact` | One line per result |
| `-r, --raw-output` | Print strings without quotes, like `jq -r` |
| `--json` | Print a JSON envelope instead of the bare result (see below) |
| `--timeout MS` | Stop an evaluation that runs longer (error `D1012`) |
| `--max-depth N` | Stop an evaluation that nests deeper (error `D1011`); the default is 50,000 |
| `--max-steps N` | Stop an evaluation after this many steps (error `U1006`): each node evaluated, each function called back, each 1,024 steps of compiling or matching a regular expression and each 1,024 values a walk over arrays and objects visits. Unlike `--timeout`, the same on every machine; `--audit json` reports the steps taken in `header.steps` |
| `--max-string-length BYTES` | Stop an evaluation that builds a longer string (error `U1001`); the default is 256 MiB |
| `--max-array-length N` | Stop an evaluation that builds an array of more items (error `U1001`); the default is 16,777,216 |
| `--max-result-size BYTES` | Stop an evaluation whose result is larger as compact JSON, counting a value each time it appears (error `U1001`); the default is 256 MiB |
| `--max-backtrack-stack N` | Stop an evaluation whose regular expression's match would hold more entries in its backtrack stack, about five a character for `^(a\|b)*$` (error `U1001`); the default is 7,864,320 |
| `--now TIME` | The time seen by `$now()` and `$millis()`: milliseconds since the epoch, an integral number in any notation (`1e12`), or an ISO 8601 timestamp such as `2026-01-01T00:00:00Z`, within 8.64e15 ms of 1970, as a JavaScript date |
| `--seed N` | Seed `$random()` and `$shuffle()`: the same seed gives the same results |

Results are printed the way JavaScript prints JSON, so they match jsonata-js output: `$power(2, 64)`
prints as `18446744073709552000`, and `1e21` as `1e+21`.

`eval` parses the input without the fields the expression does not read, so a rule that reads a
few fields of a large document skips the rest of it. They are at most those that
[`jlens reads`](#jlens-reads) prints: the variables given to `eval` are values, where `reads` takes
any variable for one that an application may make a function, which a call may reach. The skipped
fields are still checked as JSON syntax, but a number too large for a float, or a lone surrogate
escape such as `"\ud800"`, passes there. `--filter` parses a matching document again, whole, to
print it; `--explain`, `--audit` and `--trace-log` show input values, and parse the input whole.

### Machine output: `--json`

With `--json`, every outcome is one compact JSON object, the *envelope*, on one line of
standard output. Nothing needs to be read from standard error.

| Outcome | Envelope |
|---|---|
| A result | `{"ok":true,"result":…}` |
| An undefined result | `{"ok":true,"undefined":true}` |
| An error | `{"ok":false,"error":{"code":…,"message":…,"token":…,"value":…,"position":…,"line":…,"column":…}}` |

```text
$ jlens eval --json -i fixtures/online-store-order.json 'customer.name + 1'
{"ok":false,"error":{"code":"T2001","message":"The left side of the \"+\" operator must evaluate to a number","token":"+","value":"Acme Stores","position":15,"line":1,"column":1}}
```

- Decide on `ok`, and match errors by `code`; `message` is for people and may change.
- `token` and `value` are the error's details, as jsonata-js gives them, and absent when the
  error has none: `token` is usually the operator, function or name involved, and `value` the
  value at fault, or the limit that was reached (`U1006` gives the step budget). A `value` of
  `null` is the value `null`, not a missing one.
- `line` and `column` (1-based, the column in characters) mark the start of the offending text
  in the expression, as the human report does. `position` is the jsonata-js position, a UTF-16
  offset usually just past the offending token. The three are absent when the error has no
  location.
- An input document that is not valid JSON, or not even UTF-8, gives an envelope with code
  `U2001`, and exit code 2 as without `--json`.
- With `--filter`, a matching document is the `result`, and a document that does not match
  prints nothing.
- With `--ndjson`, every envelope also carries `line`, the number of its input line, so that
  results and errors can be paired with their input. A line that is not valid JSON, or not
  UTF-8, gives a `U2001` envelope, and processing continues.
- `--json` cannot be combined with `-r`, `--explain` or `--audit`.
- Fields are only ever added to the envelope: ignore the ones you do not know.

### Many documents: `--ndjson`

With `--ndjson`, the input has one JSON document per line, and the expression is evaluated for
each one. Results are printed one per line, as they are produced, so arbitrarily large inputs
stream through in constant memory (one in UTF-16 is read whole first).
- Blank lines are skipped.
- Lines that are not valid JSON, or not UTF-8, and evaluations that fail, are reported on standard
  error with their line number. Processing continues, and the exit code becomes 1.
- With `--json`, each result and each error is an envelope that carries its line number, and
  nothing is written to standard error.

```text
$ jlens eval --ndjson -i fixtures/orders.ndjson '$sum(items.(unitPrice * quantity))'
50000
300
60000
line 5: invalid JSON: expected ident at line 1 column 2
```

```text
$ jlens eval --ndjson --json -i fixtures/orders.ndjson '$sum(items.(unitPrice * quantity))'
{"ok":true,"line":1,"result":50000}
{"ok":true,"line":2,"result":300}
{"ok":true,"line":4,"result":60000}
{"ok":false,"line":5,"error":{"code":"U2001","message":"The input is not valid JSON: expected ident at line 1 column 2"}}
{"ok":true,"line":6,"undefined":true}
```

### Selecting documents: `--filter`

With `--filter`, `jlens` prints the input **documents** for which the expression is truthy,
instead of the results. Truthiness follows `$boolean`: `false`, `0`, `""`, `null`, an empty object, an
array with no true item (`[]`, `[0]`), functions and undefined are false, and an object is true when it
has any field, even one that holds a function, which its JSON leaves out. Combined with `--ndjson`, this
works like a `grep` for JSON:

```text
$ jlens eval --ndjson --filter -i fixtures/orders.ndjson \
    "customer.login in ['alice.walker99', 'bob.harrison42'] and \$sum(items.(unitPrice * quantity)) > 50000"
{"number":"SO-3","customer":{"login":"bob.harrison42"},"items":[{"type":"toy","unitPrice":60000,"quantity":1}]}
line 5: invalid JSON: expected ident at line 1 column 2
```

### Explaining results

| Option | Effect |
|---|---|
| `--explain` | Prints an [explanation](audit.md) of how the result was reached, instead of the result |
| `--audit json` | Prints the full audit tree as JSON (`--audit text` is the same as `--explain`) |
| `--audit-level full` | Records every evaluated node, not only decisions |
| `--trace-log FILE` | Writes every evaluation event to `FILE` as JSON Lines; combines with the options above |

```text
$ jlens eval --no-input --explain '/** @label "Positive" */ 3 > 0 and /** @label "Small" */ 3 < 2'
result: false
✘ Small — 3 < 2 → false (3 < 2)
```

These options apply to a single document; they cannot be combined with `--ndjson` or
`--filter`. `--explain` and `--audit` print instead of the result, so they cannot be combined
with `-c` or `-r`, which shape it; `--trace-log` writes to its file and can. `--audit-level`
needs `--explain` or `--audit`.

## `jlens check`

Parses the expression with error recovery and reports every problem it finds. It warns about
calls of functions that are neither built in nor bound in the expression (`W0202`, with a
suggestion such as `$summ` → `$sum`), and about calls with a number of arguments the function's
signature does not accept (`W0203`) or an argument whose type it does not accept (`W0205`, as
in `$length(1234)`). With `--schema`, it also reports field names that the schema does not have
(see the [schema guide](schema.md)), values outside a field's declared `enum` or `const`
(`W0206`), and checks the types of fields passed to functions and of the operands of
operators (`W0207`–`W0211`, as in `total > 1000` with `total` a string, and `W0215` for an
operand that may be several values, as in `items.qty > 1`). A filter or a group-by after a call
that `~>` applies, which is never evaluated, gets `W0216`. Each problem is shown in context:

```text
$ jlens check 'Account.Order[0;].Product'
error[S0202]: Expected "]", got ";"
 --> <expr>:1:16
  |
1 | Account.Order[0;].Product
  |                ^
<expr>: 1 error(s), 0 warning(s)
```

Of a line of more than 140 columns, the part around the problem is shown, with `…` where it is cut.
A tab is shown as four spaces, and a character that would move the cursor of a terminal, or change
what it shows, as a symbol, such as `␛` for an escape.

A file that starts with a byte order mark gets `W0104`. The commands of `jlens` leave the mark out, but
an application that reads the file may not, and an evaluation then reads it as part of the first
name, so that `total` is a field that the input does not have.

`-f` takes several files, and glob patterns such as `rules/*.jsonata`. Each file is reported in
turn, followed by a total. Errors make the exit code 1; warnings alone do not, unless
`--deny-warnings` is given. An unreadable file, a folder that a pattern leads to and that cannot be
listed, or a pattern that matches nothing, ends with exit code 2 before anything is checked.

With `--json`, the diagnostics of all the files are printed as one compact JSON array on
standard output, which suits editors, CI scripts and agents. Each diagnostic has `file` (absent
for an expression given as an argument), the 1-based `line` and `column` (counted in
characters), then the severity, code, message and `span`, in byte offsets into the file (into its
text as UTF-8, for one in UTF-16):

```text
$ jlens check --json 'a +'
[{"line":1,"column":4,"severity":"error","code":"S0207","message":"Unexpected end of expression","span":{"start":3,"end":3}}]
```

### Configuration: `jlens.json`

`check` reads the same [`jlens.json`](editors.md#configuration-jlensjson) as the language
server, so that the command line and the editors report the same problems. It maps file
patterns to a schema, the variables and the host functions the expressions are evaluated with:
calls of declared host functions are checked like those of built-in ones, and, once variables
are declared, references to undeclared ones get `W0204`. By default, `check` reads the
`jlens.json` of the current directory, if there is one; `--config` names another file, whose
patterns and paths are relative to its folder. Either is read as the language server reads it,
a regular file of at most 32 MiB, and so are the schemas it names, whose paths must be relative
([Configuration](editors.md#configuration-jlensjson)).

The configuration applies to files given with `-f`, by their path. An expression given as an
argument matches no pattern, unless `--path` gives it the path of a file it would be saved as,
which need not exist; that suits checking an expression before writing it:

```sh
jlens check --path rules/discount.jsonata '$sum(items.(price * $rate(type)))'
```

`--schema` replaces the schema that the configuration gives a
file, and keeps its variables and functions. `--result-type` and `--context-path` replace its
`resultType` and `contextPath`: `--result-type boolean`, or several types, `--result-type
number,null`, warns about a result that may not have one of them, and `--context-path 'items[]'`
checks each expression as the body of the steps of that path:

```sh
jlens check --schema order.schema.json --result-type number --context-path 'items[]' 'price * quantity'
```

A configuration that cannot be read, or whose schema cannot be, ends with exit code 2. A schema is
read once, however many of the patterns name it.

A schema whose `$ref`s lead to other files is read with them, when they are at the same
relative paths from the schema's file; nothing is read from the network, nor from a file a
`$ref` names by an absolute path, written so or through an `$id`, and one schema reads at most
64 MiB. A `$ref` that is not
followed prints a `warning:` line on standard error and leaves its place unknown, so nothing
is reported under it; the exit code does not change. So does a keyword the load does not read,
such as `$dynamicRef`. One more `warning:` line names the tuples that say nothing of the items
after them, whose items are checked only at a literal index inside the tuple, and one the
schemas that repeat their parts past the load's budget, whose copies are left out. See
[A schema in several documents](schema.md#a-schema-in-several-documents) and
[the keywords jlens reads](schema.md#the-keywords-jlens-reads).

To validate a directory of rules, warnings included (in CI, as [below](#in-continuous-integration)):

```sh
jlens check --deny-warnings -f 'rules/*.jsonata'
```

## `jlens reads`

Prints, as JSON on standard output, the fields an expression may read of its input and of each
binding, without evaluating it ([ADR 0016](../adr/0016-fields-read.md)). An application can then
fetch only those fields, or tell which rules depend on a field. A field maps to `true` when it is
read whole, or to the fields read inside it; the items of an array share the entry of the array:

```text
$ jlens reads '$sum(items[type = "book"].(price * $rate))'
{
  "input": {
    "items": {
      "price": true,
      "type": true
    }
  },
  "bindings": {
    "rate": true
  }
}
```

The answer is an upper bound: the input and bindings cut down to it give the expression the same
result, or the same error code. `input` is absent when the expression does not read its input,
and `"everyBinding": true` means it may read any binding (as `$eval` can). `"locals"` lists the
names of `bindings` that the expression binds itself wherever it reads them, as the label `o` in
`orders.items@$o{$o.id: $count($)}`: an application with no variable of that name can ignore it.
The constructs the analysis cannot follow, such as `*` and `**`, read their value whole; the
[crate guide](crate.md#the-fields-an-expression-reads) and the ADR give the details.

`-f` takes several files, and glob patterns. The result is then an object keyed by file, even
for one file, and `--union` prints instead the union of the files' results: what an input must
keep for all of them. With this `discount.jsonata`:

```jsonata
{{#include ../../examples/guides/cli/rules/discount.jsonata}}
```

and this `shipping.jsonata`:

```jsonata
{{#include ../../examples/guides/cli/rules/shipping.jsonata}}
```

the union is:

```text
$ jlens reads --union -f rules/discount.jsonata rules/shipping.jsonata
{
  "input": {
    "customer": {
      "tier": true
    },
    "items": {
      "price": true,
      "weight": true
    }
  },
  "bindings": {
    "discount": true
  }
}
```

A syntax error is reported on standard error, as `jlens check` reports it, and makes the exit
code 1; nothing is printed on standard output, even for the other files.

## `jlens test`

Runs files of test cases. A case file is a JSON object that gives one expression, inline with
`expr` or as the path of a file with `file` (relative to the case file), and the `cases` it is
evaluated with:

```json
{{#include ../../examples/guides/cli/tests/discount.json}}
```

Each case has an optional `name`, the `input` document (absent for none; `null` is a
document), its own `bindings`, which are added to those of the file and win over them, and
exactly one expectation:

| Key | The case passes when |
|---|---|
| `"result": VALUE` | the result equals `VALUE`. Numbers compare by value (`1` equals `1.0`), and the keys of objects in any order |
| `"undefined": true` | the result is undefined |
| `"error": "CODE"` | the evaluation, or the compilation, fails with this error code. Messages are not compared |

The file may also fix the clock with `now` (milliseconds, an integral number in any notation
such as `1e12`, or an ISO 8601 timestamp, as in `eval --now`) and the random numbers with `seed`.
Unknown keys are errors, so that a misspelt expectation does not pass unnoticed. A file with no
cases still checks its expression: one that does not compile is a failure, whose `case` and
`expected` are `null` in `--json`'s `failures`.

`jlens test` takes several files, and glob patterns such as `tests/*.json`. It reports each
failed case, with what was expected and what the expression gave, then a summary per file. The file
above passes, and `wrong.json`, whose third case expects `T2001` instead, does not:

```text
$ jlens test tests/discount.json tests/wrong.json
tests/discount.json: 3 passed, 0 failed
FAIL tests/wrong.json case 3: text prices
  expected: error T2001
  actual:   error T0412: Argument 1 of function "sum" must be an array of "numbers"
tests/wrong.json: 2 passed, 1 failed
2 file(s): 5 passed, 1 failed
```

A failed case makes the exit code 1. A case file that cannot be read, or is invalid, ends with
exit code 2 before any case runs. `--timeout` stops each evaluation after a number of
milliseconds (error `D1012`), `--max-steps` after a number of steps (error `U1006`), and
`--max-string-length`, `--max-array-length`, `--max-result-size` and `--max-backtrack-stack`
cap the size of what it builds, as they do for `eval` (error `U1001`).

With `--json`, the outcome is one compact JSON object on standard output, with the number of
cases that `passed` and `failed`, and the `failures`. Each failure has the `file`, the 1-based
`case` number, the `name` if there is one, and what was `expected` and what is `actual`, both in
the shape of the [`eval --json` envelope](#machine-output---json):

```text
$ jlens test --json tests/wrong.json
{"passed":2,"failed":1,"failures":[{"file":"tests/wrong.json","case":3,"name":"text prices","expected":{"ok":false,"error":{"code":"T2001"}},"actual":{"ok":false,"error":{"code":"T0412","message":"Argument 1 of function \"sum\" must be an array of \"numbers\"","token":"sum","value":"10","position":5,"line":1,"column":1}}}]}
```

## `jlens functions`

Lists the built-in functions by category, with their parameters and a summary. Given a name
(with or without `$`), it describes one function; `--json` prints the catalog as JSON.

```text
$ jlens functions formatNumber
$formatNumber($value, $picture, $options)
  signature: <n-so?:s>
  category:  Numeric
  Formats a number with an XPath picture string
```

The [function reference](../language/functions.md) is generated from the same catalog.

## `jlens errors`

Lists the error and warning codes by category, with their message templates. Given a code (in
any case), it describes one; `--json` prints the catalog as JSON, each entry with its `code`,
`category` (`static`, `type`, `dynamic`, `guardrail` or `warning`) and `template`.

```text
$ jlens errors S0202
S0202
  category: Static errors (S)
  message:  Expected {{value}}, got {{token}}
```

The [error reference](../language/errors.md) is generated from the same catalog.

## `jlens schema`

| Command | Purpose |
|---|---|
| `jlens schema infer SAMPLES… [--each] [--overrides FILE] [-o SCHEMA]` | Infer a JSON Schema from sample documents |
| `jlens schema complete <EXPR> [--schema SCHEMA] [--cursor N] [--json]` | List completions at a cursor position, given in characters (default: the end). With `--json`, `range` is what an item replaces, in byte offsets |
| `jlens schema uses <EXPR> [--schema SCHEMA] [--config FILE] [--path FILE]` | Print what an expression uses of its schema, as JSON: what the schema says of each field it reads. The schema, the variables and the host functions are found as `jlens check` finds them; a call to a declared host function reads its arguments alone. An expression with a syntax error has no answer: the error is printed and the exit code is 1 |
| `jlens schema result <EXPR> [--schema SCHEMA] [--config FILE] [--path FILE] [--result-type TYPES] [--context-path PATH]` | Print what the typing knows of the expression's result, as JSON: `types` (`null` where they are not known), and the spans, in byte offsets, of the operands that may make it `undefined` or a `sequence`; with an expected type, from `--result-type` or the configuration, `check`: `always`, `never`, `maybe` or `unknown`. An expression with a syntax error has no answer: the error is printed and the exit code is 1, as for `jlens check`. An invalid regular expression (`S0302`) is not one: the answer comes with exit code 0, as for `schema uses`, and `jlens check` reports it. The `resultType` of the [WebAssembly](wasm.md#the-type-of-the-result-and-the-context) and [Java](java.md#the-type-of-the-result-and-the-context) packages answers with types that are not known instead |
| `jlens schema changes OLD NEW [--json]` | Print what changed between two answers of `jlens schema uses` for one expression, that of the schema it was written against and that of a new version; `no change`, or `{}` with `--json`, when nothing did |

All are described in the [schema guide](schema.md); `uses` and `changes` in
[What an expression uses of its schema](schema.md#what-an-expression-uses-of-its-schema).

## `jlens lsp`

Runs the language server on standard input and output. Editors start it; it is configured by
the `jlens.json` of each workspace folder. With `--untrusted`, for a workspace the editor does
not trust, it reads `jlens.json` and schemas only from files inside the folder whose
`jlens.json` names them, symbolic links resolved. It
ends when the client asks it to, with exit code 1 when `exit` comes before `shutdown`. See the
[editors guide](editors.md).

## `jlens ast`

Prints the processed syntax tree as JSON. This is the tree the evaluator walks, with node ids,
spans, stages and annotations. Flags show earlier stages of the pipeline:

| Flag | Output |
|---|---|
| (none) | Processed tree (`Ast`) |
| `--raw` | Raw parse tree, before post-processing |
| `--tokens` | Token stream, with their spans |
| `--recover` | Keep going after syntax errors; print the partial tree, with diagnostics on standard error; not with `--tokens` |

`jlens ast` is mostly useful for understanding how an expression is read, for example which part
an [annotation](../language/annotations.md) covers. The [parsing chapter](../architecture/parser.md)
explains the tree.

## In continuous integration

A project that keeps its expressions in files can check them, and run their test cases, on each
change. On GitHub Actions, this workflow installs a pinned release of `jlens`, then runs `check`
with warnings as errors, and `test`:

```yaml
name: Expressions
on: [push, pull_request]
permissions:
  contents: read
jobs:
  jlens:
    runs-on: ubuntu-latest
    env:
      JLENS_VERSION: 0.41.0
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - name: Install jlens
        env:
          GH_TOKEN: ${{ github.token }}
        working-directory: ${{ runner.temp }}
        run: |
          archive="jlens-$JLENS_VERSION-x86_64-unknown-linux-musl"
          gh release download "v$JLENS_VERSION" --repo thkprado/jlens --pattern "$archive.tar.gz"
          gh attestation verify "$archive.tar.gz" --repo thkprado/jlens
          tar -xzf "$archive.tar.gz"
          echo "$PWD/$archive" >> "$GITHUB_PATH"
          curl -fsSL -o jlens-check.json \
            "https://raw.githubusercontent.com/thkprado/jlens/v$JLENS_VERSION/.github/matchers/jlens-check.json"
          echo "::add-matcher::$PWD/jlens-check.json"
      - run: jlens check --deny-warnings -f 'rules/*.jsonata'
      - run: jlens test 'tests/*.json'
```

`gh attestation verify` checks that the archive is the one the release workflow of jlens built
(see [Installation](../getting-started/installation.md#command-line)). The last line of the
installation adds the problem matcher `.github/matchers/jlens-check.json` of the release, which
reads `check`'s report: each error and warning becomes an annotation on its line, shown in the
pull request's changes. `check` reads the `jlens.json` of the repository's root, if there is
one, as it does on your machine. The release archives run on other runners too: on
`ubuntu-24.04-arm`, take `aarch64-unknown-linux-musl`.

With [pre-commit](https://pre-commit.com), the hook `jlens-check` of this repository (from 0.39.0
on) checks the staged `.jsonata` files before each commit, warnings included. It installs the
`jlens-cli` package of the release from npm, so nothing is built; pre-commit provides Node.js
if it is missing. pre-commit 2.10 or later installs it; the hook of 0.39 and 0.40 asks for 4.6.1:

```yaml
# .pre-commit-config.yaml
repos:
  - repo: https://github.com/thkprado/jlens
    rev: v0.41.0
    hooks:
      - id: jlens-check
```

The hook runs `jlens check --deny-warnings -f` followed by the files. Its `args` give the
options and must end with `-f`: `args: [-f]` lets warnings pass (pre-commit shows a passing
hook's output only with `verbose: true`), and `args: [--schema,
order.schema.json, -f]` checks against a schema. Give `files` a pattern to check files with
another extension.
