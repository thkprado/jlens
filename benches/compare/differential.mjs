// Runs the cases written by `cargo xtask differential` through jsonata-js, the reference
// implementation, and writes one outcome per case. The xtask runs the same cases in jlens and
// compares the outcomes.
//
//   node differential.mjs <cases.json> <outcomes.json>
//
// The cases run in the jsonata-js installed here, the version jlens follows, or in the sources
// of the checkout that the environment variable JSONATA_JS names
// (`cargo xtask differential --jsonata-js <checkout>`), such as its main branch.
//
// An outcome is {"value": <JSON>}, {"undefined": true} or {"error": <code>, "details": {...}}: the
// position, the token, the message and the values of the error. Functions are
// dropped as `JSON.stringify` drops them, as jlens does when it converts a result to JSON. An
// outcome also has "mutated": true when the evaluation changed its input document (a group-by
// on an empty array adds an item to it), which the rest of the expression may see, or when a
// group-by added that item to an empty array it did not create: a variable's, or an item of a
// value the expression built (`([1, []])^(({}; 1))` gives `[1, [null]]`). A result with
// a lone surrogate in a string, half of a character outside the BMP (`$match('𝄞', /[^a]/)`),
// has the outcome {"split": true}: jlens strings are UTF-8 and cannot hold one.
//
// A few processes share the cases, each a part of them, whose outcomes it writes to a file of its
// own, one on a line. A case that never finishes, or runs its process out of memory, is a synchronous
// loop inside jsonata-js, which its timeout cannot interrupt (`$match('abc', /b/) ?? 1`): the process
// is stopped, the case's outcome is {"hung": true}, and a new one goes on with the next case. They were
// worker threads, of which one that runs out of memory may end the whole program, and where
// what failed in the runner itself was a case hung (0.41 #24).

import { spawn } from "node:child_process";
import { closeSync, fstatSync, openSync, readFileSync, rmSync, writeFileSync, writeSync } from "node:fs";
import { Module, createRequire } from "node:module";
import { availableParallelism } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

// How long a case may run before it is taken as hung: ten times the timeout of the cases.
const HUNG_FACTOR = 10;

// The most processes at once, each of which may take 1 GB.
const PROCESSES = 4;

// What the runner changes of jsonata-js as it loads it, so that the place of an error can be
// compared. jsonata-js writes the position of each call around an error over its own, and keeps the
// position and the token of a function's last call in the function, a built-in one's for every
// expression of the process, where an error of its next call by `~>` finds them. jlens gives the
// place where the error happened (compatibility.md, "Error `position` and `token`"). With these, so
// does jsonata-js: a call gives its place to an error that has none, and a function keeps nothing.
// No other behaviour reads them. The error of a regular expression that matches no character begins
// at its literal there, where the call around it wrote its own over it, always: jlens gives the
// call's.
const CHANGES = [
  [/(?<=code: "D1004",\s+stack: \(new Error\(\)\)\.stack,)\s+position: expr\.position,/, ""],
  ["proc.token = procName;", "proc.token = undefined;"],
  ["proc.position = expr.position;", "proc.position = undefined;"],
  ["next.token = result.body.procedure.value;", "next.token = undefined;"],
  [
    "next.position = result.body.procedure.position;",
    "next.position = undefined; const called = result.body.procedure;",
  ],
  [
    "result = await applyInner(next, evaluatedArgs, input, environment);",
    `try {
      result = await applyInner(next, evaluatedArgs, input, environment);
    } catch (err) {
      err.position ??= called.position;
      if (called.type === "variable") err.token ??= called.value;
      throw err;
    }`,
  ],
];

