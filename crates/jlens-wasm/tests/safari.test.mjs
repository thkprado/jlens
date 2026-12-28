// Runs suite.mjs in the shell of JavaScriptCore, Safari's engine, which comes with macOS (`JLENS_JSC` names
// another), against the package built by `cargo xtask wasm`.
//
// The cases on the engine's stack run with its baseline compiler alone, whose frames are its largest: up
// to 11.7 bytes for each of the module's. In a page a function runs in that compiler for a moment only,
// each at another, so that a page seldom shows what overflows there (0.41 #13). In the engine of macOS 15
// that compiler's frames are small, and the interpreter's the largest: they run in it alone too, with
// the smaller stack, as it takes minutes to fill a page's.

import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";

const shell = process.env.JLENS_JSC ?? "/System/Library/Frameworks/JavaScriptCore.framework/Versions/Current/Helpers/jsc";
const skip = process.platform !== "darwin" && !process.env.JLENS_JSC && "the shell comes with macOS";
const cwd = fileURLToPath(new URL(".", import.meta.url));

const baseline = ["--useOMGJIT=false", "--thresholdForBBQOptimizeAfterWarmUp=0", "--thresholdForBBQOptimizeSoon=0"];
const interpreter = ["--useBBQJIT=false", "--useOMGJIT=false"];
const stackOf = (bytes) => `--maxPerThreadStackUsage=${bytes}`;

function run(options, which, atLeast) {
  return async () => {
    if (!existsSync(shell)) throw new Error(`no shell at ${shell}`);
    const child = spawn(shell, [...options, "-m", "shell.mjs", "--", which], { cwd, stdio: ["ignore", "pipe", "pipe"] });
    let out = "";
    for (const from of [child.stdout, child.stderr]) from.setEncoding("utf8").on("data", (text) => (out += text));
    const status = await new Promise((done, failed) => child.once("close", (code, signal) => done(code ?? signal)).once("error", failed));
    // An option that a version of the shell does not know is told, and not an error.
    const passed = /^(\d+) passed, 0 failed$/m.exec(out)?.[1] ?? 0;
    if (status !== 0 || passed < atLeast || /invalid option/i.test(out)) throw new Error(`the shell ended with ${status}:\n${out}`);
  };
}

describe("Safari's engine", { skip, concurrency: true }, () => {
  test("the suite but for the cases on the engine's stack", run([], "rest", 80));
  test("the engine's stack, a page's", run([...baseline, stackOf(5 << 20)], "stack", 6));
  // The shell keeps some of it: 400 KiB are left, as in a worker of Safari's.
  test("the engine's stack, a worker's", run([...baseline, stackOf(522 << 10)], "stack", 6));
  test("the engine's stack, a worker's, in the interpreter", run([...interpreter, stackOf(522 << 10)], "stack", 6));
});
