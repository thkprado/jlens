// The jlens web editor: a JSONata editor with completion and diagnostics driven by the input
// document, live evaluation, and an explanation and audit tree of every result.
//
// Serve the repository root (`cargo xtask serve`) after building the package (`cargo xtask
// wasm`), then open /examples/web-editor/. The import map of index.html maps `jlens-wasm` to the
// package; `cargo xtask site` rewrites that entry for the site. Evaluation runs in a Web Worker
// (worker.js), so that a slow expression never blocks typing.

import { closeBrackets, closeBracketsKeymap, completionKeymap } from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { json, jsonParseLinter } from "@codemirror/lang-json";
import {
  bracketMatching,
  ensureSyntaxTree,
  foldGutter,
  foldKeymap,
  indentOnInput,
  syntaxHighlighting,
} from "@codemirror/language";
import { lintKeymap, linter } from "@codemirror/lint";
import { Compartment, EditorState } from "@codemirror/state";
import { EditorView, highlightActiveLine, keymap, lineNumbers } from "@codemirror/view";

import init, { LanguageService, inferSchema, missingOverridePaths, version } from "jlens-wasm";
import { renderAudit, renderExplanation, spansOf } from "./audit-view.js";
import { domainValues } from "./domains.js";
import { hostDeclarations } from "./host-functions.js";
import { highlightStyle, jlensExtensions } from "./jlens-codemirror.js";
import { samples } from "./samples.js";
import { MAX_ADDRESS, decodeShare, encodeShare } from "./share.js";

const $ = (id) => document.getElementById(id);

await init();
$("status").textContent = `jlens ${version()} (WebAssembly)`;

/** The state in the address: a shared one (`#s=...`), the example it names, or `null`. */
async function fromAddress() {
  try {
    const shared = await decodeShare(location.hash);
    if (shared) {
      inputTexts(shared); // throws for a value nested deeper than the page can write
      return { id: "", ...shared };
    }
  } catch (err) {
    $("share-status").textContent = `This shared address is damaged: ${err.message}`;
  }
  return samples.find((s) => `#${s.id}` === location.hash) ?? null;
}

const initial = (await fromAddress()) ?? samples[0];
let input = initial.input;
let bindings = initial.bindings;
let overrides = initial.overrides ?? {};
let service = new LanguageService();
let schema = null;

/**
 * Rebuilds the language service from the input document, the bindings and the schema overrides.
 * What `inferSchema` rejects (malformed overrides, a value nested more than 1,000 levels) is shown
 * as the panel's error and left out, so that the editor goes on with the rest.
 */
function updateService() {
  const errors = [];
  const invalid = new Set();
  /**
   * The schema of `value`, from the field `id`; `null`, which declares that nothing is known
   * of it, when it has none.
   */
  const schemaOf = (value, what, id) => {
    try {
      return inferSchema([value]);
    } catch (err) {
      errors.push(`${what}: ${err.message}`);
      invalid.add(id);
      return null;
    }
  };
  let missing = [];
  try {
    schema = inferSchema([input], overrides);
    missing = missingOverridePaths([input], overrides);
  } catch (err) {
    schema = schemaOf(input, "Input document", "input");
    if (schema) {
      errors.push(err.message); // "invalid overrides: ..."
      invalid.add("overrides");
    }
  }
  const variables = Object.fromEntries(
    Object.entries(bindings).map(([name, value]) => [
      name,
      schemaOf(value, `Binding ${name}`, "bindings"),
    ]),
  );
  service.free();
  service = new LanguageService({ schema, variables, functions: hostDeclarations });
  showMissingPaths(missing);
  showInputErrors(errors, invalid);
  $("schema").textContent = schema ? JSON.stringify(schema, null, 2) : "";
}

/**
 * Shows the errors of the JSON fields and marks the tabs of those that have one, `invalid`, as only
 * one of the three is in view.
 */
function showInputErrors(errors, invalid) {
  $("input-error").textContent = errors.join("; ");
  for (const [id, { view }] of Object.entries(fields)) {
    view.dispatch({ effects: validity.reconfigure(ariaInvalid(invalid.has(id))) });
    $(`tab-${id}`).classList.toggle("invalid", invalid.has(id));
  }
}

/**
 * Warns about the override paths the input lacks: they are declared as new fields, which is also
 * what a misspelt path does. Warnings do not stop sharing.
 */
