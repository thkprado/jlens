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
0.38 #28's review, and #7, jsonata-js 2.3.1 as the reference, follow it for the same reason. The rest of the plan, its habitual items among them,
is drafted when it starts.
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
definitions that are not recursive (`d0.a` a `$ref` to `d1`, and so on) fails to load.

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
