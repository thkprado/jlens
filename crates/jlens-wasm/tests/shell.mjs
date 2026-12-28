// Runs suite.mjs in JavaScriptCore's shell, for safari.test.mjs, which starts it in this directory: with
// `stack` the cases on the engine's stack, with `rest` the others. It prints a line for each case, and
// how many passed and failed in the last.

const [which] = globalThis.arguments;
const print = globalThis.print;

// What the shell lacks of a page's globals, as the encoding standard has them: a lone surrogate is written
// as U+FFFD. The module writes well-formed UTF-8.
globalThis.console ??= { log: print };
globalThis.TextEncoder ??= class {
  encode(text) {
    const bytes = [];
    for (const char of text.toWellFormed()) {
      const c = char.codePointAt(0);
      if (c < 0x80) bytes.push(c);
      else if (c < 0x800) bytes.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000) bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else bytes.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    }
    return new Uint8Array(bytes);
  }
  encodeInto(text, view) {
    const bytes = this.encode(text);
    view.set(bytes);
    return { read: text.length, written: bytes.length };
  }
};
globalThis.TextDecoder ??= class {
  decode(b = []) {
    let text = "";
    for (let i = 0; i < b.length; ) {
      const c = b[i++];
      if (c < 0x80) text += String.fromCharCode(c);
      else if (c < 0xe0) text += String.fromCharCode(((c & 31) << 6) | (b[i++] & 63));
      else if (c < 0xf0) text += String.fromCharCode(((c & 15) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63));
      else text += String.fromCodePoint(((c & 7) << 18) | ((b[i++] & 63) << 12) | ((b[i++] & 63) << 6) | (b[i++] & 63));
    }
    return text;
  }
};

const jlens = await import("../pkg/jlens.js");
const { cases } = await import("./suite.mjs");
jlens.initSync({ module: new Uint8Array(readFile("../pkg/jlens_bg.wasm", "binary")) });

const count = { passed: 0, failed: 0 };
for (const [name, run] of cases) {
  if (name.includes("engine's stack") !== (which === "stack")) continue;
  const started = Date.now();
  let failure = "";
  try {
    await run(jlens, { load: async (path) => readFile(path) });
    count.passed++;
  } catch (e) {
    count.failed++;
    failure = `: ${e?.message ?? e}`;
  }
  print(`${failure ? "FAIL" : "ok  "} ${name}${failure} (${Date.now() - started} ms)`);
}
print(`${count.passed} passed, ${count.failed} failed`);