function showMissingPaths(missing) {
  $("overrides-warnings").replaceChildren(
    ...missing.map(({ path, suggestion }) => {
      const item = document.createElement("li");
      item.textContent = suggestion
        ? `${path} is not in the input; did you mean ${suggestion}?`
        : `${path} is not in the input; declared as a new field.`;
      return item;
    }),
  );
}

function select(span) {
  editor.dispatch({ selection: { anchor: span.start, head: span.end }, scrollIntoView: true });
  editor.focus();
}

// The worker that evaluates, started on first use. Import maps do not apply to workers, so it
// receives the address of the package in its own.
const workerUrl = new URL("worker.js", import.meta.url);
workerUrl.searchParams.set("jlens", import.meta.resolve("jlens-wasm"));
let worker = null;
let busy = false;
let latest = 0;

/** Shows an evaluation's reply in the result, explanation and audit panels. */
function show(reply) {
  const { error } = reply;
  if (error) {
    $("result").textContent = error.code ? `${error.code}: ${error.message}` : error.message;
    $("result").className = "error";
  } else {
    $("result").textContent =
      reply.result === undefined ? "(undefined)" : JSON.stringify(reply.result, null, 2);
    $("result").className = "";
  }
  if (reply.audit) {
    renderExplanation($("explanation"), reply.explanation, select, spansOf(reply.audit));
    renderAudit($("audit"), reply.audit, select);
    $("status").textContent = `jlens ${version()} · evaluated in ${reply.elapsed.toFixed(1)} ms`;
  } else {
    $("status").textContent = `jlens ${version()} · not evaluated`;
  }
  // Without an audit, the explanation and the tree beside the error are still the last ones.
  $("output-panel").classList.toggle("stale", !reply.audit);
  document.body.dataset.ready = "true";
}

/**
 * Evaluates the expression in the worker. An evaluation still running is dropped: its worker is
 * terminated and replaced, so the reply always belongs to the latest expression.
 */
function evaluate() {
  if (busy) {
    worker.terminate();
    worker = null;
  }
  if (!worker) {
    const current = new Worker(workerUrl, { type: "module" });
    current.onmessage = ({ data }) => {
      const reply = JSON.parse(data); // JSON text: see worker.js
      if (current !== worker || reply.id !== latest) return;
      busy = false;
      show(reply);
    };
    current.onerror = (event) => {
      if (current !== worker) return;
      worker = null;
      busy = false;
      show({ error: { message: event.message || "The evaluation worker failed to start." } });
    };
    worker = current;
  }
  try {
    const request = {
      id: ++latest,
      source: editor.state.doc.toString(),
      input,
      bindings,
      level: $("level").value,
    };
    worker.postMessage(JSON.stringify(request));
    busy = true;
  } catch (err) {
    // `JSON.stringify` does not write a value nested thousands of levels.
    show({ error: { message: `The input document or a binding cannot be evaluated: ${err.message}` } });
  }
}

let timer;
function schedule() {
  $("share-status").textContent = "";
  clearTimeout(timer);
  timer = setTimeout(evaluate, 150);
}

// The editor's colors come from the page's CSS variables, so they follow its light and dark
// modes. A CodeMirror theme takes precedence over CodeMirror's base theme, which a plain
// stylesheet does not: the base theme would otherwise draw a black cursor on the dark background.
const editorTheme = EditorView.theme({
  "&": { backgroundColor: "var(--panel)", color: "var(--text)" },
  ".cm-scroller": {
    fontFamily: 'ui-monospace, "Cascadia Code", Menlo, Consolas, monospace',
    fontSize: "13px",
    lineHeight: "1.5",
  },
  ".cm-content": { caretColor: "var(--caret)" },
  ".cm-cursor, .cm-dropCursor": { borderLeft: "2px solid var(--caret)" },
  ".cm-gutters": {
    backgroundColor: "var(--code-bg)",
    color: "var(--muted)",
    borderRight: "1px solid var(--border)",
  },
  ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--accent) 8%, transparent)" },
  ".cm-activeLineGutter": {
    backgroundColor: "color-mix(in srgb, var(--accent) 16%, transparent)",
    color: "var(--text)",
  },
  "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection": {
    backgroundColor: "color-mix(in srgb, var(--accent) 30%, transparent)",
  },
  "&.cm-focused": { outline: "none" },
  ".cm-foldPlaceholder": {
    backgroundColor: "var(--code-bg)",
    border: "1px solid var(--border)",
    color: "var(--muted)",
  },
});

