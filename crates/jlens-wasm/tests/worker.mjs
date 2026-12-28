// The cases of suite.mjs on the engine's stack, in a thread that node.test.mjs starts with one as small as
// a Web Worker's. It is sent the name of each case, and its failure if it failed.

import { readFile } from "node:fs/promises";
import { parentPort } from "node:worker_threads";

import init, * as jlens from "../pkg/jlens.js";
import { cases } from "./suite.mjs";

await init({ module_or_path: await readFile(new URL("../pkg/jlens_bg.wasm", import.meta.url)) });
for (const [name, run] of cases) {
  if (!name.includes("engine's stack")) continue;
  let failure;
  try {
    await run(jlens, { virtualTime: false });
  } catch (e) {
    failure = String(e);
  }
  parentPort.postMessage({ name, failure });
}
