// Runs every `jsonata-example` block of the book through jsonata-js, the reference
// implementation, and reports the examples whose documented result it does not produce.
// Examples marked `differs:` document a known difference and are skipped. Then the examples of
// the compatibility page, in `tests/conformance/compatibility.txt`, which tell what each engine
// gives: the head of that file documents its format. `cargo xtask doc-check` checks both against
// jlens.
//
//   cd benches/compare && npm install && node doc-examples.mjs

import { readFileSync, readdirSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, relative } from "node:path";
import jsonata from "jsonata";

// jsonata-js reads a date-time without an offset in the machine's time zone: the examples run in
// one zone on every machine. Not in UTC, where jlens reads it, so that the difference shows.
process.env.TZ = "Etc/GMT+3"; // UTC-3: the sign in these names is inverted.

/** The value of an expression, or `error`: its code or, when it has none (a JavaScript error such
 *  as a `TypeError`), its message, which no documented result matches. */
async function run(expression, input, bindings) {
  try {
    return { value: await jsonata(expression).evaluate(input, bindings) };
  } catch (err) {
    const { code, position, message } = err ?? {};
    return { error: code ?? `no code: ${message ?? err}`, position };
  }
}

const same = (value, expected) =>
  JSON.stringify(value) === JSON.stringify(expected === "undefined" ? undefined : JSON.parse(expected));

const docs = fileURLToPath(new URL("../../docs", import.meta.url));
const pages = [];
const walk = (dir) =>
  readdirSync(dir).forEach((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) walk(path);
    else if (path.endsWith(".md")) pages.push(path);
  });
walk(join(docs, "src"));

let checked = 0;
let skipped = 0;
let failed = 0;
for (const page of pages.sort()) {
  const lines = readFileSync(page, "utf8").split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    if (lines[i].trim() !== "```jsonata-example") continue;
    const line = i + 1;
    const indent = lines[i].length - lines[i].trimStart().length;
    const body = [];
    for (i++; !lines[i].trim().startsWith("```"); i++) {
      const own = lines[i].length - lines[i].trimStart().length;
      body.push(lines[i].slice(Math.min(indent, own)));
    }
    let input;
    let bindings = {};
    let differs = false;
    while (body.length && /^(input|bindings|differs):/.test(body[0])) {
      const header = body.shift();
      const value = header.slice(header.indexOf(":") + 1).trim();
      if (header.startsWith("differs:")) differs = true;
      else if (header.startsWith("bindings:")) bindings = JSON.parse(value);
      else if (/^[[{"\d-]/.test(value)) input = JSON.parse(value);
      else input = JSON.parse(readFileSync(join(docs, "examples", value), "utf8"));
    }
    if (differs) {
      skipped++;
      continue;
    }
    const split = body.findIndex((l) => l.startsWith("=>"));
    const expression = body.slice(0, split).join("\n");
    const expected = body.slice(split).join("\n").slice(2).trim();
    const { value, error } = await run(expression, input, bindings);
    let ok;
    if (expected === "*") ok = error === undefined;
    else if (expected.startsWith("error ")) ok = error === expected.slice(6).trim();
    else ok = error === undefined && same(value, expected);
    checked++;
    if (!ok) {
      failed++;
      const actual = error === undefined ? value : { error };
      console.log(`${relative(docs, page)}:${line}\n  ${expression.replace(/\n/g, "\n  ")}`);
      console.log(`  documented: ${expected}\n  jsonata-js: ${JSON.stringify(actual)}\n`);
    }
  }
}
console.log(`${checked} examples checked against jsonata-js, ${failed} differ, ${skipped} skipped (differs:)`);

const differences = new URL("../../tests/conformance/compatibility.txt", import.meta.url);
let compared = 0;
let stale = 0;
let expression = [];
let input;
let bindings = {};
for (const [i, line] of readFileSync(differences, "utf8").split(/\r?\n/).entries()) {
  const [, header, rest] = line.match(/^(row|not run|input|bindings|jsonata-js =|both =|jlens =)[:>] (.*)$/) ?? [];
  if (header === "input") input = JSON.parse(rest);
  else if (header === "bindings") bindings = JSON.parse(rest);
  else if (header === "jsonata-js =" || header === "both =") {
    if (rest.startsWith("not run: ")) continue;
    const { value, error, position } = await run(expression.join("\n"), input, bindings);
    const got =
      error === undefined ? JSON.stringify(value) ?? "undefined"
      : error.startsWith("no code: ") ? error.replace("no code: ", "throws ")
      : `error ${error}${rest.includes(" at ") ? ` at ${position}` : ""}`;
    const ok = /^(error|throws) /.test(rest)
      ? rest.startsWith("throws ") ? got.startsWith(rest) : got === rest
      : error === undefined && same(value, rest);
    compared++;
    if (!ok) {
      stale++;
      console.log(`compatibility.txt:${i + 1}\n  ${expression.join("\n  ")}`);
      console.log(`  documented: ${rest}\n  jsonata-js: ${got}\n`);
    }
  } else if (header === undefined && line !== "" && !line.startsWith("#")) expression.push(line);
  else if (line === "") {
    expression = [];
    input = undefined;
    bindings = {};
  }
}
console.log(`${compared} examples of compatibility.md checked against jsonata-js, ${stale} differ`);
process.exitCode = failed || stale ? 1 : 0;
