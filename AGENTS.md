# AGENTS.md

Guidance for coding agents working in this repository. Humans: see [CONTRIBUTING.md](CONTRIBUTING.md).

jlens is a JSONata 2.3 engine in Rust, ported from jsonata-js 2.2.2 and following 2.3.3.

## Map

| Path | What lives there |
|---|---|
| `crates/jlens-regress` | jlens's own fork of `regress` 0.12.0 with interruptible matches (ADR 0009, 0020); upstream fixes are ported one commit at a time, never rebased; keep the diff to upstream small, mark changes `jlens-regress` |
| `crates/jlens-wasm` | wasm-bindgen bindings; `src/source.rs` reads `evaluate`'s input object (a JavaScript helper per level); `src/types.d.ts` holds the hand-written TypeScript declarations; `tests/` holds the JS suite (`suite.mjs`), shared by Node and the browser; its own rules are in `crates/jlens-wasm/AGENTS.md` |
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
cargo test --workspace                            # unit, snapshot, guide and property tests, conformance baseline
cargo test -p jlens-regress --features utf16 --lib --test tests --test interrupt   # and --doc, after touching jlens-regress's UTF-16 searches, which jlens does not build
cargo xtask gen-docs --check                      # after changing the function catalog or error messages
cargo xtask stack-check                           # after adding or changing a recursion (--explain shows a cycle's calls)
cargo xtask doc-check                             # after touching docs/ or behaviour the book shows
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps   # after touching doc comments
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
  - Deliberate differences must be documented in `docs/src/language/compatibility.md`.
  - If a difference affects the suite, it must also be recorded in
    `tests/conformance/overrides.json`, with a `reason`.
- **Weigh compatibility against precision, correctness and performance.** They are goals of
  the project too. Before copying a jsonata-js behaviour, ask what it costs:
  - Copying favours compatibility when the cost stays in unusual input or error paths, and users
    may rely on getting the same answer from both engines.
  - Diverging favours jlens when copying would lose precision (an exact result replaced by
    JavaScript's rounding), give a result that is wrong by the JSONata documentation or exposes
    a JavaScript internal (a leaked flag), or slow down a common path. Measure with `cargo xtask ab`
    when a change touches one.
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
  - Recursive code over syntax trees or values goes through `jlens_core::stack::{grow,
    exhausted}`. `cargo xtask stack-check` (CI) fails on a cycle of calls in `crates/` that no
    function of it guards (calling `grow`, `exhausted` or `above`, or a helper such as
    `value::nest`), unless `xtask/stack-check.txt` lists it with why it is bounded or false. It
    also fails on the drop of a type that holds itself and on its derived `Clone`, `PartialEq`,
    `Hash`, `Serialize` or `Deserialize`, when no manual impl guards them; in the crates built for
    wasm32, on a cycle only `grow` guards (it does nothing there: `exhausted` or `above` stops it);
    and in the libraries (not the CLI and the language server), on a `serde_json::Value`, which may
    be 1,000 levels deep, cloned, compared, `drop`ped, written as text, made by `json!` or
    `to_value`, or read by `from_value`, by a function or by a derived impl: use
    `jlens_core::{clone_json, drop_json, format_json, deserialize_json}`, or list it with what bounds
    the value; and on one a function owns that a `match` arm leaves unbound (`Some(_)`) or a
    `let … else` refuses with no `drop_json`. The values a schema keeps are read by
    `jlens-schema`'s `kept` module alone, which refuses more than 64 levels. It
    matches calls and types by name and by the types it can tell, so it does not see calls
    through closures or function pointers held in values, trait objects it cannot type, macros
    whose arguments are not expressions, a standard-library method name (`len`, `clone`) on a
    value of unknown type, a derived `Debug`, a `serde_json::Value` dropped where it goes out of
    scope (`?` included), or test code: review those, and run what takes a deep value on threads of
    128 and 256 KiB (`on_small_stacks` in `jlens-core`'s `robustness.rs`): on the first the
    evaluation moves to a stack of its own, on the second it stays on the thread's.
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
- **`unsafe` is forbidden** (workspace lint `unsafe_code = "forbid"`), but for two exceptions
  the maintainer decided, which `jlens-capi`'s `tests/no_unsafe.rs` checks: the C API's
  `#[unsafe(no_mangle)]`, and the one call that reads mimalloc's counters in the C API's and the
  Python package's `allocator` modules (ADR 0021). The lint does not apply to `jlens-regress`,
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
