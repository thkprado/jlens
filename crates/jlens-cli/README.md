# jlens-cli

`jlens`: evaluate, check and explain [JSONata](https://jsonata.org/) expressions from the
command line. Part of [jlens](https://github.com/thkprado/jlens).

```sh
cargo binstall jlens-cli     # a prebuilt binary, from the GitHub release
cargo install jlens-cli      # or build it from source
```

On npm, `npx jlens-cli` runs the same release binary; the
[installation page](https://thkprado.github.io/jlens/getting-started/installation.html) lists
the other channels.

```text
$ jlens eval -i order.json '$sum(items.(price * qty))'
25

$ jlens eval -i order.json -f rule.jsonata --explain
result: false
✘ Worth a discount — $sum(items.(price * qty)) > 1000 → false (25 > 1000)
✘ Many units — $sum(items.qty) >= 10 → false (3 >= 10)
```

```sh
jlens eval --ndjson --filter -i orders.ndjson 'total > 1000'     # grep for JSON
jlens schema infer samples/*.json -o order.schema.json           # learn the structure
jlens check --schema order.schema.json -f rule.jsonata           # catch misspelt fields
jlens test tests/*.json                                          # run the rules' cases
jlens functions formatNumber                                     # built-in reference
```

| Command | Purpose |
|---|---|
| `jlens eval` | Evaluate against a document, a stream of documents (`--ndjson`), or nothing; filter, explain or audit |
| `jlens check` | Report syntax errors and unknown fields, for editors and CI (`--json`) |
| `jlens test` | Run files of cases (input, bindings, expected result or error code) |
| `jlens reads` | Print the fields that an expression may read of its input and of its variables |
| `jlens schema infer`, `jlens schema complete` | Infer a JSON Schema from samples; list completions |
| `jlens schema uses`, `jlens schema changes` | Print what an expression uses of its schema, and what a new version changed of it |
| `jlens schema result` | Print the type of an expression's result |
| `jlens functions`, `jlens errors` | Describe the built-in functions, and the error codes |
| `jlens ast` | Show the tokens or the syntax tree |
| `jlens lsp` | Run the language server, for editors |

The [CLI guide](https://thkprado.github.io/jlens/guides/cli.html) of the
[jlens book](https://thkprado.github.io/jlens/) documents every option and exit code. The
[web editor](https://thkprado.github.io/jlens/editor/) runs the same engine in your browser.

## License

MIT.
