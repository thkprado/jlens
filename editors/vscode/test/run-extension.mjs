// Runs test/extension/index.cjs in VS Code, on the workspace of fixtures/workspace, with the
// jlens built by `cargo build -p jlens-cli`, or the one named by JLENS_SERVER.
//
// With JLENS_VSIX, the path of a package built by `cargo xtask vscode`, the package is installed
// in VS Code instead, as a user installs it, and the tests run with the binary it bundles.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import {
  downloadAndUnzipVSCode,
  resolveCliArgsFromVSCodeExecutablePath,
  runTests,
} from "@vscode/test-electron";

const here = path.dirname(fileURLToPath(import.meta.url));
const repository = path.resolve(here, "../../..");
const vsix = process.env.JLENS_VSIX;
const launchArgs = [path.join(repository, "fixtures", "workspace"), "--disable-workspace-trust"];
let extensionDevelopmentPath = path.resolve(here, "..");
let extensionTestsEnv;

// Downloads VS Code, the latest version that the extension supports, unless .vscode-test has it.
//
// The library asks for the list of versions once, and for the archive three times with no wait in
// between: a network that fails for some seconds fails it. So it is called up to five times, with a
// longer wait each time. When none succeeds, Retry CI (.github/workflows/retry-ci.yml) knows it by
// the words of the last error, which the other attempts must not print.
async function downloadVSCode(extension) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await downloadAndUnzipVSCode({ extensionDevelopmentPath: extension });
    } catch (error) {
      if (attempt === 5) throw new Error(`VS Code was not downloaded: ${error}`);
      const seconds = attempt * 10;
      console.warn(`${error}; downloading VS Code again in ${seconds} s`);
      await sleep(seconds * 1000);
    }
  }
}

const vscodeExecutablePath = await downloadVSCode(extensionDevelopmentPath);

if (vsix) {
  const extensions = path.resolve(here, "..", ".vscode-test", "extensions-vsix");
  fs.rmSync(extensions, { recursive: true, force: true });
  const [cli, ...args] = resolveCliArgsFromVSCodeExecutablePath(vscodeExecutablePath);
  args.push(`--extensions-dir=${extensions}`, "--install-extension", path.resolve(vsix));
  // The CLI is a batch file on Windows, which only a shell runs. Node.js deprecates arguments
  // beside a shell (DEP0190), so the command goes whole, quoted here.
  const command = [cli, ...args].map((arg) => `"${arg}"`).join(" ");
  const install =
    process.platform === "win32"
      ? spawnSync(command, { stdio: "inherit", shell: true })
      : spawnSync(cli, args, { stdio: "inherit" });
  if (install.status !== 0) {
    throw new Error(`installing ${vsix} failed`);
  }
  launchArgs.push(`--extensions-dir=${extensions}`);
  // The tests run from a development extension, which must not be the one under test.
  extensionDevelopmentPath = path.join(here, "host");
  extensionTestsEnv = { JLENS_VSIX: vsix };
} else {
  launchArgs.push("--disable-extensions");
  extensionTestsEnv = {
    JLENS_SERVER:
      process.env.JLENS_SERVER ??
      path.join(repository, "target", "debug", process.platform === "win32" ? "jlens.exe" : "jlens"),
  };
}

await runTests({
  vscodeExecutablePath,
  extensionDevelopmentPath,
  extensionTestsPath: path.join(here, "extension", "index.cjs"),
  launchArgs,
  extensionTestsEnv,
});
