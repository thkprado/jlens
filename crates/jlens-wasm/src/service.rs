//! Schema inference and the language service.

use std::collections::BTreeMap;

use jlens_schema::{FunctionDecl, JsonType, LoadReport, Override, Schema, SchemaLoader};
use serde::Deserialize;
use serde_json::Value;
use wasm_bindgen::prelude::*;

use crate::convert::{
    self, LEVELS, Owned, convert_bounds, convert_spans, from_js_within, ser_to_js, to_js,
    type_error,
};
use jlens_core::memory::let_go;
use jlens_core::{Offsets, drop_json};

/// Infers a JSON Schema (2020-12, with `x-jlens-*` annotations) from sample documents.
/// `overrides` adds titles, descriptions, allowed values and hidden fields by path, such as
/// `"items[].type"`.
/// Paths missing from the samples are declared; a malformed path or override, or a path of more
/// than 64 steps, throws a `TypeError`.
#[wasm_bindgen(js_name = inferSchema, skip_typescript)]
pub fn infer_schema(samples: JsValue, overrides: Option<JsValue>) -> Result<JsValue, JsValue> {
    convert::aside(|| {
        let (mut schema, overrides) = read_samples(&samples, overrides.as_ref())?;
        if let Some(overrides) = overrides {
            let failed = schema.apply_overrides(&overrides);
            if !failed.is_empty() {
                return Err(type_error(&format!(
                    "override paths that are malformed, or of more than 64 steps: {}",
                    failed.join(", ")
                )));
            }
        }
        let doc = Owned(Some(schema.to_json_schema()));
        to_js(doc.0.as_ref().unwrap_or(&Value::Null))
    })
}

/// The paths of `overrides` that the samples lack, which `inferSchema` declares: each as
/// `{path, suggestion?}`, the suggestion being an existing path it most likely meant. Throws as
/// `inferSchema` does for invalid samples or overrides; the paths it refuses are left out.
#[wasm_bindgen(js_name = missingOverridePaths, skip_typescript)]
pub fn missing_override_paths(samples: JsValue, overrides: JsValue) -> Result<JsValue, JsValue> {
    convert::aside(|| {
        let (schema, overrides) = read_samples(&samples, Some(&overrides))?;
        let missing = overrides.map_or_else(Vec::new, |o| schema.missing_override_paths(&o));
        ser_to_js(&missing)
    })
}

/// The schema inferred from `samples`, and the overrides, not applied yet.
fn read_samples(
    samples: &JsValue,
    overrides: Option<&JsValue>,
) -> Result<(Schema, Option<BTreeMap<String, Override>>), JsValue> {
    // Each sample nests up to 1,000 levels, as the input of `evaluate`, inside the array of them:
    // dropped without recursion on every way out (0.39 #40).
    let samples = match from_js_within(samples, "samples", LEVELS + 1)? {
        Some(samples @ Value::Array(_)) => Owned(Some(samples)),
        other => {
            drop(Owned(other));
            return Err(type_error("samples must be an array of documents"));
        }
    };
    let overrides = match overrides {
        Some(overrides) => convert::given(overrides, "overrides")?,
        None => None,
    };
    let overrides = overrides
        .map(|o| {
            jlens_core::deserialize_json(o)
                .map_err(|e| type_error(&format!("invalid overrides: {e}")))
        })
        .transpose()?;
    let schema = match &samples.0 {
        Some(Value::Array(samples)) => Schema::infer(samples),
        _ => Schema::infer(&[]),
    };
    Ok((schema, overrides))
}

/// `value` as a JSONata literal, to insert in place of a value request's `range`: a string in
/// `quote` (`"` by default, or `'`) when it can be, other values as JSON. Throws a `TypeError`
/// for another quote, or a value JSON cannot hold.
#[wasm_bindgen(js_name = valueLiteral, skip_typescript)]
pub fn value_literal(value: JsValue, quote: Option<JsValue>) -> Result<String, JsValue> {
    crate::convert::install_hooks();
    let quote = convert::optional_text(quote.as_ref(), "quote")?;
    let quote = match quote.as_deref() {
        None | Some("\"") => '"',
        Some("'") => '\'',
        Some(_) => return Err(type_error("quote must be \" or '")),
    };
    let value = Owned(convert::data(&value, "value")?);
    match &value.0 {
        Some(value) => Ok(jlens_schema::value_literal(value, quote)),
        None => Err(type_error("value has no JSON form")),
    }
}

