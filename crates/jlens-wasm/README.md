# jlens-wasm

[JSONata](https://jsonata.org/) for the browser, compiled from Rust to WebAssembly. It
evaluates expressions, **explains** how a result was reached, and gives editors completion,
diagnostics and hover driven by a JSON Schema inferred from sample documents.

This is an ES module for browsers (`--target web`). It also runs in Node.js 20+ and Deno if you
pass the `.wasm` bytes to `init`. `jlens.global.js` is the same package as one classic script,
with the `.wasm` embedded, for a page opened from disk or a bundler that cannot resolve the
`.wasm`: it sets the global `jlens` (`<script src="jlens.global.js">`, or
`import "jlens-wasm/global"`), and `await jlens.init()` needs no argument.

Try it in the [web editor](https://thkprado.github.io/jlens/editor/), which is built on this
package, and read the [jlens book](https://thkprado.github.io/jlens/) for the language and the API.

```js
import init, { Expression } from "jlens-wasm";

await init(); // fetches jlens_bg.wasm next to jlens.js

const expr = new Expression("$sum(items[type = $kind].(price * qty))");
expr.evaluate({ items: [{ type: "a", price: 2.5, qty: 4 }] }, { kind: "a" }); // 10
```

## API

| Export | Purpose |
|---|---|
| `init(options?)` | Loads the WebAssembly module; call (and await) it once before anything else |
| `new Expression(source)` | Compiles an expression; throws a `JlensError` on syntax errors |
| `expr.evaluate(input?, bindings?, options?)` | Evaluates against a JSON-compatible value; `undefined` when the result is undefined |
| `expr.evaluateJson(json?, bindings?, options?)` | The same with JSON text in and out |
| `new Document(input)`, `Document.fromJson(text)` | A document converted once, for `expr.evaluateDocument(doc, bindings?, options?)` |
| `expr.evaluateWithAudit(input?, bindings?, options?)` | Result, audit tree and explanation; errors are reported, not thrown |
| `expr.ast()` | The processed syntax tree |
| `parseRecover(source)` | Partial syntax tree and every diagnostic, without throwing |
| `inferSchema(samples, overrides?)` | A JSON Schema (2020-12) inferred from sample documents |
| `missingOverridePaths(samples, overrides)` | The override paths the samples lack, with the path each most likely meant |
| `new LanguageService({ schema, variables, … })` | `complete`, `diagnostics`, `hover` and `signatureHelp` for an editor |
| `functions()` | The built-in function catalog |
| `version()` | The jlens version |

`options` takes `timeout` (milliseconds), `maxSteps`, a limit that is the same on every machine,
`maxDepth`, `maxStringLength`, `maxArrayLength`, `maxResultSize`, `maxBacktrackStack`, `now` and
`seed`; for `evaluateWithAudit` also `level` (`"off"`, `"decisions"`, `"full"`) and `limits`. Errors
are `Error` objects named `JlensError` with the JSONata error `code`, plus `position`, `start`, `end`,
`token` and `value` when known.

All offsets, in both directions, are UTF-16 code units, like JavaScript string indexes.

The full guide is the
[WebAssembly chapter](https://thkprado.github.io/jlens/guides/wasm.html) of the
[jlens book](https://thkprado.github.io/jlens/).

## License

MIT. The code and documentation ported or adapted from JSONata are also under the MIT license;
see `LICENSE`.
