# Conformance testing

jlens vendors the language-neutral test suite of the reference implementation
([jsonata-js](https://github.com/jsonata-js/jsonata), MIT) in `tests/jsonata-suite/`, from
commit `6c3971e` of its main branch: the suite of its tag v2.3.3 and the cases of the three fixes
made after it, which jlens gives ([compatibility](../language/compatibility.md)). The suite has
103 groups and 2,030 cases. The harness lives in
`crates/jlens-core/tests/conformance.rs` and mirrors `test/run-test-suite.js`:

- Each case is one test, named `<group>/<file>`, or `<group>/<file>#<index>` for files that hold
  an array of cases. A case that holds a lone UTF-16 surrogate, which a Rust string cannot hold,
  fails to load; in a file of several cases the others load and run.
- The input comes from `data`. If there is no `data`, the input is the named `dataset`;
  `"dataset": null` means *undefined* input.
- `timelimit` and `depth` map to `Options::timeout` and `Options::max_depth`.
- Each case states exactly one expectation:
  - `result`, compared with deep equality where numbers compare as JavaScript numbers, so `1`
    equals `1.0`;
  - `undefinedResult`;
  - `code`, optionally with `token`;
  - `error`, an object whose fields must all match.

## The baseline ratchet

`tests/conformance/baseline.txt` lists the cases that must pass, and `cargo test` fails only if
one of them regresses. Every other case is reported as *ignored*. To work on a group, run it
with:

```sh
cargo test -p jlens-core --test conformance -- --include-ignored array-constructor/
```

To measure progress and lock in new passes:

```sh
cargo xtask conformance                    # writes tests/conformance/REPORT.md
cargo xtask conformance --update-baseline  # also rewrites baseline.txt
```

## Overrides

`tests/conformance/overrides.json` records every intentional deviation. Each entry needs a
`reason` and may `skip` the case, or replace its expectation with `alternateResult` or
`alternateCode`. The current overrides are:

| Case | Reason |
|---|---|
| `function-string/case019`, `template-strings/case048` | `1/0` overflows to infinity, which JSON cannot hold: jlens fails with `D1001` at the division, where jsonata-js passes the infinity on and the cast to a string fails with `D3001`. |
| `function-encodeUrl/case002`, `function-encodeUrlComponent/case002` | The data contains a lone UTF-16 surrogate (U+D800), which Rust's UTF-8 strings cannot represent. |
| `function-pad/pad-characters#7`, `function-substring/characters#1` to `#3` | The expected result holds a lone UTF-16 surrogate, which Rust's UTF-8 strings cannot represent; jlens reads the expression's lone `\uD800` or `\uDC00` as U+FFFD. |
| `boolean-expresssions/issue765#10` to `#13` | `1e308 * 10` overflows to infinity: jlens fails with `D1001` at the `*`, jsonata-js at the `and` or `or` that converts the infinity to a boolean. The code is the same, the token and position are not. |
| `function-fromMillis/issue853#30` and `#31` | A date beyond JavaScript's range: jlens fails with `D1001`, where jsonata-js writes each component as NaN. |
| `function-fromMillis/outOfRange#0` | A date beyond JavaScript's range: jlens fails with `D1001`, where jsonata-js writes its names, words, roman numerals and letters as empty strings. |
| `function-fromMillis/outOfRange#1` | A time zone that is no number: jlens fails with `D3150`, where jsonata-js writes the words of the NaN date as an empty string. |

## The compatibility page

The [compatibility page](../language/compatibility.md) lists the differences that the suite does not
meet, too. Each row of its tables has examples in `tests/conformance/compatibility.txt`, whose head
describes the format: an expression, and what each engine gives for it, or both. `cargo xtask
doc-check` runs them in jlens, and fails for a row that has neither an example nor the reason why
it has none. `node benches/compare/doc-examples.mjs` runs them in jsonata-js. A row that a new
version of either engine makes false fails one of the two.

## Property tests

The suite checks that jlens gives the right answers. Property tests (`proptest`) check that no
input makes it crash, whatever the input:

| Test | What it generates | What must hold |
|---|---|---|
| `jlens-core/tests/robustness.rs` | Valid expressions from a small grammar, near-valid token soups, and arbitrary strings | Parsing (strict and recovering), evaluation, evaluation against a `Document`, and audited evaluation never panic; diagnostic spans stay inside the source |
| `jlens-schema/tests/robustness.rs` | Token soups and arbitrary strings | Completion, diagnostics, hover and signature help never panic at any byte offset; ranges stay inside the text |

They run 2,000 and 1,000 cases with `cargo test`. Set `PROPTEST_CASES` for longer runs:
`PROPTEST_CASES=100000 cargo test -p jlens-core --test robustness`.

The property tests found two bugs:
- In recovering parsing, an out-of-range number (`1e310`) looped forever.
- A transform such as `|items|{'p': $}|` built an object containing itself, which then
  overflowed the stack when converted to JSON. It now fails with `U1001`.

Both have regression tests.

## Fuzzing

Property tests draw their inputs at random. Coverage-guided fuzzing (`cargo-fuzz`, with
libFuzzer) keeps the inputs that reach new code and mutates them, so it finds the paths that
random inputs rarely reach. The targets live in `fuzz/`, a crate outside the workspace:

| Target | Input | What must hold |
|---|---|---|
| `parse` | An expression | Strict parsing never panics |
| `parse_recover` | An expression | Recovering parsing never panics; diagnostic spans stay inside the source |
| `evaluate` | An expression, optionally followed by a NUL byte and a JSON input document | Compiling, then evaluating with and without input, against a `Document` and audited, never panics |
| `regex` | A byte of flags, then a pattern and a text separated by a NUL byte | Compiling the pattern with `jlens-regress` and finding every match never panic; groups lie on character boundaries of the text |
| `pictures` | A picture, optionally followed by a NUL byte and a second string | `$formatNumber`, `$formatInteger`, `$parseInteger`, `$fromMillis` and `$toMillis` never panic on the picture, the text they parse or the time zone |
| `language_service` | Two bytes of offset, then a text | Diagnostics, completion, hover and signature help never panic, at any offset, against an inferred schema and a recursive one with a `$ref` left unresolved; their ranges lie inside the text. What a text that compiles uses of each schema reads back from its JSON form, and has no change against itself |
| `json_schema` | A JSON document | Read as a JSON Schema (which also refers to itself under another URI) and as a sample to infer a schema from, it never makes the reader panic. What is written back reads again, as itself after a few turns at most or in two ways by turns, and is no longer at each. The listed fields read back from their JSON form, and the service knows each listed path: no `W0201` warning |
| `parse_cut` | An expression, optionally followed by a NUL byte and the JSON text of the input | Parsing the text cut by what the expression reads never panics. Where `Document::parse` accepts the text, the cut document is the value cut, and the expression gives the same result or error code on it as on the whole document |
| `rename` | An expression, then optionally a NUL byte and a JSON input document, and a NUL byte and a table of renames, an old path's line followed by its new one's | Renaming never panics. An empty table gives the text back. The edits, in order, make the text, and the text parses. Renaming every field the expression reads, when no place is unsure, gives the same result or error code on the input with its keys renamed, unless the result holds an object |

Evaluations run with a timeout, a depth limit, size caps, and a fixed clock and seed. Each
target runs on a thread with a 1 MB stack, the size of the main thread's stack on Windows, so
that recursion that does not grow the stack overflows on Linux too. The build has debug
assertions, so an arithmetic overflow is a crash.

The `Fuzz` workflow runs every target for ten minutes each week, or for as long as asked when
started by hand. Each target starts from seeds that `cargo xtask fuzz-seed` writes to
`fuzz/corpus/`: the expressions and input documents of the JSONata suite, a few regular
expressions and pictures, and the JSON Schemas and rename tables of `fixtures/`. It also starts
from the corpus its last run kept. A crash fails the run, and the input that caused it is
uploaded with the run, along with the corpus. A stack overflow stops the target before libFuzzer
can write the input; the targets write each input to the file that `JLENS_FUZZ_LAST_INPUT` names
before running it, and the workflow uploads that file as `last-input`.

cargo-fuzz needs nightly Rust and Linux or macOS. To fuzz, on Linux:

```sh
cargo install cargo-fuzz
cargo xtask fuzz-seed
cargo +nightly fuzz run evaluate --sanitizer none --debug-assertions
```

The bodies of the targets live in `fuzz/src/targets.rs`, apart from libFuzzer. To reproduce a
crash on any platform, with stable Rust, replay the saved input, such as the `last-input` or
`crash-*` file of a failed run, or a whole directory of them, such as a corpus:

```sh
cargo xtask fuzz-replay evaluate fuzz-evaluate/last-input
cargo xtask fuzz-replay parse fuzz/corpus/parse
```

The replay runs each input through the target's body on the same 1 MB thread, in an optimized
build with debug assertions, as the workflow does. It prints the path of each input before
running it, so the last path printed names the input of a stack overflow, which stops the
program; a panic is reported and the next input runs.

Each crash becomes an ordinary test in the crate where the bug was, which runs with
`cargo test` on every platform.

Two early crashes left no input: stack overflows in `pictures` (run 38159469720) and in `parse`
(run 38158412916), both before the targets wrote `last-input`. In October 2026 every input the
failed runs kept was replayed: their corpora (45,148 `parse` and 17,703 `pictures` inputs),
their `last-input` and `crash-*` files, and the seeds of every target. None crashes. The
cached corpora cannot be downloaded, but each run executes its whole corpus before fuzzing, and
the run of 0.9.0 (38225748988) did so for all six targets without a crash. Both crashes most
likely had causes fixed since, which later runs found with an input: numbers in words recursing
on the NaN day that `pictures` began to produce in the commit of its crash, and a lambda body
whose tail calls were marked without growing the stack. They are not tracked further.

## Differential testing

The suite covers the cases its authors thought of. Differential testing covers others: it
generates expressions and runs them in jlens and in jsonata-js 2.3.3, which must agree on the
result or, when the expression fails, on the error: its code, its position, its token, its message
and the values it carries.

```sh
(cd benches/compare && npm install)
cargo xtask differential                     # 1,000 cases, from a seed it prints
cargo xtask differential --cases 10000 --seed 42
cargo xtask differential --jsonata-js ../jsonata   # a checkout of jsonata-js, run from its sources
```

The expressions come from a grammar like that of the property tests, without the functions that
read the clock or draw random numbers. The grammar also calls the functions that were hardest to
port with meaningful arguments: regular expression literals for `$match`, `$replace`, `$split`,
`$contains` and `~>`, valid pictures for `$formatNumber`, `$formatInteger` and `$fromMillis`,
round trips through `$parseInteger`, `$toMillis` and the decoders. Names are bound in blocks, in
the body of a lambda with no block around them, which binds in the frame of the call, and in
array and object constructors, and read afterwards. Each case runs against one of a few input
documents, or none, and in jlens also against a `Document`, which reads its variables another way
and must give the same outcome. The command writes the cases to
`target/differential/cases.json`.
`benches/compare/differential.mjs` runs them in jsonata-js. The command then compares each
outcome with that of jlens. Results are compared as JSON, with numbers compared as values and
the keys of an object in order. Both engines run with a timeout and a depth limit, and a case
that reaches either limit is skipped. The divergences are printed and written to
`target/differential/divergences.json`. The command fails when there are any. A seed
reproduces a run.

jsonata-js writes the position of each call around an error over the error's own, and keeps the place
of a function's last call in the function, a built-in one's for every expression of the process. jlens
gives the place where the error happened. So that the two can be compared, the runner changes
six places of jsonata-js as it loads it (`CHANGES` in `differential.mjs`): a call gives its place to an
error that has none, and a function keeps nothing. It fails when a new version has not each of
them once. Until 0.41 only the codes were compared, and errors at the wrong place passed for months.

Of errors with the same code, two differences are expected, and counted apart. Six of the rules below hold
for what an error tells too: half a character, a regex left of `??` or `?:`, concurrent errors, a name
shared, an input changed and a dropped quirk.

- **Error placed at `~>`**: jlens has at that `~>`, with the function's name, an error that jsonata-js
  gives no place or that of the call around it, and all else it tells agrees.
- **Function in a message**: jsonata-js's message writes a function as the JavaScript object that
  holds it, where jlens leaves it out.

Thirteen kinds of disagreement are known differences of jsonata-js, listed in the
[compatibility notes](../language/compatibility.md). They are not divergences; the command
counts them apart:

- **Order of integer keys**: the results differ only in where an object has its keys. JavaScript
  puts the keys that are integers first, ascending; jlens keeps the order of insertion.
- **jsonata-js crashed**: it threw a JavaScript exception, which has no error code to compare.
- **jsonata-js hung**: the case ran for ten times the timeout, or ran out of memory, in a
  synchronous loop that the jsonata-js timeout cannot interrupt (`$match('abc', /b/) ?? 1`).
  The runner evaluates the cases in processes of its own, stops the one that hangs, and goes on with the
  next case in a new one. An error of the runner itself fails the command.
- **jsonata-js split a character**: a string of the jsonata-js result holds a lone surrogate,
  half of a character outside the Basic Multilingual Plane, which a jlens string cannot hold. A
  JavaScript regular expression without the `u` flag matches UTF-16 code units, so
  `$match('a𝄞', /[^a]/)` matches the first half of `𝄞`; jlens matches the whole character.
  The halves need not reach the result (`$replace('𝄞', /[^a]/, '-')` is `--` in jsonata-js,
  `-` in jlens), so a case whose outcomes differ counts here too when it has such a character,
  in its expression or input, and a pattern that may match half of one: a negated class, `.`,
  `\S`, `\W`, `\D`, `\B`, or a quantifier that may match the empty string.
- **Regex left of `??` or `?:`**: the outcomes differ, and the expression has a regular
  expression literal on the left of `??` or `?:`. The jsonata-js parser copies that side through
  JSON, which turns the regex into `{}`, so the expression hangs (counted above) or gives another
  result.
- **Concurrent errors**: both engines failed with different codes, and the expression has an
  array constructor with several items or an object constructor. jsonata-js evaluates those
  parts concurrently, so when two of them fail it reports whichever fails first in its
  asynchronous schedule. jlens reports the first in source order.
- **Name shared by concurrent items**: the outcomes differ, and one item of an array constructor,
  or one value of an object constructor, binds in their frame a name that another reads or
  binds. In jsonata-js what the other sees depends on how many asynchronous steps each takes
  (`($x := 1; [$x := 5, $x])` is `[5, 1]`, and `[5, 5]` with `0 + $x`). jlens evaluates them in
  order.
- **jsonata-js changed its input**: the jsonata-js runner saw the input document change during
  the evaluation (a group-by on an empty array adds an item to it), or saw a group-by add that
  item to an empty array it did not create, a variable's or an item of a value the expression
  built (`([1, []])^(({}; 1))` is `[1, [null]]`), and the outcomes differ.
- **Sequence as context**: the expression has a wildcard, and the jsonata-js result is
  jlens's with `true` items added. An array that jsonata-js builds from a path carries an own
  property `sequence: true`, which its wildcard enumerates with the items. In a predicate, where
  the flag makes a wildcard that gives nothing true, the results agree once jlens evaluates the
  expression with `true` after the items of the wildcard. Without a context, the
  flag can change a result without appearing in it: a path whose first step is an array
  constructor evaluates it on the sequence `[undefined]`, so `[*].price` is `undefined` in
  jsonata-js, which went on with `[undefined, true]`, and `[]` in jlens. A `$not()` there takes
  the sequence for its argument and gives `true`, so `[$not()].a` is `undefined` in jsonata-js
  and `[]` in jlens. The context is undefined without an input, and with one in a predicate on nothing, which both engines evaluate once
  (`nothing[1 * [*].price]`). A case whose expression has such a path counts here whatever the
  outcomes.
- **Dropped quirk**: the expression may meet a jsonata-js quirk that jlens does not reproduce:
  a regular expression literal applied with `~>` to anything but a string literal,
  `$substringBefore` / `$substringAfter` whose `chars` is not a string literal,
  `$lookup` given a key that is undefined, where jlens gives jsonata-js's result once the key is
  the text "undefined",
  `$replace` whose replacement is neither a string literal nor a lambda, `$fromMillis` with a
  computed picture, which may hold a marker with an unknown component and a presentation, a
  position (`#$j`) bound right after an order-by that follows a step binding `@`, `#` or an
  ancestor, which jsonata-js leaves unbound, or a left side of `??` or `?:` that binds a name it reads, which jsonata-js evaluates twice
  (`$count($x := [$x, 1]) ?: 0`).
- **Number out of range**: jlens failed with `D1001`, which it raises only where a number
  overflows to infinity (`1 / 0`). jsonata-js passes the infinity on, to an operator that fails
  later or to its result, where JSON writes `null` and a date is written with `NaN` or empty
  names; a value of jsonata-js without any of them is a divergence. Or `$round` to a precision whose shift overflows
  (`$round(3, 1e3)`): jsonata-js gives NaN, which JSON writes as `null`, and jlens the number
  unchanged.
- **Exact digits of `$formatBase`**: from 2^53, in a radix that is not a power of two, where
  jsonata-js writes zeros for the digits below the number's precision.
- **Time zone not a number**: jlens failed with `D3150`, where `$fromMillis` or `$now` is given a
  time zone that does not start with a number, which jsonata-js reads as NaN and writes as "NaN"
  in every number and as an empty string in every name. Any other value is a divergence, unless
  jlens gives it with +00:00 for that time zone, as where the picture writes no component.

The `Differential` workflow runs 20,000 cases from a new seed every week, and on demand with a
chosen number of cases and seed. When it fails, the cases and outcomes are attached to the run.

## The regular expression engine

The suite and the differential test reach `jlens-regress` only through JSONata, with the
patterns their expressions happen to hold. The engine has its own judge: a corpus of V8's
answers in `crates/jlens-regress/tests/corpus/v8.json`, which `cargo test` runs. Each case
compiles a pattern, which V8 accepted or rejected, or runs one `exec`: the pattern, the flags,
the input, `lastIndex`, and V8's match with the ranges of its groups, in UTF-16 code units.

```sh
cargo xtask regex-corpus          # rebuild it from the test262 commit it came from
cargo xtask regex-corpus main     # or from test262's latest commit
```

The command fetches test262's `built-ins/RegExp` and `annexB/built-ins/RegExp` tests into
`target/test262` and runs each in a fresh Node.js realm, whose `RegExp.prototype.exec` and
`RegExp` constructor record their calls. `test`, `match`, `replace`, `split` and the other
methods all go through `exec`, and whether a test passes does not matter, only what it calls.
The negative syntax tests contribute their literal. It also records the patterns and searches of
the crate's own tests (`JLENS_REGRESS_RECORD`). Then V8 answers each call in a realm nobody
touched. A loop over every code point with one pattern is sampled: every rare answer is kept,
and an even sample of the common ones.

The test runs the cases as jlens does, with `find_from_interruptible` on a `&str`. A case with a
lone surrogate, or whose match starts or ends inside a surrogate pair, is counted and skipped:
a `&str` cannot hold it. Any other difference fails the test unless
`tests/corpus/differences.txt` lists it with its reason, and a listed case that agrees again
fails it too.

The corpus holds the patterns that test262's authors wrote. A differential test generates
others, and compares the engine with V8 on them:

```sh
cargo xtask regex-differential                     # 1,000 patterns, from a seed it prints
cargo xtask regex-differential --cases 20000 --seed 42
```

The patterns come from the grammar of ECMAScript's regular expressions: alternatives,
quantifiers (lazy, and some out of order), groups (capturing, named with names that repeat,
non-capturing, with modifiers such as `(?-i:...)`), lookarounds, backreferences (to groups that
exist, come later or do not exist), classes with ranges and escapes, set operations and
`\q{...}` with the `v` flag, property escapes, and pieces that only Annex B accepts or nothing
does. Their characters are those whose case folding differs between the modes (the Kelvin sign,
the long s, the dotless and dotted i, `ß` and `ẞ`, the sigmas), line terminators, spaces, and
characters outside the BMP. Most have neither `u` nor `v`, as jsonata-js compiles every
pattern; about half have `i`. Each pattern searches three inputs drawn from the characters it
names. The command writes the cases to `target/regex-differential/cases.json`, and
`crates/jlens-regress/tests/differential.mjs` runs them in Node.js 24 or later, under a
timeout. Both engines search each input as `String.prototype.matchAll` does, up to 20 matches.
Whether the pattern compiles, and every match with the ranges of its groups in UTF-16 code
units, must agree. The divergences are printed and written to
`target/regex-differential/divergences.json`, and the command fails when there are any.

Without `u` or `v`, V8 matches a character outside the BMP as two code units and jlens-regress
as one character. V8 runs such a case with an unassigned character of the BMP standing in for
each, which has no case, as neither code unit has one, and must find the same matches. A pair of
escapes such as `\uD834\uDD1E`, which jlens-regress reads as one character in any mode, has a
stand-in too. The command says how many patterns were compared so.

Three kinds of disagreement are counted apart:

- **V8 timed out**, or **jlens-regress was interrupted**: a search did not finish within a
  second in V8, or within about ten million backtracking steps in jlens-regress.
- **Known V8 bugs**, where jlens-regress follows the specification, each recorded in the corpus:
  two groups of the same name that both take part in a match, which V8 accepts when one is in an
  alternative of a group the other is not in; a group that changes the `i` flag, around which
  V8 folds case wrongly in places; and, with the flags `v` and `i`, `\p{ASCII}` and the strings
  of `\q{...}`, which V8 does not always fold. The first counts only where jlens-regress refuses
  the pattern and V8 does not, the others only where both compile it.

With `u` or `v`, V8 finds empty matches inside a surrogate pair (`/(?!a)/u` over `𝄞`), where
jlens-regress has no position: such a search is compared up to there.

The `Differential` workflow runs 20,000 patterns from a new seed every week, next to the
JSONata expressions. Its first runs found ten bugs in the engine, among them the case folding
of `ı`, `ſ` and the Kelvin sign without `u`, which jsonata-js patterns reach; they are fixed,
and `tests/v8_differential.rs` keeps them in the corpus.