/// The built-in functions: name, signature, parameters, category and summary.
#[wasm_bindgen(unchecked_return_type = "FunctionInfo[]")]
pub fn functions() -> Result<JsValue, JsValue> {
    ser_to_js(&jlens_core::function_catalog())
}

/// Where the `$ref`s of a schema lead, as the application gives it: nothing is fetched.
#[derive(Default)]
struct Sources {
    /// The URI of the schema itself, which its `$ref`s are resolved against where no `$id`
    /// says otherwise.
    uri: Option<String>,
    /// The other documents, by URI.
    documents: Option<serde_json::Map<String, Value>>,
}

// Each document nests up to 1,000 levels (0.40 #57).
impl Drop for Sources {
    fn drop(&mut self) {
        let documents = self.documents.take().into_iter().flatten();
        documents.for_each(|(_, document)| drop_json(document));
    }
}

impl Sources {
    /// The sources in `sources`, as JSON. Its members are moved out of it, not deserialized: that
    /// would copy each document by recursion.
    fn read(sources: Option<Value>) -> Result<Sources, JsValue> {
        let mut given = Owned(sources);
        let mut sources = Sources::default();
        let members = match &mut given.0 {
            None | Some(Value::Null) => return Ok(sources),
            Some(Value::Object(members)) => members,
            Some(_) => return Err(type_error("sources must be an object")),
        };
        for (name, member) in members {
            match (name.as_str(), member) {
                ("uri" | "documents", Value::Null) => {}
                ("uri", Value::String(uri)) => sources.uri = Some(std::mem::take(uri)),
                ("uri", _) => return Err(type_error("invalid sources: uri must be a string")),
                ("documents", Value::Object(documents)) => {
                    sources.documents = Some(std::mem::take(documents));
                }
                ("documents", _) => {
                    return Err(type_error("invalid sources: documents must be an object"));
                }
                _ => {
                    return Err(type_error(&format!(
                        "invalid sources: unknown member `{name}`, expected `uri` or `documents`"
                    )));
                }
            }
        }
        Ok(sources)
    }

    /// Reads `doc` with these documents; `located` says whether it is the schema that `uri`
    /// names, which a variable's schema is not.
    fn load(
        &self,
        doc: &Value,
        located: bool,
        what: &str,
    ) -> Result<(Schema, LoadReport), JsValue> {
        let loader = self
            .documents
            .iter()
            .flatten()
            .fold(SchemaLoader::new(), |loader, (uri, document)| {
                loader.document(uri, document)
            });
        let uri = self.uri.as_deref().filter(|_| located).unwrap_or("");
        convert::aside(|| {
            loader
                .load_at(uri, doc)
                .map_err(|e| type_error(&format!("{what}: {e}")))
        })
    }
}

/// The members of the object a `LanguageService` is made from.
const OPTIONS: [&str; 6] = [
    "schema",
    "variables",
    "functions",
    "sources",
    "resultType",
    "contextPath",
];

/// The form of a `LanguageService`'s argument, for the messages of the calls that do not have it.
const OPTIONS_FORM: &str = "{schema, variables, functions, sources, resultType, contextPath}";

/// The options of a `LanguageService`, as JSON: an object with members of `OPTIONS` only, empty
/// for no options or `null`. A JSON Schema given in their place, as the constructor took it
/// before 0.35, is an object too: its keywords are refused here, as any other name is.
///
/// The options are dropped without recursion on every way out, the constructor's too: a schema
/// among them nests up to 1,000 levels (0.40 #57). With them, the bytes of their text.
fn read_options(options: &JsValue) -> Result<(Owned, usize), JsValue> {
    let (options, length) = convert::measured_data(options, "options")?;
    let options = Owned(options.filter(|options| !options.is_null()));
    let unknown = match &options.0 {
        None => None,
        Some(Value::Object(options)) => {
            (options.keys()).find(|name| !OPTIONS.contains(&name.as_str()))
        }
        Some(_) => {
            return Err(type_error(&format!(
                "LanguageService takes one object, {OPTIONS_FORM}"
            )));
        }
    };
    match unknown {
        Some(name) => Err(type_error(&format!(
            "LanguageService has no option `{name}`: it takes one object, {OPTIONS_FORM}, \
             with the schema of the input as its `schema`"
        ))),
        None => Ok((options, length)),
    }
}

