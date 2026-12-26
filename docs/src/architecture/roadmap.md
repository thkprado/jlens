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

## 0.41: what 0.40 left

What 0.40 moved here while it ran, as the maintainer decided, and the rest of the plan, drafted on
2026-12-26. #1 opened the plan, as in each one. #2 held the findings of the third outside review
(2026-12-24, when 0.40 was ready) that 0.40 did not take: #11 to #21 are its groups, an item each.
#3 to #6 were 0.40's #80, #82, #68 and #69: what its last items found, an allocator to go back to,
and a check that a security incident of the Java distribution showed missing. #7 to #10 were 0.40's
#3 to #6, and wait for what the applications in Java have yet to report: a result kept for later
rules, and what 1.0 will promise.

The order. The findings in the core and in the packages come first (#11 to #15), as every
application meets those parts. #6 and #5 follow, both proved by CI on each system once a commit is
pushed: the allocator after the items that change what the packages hold in memory, so that it is
measured once, over what they leave. #4 comes before the items that change a schema's load (#16,
#17 and #19), whose effect it shows. #3 changes what `reads` answers, alone. #22 checks and measures
the whole, with nobody needed, and #23 is the release, with the maintainer. #7 to #10 run when their
reports come, or move to the next plan at the release.

An item of the review is done when each of its findings is fixed where the ones like it share a
cause, with a test that failed before, or the reason it is not is recorded; and when what it changes
on the path of an evaluation, or of a load, is measured on the M1 before and after. The numbers are
the review's; its cases stay in the maintainer's notes until each fix, whose tests will have them.
An item too large for one session is divided when it runs, the likeliest being #13 and #14.

| # | Deliverable | Definition of done | Status |
|---|---|---|---|
| 1 | The dependencies at their newest versions and the upstream watch, before the rest | As 0.40 #12 and #67: the dependencies of step 1 of the release checklist, Dependabot's pull requests and the pins it does not see; stacker (#155, #156 at `3b927ba`), `regress` after `a0dceab` and jsonata-js (npm after 2.3.3, main after `8be5a9b`); what they bring becomes an item of this plan or is recorded with the reason it waits. Left by 0.40.0, on 2026-12-26: `thiserror` 2.0.24, `cc` 1.16.0, `proc-macro2` 1.0.108, `install-action` 2.91.9, and `wasm-bindgen` 0.2.131, which adds `tokio` to the lockfile (what for is looked at first); `@vscode/test-electron` 4.0.0 needs Node.js 24.5, and the extension's jobs run 22 | done 2026-12-26. **Moved**: `thiserror` 2.0.24, here and in `fuzz/`; binaryen 134, from 132, a pin that no tool proposes: the same module is 790 KiB gzipped, 0.06% smaller, V8 recurses as deep in it as before or deeper in eight shapes, and the package takes the same time in 57 measures on the M1 (geometric means −0.1 to +0.3%); `@vscode/test-electron` 4.0.0 (Dependabot's #12), the extension's jobs on Node.js 24 with it; and eleven npm packages that others bring, which `npm outdated` does not list. `minimatch`, which goes into the extension's bundle, is one: an override held it at 11.0.12. **Pinned**: the release ran `ovsx` through `npx`, its dependencies resolved while it published; it comes from the extension's lockfile now, which Dependabot reads, and CI starts it. The release checklist names the pins that no tool proposes, and the wait of three days. **Found on the way**: `cargo xtask ab` kept a commit's program whatever compiler had made it, so that after an update of Rust, such as 1.101.0, a comparison would have been of the two compilers; it keeps one for each compiler, its flags and the probe (finding 70 of #2). **Unmoved**: stacker (`1675271`), `regress` (`a0dceab`, crates.io 0.12.0) and jsonata-js (npm 2.3.3, main `8be5a9b`); the rest was at its newest, with no advisory. **Inside the cooldown**: `wasm-bindgen` 0.2.131 and `js-sys` 0.3.108, until 2026-12-27, are #13's, which the new glue concerns; the `tokio` they bring to the lockfile is for Emscripten under an unstable `cfg`, and no target of jlens's compiles it. Maven Wrapper 3.4.0 (another way to install Maven, which needs `javac`), `cc` 1.16.0 and `install-action` 2.91.9, until 2026-12-28, and `proc-macro2` 1.0.109, until 2026-12-29, are #22's |
| 2 | What the outside review of `ba442a4` found, past the 13 findings that 0.40 took | The other 64 of its 77 findings, and the rest of one of the 13, each checked on 2026-12-25 and none false; in groups, in this order: the limits in the core; the core's answers, where a built-in applied in part checks its signature, as a direct call does, but for `$clone(?)` of a text; the WebAssembly package; the Java package; host functions and values in the packages; the schema's reader; the typing, `~>` with a transform included, and `uses`; audits; the language server; the CLI; `Debug`, the tools and the guides. Each group is an item. Done when each finding is fixed with a test that failed before, or the reason it is not is recorded | divided on 2026-12-26 into #11 to #21, in that order; finding 70 went with #1 |
| 11 | The review's findings: the limits in the core | Findings 22, which goes first, 12, 14, 39, 35 and 60, and what 0.40 #71 left to them: the limits an evaluation is given, and what they count. Done when, besides the above, a property with every limit on holds what the evaluations take, as 0.40 #71's tests do for `$eval`; the steps that change are in the changelog; and calls, variables and frames, the evaluation's hot path, take no more time in `cargo xtask ab` on the M1, or what they take is said | planned; first of the review's |
| 12 | The review's findings: the core's answers | Findings 4, 37, 38, 41, 42, 43 and 68: a built-in applied in part, which checks its signature as a direct call does, but for `$clone(?)` of a text (the maintainer, 2026-12-25); numbers and dates read and written; the positions and the texts of errors; and the rows of `compatibility.md`. Done when, besides the above, each answer is jsonata-js 2.3.3's or `compatibility.md` says why it is not, and the differential passes 20,000 cases, with a rule for the one difference that 0.40 #72 met in 40,000 and no rule expects: an infinity lost in a path, `$decodeUrl(($n / 0).n[a])` | planned |
| 13 | The review's findings: the WebAssembly package | The rest of finding 5, and 17, 23, 15, 49, 36, 51 and 52: the module's memory and V8's stack, and the values it reads and computes. It starts from `wasm-bindgen` 0.2.131, once out for three days (2026-12-27). Done when, besides the above, the package's 57 measures and the depth V8 takes are compared with 0.40.0's, as in #1, and the gzipped module is within its 800 KiB (790 after #1) | planned |
| 14 | The review's findings: the Java package | Findings 18, 19, 20, 21, 53, 55, 57, 58 and 59: threads, the native library's loading, memory, what is read of the host's objects, and the exceptions given. With them, a candidate of the adoption's measure of 0.40 (2026-12-13), in the same code: a JAR shaded again with an older native library ran it under the new classes without an error, so `Native` compares the library's version with its own and fails with an `UnsatisfiedLinkError`. Done when, besides the above, `java-compare ab` on the M1, on one thread and on eight, is within its noise | planned; the version's check is proposed |
| 15 | The review's findings: host functions and values in the packages | Findings 16, 56, 48 and 50, in the WebAssembly, Python and Java packages and the C API: what a host function's arguments and errors cost and tell, and the order of a Python mapping. Done when, besides the above, their time and memory are measured on the M1, with `java-compare functions` and `python.py ab` | planned |
| 6 | The JDK's signature checked where CI downloads one, and maturin pinned | Found while 0.40.0 waited (2026-12-24): `setup-java` 6 checks the signature of a JDK it downloads, but a failure is only a warning unless `verify-signature` is `true`. Done when `ci.yml`, `jar.yml` and `release.yml` ask for it, a run on each system that downloads a JDK (Linux and macOS on ARM64, and `Java latest`) shows the check in its log, and it is decided whether `Java latest`, which needs Adoptium's API at each run, may hold a release when that API is down (another distribution, or a job that the release does not wait for); `CONTRIBUTING.md` says which. With it, found by #1: CI and the wheels take the newest maturin and pytest on the day they come out, and 1.17.0 broke CI so on 2026-12-22. Done when both come from a group of `crates/jlens-python`'s `uv.lock`, which Dependabot reads and which waits three days, in `ci.yml` and `wheels.yml` | proposed; Adoptium's API answers again (2026-12-26), so it can be tested, by the CI of a push |
| 5 | mimalloc 3 again, from upstream's crates | What 0.40 #39 left "until crates.io has a `libmimalloc-sys` whose mimalloc 3 passes the regression tests": Microsoft's `mimalloc` and `libmimalloc-sys` 3.7.3 were published on crates.io on 2026-12-23, by mimalloc's author, with the fixes of its #1324 and #1356 (3.4.4 and 3.4.5). It is a change of allocator, not a version: `mimalloc` declares the `v2` feature empty, so the C API and the Python package would go to mimalloc 3 without an error, and `extended`, which the workspace asks of `libmimalloc-sys`, is gone from it. The CLI still builds mimalloc 3.3.2 (`mimalloc` 0.1.52), whose fault at a new thread's first allocation on Windows was never met there. Done when the three build 3.7.3 or newer, or the reason they do not is recorded; `ThreadsTest` (`loadedOnAThreadThatEnds`, and 300 fresh threads, twelve full runs on Windows) and `test_loaded_on_a_thread_that_ends` pass on the wheels and the JAR of the seven platforms; the count of native memory is read with that version's `mi_stats_t`, and the guides say again what it promises on Windows (0.40 #39's 32 MiB steps); `java-compare ab` and `python.py ab` on the M1 and on the Ryzen against mimalloc 2 | planned, as the maintainer decided (2026-12-24) |
| 4 | The load of a schema in what a release measures | Found by 0.40 #81. No measure of a release loads a schema: `cargo xtask ab`, `bench-table` and the packages' comparisons evaluate expressions. So 0.40 #61's walk, which made `jlens check` take 15% more time over FHIR's schema, passed its #14 and #66, and was found only because its #79 had asked for that command's time. Done when `cargo xtask ab` has a mode that loads schemas the program writes, as the real ones are large and have licenses of their own: one of thousands of definitions that refer to one another, one whose branches list many fields, and one in several documents; step 3 of the release checklist runs it against the release before; and it shows 0.40 #61's walk when that is put back | planned, as the maintainer decided (2026-12-25) |
| 16 | The review's findings: how a schema is read | Findings 26, 30, 61, 66 and 75: a branch that says nothing of a field leaves it unknown, so that no warning is false, and what `schema infer` writes loads again and takes its own samples; and a warning that 0.40 #72 left past a load's budget, where the guide says there is none. Done when, besides the above, 28 real schemas and 100,000 random ones answer as in 0.40.0 but where a finding says otherwise, and #4 shows the load | planned |
| 17 | The review's findings: types and `uses` | Findings 9, 27, 31, 72, 76 and 77, and `~>` with a transform, a candidate until the review met its false `W0201`; the `W0204` that the language service misses and `reads` knows (0.40 #76), where the typing is changed anyway. Done when, besides the above, `jlens-schema`'s `results` properties write these forms and pass 1,000,000 cases each | planned |
| 18 | The review's findings: audits | Findings 11, 44, 45, 46 and 47: what an audit keeps, and what its JSON and its text say. Applications store that JSON, so what changes is added beside what is there, and an audit written by 0.40.0 reads as before. Done when, besides the above, an audit's time and bytes are measured on the M1 | planned |
| 19 | The review's findings: the language server, and quadratic time | Findings 63, 73, 62, 74, 32 and 40, and what 0.40 #72 left of the same in a schema's load. Done when, besides the above, twice the input takes about twice the time, by a test that counts work and not time where it can, and #4 shows the load | planned |
| 20 | The review's findings: the CLI and its integrations | Findings 29, 28, 64, 65 and 67: the files and the lines it reads, what `check` prints, and the pre-commit hook. Done as above | planned |
| 21 | The review's findings: `Debug`, the tools and the guides | Findings 33, 71 and 69; the stack check lists among its limits what it still does not see. Done as above | planned |
| 3 | A function of the expression's and a variable of the application's read the whole input | Found by 0.40 #78. A call of a function that the expression defines reads the context of the call whole when any variable of the application's is used whole in the expression, as that variable may be a host function that the call reaches: `($net := function($p) { $p * 2 }; $net(price) * $rate)`, a common way to write a rule, reads the whole input, in 0.39.0 too, and so do `> $limit`, `& $currency`, `$round($net(price), $digits)` and `{"c": $currency}` in its place; `$rates.eu` does not. No result is wrong, but `evaluateJson` then parses the whole text, and a `Document` cut by what many rules read keeps everything for one of them. Done when a variable that only an operator, or a built-in that takes no function, uses is not taken for one that a call may reach; `reads(bindings)`, which knows the host functions, takes the other bindings for values wherever they go, and so does the cut of `evaluateJson`, which has them and in Java asks for it only when one is a function; without the bindings, one put in an object or an array, returned, or passed to a function of the expression's may still be one; the property's generator writes these forms and passes 100,000 cases; the analysis's time is measured on the M1; ADR 0016 (decision 5) says it | planned, as the maintainer decided (2026-12-25) |
| 7 | An evaluation's result kept as a `Document` | In the core, the C API and Java: a result used as the input or a variable of later evaluations with no conversion, sharing with its documents the values it holds of them, such as an index of a record's items by key built once for many rules; measured against the index built by each rule and against today's way (`evaluateJson`, then `Document.fromJson` of its text) | planned; the adoption's report (2026-12-12, 0.39.0): sharing the index through a `Document` made from its JSON already saves 19 to 25% of the rules' time, and this would add at most 5% (the text and the second conversion); what it could save is memory, as that `Document` copies the items it indexes, about the whole previous version, again on each thread. It needs an ADR (a kept value sharing another document's), and the adopter has yet to choose to build the index in the host |
| 8 | ADR 0015 proposed: what 1.0 will promise | Item #1 of the deferred plan below, with no change to the API: the inventory of public items and contracts, each stable, hidden or `#[non_exhaustive]`, and the gaps adopters logged (host function context, offset conversion, a diagnostic's details as data, a quick fix as data, such as `W0215`'s rewrite, the fields of an AST node that a visual builder reads, typed in `types.d.ts` or said to be hidden); the errors of `jlens-schema`, a `String` today (`JsonSchema::load`, `Uses::from_json`, 0.37 #13's `rename`), or a type of their own; whether `with_context_path` gives an error for a path that is not one, where today a host that does not call `check_context_path` loses the warnings of an unknown context without a word (0.40 #60), and how the language server, which reports it and goes on, then asks for that context; whether a page that only evaluates gets a WebAssembly module without the language service, from 0.37 #14's measure; the API that 0.40 #1 and #2 added, and 0.39 #35's check of a regular expression; 0.40 #16's overrides in JSON Schema's vocabulary, and whether the API's outputs that say `label` for a `title` (`ListedField.label`) follow them; the gaps the adoption's runner logged (2026-12-12): whether `Options`' canonical constructor is a contract (0.39 changed it), documents as variables only with a `Document` input (a `Bindings` cannot be layered over one that holds the host functions), and JSONata functions in `Bindings` (0.40 #22), asked for readability and a single copy of the library, not for speed (2026-12-17: a library the host prepends to each expression measured about 12 µs a rule over the test written in the expression, 1,854 rules, the definitions not separated from the calls; the adoption does not wait for them); from its measure of 0.40 (2026-12-13), the statistics of the sub-predicates annotated inside a filter's predicate, which the default level summarizes with the filter (0.40 #24), and audits of a `Document` input or of document variables, which `evaluateWithAudit` does not take (documented); a document read without its `null` fields (0.40 #42) in Python and WebAssembly, and for the inputs that are not documents (`evaluateFromJson`, the CLI); what `NativeMemory` and `native_memory()` promise on each system, as 0.40 #39 left Windows's count 32 MiB at a time and, once memory is freed, below what the process has committed; the syntax tree as 0.40 #44 left it (`Node::attrs()`, `NodeKind::Variable`'s `param`, a node not built outside the crate), with the fields a visual builder reads; the ADR left proposed for the maintainer | planned; reported in part (2026-12-12): audits and the limits' values still to come |
| 9 | Unknown evaluation options in Wasm | `{ timeot: 100 }` fails as in Rust, Python and Java, or the difference documented; decided with #8, as failing may break a caller | planned; with #8 |
| 10 | `evaluate(null)` in Wasm | `null` as the input is JSON's null, as in jsonata-js, `evaluateJson("null")` and `new Document(null)`, not "no input" as wasm-bindgen reads an `Option` (the JS suite itself passes `null` for no input), or the difference documented; decided with #8, as the change may break a caller | planned; with #8 |
| 22 | The plan's code checked whole, and the release's measure | As 0.40 #14, #66 and #67, in one item that needs nobody, only the Ryzen left idle for half an hour. The dependencies and upstream again, as #1, with what it left inside the cooldown. A review of the changes since 0.40.0, where 0.40's fixes made regressions: `reads.rs`, the audits and the limits in the core, the glue of the WebAssembly package, the Java package's threads, the typing. The robustness properties with `PROPTEST_CASES=100000`, the differential with 20,000 cases and the regular expressions'; every test program on the M1, also built for Intel and with three times the load; the sizes of the JAR and of the `.wasm`. The performance page's tables on the M1, against 0.40.0, with jsonata-js as the control and the other engines only where their version changed, schemas among them (#4); and x86-64 on the Ryzen, where the evaluation's path changed. A regression becomes an item, before the release | planned |
| 23 | Release 0.41.0 | The release checklist, with the maintainer for the push, the tag and the approvals; every channel checked; what still waits for the adoption moved to the next plan | planned |

