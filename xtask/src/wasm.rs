//! `cargo xtask wasm` and `cargo xtask wasm-test`: the browser package.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{env, fs, thread};

use anyhow::{Context, Result, bail};

use crate::{root, site, wasm_global};

/// Upper bound for the gzipped `.wasm` of a release build, in bytes. Raise it deliberately, and
/// give the reason in the plan's `docs/notes/perf-X.Y.md`, where each release writes its size
/// (`docs/notes/perf-0.37.md` has them from 0.20 on, and what the module is made of).
///
/// 600 KiB from phase 7 to 0.33.0 (583 KiB then); 640 KiB from plan 0.34, whose typing
/// brought it to 602 KiB at #9, to 0.36 #23, whose fixes brought it to 640.01 KiB; 680 KiB from
/// then to 0.38 #4, whose limits brought it to 681.8 KiB; 720 KiB from then to 0.39 #19, whose
/// audits brought it to 720.01 KiB; 760 KiB from then to 0.40 #56, where the limits and checks of
/// 0.40's two reviews (#29 to #37, #51 to #56) had brought it to 760.2 KiB; 800 KiB since.
const SIZE_BUDGET_GZIP: u64 = 800 * 1024;

const OUT_NAME: &str = "jlens";

pub fn pkg_dir() -> PathBuf {
    root().join("crates/jlens-wasm/pkg")
}

/// Builds `crates/jlens-wasm/pkg`: compiles the crate, generates the ES module and the
/// TypeScript declarations with `wasm-bindgen`, optimizes with `wasm-opt` when it is installed,
/// writes the classic script with the `.wasm` embedded (`jlens.global.js`) and `package.json`.
///
/// The library alone, as a `cdylib`: with the `rlib` its tests link against among the crate's
/// types, Cargo leaves out the profile's `lto`, so that `cargo build` gives a module without
/// it (0.27 #21, as `java.rs` does for the C API's library).
pub fn build(dev: bool) -> Result<()> {
    let profile = if dev { "dev" } else { "wasm-release" };
    let status = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .current_dir(root())
        .args([
            "rustc",
            "-p",
            "jlens-wasm",
            "--target",
            "wasm32-unknown-unknown",
            "--profile",
            profile,
            "--crate-type",
            "cdylib",
        ])
        .status()
        .context("running cargo rustc")?;
    if !status.success() {
        bail!("cargo rustc -p jlens-wasm failed: {status}");
    }
    // Cargo runs in the root, where it reads a relative `CARGO_TARGET_DIR` from.
    let target = env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root().join("target"), |dir| root().join(dir));
    let wasm = target
        .join("wasm32-unknown-unknown")
        .join(if dev { "debug" } else { profile })
        .join("jlens_wasm.wasm");

    check_wasm_bindgen()?;
    let out = pkg_dir();
    if out.exists() {
        fs::remove_dir_all(&out)?;
    }
    let status = Command::new("wasm-bindgen")
        .arg(&wasm)
        .args(["--target", "web", "--out-name", OUT_NAME, "--out-dir"])
        .arg(&out)
        .status()
        .context("running wasm-bindgen")?;
    if !status.success() {
        bail!("wasm-bindgen failed: {status}");
    }

    let bg = out.join(format!("{OUT_NAME}_bg.wasm"));
    if !dev {
        optimize(&bg)?;
    }
    let module = out.join(format!("{OUT_NAME}.js"));
    let adjusted = refuse_other_than_strings(&fs::read_to_string(&module)?)
        .and_then(|text| refuse_freed(&text))
        .with_context(|| {
            format!(
                "adjusting {} (xtask/src/wasm.rs): wasm-bindgen changed the module it generates",
                module.display()
            )
        })?;
    fs::write(&module, adjusted)?;
    let global = wasm_global::write(&out, OUT_NAME, &workspace_version()?)?;
    fs::copy(
        root().join("crates/jlens-wasm/src/global.d.ts"),
        out.join(format!("{OUT_NAME}.global.d.ts")),
    )?;
    write_package(&out)?;

    let raw = fs::metadata(&bg)?.len();
    let gzipped = gzip_len(&fs::read(&bg)?)?;
    let global_gzipped = gzip_len(&fs::read(out.join(format!("{OUT_NAME}.global.js")))?)?;
    println!(
        "wrote crates/jlens-wasm/pkg ({} KiB, {} KiB gzipped; {OUT_NAME}.global.js {} KiB, \
         {} KiB gzipped)",
        raw / 1024,
        gzipped / 1024,
        global / 1024,
        global_gzipped / 1024
    );
    if !dev && gzipped > SIZE_BUDGET_GZIP {
        bail!(
            "the gzipped .wasm is {gzipped} bytes, over the budget of {SIZE_BUDGET_GZIP} bytes \
             (xtask/src/wasm.rs)"
        );
    }
    Ok(())
}

