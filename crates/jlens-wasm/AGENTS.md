# AGENTS.md — jlens-wasm

Guidance for working in the Wasm package. The repository-wide rules are in the root
[AGENTS.md](../../AGENTS.md).

## Testing

`cargo xtask wasm-test` needs:
- `wasm-bindgen-cli`, at exactly the version in `Cargo.lock`;
- Node.js 22+ (the package runs in 20 too, whose V8 makes larger frames: the suite's cases on the
  engine's stack fail there), and its `npx`, which takes from npm the TypeScript that checks
  `tests/types.ts` against the package's declarations (`--no-types` leaves that out);
- a Chromium-based browser (`JLENS_BROWSER`) and Firefox (`JLENS_FIREFOX`): one that is missing is
  left out, unless `--require-browser`.

What runs `tests/suite.mjs`, all in CI:

| Where | By | What |
|---|---|---|
| Node.js, x86-64 and ARM64 | `node.test.mjs`, `global.test.mjs` | the module; `jlens.global.js` |
| Chrome or Edge, and Firefox | `browser.js` (`browser.html`), which `xtask/src/browser.rs` opens | the module and `jlens.global.js`, in a page and in a worker |
| JavaScriptCore's shell, macOS | `safari.test.mjs`, which runs `shell.mjs` in it | the module: the cases on the engine's stack in its baseline compiler, with the stack of a page and of a worker, and in its interpreter, with a worker's; and the others |

A page posts to the server that served it (`xtask/src/serve.rs`) the name of each case before it runs,
and then the result; a browser that says nothing for two minutes is ended, and the case named.

## Rules

- **Wasm API changes** need four updates:
  - the Rust bindings;
  - `src/types.d.ts` (the classes are declared there with `skip_typescript`);
  - `tests/suite.mjs` and `tests/types.ts`;
  - `docs/src/guides/wasm.md`.
- **A call that reads what the application gives it enters first**, by `Scope::enter`, `Scope::aside`,
  `convert::aside` or one of `convert.rs`'s readers of data: a getter or a `toJSON` may make the same call
  again, without end. `suite.mjs` tries each that there is, and fails for one that it does not know
  (0.41.1 #2).
- **An object that the application may let go of without `free()`** tells about how much it held as it is
  dropped (`jlens_core::memory::let_go`), or the module's memory grows several times as large.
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
  has a fraction of a page's stack, and each compiler of an engine has its own frames. After changing a
  recursion, or `Level`, `WALK`, `PER_BYTE` or the looks, run `safari.test.mjs` on Apple silicon too,
  whose frames CI does not see, and a page and a worker of Safari's by hand.
- A case may run on any of those stacks: `engineStack().kib` tells its size, and `pageStack()` whether it
  is about a page's. What does not fit in a worker's fails with `D1011` (`U1001` from the parser), never
  with the engine's own error; the case says which it takes.
- JavaScriptCore's largest frames are its baseline compiler's, which a page runs in for a moment only,
  each function at another: its own shell on macOS (`jsc`, in the framework's `Helpers`) runs all in it with
  `--useOMGJIT=false --thresholdForBBQOptimizeAfterWarmUp=0 --thresholdForBBQOptimizeSoon=0`, and
  with `--maxPerThreadStackUsage=534528` has a worker's stack. In the engine of macOS 15, which CI has,
  the interpreter's are the largest (`--useBBQJIT=false --useOMGJIT=false`), and that compiler's a third
  of today's. WebKitGTK's builds of `jsc` run either on Linux, as `JLENS_JSC`: 2.48 is of macOS 15's time.
- A walk may overflow while it alone runs in that compiler, after a parser already optimized found room for
  the tree (0.41 #30). `--omgAllowlist=<file>`, with all four `--thresholdFor{BBQ,OMG}Optimize{AfterWarmUp,Soon}=0`,
  optimizes only the functions whose indices the file lists, a line each, less the number of the imported ones
  (`--bbqAllowlist`, for the interpreter): list the parser's, call each function with 120 to 700 KiB left
  (`engineStack`), and list those that overflow too, until none does.
- In such a case, JavaScript that nests must do something after the call: JavaScriptCore drops the
  frame of a call in tail position. And a native function called with many arguments tells nothing
  of the stack in SpiderMonkey, which keeps them elsewhere.
- `wasm-opt` comes from the installed binaryen, or from npm `binaryen` through `npx`.
  Without either, the package is about 45% larger.
- The browsers run in real time, a page of each at once, on a machine that may be busy: a case that
  measures time allows for it, or puts a clock of its own in `performance.now`, which the module and its
  JavaScript helpers both read.
- A browser starts with a new profile and no extensions: those that the system installs open pages of
  theirs in it.