/// What a load of `schema` does not read (the `$ref`s it does not follow), with the documents
/// that `sources` gives: `{}` when it reads everything. A `LanguageService` made of the same
/// schema and sources leaves the places of those `$ref`s unknown. Throws a `TypeError` for a
/// document that is not a schema, or sources not in their form.
#[wasm_bindgen(js_name = schemaReport, skip_typescript)]
pub fn schema_report(schema: JsValue, sources: Option<JsValue>) -> Result<JsValue, JsValue> {
    crate::convert::install_hooks();
    let sources = sources.unwrap_or(JsValue::UNDEFINED);
    let sources = Sources::read(convert::given(&sources, "sources")?)?;
    let doc = Owned(convert::given(&schema, "schema")?);
    let doc = (doc.0.as_ref()).ok_or_else(|| type_error("schema has no JSON form"))?;
    let (_, report) = sources.load(doc, true, "schema")?;
    ser_to_js(&report)
}

/// Completion, diagnostics, hover and signature help for expressions over documents described
/// by a JSON Schema. Offsets are in UTF-16 code units.
#[wasm_bindgen(skip_typescript)]
pub struct LanguageService {
    inner: jlens_schema::LanguageService,
    /// The bytes of the text of its options.
    length: usize,
}

impl Drop for LanguageService {
    fn drop(&mut self) {
        // By the text of its options, as measured: most schemas take 5 to 20 bytes for each of it, those
        // that refer to one definition in many places 43, and FHIR's, of 2.7 MB, 5.
        let_go(|| 600 + 12 * self.length);
    }
}

#[wasm_bindgen]
impl LanguageService {
    /// Creates a service from one object of options, each optional. `schema` describes the
    /// input documents (without it, functions and variables are still completed); `variables`
    /// declares the bindings the expressions are evaluated with, optionally with a schema for
    /// their values; `functions` declares the host functions they are evaluated with; `sources`
    /// gives the URI of `schema` and the other documents that the `$ref`s of the schemas lead
    /// to; `resultType` gives the types the result of the expressions is expected to have, and
    /// `contextPath` the path whose items they are evaluated against.
    ///
    /// Throws a `TypeError` for a member the options do not have, and for a second argument:
    /// before 0.35 these were positional arguments, the first of them the schema.
    #[wasm_bindgen(constructor, variadic, skip_typescript)]
    pub fn new(options: JsValue, rest: Vec<JsValue>) -> Result<LanguageService, JsValue> {
        crate::convert::install_hooks();
        if !rest.is_empty() {
            return Err(type_error(&format!(
                "LanguageService takes one object, {OPTIONS_FORM}, in place of several arguments"
            )));
        }
        let (mut options, length) = read_options(&options)?;
        let sources = (options.0.as_mut()).and_then(|options| options.get_mut("sources"));
        let sources = Sources::read(sources.map(Value::take))?;
        // An option given as `null` is as one not given.
        let given = |name| options.0.as_ref()?.get(name).filter(|v| !v.is_null());
        let schema = match given("schema") {
            None => None,
            Some(doc) => Some(sources.load(doc, true, "schema")?.0),
        };
        let mut inner = jlens_schema::LanguageService::new(schema);
        match given("variables") {
            None => {}
            Some(Value::Object(map)) => {
                for (name, doc) in map {
                    let name = name.strip_prefix('$').unwrap_or(name).to_owned();
                    inner = match doc {
                        Value::Null => inner.with_variable(name, None),
                        doc => {
                            let what = format!("variable ${name}");
                            let schema = sources.load(doc, false, &what)?.0;
                            inner.with_variable_schema(name, schema)
                        }
                    };
                }
            }
            Some(_) => return Err(type_error("variables must be an object")),
        }
        match given("functions") {
            None => {}
            Some(list @ Value::Array(_)) => {
                let list = Vec::<FunctionDecl>::deserialize(list)
                    .map_err(|e| type_error(&format!("invalid function declaration: {e}")))?;
                for mut decl in list {
                    if decl.name.starts_with('$') {
                        decl.name.remove(0);
                    }
                    inner = inner.with_function(decl);
                }
            }
            Some(_) => return Err(type_error("functions must be an array")),
        }
        if let Some(types) = given("resultType") {
            let types =
                JsonType::one_or_more(types).map_err(|e| type_error(&format!("resultType {e}")))?;
            inner = inner.with_result_type(types);
        }
        match given("contextPath") {
            None => {}
            Some(Value::String(path)) => {
                jlens_schema::LanguageService::check_context_path(path)
                    .map_err(|e| type_error(&format!("contextPath {e}")))?;
                inner = inner.with_context_path(path);
            }
            Some(_) => return Err(type_error("contextPath must be a string")),
        }
        Ok(LanguageService { inner, length })
    }