/// Has the generated `module` throw a `TypeError` for a value that is no string where the Rust
/// function takes one. wasm-bindgen generates a check only with `--debug`: without it, a number
/// written as a string traps, and an object with a `length` keeps as many bytes of the module's
/// memory for good (0.40 #53). The check runs before anything is allocated, and costs nothing
/// that was measured, where one in Rust cost `evaluateJson` 0.2 µs a call.
fn refuse_other_than_strings(module: &str) -> Result<String> {
    replace_once(
        module,
        "function passStringToWasm0(arg, malloc, realloc) {\n",
        "function passStringToWasm0(arg, malloc, realloc) {
    if (typeof arg !== 'string') throw new TypeError(\
         `expected a string, got ${arg === null ? 'null' : typeof arg}`);
",
    )
}

/// Has the generated `module` refuse, by a `TypeError`, a call of a method on an object already
/// freed, or with one as an argument, and has it free each object once.
///
/// wasm-bindgen leaves the first to Rust, which throws the exception through its own frames, so
/// that each call kept some of the module's stack: 7,000 of them, each caught, left it none (0.41
/// #13). Its `free` did so too for an object freed before, and for one in use, which a host
/// function may free during the evaluation: the first is now nothing to do, as
/// `[Symbol.dispose]` should be, and the second ends the object's life when that use ends.
///
/// An object is freed by the garbage collector unless its `free` is called, for which it is
/// registered with itself as the token. Called through a `Proxy`, as Vue's `reactive` makes of
/// the objects it holds, `free` gave another token: the memory was freed, and freed again once
/// the object was collected, when another object had it. Now the collector alone frees that one.
fn refuse_freed(module: &str) -> Result<String> {
    let mut module = replace_once(
        module,
        "function _assertClass(instance, klass) {
    if (!(instance instanceof klass)) {
        throw new Error(`expected instance of ${klass.name}`);
    }
}
",
        "function _assertClass(instance, klass) {
    if (!(instance instanceof klass)) {
        throw new TypeError(`expected an instance of ${klass.name}`);
    }
    _assertLive(instance, klass);
}

function _assertLive(instance, klass) {
    if (!instance.__wbg_ptr) {
        throw new TypeError(`the ${klass.name} was freed`);
    }
}
",
    )?;
    const CLASS: &str = "export class ";
    let name = |line: &str| Some(line.strip_prefix(CLASS)?.split(' ').next()?.to_owned());
    for class in module.lines().filter_map(name).collect::<Vec<_>>() {
        let lower = class.to_lowercase();
        for (from, to) in [
            (
                format!("        {class}Finalization.unregister(this);\n        return ptr;\n"),
                format!("        return {class}Finalization.unregister(this) ? ptr : 0;\n"),
            ),
            (
                format!("        wasm.__wbg_{lower}_free(ptr, 0);\n"),
                format!("        if (ptr) wasm.__wbg_{lower}_free(ptr, 1);\n"),
            ),
            // Where there is no `FinalizationRegistry`, `free` alone frees.
            (
                format!(
                    "const {class}Finalization = (typeof FinalizationRegistry === 'undefined')\n    \
                     ? {{ register: () => {{}}, unregister: () => {{}} }}\n"
                ),
                format!(
                    "const {class}Finalization = (typeof FinalizationRegistry === 'undefined')\n    \
                     ? {{ register: () => {{}}, unregister: () => true }}\n"
                ),
            ),
        ] {
            module = replace_once(&module, &from, &to)?;
        }
    }
    let mut out = String::with_capacity(module.len() + 4096);
    // The class being read, and where the body of its method starts in `out`.
    let (mut class, mut body) = (None, 0);
    for line in module.split_inclusive('\n') {
        class = name(line).or(class);
        // What passes a pointer to Rust: the object's, or an argument's, which `_assertClass` has
        // looked at.
        if line.contains(".__wbg_ptr") && line.contains(" wasm.") {
            let own = line.matches("this.__wbg_ptr").count();
            let checked = out[body..].matches("_assertClass(").count();
            match &class {
                Some(class) if own == 1 && line.matches(".__wbg_ptr").count() == own + checked => {
                    out.insert_str(body, &format!("        _assertLive(this, {class});\n"));
                }
                _ => bail!("a pointer that nothing checks: {line}"),
            }
        }
        out.push_str(line);
        if line.starts_with("    ") && !line.starts_with("     ") && line.ends_with("{\n") {
            body = out.len();
        }
    }
    if class.is_none() {
        bail!("it has no class");
    }
    Ok(out)
}

