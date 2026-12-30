//! Schemas and language services (ADR 0023): a schema read from JSON Schema text, a service
//! made of a schema and the declarations of the variables and host functions its expressions
//! are evaluated with, of the type their result is expected to have and of their context, the
//! diagnostics of an expression's text and what the typing knows of its result, what a
//! compiled expression uses of the service's schemas, and what changed between two such
//! answers.
//!
//! Both are known by handle and never change once made. One serves every thread: a call holds
//! its table's lock only to find the object, and types the expression with no lock held. The
//! services made from a schema share it (0.41 #20), and the last to be freed frees it: freeing its
//! handle does not affect them.

use std::sync::Arc;

use jlens_core::{Error, Offsets, drop_json};
use jlens_schema::{
    FunctionDecl, JsonType, LanguageService, LoadReport, Schema, SchemaLoader, Uses,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::api::{
    EXPRESSIONS, failure, handle_reply, invalid, json_reply, known, not_json, reply, unknown,
};
use crate::buffers;
use crate::handles::Table;
use crate::owned::Owned;

/// A schema with what its load did not read.
struct Loaded {
    schema: Arc<Schema>,
    report: LoadReport,
}

/// The live schemas. `Schema` and its report are `Send` and `Sync`: one serves every thread.
static SCHEMAS: Table<Loaded> = Table::new();

/// The live services. `LanguageService` is `Send` and `Sync`: one serves every thread.
static SERVICES: Table<LanguageService> = Table::new();

/// A live service, kept while a call uses it.
type ServiceRef = Arc<LanguageService>;

/// Where the `$ref`s of a schema lead, as JSON text gives it. A member that is absent or
/// `null` gives nothing; an unknown one is an error.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sources {
    /// The URI of the schema itself, which its `$ref`s are resolved against where no `$id`
    /// says otherwise.
    #[serde(default)]
    uri: Option<String>,
    /// From the URI of each other document to the handle of the buffer holding its JSON text.
    #[serde(default)]
    documents: Option<Map<String, Value>>,
}

// What is given in place of a handle nests as deep as the text (see `Owned`).
impl Drop for Sources {
    fn drop(&mut self) {
        let documents = self.documents.take().into_iter().flatten();
        documents.for_each(|(_, given)| drop_json(given));
    }
}

/// Reads the JSON Schema text in buffer `text`, with the other documents its `$ref`s lead to
/// as buffer `sources` gives them (JSON text, 0 for none), and replies with the schema's
/// handle or the error. Every buffer stays the caller's.
///
/// The sources are an object with `uri`, the URI of the schema itself, and `documents`, an
/// object from the URI of each other document to the handle of the buffer holding its JSON
/// text, a number. Nothing is fetched: a `$ref` to a document that is not given leaves its
/// place unknown, and `schema_report` names it (ADR 0025).
///
/// Text that is not JSON fails with `U2001`, a document's included; a JSON Schema that jlens
/// refuses with `U2005` and the token `schema`; sources not in this form with `U2005` and the
/// token `sources`; a document's handle that names no live buffer with `U2002`.
pub fn schema_new(text: u64, sources: u64) -> u64 {
    reply(schema_text(text, sources))
}