    /// Suggestions for the word at `offset`, and the range they replace.
    #[wasm_bindgen(skip_typescript)]
    pub fn complete(&self, text: &str, offset: JsValue) -> Result<JsValue, JsValue> {
        let offsets = Offsets::new(text);
        let offset = offsets.to_byte(unit(&offset)?);
        let mut out =
            serde_json::to_value(self.inner.complete(text, offset)).expect("serializable");
        convert_spans(&offsets, &mut out);
        to_js(&out)
    }

    /// Syntax errors, and references to fields the schema does not have.
    #[wasm_bindgen(skip_typescript)]
    pub fn diagnostics(&self, text: &str) -> Result<JsValue, JsValue> {
        let offsets = Offsets::new(text);
        let mut out = serde_json::to_value(self.inner.diagnostics(text)).expect("serializable");
        convert_spans(&offsets, &mut out);
        to_js(&out)
    }

    /// The type and description of what is under `offset`, if anything.
    #[wasm_bindgen(skip_typescript)]
    pub fn hover(&self, text: &str, offset: JsValue) -> Result<JsValue, JsValue> {
        let offsets = Offsets::new(text);
        let Some(hover) = self.inner.hover(text, offsets.to_byte(unit(&offset)?)) else {
            return Ok(JsValue::UNDEFINED);
        };
        let mut out = serde_json::to_value(hover).expect("serializable");
        convert_spans(&offsets, &mut out);
        to_js(&out)
    }

    /// What the typing knows of the result of `text`: `{types, undefined, sequence}`, with
    /// `check` when the service expects a result type. `undefined` and `sequence` are the
    /// spans of the operands that make the result so.
    #[wasm_bindgen(js_name = resultType, skip_typescript)]
    pub fn result_type(&self, text: &str) -> Result<JsValue, JsValue> {
        let offsets = Offsets::new(text);
        let result = self.inner.result_type(text);
        let mut out = serde_json::to_value(&result).expect("serializable");
        if let Value::Object(object) = &mut out {
            for key in ["undefined", "sequence"] {
                if let Some(Value::Object(span)) = object.get_mut(key) {
                    convert_bounds(&offsets, span);
                }
            }
            if let Some(expected) = self.inner.expected_result_type() {
                let check = serde_json::to_value(result.check(expected)).expect("serializable");
                object.insert("check".into(), check);
            }
        }
        to_js(&out)
    }

    /// The parameters of the function call around `offset`, if any.
    #[wasm_bindgen(js_name = signatureHelp, skip_typescript)]
    pub fn signature_help(&self, text: &str, offset: JsValue) -> Result<JsValue, JsValue> {
        let offset = Offsets::new(text).to_byte(unit(&offset)?);
        match self.inner.signature_help(text, offset) {
            Some(help) => ser_to_js(&help),
            None => Ok(JsValue::UNDEFINED),
        }
    }
}