/// `text` with `from`, which it has once, replaced.
fn replace_once(text: &str, from: &str, to: &str) -> Result<String> {
    let found = text.matches(from).count();
    if found != 1 {
        bail!("it has this {found} times, not once:\n{from}");
    }
    Ok(text.replace(from, to))
}

/// The CLI must match the `wasm-bindgen` version in Cargo.lock exactly.
fn check_wasm_bindgen() -> Result<()> {
    let lock = fs::read_to_string(root().join("Cargo.lock"))?;
    let locked = lock
        .split("[[package]]")
        .find(|p| p.contains("name = \"wasm-bindgen\"\n"))
        .and_then(|p| p.lines().find_map(|l| l.strip_prefix("version = \"")))
        .map(|v| v.trim_end_matches('"').to_owned())
        .context("wasm-bindgen is not in Cargo.lock")?;
    let install = format!("cargo install wasm-bindgen-cli --version {locked} --locked");
    let output = Command::new("wasm-bindgen")
        .arg("--version")
        .output()
        .with_context(|| format!("wasm-bindgen is not installed; run `{install}`"))?;
    let installed = String::from_utf8_lossy(&output.stdout);
    let installed = installed.split_whitespace().nth(1).unwrap_or("?");
    if installed != locked {
        bail!(
            "wasm-bindgen {installed} is installed, but the crate uses {locked}; run `{install}`"
        );
    }
    Ok(())
}

/// The binaryen release used through npm when `wasm-opt` is not installed.
const BINARYEN_NPM: &str = "binaryen@134.0.0";

/// Runs `wasm-opt -Os` in place: the installed binaryen if there is one, otherwise binaryen
/// from npm (through `npx`), otherwise nothing.
fn optimize(wasm: &Path) -> Result<()> {
    let mut command = if Command::new("wasm-opt").arg("--version").output().is_ok() {
        Command::new("wasm-opt")
    } else if npx()
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
    {
        println!("wasm-opt not found; using {BINARYEN_NPM} from npm");
        let mut command = npx();
        command.args(["--yes", "-p", BINARYEN_NPM, "wasm-opt"]);
        command
    } else {
        println!(
            "wasm-opt not found; skipping optimization (install binaryen for a smaller .wasm)"
        );
        return Ok(());
    };
    let status = command
        .arg(wasm)
        .args([
            "-Os",
            // The WebAssembly features rustc enables by default for wasm32-unknown-unknown.
            "--enable-bulk-memory",
            "--enable-nontrapping-float-to-int",
            "--enable-sign-ext",
            "--enable-mutable-globals",
            "--enable-reference-types",
            "--enable-multivalue",
            "-o",
        ])
        .arg(wasm)
        .status()
        .context("running wasm-opt")?;
    if !status.success() {
        bail!("wasm-opt failed: {status}");
    }
    Ok(())
}

