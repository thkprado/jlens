// The arguments of the server program, kept apart from VS Code so that they can be tested alone
// (test/server-args.test.mjs).

/**
 * The arguments `jlens` runs the language server with. In a workspace VS Code does not trust,
 * `--untrusted`: the server then reads schemas only from files inside each workspace folder.
 */
export function serverArgs(trusted: boolean): string[] {
  return trusted ? ["lsp"] : ["lsp", "--untrusted"];
}