const [casesPath, outcomesPath, ...part] = process.argv.slice(2);
if (part.length === 0) {
  if (!casesPath || !outcomesPath) {
    console.error("usage: node differential.mjs <cases.json> <outcomes.json>");
    process.exit(2);
  }
  // Fails here where jsonata-js has not each of the CHANGES once.
  loaded();
  const { cases, timeout } = JSON.parse(readFileSync(casesPath, "utf8"));
  const processes = Math.min(PROCESSES, availableParallelism());
  const each = Math.ceil(cases.length / processes);
  const parts = await Promise.all(
    Array.from({ length: processes }, async (_, i) => {
      const [from, to] = [i * each, Math.min((i + 1) * each, cases.length)];
      const path = `${outcomesPath}.${i}`;
      const file = openSync(path, "w+");
      const written = () => readFileSync(path, "utf8").split("\n").slice(0, -1);
      while (from + written().length < to) {
        await runFrom(from + written().length, to, path, file, timeout);
        // The process stopped in a case, or as it ended.
        if (from + written().length < to) {
          writeSync(file, '{"hung":true}\n', fstatSync(file).size);
        }
      }
      const outcomes = written().map((line) => JSON.parse(line));
      closeSync(file);
      rmSync(path);
      return outcomes;
    }),
  );
  writeFileSync(outcomesPath, JSON.stringify(parts.flat()));
} else {
  const jsonata = loaded();
  const [start, end] = part.map(Number);
  const outcomes = openSync(outcomesPath, "a");
  const { inputs, bindings, timeout, depth, cases } = JSON.parse(readFileSync(casesPath, "utf8"));

  // jsonata-js lambdas are objects; built-in functions and regexes are JavaScript functions.
  let split;
  const dropFunctions = (key, value) => {
    if (!key.isWellFormed() || (typeof value === "string" && !value.isWellFormed())) {
      split = true;
    }
    return typeof value === "function" || value?._jsonata_lambda || value?._jsonata_function
      ? undefined
      : value;
  };

  // The details of an error, but the stack, and the error of `$eval`'s text, whose message is
  // quoted. None where a value holds itself, as a transform of jsonata-js may make it.
  const details = ({ code, stack, error, ...rest }) => {
    split = false;
    let text;
    try {
      text = JSON.stringify(rest, dropFunctions);
    } catch {
      return undefined;
    }
    // In the order of the names, as jlens's are.
    return split ? undefined : Object.fromEntries(Object.entries(JSON.parse(text)).sort());
  };

  // A group-by (`evaluateGroupExpression`) pushes `undefined` into an empty input array; into
  // one it made itself, `createSequence` pushes it, so the push's caller tells them apart.
  let grew;
  const push = Array.prototype.push;
  Array.prototype.push = function (item) {
    if (
      arguments.length === 1 &&
      item === undefined &&
      this.length === 0 &&
      /^\s*at evaluateGroupExpression /.test(new Error().stack.split("\n")[2] ?? "")
    ) {
      grew = true;
    }
    return push.apply(this, arguments);
  };

  for (const { expr, input } of cases.slice(start, end)) {
    let outcome;
    grew = false;
    // A fresh copy for each case: jsonata-js may modify its input (`@` does).
    const data = input === null ? undefined : structuredClone(inputs[input]);
    try {
      const compiled = jsonata(expr, { timeout, stack: depth });
      const result = await compiled.evaluate(data, structuredClone(bindings));
      split = false;
      const text = JSON.stringify(result, dropFunctions);
      if (split) {
        outcome = { split: true };
      } else {
        outcome = text === undefined ? { undefined: true } : { value: JSON.parse(text) };
      }
    } catch (err) {
      // An error without a code is a JavaScript exception inside jsonata-js.
      outcome = { error: err?.code ?? `js: ${err?.message ?? err}` };
      if (err?.code) {
        // None where one holds half of a character, which jlens has as U+FFFD.
        outcome.details = details(err);
      }
    }
    if (grew || (input !== null && JSON.stringify(data) !== JSON.stringify(inputs[input]))) {
      outcome.mutated = true;
    }
    // At once: a loop in the next case would keep it from being sent.
    writeSync(outcomes, `${JSON.stringify(outcome)}\n`);
  }
}

// Runs the cases from `start` to `end` in a process, until they are done, one hangs or one takes all its
// memory. Any other end is an error of this program.
function runFrom(start, end, path, file, timeout) {
  return new Promise((done, failed) => {
    const args = ["--max-old-space-size=1024", fileURLToPath(import.meta.url), casesPath, path, start, end];
    const child = spawn(process.execPath, args, { stdio: ["ignore", "inherit", "pipe"] });
    let [size, since, stopped, told] = [-1, 0, false, ""];
    child.stderr.setEncoding("utf8").on("data", (text) => (told += text));
    const watch = setInterval(() => {
      const now = fstatSync(file).size;
      if (now !== size) {
        [size, since] = [now, Date.now()];
      } else if (Date.now() - since > timeout * HUNG_FACTOR) {
        stopped = child.kill("SIGKILL");
      }
    }, 200);
    child.once("error", failed).once("close", (code, signal) => {
      clearInterval(watch);
      if (code === 0 || stopped || told.includes("JavaScript heap out of memory")) {
        done();
      } else {
        failed(new Error(`the cases from ${start} ended with ${code ?? signal}:\n${told}`));
      }
    });
  });
}

// jsonata-js with the CHANGES.
function loaded() {
  const require = createRequire(import.meta.url);
  const checkout = process.env.JSONATA_JS;
  const file = checkout ? join(checkout, "src", "jsonata.js") : require.resolve("jsonata");
  const load = Module._extensions[".js"];
  Module._extensions[".js"] = (module, path) => {
    if (path !== file) return load(module, path);
    let source = readFileSync(path, "utf8");
    for (const [line, changed] of CHANGES) {
      const pieces = source.split(line);
      if (pieces.length !== 2) {
        throw new Error(`jsonata-js has ${pieces.length - 1} of what the runner changes: ${line}`);
      }
      source = pieces.join(changed);
    }
    module._compile(source, path);
  };
  try {
    return require(file);
  } finally {
    Module._extensions[".js"] = load;
  }
}
