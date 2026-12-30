//! `cargo xtask wasm` and `cargo xtask wasm-test`: the browser package.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use std::{env, fs, thread};

use anyhow::{Context, Result, bail};

use crate::browser::{Browser, Kind, file_url};
use crate::serve::Server;
use crate::{root, site, wasm_global};

/// Upper bound for the gzipped `.wasm` of a release build, in bytes. Raise it deliberately, and
/// give the reason in the plan's `docs/notes/perf-X.Y.md`, where each release writes its size
/// (`docs/notes/perf-0.37.md` has them from 0.20 on, and what the module is made of).
///
/// 600 KiB from phase 7 to 0.33.0 (583 KiB then); 640 KiB from plan 0.34, whose typing
/// brought it to 602 KiB at #9, to 0.36 #23, whose fixes brought it to 640.01 KiB; 680 KiB from
/// then to 0.38 #4, whose limits brought it to 681.8 KiB; 720 KiB from then to 0.39 #19, whose
/// audits brought it to 720.01 KiB; 760 KiB from then to 0.40 #56, where the limits and checks of
/// 0.40's two reviews (#29 to #37, #51 to #56) had brought it to 760.2 KiB; 800 KiB from then to
/// 0.41 #28, which left it at 799.4 KiB, before what #18 and the items after it add; 840 KiB since.
const SIZE_BUDGET_GZIP: u64 = 840 * 1024;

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

/// Builds the package, checks its TypeScript declarations, then runs its test suite
/// (`crates/jlens-wasm/tests/suite.mjs`):
/// - in Node.js, and on macOS in the shell of Safari's engine;
/// - in a page and in a worker of each headless browser: Chrome, Chromium or Edge, and Firefox
///   (`JLENS_BROWSER` and `JLENS_FIREFOX` choose the executables). One that is not installed is
///   left out, unless `require_browser`.
///
/// With `example`, also tests the shared addresses of `examples/web-editor` in Node.js, and checks
/// that the editor loads, evaluates its sample, restores a shared address with its schema
/// overrides (warning about a path the input lacks), and goes on with an input it cannot infer a
/// schema from, both from the repository and as `cargo xtask site` assembles it (this loads
/// CodeMirror from esm.sh, so it needs network access).
///
/// Without `types`, the declarations are not checked: their check runs a compiler from npm, which
/// the job that publishes the package has no need of, as CI passed for that commit (release.yml).
pub fn test(require_browser: bool, example: bool, types: bool) -> Result<()> {
    build(false)?;
    if types {
        check_types()?;
    }
    let tests = root().join("crates/jlens-wasm/tests");

    // Each file is a process of its own, and they run at once.
    let mut files = vec!["node.test.mjs", "global.test.mjs"];
    if cfg!(target_os = "macos") {
        files.push("safari.test.mjs");
    }
    node_tests(files.iter().map(|file| tests.join(file)))
        .context("the Node.js tests failed (Node.js 22 or later is required)")?;

    let chromium = Browser::find(Kind::Chromium);
    let firefox = Browser::find(Kind::Firefox);
    for (kind, found) in [
        (Kind::Chromium, chromium.is_some()),
        (Kind::Firefox, firefox.is_some()),
    ] {
        if found {
            continue;
        }
        let (name, variable) = (kind.name(), kind.variable());
        if require_browser || (example && kind == Kind::Chromium) {
            bail!("{name} not found; set {variable} to the executable");
        }
        println!("{name} not found; skipping its tests (set {variable})");
    }
    let page = |query: &str| format!("/crates/jlens-wasm/tests/browser.html{query}");
    // The module and the classic script, in a page and in a worker: a page of Chrome's compiles
    // the classic script's module on its thread, which Chrome limits.
    let in_chromium = [page(""), page("?global"), page("?worker")];
    let in_firefox = [page(""), page("?global&worker")];
    // The two at once, but each page after the one before it: a page fills up to 4 GiB.
    let failures: Vec<String> = thread::scope(|scope| {
        let runs = [
            chromium.as_ref().map(|b| (b, &in_chromium[..])),
            firefox.as_ref().map(|b| (b, &in_firefox[..])),
        ]
        .into_iter()
        .flatten()
        .map(|(browser, pages)| scope.spawn(move || test_in(browser, pages)))
        .collect::<Vec<_>>();
        runs.into_iter()
            .filter_map(|run| run.join().expect("a browser's thread").err())
            .map(|failure| format!("{failure:#}"))
            .collect()
    });
    if !failures.is_empty() {
        bail!("{}", failures.join("\n\n"));
    }

    if let (true, Some(browser)) = (example, &chromium) {
        node_tests([root().join("examples/web-editor/share.test.mjs")])
            .context("the tests of the web editor's shared addresses failed")?;
        fs::write(root().join("target/editor-check.html"), EDITOR_CHECK)?;
        check_editor(
            browser,
            root(),
            "/target/editor-check.html?editor=/examples/web-editor/",
        )?;
        println!("web editor example loaded, evaluated its sample and restored a shared address");

        // The editor as the site serves it, without building the book.
        let site = root().join("target/site-editor-test");
        site::assemble_editor(&site.join("editor"))?;
        fs::write(site.join("editor-check.html"), EDITOR_CHECK)?;
        check_editor(browser, site, "/editor-check.html?editor=/editor/")?;
        println!(
            "web editor of the site loaded, evaluated its sample and restored a shared address"
        );
    }
    Ok(())
}

/// The TypeScript release, from npm, that checks the package's declarations.
const TYPESCRIPT_NPM: &str = "typescript@7.1.2";