fn schema_text(text: u64, sources: u64) -> Result<Vec<u8>, Vec<u8>> {
    let json = |buffer: u64, read: fn(&[u8]) -> Result<Owned, serde_json::Error>| {
        buffers::with(buffer, |bytes| read(bytes)).ok_or_else(|| unknown("buffer", buffer))
    };
    // The handles are checked before what they hold, so that an unknown one is always `U2002`:
    // the sources are read first, for those they list.
    known(text)?;
    let sources = match sources {
        0 => None,
        sources => Some(json(sources, Owned::read)?.map_err(|e| not_json(e.to_string()))?),
    };
    let sources = match &sources {
        // A derived `Deserialize` would take an array for its fields in order.
        Some(sources) if sources.0.is_object() => {
            sources.to::<Sources>().map_err(|e| e.to_string())
        }
        Some(_) => Err("the sources must be an object".to_owned()),
        None => Ok(Sources::default()),
    }
    .map_err(|message| invalid("sources", message))?;
    let mut listed = Vec::new();
    for (uri, buffer) in sources.documents.iter().flatten() {
        let buffer = buffer.as_u64().ok_or_else(|| {
            invalid(
                "sources",
                format!("document {uri} must be a buffer's handle"),
            )
        })?;
        listed.push((uri, buffer));
    }
    for &(_, buffer) in &listed {
        known(buffer)?;
    }
    let document = json(text, Owned::document)?.map_err(|e| not_json(e.to_string()))?;
    let mut documents = Vec::with_capacity(listed.len());
    for (uri, buffer) in listed {
        let document =
            json(buffer, Owned::document)?.map_err(|e| not_json(format!("document {uri}: {e}")))?;
        documents.push((uri, document));
    }
    let loader = documents
        .iter()
        .fold(SchemaLoader::new(), |loader, (uri, document)| {
            loader.document(uri, &document.0)
        });
    let (schema, report) = loader
        .load_at(sources.uri.as_deref().unwrap_or(""), &document.0)
        .map_err(|e| invalid("schema", e))?;
    let schema = Arc::new(schema);
    handle_reply(SCHEMAS.insert(Loaded { schema, report }))
}

/// Replies with what the load of schema `schema` tells (ADR 0025), as JSON text: an
/// object whose `unresolved` lists the `$ref`s that were not followed, in the order the load
/// met them, each with `place` (where it is written: its document's URI and a JSON Pointer),
/// `reference` (its text), `uri` (what it resolves to) and `document`, the URI of the document
/// that was not given, absent when the document is there without that place; and whose
/// `unread` lists the keywords that were not read, each with `place` (the schema that has it)
/// and `keyword` (`$dynamicRef`, `$recursiveRef`, or a `type` that names no JSON type); and
/// whose `openTuples` lists the tuples that were read and say nothing of the items after them,
/// each with `place`; and whose `simplified` lists the schemas read less closely than they are
/// written, as copies of their repeated parts passed the load's budget, each with `place`. `{}`
/// when everything was read whole and no tuple is open.
pub fn schema_report(schema: u64) -> u64 {
    reply(report_text(schema))
}

fn report_text(schema: u64) -> Result<Vec<u8>, Vec<u8>> {
    let loaded = SCHEMAS
        .get(schema)
        .ok_or_else(|| unknown("schema", schema))?;
    Ok(json_reply(&Owned::of(&loaded.report).0))
}

/// Frees a schema: 1 when it was live, 0 for an unknown or freed handle. The services made
/// from it keep what they need of it.
pub fn schema_free(schema: u64) -> u32 {
    u32::from(SCHEMAS.remove(schema).is_some())
}

/// The declarations of a service as JSON text gives them. A member that is absent or `null`
/// declares nothing; an unknown one is an error, so that a misspelt one does not pass
/// unnoticed.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Declarations {
    /// From each variable's name to the handle of the schema of its value, or `null`.
    #[serde(default)]
    variables: Option<Map<String, Value>>,
    #[serde(default)]
    functions: Option<Vec<FunctionDecl>>,
    /// The types the result is expected to have: one type's name or an array of them, read by
    /// `JsonType::one_or_more`.
    #[serde(default)]
    result_type: Option<Value>,
    /// The path whose items the expressions are evaluated against.
    #[serde(default)]
    context_path: Option<String>,
}

// What is given in place of a handle, or of a type's name, nests as deep as the text.
impl Drop for Declarations {
    fn drop(&mut self) {
        let variables = self.variables.take().into_iter().flatten();
        variables.for_each(|(_, given)| drop_json(given));
        if let Some(types) = self.result_type.take() {
            drop_json(types);
        }
    }
}

