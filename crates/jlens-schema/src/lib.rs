//! # jlens-schema
//!
//! Structural metadata for JSON documents, and the JSONata language service built on it.
//!
//! * **Inference.** [`Schema::infer`] derives a [`Schema`] from sample documents. It records
//!   types, required and optional fields, array items, number ranges, string formats, small
//!   enumerations and examples.
//! * **Configuration.** [`Schema::apply_overrides`] adds descriptions, labels, allowed values and
//!   hidden fields. Schemas convert to and from JSON Schema 2020-12
//!   ([`Schema::to_json_schema`], [`Schema::from_json_schema`]), so they can be versioned and
//!   edited by hand. [`SchemaLoader`] reads one whose `$ref`s lead to other documents, which
//!   the application gives it, and reports the `$ref`s it could not follow.
//! * **Language service.** [`LanguageService`] offers completion, diagnostics (including
//!   references to fields that the schema does not have), hover and signature help for JSONata
//!   expressions. It types each part of an expression against the schema, following the
//!   evaluator's rules for paths, filters and variables.
//! * **What an expression uses.** [`LanguageService::uses`] tells what the schema says of each
//!   field an expression reads, in a form ([`Uses`]) that an application keeps and compares when
//!   the schema changes: [`Uses::changes`] tells what changed between two answers.
//! * **The fields of a schema.** [`Schema::fields`] lists each path with what completion and
//!   hover tell of it, and its own `x-` keywords ([`ListedField`]), for an application that
//!   builds its own list of attributes.
//! * **Renamed fields.** [`LanguageService::rename`] rewrites the steps of an expression that
//!   read the fields a new version of the schema renames, and lists where it cannot be sure.
//!
//! ```
//! use jlens_schema::{LanguageService, Schema};
//! use serde_json::json;
//!
//! let schema = Schema::infer(&[json!({
//!     "customer": {"login": "123", "name": "XYZ"},
//!     "items": [{"code": "1", "type": "apparel", "unitPrice": 10.0, "quantity": 2}]
//! })]);
//! let service = LanguageService::new(Some(schema));
//!
//! // Fields of the items, inside a filter:
//! let text = "items[ty";
//! let labels: Vec<_> = service.complete(text, text.len()).items.into_iter()
//!     .map(|i| i.label).collect();
//! assert_eq!(labels, ["type", "$type"]); // fields first, then matching functions
//!
//! // A misspelt field is reported:
//! let warnings = service.diagnostics("customer.Login");
//! assert_eq!(warnings[0].code, "W0201");
//! assert!(warnings[0].message.contains("did you mean `login`"));
//! ```

// The program of `cargo xtask growth --schema`, a module of the tests, names the crate.
#[cfg(test)]
extern crate self as jlens_schema;

mod address;
mod changes;
mod counted;
mod jsonschema;
mod kept;
mod rename;
mod room;
mod service;
mod shape;
mod typing;
mod uri;
mod uses;
mod values;

pub use changes::{Change, EnumChange, PathChanges, UseChanges, UsesChanges};
pub use rename::{RenameEdit, Renamed, Unsure, UnsureReason};
pub use uses::{ListedField, Use, Uses};

pub use jsonschema::{
    LoadReport, OpenTuple, SchemaLoader, Simplified, UnreadKeyword, UnresolvedRef,
};
pub use service::{
    CompletionItem, CompletionKind, Completions, FunctionDecl, Hover, LanguageService, ResultCheck,
    ResultType, SignatureHelp, ValueCondition, ValueRequest, value_literal,
};
pub use shape::{Definitions, Field, JsonType, MissingPath, OtherFields, Override, Schema, Shape};
