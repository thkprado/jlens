// The server's arguments (src/server-args.mts), run by Node without VS Code.

import assert from "node:assert/strict";
import { test } from "node:test";

import { serverArgs } from "../src/server-args.mts";

test("an untrusted workspace starts the server with --untrusted", () => {
  assert.deepEqual(serverArgs(true), ["lsp"]);
  assert.deepEqual(serverArgs(false), ["lsp", "--untrusted"]);
});