/// `npx`, through cmd on Windows: Node's installer ships it as `npx.cmd`, which `Command` does
/// not find, and nvm-windows 2 as `npx.exe`; `cmd /C npx` runs either.
fn npx() -> Command {
    if cfg!(windows) {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "npx"]);
        cmd
    } else {
        Command::new("npx")
    }
}

pub fn workspace_version() -> Result<String> {
    let manifest = fs::read_to_string(root().join("Cargo.toml"))?;
    manifest
        .lines()
        .find_map(|l| l.strip_prefix("version = \""))
        .map(|v| v.trim_end_matches('"').to_owned())
        .context("no version in Cargo.toml")
}

fn write_package(out: &Path) -> Result<()> {
    let package = format!(
        r#"{{
  "name": "jlens-wasm",
  "version": "{version}",
  "description": "JSONata in WebAssembly, with evaluation audits and schema-driven autocomplete",
  "license": "MIT",
  "repository": {{
    "type": "git",
    "url": "git+https://github.com/thkprado/jlens.git",
    "directory": "crates/jlens-wasm"
  }},
  "homepage": "https://thkprado.github.io/jlens/",
  "bugs": "https://github.com/thkprado/jlens/issues",
  "type": "module",
  "main": "./{OUT_NAME}.js",
  "types": "./{OUT_NAME}.d.ts",
  "exports": {{
    ".": {{
      "types": "./{OUT_NAME}.d.ts",
      "default": "./{OUT_NAME}.js"
    }},
    "./global": {{
      "types": "./{OUT_NAME}.global.d.ts",
      "default": "./{OUT_NAME}.global.js"
    }},
    "./{OUT_NAME}.global.js": "./{OUT_NAME}.global.js",
    "./{OUT_NAME}_bg.wasm": "./{OUT_NAME}_bg.wasm"
  }},
  "files": [
    "{OUT_NAME}.js",
    "{OUT_NAME}.d.ts",
    "{OUT_NAME}_bg.wasm",
    "{OUT_NAME}_bg.wasm.d.ts",
    "{OUT_NAME}.global.js",
    "{OUT_NAME}.global.d.ts",
    "snippets/",
    "README.md",
    "LICENSE"
  ],
  "sideEffects": ["./{OUT_NAME}.global.js"],
  "keywords": ["jsonata", "json", "query", "transform", "wasm"]
}}
"#,
        version = workspace_version()?
    );
    fs::write(out.join("package.json"), package)?;
    fs::copy(
        root().join("crates/jlens-wasm/README.md"),
        out.join("README.md"),
    )?;
    fs::copy(root().join("LICENSE"), out.join("LICENSE"))?;
    Ok(())
}

fn gzip_len(bytes: &[u8]) -> Result<u64> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?.len() as u64)
}

