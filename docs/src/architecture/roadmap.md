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

## 0.39: what the Java adoption shows

The applications in Java adopting jlens evaluate it with 0.37's features and 0.38's fixes. What
they report then decides how a result is kept for later rules and which gaps the API's inventory
lists. The items were 0.38's: #1 and #2 came from 0.36 through 0.37, #3 from 0.37's outside review
and #4 from that of `285e0b7`. #5, `check` and `test` in a project's CI, needs no report, so it
comes first, while the reports are awaited, and #6, small differences from jsonata-js found by
0.38 #28's review, and #7, jsonata-js 2.3.1 as the reference, follow it for the same reason.
#8 to #28 are the fixes of the outside review of `b683818` (2026-12-05), each finding checked
first, most reproduced; #29, the application's own limit on a regular expression's backtrack
stack, follows #12 and runs after #13. Many are what `SECURITY.md` calls vulnerabilities (a limit ignored for
hundreds of milliseconds, a panic, a stack overflow, memory out of proportion to the expression),
so they do not wait for the reports either. If the reports have not come when the fixes are done,
#1 to #4 move to the next plan and 0.39 is released with the fixes, as 0.38 did with its items
that waited. The habitual items (dependencies and upstream, checks and measures, the release) are
drafted when the fixes end.
0.38 #18 leaves it a lead to measure first: against a `Document`, `group-by` and `max and min`
take 4 to 5% more in WebAssembly than in 0.37.0, where native builds do not. 0.38 #19 leaves
three on x86_64: the fixed cost of an evaluation, 20 to 50 ns more than 0.37.0 (`path` +10%
aligned, `b439dc7`'s share above all); `$distinct` over objects that differ early, +4 to 5% from
#5's `deep_eq_walk`; and, in Java once, `regex over a long text` (+6.4%) and `transform` over Java
objects (+5.1%), to measure again before anything else.

| # | Item | Done when | Status |
|---|---|---|---|
| 5 | `jlens check` and `jlens test` in a project's CI, with no new channel | With no change to the CLI: the CLI guide's section on CI holds a GitHub Actions workflow that installs a pinned version and runs `check --deny-warnings` and `test` on a project's expressions; a problem matcher in the repository for `check`'s output (`error[S0202]: …`, then ` --> file:1:16`) turns each problem into an annotation on the pull request's line; a `.pre-commit-hooks.yaml` at the root runs `check`, from 0.39.0's tag on, with the `language` that installs jlens without building it if pre-commit has one; each tried in a scratch repository (the annotations on a pull request, the hook with `pre-commit try-repo`). A published Action (`action.yml`) is left out: it is a contract of its own, and its usual floating tag (`v1`) would start `release.yml`, which runs on any `v*` tag | done: the guide's section, the matcher (`.github/matchers/jlens-check.json`), the hook (`language: node` from npm) and `crates/jlens-cli/tests/ci.rs` (the matcher's regexes over `check`'s output, the pins equal to the workspace's version); the hook tried with `pre-commit try-repo` and `pre-commit run` (warnings fail it; `args: [-f]` lets them pass); the workflow, which passes actionlint, tried in a private scratch repository (deleted): on `main` it installed 0.38.0, verified the attestation and passed; on a pull request with an error and a warning, each problem became an annotation on its line and column, the warning as a warning. GitHub does not show the matcher's `code` in the annotation; the log has it |
| 6 | Small differences from jsonata-js, third pass | As jsonata-js 2.3.0, each a test: `$fromMillis` with a width past 32 bits (`'[Y,1--4294967294]'` gives "NaN", not "70"); `$parseInteger`, a time zone and a picture's width skip the white space JavaScript skips (`U+FEFF`, not `U+0085`), as 0.38 #16 did for `$number`; `$replace` and `$split` with a matcher that omits `start` or `end`; `$number` looks for `0o` and `0b` past the first (`"0o90o7"` is `NaN`, not `D3030`); a regex without `u` or `v` reads `\uD83D\uDE00` as two code units (`$match("😀😀", /\uD83D\uDE00+/)` matches twice, and `[\uD83D\uDE00-\uDE05]` compiles); or a row of `compatibility.md` where copying one costs more than it gives | done: the four functions follow jsonata-js 2.3.0, each case checked there, in `small_differences_from_jsonata_js_third_pass`; JavaScript's white space (`is_js_space`) now in `value.rs`, shared by `$number` and the date functions. The regex is a row of `compatibility.md`: reading code units would make `[\uD83D\uDE00-\uDE05]` compile and then match nothing, as a jlens string has no halves of characters, and would grow the fork's difference from `regress` |
| 7 | jsonata-js 2.3.1 as the reference | jsonata-js 2.3.1 (2026-12-03) brings #885 and #886, which jlens follows since 0.38 #17, and #887 (`$spread` returns a function unchanged), which it already did; 0.38 #20 vendored its suite. Done when the reference is 2.3.1 everywhere it is named as the engine jlens behaves like (`AGENTS.md`, the book, the README, the issue templates, `compatibility.md`, the `jsonata` ignore in `.github/dependabot.yml`, comments and tests), `benches/compare` and the extension's tests take it, the differential runs against it and drops the `tail_processed` rule it no longer needs, and the book's examples agree with it (`doc-examples.mjs`); a case where 2.3.1 answers otherwise than 2.3.0 is followed or recorded. The performance tables keep 2.3.0's column until the next release measures the control | done: 2.3.1's sources differ from 2.3.0's by those three pull requests alone, each checked there; the reference named as 2.3.1 everywhere, `benches/compare` and the extension's tests on 2.3.1, the two rows of `compatibility.md` that 2.3.1 fixed gone and the differential's rules for them (`tail_processed`, tuples after an order-by) dropped, keeping the one for `#$j` after such an order-by, which 2.3.1 still leaves unbound; 20,000 cases agree, and the book's 251 examples. Two suite tests no longer leave out template strings, which jlens parses since 0.37 |
| 8 | CI's steps of several commands fail on the first that fails, on Windows too | On `windows-latest` a `run:` is PowerShell, which checks only the last command's exit code: the step of `jlens-regress`'s UTF-16 searches passes when its first `cargo test` fails and the second passes (Ubuntu, under `bash -e`, still catches it), and so would the Scoop job's `scoop install`. Done when each command that can fail stops its step (the UTF-16 step split in two, or `shell: bash`; `$PSNativeCommandUseErrorActionPreference = $true` in the Scoop step); actionlint passes | done: the UTF-16 step split in two; in the Scoop step, `scoop install` is checked by `$?`, as a script's exit code never throws, and the preference is set only after it, so as not to reach the commands Scoop runs and expects to fail; both failures tried in a local `pwsh`. The other steps of several commands run on Linux alone or under `bash` |
| 9 | `check`'s problems annotate pull requests when a message spans lines | #5's matcher reads a problem's first line and then ` --> file:line:col`, but `W0206`, `W0210`, `W0214` and `W0215` quote the expression's source, so a filter, a condition or a string written over several lines breaks the header and GitHub drops the annotation (`items[⏎ type = 'electronic'⏎].quantity > 1` gives none). Done when `report::render` keeps a message on one line, the quotes shortened as `short()` does in `service.rs`; `crates/jlens-cli/tests/ci.rs` runs the matcher's regexes over each of those warnings with a multi-line source | done: the service quotes a source of several lines by its first line and `…` (`quoted`), in every channel, where `short()` keeps writing `…` alone for the code of a hint; `render` turns any other line break of a message into a space; `ci.rs` reads the four warnings with a multi-line source, each annotated on its line and column |
| 10 | `reads` keeps the context a callback takes in tail position | A lambda passed as it is takes the input it was made in, which a call in tail position of its body takes as its context (0.36 #19), but `read_context` does not count it, so a cut input loses it: on `{"secret": 42}`, `jlens eval '$map([1], function($e) { $map([2], function($f) { $string() }) })'` gives `["{}"]` where the whole input and jsonata-js give `["{\"secret\":42}"]`, and so does a partial application (`($p := a.($map(?, function($v) { $string() })); b.$p([1]))`) and `evaluate_document_with`'s cut bindings. Done when those cases give jsonata-js's results cut and whole; also `lookup` and `join` stop at `MAX_PLACES` (the review's nested conditionals, quadratic today: 100 levels of 128 fields take ~270 ms, analysed in a few ms) and `sites` keeps an unquoted name that ends in a backtick (`` x.a` ``); each a test | done: a call in tail position also reads the context its lambda's body is analysed with, as outside a tail call, so the three cases give jsonata-js 2.3.1's results cut and whole (an ADR 0016 follow-up); `join` stops looking for duplicates past `MAX_PLACES` and `lookup` keeps them past it, so the review's nested conditionals are read whole in proportion to their places; `sites` tries a name between backquotes, then a plain one |
| 11 | `jlens-regress` keeps surrogate pairs whole without `u`, and refuses code points past U+10FFFF | Under `utf16`, a backreference to a lone surrogate matches half of a pair when the pattern has neither `u` nor `v` (`(\uD800)a\1` matches `0..3` of `[D800, 'a', D800, DC00]`), and `(\uD800)a\1.*z` then subtracts past zero when it backtracks: a panic in debug, undefined behaviour in release with the crate's default features (jlens itself sets `prohibit-unsafe` and does not use `utf16`). `Regex::from_unicode` takes any `u32`, and `u32::MAX` in a class corrupts the set in release. Done when the guard of `subrange_eq` holds without `u`, `from_unicode` fails with an error past U+10FFFF, tests under `--features utf16` and without, the changes marked `jlens-regress`, and a patch release of the fork | done: `Utf16Input::subrange_eq` never ends a backreference inside a pair, with or without `u`, as that input steps over whole pairs in any mode (`find_from_ucs2` reads code units); `try_parse` rejects a value past U+10FFFF before it parses (`Invalid code point`); a test of each fails first; `jlens-regress` 0.35.4, which the release publishes |
| 12 | `jlens-regress` counts the backtrack stack a loop's body grows | The interrupt is asked once per iteration of a loop, whatever the body pushes: a loop around `G` capture groups pushes `4G` entries per iteration, so `((()×10000)){1025}` over `""` asks it first after ~320 ms and ~1 GiB, whatever the step and time limits, and the stack has no cap. Done when the poll counts what a body pushes (or every 1,024 pushes), that pattern stops within the limits in a few ms, and the stack has a cap that fails the match as a limit; measured with `cargo xtask ab` on the regex benchmarks, the alignment flags on (0.38 #32's interrupt cost) | done: an iteration charges a step for each entry the stack grew by since the last one (every push at each failure cost 6-11% with an interrupt); `MAX_BACKTRACK_STACK`, 2^19 under 2^23 entries, checked at each iteration, interrupt or not: past it the interruptible searches return `Interrupted` unasked, the others no match, jlens `U1001` (`compatibility.md`: `^(a\|b)*$` reaches 1 million characters, jsonata-js 4 million); the review's case stops at `max_steps(100)` in ms; `/^(a+)+$/` of `steps.json` 772 → 1,604 steps; M1, engine aligned, geomean +0.9% / +0.4% with an interrupt, plain `lookbehind` +11% left as a lead; `ab` within -1.7/+2.0% (`perf-0.39.md`) |
| 13 | `jlens-regress` compiles class set operations and unrolled loops in proportion to the pattern | With `v`, a union adds each escape or nested class to the whole set at once (`[[10,000 characters]\d×20000]`: 503 ms), and each `--[b]` scans every string of the class again (`[[\p{RGI_Emoji}×25]--[b]×2000]`: 174 ms), none of it interruptible. `is_unrollable` counts a bracket as one node whatever its intervals, so `(?:(?:(?:(?:[30,720 characters]){5}){5}){5}){5}`, 90 KiB, takes 274 MiB to compile, and `run_pass` always returns `false`, which alone keeps a second round from unrolling more. Done when unions and operands merge once at `]` and strings are deduplicated first, `is_unrollable` counts intervals and a byte sequence's length, `emit` deduplicates brackets, and only then `run_pass` reports a change; each case a test, in a few ms and in proportion to its size | planned |
| 29 | The application sets the limit on a regular expression's backtrack stack | #12 put a constant in `jlens-regress`, `MAX_BACKTRACK_STACK` (2^23 − 2^19 entries, up to 192 MiB with `index-positions`): `^(a\|b)*$` matches 1 million characters, where jsonata-js matches 4 million, and an application cannot raise it for long texts or lower it for small hosts, against the first principle above. Done when `jlens-regress` takes the limit per search (the constant its default, the plain API unchanged), `Options` has a setter with that default, `U1001`'s message names it, the Python, Wasm, Java and C API bindings and the CLI expose it as their other size limits, a test at a low and a high limit in each, the limit checked where #12 checks it (no new check per iteration), and the engine benchmark and `cargo xtask ab` on the M1 show no cost against #12 | planned |
| 14 | The evaluator counts the work of its bulk operations | ADR 0018 counts each item a walk visits, but several operations copy, allocate or scan whole arrays before or without a visit: the array constructor (`[$a, $a]`, doubled 21 times, then four copies: 399 ms past a limit of 10 ms and 500 steps), a step's flattening and preallocation, tuple steps (`$big@$x`), the index stage, `group` (`$big{}`), the wildcard, `sort`'s index, a range built before it is counted, `in` scanning before it counts, `$map`'s capacity, `$sort` without the array check, `$keys` of one object; and `&` builds ropes that `Text::Joined` flattens again for each use (`$h & '1'` … over 128 MiB: 707 ms). Done when each counts its items as visits before or while it works, so that each of the review's cases stops with `U1006` or `D1012` within its limits; tests. The array constructor, steps and tuples are hot paths: measured with `cargo xtask ab` on the M1 before and after, and the result in `docs/notes/perf-0.39.md` | planned |
| 15 | `$distinct`, order-by, cut input and `&` within their limits | `DeepHasher` walks up to 64 nodes per item before it remembers shared arrays, without asking the interrupt (the review's `$distinct` over a DAG of arrays); order-by sizes each tied term's keys to 4,096 slots at the first comparison (4,000 terms `0` reserve hundreds of MiB); `Document::parse_cut` reserves a slot for each field of the `Read` in every object it reads, empty ones too (1,000 fields over 100,000 `{}` would take gigabytes); `&` and template strings add lengths without `checked_add`, so a `max_string_length` past `usize::MAX / 2` overflows. Done when the hasher counts its walk as visits, a term past the first grows its keys from those reached, a map reserves what it reads, the lengths are checked (`U1001`); tests; `$distinct` measured with `cargo xtask ab` | planned |
| 16 | Date pictures in linear time, and `$toMillis` of a month past 12 | `group_digits` inserts each separator at the front of a vector, and `format_fraction` each one at the front of a digit's string, quadratic either way: `$formatInteger(1, $pad('', 200000, 'a') & $pad('', 200000, '#') & '0')` takes 1.8 s and the fraction's picture 0.5 s, past a limit of 10 ms. `$toMillis('2020-25')` reads `-25` as a day of January (`1579910400000`) where jsonata-js gives `null`. Done when both are linear and the ISO 8601 reading refuses a day without a month; tests, the last checked in jsonata-js | planned |
| 17 | Host functions get the arguments their signature promises | A partial application calls a host function without checking its signature, as jsonata-js does for its own, so `$twice(?, 2)(123)` gives the host `123` where `<fx:x>` promises a function, and the guide's example would panic on its `expect`; a `-` parameter with an input array gets the outer wrapper (`<x-:x>` on `[1, 2]` gets `[[1, 2]]`, where `call.input()` is `[1, 2]`); `HostCall::input()` gives the JSON read so far after a level of a `Source` fails. Done when a partial application of a host function checks its signature (`T0410`, a row of `compatibility.md`, as jsonata-js does not), the `-` parameter gets the unwrapped input, `input()` is `None` after a read failure; tests | planned |
| 18 | Small differences from jsonata-js, fourth pass | As jsonata-js 2.3.1, each checked there and a test, or a row of `compatibility.md` where copying costs more than it gives: `$lookup` with an undefined key looks up `""` (jsonata-js looks up `"undefined"`; undefined would be the JSONata answer); a partial application of a transform, a regex or a match's `next` fails with `T1008` (jsonata-js applies them); `<a<>>` accepts a non-empty array (`T0412` there) | planned |
| 19 | Audits that keep their costs and their sources | `AuditCollector::exit` captures every node's value before it knows whether it records it, and a string's capture flattens a rope and counts all its characters, so a recursion that builds a string grows quadratic under audit (20,000 levels: 54 ms, 607 ms audited); `$eval`'s nodes and the synthetic nodes of a `~>` chain slice the outer source with their own offsets and reuse its ids (`$eval('10 > 5')` gives node 0 twice, one of them `"$eval("`); a tail call drops its `@label`; `explain` leaves out a decisive operand of `and` or `or` that is not a boolean (`items and …` with `items: []` explains nothing). Done when values are captured for recorded nodes only, reading at most the characters kept; the nodes of `$eval` and of the chain are kept apart or left out, and `FilterAudit` keyed accordingly; a tail call keeps its label; `explain` judges operands as `$boolean` does; tests and an audited `cargo xtask ab` | planned |
| 20 | Deep audits and schemas on small stacks | The C API, Python and Wasm turn an `AuditTree` into JSON with `serde_json::to_value`, recursive and without `stack::grow`, and drop it recursively: auditing a result 990 levels deep on a thread of 128 KiB overflows (the C API aborts the JVM, at `AuditLevel.OFF` too), where `evaluateFromJson` passes. `Shape` drops, compares and serializes recursively, and a flat override path of thousands of steps (`"a.".repeat(6000)`) builds a chain that deep (`inferSchema` raises a `RangeError`; the CLI escapes only by its 64 MiB thread). Done when audits are encoded and dropped without deep recursion, a Java test beside `deepAudits` passes with a deep result; `Shape` drops iteratively and a path's steps are capped; the walks over values ask `stack::exhausted()` in wasm32 if it costs nothing measurable | planned |
| 21 | The schema reader in proportion to the schema, and `allOf` read as both | Three shapes of schema copy their parts at each level without any `$ref`, which the budget of 0.38 does not count: nested closed tuples (doubling at each level: 19 levels, ~1 KB, take 830 ms), `patternProperties` beside `allOf` with `additionalProperties`, and `anyOf` with `prefixItems` and `items`. `union_others` merges `allOf`'s branches as either (`merge`, not `merge_all`) and reopens a `rest` an outer `unevaluatedProperties: false` closes (`typo` unwarned); `items: false` and `unevaluatedItems: false` without a sibling `prefixItems` are ignored; a later `enum` or `const` of `allOf` is dropped (`W0206` depends on the order). Done when the importer has a global budget of shapes built or copied, past which it degrades and reports, and the review's schemas load in milliseconds; the four merges as `allOf` means; each a test, and the `json_schema` fuzz target run again | planned |
| 22 | The type checker's false warnings on arrays | `$sort`, `$reverse` and `$shuffle` wrap an array in another (`$sort(prices)[0] + 1`: a false `W0215`); `$append` flattens every level, and `$filter`'s sequence unwraps its items once more (`$append(grid, grid)[0]` typed a number: a false `W0212`); `%` under `contextPath` is the array, not its item (`price > %.id`: a false `W0215`). Fewer warnings, none false: a field always an array accepted where a scalar is (`$uppercase(tags)`), an array without `items` stopping every check (`arr + 1`), `items_of` skipping an open array branch beside a recursive `$ref`, and hover and completion showing a variable's item type (`$x := [1, 2]` as `number`). Done when each is a case in the service's tests and the review's expressions give the expected warnings | planned |
| 23 | The WebAssembly package after an exception, and its offsets | `callback` and `call` keep `FRAMES` borrowed while `js_error` calls JavaScript, so an exception there (a `RangeError` near the JS stack's limit) leaves it borrowed and every later evaluation traps; `jlensRead` turns an item past the end of an array that shrank into `null`; `LanguageService` takes offsets as `usize`, so `-1` saturates and `2 ** 32` is `0`; a stale exception of a level read in case it is needed replaces a host function's own `U1004` (deferred #6 owns the rest of that gap). Done when the borrow ends before JavaScript runs, the read is bounded, offsets are checked (`TypeError`), the host's exception wins; cases in `tests/suite.mjs` | planned |
| 24 | Keys with lone surrogates read alike, lazily or whole | Reading a whole level turns a lone surrogate in a key into U+FFFD, but reading one field asks the object for `"�"` and misses it, in Wasm, Python and Java (`` `�` `` gives nothing on `{"\uD800": 1}`, and `1` after `$keys($)`); in the C API, two keys that become U+FFFD give the first to a field and the last to the whole level. Done when a single field with U+FFFD reads the level whole and `Bytes::field` takes the last match; a test in each package | planned |
| 25 | Python's host functions and conversions at their edges | `inspect.signature` errors are swallowed, `KeyboardInterrupt` and `SystemExit` with them, and `evaluate_with_audit` turns a host's `SystemExit` into an `error` entry; `__await__` is looked up on the instance (`__await__ = None` and the `asyncio.Future` class taken as promises, `close()` called); a key that only equals a `str` is found lazily and refused whole; an `int` past `f64` is a `TypeError`, not the `ValueError` of `Document.from_json`; an expired `Function` converts its arguments before `U1005`. Done when exceptions that are not `Exception` propagate, awaitables are told by type, the rest consistent or documented; pytest cases | planned |
| 26 | Java's errors across nested evaluations, and its JSON | A host function's callback that fails inside another evaluation is recorded on the inner evaluation's `Host`, whose source then converts the outer error's byte span (a wrong `start` and `end`, UTF-8 offsets past non-ASCII text), and `evaluateWithAudit` wraps it in a `cause`; `Json.write` (the `Uses` and `UsesChanges` JSON) writes `NaN` and loops on cycles; the Java guide says every negative `Options` component throws, though `seed` and `now` do not and `now` has a range. Done when failures carry the evaluation they belong to, `Json.write` refuses non-finite numbers and cycles, the guide says what `Options` checks; JUnit cases | planned |
| 27 | The language server's files, workspace folders and binary; the CLI's flags | `jlens-lsp` reads a schema and `jlens.json` with `read_to_string`, without checking for a regular file or a size (`"schema": "/dev/zero"` or `CON` in an untrusted workspace hangs the server); it ignores `workspace/didChangeWorkspaceFolders`; the extension's `findServer` keeps quotes of a Windows `PATH` entry and takes a POSIX file that is not executable; `--audit-level` is silently ignored with `--ndjson` or `--filter`, and `--trace-log` runs with `--filter`, against the CLI guide. Done when files are checked and capped, folders followed, the search fixed, the flags and the guide agree; tests where the server and the CLI have them | planned |
| 28 | The tools' and the book's own errors | `doc-examples.mjs` passes an `=> *` example when jsonata-js throws an error without a code; `python.py` compares `True` and `1` as equal; the editors guide's Emacs snippet has a regex that never matches `.jsonata`; `conformance.md` and `differential.rs` disagree on the differential's kinds ("Twelve kinds"), `overview.md` lists 5 crates and `language-service.md` 4 modules of `jlens-schema` | planned |
| 1 | An evaluation's result kept as a `Document` | In the core, the C API and Java: a result used as the input or a variable of later evaluations with no conversion, such as an index of a record's items by key built once for many rules; measured against the index built by each rule | planned; waits for the adoption's reports |
| 2 | ADR 0015 proposed: what 1.0 will promise | Item #1 of the deferred plan below, with no change to the API: the inventory of public items and contracts, each stable, hidden or `#[non_exhaustive]`, and the gaps adopters logged (host function context, offset conversion, a diagnostic's details as data, a quick fix as data, such as `W0215`'s rewrite, the fields of an AST node that a visual builder reads, typed in `types.d.ts` or said to be hidden); the errors of `jlens-schema`, a `String` today (`JsonSchema::load`, `Uses::from_json`, 0.37 #13's `rename`), or a type of their own; whether a page that only evaluates gets a WebAssembly module without the language service, from 0.37 #14's measure; the ADR left proposed for the maintainer | planned; waits for the adoption's reports |
| 3 | Unknown evaluation options in Wasm | `{ timeot: 100 }` fails as in Rust, Python and Java, or the difference documented; decided with #2, as failing may break a caller | planned; with #2 |
| 4 | `evaluate(null)` in Wasm | `null` as the input is JSON's null, as in jsonata-js, `evaluateJson("null")` and `new Document(null)`, not "no input" as wasm-bindgen reads an `Option` (the JS suite itself passes `null` for no input), or the difference documented; decided with #2, as the change may break a caller | planned; with #2 |

Candidates of the outside reviews, not planned. From that of `62d38dc`: the Wasm package's lazy
reading past 16 items (`jlensItems` reads a level whole when its first item is not an object, and
a child's `toJSON` may be called twice when the level's text does not parse). From that of `13dfd9c`: the fuzz targets' throughput
(a thread and a file write per input; to measure first) and new targets; `release.yml`'s `crates`
job rerun after a partial failure, a patch release overwriting `:latest`, and `pages.yml` on any
`v*` tag; CI without `xtask site`, `--features tracing` or `jlens-regress` without its defaults; `doc-check`
without the links of `CONTRIBUTING.md`, `SECURITY.md` and `CHANGELOG.md`;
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
reported as negative, counts read as `usize`, `Self` from `typing_extensions` in the stub). From
that of `7dde824`: `Node::walk` and `walk_mut` without `stack::grow` (the parser caps an
expression at 1,000 levels, so no overflow was found); `jlens-regress`'s `{min,max}` checked in
`usize` (a 32-bit target compiles `/a{4294967296,4294967295}/`, which a 64-bit one refuses) and
`NamedGroups` in `O(G²)` (jlens does not call it); a closed tuple's items replacing those of an
`allOf` (fewer warnings, not false ones); `either` keeping `hidden` from a lone branch beside a
`$ref`, `uri::relative` for an `$id` with an authority and no path, and `jlens-lsp`'s
`load_schema` given a relative path and `path_of` taking `file:///C:foo` (neither met by the
CLI or the server); in Wasm, `audit_options` and `LanguageService::new` taking functions and
symbols as undefined, and `unwrap` of a `Boolean` subclass or of `Object.create(Boolean.prototype)`;
Java's `Writer` checking cycles in `O(depth²)` before its depth limit, the C API's schema
variables trimming every leading `$` (`$$x` overwrote `x`), and `Options.java`'s cache evicting
too much under concurrent misses. Found in 0.38 #32: `jlens-regress` asks its interrupt only at
backtracks and loops, so a program of many one-character instructions (a literal written out with
`i`, or any literal under `utf16`) runs up to 1,024 attempts of its whole length between two
questions (200,000 characters with `i`: the first at 150 ms), and `backref_icase` compares a group
of any length between two. Found in 0.38 #34: `properties` beside `allOf: [{"$ref": …}]` whose
definition is kept (a recursive one) read as one or the other, fewer warnings and no false ones;
copying the definition there, as beside a `$ref`, needs a written-back schema that reads the
same (see 0.38 #34's row in
[the tag's roadmap](https://github.com/thkprado/jlens/blob/v0.38.0/docs/src/architecture/roadmap.md#038-the-outside-reviews-fixes)). The reader's depth of 64 counts the schemas a copy reads, so a chain of 33
definitions that are not recursive (`d0.a` a `$ref` to `d1`, and so on) fails to load. From
that of `b683818`: `maxDepth` in WebAssembly without a cap (the WebAssembly guide already says
that past the default V8's stack may overflow and leave the instance unusable; a cap is a change
of contract, for #2), and the walks over values without `stack::exhausted()` in wasm32, where
V8's stack runs out first, unless #20 takes them.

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
