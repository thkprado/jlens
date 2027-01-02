# Sample documents

The JSONata examples of the book (`jsonata-example` blocks) run against these documents;
`cargo xtask doc-check` verifies every one of them.

| File | Contents |
|---|---|
| `address.json` | A person with an address, phone numbers and e-mail addresses |
| `invoice.json` | An account with orders of products |
| `library.json` | Books, loans and customers |

They come from the JSONata documentation and test suite (MIT license).

The folders hold the files that the commands of a page read, each at the page's own path: `guides/cli/`
has those of `docs/src/guides/cli.md`, and `jlens-cli/` those of the README of `crates/jlens-cli`. The
test `crates/jlens-cli/tests/guide.rs` runs the commands that the pages show in a copy of them, with the
files of `fixtures/` beside, and compares what each prints with what its page says.