/// Builds the package, then runs the JavaScript test suite in Node.js and in a headless
/// browser (Chrome, Chromium or Edge; set `JLENS_BROWSER` to choose the executable). With
/// `example`, also tests the shared addresses of `examples/web-editor` in Node.js, and checks
/// that the editor loads, evaluates its sample, restores a shared address with its schema
/// overrides (warning about a path the input lacks), and goes on with an input it cannot infer a
/// schema from, both from the repository and as `cargo xtask site` assembles it (this loads
/// CodeMirror from esm.sh, so it needs network access).
pub fn test(require_browser: bool, example: bool) -> Result<()> {
    build(false)?;
    let tests = root().join("crates/jlens-wasm/tests");

    let status = Command::new("node")
        .arg("--test")
        .arg(tests.join("node.test.mjs"))
        .status()
        .context("running node (Node.js 20 or later is required)")?;
    if !status.success() {
        bail!("the Node.js tests failed");
    }

    let Some(browser) = find_browser() else {
        if require_browser || example {
            bail!("no browser found; set JLENS_BROWSER to a Chrome, Chromium or Edge executable");
        }
        println!("no browser found; skipping the browser tests (set JLENS_BROWSER)");
        return Ok(());
    };
    let port = serve(root())?;

    for (url, what) in [
        (
            format!("http://127.0.0.1:{port}/crates/jlens-wasm/tests/browser.html"),
            "browser tests",
        ),
        (
            format!("http://127.0.0.1:{port}/crates/jlens-wasm/tests/browser.html?global"),
            "browser tests of jlens.global.js",
        ),
        // Neither a module nor a fetch: the package from one classic script.
        (
            file_url(&tests.join("file.html")),
            "jlens.global.js from file://",
        ),
    ] {
        let dump = dump_dom(&browser, &url)?;
        let log = dump
            .dom
            .split_once("<pre id=\"log\">")
            .and_then(|(_, rest)| rest.split_once("</pre>"))
            .map_or("", |(log, _)| log);
        print!("{}", unescape(log));
        if !dump.dom.contains("data-status=\"pass\"") {
            dump.print_log();
            bail!("the {what} failed in {} ({url})", browser.display());
        }
        println!("{what} passed ({})", browser.display());
    }

    if example {
        let status = Command::new("node")
            .arg("--test")
            .arg(root().join("examples/web-editor/share.test.mjs"))
            .status()
            .context("running node")?;
        if !status.success() {
            bail!("the tests of the web editor's shared addresses failed");
        }
        fs::write(root().join("target/editor-check.html"), EDITOR_CHECK)?;
        let url = format!(
            "http://127.0.0.1:{port}/target/editor-check.html?editor=/examples/web-editor/"
        );
        check_editor(&browser, &url)?;
        println!("web editor example loaded, evaluated its sample and restored a shared address");

        // The editor as the site serves it, without building the book.
        let site = root().join("target/site-editor-test");
        site::assemble_editor(&site.join("editor"))?;
        fs::write(site.join("editor-check.html"), EDITOR_CHECK)?;
        let port = serve(site)?;
        check_editor(
            &browser,
            &format!("http://127.0.0.1:{port}/editor-check.html?editor=/editor/"),
        )?;
        println!(
            "web editor of the site loaded, evaluated its sample and restored a shared address"
        );
    }
    Ok(())
}

/// A page that loads the web editor named by `?editor=` in a frame and copies its result once
/// the editor is ready, then loads it again from a shared address (`#s=`) and copies that result
/// and schema too; that expression calls the editor's host function `$try`, and the address
/// carries schema overrides. Two more addresses hold an input nested more levels than a schema
/// describes, and one nested more than jlens reads, which stopped the page (0.40 #62). The editor
/// evaluates in a Web Worker, and the headless browser's virtual time does not wait for a worker:
/// it would dump the page before the worker has loaded the package. A pending fetch holds virtual
/// time, so the page fetches until the editor is ready, and the server keeps each a while (`HOLD`).
const EDITOR_CHECK: &str = r#"<!doctype html>
<meta charset="utf-8">
<iframe id="editor"></iframe>
<iframe id="shared"></iframe>
<iframe id="deep"></iframe>
<iframe id="deeper"></iframe>
<pre id="result"></pre>
<pre id="shared-result"></pre>
<pre id="shared-schema"></pre>
<pre id="shared-warnings"></pre>
<pre id="deep-result"></pre>
<pre id="deeper-result"></pre>
<script type="module">
  const editor = new URLSearchParams(location.search).get("editor");
  async function pageOf(frame, src) {
    frame.src = src;
    for (let i = 0; i < 20000; i++) {
      const page = frame.contentDocument;
      if (page?.body?.dataset.ready === "true") return page;
      await fetch("?hold", { cache: "no-store" });
    }
    return null;
  }
  const $ = (id) => document.getElementById(id);
  const text = (page, id) => page?.getElementById(id).textContent ?? "(not ready)";
  $("result").textContent = text(await pageOf($("editor"), editor), "result");
  const { encodeShare } = await import(`${editor}share.js`);
  const fragment = await encodeShare({
    expression: '($n := name; $try(function() { $error("x") }, function($e) { $tag & ": " & $n }))',
    input: { name: "jlens" },
    bindings: { tag: "shared-ok" },
    overrides: { name: { label: "overrides-ok" }, nme: { label: "A misspelt path" } },
  });
  const shared = await pageOf($("shared"), editor + fragment);
  $("shared-result").textContent = text(shared, "result");
  $("shared-schema").textContent = text(shared, "schema");
  $("shared-warnings").textContent = text(shared, "overrides-warnings");
  const nested = (levels) => JSON.parse('{"a":'.repeat(levels) + '"jlens"' + "}".repeat(levels));
  for (const [id, levels] of [["deep", 100], ["deeper", 1001]]) {
    const state = { expression: "$x & '!'", input: nested(levels), bindings: { x: id, y: nested(levels) } };
    const page = await pageOf($(id), editor + (await encodeShare(state)));
    $(`${id}-result`).textContent = `${id}: ${text(page, "result")} [${text(page, "input-error")}]`;
  }
  document.body.dataset.ready = "true";
