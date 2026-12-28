// Runs suite.mjs in Node.js against the package built by `cargo xtask wasm`: the ES module, and
// jlens.global.js, the classic script with the `.wasm` embedded.

import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext, runInThisContext } from "node:vm";
import { Worker } from "node:worker_threads";

import init, * as jlens from "../pkg/jlens.js";
import { cases } from "./suite.mjs";

const bytes = await readFile(new URL("../pkg/jlens_bg.wasm", import.meta.url));
await init({ module_or_path: bytes });

// Reads a file of the repository, relative to this directory.
const load = (path) => readFile(new URL(path, import.meta.url), "utf8");

// The classic script, as a page's <script> or a worker's importScripts runs it.
runInThisContext(await load("../pkg/jlens.global.js"), { filename: "jlens.global.js" });
const global = globalThis.jlens;
await global.init();

const env = { virtualTime: false, load, realm: (source) => runInNewContext(source) };
for (const [name, run] of cases) {
  test(name, () => run(jlens, env));
}
for (const [name, run] of cases) {
  test(`global: ${name}`, () => run(global, env));
}

test("global: the exports of the module, with init for its default", () => {
  const expected = Object.keys(jlens).map((k) => (k === "default" ? "init" : k)).sort();
  const actual = Object.keys(global).sort();
  if (JSON.stringify(actual) !== JSON.stringify(expected)) {
    throw new Error(`expected ${expected}, got ${actual}`);
  }
  if (!Object.isFrozen(global)) throw new Error("the global is not frozen");
  if (global.Expression === jlens.Expression) throw new Error("the global shares the module");
});

test("global: imported as a module, initialized synchronously", async () => {
  delete globalThis.jlens;
  await import("../pkg/jlens.global.js");
  const imported = globalThis.jlens;
  globalThis.jlens = global;
  if (!imported || imported === global) throw new Error("importing it set no new global");
  imported.initSync();
  const result = new imported.Expression("$sum(items.(price * qty))").evaluate({
    items: [{ price: 2.5, qty: 4 }, { price: 1, qty: 3 }],
  });
  if (result !== 13) throw new Error(`expected 13, got ${result}`);
});

test("the stack of a Web Worker is not run out of either (0.41 #13)", async () => {
  // Chrome gives one 500 KiB, half of a page's, where the module had looked at none of it when the
  // stack ran out. Node.js keeps 192 KiB of what it gives a thread.
  const worker = new Worker(new URL("./worker.mjs", import.meta.url), { resourceLimits: { stackSizeMb: 0.7 } });
  const ran = [];
  worker.on("message", (result) => ran.push(result));
  await new Promise((done, failed) => worker.once("exit", done).once("error", failed));
  const failures = ran.filter((r) => r.failure).map((r) => `${r.name}: ${r.failure}`);
  if (failures.length || ran.length < 5) throw new Error(`${ran.length} cases: ${failures.join("; ")}`);
});

test("the memory grows in few steps, ahead of what fills it (0.41 #13)", async () => {
  // Past 64 MiB, V8 collects the whole heap at each growth of a module's memory, which asked for
  // 64 KiB at a time: the first `evaluateJson` of 30 MB took 29 s, and the second 0.6 s. The steps
  // are counted, as the time depends on the machine. In a module of its own, whose memory has not
  // grown yet.
  const module = await import("../pkg/jlens.js?memory");
  await module.default({ module_or_path: bytes });
  const steps = (what, run) => {
    const sizes = [];
    const look = () => {
      const { current } = module.nativeMemory();
      if (sizes.at(-1) !== current) sizes.push(current);
      return current - sizes[0];
    };
    look();
    run(look);
    if (look() < 12e6 || sizes.length > 40) throw new Error(`${what}: ${look()} bytes in ${sizes.length} steps`);
  };
  const text = JSON.stringify(Array.from({ length: 1000 }, (_, id) => ({ id, name: `item ${id}` })));
  const kept = [];
  steps("documents", (look) => {
    while (look() < 24e6 && kept.length < 1000) kept.push(module.Document.fromJson(text));
  });
  const values = new module.Expression("$count([1..n].{'n': $, 'look': $ % 100 = 0 ? $look() : 'none'})");
  steps("an evaluation", (look) => {
    const n = 150_000;
    if (values.evaluate({ n }, { look }) !== n) throw new Error("another count");
  });
});

test("an object freed through a proxy is freed once (0.41 #13)", async () => {
  // As Vue's `reactive` wraps the objects it holds. The garbage collector freed it again, when the
  // memory was another object's: an expression then read a live document as `0[]`.
  setFlagsFromString("--expose-gc");
  const collect = runInNewContext("gc");
  const text = JSON.stringify(Array.from({ length: 200 }, (_, id) => ({ id, name: `item ${id}` })));
  const seventh = new jlens.Expression("$count($) & $string($[7])");
  for (let round = 0; round < 5; round++) {
    // In a function of its own, for nothing to hold them after it.
    (() => {
      for (let i = 0; i < 50; i++) {
        const proxy = new Proxy(jlens.Document.fromJson(text), {});
        proxy.free();
        proxy.free();
        let thrown;
        try { proxy.memorySize(); } catch (e) { thrown = e; }
        if (!(thrown instanceof TypeError)) throw new Error(`a freed document's size: ${thrown}`);
      }
    })();
    const live = Array.from({ length: 50 }, () => jlens.Document.fromJson(text));
    for (let i = 0; i < 2; i++) {
      collect();
      await new Promise((done) => setTimeout(done, 5));
    }
    for (const document of live) {
      const result = seventh.evaluateDocument(document);
      if (result !== '200{"id":7,"name":"item 7"}') throw new Error(`round ${round}: ${result}`);
      document.free();
    }
  }
});