/// An offset in UTF-16 code units, a number that is whole and from 0: a `TypeError` otherwise,
/// for any other value too (`null`, `"3"`), which a parameter of type `f64` would convert. Past
/// the end of the text is the end, as when the caret is there. `-1` is refused rather than
/// read as the end: in JavaScript's `slice` and `at` it is the last character.
fn unit(offset: &JsValue) -> Result<usize, JsValue> {
    match offset.as_f64() {
        Some(n) if n >= 0.0 && n.is_finite() && n.fract() == 0.0 => {
            // Saturates: an offset past `usize` is past the end too.
            Ok(n as usize)
        }
        _ => Err(type_error("offset must be a whole number from 0")),
    }
}

#[wasm_bindgen]
impl LanguageService {
    /// What an expression uses of the service's schemas, from its `reads()`: for each field
    /// it reads of its input and of the variables declared, what the schema says there.
    /// Throws a `TypeError` when `reads` is not in the form `reads()` returns.
    #[wasm_bindgen(skip_typescript)]
    pub fn uses(&self, reads: JsValue) -> Result<JsValue, JsValue> {
        let reads = match convert::given(&reads, "reads")? {
            Some(reads @ Value::Object(_)) => {
                jlens_core::deserialize_json::<jlens_core::reads::Reads>(reads)
                    .map_err(|e| type_error(&format!("invalid reads: {e}")))?
            }
            other => {
                drop(Owned(other));
                return Err(type_error("reads must be an object"));
            }
        };
        ser_to_js(&self.inner.uses(&reads))
    }

    /// The fields of the schema of the service's input, each with what completion and hover
    /// tell of it, in the order of their paths; none without a schema.
    #[wasm_bindgen(skip_typescript)]
    pub fn fields(&self) -> Result<JsValue, JsValue> {
        ser_to_js(&self.inner.fields())
    }

    /// `text` with fields of its input renamed by `renames`, an object of old paths to new
    /// ones: `{text, edits, unsure}`, spans in UTF-16 code units. Throws the expression's
    /// error when `text` does not compile, and a `TypeError` when `renames` is not a table of
    /// renames.
    #[wasm_bindgen(skip_typescript)]
    pub fn rename(&self, text: &str, renames: JsValue) -> Result<JsValue, JsValue> {
        let offsets = Offsets::new(text);
        let expression = jlens_core::Expression::compile(text)
            .map_err(|e| crate::convert::js_error(&e, &offsets))?;
        // Held in `Owned`, which drops it without recursion when a new path is not a string.
        let renames = match convert::given(&renames, "renames")? {
            Some(table @ Value::Object(_)) => Owned(Some(table)),
            other => {
                drop(Owned(other));
                return Err(type_error("renames must be an object"));
            }
        };
        let Some(Value::Object(table)) = &renames.0 else {
            return Err(type_error("renames must be an object"));
        };
        let mut pairs = Vec::with_capacity(table.len());
        for (old, new) in table {
            let Some(new) = new.as_str() else {
                return Err(type_error(&format!(
                    "the new path of `{old}` must be a string"
                )));
            };
            pairs.push((old.as_str(), new));
        }
        let renamed = self
            .inner
            .rename(&expression, pairs)
            .map_err(|message| type_error(&format!("invalid renames: {message}")))?;
        let mut out = serde_json::to_value(&renamed).expect("serializable");
        convert_spans(&offsets, &mut out);
        to_js(&out)
    }
}

/// What changed between two answers of `LanguageService.uses`, that of the schema an
/// expression was written against and that of a new version: `{}` when nothing the expression
/// uses changed. Throws a `TypeError` when one is not in the form `uses()` returns.
#[wasm_bindgen(js_name = usesChanges, skip_typescript)]
pub fn uses_changes(old: JsValue, new: JsValue) -> Result<JsValue, JsValue> {
    crate::convert::install_hooks();
    let read = |value: &JsValue, what: &str| {
        let json = Owned(convert::given(value, what)?);
        jlens_schema::Uses::from_json(json.0.as_ref().unwrap_or(&Value::Null))
            .map_err(|e| type_error(&format!("invalid {what}: {e}")))
    };
    ser_to_js(&read(&old, "old")?.changes(&read(&new, "new")?))
}
