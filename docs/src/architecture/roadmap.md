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

## 0.40: what the Java adoption shows

The applications in Java adopting jlens evaluate it with 0.39's fixes. What they report decides
how a result is kept for later rules and which gaps the API's inventory lists. #3 to #6 were 0.39's
#1 to #4, which waited for the reports: #3 and #4 came from 0.36 through 0.37, #5 from 0.37's
outside review and #6 from that of `285e0b7`. #1 and #2 come from the adoption's first report
(2026-12-06): nothing reports the native memory documents hold, which an application
needs to size a budget of its own, and under a container's limit a conversion that cannot
allocate ends the process. #12 opens the plan, as in each one; #1 needs no measurement, so it
comes next; #2 waits for the adoption's measure of documents of up to 50 MB, and #3 and #4 for the
use and the API the adoption has yet to reach (a result reused by many rules; audits, cut
documents, host functions and the limits). #7 comes from a look at what the outside reviews keep
finding (2026-12-06): a recursion without the stack's guard is found again in each, one at a time,
so a check in CI finds them all; it needs no report either, so it runs after #1, and #9 extends it
to what a cycle of calls does not show. The items added when 2026-12-11 drafted the rest of the
plan need no report either: #10 takes from the candidates below the four that the Java package
and the C API are the likeliest to meet; #11 reviews with the maintainer the choices 0.39 made
alone, before #4's inventory pins them; #13 follows the leads 0.39's measure left, two on x86_64
and what its fixes cost the packages. #16, decided the same day, puts the overrides in JSON
Schema's vocabulary, the adoption's own migration among their writers; it runs after #1, before
the adoption writes them. #14 and #15 close the plan; what still waits for the
adoption then moves to the next one.