</script>
"#;

fn check_editor(browser: &Path, url: &str) -> Result<()> {
    let dump = dump_dom(browser, url)?;
    let dom = &dump.dom;
    let failure = if !dom.contains("data-ready=\"true\"") || !dom.contains("FREE_SHIPPING") {
        "did not load or evaluate its sample"
    } else if !dom.contains("shared-ok: jlens") {
        "did not restore a shared address, or call its host function"
    } else if !dom.contains("overrides-ok") {
        "did not apply the schema overrides of a shared address"
    } else if !dom.contains("did you mean name?") {
        "did not warn about an override path the input lacks"
    } else if !dom.contains("deep: \"deep!\" []") {
        "did not go on with an input nested more levels than a schema describes"
    } else if !dom.contains("[Input document: samples is not valid JSON: a value is nested")
        || !dom.contains("Binding y: samples is not")
    {
        "did not show the error of an input nested deeper than jlens reads, or stopped there"
    } else {
        return Ok(());
    };
    dump.print_log();
    // What each frame showed tells an error of jlens from an editor that was not ready.
    let shown = dom.split("<script").next().unwrap_or_default();
    println!("the page showed:\n{}", unescape(shown.trim()));
    bail!("the web editor {failure} ({url})")
}

/// What a headless browser returned: the DOM it dumped, and the last console messages and errors
/// it logged, which explain a page that did not finish or failed.
struct Dump {
    dom: String,
    log: Vec<String>,
}

impl Dump {
    fn print_log(&self) {
        print_browser_log(&self.log);
    }
}

fn print_browser_log(lines: &[String]) {
    if lines.is_empty() {
        println!("the browser logged no console messages or errors");
        return;
    }
    println!("last browser log lines:");
    for line in lines {
        println!("  {line}");
    }
}

/// Loads `url` in a headless browser and returns the DOM once the page has settled. Headless
/// browsers occasionally hang, so each attempt is bounded and retried once. A page whose body
/// still says `data-status="running"` was dumped before it finished, which virtual time allows
/// while the page waits on work it does not track (a WebAssembly compile, a worker): that is
/// retried once too, and returned as it is the second time, for the caller to report.
fn dump_dom(browser: &Path, url: &str) -> Result<Dump> {
    const ATTEMPTS: u32 = 2;
    for attempt in 1..=ATTEMPTS {
        match dump_dom_once(browser, url, Duration::from_secs(90))? {
            Some(dump) if dump.dom.contains("data-status=\"running\"") && attempt < ATTEMPTS => {
                println!(
                    "{} dumped {url} before the page finished (attempt {attempt})",
                    browser.display()
                );
            }
            Some(dump) => return Ok(dump),
            None => println!(
                "{} did not finish loading {url} (attempt {attempt})",
                browser.display()
            ),
        }
    }
    bail!("{} hung loading {url}", browser.display())
}