/// Makes a language service for expressions over the documents that schema `schema` describes
/// (0 for no schema), with the declarations in buffer `declarations` (JSON text, 0 for none),
/// which stays the caller's, and replies with the service's handle or the error.
///
/// The declarations are an object with `variables`, an object from each variable's name to the
/// handle of the schema of its value, a number, or `null` for a variable declared with no
/// schema; `functions`, an array of the host functions, each an object with `name` and,
/// optionally, `signature`, `params` and `summary`; `resultType`, the types the result of the
/// expressions is expected to have, one type's name or an array of them
/// (`LanguageService::with_result_type`); and `contextPath`, the path whose items they are
/// evaluated against (`items[]`, `LanguageService::with_context_path`), refused where it is not
/// written as a path. Names are taken with or without `$`. Text that is not JSON fails with
/// `U2001`, declarations not in this form with `U2005` and the token `service`, and a variable's
/// handle that names no live schema with `U2002`.
pub fn service_new(schema: u64, declarations: u64) -> u64 {
    reply(service_text(schema, declarations))
}

fn service_text(schema: u64, declarations: u64) -> Result<Vec<u8>, Vec<u8>> {
    // The handles are checked before what they hold, so that an unknown one is always `U2002`.
    let schema = match schema {
        0 => None,
        schema => Some(
            SCHEMAS
                .get(schema)
                .ok_or_else(|| unknown("schema", schema))?,
        ),
    };
    let declarations = match declarations {
        0 => None,
        declarations => Some(
            buffers::with(declarations, |bytes| Owned::read(bytes))
                .ok_or_else(|| unknown("buffer", declarations))?
                .map_err(|e| not_json(e.to_string()))?,
        ),
    };
    let declarations = declarations
        .map(|declarations| match &declarations.0 {
            // A derived `Deserialize` would take an array for its fields in order.
            Value::Object(_) => declarations.to::<Declarations>().map_err(|e| e.to_string()),
            _ => Err("the declarations must be an object".to_owned()),
        })
        .transpose()
        .map_err(|message| invalid("service", message))?;
    let mut service = LanguageService::new(None);
    if let Some(loaded) = schema {
        service = service.with_schema(loaded.schema.clone());
    }
    let Some(mut declarations) = declarations else {
        return handle_reply(SERVICES.insert(service));
    };
    for (name, value) in declarations.variables.iter().flatten() {
        let name = name.strip_prefix('$').unwrap_or(name);
        service = match value {
            Value::Null => service.with_variable(name, None),
            value => {
                let handle = value.as_u64().ok_or_else(|| {
                    invalid(
                        "service",
                        format!("variable ${name} must be a schema's handle or null"),
                    )
                })?;
                let schema = SCHEMAS
                    .get(handle)
                    .ok_or_else(|| unknown("schema", handle))?;
                service.with_variable_schema(name, schema.schema.clone())
            }
        };
    }
    for mut function in declarations.functions.take().unwrap_or_default() {
        if function.name.starts_with('$') {
            function.name.remove(0);
        }
        service = service.with_function(function);
    }
    match &declarations.result_type {
        None | Some(Value::Null) => {}
        Some(types) => {
            let types = JsonType::one_or_more(types)
                .map_err(|e| invalid("service", format!("resultType {e}")))?;
            service = service.with_result_type(types);
        }
    }
    if let Some(path) = &declarations.context_path {
        LanguageService::check_context_path(path)
            .map_err(|e| invalid("service", format!("contextPath {e}")))?;
        service = service.with_context_path(path);
    }
    handle_reply(SERVICES.insert(service))
}

/// Frees a service: 1 when it was live, 0 for an unknown or freed handle. A call running on
/// another thread keeps it until it returns.
pub fn service_free(service: u64) -> u32 {
    u32::from(SERVICES.remove(service).is_some())
}

/// Replies with the diagnostics of the UTF-8 expression in buffer `text`, which stays the
/// caller's, as service `service` gives them: a JSON array of objects with `severity`
/// (`error` or `warning`), `code`, `message` and `span`, whose `start` and `end` are offsets in
/// UTF-16 code units. A text with a syntax error is not a failure: its errors are diagnostics.
/// Text that is not UTF-8 fails with `U2003`.
pub fn service_diagnostics(service: u64, text: u64) -> u64 {
    reply(diagnostics_text(service, text))
}