/// Compiles `tests/types.ts`, which uses the package's declarations, with TypeScript from npm
/// (through `npx`), and writes nothing.
fn check_types() -> Result<()> {
    const FILE: &str = "crates/jlens-wasm/tests/types.ts";
    let status = npx()
        .current_dir(root())
        .args(["--yes", "-p", TYPESCRIPT_NPM, "tsc", "--noEmit", "--strict"])
        .args(["--target", "es2022", "--module", "es2022"])
        .args(["--moduleResolution", "bundler"])
        .args(["--lib", "es2022,dom,esnext.disposable"])
        .arg(FILE)
        .status()
        .context("running npx, which comes with Node.js")?;
    if !status.success() {
        bail!("the check of the TypeScript declarations ({FILE}) failed: {status}");
    }
    println!("{FILE} compiles with {TYPESCRIPT_NPM}");
    Ok(())
}

fn node_tests(files: impl IntoIterator<Item = PathBuf>) -> Result<()> {
    let status = Command::new("node")
        .arg("--test")
        .args(files)
        .status()
        .context("running node")?;
    if !status.success() {
        bail!("node --test ended with {status}");
    }
    Ok(())
}

/// Runs the suite in `pages`, one after the other, then the package from `file://`, where a page
/// has neither modules nor fetch.
fn test_in(browser: &Browser, pages: &[String]) -> Result<()> {
    let server = Server::start(root())?;
    let from_disk = format!(
        "{}?{}",
        file_url(&root().join("crates/jlens-wasm/tests/file.html")),
        server.url("")
    );
    for url in pages.iter().map(|p| server.url(p)).chain([from_disk]) {
        let started = Instant::now();
        let log = browser.run(&server, &url)?;
        let took = started.elapsed().as_secs();
        // The last line counts the cases.
        let counted = log.lines().last().unwrap_or_default();
        println!("{url} in {browser}: {counted} ({took} s)");
    }
    Ok(())
}

/// A page that loads the web editor named by `?editor=` in a frame and tells its result once the
/// editor is ready, then loads it again from a shared address (`#s=`) and tells that result and
/// schema too; that expression calls the editor's host function `$try`, and the address carries
/// schema overrides. Two more addresses hold an input nested more levels than a schema describes,
/// and one nested more than jlens reads, which stopped the page (0.40 #62).
const EDITOR_CHECK: &str = r#"<!doctype html>
<meta charset="utf-8">
<iframe id="editor"></iframe>
<iframe id="shared"></iframe>
<iframe id="deep"></iframe>
<iframe id="deeper"></iframe>
<script type="module">
  const editor = new URLSearchParams(location.search).get("editor");
  const post = (path, body) => fetch(path, { method: "POST", body });
  async function pageOf(id, src) {
    await post("/progress", `loading the editor in the frame "${id}"`);
    const frame = document.getElementById(id);
    frame.src = src;
    for (const until = Date.now() + 60_000; Date.now() < until; ) {
      const page = frame.contentDocument;
      if (page?.body?.dataset.ready === "true") return page;
      await new Promise((done) => setTimeout(done, 50));
    }
    throw new Error(`the editor was not ready in the frame "${id}" after 60 s`);
  }
  const shown = [];
  const tell = (page, ...ids) => {
    for (const id of ids) shown.push(`${id}: ${page.getElementById(id).textContent}`);
  };
  async function check() {
    tell(await pageOf("editor", editor), "result");
    const { encodeShare } = await import(`${editor}share.js`);
    const fragment = await encodeShare({
      expression: '($n := name; $try(function() { $error("x") }, function($e) { $tag & ": " & $n }))',
      input: { name: "jlens" },
      bindings: { tag: "shared-ok" },
      overrides: { name: { label: "overrides-ok" }, nme: { label: "A misspelt path" } },
    });
    tell(await pageOf("shared", editor + fragment), "result", "schema", "overrides-warnings");
    const nested = (levels) => JSON.parse('{"a":'.repeat(levels) + '"jlens"' + "}".repeat(levels));
    for (const [id, levels] of [["deep", 100], ["deeper", 1001]]) {
      const state = { expression: "$x & '!'", input: nested(levels), bindings: { x: id, y: nested(levels) } };
      tell(await pageOf(id, editor + (await encodeShare(state))), "result", "input-error");
    }
  }
  check().then(() => post("/passed", shown.join("\n")), (e) => post("/failed", [...shown, e].join("\n")));
</script>
"#;

fn check_editor(browser: &Browser, dir: PathBuf, path: &str) -> Result<()> {
    let server = Server::start(dir)?;
    let shown = browser.run(&server, &server.url(path))?;
    let failure = if !shown.contains("FREE_SHIPPING") {
        "did not evaluate its sample"
    } else if !shown.contains("shared-ok: jlens") {
        "did not restore a shared address, or call its host function"
    } else if !shown.contains("overrides-ok") {
        "did not apply the schema overrides of a shared address"
    } else if !shown.contains("did you mean name?") {
        "did not warn about an override path the input lacks"
    } else if !shown.contains("result: \"deep!\"\ninput-error: \n") {
        "did not go on with an input nested more levels than a schema describes"
    } else if !shown.contains("input-error: Input document: samples is not valid JSON: a value is")
        || !shown.contains("Binding y: samples is not")
    {
        "did not show the error of an input nested deeper than jlens reads, or stopped there"
    } else {
        return Ok(());
    };
    bail!("the web editor {failure} ({path}), which showed:\n{shown}")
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
}