// Tells CodeMirror whether the page is dark, by the theme chosen in the header or else by the
// system's, so that its own defaults (tooltips, panels) match.
const chosenTheme = document.documentElement.dataset;
const systemDark = window.matchMedia("(prefers-color-scheme: dark)");
const colorScheme = new Compartment();
const schemeFlag = () => {
  const dark = chosenTheme.theme ? chosenTheme.theme === "dark" : systemDark.matches;
  return EditorView.theme({}, { dark });
};

/** What the editors of the expression and of the JSON fields have in common. */
const basics = () => [
  lineNumbers(),
  history(),
  bracketMatching(),
  closeBrackets(),
  keymap.of([...closeBracketsKeymap, ...defaultKeymap, ...historyKeymap, ...lintKeymap]),
  editorTheme,
  colorScheme.of(schemeFlag()),
  EditorView.lineWrapping,
];

const editor = new EditorView({
  doc: initial.expression,
  parent: $("expression"),
  extensions: [
    basics(),
    highlightActiveLine(),
    keymap.of(completionKeymap),
    jlensExtensions(() => service, $("signature"), { values: domainValues }),
    EditorView.updateListener.of((update) => {
      if (update.docChanged) schedule();
    }),
  ],
});

// The JSON fields: the input document, the bindings and the schema overrides, by the id of their
// element, with the name each has for a screen reader.
const fields = {
  input: { label: "Input document (JSON)" },
  bindings: { label: "Bindings (a JSON object of variables)" },
  overrides: { label: "Schema overrides (a JSON object of settings by path)" },
};
const validity = new Compartment();
const ariaInvalid = (invalid) => EditorView.contentAttributes.of({ "aria-invalid": String(invalid) });

/** Where the syntax tree has its first error, or `null`. */
function syntaxErrorAt(state) {
  let at = null;
  ensureSyntaxTree(state, state.doc.length, 100)?.iterate({
    enter(node) {
      if (at === null && node.type.isError) at = node.from;
      return at === null;
    },
  });
  return at;
}

/**
 * Underlines the character where a text stops being JSON, its last one when it ends too soon. The
 * place comes from the syntax tree, as not every message of `JSON.parse` tells it. A blank text has
 * none to underline: `readInputs` tells whether it may be blank.
 */
function jsonErrors(view) {
  const { state } = view;
  if (!state.doc.toString().trim()) return [];
  return jsonParseLinter()(view).map((error) => {
    const from = Math.min(syntaxErrorAt(state) ?? error.from, state.doc.length - 1);
    return { ...error, from, to: from + 1 };
  });
}

/**
 * The state of a JSON field that shows `text`. A new state, instead of a change to the old one,
 * leaves nothing of the previous example to undo, and is not taken for typing.
 */
function fieldState(label, text) {
  return EditorState.create({
    doc: text,
    extensions: [
      basics(),
      foldGutter(),
      indentOnInput(),
      keymap.of(foldKeymap),
      json(),
      syntaxHighlighting(highlightStyle),
      linter(jsonErrors, { delay: 300 }),
      EditorView.contentAttributes.of({ "aria-label": label }),
      validity.of(ariaInvalid(false)),
      EditorView.updateListener.of((update) => {
        if (!update.docChanged) return;
        clearTimeout(timer);
        timer = setTimeout(readInputs, 300);
      }),
    ],
  });
}

for (const [id, field] of Object.entries(fields)) {
  field.view = new EditorView({ state: fieldState(field.label, ""), parent: $(id) });
}

/** Tells every editor whether the page is dark, when that may have changed. */
function updateScheme() {
  const effects = colorScheme.reconfigure(schemeFlag());
  for (const view of [editor, ...Object.values(fields).map((field) => field.view)]) {
    view.dispatch({ effects });
  }
}
systemDark.addEventListener("change", updateScheme);

// The choice is kept in this browser, and not in a shared address. index.html applies it before the
// first paint.
$("theme").value = chosenTheme.theme ?? "";
$("theme").addEventListener("change", () => {
  const theme = $("theme").value;
  if (theme) chosenTheme.theme = theme;
  else delete chosenTheme.theme;
  updateScheme();
  try {
    if (theme) localStorage.setItem("jlens-editor-theme", theme);
    else localStorage.removeItem("jlens-editor-theme");
  } catch {
    // No access to the storage: the choice lasts as long as the page.
  }
});

/** The text of a JSON field. */
const textOf = (id) => fields[id].view.state.doc.toString();

/** Parses the text of a JSON field. */
function readJson(id, what) {
  try {
    return JSON.parse(textOf(id));
  } catch (err) {
    throw new Error(`${what}: ${err.message}`);
  }
}

