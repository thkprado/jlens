# WebAssembly (browser)

`jlens-wasm` compiles jlens to WebAssembly as an **ES module for browsers**. It covers what the
Rust crates do:
- evaluation;
- audit trees and explanations;
- schema inference;
- the language service (completion, diagnostics, hover, signature help) for editors.

It also runs in Node.js 20+ and Deno, provided `init` is given the `.wasm` bytes. A
[classic script with the `.wasm` embedded](#one-file-jlensglobaljs) serves a page opened from
disk, and anything that cannot resolve the `.wasm` file.

```js
import init, { Expression } from "jlens-wasm";

await init();

const expr = new Expression("$sum(items[type = $kind].(price * qty))");
expr.evaluate({ items: [{ type: "a", price: 2.5, qty: 4 }] }, { kind: "a" }); // 10
```

## Building the package

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version <the wasm-bindgen version in Cargo.lock> --locked
cargo xtask wasm            # release build into crates/jlens-wasm/pkg
cargo xtask wasm --dev      # unoptimized, with Rust panics reported on the console
```

`cargo xtask wasm` does five things:
1. It compiles the crate with the `wasm-release` profile, which optimizes for size
   and speed (`opt-level = "s"`), with link-time optimization. It builds the `cdylib` alone
   (`cargo rustc --crate-type cdylib`), since Cargo leaves the profile's `lto` out of a
   `cargo build` of a crate that is an `rlib` too.
2. It generates the JavaScript glue and the TypeScript declarations with `wasm-bindgen --target web`.
3. It runs `wasm-opt -Os` from [binaryen](https://github.com/WebAssembly/binaryen): the installed one, or the
   npm package through `npx`. Without either, the module is about 45% larger.
4. It writes [`jlens.global.js`](#one-file-jlensglobaljs), the same package as one classic script.
5. It writes `package.json`.

The `wasm-bindgen` CLI must be the exact version in `Cargo.lock`, and the task checks this.

| File | Contents |
|---|---|
| `jlens.js` | The ES module |
| `jlens.d.ts` | TypeScript declarations |
| `jlens_bg.wasm` | The WebAssembly module: about 2.0 MiB, 835 KiB gzipped |
| `jlens.global.js` | The package as one classic script, the module embedded: about 2.8 MiB, 1,170 KiB gzipped |
| `jlens.global.d.ts` | TypeScript declarations of its global, `jlens` |
| `package.json` | npm metadata: `"type": "module"`, `exports`, `types` |

A size budget for the gzipped module is enforced in `xtask/src/wasm.rs`.

## Loading the module

Call `init()` once, and await it, before using anything else. By default it fetches
`jlens_bg.wasm` from next to `jlens.js`:

```html
<script type="module">
  import init, { Expression } from "./pkg/jlens.js";
  await init();
</script>
```

Bundlers that understand `new URL(..., import.meta.url)` handle this as is. Vite, webpack 5,
Rollup and esbuild all do (esbuild with a loader for `.wasm`). Otherwise, pass the module's URL
or its bytes:

```js
// Vite: get the URL of the asset.
import wasmUrl from "jlens-wasm/jlens_bg.wasm?url";
await init({ module_or_path: wasmUrl });

// Node.js or Deno: pass the bytes.
import { readFile } from "node:fs/promises";
await init({ module_or_path: await readFile(new URL("./pkg/jlens_bg.wasm", import.meta.url)) });
```

`initSync({ module })` instantiates synchronously from bytes or a `WebAssembly.Module`. This is
useful in workers.

## One file: `jlens.global.js`

A page opened from disk, at a `file://` address, can neither import a module nor fetch, so it
cannot load `jlens.js`. `jlens.global.js` is the same package as one classic script, with
`jlens_bg.wasm` embedded in base64. It sets one global, `jlens`, which holds the exports of
`jlens.js`, with `init` for its default export. With no argument, `init()` and `initSync()`
instantiate the embedded module:

```html
<script src="jlens.global.js"></script>
<script>
  jlens.init().then(() => {
    const expr = new jlens.Expression("$sum(items.(price * qty))");
    console.log(expr.evaluate({ items: [{ price: 2.5, qty: 4 }] })); // 10
  });
</script>
```

It also serves what cannot resolve the `.wasm` file: a classic worker loads it with
`importScripts("jlens.global.js")`, and a module, a module worker or a bundler with
`import "jlens-wasm/global"`, which runs the script and sets the global. In TypeScript, that
import declares it too; a classic script references it with
`/// <reference types="jlens-wasm/global" />`.

Its cost is size: the `.wasm` in base64 is a third larger, about 2.8 MiB, and 1,170 KiB gzipped
against 835 KiB for `jlens_bg.wasm`, as base64 compresses less well
([serving the module](#serving-the-module) compares them). A page that loads it pays for the
whole module even if it never calls `init`, and the npm package unpacks to 5.2 MB, of which the
script takes 2.9 MB. Starting is no slower: in Node.js 22, reading
the script and `init()` take about 19 ms, and the module with its bytes about 26 ms. `jlens.js`
does not change, nor what importing it loads. Each loads a module of its own, so a page that
loads both has two instances, with classes that do not mix.

`cargo xtask wasm` writes it from the module that `wasm-bindgen` generates, putting each of its
JavaScript snippets in a function of its own. It changes only what it recognises in the output
of the `wasm-bindgen` version in `Cargo.lock`, and the build fails on anything else. The Node.js
and browser tests run the whole suite against it, in a classic worker too, and open a page from
`file://` that loads it with one `<script>`.

## Serving the module

### Content-Security-Policy

A Content-Security-Policy decides whether a page may compile WebAssembly, as it decides for
`eval`. A page whose policy has a `script-src` directive, or only a `default-src`, needs
`'wasm-unsafe-eval'` in its `script-src`:

```text
Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval'
```

`'wasm-unsafe-eval'` allows compiling WebAssembly and nothing else: `eval` and `new Function`
stay forbidden, and jlens uses neither. `'unsafe-eval'` would allow the module too, but those as
well. Without either, `init()` rejects with a `WebAssembly.CompileError`, from `jlens.js` and
`jlens.global.js` alike. In Edge, as in the other Chromium browsers, it reads:

```text
CompileError: WebAssembly.instantiateStreaming(): Compiling or instantiating WebAssembly module violates the following Content Security policy directive because 'unsafe-eval' is not an allowed source of script in the following Content Security Policy directive: "default-src 'self'".
```

and in Firefox `call to WebAssembly.instantiateStreaming() blocked by CSP`, with
`WebAssembly.instantiate()` in both when it comes from `jlens.global.js`. The message names
`'unsafe-eval'`, but `'wasm-unsafe-eval'` is the narrower fix.

`jlens.js` also fetches `jlens_bg.wasm`, so the policy's `connect-src`, or its `default-src`,
must allow the module's origin. Otherwise `init()` rejects with a `TypeError` before compiling
anything: `Failed to fetch` in Edge, `NetworkError when attempting to fetch
resource.` in Firefox. `jlens.global.js` fetches nothing.

These were tried with the policies above sent as headers, in Edge 158 and Firefox 160.

### Size

| What the page loads | Size | gzip | brotli |
|---|---|---|---|
| `jlens.js` and `jlens_bg.wasm` | 47 KiB + 2.0 MiB | 10 + 835 KiB | 8 + 627 KiB |
| `jlens.global.js` | 2.8 MiB | 1,170 KiB | 838 KiB |

The sizes of 0.41, brotli at its highest quality, 11. To serve the module small:

- **Compress `jlens_bg.wasm` with brotli**, sent with `Content-Encoding: br`: a quarter smaller
  than with gzip. A server that compresses as it sends often uses a lower quality (at 5, the
  module is 719 KiB); compressing the file once when deploying, at quality 11, and serving that
  copy keeps the smaller size.
- **Send it with `Content-Type: application/wasm`.** `init()` then compiles the module with
  `WebAssembly.instantiateStreaming`, while it downloads. With any other type, it warns on the
  console and compiles only once the whole module has arrived.
- **Load `jlens.js` with the `.wasm` beside it, not `jlens.global.js`**, wherever the page can
  load a module. The module in base64 compresses worse, a third more with brotli, and it is
  decoded and compiled only once the whole script has arrived. `jlens.global.js` is for what
  cannot fetch the `.wasm`: a page opened from disk, a classic worker.

## Evaluating expressions

```js
const expr = new Expression(source);         // compile once (throws JlensError on syntax errors)
expr.evaluate(input, bindings, options);     // evaluate many times
expr.evaluateJson(jsonText, bindings);       // JSON text in, JSON text out
expr.free();                                 // release it: the garbage collector does so late, if at all
```

- **`input`** can be any JSON-compatible value. `undefined`, or no argument, means there is no
  input document, so `$` is undefined. Values are read as `JSON.stringify` reads them. As a
  result, `Date` objects become strings, `undefined` fields and functions (but for one with a
  `toJSON`) are dropped, and a boxed
  primitive (`new Number(42)`) is its value, one of another realm (a frame, `node:vm`) too. See
  [how the input is read](#how-the-input-is-read).
- **`bindings`** is an object of variables and functions: `{limit: 10}` makes `$limit`
  available, and a function becomes a [host function](#host-functions). A variable, like a
  host function's result, is read through `JSON.stringify` as the input is: arrays and objects
  nested up to 1,000 levels, and a lone surrogate as U+FFFD.
- **`options`** sets the [limits](#limits-and-memory) (`timeout`, `maxDepth`, `maxSteps`,
  `maxStringLength`, `maxArrayLength`, `maxResultSize`, `maxBacktrackStack`), and the clock and seed that make an
  evaluation reproducible: `now` fixes `$now()` and `$millis()` (milliseconds since the epoch,
  a `Date` or an ISO 8601 timestamp, within 8.64e15 ms of 1970 as a JavaScript date), and `seed` fixes `$random()` and `$shuffle()`. The
  options are read from the object, unlike the input: each once, as a property, so a getter
  or an inherited option works, and `toJSON` is not called. `undefined` and `null` mean the
  default, for one option and for all of them; a number must be finite, so `NaN` or `Infinity` throws a `TypeError`, as an invalid
  `Date` does.
- **The result** is a plain value, or `undefined` when the expression evaluates to undefined.
  Numbers are the same as in jsonata-js. An object of the result is a JavaScript object, so its
  integer-like keys come first, as in jsonata-js. Inside the expression, an object it builds
  keeps its keys in insertion order, which `$keys`, `$string`, `$each` and `$spread` show, and
  so does the text `evaluateJson` returns
  ([compatibility](../language/compatibility.md#evaluation)).

`evaluateJson` takes the input as JSON text and returns the result as JSON text, with no JavaScript
object for either. While it parses, it skips the fields the expression does not
[read](#the-fields-an-expression-reads), checking them as JSON syntax only. It is seldom the faster
way, even for a document that you have as text, such as a `fetch` response body: `JSON.parse` is
quick, and `evaluate` then reads only what the expression reaches. In Node.js on an Apple M1, over
100,000 items in 6.6 MB of text, `$sum(rows.price)` takes 37 ms with `evaluateJson` and 34 with
`JSON.parse` and `evaluate`, and `rows[5].name` 36 and 19. It is faster where the expression reads
whole items of a long array: `rows[qty = 3]` over 50,000 takes 34 ms, and 48.

### How the input is read

`evaluate` reads its input during the evaluation, one object or array at a time, when the
expression first reaches it ([ADR 0010](../adr/0010-lazy-input.md)). A path such as
`customer.name` reads two small objects, however large the rest of the document is. An object or
array of more than 16 values is read whole, with everything it holds, through `JSON.stringify`,
which is faster than reading its values one by one. An index into an array, such as
`items[0]` or `items[$i]`, reads the items it picks alone, however long the array is.

Two consequences follow:

- **Errors appear when their part is read.** A cycle, a `BigInt`, or a `toJSON` method that
  throws makes `JSON.stringify` throw. `evaluate` throws the same exception, but only when the
  expression reads the object or array that holds it: an expression that never reaches it
  succeeds. A function given to a host function throws that exception too. An array or object
  nested more than 1,000 levels deep fails with `U1004` when it is read, as in Python and the C
  API.
- **The input must not change during the evaluation.** A [host function](#host-functions) that
  modifies the input object can change what the rest of the evaluation reads. Copy the input
  first if a function must modify it.

`evaluateJson` converts the fields the expression reads first; `evaluateWithAudit` and
`Document` convert their whole input first.

### Reusing a document

`evaluate` reads the parts of the input that the expression reaches, on every call. For an
expression that reads most of a document of a few dozen kilobytes, that costs hundreds of
microseconds, often more than the evaluation itself. To evaluate several expressions against
one document (a set of rules, say), convert it once:

```js
import { Document } from "jlens-wasm";

const doc = new Document(input);              // or Document.fromJson(text)
const results = rules.map((rule) => rule.evaluateDocument(doc, bindings));
doc.free();
```

A `Document` given where a value is expected, as the input of `evaluate` or in the bindings,
reads as its contents: its `toJSON()` returns them as a JavaScript value, which
`JSON.stringify` calls too. Evaluations never modify a document. [Performance](../architecture/performance.md) has
measurements.

With explicit resource management, `using expr = new Expression(...)` frees the expression at
the end of the block.

### Host functions

JavaScript functions, in the bindings or registered on an expression, are called from the
expression like built-in functions:

```js
const expr = new Expression("$shipping($sum(items.weight), region)");
expr.evaluate(order, { shipping: (weight, region) => weight * rates[region] });

// As in jsonata-js: available to every evaluation, with an optional signature.
expr.registerFunction("shipping", (weight, region) => weight * rates[region], "<ns:n>");
```

- **Arguments** are new JavaScript values, those that JSON has, and the result passes through
  JSON, like the input. `undefined` stands for undefined, and a function argument arrives as a
  JavaScript function that calls it ([below](#functions-as-arguments)).
- **A signature** (`registerFunction`'s third argument) checks the arguments before each call,
  with the errors of the built-in functions (`T0410`, `T0412`). A parameter with `-` receives the
  context value when the argument is missing: `<n-:n>` makes `price.$double()` work.
- **`registerFunction` takes effect from the next evaluation**: a function may register another
  during one, which keeps the functions it started with. Anything but a function throws a
  `TypeError`.
- **The expression keeps a registered function** for as long as it lives, and with it what the function
  refers to. One that refers to the expression itself, as by the `this` of an object that holds both,
  keeps the garbage collector from ever freeing it: [call `free()`](#limits-and-memory), or give the
  function in the bindings, which are kept during the call alone.
- **`this` is `undefined`.** Use a signature with `-` to receive the context value.
- **The function's `length`** tells higher-order functions how many arguments to pass: `$map`
  passes the index only to functions with two parameters or more.
- **An exception** thrown by the function is rethrown by `evaluate` as is. Its `position` and
  `token` are set to the call when it has none. `evaluateWithAudit` reports it with its `code`,
  or its `name`, and its `message`.
- **Asynchronous functions are not supported.** A function that returns a promise, or any
  object or function with a `then` method, fails with `U1002`. Fetch what the expression needs
  before evaluating it.
- **Precedence:** a function in the bindings replaces a registered function of the same name,
  and both replace a built-in function.

**The arguments are converted at each call**, into new JavaScript values, a list bound to a
variable (`$prefixes`) as well as one the expression builds. A large constant argument pays that
at every call: in Node.js on an Apple M1, a list of 3,737 prefixes takes about 0.14 ms a call to
convert, so testing 1,410 codes against it through a host function takes 200 ms before it compares
any. Written in JSONata, with the list bound once, the whole test takes 8 ms:

```js
const known = new Expression("items[$substring(code, 0, 8) in $prefixes].code");
known.evaluate(batch, { prefixes });
```

A host function that holds the list itself, rather than receiving it, avoids the conversion too.

The [Rust crate guide](crate.md#host-functions) describes the same model.

### Functions as arguments

A host function can call a JSONata function it receives, such as a fallback or a step to retry:
a lambda, a built-in function, a partial application, a chain or another host function.

```js
const retry = (step, times) => {
  for (let i = 1; ; i++) {
    try {
      return step(i);
    } catch (e) {
      if (i >= times) throw e;
    }
  }
};
new Expression("$retry(function($i) { $lookup(sku, $i) }, 3)").evaluate(order, { retry, lookup });
```

- **The call is part of the evaluation**, as when `$map` calls its function. The context value
  is `null`, and a lambda keeps the variables of its definition. The call counts as a level of
  depth, so a recursion through a host function ends with `D1011`; it checks the timeout; its
  result is limited by `maxResultSize`.
- **It is synchronous**: it returns the result, where jsonata-js returns a promise. Code written
  for jsonata-js with `await step(i)` keeps working.
- **Arguments pass through JSON, and the result has the values of JSON.** A sequence comes back as
  an array or a single value; a JavaScript function among the arguments becomes `undefined`, and a
  function result comes back as `undefined`.
- **Its `length` is 0** and its `arity` property is the number of parameters, as in jsonata-js.
- **Errors are thrown** as a `JlensError` with their codes, or as the exception a host function
  threw. The host function can catch them, or let them through, which ends the evaluation with
  that error, the same object. One that has no place, as that of a function called with arguments
  that its signature refuses, gets the place of the host function's call. One thrown again later
  is the error it was while it is among the last eight, and an exception of the host function's
  own after that.
- **It is valid until the host function returns** or throws. Called later, from a promise or a
  timer, it throws `U1005`.

## Errors

Errors are `Error` objects named `JlensError`. They carry the JSONata error fields; every offset is
in UTF-16 code units, like JavaScript string indexes:

```js
try {
  new Expression("Account.Order[0;]");
} catch (err) {
  if (err.name !== "JlensError") throw err;
  err.code;      // "S0202"
  err.message;   // 'Expected "]", got ";"'
  err.position;  // 16: where it was detected, as in jsonata-js
  err.start;     // 15: the offending source range
  err.end;       // 16
  err.token;     // ";"
}
```

Evaluation errors carry `value` too, when there is one (for `T2001`, the value that is not a
number), and when the JavaScript engine can hold it: the package converts it through its JSON
text, which a string of 90 MB of `\u0000` makes longer than V8's longest string. A result, an
argument of a host function or the result of a JSONata function given to one that cannot be
converted so throws the engine's exception (a `RangeError` in a browser). Invalid arguments, such
as bindings that are not an object, malformed JSON for `evaluateJson`, or anything but a string
where a text is expected (`new Expression(123)`, a `new String("a")` too), throw a `TypeError`
instead. The [error reference](../language/errors.md) lists
every code.

## The fields an expression reads

`reads()` tells which fields of its input and of each binding an expression may read, without
evaluating it ([ADR 0016](../adr/0016-fields-read.md)): an application can fetch only those from
a database, or know which rules depend on a field. `unionReads` combines the answers of several
expressions.

```js
const expr = new Expression("$sum(items[type = $kind].(price * quantity)) * $rate(country)");
expr.reads({ rate: (country) => rates[country] });
// {input: {country: true, items: {price: true, quantity: true, type: true}},
//  bindings: {kind: true, rate: true}}

unionReads([expr.reads({ rate }), new Expression("customer.name").reads()]);
// {input: {country: true, customer: {name: true}, items: {...}}, bindings: {...}}
```

- **The answer is an upper bound.** `true` reads the value whole; an object reads only the
  fields it lists, of an object, or of each item of an array; an empty object needs the value
  but none of its fields, as `$count` does. On its input and bindings cut down that way, an
  expression gives the same result, or fails with the same error code. Where the analysis cannot
  follow a value, under `*` or `**`, in a constructed object or in the result, it reads the
  value whole.
- **Pass the bindings** the expression will be evaluated with. A JavaScript function cannot
  read the context of its call (`this` is `undefined`), so a call to one in the bindings, or
  registered on the expression, reads only its arguments, and the context a `-` parameter may
  take. Those are then all the functions there are: any other variable is a value, wherever the
  expression puts it. Without the bindings, a call to a function the analysis does not know may read
  its context, the whole input at the top of an expression, and so may a call of a function of the
  expression's that may reach one: `($by := {'net': $net}; ($by.net)(price))`. `evaluateJson` knows
  the bindings, and skips the fields that `reads(bindings)` leaves out.
- **`everyBinding: true`** says the expression may read any binding whole, as `$eval` can: keep
  them all.
- **A binding named after a built-in function** shadows it during the evaluation, but the
  analysis takes the name as the built-in's: such an application cannot cut its input by it.
  `evaluateJson` checks this itself, and then parses the input whole.
- **A name the expression binds itself may be among the bindings**, as a read of it may come
  before it is bound: with no orders, the path of `orders.items@$o{$o.id: $count($)}` ends before
  the step that binds `$o`, and its group runs once, for no item, with the variable `o` of the
  bindings. `locals` lists such names: labels, and variables assigned in a branch, or after a
  function that reads them. An application that has no variable of that name can ignore it.

`Document.fromJson(text, read)` parses JSON text cut by a `Read`, the `input` of `reads()` or
of `unionReads()`. It skips the fields the `Read` leaves out, which on a wide document is several
times faster ([Performance](../architecture/performance.md)), and the document serves each
expression that went into the union as the whole one would:

```js
const rules = sources.map((source) => new Expression(source));
const { input } = unionReads(rules.map((rule) => rule.reads(bindings)));
const doc = Document.fromJson(text, input);
const results = rules.map((rule) => rule.evaluateDocument(doc, bindings));
```

The fields skipped are checked as JSON syntax only: a number too large for a float, which a full
parse rejects, passes there.

`unionRead` unites `Read`s of one value: what an application keeps of a document that is the
input of some expressions and a binding of others:

```js
const big = new Expression("total > 100");
const gold = new Expression("$order.customer.tier = 'gold'");
unionRead([big.reads().input, gold.reads().bindings.order]);
// {customer: {tier: true}, total: true}
```

## The functions an expression names

An application that lets its users write expressions may allow only some built-in functions.
`builtins()` gives those an expression names, without the `$`, sorted, and its reads the
variables it takes from the application: their bindings, without the `locals`, which
[are its own](#the-fields-an-expression-reads). An expression that names others can be refused
before it runs.

```js
const allowed = new Set(["round", "sum", "string"]);
const variables = new Set(["rate"]);

// The names an expression may not use, and those it does not bind.
function refused(text) {
  const expr = new Expression(text);
  const { bindings, locals = [] } = expr.reads();
  return [
    ...expr.builtins().filter((name) => !allowed.has(name)),
    ...Object.keys(bindings).filter((name) => !variables.has(name) && !locals.includes(name)),
  ];
}
refused("($f := $millis; $round($sum(items.price) * $rate, 2) & $f())"); // ["millis"]
// `$o` is the expression's own, though a path with no orders ends before it is bound.
refused("orders.items@$o{$o.id: $sum($o.price)}"); // []
refused("(orders.items@$o.sku; $o.id)");           // ["o"]

// `$eval` evaluates a string, which may name any built-in: an application that allows it
// refuses them at evaluation too, with a host function in each one's place.
const replaced = {};
for (const { name } of functions()) {
  if (!allowed.has(name) && name !== "eval" && name !== "clone") {
    replaced[name] = () => { throw new Error(`$${name} is not allowed`); };
  }
}
new Expression("$eval('$now()')").evaluate(null, replaced); // throws a JlensError, code "D3121"
```

The check suits an application that gives only the variables its users may name. One that gives
others too, or host functions they may not call, refuses those names wherever the bindings of the
reads have them, among the `locals` too: with no orders, `orders.items@$secret{"k": $secret}` reads
the application's `$secret`.

A name counts wherever it is a variable, called or not (`$map(xs, $string)` names `string`), and
where a variable of the expression's, or a binding, of the same name takes the built-in's place.
`$eval` evaluates a string, whose names are known only then: an expression that names `eval` may
call any built-in, which only a function of its name in the bindings refuses there, as above; the
error of a function the string calls comes back with code `D3121`, as every error of the
string's does. `$clone` stays, as every transform copies with it. The
[Rust guide](crate.md#the-functions-an-expression-names) says more.

## Explaining results

`evaluateWithAudit` evaluates and records how the result was reached; see the
[audit guide](audit.md). Evaluation errors are reported in the result, not thrown:

```js
const expr = new Expression('/** @label "Big order" */ $sum(items.(price * qty)) > $limit');
const { result, error, audit, explanation, explanationText } = expr.evaluateWithAudit(
  { items: [{ price: 2.5, qty: 4 }, { price: 1, qty: 3 }] },
  { limit: 20 },
  { level: "decisions", limits: { maxNodes: 1000 } },
);
result;           // false
explanationText;  // 'result: false\n✘ Big order — $sum(items.(price * qty)) > $limit → false (13 > 20)'
audit.root;       // { kind: "binary", op: ">", label: "Big order", operands: [13, 20], outcome: "false", ... }
```

The options are those of `evaluate`, plus two more:
- `level` is `"off"`, `"decisions"` (the default) or `"full"`.
- `limits` sets the capture limits: `maxItems`, `maxString`, `maxDepth`, `maxRejected`,
  `maxNodes`, `maxSource` and `maxCaptured`.

An audit is given whole: where its JSON text would take more than 512 MiB, the longest string of V8, it
throws a `JlensError` with `U1001`. That takes a `maxResultSize` larger than the default.

`explanation.lines` holds structured lines (`depth`, `passed`, `text`, `message`, `node`) for
rendering in a user interface. Audit node spans are UTF-16 offsets, so a viewer can highlight
a node's source in the editor. The [web editor](#the-web-editor-example) example does this.

## Tooling

`parseRecover(source)` throws no syntax error. It returns the partial syntax tree and every diagnostic:

```js
parseRecover("Account.Order[0;].");
// { ast: {...}, diagnostics: [{ severity: "error", code: "S0202", message: ..., span: {start: 15, end: 16} }] }
```

`expr.ast()` returns the processed tree of a compiled expression, and `functions()` returns the
catalog of built-in functions. Spans are UTF-16 offsets throughout.

### Schemas

`inferSchema(samples, overrides?)` infers a JSON Schema 2020-12 from sample documents. The
[schema guide](schema.md) describes what it records and the `overrides` format, a fragment of
JSON Schema for each path:

```js
const schema = inferSchema([doc1, doc2], {
  "items[].type": { description: "Product category", enum: ["apparel", "electronic", "toy"] },
  "items[].internalCode": { "x-jlens-hidden": true },
});
```

An override with another key throws a `TypeError`, and one with the names of before 0.40
(`label`, `hidden`, `domain`) names the keyword that replaced them (`title`, `x-jlens-hidden`,
`x-jlens-domain`). A path takes at most 64 steps, and a sample may nest 1,000 levels, as the input
of `evaluate`: the schema describes the first 64, those a `LanguageService` reads.

What the functions of this section and the options of the language service take is data, read as
`JSON.stringify` reads it, with one difference: a function or a symbol, which has no JSON form and
would be left out without a word, throws a `TypeError` that names its place, at any level
(`overrides.a.enum[1] is a function or a symbol, …`). The samples alone are read as the input of
`evaluate` is, without them. `null` is as `undefined` for an argument or an option that may be left
out.

The result is an ordinary JSON Schema object. Store it, edit it by hand, or pass it to
`LanguageService`.

An override path the samples lack declares a new field, which is what a misspelt path does too.
`missingOverridePaths(samples, overrides)` lists those paths, each with the existing path it most
likely meant, so that an editor can warn about them:

```js
missingOverridePaths([order], { "items.type": { enum: ["apparel"] }, "customer.vip": {} });
// [{ path: "customer.vip" }, { path: "items.type", suggestion: "items[].type" }]
```

### The language service

```js
const service = new LanguageService({ schema, variables: { limit: { type: "number" } } });

const text = "items[type = 'a'].p";
service.complete(text, text.length);
// { range: {start: 18, end: 19},
//   items: [{ label: "price", kind: "field", detail: "integer", documentation: "Examples: `1`", insertText: "price" }] }

service.diagnostics("customer.Login");
// [{ severity: "warning", code: "W0201", span: {start: 9, end: 14},
//    message: 'Field "Login" is not in the schema; did you mean `login`?' }]

service.hover("customer.login", 10);
// { range: {start: 9, end: 14}, contents: '`login`: string\n\nExamples: `"1"`' }

service.signatureHelp("$substring(name, ", 17);
// { name: "$substring", signature: "<s-nn?:s>", params: ["$str", "$start", "$length"], activeParam: 1, ... }
```

Offsets are UTF-16 code units, as JavaScript counts a string, and numbers that are whole and from
0; an offset past the end of the text is its end, `text.length`. Any other offset (`-1`, `1.5`,
`NaN`, `null`, `"3"`) throws a `TypeError`.

The constructor takes one object of options, each optional:

| Option | What it gives |
|---|---|
| `schema` | The JSON Schema of the input documents. Without one, functions and variables are still completed |
| `variables` | The variables the expressions are evaluated with: its keys are their names, with or without `$`, and its values are schemas, or `null` when the shape is unknown |
| `functions` | The host functions, as `{name, signature, params, summary}` objects, of which `name` alone is required. They are completed first, and hover and signature help show them |
| `sources` | The documents that the `$ref`s of the schemas lead to, [below](#a-schema-in-several-documents) |
| `resultType`, `contextPath` | What the expressions are, [below](#the-type-of-the-result-and-the-context) |

```js
new LanguageService({
  schema,
  functions: [
    { name: "shipping", signature: "<ns:n>", params: ["weight", "region"], summary: "Shipping cost" },
  ],
});
```

Create a new service when an option changes. Construction is cheap.

An option the constructor does not have throws a `TypeError`, a misspelt one included. So does
a call in the form before 0.35, whose arguments were positional, the schema first: a schema is
not taken for the options, and neither is a second argument.

Completion items are ranked best first, and `insertText` replaces `range`. Field names that are
not plain identifiers come quoted with backquotes. `kind` is `field`, `variable`, `function`,
`keyword`, `operator` or `value`: a value of the enumeration of the left-hand side of `=`, `!=` or
`in`, inserted as a JSONata literal. Inside a string literal, `range` covers the whole literal,
quotes included, and only values are suggested; open the list after `=` and on a quote to
offer them while typing. `documentation` and hover `contents` are Markdown.

A field with an [open domain](schema.md#open-domains) (`x-jlens-domain`, in the schema or
the overrides) takes values only the application can fetch. Where its values are completed,
`complete` also returns a `valueRequest`; fetch the values, then write each with `valueLiteral`:

```js
const schema = inferSchema([order], { "customer.login": { "x-jlens-domain": "customers" } });
const service = new LanguageService({ schema });
const text = "customer.login = 'al";
const { range, items, valueRequest } = service.complete(text, text.length);
// valueRequest: { domain: "customers", path: "customer.login", prefix: "al",
//                 range: {start: 17, end: 20}, quote: "'", conditions: [], inArray: false,
//                 listed: [] }
const logins = await fetchCustomers(valueRequest.prefix);   // the application's own source
const options = logins.map((login) => valueLiteral(login, valueRequest.quote)); // "'alice'"
```

`range` is the same as the completions' range, in UTF-16 units. `valueLiteral(value, quote?)`
writes a string in `quote` (`"` by default) when it can, and other values as JSON.

`conditions` lists the fields fixed to literals beside the value, for a domain whose values
depend on another one; `inArray` says whether the value is an element of `in [...]`, where
several may be inserted, and `listed` holds the literals already in that array, not to offer
again ([schema guide](schema.md#open-domains)):

```js
// A schema whose items[].categories[].subgroup has a domain
const text = "items[categories[group = 'Electronics' and subgroup in ['TVs', '";
const { valueRequest } = service.complete(text, text.length);
// valueRequest.conditions: [{ path: "items[].categories[].group", values: ["Electronics"] }]
// valueRequest.inArray: true
// valueRequest.listed: ["TVs"]
```

#### CodeMirror 6

CodeMirror positions are UTF-16 offsets, like jlens offsets, so no conversion is needed.
`examples/web-editor/jlens-codemirror.js` in the repository
is a self-contained module to copy. It provides highlighting, completion, linting, hover and
signature help, and takes an asynchronous source for the values of open domains
(`jlensExtensions(getService, signatureElement, { values })`). The core of it is:

```js
autocompletion({
  override: [(context) => {
    const { range, items } = service.complete(context.state.doc.toString(), context.pos);
    return {
      from: range.start, to: range.end, filter: false,
      options: items.map((i) => ({ label: i.label, detail: i.detail, apply: i.insertText })),
    };
  }],
}),
linter((view) =>
  service.diagnostics(view.state.doc.toString()).map((d) => ({
    from: d.span.start, to: d.span.end, severity: d.severity, message: d.message,
  })),
),
```

#### Monaco

Monaco works with line and column positions; convert with the model:

```js
monaco.languages.registerCompletionItemProvider("jsonata", {
  triggerCharacters: [".", "[", "$", "=", '"', "'"],
  provideCompletionItems(model, position) {
    const { range, items } = service.complete(model.getValue(), model.getOffsetAt(position));
    const start = model.getPositionAt(range.start);
    const end = model.getPositionAt(range.end);
    return {
      suggestions: items.map((i) => ({
        label: i.label,
        insertText: i.insertText,
        detail: i.detail,
        documentation: i.documentation && { value: i.documentation },
        kind: monaco.languages.CompletionItemKind.Field, // map i.kind as needed
        range: new monaco.Range(start.lineNumber, start.column, end.lineNumber, end.column),
      })),
    };
  },
});
// Diagnostics: monaco.editor.setModelMarkers(model, "jlens", ...) with the same conversion.
```

### A schema in several documents

A `$ref` may lead to another document. jlens never fetches one: the application gives each
document with its URI, as the `sources` of `LanguageService` (the
[schema guide](schema.md#a-schema-in-several-documents)):

```js
const sources = {
  uri: "https://example.com/schemas/order.json",   // of the schema, when it has no $id
  documents: { "https://example.com/schemas/common.json": common },
};
const service = new LanguageService({ schema: order, sources });

const report = schemaReport(order, sources);
// { unresolved: [{ place: "https://example.com/schemas/order.json#/properties/carrier",
//                  reference: "carrier.json",
//                  uri: "https://example.com/schemas/carrier.json",
//                  document: "https://example.com/schemas/carrier.json" }] }
// {} when every $ref was followed; `unread` lists the keywords not read, as
// [{ place: "#/properties/code", keyword: "type" }] for a type that names no JSON type,
// and `openTuples` the tuples that any item may follow, as [{ place: "#/properties/point" }];
// `simplified` the schemas whose repeated parts passed the load's budget, left out
```

A `$ref` that is not followed does not fail the service: its place is unknown, and nothing is
completed or warned about under it. `schemaReport` lists those `$ref`s, each with the
`document` to add to `documents`; an application that can fetch them does, and makes the
service again. A keyword the load does not read leaves its place unknown too, and `unread`
lists it (the [schema guide](schema.md#the-keywords-jlens-reads) lists the keywords). A tuple
that says nothing of the items after it is read, and `openTuples` lists it: its items are
checked only at a literal index inside it, which may be less than the schema's author meant.
A schema whose nested parts repeat past the load's budget is read with those copies left out,
and `simplified` lists it (the [schema guide](schema.md#the-keywords-jlens-reads) says which
shapes).
The documents serve the schemas of the variables too; `uri` is that of the
input's schema alone. Both throw a `TypeError` for sources that are not in this form.

### The type of the result, and the context

Two options of `LanguageService` say what the expressions are, besides what their schemas
say: `resultType`, the type their result must have, and `contextPath`, the path whose items
they are evaluated against, as the body of `items.( … )` (the
[schema guide](schema.md#the-type-of-the-result)). They are those of `jlens.json` in an editor:

```js
const conditions = new LanguageService({ schema, resultType: "boolean" });
conditions.diagnostics('$contains(customer.name, "VIP")');
// [{ severity: "warning", code: "W0214", span: {start: 10, end: 18},
//    message: "The result may be undefined, not a boolean, because of customer" }]

const lines = new LanguageService({ schema, resultType: ["number"], contextPath: "items[]" });
lines.diagnostics("%.customer.login & ': ' & code");   // W0212: a string, never a number

conditions.resultType('$contains(customer.name, "VIP")');
// { types: ["boolean"], undefined: {start: 10, end: 18}, sequence: null, check: "maybe" }
```

`resultType` is a type's name or an array of them, and `number` accepts an integer. The method
`resultType` gives what the typing knows of the result: the types it may have (`null` where they are not
known, as without a schema or with a syntax error), and the spans, in UTF-16 units, of the
operands that may make it undefined or several values. `check` compares it with the option:
`always`, `never`, `maybe` or `unknown`, absent when the service expects no type. Options not
in this form throw a `TypeError`, and so does a `contextPath` that is not written as a path
(`items..price`).

### What an expression uses of its schema

An application that stores expressions written against a schema that changes keeps, beside each
one, what it uses of the schema, and compares it when a new version arrives (the
[schema guide](schema.md#what-an-expression-uses-of-its-schema) describes both answers):

```js
const expression = new Expression('$sum(items[type = "book"].price)');
const uses = new LanguageService({ schema }).uses(expression.reads());
// { input: { "$": { types: ["object"] },
//            "items": { types: ["array"], required: true },
//            "items[]": { types: ["object"] },
//            "items[].price": { whole: true, types: ["number"], required: false },
//            "items[].type": { whole: true, types: ["string"], enum: ["book", "toy"],
//                              closed: true, required: true } },
//   bindings: {} }
const kept = JSON.stringify(uses);

// Later, with the new version of the schema:
const changes = usesChanges(JSON.parse(kept), new LanguageService({ schema: newSchema }).uses(expression.reads()));
// { input: { changed: { "items[].price": { types: { old: ["number"], new: ["integer", "string"] } } } } }
// {} when nothing the expression uses changed
```

`uses` takes [the fields the expression reads](#the-fields-an-expression-reads), so that the
application chooses them: `expression.reads(bindings)` knows that the JavaScript functions of
the bindings do not read their context, where `reads()` alone takes the input as read whole by
a function it does not know. `usesChanges` needs no service and no schema. Both throw a
`TypeError` for an argument that is not in the form `reads()` or `uses()` returns. What an answer
over a schema that says the same in very many places leaves out is in `omitted`
([how large an answer may be](schema.md#how-large-an-answer-may-be)).

### The fields of a schema

An editor that offers its own list of attributes, or an application that matches the fields of
two versions of a schema, takes them from `fields()` rather than walking the schema (the
[schema guide](schema.md#the-fields-of-a-schema) says what each holds):

```js
const service = new LanguageService({ schema: {
  type: "object",
  required: ["status"],
  properties: {
    status: { type: "string", title: "Status", enum: ["open", "closed"], "x-attribute-id": "A17" },
    lines: { type: "array", items: { type: "object", properties: {
      sku: { type: "string", "x-jlens-domain": "products" } } } },
    internal: { type: "string", "x-jlens-hidden": true },
  },
} });
service.fields();
// [ { path: "$", typeSummary: "object", types: ["object"] },
//   { path: "lines", typeSummary: "array<object>", types: ["array"], required: false },
//   { path: "lines[]", typeSummary: "object", types: ["object"] },
//   { path: "lines[].sku", typeSummary: "string", types: ["string"], required: false,
//     domain: "products" },
//   { path: "status", typeSummary: "string", types: ["string"], required: true, label: "Status",
//     enum: ["open", "closed"], closed: true, extensions: { "x-attribute-id": "A17" } } ]
```

Each path is written as `uses` writes it, and they come in its order; a hidden field is left
out, with what is under it. `someValues` is `true` where the entry tells of [some of the
values](schema.md#what-some-of-the-values-have) only. `extensions` holds the field's own `x-`
keywords as written, which jlens does not read, such as a key the application gives each field.

### Fields renamed by a new version

When a new version of a schema renames fields, `rename()` rewrites an expression written against
the old one, given a table of paths, each old path to its new one (the [schema
guide](schema.md#fields-renamed-by-a-new-version) says what it renames and why it may not be
sure). A table built from the two versions' `fields()`, matched by a key of the application's in
`extensions`, fits:

```js
const before = new LanguageService({ schema: oldSchema });
const after = new LanguageService({ schema: newSchema });
const key = (field) => field.extensions?.["x-attribute-id"];
const newPaths = new Map(after.fields().filter(key).map((field) => [key(field), field.path]));
const renames = Object.fromEntries(before.fields()
  .filter((field) => newPaths.has(key(field)))
  .map((field) => [field.path, newPaths.get(key(field))]));
const renamed = before.rename("status = 'open' and $sum(lines.(qty * price)) > 100", renames);
// { text: "status = 'open' and $sum(items.(quantity * price)) > 100",
//   edits: [ { span: { start: 25, end: 30 }, text: "items" },
//            { span: { start: 32, end: 35 }, text: "quantity" } ],
//   unsure: [] }

// What the rewritten expression reads and the new version does not have:
const { input = {} } = after.uses(new Expression(renamed.text).reads());
const missed = Object.keys(input).filter((path) => input[path].unknown);
// []
```

**Do not leave the last step out.** `fields()` does not list every place of a field: one under a
definition that refers to itself is listed once, and one in an object that the schema describes without
naming it (`additionalProperties`) is not. There `rename` leaves the old name in the text, with `unsure`
empty, and `missed` has its path, such as `sub[].name`: give it an entry in `renames`, and rename again.
The schema guide tells [what else the table may miss](schema.md#places-that-the-table-misses).

Spans are in UTF-16 code units. `unsure` lists the places it leaves as written, each with its
`span`, `path` and `reason` (`whole`, `string`, `mixed` or `lost`). A text that does not compile
throws its error, and a table that is not one of renames a `TypeError`.

## Limits and memory

| Limit | Default | Error |
|---|---|---|
| Evaluation depth (`maxDepth`) | 500 | `D1011` |
| Evaluation time (`timeout`, milliseconds) | none | `D1012` |
| Evaluation steps (`maxSteps`) | none | `U1006` |
| Length of a string built (`maxStringLength`, bytes of UTF-8) | 256 MiB | `U1001` |
| Items of an array built (`maxArrayLength`) | 16,777,216 | `U1001` |
| Size of the result as JSON text (`maxResultSize`, bytes) | 256 MiB | `U1001` |
| Entries of a regular expression's backtrack stack (`maxBacktrackStack`) | 7,864,320 | `U1001` |
| Expression nesting | 1,000 levels | `U1001` |
| Nesting of arrays and objects in a value that is returned, compared, serialized or searched by `**` | 1,000 levels | `U1001` |
| Nesting of arrays and objects in the input `evaluate` reads | 1,000 levels | `U1004` |
| Items of an array in the input `evaluate` reads | 67,108,864 | `U1004` |

The size of the result counts a value each time it appears, as the JSON text does, and also
limits the arguments passed to a host function. It counts an escaped character
as one byte, where the text may take six (`"\u0000"`), so `evaluateJson` also fails with `U1001` for a text of more
than 512 MiB, the longest string of V8, whatever `maxResultSize` says. Wasm evaluations are synchronous, so
there is no cancellation: use `timeout` or `maxSteps`.

A sparse array holds almost nothing in JavaScript, whatever its `length`, but each of its items is a
`null` for the expression, as `JSON.stringify` writes it, and takes memory once read. So an array
of the input has a limit of its own.

A timeout reads the clock, so the same evaluation can pass natively and fail in WebAssembly,
which is slower, or pass on one machine and fail on another. It counts from when the input's own
`toJSON`, if it has one, has returned. It does not stop a function of yours while it runs, nor a getter
or a `toJSON` that the read of the input calls: the evaluation stops when that returns. An array of the
input stops being read between two of its items, a few items later at most. What one item holds is read
in one piece, though, and so are the fields of an object of more than 16 that the expression takes
whole, and all that a `new Document(value)`, the bindings and `evaluateWithAudit`'s input hold.
`maxSteps` does not depend on the machine: each node evaluated is a
step, and so is each function a built-in or a host function calls back, each 1,024 steps of compiling or
matching a regular expression, and each 1,024 values a walk over arrays and objects visits. The same
expression, input and options take the same steps in every browser, in Node.js and natively, and fail with
`U1006` once the budget is spent; the error's `value` is the limit. The header of an audit
reports the steps an evaluation took (`audit.header.steps`), to set a budget from. For the same
outcome on every platform, set `maxDepth` too, since its default differs natively. See
[ADR 0018](../adr/0018-step-limit.md). In a browser, an evaluation can also run in a Web Worker, and
terminating the worker stops it; the web editor does this.

The depth limit is lower than on native targets (50,000). WebAssembly runs on the JavaScript
engine's stack, which it shares with the JavaScript that called jlens: about 1 MiB in Node.js and in a
page of Chrome or Edge, 2 MiB in one of Firefox, 5 MiB in one of Safari, and less in a browser's Web
Worker (500 KiB, 1 MiB and 400 KiB). An evaluation that goes deep asks the engine whether there is room
for more, and fails with `D1011` when there is not, whatever `maxDepth` says; the expression and the
module stay usable. So do rules that evaluate one another through host functions without end, a
function passed to a host function that calls it back without end, and a call that a getter or a
`toJSON` of what it is given makes again without end, `reads()` for one. Of the last, a call that takes
data, such as `new Document(value)`, tells it in the message of a `TypeError`, as of any value that
cannot be converted. What does not evaluate asks too: where little of the stack is left, an expression
nested hundreds of levels deep may fail to compile (`U1001`, whose message tells the stack from the limit
of 1,000 levels), and what nests as deep may fail to be analysed, read or written (`D1011`): by
`evaluateJson()`, `ast()` and `reads()`, a document's `toJSON()` and `memorySize()`, an audit,
`inferSchema()` and the load of a schema.
A regular expression asks for what its deepest nesting takes, however many groups and classes it has
side by side: 1 MiB has room for one of 250 groups one within another but where little of it is left.

How deep an evaluation fits depends on the shape of the recursion, on the engine and on which of its
compilers has compiled the module: V8's optimizing compiler (TurboFan), which recompiles what runs
often, makes larger frames than its first (Liftoff). With `maxDepth` raised,
`$f := function($n) { $n <= 0 ? 0 : … }` ends with `D1011` past this many calls once the module has
run for a while:

| The recursive function's body | Node.js, Chrome, Edge | in a worker of Chrome's | Firefox | in its worker | Safari | in its worker |
|---|---:|---:|---:|---:|---:|---:|
| `{'a': 1} ~> \|$\|{'b': $f($n - 1)}\|` (transform) | 244 | 117 | 543 | 287 | 1,000 | 70 |
| `[$n, $n]^($f($n - 1))` (order-by) | 340 | 162 | 805 | 428 | 1,475 | 98 |
| `{'a': $f($n - 1)}`, `[$n]{'k': $f($n - 1)}` (group) | 364 | 175 | 900 | 479 | 1,000 | 102 |
| `[$n][$f($n - 1)]` (filter) | 385 | 185 | 879 | 469 | 1,588 | 107 |
| `[$f($n - 1)]` | 439 | 212 | 1,038 | 554 | 1,842 | 124 |
| `$f($n - 1) + 1` | 441 | 212 | 1,039 | 553 | 1,841 | 124 |
| `$sum($f($n - 1))` | 802 | 383 | 1,816 | 970 | 3,440 | 228 |

They are an x86-64 PC's figures but for Safari's, which are a Mac's. The two of 1,000 are not the stack's: a value
nests as many levels at most (`U1001`). On ARM64, Node.js and Chrome hold up to a fifth fewer; audited, an
evaluation holds up to a sixth fewer.

The default `maxDepth` of 500 ends the first of these at 123 calls, the last at 495 and the others at 165, in
every one of them but two. In a worker of Chrome's, the stack ends a few of them sooner, the transform at 117
and `$sum` at 383. In a worker of Safari's it ends them all sooner, as the table says, and the first evaluations
of the module, which Safari interprets, sooner still: the transform at 20 calls. A recursion that does not fit there
fits in the page, or as a tail call, which takes none of the stack
([the evaluator chapter](../architecture/evaluator.md#guardrails) has the details), or as a `$reduce`.

One case is left where the engine's stack can still run out inside jlens: a call made by JavaScript
that is itself deep in a recursion. An evaluation asks the engine for room only once it has gone deep
on its own account, by up to seven tenths of the engine's stack, which is what a deep one needs to find;
one that nests little needs little. A call that does not evaluate asks sooner, and needs to find 110 KiB
of V8's stack at most, however deep the value or the expression. Where there is less, the engine throws a
`RangeError` (an `InternalError` in Firefox) through the module, which keeps what the call was using, for
good, and some of the module's own stack: many of them leave the module unusable. The jlens errors
themselves (`JlensError`, `TypeError`) never affect the module.

`Expression`, `Document` and `LanguageService` objects live in WebAssembly memory. The garbage collector
frees them through `FinalizationRegistry`, but late: an engine sees a few bytes of each, not what it holds
in the module. Call `free()`, or use `using`, to release what a loop, a request or a keystroke makes:
4,000 documents of 65 KB leave the module with 6 MiB when each is freed, and otherwise with about 100 in
Node.js 20 to 24, 160 in Safari, and 500 to 700 in Node.js 26, Edge and Firefox, whose collectors wait
until its memory has doubled, or for garbage of the application's own.

An expression with a [registered function](#host-functions) that refers to it is never collected, in any
engine: the module keeps the function, which keeps the expression. So it is in this class, where the
function takes its rates from `this`, which has the expression too:

```js
class Rule {
  constructor(source, rates) {
    this.rates = rates;
    this.expression = new Expression(source);
    this.expression.registerFunction("rate", (currency) => this.rates[currency]);
  }
  run(order) { return this.expression.evaluate(order); }
  free() { this.expression.free(); }         // without it, each `Rule` made stays in memory
}
```

With `{ rate: (currency) => this.rates[currency] }` in the bindings of `evaluate`, and nothing registered,
each `Rule` is collected as any other object. In Node.js and Chrome, a function also keeps what those
beside it refer to: one that does not name the expression keeps it where another of the same block does.

A freed object throws a `TypeError` when it is called, or given to `evaluateDocument`, and freeing it
again does nothing. An expression or a document that is freed while it evaluates, from a host function, a
getter of the input or a `toJSON` it calls, is released when that evaluation ends. One freed through a
`Proxy`, as Vue's `reactive` makes of the objects it is given, takes no more calls either, but is released
when the garbage collector takes it.

A document's `memorySize()` gives the bytes it holds there, as asked of the allocator, which
rounds them up; it walks the document, in about a quarter of the time its conversion took.
`nativeMemory()` gives the size of the module's WebAssembly memory, which holds everything the
package allocates and never shrinks: its `current` and `peak` are the same. It grows ahead of what is
to fill it, by a quarter of its size (1 MiB at least, 128 at most), as V8 collects the garbage of the
whole page at each growth of a memory past 64 MiB. While the objects that the collector frees make the
room, it grows by 1 MiB instead, as it is mostly those growths that have them freed. The operating system
gives the machine's memory only as it is used.

```js
const held = doc.memorySize();
const { current } = nativeMemory();
```

## TypeScript

The package ships `jlens.d.ts`. Every argument and result is typed: `AuditResult`, `AuditTree`,
`AuditNode`, `Explanation`, `Diagnostic`, `Completions`, `CompletionItem`, `ValueRequest`,
`ValueCondition`, `Hover`, `SignatureHelp`, `FunctionInfo`, `JsonSchema`, `SchemaOverride`, `EvaluateOptions`,
`AuditOptions` and `JlensError`. Results of `evaluate` are `unknown`; narrow them as usual.

## The web editor example

`examples/web-editor` is a
complete page with no build step, published with this book as the
[web editor](https://thkprado.github.io/jlens/editor/):
- a JSONata editor (CodeMirror 6) with completion, diagnostics, hover and signature help, driven
  by a schema inferred from the input document;
- a panel of schema overrides, passed to `inferSchema` with the input document, so that the
  structure still follows the document and the overrides add titles, descriptions, hidden fields
  and domains, and a shared link made before 0.40 opens with its overrides' keys renamed; the "Free shipping" example has some.
  What `inferSchema` refuses, malformed overrides or a document nested more than 1,000 levels, is
  shown as an error, and the editor goes on without it;
- live evaluation, in a Web Worker (`worker.js`), so that a slow expression never blocks
  typing;
- the explanation and an audit tree viewer; clicking a node selects its source;
- the inferred schema;
- ready-made examples, including the samples of [try.jsonata.org](https://try.jsonata.org);
- a host function, `$try` (`host-functions.js`), that calls the function it receives, with an
  example that uses it: the worker registers it on each expression, and the page declares it to
  the language service;
- a stand-in asynchronous source for open domains (`domains.js`), which answers after a short
  delay, as a server would: the "Open domains" example shows it on three fields, and in the
  "Free shipping" example, `customer.login = '` completes the logins of its domain `customers`.

```sh
cargo xtask wasm
cargo xtask serve        # then open the printed /examples/web-editor/ address
```

CodeMirror is loaded from esm.sh through an import map, so the page needs network access. The
page imports the package by its name, `jlens-wasm`, which the same import map resolves.
`cargo xtask site` builds the published site in `target/site`, the book with the editor in
`editor/`, and `cargo xtask serve --site` serves it.

## Testing

`cargo xtask wasm-test` builds the package, checks its declarations with TypeScript from npm
(`crates/jlens-wasm/tests/types.ts`; `--no-types` leaves that out), then runs
`crates/jlens-wasm/tests/suite.mjs` against the module and against `jlens.global.js`:
- in Node.js;
- in a headless Chrome, Chromium or Edge, and in a headless Firefox (set `JLENS_BROWSER` and
  `JLENS_FIREFOX` to choose the executables), in a page and in a Web Worker, whose stack is smaller;
- on macOS, in the shell of JavaScriptCore, Safari's engine (`JLENS_JSC` names another), with the
  stack of a page and of a worker.

`--require-browser` fails when one of the two browsers is not found, instead of leaving it out.
`--example` also checks that the web editor loads and evaluates its sample, from the repository and as
the site serves it. CI runs them all, and the Node.js tests on ARM64 too. With the package built,
`node --test` in `crates/jlens-wasm/tests` runs the tests of Node.js and of Safari's engine alone.