fn diagnostics_text(service: u64, text: u64) -> Result<Vec<u8>, Vec<u8>> {
    let (service, text) = service_and_text(service, text)?;
    let mut diagnostics = Owned::of(&service.diagnostics(&text));
    let offsets = Offsets::new(&text);
    if let Value::Array(diagnostics) = &mut diagnostics.0 {
        for diagnostic in diagnostics {
            to_utf16(&offsets, diagnostic.get_mut("span"));
        }
    }
    Ok(json_reply(&diagnostics.0))
}

/// The service of handle `service` and a copy of the UTF-8 text in buffer `text`, so that the
/// buffer is not locked while the expression is typed.
fn service_and_text(service: u64, text: u64) -> Result<(ServiceRef, String), Vec<u8>> {
    let service = SERVICES
        .get(service)
        .ok_or_else(|| unknown("service", service))?;
    let text = buffers::with(text, |bytes| std::str::from_utf8(bytes).map(str::to_owned))
        .ok_or_else(|| unknown("buffer", text))?
        .map_err(|e| failure(&Error::new("U2003").with("message", e.to_string()), ""))?;
    Ok((service, text))
}

/// Rewrites a span of the JSON form, `{start, end}`, from byte offsets to UTF-16 offsets.
fn to_utf16(offsets: &Offsets, span: Option<&mut Value>) {
    if offsets.is_ascii() {
        return;
    }
    let Some(Value::Object(span)) = span else {
        return;
    };
    for bound in ["start", "end"] {
        if let Some(byte) = span.get(bound).and_then(Value::as_u64) {
            span.insert(bound.into(), offsets.to_utf16(byte as usize).into());
        }
    }
}

/// Replies with what the typing knows of the result of the UTF-8 expression in buffer `text`,
/// which stays the caller's, as service `service` gives it (`LanguageService::result_type`):
/// the JSON object `{"types": [...] or null, "undefined": span or null, "sequence": span or
/// null}`, the spans' `start` and `end` in UTF-16 code units, with `"check"` (`always`,
/// `never`, `maybe` or `unknown`) when the service was declared a result type. A text with a
/// syntax error is not a failure: its types are unknown, and its errors are diagnostics. Text
/// that is not UTF-8 fails with `U2003`.
pub fn service_result_type(service: u64, text: u64) -> u64 {
    reply(result_type_text(service, text))
}

fn result_type_text(service: u64, text: u64) -> Result<Vec<u8>, Vec<u8>> {
    let (service, text) = service_and_text(service, text)?;
    let result = service.result_type(&text);
    let mut json = Owned::of(&result);
    let offsets = Offsets::new(&text);
    if let Value::Object(object) = &mut json.0 {
        to_utf16(&offsets, object.get_mut("undefined"));
        to_utf16(&offsets, object.get_mut("sequence"));
        if let Some(expected) = service.expected_result_type() {
            object.insert("check".into(), Owned::of(&result.check(expected)).0.take());
        }
    }
    Ok(json_reply(&json.0))
}

/// Replies with what expression `expression` uses of the schemas of service `service`
/// (roadmap 0.33 #5), as `LanguageService::uses_of` gives it: the JSON object `{"input":
/// {path: Use}, "bindings": {name: {path: Use}}, "everyBinding": true}`, the same text for two
/// equal answers. A call to a function declared to the service reads its arguments alone, as
/// a host function of `bindings_new` receives nothing else (roadmap 0.33 #11). Paths are not
/// offsets: nothing is converted.
pub fn service_uses(service: u64, expression: u64) -> u64 {
    reply(uses_text(service, expression))
}

fn uses_text(service: u64, expression: u64) -> Result<Vec<u8>, Vec<u8>> {
    let service = SERVICES
        .get(service)
        .ok_or_else(|| unknown("service", service))?;
    let compiled = EXPRESSIONS
        .get(expression)
        .ok_or_else(|| unknown("expression", expression))?;
    let uses = service.uses_of(&compiled.expression);
    Ok(json_reply(&Owned::of(&uses).0))
}

