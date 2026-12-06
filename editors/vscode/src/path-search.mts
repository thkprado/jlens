// The search of a program on the `PATH`, kept apart from VS Code so that it can be tested alone
// (test/path-search.test.mjs).

import * as path from "node:path";

/**
 * The first `name` that `usable` accepts in the folders of `pathVariable`, as a shell finds a
 * program. On Windows a folder may be quoted (`"C:\Program Files\jlens"`): the quotes are not
 * part of it.
 */
export function searchPath(
  pathVariable: string,
  name: string,
  platform: NodeJS.Platform,
  usable: (file: string) => boolean,
): string | undefined {
  const join = platform === "win32" ? path.win32.join : path.posix.join;
  for (let dir of pathVariable.split(platform === "win32" ? ";" : ":")) {
    if (platform === "win32") {
      dir = dir.trim().replace(/^"(.*)"$/, "$1");
    }
    if (!dir) {
      continue;
    }
    const candidate = join(dir, name);
    if (usable(candidate)) {
      return candidate;
    }
  }
  return undefined;
}
