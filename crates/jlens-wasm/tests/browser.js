// Runs suite.mjs in a browser for `cargo xtask wasm-test`: in the page (browser.html) or, with
// `?worker`, in a worker that the page starts, whose stack is smaller. With `?global`, against
// jlens.global.js, the classic script with the .wasm embedded, initialized synchronously; its worker
// is a classic one. A classic script itself, as such a worker is: it only imports with `import()`.
//
// It posts the name of each case before running it, which is all that a hang leaves to tell it by,
// and then the result, to the server that served it.

(() => {
  const asked = new URLSearchParams(location.search);
  const global = asked.has("global");
  const page = typeof document !== "undefined";
  // Asks again when no answer came: Windows refuses a socket now and then, one in thousands (`Failed to
  // fetch`, of ERR_NO_BUFFER_SPACE), which is no failure of the package.
  const ask = async (url, options) => {
    for (let left = 4; ; left--) {
      try {
        return await fetch(url, options);
      } catch (e) {
        if (left === 0) throw e;
        await new Promise((resolve) => setTimeout(resolve, 250));
      }
    }
  };
  const post = (path, body) => ask(path, { method: "POST", body });

  if (page && asked.has("worker")) {
    const worker = new Worker(`browser.js${location.search}`, { type: global ? "classic" : "module" });
    worker.onerror = (e) => post("/failed", `FAIL the worker: ${e.message}`);
    return;
  }

  async function loadModule() {
    if (!global) {
      const module = await import("../pkg/jlens.js");
      await module.default();
      return module;
    }
    if (page) {
      await new Promise((resolve, reject) => {
        const script = document.createElement("script");
        script.src = "../pkg/jlens.global.js";
        script.onload = resolve;
        script.onerror = () => reject(new Error("jlens.global.js did not load"));
        document.head.append(script);
      });
    } else {
      importScripts("../pkg/jlens.global.js");
    }
    globalThis.jlens.initSync();
    return globalThis.jlens;
  }

  async function run() {
    // Reads a file of the repository, relative to this directory.
    const load = async (path) => {
      const response = await ask(new URL(path, location.href));
      if (!response.ok) throw new Error(`${path}: ${response.status}`);
      return response.text();
    };
    const env = { load };
    if (page) {
      // A frame has the page's objects under constructors of its own.
      const frame = document.createElement("iframe");
      document.body.append(frame);
      env.realm = (source) => frame.contentWindow.eval(source);
    }
    const lines = [];
    let failed = 0;
    const jlens = await loadModule();
    const { cases } = await import("./suite.mjs");
    for (const [name, test] of cases) {
      await post("/progress", name);
      const started = performance.now();
      let result = "ok  ";
      let failure = "";
      try {
        await test(jlens, env);
      } catch (e) {
        failed++;
        result = "FAIL";
        failure = `: ${e?.message ?? e}`;
      }
      lines.push(`${result} ${name}${failure} (${Math.round(performance.now() - started)} ms)`);
    }
    lines.push(`${cases.length - failed} passed, ${failed} failed`);
    await post(failed ? "/failed" : "/passed", lines.join("\n"));
  }
  run().catch((e) => post("/failed", `FAIL loading the module: ${e}`));
})();