fn dump_dom_once(browser: &Path, url: &str, timeout: Duration) -> Result<Option<Dump>> {
    let profile = env::temp_dir().join(format!(
        "jlens-browser-test-{}-{}",
        std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis()
    ));
    let mut command = Command::new(browser);
    // CI runners (GitHub's Ubuntu images, containers) cannot start the browser sandbox.
    if env::var_os("CI").is_some() {
        command.arg("--no-sandbox");
    }
    let mut child = command
        .args([
            "--headless=new",
            "--disable-gpu",
            "--no-first-run",
            "--no-default-browser-check",
            "--virtual-time-budget=30000",
            "--dump-dom",
            // Console messages and errors go to stderr, to explain a page that never finishes.
            "--enable-logging=stderr",
            "--v=0",
        ])
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("running {}", browser.display()))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let mut stderr = child.stderr.take().expect("piped stderr");
    let log_reader = thread::spawn(move || {
        let mut log = Vec::new();
        let _ = stderr.read_to_end(&mut log);
        log
    });
    let started = Instant::now();
    let finished = loop {
        if child.try_wait()?.is_some() {
            break true;
        }
        if started.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            break false;
        }
        thread::sleep(Duration::from_millis(100));
    };
    let out = reader.join().unwrap_or_default();
    let log = log_reader.join().unwrap_or_default();
    // What the page logged last tells which step hung, or why it failed.
    let log = String::from_utf8_lossy(&log);
    let mut lines: Vec<String> = log
        .lines()
        .filter(|l| l.contains("CONSOLE") || l.contains("ERROR"))
        .map(str::to_owned)
        .collect();
    lines.drain(..lines.len().saturating_sub(15));
    if !finished {
        print_browser_log(&lines);
    }
    let _ = fs::remove_dir_all(&profile);
    Ok(finished.then(|| Dump {
        dom: String::from_utf8_lossy(&out).into_owned(),
        log: lines,
    }))
}

/// The `file://` address of `path`.
fn file_url(path: &Path) -> String {
    let path = path
        .to_string_lossy()
        .replace('\\', "/")
        .replace(' ', "%20");
    if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    }
}

