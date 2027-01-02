# AGENTS.md

Guidance for coding agents working in this repository. Humans: see [CONTRIBUTING.md](CONTRIBUTING.md).

jlens is a JSONata 2.3 engine in Rust, ported from jsonata-js 2.2.2 and following 2.3.3.

## Map

| Path | What lives there |
|---|---|
| `crates/jlens-regress` | jlens's own fork of `regress` 0.12.0 with interruptible matches (ADR 0009, 0020); upstream fixes are ported one commit at a time, never rebased; keep the diff to upstream small, mark changes `jlens-regress` |
| `crates/jlens-wasm` | wasm-bindgen bindings; `src/source.rs` reads `evaluate`'s input object (a JavaScript helper per level); `src/types.d.ts` holds the hand-written TypeScript declarations; `tests/` holds the JS suite (`suite.mjs`), shared by Node.js, the browsers and the shell of Safari's engine; its own rules are in `crates/jlens-wasm/AGENTS.md` |
| `crates/jlens-python` | the Python package `jlens` (ADR 0014), PyO3 bindings built by maturin; its Rust code is not unit-tested by `cargo test`; its own rules are in `crates/jlens-python/AGENTS.md` |
| `crates/jlens-capi` | the C API under the Java package (ADR 0021), not published; its own rules are in `crates/jlens-capi/AGENTS.md` |
| `crates/jlens-java` | the Java package (ADR 0021), not a Cargo crate (the workspace excludes it): a Maven project in `java/` over `jlens-capi`, built with its Maven Wrapper; `cargo xtask java` builds the C API and runs its JUnit suite; its own rules are in `crates/jlens-java/AGENTS.md` |
| `tests/jsonata-suite` | the vendored official suite (do not edit by hand; `cargo xtask update-suite` replaces it and applies `SUITE_EDITS`) |
| `docs/src` | the book; `language/functions.md` and `language/errors.md` are generated |
| `benches/` | the benchmark workload; `benches/compare` compares jlens with other engines; its README says how to run each |
| `editors/vscode` | the VS Code extension (ADR 0013; outside the Cargo workspace); its grammar test tokenizes the suite and the book; its own rules are in `editors/vscode/AGENTS.md` |
| `fuzz/` | cargo-fuzz targets (nightly, Linux; outside the workspace), their bodies in `src/targets.rs`; corpora seeded by `cargo xtask fuzz-seed`, run weekly by `.github/workflows/fuzz.yml`; `cargo xtask fuzz-replay` reruns saved inputs on any platform |

## Before you finish a change