/// Replies with the fields of the schema of service `service`'s input (roadmap 0.37 #9), as
/// `LanguageService::fields` lists them: a JSON array of objects with `path`, `typeSummary`
/// and, where the schema says them, `someValues`, `types`, `required`, `label`, `description`,
/// `enum`, `closed`, `domain`, `format` and `extensions`; empty for a service with no schema.
pub fn service_fields(service: u64) -> u64 {
    reply(fields_text(service))
}

fn fields_text(service: u64) -> Result<Vec<u8>, Vec<u8>> {
    let service = SERVICES
        .get(service)
        .ok_or_else(|| unknown("service", service))?;
    Ok(json_reply(&Owned::of(&service.fields()).0))
}

/// Replies with expression `expression` with fields of its input renamed (roadmap 0.37 #13), as
/// `LanguageService::rename` gives it for the table in buffer `renames`, which stays the
/// caller's: a JSON object of old paths to new ones. The reply is the JSON object `{"text":
/// ..., "edits": [{"span", "text"}], "unsure": [{"span", "path", "reason"}]}`, the spans'
/// `start` and `end` in UTF-16 code units of the expression's source. Text that is not JSON
/// fails with `U2001`; a table that is not an object of strings, or not one of renames, with
/// `U2005` and the token `renames`.
pub fn service_rename(service: u64, expression: u64, renames: u64) -> u64 {
    reply(rename_text(service, expression, renames))
}

fn rename_text(service: u64, expression: u64, renames: u64) -> Result<Vec<u8>, Vec<u8>> {
    let service = SERVICES
        .get(service)
        .ok_or_else(|| unknown("service", service))?;
    let compiled = EXPRESSIONS
        .get(expression)
        .ok_or_else(|| unknown("expression", expression))?;
    let table = buffers::with(renames, |bytes| Owned::read(bytes))
        .ok_or_else(|| unknown("buffer", renames))?
        .map_err(|e| not_json(e.to_string()))?;
    let Value::Object(table) = &table.0 else {
        return Err(invalid("renames", "the table must be an object".to_owned()));
    };
    let mut pairs = Vec::with_capacity(table.len());
    for (old, new) in table {
        let Some(new) = new.as_str() else {
            return Err(invalid(
                "renames",
                format!("the new path of `{old}` must be a string"),
            ));
        };
        pairs.push((old.as_str(), new));
    }
    let expression = &compiled.expression;
    let renamed = service
        .rename(expression, pairs)
        .map_err(|message| invalid("renames", message))?;
    let mut json = Owned::of(&renamed);
    let offsets = Offsets::new(expression.source());
    for list in ["edits", "unsure"] {
        if let Some(Value::Array(items)) = json.0.get_mut(list) {
            for item in items {
                to_utf16(&offsets, item.get_mut("span"));
            }
        }
    }
    Ok(json_reply(&json.0))
}

/// Replies with what changed between two answers of `service_uses`, the JSON texts in buffers
/// `old` and `new`, which stay the caller's (roadmap 0.33 #6), as `Uses::changes` gives it:
/// `{}` when nothing the expression uses changed. It takes no schema and no service, so that
/// an answer kept beside an expression is compared when its schema is gone. Text that is not
/// JSON fails with `U2001`, and JSON that is not an answer with `U2005` and the token `uses`.
pub fn uses_changes(old: u64, new: u64) -> u64 {
    reply(changes_text(old, new))
}

fn changes_text(old: u64, new: u64) -> Result<Vec<u8>, Vec<u8>> {
    let read = |buffer: u64| {
        let value = buffers::with(buffer, |bytes| Owned::read(bytes))
            .ok_or_else(|| unknown("buffer", buffer))?
            .map_err(|e| not_json(e.to_string()))?;
        Uses::from_json(&value.0).map_err(|message| invalid("uses", message))
    };
    // Both handles are checked before what they hold.
    known(old)?;
    known(new)?;
    let changes = read(old)?.changes(&read(new)?);
    Ok(json_reply(&Owned::of(&changes).0))
}