fn unescape(html: &str) -> String {
    html.replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

fn find_browser() -> Option<PathBuf> {
    if let Some(path) = env::var_os("JLENS_BROWSER") {
        return Some(PathBuf::from(path));
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Some(base) = env::var_os(base) {
                let base = PathBuf::from(base);
                candidates.push(base.join("Google/Chrome/Application/chrome.exe"));
                candidates.push(base.join("Microsoft/Edge/Application/msedge.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        candidates.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        candidates.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
    } else {
        for name in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ] {
            for dir in env::split_paths(&env::var_os("PATH").unwrap_or_default()) {
                candidates.push(dir.join(name));
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// How long the answer to a request that ends in `?hold` is kept, for a page that fetches until
/// something else is ready. Virtual time passes between one fetch and the next, and each takes a
/// port: answered at once, they spent the 30 s of `--virtual-time-budget` in 7 s where esm.sh was
/// slow, and the page was dumped before the editor was ready. Kept so, they last over a minute.
/// The timers of a page need some to pass too, so no fetch is kept until the end.
const HOLD: Duration = Duration::from_millis(50);

/// Serves the files under `dir` over HTTP on a free local port, from a background thread.
pub fn serve(dir: PathBuf) -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let dir = dir.clone();
            thread::spawn(move || {
                let _ = respond(stream, &dir);
            });
        }
    });
    Ok(port)
}

/// Whether `relative` names a file below the served folder, checked before anything is read:
/// no `..`, no root, and on Windows no drive, share or device (`C:/`, a backslash, a colon).
fn below(relative: &str) -> bool {
    !relative.contains(['\\', ':'])
        && Path::new(relative)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn respond(mut stream: TcpStream, dir: &Path) -> Result<()> {
    let mut request = String::new();
    BufReader::new(&stream).read_line(&mut request)?;
    let path = request.split_whitespace().nth(1).unwrap_or("/");
    if path.ends_with("?hold") {
        thread::sleep(HOLD);
    }
    let path = path.split(['?', '#']).next().unwrap_or("/");
    let relative = path.trim_start_matches('/');
    let safe = below(relative);
    let mut file = dir.join(relative);
    if safe && file.is_dir() {
        file = file.join("index.html");
    }
    match safe.then(|| fs::read(&file)) {
        Some(Ok(body)) => {
            let content_type = match file.extension().and_then(|e| e.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js" | "mjs") => "text/javascript; charset=utf-8",
                Some("wasm") => "application/wasm",
                Some("json") => "application/json",
                Some("css") => "text/css",
                Some("jsonata" | "txt" | "md") => "text/plain; charset=utf-8",
                _ => "application/octet-stream",
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            stream.write_all(&body)?;
        }
        _ => {
            write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
        }
    }
    Ok(())
}

/// Serves the repository, or with `site` the site built by `cargo xtask site`, and prints the
/// address of the web editor.
pub fn serve_forever(site: bool) -> Result<()> {
    if site {
        let dir = site::dir();
        if !dir.join("index.html").is_file() {
            bail!("{} is not built; run `cargo xtask site`", dir.display());
        }
        let port = serve(dir)?;
        println!("serving the site at http://127.0.0.1:{port}/");
        println!("web editor: http://127.0.0.1:{port}/editor/");
    } else {
        let port = serve(root())?;
        println!("serving the repository at http://127.0.0.1:{port}/");
        println!("web editor: http://127.0.0.1:{port}/examples/web-editor/");
    }
    println!("press Ctrl+C to stop");
    loop {
        thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What wasm-bindgen generates for one class.
    const CLASS: &str = "\
export class Document {
    __destroy_into_raw() {
        const ptr = this.__wbg_ptr;
        this.__wbg_ptr = 0;
        DocumentFinalization.unregister(this);
        return ptr;
    }
    free() {
        const ptr = this.__destroy_into_raw();
        wasm.__wbg_document_free(ptr, 0);
    }
    /**
     * @param {Document} other
     */
    same(text, other) {
        const ptr0 = passStringToWasm0(text, wasm.__wbindgen_malloc, wasm.__wbindgen_realloc);
        _assertClass(other, Document);
        const ret = wasm.document_same(this.__wbg_ptr, ptr0, len0, other.__wbg_ptr);
        return ret;
    }
}
const DocumentFinalization = (typeof FinalizationRegistry === 'undefined')
    ? { register: () => {}, unregister: () => {} }
    : new FinalizationRegistry(ptr => wasm.__wbg_document_free(ptr, 1));
function _assertClass(instance, klass) {
    if (!(instance instanceof klass)) {
        throw new Error(`expected instance of ${klass.name}`);
    }
}
";

    #[test]
    fn a_method_asks_whether_its_objects_live_before_it_allocates() {
        let module = refuse_freed(CLASS).unwrap();
        for part in [
            "    same(text, other) {
        _assertLive(this, Document);
        const ptr0 = ",
            "        this.__wbg_ptr = 0;
        return DocumentFinalization.unregister(this) ? ptr : 0;
",
            "        if (ptr) wasm.__wbg_document_free(ptr, 1);\n",
            "unregister: () => true }",
            "    _assertLive(instance, klass);\n",
        ] {
            assert_eq!(module.matches(part).count(), 1, "{part} in {module}");
        }
        assert_eq!(module.matches("_assertLive(this").count(), 1, "{module}");
    }

    #[test]
    fn another_shape_of_the_generated_module_stops_the_build() {
        for (from, to) in [
            ("_free(ptr, 0)", "_free(ptr)"),
            ("Finalization.unregister(this)", "Finalization.delete(this)"),
            ("unregister: () => {}", "unregister() {}"),
            ("expected instance of", "expected an instance of"),
            ("_assertClass(other, Document);", ""),
            ("export class", "class"),
            (
                "wasm.document_same(this.__wbg_ptr",
                "wasm.document_same(this",
            ),
        ] {
            let module = CLASS.replace(from, to);
            assert_ne!(module, CLASS, "{from}");
            assert!(refuse_freed(&module).is_err(), "{from} → {to}");
        }
    }

    #[test]
    fn only_names_below_the_folder_are_served() {
        for served in ["", "index.html", "crates/jlens-wasm/pkg/jlens_wasm.js"] {
            assert!(below(served), "{served}");
        }
        for refused in [
            "..",
            "a/../../b",
            "./a",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "C:Windows",
            "a\\..\\..\\b",
            "//host/share/a",
            "a/b:stream",
        ] {
            assert!(!below(refused), "{refused}");
        }
    }
}
