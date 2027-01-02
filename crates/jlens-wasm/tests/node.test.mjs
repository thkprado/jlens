// Runs suite.mjs in Node.js against the ES module of the package that `cargo xtask wasm` builds, and what
// only Node.js can test. global.test.mjs runs it against the classic script.

import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { Worker } from "node:worker_threads";

import init, * as jlens from "../pkg/jlens.js";
import { cases } from "./suite.mjs";

const bytes = await readFile(new URL("../pkg/jlens_bg.wasm", import.meta.url));
await init({ module_or_path: bytes });

// Reads a file of the repository, relative to this directory.
const load = (path) => readFile(new URL(path, import.meta.url), "utf8");

const env = { load, realm: (source) => runInNewContext(source) };
for (const [name, run] of cases) {
  test(name, () => run(jlens, env));
}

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

test("what the application lets go of is no reason to grow (0.41.1)", async () => {
  // As the collector does where nothing calls `free()`: it frees them once the memory has grown, which
  // grew by a quarter each time, to five times what these take.
  const text = JSON.stringify(Array.from({ length: 1000 }, (_, id) => ({ id, name: `item ${id}` })));
  const fields = Array.from({ length: 200 }, (_, i) => `b${i}`);
  const rule = `{${fields.map((name) => `"${name}": a.${name} + 1`).join(", ")}}`;
  const schema = { properties: Object.fromEntries(fields.map((name) => [name, { type: "string", title: `The field ${name}` }])) };
  const makes = {
    documents: (module) => module.Document.fromJson(text),
    expressions: (module) => new module.Expression(rule),
    services: (module) => new module.LanguageService({ schema }),
  };
  for (const [what, make] of Object.entries(makes)) {
    const module = await import(`../pkg/jlens.js?${what}`);
    await module.default({ module_or_path: bytes });
    const size = () => module.nativeMemory().current;
    const reading = new module.Expression("$count($)");
    let first = 0;
    for (let round = 0; round < 8; round++) {
      const made = [];
      const before = size();
      while (size() === before || size() < 24e6) {
        made.push(make(module));
        // What reads a value looks at how much the memory has grown.
        reading.evaluate([1, 2]);
      }
      for (const one of made) one.free();
      first ||= size();
    }
    if (size() > 2 * first) throw new Error(`${what}: ${first} bytes, and ${size()} after eight rounds`);
  }
});

test("which expressions the garbage collector frees, as the guide says (0.41.1 #5)", async () => {
  setFlagsFromString("--expose-gc");
  const collect = runInNewContext("gc");
  class Rule {
    constructor(registers) {
      this.rate = 2;
      this.expression = new jlens.Expression("$rate(a)");
      if (registers) this.expression.registerFunction("rate", (a) => a * this.rate);
    }
    run(bindings) { return this.expression.evaluate({ a: 3 }, bindings); }
  }
  const registered = () => {
    const rule = new Rule(true);
    return [rule, rule.run()];
  };
  const ways = {
    // The one that the collector does not free, until the package can tell it what it keeps (0.42).
    "a registered function that refers to its expression": [registered, 0],
    "the same, and free()": [() => {
      const [rule, result] = registered();
      rule.expression.free();
      return [rule, result];
    }, 50],
    "the same function in the bindings": [() => {
      const rule = new Rule(false);
      return [rule, rule.run({ rate: (a) => a * rule.rate })];
    }, 50],
  };
  for (const [what, [make, expected]] of Object.entries(ways)) {
    let collected = 0;
    const registry = new FinalizationRegistry(() => collected++);
    // In a function of its own, for nothing to hold them after it.
    (() => {
      for (let i = 0; i < 50; i++) {
        const [rule, result] = make();
        if (result !== 6) throw new Error(`${what}: ${result}`);
        registry.register(rule);
      }
    })();
    for (let i = 0; i < 50 && collected < 50; i++) {
      collect();
      await new Promise((done) => setTimeout(done, 5));
    }
    if (collected !== expected) throw new Error(`${what}: ${collected} of 50 collected`);
  }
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