Candidates of the outside reviews, not planned, kept from 0.40's plan. From that of `62d38dc`: the Wasm package's lazy
reading past 16 items (`jlensItems` reads a level whole when its first item is not an object, and
a child's `toJSON` may be called twice when the level's text does not parse). From that of `13dfd9c`: the fuzz targets' throughput
(a thread and a file write per input; to measure first) and new targets; `release.yml`'s `crates`
job rerun after a partial failure, a patch release overwriting `:latest`, and `pages.yml` on any
`v*` tag; CI without `xtask site`, `--features tracing` or `jlens-regress` without its defaults; `doc-check`
without the links of `CONTRIBUTING.md`, `SECURITY.md` and `CHANGELOG.md`;
the CLI (`--ndjson` or `--filter` with `--no-input`, `check --config` without `--path`, `schema
fields` and `schema rename`, the Dockerfile's `WORKDIR`); the web editor example; the gaps between
bindings (`Document` variables in Python and Wasm, Python's `audit_spans_to_chars` and a `now` in
text compiled at each call, the C API's order of checks, but for the handles, 0.40 #63's), left to 0.41 #8's inventory. From that of `285e0b7`: a frame kept by `cyclic`
without a closure (unmeasured), `audit::describe` (cosmetic), `jar.yml`'s `set -eu` (a failed `apk add` fails the step
anyway), and the release builds' container images by floating tag and `rustup` by `curl | sh`. From
that of `7b69a6e`, kept from 0.37: the language
server (code actions, its cache dropped on any `.json` change), the
CLI (`--var`, `-` for stdin, `--ndjson` flushed per line), and the Python package (`Self`
from `typing_extensions` in the stub). From
that of `7dde824`: `jlens-regress`'s `{min,max}` checked in
`usize` (a 32-bit target compiles `/a{4294967296,4294967295}/`, which a 64-bit one refuses) and
`NamedGroups` in `O(G²)` (jlens does not call it); a closed tuple's items replacing those of an
`allOf` (fewer warnings, not false ones); `either` keeping `hidden` from a lone branch beside a
`$ref`, `uri::relative` for an `$id` with an authority and no path, and `jlens-lsp`'s
`load_schema` given a relative path and `path_of` taking `file:///C:foo` (neither met by the
CLI or the server).
Found in 0.38 #32: `jlens-regress` asks its interrupt only at
backtracks and loops, so a program of many one-character instructions (a literal written out with
`i`, or any literal under `utf16`) runs up to 1,024 attempts of its whole length between two
questions (200,000 characters with `i`: the first at 150 ms), and `backref_icase` compares a group
of any length between two. Found in 0.38 #34: `properties` beside `allOf: [{"$ref": …}]` whose
definition is kept (a recursive one) read as one or the other, fewer warnings and no false ones;
copying the definition there, as beside a `$ref`, needs a written-back schema that reads the
same (see 0.38 #34's row in
[the tag's roadmap](https://github.com/thkprado/jlens/blob/v0.38.0/docs/src/architecture/roadmap.md#038-the-outside-reviews-fixes)). From that of `b683818`: `maxDepth` in WebAssembly without a cap, which it no longer needs: since 0.40 #53 an
evaluation deeper than V8's stack holds fails with `D1011`; the walks over values without `stack::exhausted()` in wasm32, where
V8's stack runs out first, are 0.40 #9's. From that of `8e80a9a`: `jlens-regress`'s `Regex::expand_replacement` with a group number past the limit and `ByteBitmap`'s `Debug` (upstream's code, which jlens does not call, kept as upstream's), its `Matches` under the nightly `pattern` feature (past the fusing of 0.39 #44), and a false `W0206` the review gives for an override with an `enum` and no `type`, which was not reproduced. Found in 0.39 #38: a block with
a frame of its own that gives its tuples to a path (`root.(($z := 1; a@$x.b))[%.k = 1].[$x.id]`)
makes `reads` read the whole input and list the binding `x`, though the path's next steps read
only `root.a.id` through `$x`; the result is right, the cut larger than it needs to be. From the
adoption's report of 2026-12-13: a part of a filter's predicate that reads no variable the filter
binds (rooted at `$$`) is evaluated again for each item, N × M when it filters too
(`items.taxes[$exists($$.items[test]) and …]`, 577 s on 6,300 items, 34 s bound once at the
expression's start); evaluating it once, which jsonata-js does not do either, is of low priority,
as the adopter's converter already binds it. From the review of `ab70df7`, not reproduced: `$toMillis`'s matching of a long timestamp past `timeout` (22 ms in all; its poll comes with 0.40 #29 anyway), a match with 65,000 capture groups past `timeout` (it stopped in time; past `max_steps` it is 0.40 #26), and `a.(x)` over arrays of arrays typed as always defined (it may be undefined already). Found in 0.40 #40: on a thread of 1 MiB, as Windows' main thread is, an evaluation nested more than about 800 levels runs its deeper levels on a new stack segment each time (`eval_inner`'s frame is 776 bytes, about 1 KiB a level; a sum of 800 terms evaluates in 147 µs where 400 take 17), and so does the parse of brackets or prefixes nested past about 500 (1.5 to 2.5 KiB a level); smaller frames in `eval_inner` would be measured with `cargo xtask ab`, as the evaluation's hot path. Found in 0.40 #44: past the processor's cache, thousands of expressions evaluated in turn still cost 0.7 to 0.9 µs each on the M1 (a rule of 51 nodes; 1.5 to 2.8 on the Ryzen), about half of what they cost for a third of the bytes, so the tree's blocks may count as its bytes do: of the 60 blocks such a rule keeps, 22 are the text of a name or of a literal, each a `String` of its own (held in the node, or shared between expressions, they would be none), and 34 hold nodes (a tree in one block would need the nodes' drops and clones reworked); a node's two offsets as 32 bits and its annotation with its attributes would take 16 of its 104 bytes. Each changes public types of the tree, for 0.41 #8's inventory to weigh first. Found in 0.40 #45: a thread of the C API keeps its conversions of documents in a list, searched in order at each evaluation and checked whole whenever a document is freed (`CONVERTED` in `documents.rs`), which thousands of live documents on one thread would pay as the expressions did (not measured, and not met: the adoption's documents are large and few); and what the Java package adds in turn on one thread, 0.16 µs, which is not the table of handles. Found in 0.40 #48: the buffers an evaluation of the Java package still makes off the common path, each two locks of the table of buffers and one more to free it: for an audit's input, options and reply, and for a `Document` made and closed (eight to twelve locks and one); none measured, and none met by the adoption's reproductions (the buffer of an evaluation inside a host function, which was among them, stays in its thread's slot since 0.40 #50). Left by 0.40 #49: a result past 64 KiB, as an input past it, still has a buffer of its own, four locks an evaluation, at which many threads over such results would wait as they did at 5 KiB (not measured at that size, where the copies weigh more). Left by 0.40 #50: threads of one slot of scratch buffers that evaluate at once write the same cache line, which on the M1 costs four of them 3 to 12% against slots of their own, and more than four of a slot at once still make buffers (eight on one slot, which chance does not give, take 1.2 to 1.5 times what they take apart); a place of its own for each thread of a slot would need the slot to know its threads. Left by 0.40 #53: an evaluation that starts when the JavaScript that calls it is itself near the end of V8's stack, and fewer than eight evaluations or calls back are nested, does not ask the engine for room and may still overflow it inside the module (asking at every evaluation would cost 3 µs or more, where a small one takes 2; a cheaper question, or one asked only by the outermost evaluation of a host function, was not looked for); the question was tried on V8 alone, not on Firefox's or Safari's engine; and what is read in one call looks at no clock: an array nested in an item that is read whole, what `new Document(value)`, the bindings and `evaluateWithAudit` convert, and the lists of Python and Java, which hold as many items as they say. Left by 0.40 #58: the condition of a conditional that is no boolean (`/** @label … @message … */ customer ? 1 : 2` with no customer) is explained with `•` and without its message, as the tree does not say which recorded node was the condition; and an annotation with a `@message` and no `@label` is not shown when it is not itself the operand (`(/** @message … */ customer) and …`). Left by 0.40 #59: the items of an array inside an array that the expression builds are not told (`$uppercase([[1, 2]][0][0])`, which fails with `T0410`, gets no warning), as a type has one level of array; fewer warnings, no false one. Found in 0.40 #72: a call that begins right past the stack's guard opens a segment of 4 MiB and closes it when it returns, 35 µs under Windows and 7 under macOS, so what a loop costs at one depth of a recursion is far from what it costs at the others: 20,000 calls of a function take 3.2 ms on the Ryzen under Windows but 700 at one depth of the 700 tried, and 1.4 and 140 on the M1 (the guard is 0.39.0's); a segment that its thread keeps for the next call would be measured as the evaluation's hot path. And a definition is read again at each `$ref` that copies it in place, which is nearly all that the largest public schemas take to load (Renovate's 226 ms and 135 MB on the M1, Azure Pipelines' 305 ms, since 0.40 #75): a shape read once, then copied or shared, would take a part of it. So would a smaller budget, which keeps more of them as definitions: with one value for each of the documents', where it has 16, Renovate's loads on the Ryzen in 71 ms with 22 MB (688 and 266 with 16, 470 and 135 since 0.40 #75) and Azure Pipelines' in 25 ms (705 with 16), and nothing is simplified; but completions and types then come in another order in places, and with four values a field of Azure Pipelines' steps loses its type, so a definition kept would have to answer first as one copied does (0.40 #75 changed the ceiling alone). Found in 0.40 #73: an evaluation against JSON text or the host's objects makes a value of every variable of its bindings, read or not, and copies the texts: ten short texts that the expression does not read take 0.9 µs on the Ryzen, where the evaluation of `1` takes 0.4, and one of 2 MiB takes 96. Against a `Document` the same ten take 0.05 µs, as it converts only the variables the expression reads (`reads::variables`, which the other path does not ask). Found in 0.40 #75: a language service holds a copy of its own of each schema it is given, so that an application of the C API or of Java, or `jlens check`, which keeps the schema too, holds it twice, and once more for each service made of it (Renovate's is 134 MB); one shared between them would be held once.

## Deferred: an API to keep, toward 1.0

After twenty releases, nothing says which parts of jlens are meant to last. `cargo
semver-checks` runs in CI, but before 1.0 it only asks for a new minor version, and
`jlens-core` exposes workspace plumbing (`stack`, `debug`, the AST's internals) next to its API.
This work decides what 1.0 will promise, breaks the API once to get there, and writes the
promise down. It takes the number of the next release when it starts. Applications built on jlens are separate projects: they use `jlens-core` as any
application does, and what they lack comes back here as general features.

**Deferred** until applications built on jlens have used it: what to keep stable is decided
from what they needed, missed or worked around, not guessed beforehand. They have now, and #1
starts as 0.41 #8; the rest waits for the ADR.

| # | Deliverable | Definition of done | Status |
|---|---|---|---|
| 1 | ADR 0015, what 1.0 promises: what is stable, hidden or `#[non_exhaustive]`, below | The ADR accepted, with the list of changes that #2 to #4 make | proposed in 0.41 #8 |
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

## By autumn 2027: macOS on Intel

GitHub said in 2025 that it drops macOS on Intel when it
[retires the macOS 15 image](https://github.blog/changelog/2025-09-19-github-actions-macos-13-runner-image-is-closing-down/),
in autumn 2027 (a `macos-26-intel` image came since, with no end announced), and Homebrew
[stops running on it](https://brew.sh/2025/11/12/homebrew-5.0.0/) in September 2027 or later. The
Intel binary, wheels and library of the JAR are built and tested on those runners, as are, since
2026-12-22, the macOS jobs of CI that do not need ARM64.

| Deliverable | Definition of done | Status |
|---|---|---|
| macOS on Intel built without Intel runners, or no longer offered | CI's macOS jobs back on ARM64, and what is released for `x86_64-apple-darwin` built there and tested through Rosetta, as the tests of the workspace already pass (2026-12-22); or the target dropped, announced a release before | planned; in a plan by mid-2027 |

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