| # | Item | Done when | Status |
|---|---|---|---|
| 12 | The dependencies at their newest versions and the upstream watch, before the rest | The dependencies of step 1 of the release checklist, Dependabot's pull requests merged and the pins it does not see (TypeScript for the check of `types.d.ts`, `ovsx`), `install-action` 2.91.0 among them once its cooldown has passed; stacker (#155, #156 at `3b927ba`), `regress` after `b1f6521` (what it brings is ported one commit at a time into `jlens-regress`) and jsonata-js (npm after 2.3.3, main after `2767401`) checked; what they bring becomes an item of this plan or is recorded with the reason it waits | done 2026-12-11: nothing to move. The lockfiles (the workspace's and the fuzz targets'), the direct crates, Maven's plugins, JUnit, Jackson and the wrapper (Maven 3.10.3 already on `main`, so Dependabot's pull request is stale), the extension's and the comparison's npm packages (`@types/node` and `@types/vscode` held at their floors), maturin, TypeScript 7.0.2 and `dtolnay/rust-toolchain` (`d915a31`) at their newest; no advisory. `install-action` 2.91.0 (2026-12-11) and `ovsx` 1.5.0 (2026-12-10) are still inside the cooldown of 3 days: #15's step 1 takes them. stacker (`1675271`, #155 and #156 open, #156 at `3b927ba`), `regress` (`b1f6521`, crates.io 0.12.0) and jsonata-js (npm 2.3.3, main `2767401`) unchanged |
| 1 | The native memory of a `Document`, and of the process | In the core, the C API, Java and the other packages: the bytes a `Document` holds, its per-thread conversions included, and the process's current and peak native memory (mimalloc's counters, if they exist without `MI_STAT`, or the package's own count), at no cost on the evaluation's path; the Java guide's *What a document costs* shows how to size a budget with them; tests in each package | done 2026-12-11. `Document::memory_size` walks a document and adds what each allocation asked for, a part shared with another document counted as a share; the C API (`jlens_document_memory`), Java (`memorySize()`) and Python (`memory_size()`) add the text, or a Python value's JSON, and a conversion per thread that keeps one, counted once by walking the caller's on the first call (20 ms on 16 MB, a quarter of the parse, so not made with every document) while the threads are counted as they convert and drop; WebAssembly's `memorySize()` is the core's. The process: mimalloc's counters of committed memory, kept without `MI_STAT` at each commit, read by `mi_process_info` (`jlens_native_memory`, `_peak`; Java `NativeMemory`, Python `jlens.native_memory()`), through one `unsafe` call the maintainer allowed in an `allocator` module of the C API and of the Python package (ADR 0021 and 0014 amended; `tests/no_unsafe.rs` checks both crates); WebAssembly's `nativeMemory()` is its memory's size. On 19.7 MB of text the count is 5.4 times the text, the commit 6.3: the guide's budget adds the allocator's fifth (`docs/notes/perf-0.40.md`). To review: the names (`memory_size`, `NativeMemory`, `nativeMemory` for WebAssembly's memory), a first call that converts the document on a thread that has none, and `Document::memory_size` in Rust counting the values only |
| 16 | Overrides in JSON Schema's vocabulary | An override follows the model's names where the schema it writes uses JSON Schema's: `label` is written `title`, `hidden` `x-jlens-hidden` and `domain` `x-jlens-domain`, while `type`, `enum`, `format`, `examples` and `description` already share their names. Decided by the maintainer (2026-12-11): an override is a fragment of JSON Schema with the annotations jlens reads, `title`, `description`, `type`, `enum`, `format`, `examples`, `x-jlens-hidden` and `x-jlens-domain`, so that an override and the schema written from it say the same; no alias, as 0.35 decided for `resultType`; before the adoption writes its overrides. Done when the Rust `Override` (its fields named as its keys), the CLI's `--overrides` and the Wasm `inferSchema` and `missingOverridePaths` (`SchemaOverride` in `types.d.ts`) read the new keys and refuse the old ones with an error that names the new key; an application's own `x-` keyword (`x-acme-id`, outside `x-jlens-`) accepted, replacing the path's value as the other keys do, and kept in `Shape::extensions` as a loaded schema keeps it, so the schema written carries it (an override refuses it today, though a schema read and written back keeps it since 0.37 #9); `x-jlens-` stays jlens's, so an override refuses any other key of it (a misspelt `x-jlens-hiden`, and the marks inference writes: `x-jlens-presence`, `x-jlens-enum-inferred`, `x-jlens-min-items-inferred`, `x-jlens-samples`); the schema written otherwise unchanged; the web editor example's overrides panel writes them, and its shared links still open a link written with the old keys; the schema guide, the CLI and WebAssembly guides and the changelog's migration notes say so; tests in each | done 2026-12-11. `Override` reads its map by hand: the eight keys, an `x-` keyword outside `x-jlens-` into `Override::extensions` (written into `Shape::extensions`, replacing the keyword of the same name), an old key refused with the new one's name, any other `x-jlens-` key with its own, and `null` still leaves a keyword unset; the CLI, `inferSchema` and `missingOverridePaths` read it through it, `SchemaOverride` declares the keys and `` `x-${string}` ``, and the web editor's samples and shared links (an old key renamed unless the new one is there) follow. The CLI's guide needed no change: it links the schema guide's settings. To review: the Rust fields `hidden` and `domain` keep their names (a field cannot be `x_jlens_hidden` to match the key, only `label` became `title`), and a key repeated in one override takes its last value where the derived reader refused it |
| 7 | A check in CI for recursion without the stack's guard: cycles of calls | The rule "recursive code over syntax trees or values goes through `jlens_core::stack::{grow, exhausted}`" is kept by review alone, and each outside review finds a case it missed: 0.39 #20's `serde_json::to_value` of an `AuditTree` and the derived drops of `AuditTree` and `Shape`, and, among the candidates, `Node::walk` and `walk_mut` and the walks over values without `exhausted()` in wasm32. Done when `cargo xtask stack-check`, a step of CI's `test` job on Ubuntu, reads the workspace's Rust (with `syn`) and fails on a function in a cycle of calls, direct or through others of its crate, that calls none of `stack::grow`, `exhausted` or `above`, unless listed in a file of exceptions with its reason (a depth the parser caps at 1,000 levels, a recursion in `jlens-regress` kept as upstream's); calls are matched by name, so a false cycle is listed, and those it cannot see (closures, trait objects) are said in `AGENTS.md`, whose checklist runs it; a fixture of a mutual recursion fails it; what it finds today fixed, or listed with its reason. Split from #9 on 2026-12-11, to fit a session | done 2026-12-11: `cargo xtask stack-check` (`xtask/src/stack_check.rs`, `syn` 3), a step of CI's `test` job on Ubuntu and of `AGENTS.md`'s checklist; `--explain` prints the calls that link each cycle. Matching by name alone gave 118 cycles, one of 574 functions, nearly all false (a wrapper calling another crate's method of the same name, `std`'s `get`, `len`, `push`), so a call reaches only what its form and the types the check can tell allow: free functions by module and import, `T::f` the functions of `T`, `x.f()` the methods of `x`'s type when it is `self`, a field, a typed parameter or `let`, a declared return type, or a value of another crate; a generic value only the impls of the crate's own traits; a `std` method name on a value of unknown type nothing. A cycle passes when one of its functions calls `grow`, `exhausted` or `above`, or a helper of them (a check without arguments such as `stack_short`, or a function that runs a closure under a guard such as `value::nest`). Fixtures: a mutual recursion fails, a guard in the cycle passes, helpers, types, modules, nested functions, exceptions that go stale; removing `audit::capture`'s guard fails the check. Fixed: `Node::walk` and `walk_mut` (the review's candidates), the CLI's `truthy` (`--filter`) and `jlens test`'s `same`, the Python package's `keys::add` and `Host::keep` (an exception whose attributes raise again). Listed in `xtask/stack-check.txt` with their reasons: 21 bounded (Euclid, merge sort, the parser's cap, depth limits of 8 and 32 in `jlens-schema`, one-level forwarding), 17 false (a method of the same name of a type the check cannot tell) and `jlens-regress::*` (upstream's; its cycles are mostly the trait methods of its input types). Choices to review: the two-space separator and `path::*` prefixes of the exceptions file; `jlens-regress` listed whole; the `std` method names ignored on values of unknown type (a recursion through `clone` or `len` of such a value is not seen); a closure-taking helper that calls a guard counts as one (`nested_drop`); the walks over values in wasm32 moved to #9 |
| 9 | The same check, for the recursion no call shows | #7's check also fails on a type that holds itself (`Box<Self>`, `Vec<Self>`, through other types of its crate) whose derived `Drop`, `Clone`, `PartialEq`, `Hash` or `Serialize` recurses with no manual implementation, as `Shape`'s drop has since 0.39 #20, unless listed with its reason; and on two kinds that a check of the crate's own types cannot see, found by the review of `8e80a9a` (0.39 #39, #40): a `serde_json::Value` cloned, dropped or converted with `to_value` in the bindings outside `drop_json` and `nest`, and a variant of `Function` that `take_held` leaves to the recursive drop, the last as a test over each variant; and a recursion over values that only `stack::grow` guards, which does nothing in wasm32, where V8's stack runs out first (from the review of `b683818`, moved from #7, whose check counts `grow` as a guard). Done when a fixture of each kind fails the check, `AGENTS.md` says what it covers, and what it finds today is fixed or listed with its reason | done 2026-12-12. The check reads the impls the compiler writes as functions of its graph, named as the impl they stand for (`ast::<Node as Clone>::clone`): the drop of a type's fields and the derived `Clone`, `PartialEq`, `Hash` and `Serialize`, each calling the same method of the crate's types its fields hold (through containers and type aliases; a drop or a clone does not follow a reference, a clone not an `Rc`, a serialization not a field `serde` skips or serializes with a function of its own; a manual impl replaces the derived one). In the crates built for wasm32 a cycle that only `grow` guards fails unless listed as `wasm32: path`, which leaves the check of the other targets; in the bindings, a `serde_json::Value` cloned, `drop`ped or made by `to_value` in a function without `drop_json` or a guard. A test over each variant of `Function` says what `take_held` must move (an exhaustive match) and fails without 0.39 #39's fix. Found and fixed, each with a test on a thread of 128 KiB: compiling or dropping an expression 1,000 levels deep (overflowed from 500 levels; `Raw` and `Node` drop their children through `grow`, so `Node` implements `Drop`: a breaking change, in the migration notes), cloning its syntax tree (from 100 levels) and serializing it (`Node`'s `Serialize` grows; `Expression.ast()` in WebAssembly drops its JSON with `drop_json`), comparing and serializing a schema 1,000 shapes deep (`Shape`'s `PartialEq` by hand, its fields of shapes serialized through `grow`), and cloning an audit tree 250 levels deep; `Raw`'s unused `Clone` removed. Listed with their reasons: the derived drop of `AuditNode` (250 levels, `drop_tree` for small stacks), `Read`'s (100 levels, which 128 KiB holds in a release build only), `Raw`'s `Serialize` (`jlens ast --raw` alone), false cycles of types of the same name, 19 conversions of flat or 100-level replies, and the wasm32 walks by module (values and syntax trees at most 1,000 levels; V8's stack runs out before the 4 MiB that `exhausted` measures). The drops of `Node` and `Raw` make compiling about 6% slower on the Ryzen (1.30 to 1.39 µs on `path`, 47.8 to 51.3 µs on the shipping rule, alternated runs; leaves skipping `grow` changed nothing): #14's measure confirms it on the M1. To review: `Node` implementing `Drop` (fields taken, not moved, out of a node), `AuditNode` and `Read` left without one (callers move out of them), a derived `Debug` not checked, the `wasm32:` exceptions by module, a `serde_json::Value` dropped out of scope not seen |
| 10 | What the Java package and the C API may meet first, from the candidates | Four of the outside reviews' candidates below sit where the Java adoption runs: the C API's schema service trims every leading `$` of a variable's and a function's name (`schema.rs`), so a variable `$$x` overwrote `x`; `Options`'s cache of native options lets go of too many when misses run concurrently; Java's `Writer` checks cycles by walking its stack, `O(depth²)`, before its depth limit; and `evaluateWithAudit` throws `U1001` for an input nested more than 1,000 levels deep, refused before the evaluation, which its Javadoc does not say (it names only `IllegalArgumentException`). Done when each is reproduced first by a test that fails (JUnit, or the C API's tests), then fixed: a name loses one `$` at most, the cache lets go only of what it holds past its size, a cycle is found in constant time per level, the Javadoc names `U1001` (whether the error goes into the result stays for #4's inventory); the four leave the candidates' paragraph | done 2026-12-12. Each reproduced first: in the C API's tests and JUnit (`$$x` and `$$f` declared as `x` and `f`), JUnit (eight misses held after keeping and after counting by a hook for the tests, `Options.hold`, left 60 kept of 64; a cycle under a list 300,000 levels deep took 8.7 s). A name loses one `$` at most in every binding that took off all of them, the same mistake: the C API's and WebAssembly's language services, `jlens.json`'s declarations, `register_function` in Python, `registerFunction` in WebAssembly and `jlens functions`; Java's `LanguageService` sends each name with its `$`, as it took one off already. The cache counts under its lock and lets go while past 64. `Writer` looks through its stack up to 32 open levels, then keeps an identity set of them (none made for a shallow value). The Javadoc of each `evaluateWithAudit` names `U1001`, and the Java guide too. The hook `Options.hold`, a test-only static field read on each miss, kept by the maintainer (2026-12-12), with a comment in `keep()` saying what the test needs of its two calls |
| 11 | The choices 0.39 made alone, reviewed with the maintainer | 0.39 settled some questions without the maintainer, each told at the time: the row of a regular expression's surrogate escapes in `compatibility.md`; a warning's first line and `…`; `U1004` for WebAssembly's depth; how a `type` union is read; 256 bytes of text counted as one value of the budget; `takes_context`; an absolute `$ref` refused only for `file:`; `nan_text`; an `anyOf` with a branch that accepts anything clearing the other branches' fields; the D3150 rule widened. Done when each is kept or changed by the maintainer, a change made with a test and said in `compatibility.md` and the changelog where they record it; before #4, as some are contracts its inventory pins | done 2026-12-12: the maintainer kept every choice, the ten of 0.39 and the lists "to review" of #1, #16, #7 and #9, so nothing changed. Among them, a `type` beside a `type` (under `allOf`, beside a `$ref`) read as the types both give, and as either when they share none rather than as a schema no value meets; the first `memorySize()` on a thread converting the document, as an evaluation would; a branch of `anyOf` that may be anything leaving the other branches' fields out of completion; `U1004` for WebAssembly's depth until the deferred plan's #6 gives every source one code; `Node` implementing `Drop`; a derived `Debug` and a `serde_json::Value` dropped out of scope left to review |
| 8 | The definitions a schema's cycles keep, the same when read back | 0.39 #31's property tests found a schema whose write-back reads, the second time, as other definitions: of a cycle of `$ref`s, the load keeps as definitions the targets it meets first, so the document `to_json_schema` writes, whose cycles run through other places, keeps fewer (`a`, `b`, `c` and `#`, then `b` and `#`), the targets copied in their places; the shapes mean the same, and the third reading is the second's (the ignored test `the_definitions_of_cycles_kept_when_read_back` in `recursive.rs`, about one case in 300,000 of `a_schema_of_references_never_hangs`). Done when the load keeps the same definitions for the document it writes, or the property compares what the shapes mean (each path's shape, as deep as the definitions go), and the ignored test passes | planned |
| 13 | The leads 0.39's measure left | 0.39's x86_64 check left two leads (`docs/notes/perf-0.39.md`, #32): the Windows build's cost on the shortest evaluations against a `Document` (14 ns over 0.38.0, after 20 to 50 over 0.37.0), and why the plain x86_64 Linux wheel is so sensitive to placement with Python values (+3 to +8% in every plain run, level aligned); its measure (#31) left WebAssembly's `evaluate` up to 5% slower than 0.38.0 (names over items, `max and min`) where the native source is level, Java's `items[price > 98].id` against a `Document` +5.6% where native is −2%, and Python a twentieth of a microsecond more per call with Python values (about half of it #46's checks of a fatal exception). Done when each is told apart as work or placement (an aligned run, a bisect), and either fixed and measured, or left with its reason, in `docs/notes/perf-0.40.md`; the Windows lead on the Ryzen left idle, the others on the M1 | planned |
| 2 | A limit on what a document's conversion allocates | An optional limit, counted by the conversion before it allocates and failing with `U1001`, as the copy of the text fails with `OutOfMemoryError` rather than ending the process; its default and its cost on the conversion's path measured, from the adoption's documents of up to 50 MB | planned; waits for the adoption's measure |
| 3 | An evaluation's result kept as a `Document` | In the core, the C API and Java: a result used as the input or a variable of later evaluations with no conversion, such as an index of a record's items by key built once for many rules; measured against the index built by each rule | planned; waits for the adoption's reports |
| 4 | ADR 0015 proposed: what 1.0 will promise | Item #1 of the deferred plan below, with no change to the API: the inventory of public items and contracts, each stable, hidden or `#[non_exhaustive]`, and the gaps adopters logged (host function context, offset conversion, a diagnostic's details as data, a quick fix as data, such as `W0215`'s rewrite, the fields of an AST node that a visual builder reads, typed in `types.d.ts` or said to be hidden); the errors of `jlens-schema`, a `String` today (`JsonSchema::load`, `Uses::from_json`, 0.37 #13's `rename`), or a type of their own; whether a page that only evaluates gets a WebAssembly module without the language service, from 0.37 #14's measure; the API #1 and #2 add, and 0.39 #35's check of a regular expression; #16's overrides in JSON Schema's vocabulary, and whether the API's outputs that say `label` for a `title` (`ListedField.label`) follow them; the ADR left proposed for the maintainer | planned; waits for the adoption's reports |
| 5 | Unknown evaluation options in Wasm | `{ timeot: 100 }` fails as in Rust, Python and Java, or the difference documented; decided with #4, as failing may break a caller | planned; with #4 |
| 6 | `evaluate(null)` in Wasm | `null` as the input is JSON's null, as in jsonata-js, `evaluateJson("null")` and `new Document(null)`, not "no input" as wasm-bindgen reads an `Option` (the JS suite itself passes `null` for no input), or the difference documented; decided with #4, as the change may break a caller | planned; with #4 |
| 14 | The plan's code checked whole, and the release's measure | On the Ryzen, which need not be idle: the robustness properties with `PROPTEST_CASES=100000`, `cargo xtask differential` with 20,000 cases and the regex one, on the final code; the sizes of the JAR and of the gzipped `.wasm` against 0.39.0's (budget 760 KiB). The fuzz workflow on the final code once the maintainer has pushed it. On the M1: the performance page's tables where the plan changed the evaluation or a package, and `cargo xtask ab` against 0.39.0 with jsonata-js as the control (the other engines only where their version changed); the x86_64 check on the Ryzen only if a change to the evaluation's path went unmeasured there; how it was measured in `docs/notes/perf-0.40.md` | planned |
| 15 | Release 0.40.0 | The release checklist, with `install-action` 2.91.0 and `ovsx` 1.5.0 left by #12 if no newer version has come; the channels checked; the items still waiting for the adoption moved to the next plan; the status lines of the README and of the book's introduction brought up to date; the plan leaves the roadmap for a paragraph of the roadmap history | planned |

Candidates of the outside reviews, not planned, kept from 0.39's plan. From that of `62d38dc`: the Wasm package's lazy
reading past 16 items (`jlensItems` reads a level whole when its first item is not an object, and
a child's `toJSON` may be called twice when the level's text does not parse). From that of `13dfd9c`: the fuzz targets' throughput
(a thread and a file write per input; to measure first) and new targets; `release.yml`'s `crates`
job rerun after a partial failure, a patch release overwriting `:latest`, and `pages.yml` on any
`v*` tag; CI without `xtask site`, `--features tracing` or `jlens-regress` without its defaults; `doc-check`
without the links of `CONTRIBUTING.md`, `SECURITY.md` and `CHANGELOG.md`;
the CLI (`--ndjson` or `--filter` with `--no-input`, `check --config` without `--path`, `schema
fields` and `schema rename`, the Dockerfile's `WORKDIR`); the web editor example; the gaps between
bindings (`Document` variables in Python and Wasm, Python's `audit_spans_to_chars` and `number()`,
the C API's order of checks), left to 0.40 #4's inventory. From that of `285e0b7`: a frame kept by `cyclic`
without a closure (unmeasured), `audit::describe` and `snippet` (cosmetic), `unionReads` given
arrays (serde reads a struct from one), `jar.yml`'s `set -eu` (a failed `apk add` fails the step
anyway), and the release builds' container images by floating tag and `rustup` by `curl | sh`. From
that of `7b69a6e`, kept from 0.37: the type checker (`~>` with a transform, a host function's
declared result), the language server (code actions, its cache dropped on any `.json` change), the
CLI (`--var`, `-` for stdin, `--ndjson` flushed per line), and the Python package (a `seed` of 2^64
reported as negative, counts read as `usize`, `Self` from `typing_extensions` in the stub). From
that of `7dde824`: `jlens-regress`'s `{min,max}` checked in
`usize` (a 32-bit target compiles `/a{4294967296,4294967295}/`, which a 64-bit one refuses) and
`NamedGroups` in `O(G²)` (jlens does not call it); a closed tuple's items replacing those of an
`allOf` (fewer warnings, not false ones); `either` keeping `hidden` from a lone branch beside a
`$ref`, `uri::relative` for an `$id` with an authority and no path, and `jlens-lsp`'s
`load_schema` given a relative path and `path_of` taking `file:///C:foo` (neither met by the
CLI or the server); in Wasm, `audit_options` and `LanguageService::new` taking functions and
symbols as undefined, and `unwrap` of a `Boolean` subclass or of `Object.create(Boolean.prototype)`.
Found in 0.38 #32: `jlens-regress` asks its interrupt only at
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
of contract, for 0.40 #4); the walks over values without `stack::exhausted()` in wasm32, where
V8's stack runs out first, are #9's. From that of `8e80a9a`: `jlens-regress`'s `Regex::expand_replacement` with a group number past the limit and `ByteBitmap`'s `Debug` (upstream's code, which jlens does not call, kept as upstream's), its `Matches` under the nightly `pattern` feature (past the fusing of 0.39 #44), and a false `W0206` the review gives for an override with an `enum` and no `type`, which was not reproduced. Found in 0.39 #38: a block with
a frame of its own that gives its tuples to a path (`root.(($z := 1; a@$x.b))[%.k = 1].[$x.id]`)
makes `reads` read the whole input and list the binding `x`, though the path's next steps read
only `root.a.id` through `$x`; the result is right, the cut larger than it needs to be.

## Deferred: an API to keep, toward 1.0

After twenty releases, nothing says which parts of jlens are meant to last. `cargo
semver-checks` runs in CI, but before 1.0 it only asks for a new minor version, and
`jlens-core` exposes workspace plumbing (`stack`, `debug`, the AST's internals) next to its API.
This work decides what 1.0 will promise, breaks the API once to get there, and writes the
promise down. It takes the number of the next release when it starts. Applications built on jlens are separate projects: they use `jlens-core` as any
application does, and what they lack comes back here as general features.

**Deferred** until applications built on jlens have used it: what to keep stable is decided
from what they needed, missed or worked around, not guessed beforehand. They have now, and #1
starts as 0.40 #4; the rest waits for the ADR.

| # | Deliverable | Definition of done | Status |
|---|---|---|---|
| 1 | ADR 0015, what 1.0 promises: what is stable, hidden or `#[non_exhaustive]`, below | The ADR accepted, with the list of changes that #2 to #4 make | proposed in 0.40 #4 |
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