/** Parses a JSON field that holds an object; an empty one is `{}`. */
function readObject(id, what) {
  const parsed = textOf(id).trim() ? readJson(id, what) : {};
  if (parsed === null || typeof parsed !== "object" || Array.isArray(parsed)) {
    throw new Error(`${what} must be a JSON object.`);
  }
  return parsed;
}

/** Reads the input document, the bindings and the schema overrides from their fields. */
function readInputs() {
  let reading = "input";
  try {
    input = readJson("input", "Input document");
    reading = "bindings";
    bindings = readObject("bindings", "Bindings");
    reading = "overrides";
    overrides = readObject("overrides", "Schema overrides");
  } catch (err) {
    showInputErrors([err.message], new Set([reading]));
    return;
  }
  updateService();
  schedule();
}

/** The texts of the input document, the bindings and the schema overrides, by field. */
function inputTexts({ input, bindings, overrides }) {
  const text = (value) => JSON.stringify(value, null, 2);
  return { input: text(input), bindings: text(bindings), overrides: text(overrides) };
}

/** Shows the input document, the bindings and the schema overrides in their fields. */
function showInputs() {
  const texts = inputTexts({ input, bindings, overrides });
  for (const [id, { label, view }] of Object.entries(fields)) view.setState(fieldState(label, texts[id]));
}

/** Replaces the expression, the input, the bindings and the overrides with an example's. */
function loadSample(sample) {
  input = sample.input;
  bindings = sample.bindings;
  overrides = sample.overrides ?? {};
  showInputs();
  updateService();
  editor.dispatch({ changes: { from: 0, to: editor.state.doc.length, insert: sample.expression } });
}

// A shared state is no example: the selector shows "Shared" until another is chosen.
$("sample").append(new Option("Shared", ""));
$("sample").options[0].hidden = true;
for (const sample of samples) $("sample").append(new Option(sample.label, sample.id));
$("sample").value = initial.id;
$("sample").addEventListener("change", () => {
  const sample = samples.find((s) => s.id === $("sample").value);
  if (!sample) return;
  window.history.replaceState(null, "", `#${sample.id}`); // `history` is CodeMirror's here
  loadSample(sample);
});

showInputs();
$("level").addEventListener("change", evaluate);

// An address pasted into this tab changes only the fragment: nothing reloads.
window.addEventListener("hashchange", async () => {
  $("share-status").textContent = "";
  const state = await fromAddress();
  if (!state) return;
  $("sample").value = state.id;
  loadSample(state);
});

/** Puts the expression, the input, the bindings and the overrides in the address, and copies it. */
async function share() {
  const status = $("share-status");
  if ($("input-error").textContent) {
    status.textContent = "Correct the input document, the bindings or the schema overrides first.";
    return;
  }
  const expression = editor.state.doc.toString();
  const fragment = await encodeShare({ expression, input, bindings, overrides });
  const address = new URL(fragment, location.href).href;
  if (address.length > MAX_ADDRESS) {
    const kb = (address.length / 1000).toFixed(1);
    status.textContent = `Too large to share: the address would be ${kb} KB, and some tools cut addresses beyond 8 KB.`;
    return;
  }
  window.history.replaceState(null, "", fragment);
  $("sample").value = "";
  try {
    await navigator.clipboard.writeText(address);
    status.textContent = "Address copied.";
  } catch {
    status.textContent = "The address bar holds the shared address.";
  }
}
$("share").addEventListener("click", share);

// Each tab list shows one of its panels, chosen by a click or by the arrow, Home and End keys.
for (const list of document.querySelectorAll("[role=tablist]")) {
  const tabs = [...list.querySelectorAll("[role=tab]")];
  const choose = (tab) => {
    for (const other of tabs) {
      const selected = other === tab;
      other.setAttribute("aria-selected", String(selected));
      other.tabIndex = selected ? 0 : -1;
      $(other.getAttribute("aria-controls")).hidden = !selected;
    }
  };
  for (const tab of tabs) tab.addEventListener("click", () => choose(tab));
  list.addEventListener("keydown", (event) => {
    const at = tabs.indexOf(event.target);
    const to = { ArrowLeft: at - 1, ArrowRight: at + 1, Home: 0, End: -1 }[event.key];
    if (at < 0 || to === undefined) return;
    event.preventDefault();
    const tab = tabs.at(to % tabs.length);
    choose(tab);
    tab.focus();
  });
}

updateService();
evaluate();