Run what your change touches; CI runs all of it:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets            # CI sets RUSTFLAGS=-D warnings
cargo +1.88 check --workspace --all-targets       # the minimum Rust version, tests included
cargo test --workspace                            # unit, snapshot, guide and property tests, conformance baseline
cargo test -p jlens-regress --features utf16 --lib --test tests --test interrupt   # and --doc, after touching jlens-regress's UTF-16 searches, which jlens does not build
cargo xtask gen-docs --check                      # after changing the function catalog or error messages
cargo xtask stack-check                           # after adding or changing a recursion (--explain shows a cycle's calls)
cargo xtask doc-check                             # after touching docs/ or behaviour the book shows
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps   # after touching doc comments
cargo semver-checks -p jlens-core -p jlens-schema -p jlens-lsp   # after changing a public item: a break raises the minor version (CONTRIBUTING.md)
cargo clippy -p jlens-wasm --target wasm32-unknown-unknown
cargo xtask wasm-test                             # after touching jlens-wasm or anything it exposes
maturin develop && python -m pytest tests        # in crates/jlens-python, after touching it or anything it exposes
cargo xtask java                                  # after touching jlens-java, jlens-capi or anything they expose
```

`cargo xtask wasm-test`'s requirements, and the rules for changing the Wasm API, are in
`crates/jlens-wasm/AGENTS.md`.

## Rules

- **Behave like jsonata-js 2.3.3.** When unsure, run the expression in jsonata-js
  (`benches/compare` has it installed after `npm install`) and match it.
  - Deliberate differences must be documented in `docs/src/language/compatibility.md`, each row
    with examples in `tests/conformance/compatibility.txt`, which `cargo xtask doc-check` runs in
    jlens and `node benches/compare/doc-examples.mjs` in jsonata-js.
  - If a difference affects the suite, it must also be recorded in
    `tests/conformance/overrides.json`, with a `reason`.
- **Weigh compatibility against precision, correctness and performance.** They are goals of
  the project too. Before copying a jsonata-js behaviour, ask what it costs:
  - Copying favours compatibility when the cost stays in unusual input or error paths, and users
    may rely on getting the same answer from both engines.
  - Diverging favours jlens when copying would lose precision (an exact result replaced by
    JavaScript's rounding), give a result that is wrong by the JSONata documentation or exposes
    a JavaScript internal (a leaked flag), or slow down a common path. Measure with `cargo xtask ab`
    when a change touches one, and with its `--mode schema` when it touches a schema's load.
  - Record the decision and its reason in `compatibility.md`, both when jlens differs and when
    it reproduces a jsonata-js bug on purpose. A divergence the differential tests can meet
    also needs a narrow rule in `xtask/src/differential.rs`.
- **The conformance baseline only grows.** A case in `tests/conformance/baseline.txt` that starts
  failing is a regression. After fixing cases, run `cargo xtask conformance --update-baseline`.
- **Errors use JSONata codes** (`S0xxx`, `T`, `D`), defined in `error.rs`.
  - Size limits use `U1001` with a `message`; the step limit uses `U1006` (ADR 0018).
  - Warnings use `W` codes.
  - Never match on messages in code or tests; match on codes.
- **Never panic or overflow the stack on user input.**
  - Recursive code over syntax trees or values goes through `jlens_core::stack::grow`, and so do
    the drop of a type that holds itself and its `Clone`, `PartialEq`, `Hash`, `Serialize` and
    `Deserialize`, by manual impls; its `Debug` shows its JSON (`json.rs`), as `{:#?}` passes each
    text through every level that holds it. In the crates built for wasm32 `grow` stops nothing:
    `exhausted`, `short_at` or `drop_held` stops the recursion, one that cannot fail too, whose
    call then fails by `Entry::ran_short`. None is bounded by what was walked before it, not even a walk
    by the parser's: the engine may have optimized the one and not yet the other. `exhausted` tells by
    the module's stack, of which `grow` takes some for each level; a walk over values, which goes
    through `value::nest`, tells by its number (0.41 #30).
  - In the libraries (not the CLI and the language server), a `serde_json::Value` may be 1,000
    levels deep: use `jlens_core::{clone_json, drop_json, format_json, deserialize_json}`, also to
    drop one that a `match` arm or a `let … else` refuses, and `parse_json` to read one from text,
    where `serde_json` stops at 127. The values a schema keeps are read by `jlens-schema`'s `kept`
    module alone, which refuses more than 64 levels.
  - `cargo xtask stack-check` (CI) checks both. An exception goes in `xtask/stack-check.txt`, with
    why it is bounded or false. The head of `xtask/src/stack_check.rs` says what the check cannot
    see: review that, and run what takes a deep value on threads of 128 and 256 KiB
    (`on_small_stacks` in `jlens-core`'s `robustness.rs`): on the first the evaluation moves to a
    stack of its own, on the second it stays on the thread's.
  - The parser caps nesting at 1,000 levels.
  - New features need cases in the property tests (`crates/*/tests/robustness.rs`). Run them
    longer with `PROPTEST_CASES=100000`.
- **Evaluations never mutate their input.** A `Document` is shared between evaluations; only
  freshly built values may be modified, as the transform operator does on its `$clone` copy.
- **Offsets:**
  - Rust APIs use byte offsets.
  - Error `position` is a UTF-16 offset, as in jsonata-js.
  - The Wasm package converts every offset to UTF-16, in both directions (`convert.rs`).
- **No tracer, no cost.** Keep tracing hooks off the untraced hot path in `eval.rs`; see
  ADR 0004.
- **Twice the input, about twice the work**, in evaluations, loads and the language service. Do not
  look for each of many among all those found before it: in `jlens-schema` use `values.rs`,
  `Gathered`, `Places` or a set of its own, made only where there are many. Join what many branches
  say at once, and read a definition once however many places refer to it (`Once`). A form that
  could grow faster goes into `benches/growth.json`: those under `schemas` are counted by a unit
  test of `jlens-schema`, and those under `reads`, of what an expression reads, by one of
  `jlens-core`, by calls of `counted::looked` where a list is searched, and `cargo xtask growth
  [--schema .]` gives the times.
- **`unsafe` is forbidden** (workspace lint `unsafe_code = "forbid"`), but for one exception the
  maintainer decided, which `jlens-capi`'s `tests/no_unsafe.rs` checks: the C API's
  `#[unsafe(no_mangle)]` (ADR 0021). The lint does not apply to `jlens-regress`,
  whose upstream code keeps its `unsafe` blocks behind `cfg!` checks: jlens builds it with
  `prohibit-unsafe`, so that none of them runs (ADR 0009). `missing_docs` warns, which CI turns
  into an error: document every public item.
- **Documentation is part of the change.**
  - JSONata examples in the book are `jsonata-example` blocks, which `doc-check` runs. Their
    format is documented in `xtask/src/docs.rs`.
  - Rust snippets in the crate guide live in `crates/jlens-core/tests/guide.rs`, between
    `ANCHOR` comments.
  - Python snippets in the Python guide are scripts in `crates/jlens-python/tests/guide/`,
    included whole or between `ANCHOR` comments.
  - The `jlens` commands that the book and the READMEs show are run by
    `crates/jlens-cli/tests/guide.rs`, whose head tells the format: after `$ jlens …` in a `text`
    block comes what it prints, with `…` for what is left out. The files that they read are in
    `docs/examples/<the page's path>`.
  - Never edit the generated pages by hand: run `cargo xtask gen-docs`.
  - Significant design decisions get an ADR in `docs/src/adr/`.
  - The performance page and the roadmap are for readers: the performance page holds the current
    tables and what a user needs, and how a change was measured goes to `docs/notes/perf-X.Y.md`;
    the roadmap holds the open plans, one row per item (what it delivers, when it is done, its
    state), and a finished plan becomes a paragraph of `roadmap-history.md`.
- **Snapshots** (`insta`): review every changed `.snap` file. Update them with
  `INSTA_UPDATE=always cargo test -p <crate>`, then read the diff.
- **All project artifacts are in English**: code, comments, docs and commit messages.

## Gotchas

- On the maintainer's Windows machine, `python` is not on PATH; use `uv run python`. Git Bash
  rewrites some paths; prefer the dedicated tools or PowerShell when that bites.
- Floating point: in examples, round results that would print as `206.70000000000002`.

## Releasing

Follow the checklist in [CONTRIBUTING.md](CONTRIBUTING.md#releasing). Pushing a `v*` tag runs
`.github/workflows/release.yml`, which publishes to crates.io, npm, PyPI, ghcr.io, the VS Code
Marketplace and Open VSX, and uploads a deployment to Maven Central that the maintainer publishes.
That is irreversible: never create or push a tag, or run `cargo publish` / `npm publish`, without
the maintainer's explicit confirmation.
