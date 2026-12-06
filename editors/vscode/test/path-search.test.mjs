// The search of the server on the PATH (src/path-search.mts), run by Node without VS Code.

import assert from "node:assert/strict";
import { test } from "node:test";

import { searchPath } from "../src/path-search.mts";

test("a quoted Windows folder is searched without its quotes", () => {
  const files = new Set(["C:\\Program Files\\jlens\\jlens.exe"]);
  const found = searchPath(
    'C:\\Windows;"C:\\Program Files\\jlens";',
    "jlens.exe",
    "win32",
    (file) => files.has(file),
  );
  assert.equal(found, "C:\\Program Files\\jlens\\jlens.exe");
});

test("a file the search cannot use is skipped, as a shell skips it", () => {
  const usable = new Set(["/b/jlens"]);
  const seen = [];
  const found = searchPath("/a::/b", "jlens", "linux", (file) => {
    seen.push(file);
    return usable.has(file);
  });
  assert.equal(found, "/b/jlens");
  assert.deepEqual(seen, ["/a/jlens", "/b/jlens"], "empty folders are not searched");
  assert.equal(searchPath("", "jlens", "linux", () => true), undefined);
});
