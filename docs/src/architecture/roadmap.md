# Roadmap

What comes next for jlens, and what is not planned. Finished plans, one paragraph per release,
are in the [roadmap history](roadmap-history.md), and every change in the
[changelog](https://github.com/thkprado/jlens/blob/main/CHANGELOG.md). A plan's table lists its
items, one row each: what it delivers, when it is done, and its state. The rows are in the order of
the work: the items done or moved, by date, then the pending ones in the order they will run. An
item keeps the number it was given, so a late item can come before a lower number.

## Priorities

Three principles order the work after 0.2:

1. **The core is a library for custom integrations.** Applications embed `jlens-core` in their
   own pipelines. It must stay small and decoupled, let the application set every limit, never
   panic, and change its API only on purpose.
2. **The CLI is a tool for automation and AI agents.** It never prompts, it gives the same
   output for the same input, and it has one documented machine-readable contract: what goes to
   standard output, what goes to standard error, and what each exit code means.
3. **Editors come after.** The language server is done; the VS Code extension is 0.15.

For ad-hoc JSON queries, `jq` remains the usual tool. jlens is for JSONata that will run
somewhere else, such as a rules engine or a jsonata-js service. It checks those expressions,
tests them and explains their results before they ship.

## 0.38: the outside review's fixes

#4 to #12 come from the outside review of the code at `285e0b7`, its claims checked before they
were listed: one was false (a value `parse_cut` skips is read without recursion by `serde_json`),
and a few are left out below. A second review, of `13dfd9c`, added #14 to #16 and a part of #4 to
#12; none of its claims was false, and the few not reproduced are marked "or shown not to happen".
#14 comes first, as it breaks the rule that user input never panics. They need no report from the
Java adoption, so they come first; #1 to #3 and #13, which wait for it, are now 0.39's. #17 to #20
close the plan, as in every release: the dependencies and the upstreams, checked by 0.37 #15 on
2026-11-27, are checked again after the fixes rather than before them. #21 came from #4's measure of #14, and #22 from what #5 found of the review of `13dfd9c` in no row.

| # | Item | Done when | Status |
|---|---|---|---|
| 14 | No crash from a long chain of closures or a failed read | Each a test that fails first: a chain of closures or partial applications built by tail recursion (`$f(400000, function() { $g() })` aborted the CLI, 10,000 overflowed the Wasm stack) dropped without recursion, as `Array` and `Object` are; an audit tree as deep as `max_depth` allows dropped and serialized without recursion in the core and the three bindings, or shown not to happen; `Array::pick` after a level that failed to read gives the error, not a panic (a JavaScript getter that throws, with 20 items picked, trapped the Wasm module); `$replace` with a function whose `start` is past the string adds with saturation (`1e30` gave `"helloXhello"`, jsonata-js `"helloX"`) | done, on 2026-11-28. A function and a frame count in the depth of the drops, as arrays and objects do, and past a hundred levels what they hold is released from a list (a partial application never targets another, so the chains go through arguments and frames); the audit tree is capped at 250 levels (`audit::MAX_TREE_DEPTH`, its nodes dropped as past `max_nodes`, `truncated` set) rather than walked without recursion, so that the packages' conversions, Java's decoder and the users' own walks stay within the stack too; tests in the core, Python and the JS suite, and Java's suite passing. The drops of frames and functions are on every call's path: `ab` on the M1 with #4's, neutral but `names over items` against a `Document`, +2% (#21) |
| 4 | Signatures and arrays within the limits | A signature is matched in polynomial time, with no recursion per parameter (twenty `n+` and forty arguments meant 7·10^10 calls, and a million `n?` overflowed the stack); a group-by's items and `*` count against `max_array_length` (both gave results past it); `^` keeps the keys of each term as it reaches them, not `items × terms` slots up front; `a..b` checks the limit before it builds the range, and fails past 2^53, where it gave wrong numbers (`[1e20..1e20]` gave `[9223372036854776000]`; jsonata-js fails), the difference in `compatibility.md`; the matcher of `jlens-schema`'s call diagnostics, the same backtracking, fixed with the core's; `$zip`'s tuples count against `max_array_length` (twelve items under a limit of ten); each case a test that fails first, `ab` on the M1 for the signature and for #14's drops of frames and functions, against `0d91388`, the commit before #14 | done, on 2026-11-28. A table of which parameters can take which arguments, after the greedy path most calls take, shared with `jlens-schema` (`signature::match_arguments`) and checked against the old backtracking on every signature of up to four parameters; an end beyond ±(2^53 − 1) is `T2003`/`T2004`; the order-by test (a thousand terms) not run on the old code, which takes gigabytes. `ab` on the M1 against `0d91388`: evaluate mode within ±1.1%, document mode within ±1% but `names over items` +2.0% from #14, aligned too (#21); a first version of the check cost regex 1.5-3.4%, gone with one pass over each pattern (`docs/notes/perf-0.38.md`) |
| 21 | #14's cost in `names over items` | `$sum(items.quantity)` against a `Document`, 1.71 → 1.74 µs from #14 on the M1, aligned too and not from `Array::item` (a probe without it kept the cost), though the aggregate makes no call: #14's parts bisected by variant commits (the drops of functions and frames, `Held`, the audit's cap), the cause found and removed or explained in `perf-0.38.md`; `ab` in both modes after | done, on 2026-11-28. The root frame keeps a fresh function for each built-in called, which since #14 counts as owned: its drop took the deep path at every evaluation, one more allocation (3 instead of 2 for this case). `evaluate` now empties the root's bindings before it drops; two fixes in the frame's drop cost `recursion` 2% and were dropped. `ab` on the M1 against #4, both modes: `names over items` -1.4% and -1.8%, the rest within ±1.6% but `path` against a `Document` +4% (101 → 105 ns, the test at the end of every evaluation) and `index in a variable` +1.7-2.4% (`docs/notes/perf-0.38.md`) |
| 5 | Shared values walked within the limits | A value made of the same arrays many times over (`$a := [$a, $a]`, forty times in a short expression) is walked by `$boolean`, `$keys`, `$lookup`, `$spread`, `*`, `=` and `$distinct` and `**` within `timeout`, `max_steps` and the cancel token (depth 22 ran 430 ms against a 5 ms timeout, each level doubling it); `=` compares a pair of shared nodes once; `$distinct` of many `NaN` within the timeout (1 s against 5 ms: every `NaN` hashes alike and equals none); `$string` and `$clone` check the limit before an empty array and before they reserve, and watch the timeout; the loops of `lookup`, `$spread`, `$merge`, `$keys`, `$sort`, `$replace` and the aggregates watch it too; `ab` on the M1, as these walks are on common paths | done, on 2026-11-28. The walks count their visits (`value::Visits`) and every 1,024 spend a step and read the clock and the token, as the backtracker does (ADR 0018, point 2; a step count changed in the changelog); `=` remembers the pairs found equal past the first 1,024, so `$a = $b` over forty shared levels is immediate; `$distinct` keeps `NaN` without probing its table; `$clone` reserves no more than its limit allows. Depth 18 took 220-445 ms against a 5 ms timeout in each walk; forty levels now stop on the timeout, a token cancelled mid-walk and a step limit (`shared_values_are_walked_within_the_limits`). `ab` on the M1 against `fd94940`: plain, `recursion` +1.7-2.5% and `filter + aggregate` +1.8-2.2% after a fast path for scalars; aligned, +0.5-1.3%, the rest level and `names over items` 3% faster against a `Document` (`docs/notes/perf-0.38.md`) |
| 6 | A predicate or group on a block binds in the block | `($x := 1; ((1)[$x := 2]); $x)` gives 1 as in jsonata-js, not 2, and so the group (`{...}`) and the predicate of a lambda: `mark_frame` reads the stages and the group of a block or lambda; the cases in the differential tests' generator; `mark_frame`'s comment moved back to it | done, on 2026-11-28. `mark_frame` reads the stages and the group of an inner block or lambda (`Node::for_each_attr_child`, new), as they are evaluated in the frame around it; a test of eleven cases, the results of jsonata-js 2.3.0. The generator builds a predicate or group on a block or lambda, in a block of its own or not, and its check of names shared by concurrent items reads them: 11 of 5,000 cases differ against the old code, and two runs of 20,000 agree, once the differential's integer keys were reordered inside a template too. The change is to compilation only, so no `ab` |
| 22 | The size limits, third pass | Each a test that fails first, or shown not to happen: `Document::from_serialize` nests at most `MAX_NESTING` levels through tuple and struct variants, which count one level for two (2,000 passed), and through `serialize_bytes`, and stops cleanly on wasm32 where `stack::exhausted` is not read; `write_spending` charges an object's fields before it reserves their room (one byte charged, then `builder.object(len)`); `$lookup`, a field step over arrays and `$spread` stop at `max_array_length` while they append, not after the result is whole (since #5 the steps and the timeout bound them, the size limit does not); `ab` on the M1 if the field step's path changes | done, on 2026-11-28. Variants count two levels and bytes one, and the stack is checked as `Document::new` checks it (500 tuple or struct variants pass, 501 fail); an object reserves no more fields than its budget pays for at five bytes each (100,000 fields under a 100-byte limit reserved 100,000); `$t.f`, `$lookup` and `$spread` over 2^20 shared objects fail with `U1001` at 10,000 items, where they reached the step limit. `ab` on the M1 against `3c29280`, both modes: within ±1.7% (`docs/notes/perf-0.38.md`) |
| 7 | The C API and the Java package, second pass | Each reproduced by a test before it is fixed, or shown not to happen: a `List` whose `size()` throws makes `$count` give a buffer's handle (`Reader.read` answers a failed `LENGTH` with `-1`); a host function's exception kept for later after the outermost call cleared `FAILURES`, or before its call began; `FOUND_BINDINGS`, `FOUND_EXPRESSIONS` and `FOUND_OPTIONS` swept as #4 of 0.37 sweeps `DOCUMENTS`; `Options`' eviction with a hand that persists; `Reads.fromJson` strict as JSON (spaces, trailing text, unknown fields, escapes and numbers); `AuditNode`'s `equals` and `hashCode` without recursion; `evaluate(null)` and `evaluate(null, options)` read as JSON's null, not a `NullPointerException` (Java picks the `Document` overload); a function of one evaluation called from a nested one reads its own input, not the one `Reader.CURRENT` holds; a host exception whose code is `U2002` thrown as itself; `Options.now` past the range of a JavaScript date rejected by the builder | done, on 2026-11-28. Each a test that fails first: a failed `LENGTH` answers "cannot tell" (`-1`), so the list is read whole and fails with `U1004`; a kept exception is replied with its own number beside the failure's, which the C API uses when it no longer holds the failure; the C API sweeps the three caches at every export, as the documents (`Table::sweep`); the eviction keeps its iterator (weakly consistent) from one look to the next, and options used every eight calls among 2,000 used once are made once, 5,655 times before; `Json` reads strict JSON (numbers, `\u` escapes, control characters, text around an object) and `Reads.fromJson` refuses other members; `AuditNode` compares and hashes a 100,000-level chain on a 128 KiB stack; `evaluate(Document)` and `evaluate(Document, Options)` take `null` as `evaluate((Object) null)`; each reader is numbered, its number the C API's context, and found among the readers it runs inside; `U2002` becomes `IllegalStateException` only when no host exception stands behind it; `Options` refuses a `now` beyond ±8.64e15 ms. The sweep costs each export three atomic loads and one thread-local; `java-compare ab` on the M1 against 584cf61, `cases`: no case past the mark, `path` +1.5% (`docs/notes/perf-0.38.md`) |
| 8 | The Python and WebAssembly packages, second pass | Each reproduced by a test before it is fixed: `register_function` and `__clear__` drop the functions they replace after the lock (a `__del__` that evaluates deadlocked); the limits read inside the dict's critical section; a getter or Proxy that throws while bindings, a function's `length` or an error's `message` are read leaves no host frame behind (imports with `catch`); the fallback to `JSON.stringify` for more than 16 items calls no `toJSON` a second time; from the review of `13dfd9c`: in Wasm, lone surrogates next to each other read as themselves (they merged and shifted the level's other strings), a `Document` passed where a value is expected read as the document or rejected (it gave `{"__wbg_ptr":…}`), an option getter that evaluates keeps the outer call's limits (`maxSteps: 5` was lost), more than 16 items read lazily as 16 are, and `registerFunction` checks it is given a function and is safe inside `evaluate`; in the three bindings, `evaluateJson` cuts no field that a binding shadowing a built-in reads (`$count` bound gave `undefined`), and a host function's error keeps its message in the audit; in Python, input nested past 1,000 levels fails as in the C API, its levels dropped without recursion | Python and the bindings' shared part done, on 2026-11-29; WebAssembly next. Each a test that fails first: `register_function` drops the function it replaces after the lock (the collector runs `__del__` before it clears, so `__clear__` cannot meet it, and does the same); `audit_options` takes the limits under the `dict`'s lock; a level whose contents are nested past 1,000 levels fails with `U1004`, where the C API fails, and `Level`'s drop unwinds its ancestors in a loop (100,000 levels overflowed the stack); `Expression::hides_builtin` (the check documents made) has the C API and Python parse the input whole; `Error::message` takes a `message` detail its template does not use, so a host function's `T2002` keeps its own (core, Python). Left for WebAssembly: its eight items, `evaluateJson` with `hides_builtin`, and a test of the audit's message |
| 9 | Checks, the CLI and the docs | CI runs `jlens-regress`'s unit and doc tests with `utf16`, not only `tests` and `interrupt`; the `npm` job of `release.yml` checks the tag against the workspace's version, as the other publishing jobs do; the fuzz corpus keyed by run attempt too; `xtask wasm` honours `CARGO_TARGET_DIR`; `eval --now -1000` accepted; `schema` reads a file named with `[` as itself; `word_values` built once; `explain_node` and `Shape::observe` through `stack::grow`; `conformance.md`'s overrides and count of kinds, `cli.md`'s synopsis, `CONTRIBUTING.md`'s last check, `value.rs`'s 128 levels and `jlens-capi`'s `U2005` tokens (`renames`) brought up to date; `jlens test` reads its case file with `parse_json` (1,000 levels, not `serde_json`'s 128); `SECURITY.md` names `U1006`, `D1011` and `D1012` beside `U1001`; `cli.md`'s "the last two" and `schema.md`'s list with `jlens schema result` | planned |
| 10 | `jlens-regress` with no `unsafe` path, and its UTF-16 literal search | `uppercase`'s `cfg!` turned the right way (the fork's own change, reported upstream); positions by index (`index-positions`) measured with `ab` and turned on, or ADR 0009's claim that no `unsafe` path runs corrected; a literal searched in UTF-16 in linear time, or within the interrupt; `cargo test -p jlens-regress --features utf16`; single-character loops and backreferences poll the interrupt (133 ms against a 5 ms timeout); named groups checked after the nesting limit and in linear time (a 16 KB pattern compiled in 275 ms against 5 ms); `\u{+41}` rejected, as in ECMAScript; `NamedGroups`' `size_hint` exact; released as `jlens-regress`'s own version | planned |
| 11 | The JSON Schema reader, second pass | Each a test that fails first: the items of a closed tuple read as either position (`either`, not `merge`: a false `W0206` and `W0209`); a `$ref` with `%` in it read back as itself; `required` and `properties` beside a `$ref` kept; `allOf` merges `minItems`, `hidden`, the bounds and the examples, and items inherited; `x-jlens-hidden` on a definition honoured; nothing indexed inside `x-` keywords; `allOf` with `{"type": "object"}` keeps another member's `additionalProperties: false` (no `W0201`, and exported as `true`); a field in `required` keeps the type `additionalProperties` gives it; OpenAPI's `nullable` beside a `$ref` honoured (a false `W0210`); a nullable recursive `$ref` exported as `anyOf`, not an intersection no value meets; an override beside a `$ref` keeps the definition's field; `export`, `without_state` and `type_summary` through `stack::grow` | planned |
| 12 | The language server and the VS Code extension, second pass | A completion inside backquotes shown by VS Code (`filter_text`); `"schema": "../x.json"` in `jlens.json` followed; completion and signature help in templates (`«`, `»`, `\{`, regular expression literals); field paths written by `field_insert`; the grammar reads `.<<...>>` and `.` before a regular expression; `autoCloseBefore`, `wordPattern` and the quotes inside `«{...}»`; signature help counts the argument `~>` passes (`activeParam` 1 for `$replace`'s third) and scans in linear time; `W0201` on a variable's schema when there is no input schema (`$order.nane` gave none, hover said "not in the schema"); a completion inside closed backquotes replaces the whole name (`0..4` in `` `foobar` ``); hover on a variable that shadows a built-in; `#$i` and `@$v` in the type checker, or shown not to happen; the server's paths on Windows (verbatim prefixes, case); the grammar's division after `$in`, a comment, `*` and `%` | planned |
| 15 | `reads` and `rename`, second pass | Each a test that fails first: `$reduce` with no initial value reads and renames the items' fields through `$acc` (a rename turned a result of `6` into `undefined`, nothing unsure), and one whose initial value may be undefined reads as both (`evaluateJson` gave `undefined` where `evaluate` gave `1`); a field renamed to `function` or `λ` where it is called left unsure, not made a lambda; `foo(?)` on a binding that is no function gives `T1007` from a `Document` too, as from a value and in jsonata-js; a step written as an empty or quoted string renamed as itself, or shown not to happen; `uses`' three cases from the review of `13dfd9c` (unknown fields of recursive arrays, unions with a listed definition, an untyped branch); `rename`'s `contextPath` on relative steps documented or applied | planned |
| 16 | Five small differences from jsonata-js | As jsonata-js 2.3.0, each a test: `$max` and `$min` give `NaN` for an array with `NaN` (they gave `1`); `$replace` with a `NaN` limit replaces nothing; `$number` reads a radix literal past 2^64 and one with trailing spaces; `$toMillis` rejects `24:01`, an offset of `+25:00`, a date with an offset and no time, and a day number past the range (it gave a date); `S0401` and `S0402` at UTF-16 positions after a non-ASCII signature (15, jsonata-js 17) | planned |
| 17 | The dependencies at their newest versions and the upstream watch, before the release's checks | The dependencies of step 1 of the release checklist, Dependabot's pull requests merged and the pins it does not see (such as TypeScript for the check of `types.d.ts`, and `ovsx`); `vscode-languageclient` 12.0.0, past Dependabot's cooldown (2026-11-30), its release notes read and the extension's tests run; stacker (#155, #156), `regress` after `371ab39` and jsonata-js (npm after 2.3.0, main after `361156d`, pull request #875, whose `monthNameCase.json` is vendored once it merges) checked; what they bring is done before #18 measures, or recorded with the reason it waits. #10 reads `regress` upstream when it starts, for what it ports | planned |
| 18 | The plan's code checked whole, and the release's measure | On the Ryzen, which need not be idle: the robustness properties with `PROPTEST_CASES=100000`, `cargo xtask differential` with 20,000 cases and the regex one (#10, #16), on the final code; the sizes of the JAR and of the gzipped `.wasm` against 0.37.0's, and the WebAssembly guide's table of sizes from the release's build. The fuzz workflow on the final code once the maintainer has pushed it (or its targets run in WSL until then). On the M1: the performance page's tables, and `cargo xtask ab` against 0.37.0, with jsonata-js 2.3.0 as the control (the other engines only where their version changed) | planned |
| 19 | The release's x86_64 check, on the Ryzen | When the plan changed the evaluation (#4, #5, #14) or the regex engine (#10) without measuring every such change on x86_64: `cargo xtask ab v0.37.0 HEAD` natively under Windows and `python.py ab` under WSL, into `docs/notes/perf-0.38.md`; otherwise left out, and the reason written there | planned |
| 20 | Release 0.38.0 | The release checklist, with `jlens-regress`'s new version from #10 (`cargo xtask regress-version`), which the workflow publishes; the channels checked, crates.io's `jlens-regress` among them; the status lines of the README and of the book's introduction brought up to date; the plan leaves the roadmap for a paragraph of the roadmap history | planned |

Candidates of the outside reviews, not planned. From that of `13dfd9c`: the fuzz targets' throughput
(a thread and a file write per input; to measure first) and new targets; `release.yml`'s `crates`
job rerun after a partial failure, a patch release overwriting `:latest`, and `pages.yml` on any
`v*` tag; CI without `xtask site`, `--features tracing` or `jlens-regress` without its defaults;
the CLI (`--ndjson` or `--filter` with `--no-input`, `check --config` without `--path`, `schema
fields` and `schema rename`, the Dockerfile's `WORKDIR`); the web editor example; the gaps between
bindings (`Document` variables in Python and Wasm, Python's `audit_spans_to_chars` and `number()`,
the C API's order of checks), left to 0.39 #2's inventory. From that of `285e0b7`: a frame kept by `cyclic`
without a closure (unmeasured), `audit::describe` and `snippet` (cosmetic), `unionReads` given
arrays (serde reads a struct from one), `jar.yml`'s `set -eu` (a failed `apk add` fails the step
anyway), and the release builds' container images by floating tag and `rustup` by `curl | sh`. From
that of `7b69a6e`, kept from 0.37: the type checker (`~>` with a transform, a host function's
declared result), the language server (code actions, its cache dropped on any `.json` change), the
CLI (`--var`, `-` for stdin, `--ndjson` flushed per line), and the Python package (a `seed` of 2^64
reported as negative, counts read as `usize`, `Self` from `typing_extensions` in the stub).

## 0.39: what the Java adoption shows

The applications in Java adopting jlens evaluate it with 0.37's features and 0.38's fixes. What
they report then decides how a result is kept for later rules and which gaps the API's inventory
lists. The items were 0.38's: #1 and #2 came from 0.36 through 0.37, #3 from 0.37's outside review
and #4 from that of `285e0b7`. The rest of the plan, its habitual items among them, is drafted
when it starts.

| # | Item | Done when | Status |
|---|---|---|---|
| 1 | An evaluation's result kept as a `Document` | In the core, the C API and Java: a result used as the input or a variable of later evaluations with no conversion, such as an index of a record's items by key built once for many rules; measured against the index built by each rule | planned; waits for the adoption's reports |
| 2 | ADR 0015 proposed: what 1.0 will promise | Item #1 of the deferred plan below, with no change to the API: the inventory of public items and contracts, each stable, hidden or `#[non_exhaustive]`, and the gaps adopters logged (host function context, offset conversion, a diagnostic's details as data, a quick fix as data, such as `W0215`'s rewrite, the fields of an AST node that a visual builder reads, typed in `types.d.ts` or said to be hidden); the errors of `jlens-schema`, a `String` today (`JsonSchema::load`, `Uses::from_json`, 0.37 #13's `rename`), or a type of their own; whether a page that only evaluates gets a WebAssembly module without the language service, from 0.37 #14's measure; the ADR left proposed for the maintainer | planned; waits for the adoption's reports |
| 3 | Unknown evaluation options in Wasm | `{ timeot: 100 }` fails as in Rust, Python and Java, or the difference documented; decided with #2, as failing may break a caller | planned; with #2 |
| 4 | `evaluate(null)` in Wasm | `null` as the input is JSON's null, as in jsonata-js, `evaluateJson("null")` and `new Document(null)`, not "no input" as wasm-bindgen reads an `Option` (the JS suite itself passes `null` for no input), or the difference documented; decided with #2, as the change may break a caller | planned; with #2 |

## Deferred: an API to keep, toward 1.0

After twenty releases, nothing says which parts of jlens are meant to last. `cargo
semver-checks` runs in CI, but before 1.0 it only asks for a new minor version, and
`jlens-core` exposes workspace plumbing (`stack`, `debug`, the AST's internals) next to its API.
This work decides what 1.0 will promise, breaks the API once to get there, and writes the
promise down. It takes the number of the next release when it starts. Applications built on jlens are separate projects: they use `jlens-core` as any
application does, and what they lack comes back here as general features.

**Deferred** until applications built on jlens have used it: what to keep stable is decided
from what they needed, missed or worked around, not guessed beforehand. They have now, and #1
starts as 0.39 #2; the rest waits for the ADR.

| # | Deliverable | Definition of done | Status |
|---|---|---|---|
| 1 | ADR 0015, what 1.0 promises: what is stable, hidden or `#[non_exhaustive]`, below | The ADR accepted, with the list of changes that #2 to #4 make | proposed in 0.39 #2 |
| 2 | `jlens-core` changes as ADR 0015 says, in one breaking batch | `cargo semver-checks` reports only the intended breaks; the changelog has a migration section; the crate guide's snippets updated | |
| 3 | `jlens-schema` and `jlens-lsp` changes as ADR 0015 says | As #2 | |
| 4 | The contracts outside Rust, as ADR 0015 says: the Wasm API, the Python package, the Java package, the JSON of audits and `jlens.json`; a test pins each, so that a change shows in review | Tests that fail on an unintended change of each contract | |
| 5 | A stability page in the book, from ADR 0015, and the rules for changing a stable item in `CONTRIBUTING.md` | `doc-check` green; the page linked from the introduction | |
| 6 | A source that fails with a JSONata code, below; a change to public traits, so it goes with #2's batch | The same input nested too deep fails with the same code from every input and package; a cycle stays `U1004` | |
| 7 | The release that breaks once. 1.0.0 follows when ADR 0015's criterion is met | The release checklist, with the migration notes in the release notes | |

**#1, what ADR 0015 decides.** Exploration: list the public items of `jlens-core`, `jlens-schema`
and `jlens-lsp` (rustdoc JSON or `cargo public-api`) and the contracts outside Rust: the Wasm API
(`types.d.ts`), the Python package, the CLI (ADR 0008), the JSON of audits and explanations,
`jlens.json`, the error codes. For each item: stable, hidden (`#[doc(hidden)]`, `pub(crate)`) or
`#[non_exhaustive]` where it may grow. What semver covers and what it does not (messages, `Display`,
`Debug`, performance, jsonata-js quirks), the MSRV policy, deprecations.

**#6, a source that fails with a JSONata code.** Found by 0.26 #9: `Source` and `Sources` fail with
a message, which the core always turns into `U1004`, so input nested more than 1,000 levels deep
fails with `U1001` as JSON text and with `U1004` as Java objects or a C API host's values, read as
the expression goes; the C API also gives one message for a cycle and for deep input, as it cannot
tell them apart. The error type of the reading methods carries a code (`U1004` by default, `U1001`
for nesting), and each source says which limit it met; in the C API, a node inside itself that the
host does not report (the Java `Reader` does) is seen as deep input. The WebAssembly package has the
same gap for its exceptions: it keeps the first one a level throws, which since 0.27 #6, where a
level may be read in case it is needed
([ADR 0010](../adr/0010-lazy-input.md#amendment-a-level-read-in-case-it-is-needed-027)), may not
be the level that stopped the evaluation. A change to public traits, so it goes with #2's batch. Done when:
the same input nested too deep fails with the same code from JSON text, a `Document`, Python,
JavaScript and Java values and a C API host; a cycle that the host or package detects stays `U1004`;
the exception rethrown in WebAssembly is that of the level that failed; tests in each package.

## Not planned

- **Asynchronous functions.** A host function that returns a promise fails with `U1002`, and
  jlens does not plan to change that. Supporting it needs an evaluator that can suspend, which
  would slow down every evaluation, and only WebAssembly would gain from it: a Rust host
  function can block. An application can fetch what its functions need before evaluating.
  Should real use call for it, the cheaper way is an `evaluateAsync` that stops at the first
  promise, awaits the pending ones and evaluates again with their results.
- **Validating documents against a schema.** `jlens-schema` reads a JSON Schema to help people
  write expressions: completion, hover and diagnostics of the expression. It does not check that
  a document follows the schema, which JSON Schema validators do. The diagnostics hold for
  documents that follow their schema; an application that cannot trust its documents validates
  them first, or checks the type of each result.
- **A regular expression engine of jlens's own.** One that finds a match in linear time wherever
  the pattern allows it, with the interrupt and UTF-16 positions built in, could close the gap to
  V8, which is 2 to 11 times faster on the engine's benchmark. It is not planned:
  `jlens-regress` keeps a catastrophic pattern within the evaluation's limits
  ([ADR 0009](../adr/0009-bounded-regex.md)), and no user has reported regular expressions as
  slow. It comes back if an application finds them its bottleneck, or if porting `regress`'s
  commits to the fork ([ADR 0020](../adr/0020-own-regress-fork.md)) stops being worth it; the
  corpus, the differential test and the benchmark of 0.22 would measure it.
- **Compiling an expression to its host's code.** jsonata-jvm-compiler and jsonata2js translate
  an expression to Java or JavaScript and let the host's JIT compile it, which makes them faster
  where an expression does much work per item. Rust has no compiler at run time: compiling when
  the application is built would serve only expressions known then, and generating WebAssembly
  would help that package alone, where a Content-Security-Policy allows it. jlens lowers what
  each node costs in the core instead (0.32), which every package gains from.
