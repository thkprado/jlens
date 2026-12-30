//! # jlens-lsp
//!
//! A language server ([LSP](https://microsoft.github.io/language-server-protocol/)) for JSONata
//! expressions, built on the [`jlens_schema::LanguageService`]: completion of fields, variables
//! and functions, diagnostics (syntax errors, annotation problems, fields the schema does not
//! have), hover and signature help.
//!
//! Which schema, variables and host functions apply to which files is configured in a
//! `jlens.json` at the root of each workspace folder, mapping path patterns to settings:
//!
//! ```json
//! {
//!   "rules/**/*.jsonata": {
//!     "schema": "schemas/order.schema.json",
//!     "variables": {"minimum": {"type": "number"}},
//!     "functions": [{"name": "shipping", "signature": "<ns:n>", "summary": "Shipping cost"}]
//!   }
//! }
//! ```
//!
//! The [`config`] module reads these files; `jlens check` uses it too, and [`file`](mod@file) for the
//! text of every file that `jlens` reads. The `jlens lsp` command of
//! `jlens-cli` runs [`run_stdio`]. Embedders can run [`run`] on
//! another [`lsp_server::Connection`], such as an in-memory one.

pub mod config;
pub mod file;
mod pattern;
mod server;
mod stdio;
mod text;
mod uri;

pub use server::{Error, ExitBeforeShutdown, run, run_with};

/// Runs the server over standard input and output, until the client asks it to exit.
///
/// A message that cannot be read, as one that is no JSON or nests more than 127 levels deep, is
/// answered with an error, and the server goes on. Half a UTF-16 surrogate pair, which a text of the
/// editor's may hold and no Rust string does, is read as U+FFFD.
pub fn run_stdio() -> Result<(), Error> {
    run_stdio_with(config::Trust::Trusted)
}

/// Runs the server over standard input and output as [`run_stdio`] does, reading the schemas
/// as `trust` allows ([`run_with`]).
pub fn run_stdio_with(trust: config::Trust) -> Result<(), Error> {
    stdio::run(std::io::stdin(), std::io::stdout(), trust)
}
