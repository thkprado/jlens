# AGENTS.md — jlens-wasm

Guidance for working in the Wasm package. The repository-wide rules are in the root
[AGENTS.md](../../AGENTS.md).

## Testing

`cargo xtask wasm-test` needs:
- `wasm-bindgen-cli`, at exactly the version in `Cargo.lock`;
- Node.js 22+ (the package runs in 20 too, whose V8 makes larger frames: the suite's cases on the
  engine's stack fail there);
- a Chromium-based browser for the browser half (`JLENS_BROWSER`).

## Rules

- **Wasm API changes** need four updates:
  - the Rust bindings;
  - `src/types.d.ts` (the classes are declared there with `skip_typescript`);
  - `tests/suite.mjs` and `tests/types.ts`;
  - `docs/src/guides/wasm.md`.
- `jlens.global.js` (the classic script, `.wasm` embedded) is rewritten from the generated module
  by `xtask/src/wasm_global.rs`; a new export reaches its global with no change, and
  `src/global.d.ts` declares that global from the module's types.

## Gotchas

- A new `wasm-bindgen` may generate a module that `wasm_global.rs` does not recognise: the build
  fails, naming the line. Teach it the new shape; never loosen it to pass what it cannot check.
  The same goes for `refuse_other_than_strings` (`xtask/src/wasm.rs`), which has the generated
  module throw a `TypeError` for a value that is no string where Rust takes a `&str` or `String`,
  and for `refuse_freed`, which has it throw one for an object that was freed.
- An exception that crosses Rust skips its destructors: what was borrowed stays borrowed. Every
  JavaScript function that may throw is imported with `catch`, V8's stack running out included, and
  what must end whatever happens (the functions passed to a host function) ends in a JavaScript
  `finally` (`src/engine.rs`).
- How much of the engine's stack a call takes is not the same anywhere (`jlens_core::stack`): V8's
  frames are a fifth larger on ARM64, SpiderMonkey's and JavaScriptCore's are others still, a Web Worker
  has a fraction of a page's stack, and each compiler of an engine has its own frames. CI runs the
  suite's cases on the stack (`engine's stack` in the name) on x86-64 alone, in Node.js, in a thread of it
  as small as a worker, and in Chrome or Edge. After changing a recursion, or `Level`, `PER_BYTE` or the
  looks, run them by hand on ARM64, in Firefox and in Safari, in a page and in a worker. Two of them
  (0.40 #53 and #70) fail in Safari's worker, whose 400 KiB have no room for what they nest: with `D1011`
  there, never with the engine's own error.
- JavaScriptCore's largest frames are its baseline compiler's, which a page runs in for a moment only,
  each function at another: its own shell on macOS (`jsc`, in the framework's `Helpers`) runs all in it with
  `--useOMGJIT=false --thresholdForBBQOptimizeAfterWarmUp=0 --thresholdForBBQOptimizeSoon=0`, and
  with `--maxPerThreadStackUsage=534528` has a worker's stack.
- In such a case, JavaScript that nests must do something after the call: JavaScriptCore drops the
  frame of a call in tail position. And a native function called with many arguments tells nothing
  of the stack in SpiderMonkey, which keeps them elsewhere.
- `wasm-opt` comes from the installed binaryen, or from npm `binaryen` through `npx`.
  Without either, the package is about 45% larger.
- The browser tests run Chrome or Edge with `--headless=new --dump-dom` and virtual time
  (`--virtual-time-budget`), which does not always advance during synchronous work: a check that
  waits for wall-clock time (a timeout) can hang the page. Keep such checks out of the browser
  runner (`env.virtualTime` in `tests/suite.mjs`). Each run is bounded and retried once, and a
  page that never finishes prints its last console lines (the case that hung).
- Virtual time does not wait for work off the main thread either, such as the compile in `init()`:
  with nothing else pending, the page can be dumped first, still `running` (the runner then retries
  it once). A page that waits on such work keeps a load pending until it settles, as
  `tests/file.html` does, or as the web editor's check does by fetching `?hold`, which the test
  server answers late: between two loads virtual time passes, so many quick ones use it up.
