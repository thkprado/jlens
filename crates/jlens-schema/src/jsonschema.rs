//! Conversion between [`Schema`] and JSON Schema (draft 2020-12).
//!
//! JSON Schema is the interchange format: `jlens schema infer` writes it, editors and the
//! language service read it, and people can edit it by hand. jlens-specific information travels
//! in `x-jlens-*` keywords that other tools ignore:
//!
//! | Keyword | Meaning |
//! |---|---|
//! | `title` | The shape's label |
//! | `x-jlens-presence` | Fraction of objects that have an optional field |
//! | `x-jlens-hidden` | Hide from completion |
//! | `x-jlens-enum-inferred` | The `enum` was inferred from samples, so it is not warned about |
//! | `x-jlens-min-items-inferred` | The `minItems` was inferred from samples: no array seen was empty |
//! | `x-jlens-domain` | An open domain: an identifier the application fetches the values of |
//! | `x-jlens-samples` | (root) Number of sample documents inferred from |

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fmt;

use indexmap::{IndexMap, IndexSet};
use jlens_core::clone_json;
use serde::Serialize;
use serde_json::{Map, Value as JsonValue, json};

use crate::address::ByAddress;
use crate::counted::looked;
use crate::kept::{keep, keyword_copies, value_copies};
use crate::shape::{
    Definitions, Field, JsonType, LOST, MAX_LEVELS, OtherFields, Pattern, Schema, Shape, UNKNOWN,
};
use crate::uri::{
    is_absolute, is_file, is_relative_path, percent_decode, relative, resolve, split_fragment,
};
use crate::values::{Values, bytes_of, digest, keep_first, unite};
use conditions::{
    Defined, add_all, add_condition, any_fields, are_lost, doubt, doubt_items, gives_all, is_named,
    is_open, is_told, items_at, keep_rest, limit, limit_beside, lose, lose_fields, lose_items,
    lost_fields, named, object_of, of_some, other_branches, own_all, say_others, settle,
    settle_branch, tells_all, waits_for_fields,
};

mod conditions;
#[cfg(test)]
mod said;

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// The `x-` keywords jlens reads; the others are kept as written ([`Shape::extensions`]).
const READ_EXTENSIONS: [&str; 6] = [
    "x-jlens-presence",
    "x-jlens-hidden",
    "x-jlens-enum-inferred",
    "x-jlens-min-items-inferred",
    "x-jlens-domain",
    "x-jlens-samples",
];

impl Schema {
    /// Converts to a JSON Schema document.
    ///
    /// The document nests two levels for each step of a path (`properties` and the field), and
    /// one more where a place is written with `anyOf`: some 200 in all, besides what the values
    /// it keeps nest. `serde_json` reads 127 levels of a text: read that of a document so deep
    /// with [`jlens_core::parse_json`]. And it drops a value by recursion: use
    /// [`jlens_core::drop_json`] on a thread of a small stack.
    ///
    /// ```
    /// use jlens_schema::Schema;
    /// use serde_json::json;
    ///
    /// let schema = Schema::infer(&[json!({"name": "a", "tags": ["x"]})]);
    /// let doc = schema.to_json_schema();
    /// assert_eq!(doc["properties"]["tags"]["items"]["type"], "string");
    /// assert_eq!(Schema::from_json_schema(&doc).unwrap().root, schema.root.without_state());
    /// ```
    pub fn to_json_schema(&self) -> JsonValue {
        let first = Written::new(&self.root, &self.definitions, HashSet::new());
        let doc = self.write(&first);
        // A `$ref` that leads nowhere may lead somewhere in the document written, whose places
        // are not the read one's: written again, under `$defs`, where nothing is.
        let moved: HashSet<&str> = (first.nowhere.into_inner().into_iter())
            .filter(|name| leads_somewhere(&doc, name))
            .collect();
        if moved.is_empty() {
            return doc;
        }
        jlens_core::drop_json(doc);
        self.write(&Written::new(&self.root, &self.definitions, moved))
    }

    /// About the bytes of the schema ([`bytes_of`]), and a digest of all that it says.
    pub(crate) fn digest(&self) -> (usize, u64) {
        let written = self.to_json_schema();
        let told = (
            bytes_of(std::slice::from_ref(&written), usize::MAX),
            digest(&written),
        );
        jlens_core::drop_json(written);
        told
    }

    /// The document [`Schema::to_json_schema`] writes, its references written as `to` says.
    fn write<'a>(&'a self, to: &Written<'a>) -> JsonValue {
        let mut doc = export(&self.root, to);
        if let JsonValue::Object(map) = &mut doc {
            let mut out = Map::new();
            out.insert("$schema".into(), DIALECT.into());
            out.extend(std::mem::take(map));
            if !self.definitions.is_empty() {
                let definitions: Map<String, JsonValue> = self
                    .definitions
                    .iter()
                    .map(|(name, shape)| (name.clone(), export(shape, to)))
                    .collect();
                out.insert("$defs".into(), definitions.into());
            }
            if self.samples > 0 {
                out.insert("x-jlens-samples".into(), self.samples.into());
            }
            *map = out;
        }
        doc
    }

    /// Reads a JSON Schema document. Supports `type`, `properties`, `required`,
    /// `patternProperties`, `additionalProperties` ([`Shape::other_fields`]), `items`,
    /// `prefixItems` ([`Shape::prefix_items`]), `enum`,
    /// `const`, `format`, `minimum`, `maximum`, `minItems`, `title`, `description`, `examples`,
    /// `$ref`, `$id`, `$anchor`, `allOf` (whose branches are merged), and `anyOf`/`oneOf` (whose
    /// values have the shape of one branch or another). Other keywords are ignored.
    ///
    /// The target of a `$ref` is copied in its place. A recursive one, which leads back to
    /// itself, cannot be: its target becomes a definition of the schema
    /// ([`Schema::definitions`]) that the shape refers to by name ([`Shape::references`]), and
    /// the language service follows it as deep as an expression goes. So does a target whose
    /// copies would make the schema much larger than its document, which the place where it is
    /// written may refer to as well, or nest it deeper than a load reads
    /// ([`SchemaLoader::load`]). Where keywords beside the
    /// `$ref` hold for its target too (`required`, `properties`, `type`), the target is copied
    /// in its place all the same, as long as that size allows, and a place whose copy leads
    /// back to it is a definition of its own.
    ///
    /// A `$ref` that leads to another document, or to a place the document does not have,
    /// leaves its place unknown: nothing is completed and nothing is warned under it.
    /// [`SchemaLoader`] takes the other documents and tells which `$ref`s it did not follow.
    ///
    /// ```
    /// use jlens_schema::{LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "properties": {
    ///         "name": {"type": "string"},
    ///         "children": {"type": "array", "items": {"$ref": "#"}}
    ///     }
    /// }))
    /// .unwrap();
    /// let service = LanguageService::new(Some(schema));
    /// let warnings = service.diagnostics("children.children.children.nane");
    /// assert_eq!(warnings[0].code, "W0201");
    /// ```
    pub fn from_json_schema(doc: &JsonValue) -> Result<Schema, String> {
        SchemaLoader::new().load(doc).map(|(schema, _)| schema)
    }
}

/// Reads a JSON Schema whose `$ref`s lead to other documents: the application gives each
/// document with its URI, as jlens never fetches one.
///
/// A `$ref` is resolved against the `$id` of the schema it is in, or the URI its document was
/// given with, and its fragment is a JSON Pointer or an `$anchor`. A document is also known by
/// the `$id`s it declares, at its root or inside. Two URIs are the same when their texts are
/// equal once resolved.
///
/// The load does not fail for a `$ref` it cannot follow: the place is left unknown, so that
/// nothing is warned under it, and the [`LoadReport`] names it, with the document to give.
///
/// ```
/// use jlens_schema::{LanguageService, SchemaLoader};
/// use serde_json::json;
///
/// let order = json!({
///     "$id": "https://example.com/schemas/order.json",
///     "type": "object",
///     "properties": {
///         "customer": {"$ref": "common.json#/$defs/person"},
///         "carrier": {"$ref": "carrier.json"}
///     }
/// });
/// let common = json!({
///     "$defs": {"person": {"type": "object", "properties": {"name": {"type": "string"}}}}
/// });
/// let (schema, report) = SchemaLoader::new()
///     .document("https://example.com/schemas/common.json", &common)
///     .load(&order)
///     .unwrap();
/// assert_eq!(report.documents(), ["https://example.com/schemas/carrier.json"]);
/// assert_eq!(report.unresolved[0].place, "#/properties/carrier");
///
/// let service = LanguageService::new(Some(schema));
/// let codes = |text: &str| -> Vec<_> {
///     service.diagnostics(text).into_iter().map(|d| d.code).collect()
/// };
/// assert_eq!(codes("customer.nane"), ["W0201"]);
/// assert!(codes("carrier.anything").is_empty());
/// ```
#[derive(Clone, Default)]
pub struct SchemaLoader<'d> {
    documents: Vec<(String, &'d JsonValue)>,
}

/// The documents' URIs alone: each may be of megabytes, and nest as deep as a value does.
impl fmt::Debug for SchemaLoader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let uris: Vec<&str> = self.documents.iter().map(|(uri, _)| &**uri).collect();
        f.debug_struct("SchemaLoader")
            .field("documents", &uris)
            .finish_non_exhaustive()
    }
}

impl<'d> SchemaLoader<'d> {
    /// A loader with no document: every `$ref` to another one is left unknown.
    pub fn new() -> Self {
        SchemaLoader::default()
    }

    /// Gives the document that `uri` names. Of two given with the same URI, the first counts.
    pub fn document(mut self, uri: &str, document: &'d JsonValue) -> Self {
        self.documents.push((uri.to_owned(), document));
        self
    }

    /// Reads `document`, whose `$ref`s are resolved against its `$id`. Without one, a
    /// reference to another document is taken as written (`common.json#/$defs/person` is a
    /// place of the document given as `common.json`).
    ///
    /// Fails for a document that is not a schema, one whose fields and items nest more than 64
    /// levels deep, or its branches (`allOf` inside `anyOf`, and so on) more than 128, or one
    /// with a value it keeps (of `enum`, `const`, `examples` or an `x-` keyword) more than 64
    /// levels deep. Each definition has levels of its own: a `$ref` whose copy would pass
    /// them refers to it by name.
    pub fn load(&self, document: &JsonValue) -> Result<(Schema, LoadReport), String> {
        self.load_at("", document)
    }

    /// Reads `document` as the one that `uri` names: its `$ref`s are resolved against `uri`
    /// where no `$id` says otherwise.
    // The WebAssembly package has one call of it, and would take all the reader into its own code,
    // which is built for speed where this crate's is for size.
    #[inline(never)]
    pub fn load_at(&self, uri: &str, document: &JsonValue) -> Result<(Schema, LoadReport), String> {
        is_schema(document)?;
        Importer::new(self.index(uri, document), document).read(document)
    }

    /// The index of `document`, the one a load reads, named by `uri`, and of the loader's.
    fn index<'a>(&'a self, uri: &'a str, document: &'a JsonValue) -> Index<'a> {
        let mut index = Index::default();
        index.add(uri, document);
        for (uri, document) in &self.documents {
            index.add(uri, document);
        }
        index
    }

    /// Reads `document` as [`SchemaLoader::load_at`] does, asking `give` for each document a
    /// `$ref` leads to that the loader was not given, and then for those that these refer to.
    /// jlens still fetches nothing: `give` decides where a document is read from.
    ///
    /// `give` gets the document's URI and, when it differs from the URI of `document` (its
    /// `$id`, or else `uri`) only in its path, the path from the folder of the one to the
    /// other (`common.json`, `../shared/common.json`), which is where a file kept beside the
    /// schema's is. It answers with the document, `None` for one it does not have, which the
    /// report then names, or an error, which fails the load. Each URI is asked for once, and no
    /// more than 256 of them; the schema is read once, when no document is left to ask for. A `file:` document that only `$ref`s written as absolute paths
    /// lead to (`/etc/common.json`, `file:///etc/common.json`), or resolved against an `$id`
    /// written as one (`"$id": "file:///etc/anchor.json"` above `"$ref": "common.json"`), is
    /// asked for without a path: such a `$ref` names a place of the file system, not one
    /// beside the schema. The document's own `$id` is the base of the paths, and does not count.
    ///
    /// ```
    /// use jlens_schema::SchemaLoader;
    /// use serde_json::json;
    ///
    /// let order = json!({
    ///     "$id": "https://example.com/schemas/order.json",
    ///     "properties": {
    ///         "customer": {"$ref": "common.json#/$defs/person"},
    ///         "carrier": {"$ref": "https://example.org/carrier.json"}
    ///     }
    /// });
    /// let mut asked = Vec::new();
    /// let (schema, report) = SchemaLoader::new()
    ///     .load_asking("", &order, |uri, relative| {
    ///         asked.push((uri.to_owned(), relative.map(str::to_owned)));
    ///         Ok((relative == Some("common.json"))
    ///             .then(|| json!({"$defs": {"person": {"type": "object"}}})))
    ///     })
    ///     .unwrap();
    /// assert_eq!(asked[0].1.as_deref(), Some("common.json"));
    /// assert_eq!(asked[1], ("https://example.org/carrier.json".to_owned(), None));
    /// assert_eq!(report.documents(), ["https://example.org/carrier.json"]);
    /// assert!(schema.shape_at("customer").is_some());
    /// ```
    pub fn load_asking(
        &self,
        uri: &str,
        document: &JsonValue,
        mut give: impl FnMut(&str, Option<&str>) -> Result<Option<JsonValue>, String>,
    ) -> Result<(Schema, LoadReport), String> {
        is_schema(document)?;
        let base = match document.get("$id").and_then(JsonValue::as_str) {
            Some(id) => resolve(uri, split_fragment(id).0),
            None => uri.to_owned(),
        };
        // The documents are found before any is read: each is indexed once, when it is given,
        // and the schema imported once, at the end (0.40 #61). The walk that finds them looks at
        // every schema a load reads, so it is taken only while a `$ref` leads to a document that
        // is missing, which most schemas have none of (0.40 #81).
        let given = Given::default();
        let mut answers = given.0.iter();
        let mut asked: HashSet<usize> = HashSet::new();
        let mut index = self.index(uri, document);
        let mut reached = Reached::new(document);
        while index.misses_a_document() {
            let documents = index.documents.len();
            for (missing, by_path) in reached.missing(&index) {
                if asked.contains(&missing) {
                    continue;
                }
                let Some(answer) = answers.next() else {
                    break;
                };
                let uri = index.uris[missing].clone();
                // A `file:` document that only absolute paths lead to, written so or through an
                // `$id`, is not beside the schema.
                let beside = by_path || !is_file(&uri);
                let relative = beside.then(|| relative(&base, &uri)).flatten();
                if let Some(document) = give(&uri, relative.as_deref())? {
                    let (uri, document) = answer.get_or_init(|| (uri, document));
                    index.add(uri, document);
                }
                asked.insert(missing);
            }
            if index.documents.len() == documents {
                break;
            }
        }
        Importer::new(index, document).read(document)
    }
}

/// Fails for a document that is not a JSON Schema.
fn is_schema(document: &JsonValue) -> Result<(), String> {
    match document.is_object() || document.is_boolean() {
        true => Ok(()),
        false => Err("a JSON Schema must be an object or a boolean".into()),
    }
}

/// The documents one load asks for, at most.
const ASKED: usize = 256;

/// The answers to what a load asks, each a document with its URI, in the place its question
/// was given: they stay there while the load reads them. As deep as they are, they are dropped
/// without recursion (0.40 #57).
struct Given(Vec<OnceCell<(String, JsonValue)>>);

impl Default for Given {
    fn default() -> Self {
        Given((0..ASKED).map(|_| OnceCell::new()).collect())
    }
}

impl Drop for Given {
    fn drop(&mut self) {
        let answers = self.0.drain(..).filter_map(OnceCell::into_inner);
        answers.for_each(|(_, document)| jlens_core::drop_json(document));
    }
}

/// What a load has to tell of its JSON Schema ([`SchemaLoader::load`]): what it did not read,
/// and the tuples it read that say nothing of the items after them.
///
/// A text of the report repeats what the schema writes once: a place, the names of all that is
/// around it, a URI, the `$id` it is resolved against. Those longer than 256 bytes count in a
/// budget, in proportion to the schema up to a limit and of 25 MB at least. Past it, which no
/// schema gets to unless it is made to, each has its two ends alone, with `…` between them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct LoadReport {
    /// The `$ref`s that were not followed, in the order the load met them. A `$ref` that
    /// nothing of the schema leads to is not read, and so not reported.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unresolved: Vec<UnresolvedRef>,
    /// The keywords that were not read where leaving them out could give a false warning, in
    /// the order the load met them: the schema that has one says nothing of its place.
    /// Keywords that only narrow what a place may hold (`not`, `maxLength`) are left out
    /// without a word, as they cannot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<UnreadKeyword>,
    /// The tuples that say nothing of the items after them, in the order the load met them:
    /// any item may follow, so the items of the array are known only at a literal index inside
    /// the tuple. Unlike the places of the other two lists, these were read: the list tells
    /// where a schema may say less than its author meant.
    #[serde(rename = "openTuples", skip_serializing_if = "Vec::is_empty")]
    pub open_tuples: Vec<OpenTuple>,
    /// The schemas read less closely than they are written, in the order the load finished
    /// them: their shapes repeat a part of theirs (the positions of a closed tuple as its items,
    /// the other fields of a branch of `allOf` beside each pattern), and the copies of those
    /// parts would pass the load's budget, which is in proportion to the schema up to a limit.
    /// The copies are left out, and the places they stood for are unknown, which a value can
    /// never contradict.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub simplified: Vec<Simplified>,
}

impl LoadReport {
    /// Whether the load has nothing to tell: everything was read whole, and no tuple is open.
    pub fn is_empty(&self) -> bool {
        self.unresolved.is_empty()
            && self.unread.is_empty()
            && self.open_tuples.is_empty()
            && self.simplified.is_empty()
    }

    /// The URIs of the documents that were not given, each once: with them, the load would
    /// follow the `$ref`s that lead there.
    pub fn documents(&self) -> Vec<&str> {
        let documents = (self.unresolved.iter()).filter_map(|u| u.document.as_deref());
        let each: IndexSet<&str> = documents.collect();
        each.into_iter().collect()
    }
}

/// A `$ref` that a load did not follow: its place in the schema is unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct UnresolvedRef {
    /// Where the `$ref` is written: the URI of its document, as it was given, and a JSON
    /// Pointer as its fragment (`#/properties/carrier` in a document given with no URI).
    pub place: String,
    /// The `$ref` as written.
    pub reference: String,
    /// The `$ref` resolved against its base: the place it names.
    pub uri: String,
    /// The URI of the document that was not given. `None` when the document is there and has
    /// no such place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<String>,
    /// Whether the `$ref` is a relative path (`common.json`, `../shared/a.json`) that only
    /// `$id`s written as relative paths stand between it and its document's base, so that it
    /// names a file beside that document: one resolved against an `$id` such as
    /// `file:///etc/anchor.json` or `/etc/anchor.json` names a place of the file system, as
    /// an absolute `$ref` does.
    #[serde(skip)]
    by_path: bool,
}

/// A keyword that a load did not read: the place of the schema that has it is unknown.
///
/// ```
/// use jlens_schema::SchemaLoader;
/// use serde_json::json;
///
/// let (_, report) = SchemaLoader::new()
///     .load(&json!({"properties": {"code": {"type": ["string", "int"]}}}))
///     .unwrap();
/// assert_eq!(report.unread[0].place, "#/properties/code");
/// assert_eq!(report.unread[0].keyword, "type");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct UnreadKeyword {
    /// Where the schema that has the keyword is, as [`UnresolvedRef::place`] gives it.
    pub place: String,
    /// The keyword: `$dynamicRef` or `$recursiveRef`, which the scope of a validation
    /// resolves, or `type` with a name that is not a JSON type.
    pub keyword: String,
}

/// A tuple that says nothing of the items after it: `prefixItems`, or `items` as an array
/// until draft-07, with no schema for the rest (`items`, `additionalItems`,
/// `unevaluatedItems`) and no `maxItems` that keeps the array to the tuple. JSON Schema then
/// allows any item after the tuple, so a step over the array, an index past the tuple and a
/// computed one are not checked; a literal index inside the tuple is. `false` for the rest, or
/// `maxItems`, closes the tuple, and `true` says that it is open on purpose: neither is listed.
///
/// ```
/// use jlens_schema::SchemaLoader;
/// use serde_json::json;
///
/// let point = json!({"type": "array", "prefixItems": [{"type": "number"}, {"type": "number"}]});
/// let (_, report) = SchemaLoader::new()
///     .load(&json!({"properties": {"point": point}}))
///     .unwrap();
/// assert_eq!(report.open_tuples[0].place, "#/properties/point");
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct OpenTuple {
    /// Where the schema that has the tuple is, as [`UnresolvedRef::place`] gives it.
    pub place: String,
}

/// A schema that a load read less closely than it is written ([`LoadReport::simplified`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Simplified {
    /// Where the schema is, as [`UnresolvedRef::place`] gives it.
    pub place: String,
}

/// The `$ref` to the document itself.
const ROOT: &str = "#";
/// The name of a place that is missing, where the load has no name to give it: its `$ref` has no
/// base that is known, or its URI would pass the budget ([`Texts`]). It leads nowhere, in a
/// document written back too, and no definition has it.
const NOWHERE: &str = "#/…";
/// The keywords that, beside the `$ref` of a schema, hold for its target too: the target is
/// copied in the place of the `$ref`, a definition too, as a shape that refers to a definition
/// has its shape or its own ([`Shape::references`]), not both: those that hold of its
/// values, the bounds and the format among them, and the domain of its values. Annotations,
/// and OpenAPI's `nullable`, which adds a value, leave the reference as it is.
const BESIDE: [&str; 25] = [
    "type",
    "enum",
    "const",
    "required",
    "properties",
    "patternProperties",
    "additionalProperties",
    "unevaluatedProperties",
    "allOf",
    "anyOf",
    "oneOf",
    "if",
    "dependentSchemas",
    "dependentRequired",
    "dependencies",
    "items",
    "prefixItems",
    "additionalItems",
    "unevaluatedItems",
    "minItems",
    "maxItems",
    "minimum",
    "maximum",
    "format",
    "x-jlens-domain",
];

/// Whether the schema `map` has keywords beside its `$ref` that hold for its target too
/// ([`BESIDE`]).
fn beside_reference(map: &Map<String, JsonValue>) -> bool {
    map.keys().any(|k| BESIDE.contains(&k.as_str()))
}

/// Whether `node` is a schema that only refers to another: a `$ref` with no keyword beside it
/// that holds for its target ([`BESIDE`]).
fn only_refers(node: &JsonValue) -> bool {
    match node {
        JsonValue::Object(map) => {
            keyword_of(map, "$ref").is_some_and(JsonValue::is_string) && !beside_reference(map)
        }
        _ => false,
    }
}

/// Drops the definitions that neither `root` nor a definition kept refers to. The load makes a
/// definition at a `$ref` that leads back to itself, and a branch that may be anything beside
/// it can leave that `$ref` out of the union (`either`): the definition, written back, would not
/// be read again (0.39 #31). The walk keeps its own stack of shapes.
fn drop_unreferenced(root: &Shape, definitions: &mut Definitions) {
    if definitions.is_empty() {
        return;
    }
    let mut reached: HashSet<&str> = HashSet::new();
    let mut pending: Vec<&Shape> = vec![root];
    while let Some(shape) = pending.pop() {
        for name in &shape.references {
            if let Some((name, definition)) = definitions.get_key_value(name.as_str())
                && reached.insert(name.as_str())
            {
                pending.push(definition);
            }
        }
        pending.extend(shape.inside());
    }
    if reached.len() < definitions.len() {
        let reached: HashSet<String> = reached.into_iter().map(str::to_owned).collect();
        definitions.retain(|name, _| reached.contains(name));
    }
}

/// A step of a JSON Pointer, from a value to one inside it.
#[derive(Clone, Copy)]
enum Step<'d> {
    Field(&'d str),
    Item(usize),
}

/// Adds `step` to a JSON Pointer.
fn push_step(pointer: &mut String, step: Step<'_>) {
    pointer.push('/');
    match step {
        Step::Field(mut name) => {
            while let Some(at) = name.find(['~', '/']) {
                let (before, rest) = name.split_at(at);
                pointer.push_str(before);
                pointer.push_str(if rest.starts_with('~') { "~0" } else { "~1" });
                name = &rest[1..];
            }
            pointer.push_str(name);
        }
        Step::Item(at) => pointer.push_str(&at.to_string()),
    }
}

/// Whether `value` may have others inside.
fn holds_values(value: &JsonValue) -> bool {
    value.is_object() || value.is_array()
}

/// Where [`Schema::to_json_schema`] writes the definitions.
const DEFINITIONS: &str = "#/$defs/";

/// How the export writes references: the definitions, and the `$ref`s that lead nowhere.
struct Written<'a> {
    definitions: &'a Definitions,
    /// The names of `$ref`s that lead nowhere whose text leads somewhere in the document
    /// written: written under `$defs`, where the schema defines nothing of that name.
    moved: HashSet<&'a str>,
    /// The names met of `$ref`s that lead nowhere in this document, a fragment alone.
    nowhere: RefCell<IndexSet<&'a str>>,
    /// What the document may still copy to tell a closed tuple ([`closes`]): a load that
    /// simplified the tuple's items had copied more than its budget there.
    copies: RefCell<Copies>,
}

impl<'a> Written<'a> {
    /// The document of `root` and `definitions`, given a budget of copies as a load of it would
    /// have ([`load_budget`]).
    fn new(root: &Shape, definitions: &'a Definitions, moved: HashSet<&'a str>) -> Self {
        let weight = (std::iter::once(root).chain(definitions.values()))
            .map(|shape| shapes_within(shape, u64::MAX).unwrap_or(u64::MAX))
            .fold(0_u64, u64::saturating_add);
        Written {
            definitions,
            moved,
            nowhere: RefCell::default(),
            copies: RefCell::new(Copies::new(load_budget(weight))),
        }
    }
}

/// Whether `items` are those of `positions` alone, so that no item follows them: their
/// positions merged within the document's copies, `false` past them. What some of the values are
/// is left out of both, as the load merges the positions before it is told, and is looked for in
/// the positions apart ([`gives_some`]).
fn closes(items: &Shape, positions: &[Shape], to: &Written<'_>) -> bool {
    let mut copies = to.copies.borrow_mut();
    copies.cut = false;
    if !tells_some(items) && !positions.iter().any(tells_some) {
        let merged = tuple_items(positions, None, &mut copies);
        return !copies.cut && *items == merged;
    }
    if !gives_some(items, positions, &mut copies) {
        return false;
    }
    let positions: Vec<Shape> = positions.iter().map(for_all_values).collect();
    let merged = tuple_items(&positions, None, &mut copies);
    !copies.cut && for_all_values(items) == merged
}

/// Whether all that `items` and what is inside them tell of some of the values
/// ([`Shape::some_values`]) is told by `positions`, of all their values or of some of them;
/// `false` past the copies.
fn gives_some(items: &Shape, positions: &[Shape], copies: &mut Copies) -> bool {
    // Each place with the places that it was merged from.
    let mut pending: Vec<(&Shape, Vec<&Shape>)> = vec![(items, positions.iter().collect())];
    while let Some((shape, mut from)) = pending.pop() {
        if !copies.walk(from.len()) {
            return false;
        }
        let some: Vec<&Shape> = from.iter().flat_map(|from| &from.some_values).collect();
        from.extend(some);
        for told in &shape.some_values {
            if !copies.walk(from.len()) || !from.contains(&told) {
                return false;
            }
        }
        for (name, field) in &shape.fields {
            let from = from.iter().filter_map(|from| from.field_shape(name));
            pending.push((&field.shape, from.collect()));
        }
        for inside in shape.inside_values().filter(|shape| tells_some(shape)) {
            pending.push((inside, from.iter().flat_map(|from| from.inside()).collect()));
        }
    }
    true
}

/// Whether `shape`, or one inside it, says what some of the values are ([`Shape::some_values`]).
fn tells_some(shape: &Shape) -> bool {
    let mut pending = vec![shape];
    while let Some(shape) = pending.pop() {
        if !shape.some_values.is_empty() {
            return true;
        }
        pending.extend(shape.inside().filter(|shape| shape.holds_shapes()));
    }
    false
}

/// A copy of `shape` without what it says of some of the values ([`Shape::some_values`]).
fn for_all_values(shape: &Shape) -> Shape {
    let mut out = shape.clone();
    let mut pending = vec![&mut out];
    while let Some(shape) = pending.pop() {
        shape.some_values = Vec::new();
        let (inside, _) = shape.inside_mut();
        pending.extend(inside.filter(|shape| shape.holds_shapes()));
    }
    out
}

/// Whether `name`, a `$ref` in the document `doc`, leads to a place of it: a JSON Pointer in
/// a fragment, as `doc` writes no `$id` or `$anchor`.
fn leads_somewhere(doc: &JsonValue, name: &str) -> bool {
    (name.strip_prefix('#'))
        .and_then(percent_decode)
        .is_some_and(|pointer| pointer.starts_with('/') && doc.pointer(&pointer).is_some())
}

/// The `$ref` to the definition `name`, as a JSON Pointer in a fragment, where `%` begins an
/// escape. A name the schema does not define is that of a `$ref` the load did not follow: the
/// URI it resolved to, written back as it is, unless it leads somewhere in the document written
/// ([`Written::moved`]): it is then written as a definition's, which the schema does not have.
fn reference_to<'a>(name: &'a str, to: &Written<'a>) -> String {
    if !to.definitions.contains_key(name) && !to.moved.contains(name) {
        if name.starts_with('#') {
            to.nowhere.borrow_mut().insert(name);
        }
        return name.to_owned();
    }
    let pointer = name.replace('~', "~0").replace('/', "~1");
    format!("{DEFINITIONS}{}", pointer.replace('%', "%25"))
}

/// The keywords of an exported shape that say what it is rather than what it holds: beside
/// the `anyOf` of a shape that has its definitions' shape or its own, not in its own branch.
const ANNOTATIONS: [&str; 5] = [
    "title",
    "description",
    "examples",
    "x-jlens-domain",
    "x-jlens-hidden",
];

fn export<'a>(shape: &'a Shape, to: &Written<'a>) -> JsonValue {
    if jlens_core::stack::exhausted() {
        return JsonValue::Bool(true);
    }
    jlens_core::stack::grow(|| export_inner(shape, to))
}

fn export_inner<'a>(shape: &'a Shape, to: &Written<'a>) -> JsonValue {
    let mut out = Map::new();
    let references = || {
        (shape.references.iter())
            .map(|name| json!({"$ref": reference_to(name, to)}))
            .collect::<Vec<JsonValue>>()
    };
    // A shape with types of its own has them or those of its definitions: written last, as
    // one branch or another.
    match shape.references.as_slice() {
        _ if !shape.types.is_empty() => {}
        // What some of the values are, beside a branch that any other is of.
        _ if !shape.some_values.is_empty() => {
            let mut branches = references();
            branches.extend(shape.some_values.iter().map(|some| export(some, to)));
            branches.push(Map::new().into());
            out.insert("anyOf".into(), branches.into());
        }
        [] => {}
        [name] => {
            out.insert("$ref".into(), reference_to(name, to).into());
        }
        _ => {
            out.insert("anyOf".into(), references().into());
        }
    }
    let types: Vec<JsonValue> = shape.types.iter().map(|t| t.name().into()).collect();
    match types.len() {
        0 => {}
        1 => {
            out.insert("type".into(), types[0].clone());
        }
        _ => {
            out.insert("type".into(), types.into());
        }
    }
    if let Some(label) = &shape.label {
        out.insert("title".into(), label.clone().into());
    }
    if let Some(d) = &shape.description {
        out.insert("description".into(), d.clone().into());
    }
    if let Some(f) = &shape.format {
        out.insert("format".into(), f.clone().into());
    }
    if let Some(e) = &shape.enumeration {
        out.insert("enum".into(), value_copies(e).into());
        if shape.enumeration_inferred {
            out.insert("x-jlens-enum-inferred".into(), true.into());
        }
    }
    if let Some(d) = &shape.domain {
        out.insert("x-jlens-domain".into(), d.clone().into());
    }
    if let Some(m) = shape.minimum {
        out.insert("minimum".into(), json_number(m));
    }
    if let Some(m) = shape.maximum {
        out.insert("maximum".into(), json_number(m));
    }
    if let Some(n) = shape.min_items.filter(|n| *n > 0) {
        out.insert("minItems".into(), n.into());
        if shape.min_items_inferred {
            out.insert("x-jlens-min-items-inferred".into(), true.into());
        }
    }
    if !shape.examples.is_empty() {
        out.insert("examples".into(), value_copies(&shape.examples).into());
    }
    if !shape.fields.is_empty() {
        let mut props = Map::new();
        let mut required = Vec::new();
        for (name, field) in &shape.fields {
            let mut p = export(&field.shape, to);
            if field.required {
                required.push(JsonValue::from(name.clone()));
            } else if let JsonValue::Object(m) = &mut p
                && field.presence > 0.0
            {
                m.insert("x-jlens-presence".into(), json_number(field.presence));
            }
            props.insert(name.clone(), p);
        }
        out.insert("properties".into(), props.into());
        if !required.is_empty() {
            out.insert("required".into(), required.into());
        }
    }
    if let Some(other) = &shape.other_fields {
        if !other.patterns.is_empty() {
            let patterns: Map<String, JsonValue> = other
                .patterns
                .iter()
                .map(|(pattern, p)| (pattern.clone(), export(p, to)))
                .collect();
            out.insert("patternProperties".into(), patterns.into());
        }
        match other.rest.as_deref() {
            None => {
                out.insert("additionalProperties".into(), false.into());
            }
            // Patterns alone leave the other fields unknown when read back.
            Some(rest) if *rest == Shape::default() && !other.patterns.is_empty() => {}
            Some(rest) if *rest == Shape::default() => {
                out.insert("additionalProperties".into(), true.into());
            }
            Some(rest) => {
                out.insert("additionalProperties".into(), export(rest, to));
            }
        }
    }
    let mut max_items = shape.max_items;
    if !shape.prefix_items.is_empty() {
        let positions: Vec<JsonValue> =
            (shape.prefix_items.iter()).map(|p| export(p, to)).collect();
        out.insert("prefixItems".into(), positions.into());
    }
    let length = shape.prefix_items.len() as u64;
    match &shape.items {
        // A closed tuple, whose items are those of its positions: no item follows them.
        Some(items)
            if length > 0
                && max_items.is_some_and(|n| n <= length)
                && closes(items, &shape.prefix_items, to) =>
        {
            out.insert("items".into(), false.into());
            max_items = max_items.filter(|n| *n < length);
        }
        // An open one, of whose items nothing is told but what is at its positions.
        Some(items)
            if !items.some_values.is_empty()
                && **items == items_at(&shape.prefix_items, &mut to.copies.borrow_mut()) => {}
        Some(items) => {
            out.insert("items".into(), export(items, to));
        }
        None => {}
    }
    if let Some(n) = max_items {
        out.insert("maxItems".into(), n.into());
    }
    if shape.hidden {
        out.insert("x-jlens-hidden".into(), true.into());
    }
    for (keyword, value) in &shape.extensions {
        out.entry(keyword.clone())
            .or_insert_with(|| clone_json(value));
    }
    if shape.references.is_empty() || shape.types.is_empty() {
        return out.into();
    }
    let (mut top, mut own) = (Map::new(), Map::new());
    for (keyword, value) in out {
        let annotation = ANNOTATIONS.contains(&keyword.as_str())
            || keyword.starts_with("x-") && !READ_EXTENSIONS.contains(&keyword.as_str());
        if annotation { &mut top } else { &mut own }.insert(keyword, value);
    }
    let mut branches = references();
    branches.push(own.into());
    let mut out = Map::new();
    out.insert("anyOf".into(), branches.into());
    out.extend(top);
    out.into()
}

fn json_number(n: f64) -> JsonValue {
    if n.fract() == 0.0 && n.abs() < 9e15 {
        (n as i64).into()
    } else {
        json!(n)
    }
}

/// What `map.get(name)` gives for a keyword of the schema `map`. Most schemas have few keywords,
/// which are all compared with the name in less time than it is hashed.
fn keyword_of<'d>(map: &'d Map<String, JsonValue>, name: &str) -> Option<&'d JsonValue> {
    if map.len() > FEW_KEYWORDS {
        return map.get(name);
    }
    let mut keywords = map.iter();
    (keywords.find(|(keyword, _)| *keyword == name)).map(|(_, value)| value)
}

/// The most keywords that [`keyword_of`] looks at one by one.
const FEW_KEYWORDS: usize = 12;

/// What tells one node of a document from every other: where it is.
fn address(node: &JsonValue) -> usize {
    std::ptr::from_ref(node) as usize
}

/// The schemas directly under the schema `map` that the import reads, in the order it reads
/// them. Keep it in step with [`Importer::import`]: a `$ref` under a keyword that is missing
/// here is not seen by the search for recursion, nor the document it leads to asked for; one
/// under a keyword that the import does not read would ask for a document in vain. A schema that
/// is `true` is one of them wherever a shape is made for it, as each weighs in the load's budget.
/// `map` has no [`unread_keyword`], with which nothing of it is read, and is at `depth`.
fn subschemas<'d>(
    map: &'d Map<String, JsonValue>,
    depth: Depth,
    out: &mut Vec<(&'d JsonValue, Depth)>,
) {
    let (same, inside) = (depth.same(), depth.inside());
    for key in ["allOf", "anyOf", "oneOf"] {
        if let Some(JsonValue::Array(branches)) = keyword_of(map, key) {
            out.extend(branches.iter().map(|s| (s, same)));
        }
    }
    let named = |keys: [&'static str; 2]| {
        let maps = keys
            .into_iter()
            .filter_map(|key| keyword_of(map, key)?.as_object());
        maps.flat_map(Map::values)
    };
    let fields = named(["properties", "patternProperties"]);
    out.extend(fields.map(|s| (s, inside)));
    let (tuple, rest) = tuple_and_rest(map);
    let others = other_properties(map).filter(|s| **s != JsonValue::Bool(false));
    let items = tuple.into_iter().flatten();
    let items = items.chain(rest.filter(|s| s.is_object()));
    out.extend(others.into_iter().chain(items).map(|s| (s, inside)));
    if keyword_of(map, "if").is_some() {
        let conditions = ["then", "else"]
            .into_iter()
            .filter_map(|key| keyword_of(map, key));
        out.extend(conditions.map(|s| (s, same)));
    }
    let conditions = named(["dependentSchemas", "dependencies"]).filter(|s| !s.is_array());
    out.extend(conditions.map(|s| (s, same)));
}

/// What the object schema `map` says of the fields it does not list, in no pattern either:
/// `additionalProperties`, or else `unevaluatedProperties`, which leaves out those that the other
/// schemas of the value give too ([`Importer::other_fields_left`]).
fn other_properties(map: &Map<String, JsonValue>) -> Option<&JsonValue> {
    keyword_of(map, "additionalProperties").or_else(|| keyword_of(map, "unevaluatedProperties"))
}

/// The schemas of the first items in the array schema `map` (`prefixItems`, or `items` as an
/// array until draft-07), and what it says of the items after them (`items` after `prefixItems`,
/// `additionalItems`), or of every item without a tuple.
fn tuple_and_rest(map: &Map<String, JsonValue>) -> (Option<&Vec<JsonValue>>, Option<&JsonValue>) {
    let (tuple, rest) = match (keyword_of(map, "prefixItems"), keyword_of(map, "items")) {
        (Some(JsonValue::Array(tuple)), rest) => (Some(tuple), rest),
        (_, Some(JsonValue::Array(tuple))) => (Some(tuple), keyword_of(map, "additionalItems")),
        (_, items) => (None, items),
    };
    // `unevaluatedItems` is the rest where nothing else is; an item `contains` matches
    // escapes it.
    let rest = rest.or_else(|| {
        (keyword_of(map, "contains").is_none())
            .then(|| keyword_of(map, "unevaluatedItems"))
            .flatten()
    });
    (tuple, rest)
}

/// The keyword of the schema `map` that the load does not read and that leaves its place
/// unknown: a dynamic reference, which the scope of a validation resolves, or a `type` that
/// names what is not a JSON type.
fn unread_keyword(map: &Map<String, JsonValue>) -> Option<&'static str> {
    for keyword in ["$dynamicRef", "$recursiveRef"] {
        if keyword_of(map, keyword).is_some_and(JsonValue::is_string) {
            return Some(keyword);
        }
    }
    let known = |t: &JsonValue| t.as_str().and_then(JsonType::from_name).is_some();
    match keyword_of(map, "type") {
        None => None,
        Some(JsonValue::Array(types)) if types.iter().all(known) => None,
        Some(t) if known(t) => None,
        Some(_) => Some("type"),
    }
}

/// What a load reads of a target of `$ref`s, or of the document, but for the targets written
/// inside it: a node of the graph that tells how much a load reads ([`Plan`]). Each value of the
/// documents is in one area at most, however many targets are around it.
#[derive(Debug, Default)]
struct Area {
    /// The number of its values, each with the weight of the text it keeps ([`kept_weight`]).
    own: u64,
    /// How deep its schemas are, and the targets written inside it. None that says nothing
    /// (`true`, `false` or `{}`) counts a level ([`Importer::import_part_inner`]).
    levels: Depth,
    /// The targets written inside it, and how deep each is, if it counts a level.
    inside: Vec<(usize, Depth)>,
    /// The target of each `$ref` in it, once for each time it is written, but for those with
    /// keywords beside them, whose targets are copied ([`BESIDE`]): a definition on a cycle through
    /// them only would not be one once written back.
    refers: Vec<usize>,
}

impl Area {
    /// The target at `edge` among those that the area leads to.
    fn leads(&self, edge: usize) -> Option<usize> {
        let inside = || self.inside.get(edge - self.refers.len());
        (self.refers.get(edge).copied()).or_else(|| inside().map(|(target, _)| *target))
    }
}

/// For each of `areas`, whether a `$ref` leads back to it from what a reading of it reads (Tarjan's
/// strongly connected components, without recursion). A target that is only written inside one on
/// a cycle is not on it.
fn on_a_cycle(areas: &[Area]) -> Vec<bool> {
    const UNSEEN: usize = usize::MAX;
    let count = areas.len();
    let mut index = vec![UNSEEN; count];
    let mut low = vec![0; count];
    // One area of the component of each, the same for all, once the component is known: until
    // then an area seen is on the stack.
    let mut component = vec![UNSEEN; count];
    let mut stack = Vec::new();
    let mut next = 0;
    for start in 0..count {
        if index[start] != UNSEEN {
            continue;
        }
        let mut work = vec![(start, 0)];
        index[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        while let Some(&(node, edge)) = work.last() {
            if let Some(target) = areas[node].leads(edge) {
                let top = work.len() - 1;
                work[top].1 += 1;
                if index[target] == UNSEEN {
                    index[target] = next;
                    low[target] = next;
                    next += 1;
                    stack.push(target);
                    work.push((target, 0));
                } else if component[target] == UNSEEN {
                    low[node] = low[node].min(index[target]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == index[node] {
                while let Some(member) = stack.pop() {
                    component[member] = node;
                    if member == node {
                        break;
                    }
                }
            }
        }
    }
    let mut cyclic = vec![false; count];
    for (node, area) in areas.iter().enumerate() {
        for &target in &area.refers {
            cyclic[target] |= component[target] == component[node];
        }
    }
    cyclic
}

/// `areas` in an order where each comes after those that its size takes in: the targets inside it
/// and those that its `$ref`s copy, which are not `cyclic` ([`on_a_cycle`]).
fn in_order(areas: &[Area], cyclic: &[bool]) -> Vec<usize> {
    let mut order = Vec::with_capacity(areas.len());
    let mut seen = vec![false; areas.len()];
    let mut pending: Vec<(usize, bool)> = (0..areas.len()).map(|node| (node, false)).collect();
    while let Some((node, after)) = pending.pop() {
        if after {
            order.push(node);
        } else if !std::mem::replace(&mut seen[node], true) {
            pending.push((node, true));
            let area = &areas[node];
            pending.extend(area.inside.iter().map(|(target, _)| (*target, false)));
            let copied = area.refers.iter().filter(|target| !cyclic[**target]);
            pending.extend(copied.map(|target| (*target, false)));
        }
    }
    order
}

/// For each target that only refers to another, given what each leads to if so (`next`), the last
/// of the chain it begins that does too: the one whose `$ref` leads out of the chain, or any of
/// them where the chain leads back to itself.
fn last_in_chain(next: &[Option<usize>]) -> Vec<Option<usize>> {
    let mut last = vec![None; next.len()];
    for start in 0..next.len() {
        let mut chain = Vec::new();
        let mut at = start;
        while last[at].is_none()
            && let Some(target) = next[at]
        {
            last[at] = Some(at);
            chain.push(at);
            at = target;
        }
        let end = last[at].or(chain.last().copied());
        for target in chain {
            last[target] = end;
        }
    }
    last
}

/// The least number of JSON values that the shapes of a schema may be read from, whatever the
/// size of its documents.
const LEAST_BUDGET: u64 = 100_000;
/// How many times the size of its documents, in JSON values, a schema may be read from, while
/// that is no more than [`MOST_AGAIN`] over them.
const BUDGET_FACTOR: u64 = 16;
/// The most JSON values that a schema may be read from over those of its documents: what its
/// `$ref`s read again has an end, whatever its size. The shapes of as many take some 300 MB. Of
/// the public schemas looked at, two are read otherwise under a lower one: that of Vega-Lite under
/// 373,000, and that of Azure Pipelines under 313,000.
const MOST_AGAIN: u64 = 500_000;

/// The JSON values that a schema may be read from, the load's budget, where its documents have
/// `values` of them.
fn load_budget(values: u64) -> u64 {
    #[cfg(test)]
    let least = LEAST.get();
    #[cfg(not(test))]
    let least = LEAST_BUDGET;
    (values.saturating_mul(BUDGET_FACTOR))
        .min(values.saturating_add(MOST_AGAIN))
        .max(least)
}

#[cfg(test)]
thread_local! {
    /// [`LEAST_BUDGET`], which a test lowers to have small schemas read as the large ones are.
    static LEAST: std::cell::Cell<u64> = const { std::cell::Cell::new(LEAST_BUDGET) };
}

/// The bytes of text that weigh as much as one value in the load's budget, about what a shape
/// takes of its own: a copy keeps the text it is given (a `description`, an `enum`, an
/// extension's value), so a schema whose few values hold long texts copies them within the
/// budget too, not as one value each.
const TEXT_PER_VALUE: u64 = 256;

/// The keywords of a schema that take as long to look at as one value to read, about half a
/// microsecond: more than any schema has, unless it is made to.
const LOOKS_PER_VALUE: u64 = 64;

/// The looks, of [`LOOKS_PER_VALUE`], at one of the schemas that an `if` tests, besides those at
/// its keywords.
const LOOKS_PER_TEST: u64 = 8;

/// The weight in the load's budget of `value`, kept as written by a shape (`enum`, `const`,
/// `examples`, an extension's value): one for each value, and one for each [`TEXT_PER_VALUE`]
/// bytes of its text, names included. Iterative, as the value may be deep.
fn value_weight(value: &JsonValue) -> u64 {
    let (mut values, mut bytes) = (0_u64, 0_u64);
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        values += 1;
        match value {
            JsonValue::String(text) => bytes += text.len() as u64,
            JsonValue::Array(items) => pending.extend(items),
            JsonValue::Object(map) => {
                for (name, value) in map {
                    bytes += name.len() as u64;
                    pending.push(value);
                }
            }
            _ => {}
        }
    }
    values + bytes / TEXT_PER_VALUE
}

/// The weight in the load's budget of what a shape keeps of schema `map` besides its own value
/// and its subschemas: its texts (`description`, `title`, `format`...), the names of its fields
/// and patterns, the values it keeps as written ([`value_weight`]), and the shapes that no
/// subschema stands for: those of the fields it requires without listing them, each of which may
/// be a field of its own ([`place_required`]), those of the fields that its conditions name
/// ([`Importer::import_conditions`]), and that of the fields no pattern of it matches, where it
/// says nothing of them. What each reading of `map` looks at and keeps nothing of weighs by its
/// time: its keywords, those that its `if` tests and the types it lists, [`LOOKS_PER_VALUE`] as one
/// value, and one for each name it requires past as many as the fields it lists, which repeats
/// another.
fn kept_weight(map: &Map<String, JsonValue>) -> u64 {
    let (mut values, mut bytes) = (0_u64, 0_u64);
    let mut looks = map.len() as u64;
    for (key, value) in map {
        match (key.as_str(), value) {
            (keyword, _) if keyword.starts_with("x-") => {
                bytes += keyword.len() as u64;
                values += value_weight(value);
            }
            (_, JsonValue::String(text)) => bytes += text.len() as u64,
            ("enum" | "const" | "examples", _) => values += value_weight(value),
            ("properties" | "patternProperties", JsonValue::Object(names)) => {
                bytes += names.keys().map(|name| name.len() as u64).sum::<u64>();
                let others = key == "patternProperties" && !names.is_empty();
                values += u64::from(others && other_properties(map).is_none());
            }
            ("required", JsonValue::Array(names)) => {
                let fields = keyword_of(map, "properties").and_then(JsonValue::as_object);
                let mut listed = fields.map_or(0, Map::len);
                for name in names.iter().filter_map(JsonValue::as_str) {
                    if listed > 0 && fields.is_some_and(|fields| fields.contains_key(name)) {
                        listed -= 1;
                    } else {
                        values += 1;
                        bytes += name.len() as u64;
                    }
                }
            }
            ("type", JsonValue::Array(types)) => looks += types.len() as u64,
            ("dependentSchemas" | "dependentRequired" | "dependencies", JsonValue::Object(all)) => {
                for (name, needed) in all {
                    let needed = needed.as_array().into_iter().flatten();
                    let needed = needed.filter_map(JsonValue::as_str);
                    for name in needed.chain([name.as_str()]) {
                        values += 1;
                        bytes += name.len() as u64;
                    }
                }
            }
            ("if", test) => {
                for test in tested(test) {
                    looks += LOOKS_PER_TEST + test.len() as u64;
                    for name in names_in(test) {
                        values += 1;
                        bytes += name.len() as u64;
                    }
                }
            }
            _ => {}
        }
    }
    values + bytes / TEXT_PER_VALUE + looks / LOOKS_PER_VALUE
}

/// The weight in the load's budget of what `shape` keeps itself, its shapes inside left out:
/// one, and the weight of its texts and of the values it keeps as written.
fn shape_weight(shape: &Shape) -> u64 {
    let texts = [
        &shape.description,
        &shape.label,
        &shape.format,
        &shape.domain,
    ];
    let names = shape.fields.keys().chain(&shape.references);
    let patterns = (shape.other_fields.iter()).flat_map(|o| o.patterns.iter().map(|(p, _)| p));
    let mut bytes: u64 = (texts.into_iter().flatten().chain(names).chain(patterns))
        .map(|text| text.len() as u64)
        .sum();
    let mut values = 1_u64;
    let kept = shape.enumeration.iter().flatten().chain(&shape.examples);
    values += kept.map(value_weight).sum::<u64>();
    for (name, value) in &shape.extensions {
        bytes += name.len() as u64;
        values += value_weight(value);
    }
    values + bytes / TEXT_PER_VALUE
}

/// What takes time in a load past the reading of each value is counted in the steps of a match
/// ([`regress::INTERRUPT_INTERVAL`] of them), by how long it takes: this many for a value of the
/// budget, which is a copy.
const STEPS_PER_VALUE: u64 = 128;
/// The steps of looking at a field, a pattern or a position of a shape for what another schema says
/// of it ([`Copies::walk`]).
const STEPS_PER_LOOK: u64 = 8;
/// The steps of testing a name against a pattern, or of finding what one gives to a name it
/// matches, besides those of the match.
const STEPS_PER_TEST: u64 = 16;
/// The steps of compiling a pattern, besides those of each of its bytes
/// ([`STEPS_PER_PATTERN_BYTE`]).
const STEPS_PER_PATTERN: u64 = 256;
/// The steps of compiling each byte of a pattern.
const STEPS_PER_PATTERN_BYTE: u64 = 32;

/// The shapes a load may still copy where a shape repeats a part of its own: the positions of
/// a closed tuple as its items ([`tuple_items`]), the other fields of one schema beside each
/// pattern of another ([`union_others`]), the items of a branch of `anyOf` at each position
/// of another ([`positions_of_either`]), its other fields as each field another lists
/// ([`given_to_fields`]). Nested, each repeats the copies inside it: a schema of a few hundred
/// bytes would copy millions. Past the budget, a copy is left out, and the place it stood for is
/// unknown.
///
/// The budget bounds the time of a load as well as its memory: the walks that copy at each step
/// end where a copy is left out, those that tell where to copy (the fields a branch does not
/// list) ask for room before they begin, and the names tested against patterns count by the
/// steps they take.
struct Copies {
    /// The steps left, [`STEPS_PER_VALUE`] for each value that may be copied
    /// ([`shapes_within`]).
    left: u64,
    /// Whether a copy was left out since the schema being read began.
    cut: bool,
    /// Whether a shape waits for all that is said of its place to be read ([`settle`]).
    unsettled: bool,
    /// Whether a long list of the document or the definition being read may have the same twice
    /// ([`FEW_LISTED`]).
    repeated: bool,
}

impl Copies {
    /// A budget of `values` copied.
    fn new(values: u64) -> Copies {
        Copies {
            left: values.saturating_mul(STEPS_PER_VALUE),
            cut: false,
            unsettled: false,
            repeated: false,
        }
    }

    /// No budget.
    #[cfg(test)]
    fn unlimited() -> Copies {
        Copies::new(u64::MAX)
    }

    /// A copy of `shape`; `None` past the budget, which then leaves out every copy after it.
    fn copy(&mut self, shape: &Shape) -> Option<Shape> {
        self.room_for(shape, 1).then(|| shape.clone())
    }

    /// A copy of `shape` to wait beside another ([`add_condition`]), lost past the budget. It
    /// weighs as two do: the list of those that wait has room for as many more.
    fn copy_beside(&mut self, shape: &Shape) -> Shape {
        match self.room_for(shape, 2) {
            true => shape.clone(),
            false => Shape::lost(),
        }
    }

    /// Whether the budget has room for `count` copies of `shape`, which then count in it. Where
    /// it has not, the weighing that tells so counts instead: a shape too large to copy even
    /// once leaves nothing, and is not weighed again.
    fn room_for(&mut self, shape: &Shape, count: usize) -> bool {
        if count == 0 {
            return true;
        }
        let most = self.left / STEPS_PER_VALUE / count as u64;
        let weight = (most > 0).then(|| shapes_within(shape, most)).flatten();
        let weight_of_all = weight.map_or(most, |weight| weight * count as u64);
        looked(weight_of_all as usize);
        self.left -= weight_of_all * STEPS_PER_VALUE;
        self.cut |= weight.is_none();
        weight.is_some()
    }

    /// Counts `steps` in the budget, and tells whether it had room for them.
    fn spend(&mut self, steps: u64) -> bool {
        let within = steps <= self.left;
        looked(steps as usize);
        self.left = self.left.saturating_sub(steps);
        self.cut |= !within;
        within
    }

    /// Counts in the budget a walk over `count` fields, patterns or positions already read, for
    /// what one more schema says of each, and tells whether it had room for it. One over few of
    /// them takes no longer than the reading of that schema, which counts.
    fn walk(&mut self, count: usize) -> bool {
        count as u64 <= LOOKS_PER_VALUE || self.spend(count as u64 * STEPS_PER_LOOK)
    }

    /// `pattern`, one of `patternProperties`, compiled; `None` past the budget.
    fn compile(&mut self, pattern: &str) -> Option<Pattern> {
        let steps = STEPS_PER_PATTERN + pattern.len() as u64 * STEPS_PER_PATTERN_BYTE;
        self.spend(steps).then(|| Pattern::new(pattern))
    }

    /// Whether `pattern` matches `name`, as [`Pattern::matches`] tells it; `None` past the budget.
    fn test(&mut self, pattern: &Pattern, name: &str) -> Option<Option<bool>> {
        if !self.spend(STEPS_PER_TEST) {
            return None;
        }
        let (matches, steps) = pattern.matches(name);
        self.spend(steps).then_some(matches)
    }
}

/// The text that a load makes, which its documents do not hold as it is: the URIs that `$id`s and
/// `$ref`s resolve to, the names of the places that are missing, and where the report says each
/// thing is. The documents write once what each repeats, a long `$id` or the name of a field, and
/// each place that needs it would have a copy: 4,000 `$ref`s under an `$id` of 200 KB took 1.8 GB
/// (0.40 #77). So what one text can stand for is made once, and the rest weighs as the text of a
/// copy does, [`TEXT_PER_VALUE`] bytes as a value of the load's budget, in a pool of its own. One
/// no longer than that weighs nothing: the value that needs it is counted.
#[derive(Default)]
struct Texts {
    /// The bytes made.
    made: u64,
    /// The bytes that may be.
    most: u64,
}

impl Texts {
    /// Takes the budget of documents that have `values`.
    fn allow(&mut self, values: u64) {
        self.most = load_budget(values).saturating_mul(TEXT_PER_VALUE);
    }

    /// Whether the budget has room for a text of `bytes`, which then counts in it.
    fn room_for(&mut self, bytes: usize) -> bool {
        let bytes = bytes as u64;
        if bytes <= TEXT_PER_VALUE {
            return true;
        }
        let made = self.made.saturating_add(bytes);
        let within = made <= self.most;
        if within {
            self.made = made;
        }
        within
    }

    /// `parts`, one after another; past the budget, their two ends ([`ends`]).
    fn join(&mut self, parts: &[&str]) -> String {
        match self.room_for(parts.iter().map(|part| part.len()).sum()) {
            true => parts.concat(),
            false => ends(parts),
        }
    }
}

/// The bytes that [`ends`] keeps of each end of a text, at most.
const END: usize = 100;

/// The two ends of the text that `parts` are, one after another, with `…` between them.
fn ends(parts: &[&str]) -> String {
    let mut first = String::new();
    for part in parts {
        let mut end = part.len().min(END - first.len());
        while !part.is_char_boundary(end) {
            end -= 1;
        }
        first.push_str(&part[..end]);
        if end < part.len() {
            break;
        }
    }
    let mut last = String::new();
    for part in parts.iter().rev() {
        let mut start = part.len() - part.len().min(END - last.len());
        while !part.is_char_boundary(start) {
            start += 1;
        }
        last.insert_str(0, &part[start..]);
        if start > 0 {
            break;
        }
    }
    first + "…" + &last
}

/// The weight of `shape` in the load's budget, the shapes inside included, while it is no more
/// than `limit`: one for each shape, and the weight of what each keeps ([`shape_weight`]).
fn shapes_within(shape: &Shape, limit: u64) -> Option<u64> {
    let mut count = 0_u64;
    let mut pending = vec![shape];
    while let Some(shape) = pending.pop() {
        count = count.saturating_add(shape_weight(shape));
        if count > limit {
            return None;
        }
        pending.extend(shape.inside());
        if let Some(conditions) = &shape.conditions {
            pending.extend(&conditions.said);
        }
    }
    Some(count)
}

/// Which targets of `$ref`s a load copies and which are definitions, so that all it reads, each
/// time it does, is no more than the values of its documents and its budget again.
///
/// The document and each definition are read once, with what their `$ref`s copy. The target of a
/// `$ref` with keywords beside it ([`BESIDE`]) is copied while the budget lasts, and past it, or
/// where a copy would be too deep, it is a definition: each has room for that one reading.
struct Plan {
    /// For each target, whether it is a definition, which the shapes refer to by name; the
    /// others are copied in the place of each `$ref`. Those on a cycle are, as they have no end;
    /// and, when the copies would pass the budget, those that read more than their share of it.
    kept: Vec<bool>,
    /// For each target, whether the place where it is written refers to its definition too. One
    /// that reads more than its share would be read again with each target around it.
    apart: Vec<bool>,
    /// The number of values each target reads.
    sizes: Vec<u64>,
    /// How deep the schemas under each target are, without those of the targets it copies.
    levels: Vec<Depth>,
    /// The values left to read in copies of targets beside the keywords of their `$ref`.
    copies: u64,
}

impl Plan {
    /// The plan of a load whose documents have `values`, within `budget` ([`load_budget`]).
    /// `areas` has the area of each target and, at `root`, that of the document; `beside`, the
    /// targets of `$ref`s with keywords beside them.
    fn new(areas: &[Area], beside: &HashSet<usize>, root: usize, values: u64, budget: u64) -> Plan {
        let cyclic = on_a_cycle(areas);
        let order = in_order(areas, &cyclic);
        // The plan where each target that reads more than `share` is a definition, and whether it
        // is within the budget.
        let plan = |share: Option<u64>| {
            let mut plan = Plan {
                kept: cyclic.clone(),
                apart: vec![false; areas.len()],
                sizes: vec![0; areas.len()],
                levels: vec![Depth::default(); areas.len()],
                copies: 0,
            };
            // What is read once, and what may be once more.
            let (mut read, mut again) = (0_u64, 0_u64);
            for &node in &order {
                let area = &areas[node];
                let (mut size, mut levels) = (area.own, area.levels);
                for &(target, depth) in &area.inside {
                    if plan.apart[target] {
                        size = size.saturating_add(1);
                    } else {
                        size = size.saturating_add(plan.sizes[target]);
                        levels = levels.max(depth.and(plan.levels[target]));
                    }
                }
                for &target in &area.refers {
                    let copied = if plan.kept[target] {
                        1
                    } else {
                        plan.sizes[target]
                    };
                    size = size.saturating_add(copied);
                }
                plan.sizes[node] = size;
                plan.levels[node] = levels;
                if let Some(share) = share {
                    plan.apart[node] = size > share;
                    // The document is a definition rather than read twice.
                    plan.kept[node] |= plan.apart[node] || (node == root && beside.contains(&node));
                }
                if plan.kept[node] || node == root {
                    read = read.saturating_add(size);
                }
                if !plan.kept[node] && beside.contains(&node) {
                    again = again.saturating_add(size);
                }
            }
            let most = values.saturating_add(budget);
            let all = read.saturating_add(again);
            plan.copies = (budget.saturating_sub(read)).min(most.saturating_sub(all));
            (plan, read <= budget && all <= most)
        };
        let (all, within) = plan(None);
        if within {
            return all;
        }
        // Each target read at a place, by a `$ref` or where it is written, reads no more than its
        // share there, or is a definition: no more than the budget between them all.
        let places = areas
            .iter()
            .map(|area| area.refers.len() + area.inside.len());
        plan(Some(budget / places.sum::<usize>().max(1) as u64)).0
    }
}

/// How deep a schema is in the document or the definition read, with those copied in the
/// places of its `$ref`s.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Depth {
    /// The values around its own, each a field or an item of the one before: the levels of the
    /// shape read, which are those of its schema once written back.
    values: usize,
    /// The schemas around it that say something of the value they are in too: a branch, a
    /// condition, the target of a `$ref`.
    schemas: usize,
}

impl Depth {
    /// The levels of values a document or a definition may nest.
    const VALUES: usize = MAX_LEVELS;
    /// The schemas of a value, one inside another, that a load reads, all values taken
    /// together. It bounds the recursion alone, and leaves room for the `anyOf` that each level
    /// of a shape may be written with ([`export`]).
    const SCHEMAS: usize = 2 * Depth::VALUES;

    /// The depth of a schema of the same value, inside the one at this depth.
    fn same(self) -> Depth {
        Depth {
            schemas: self.schemas + 1,
            ..self
        }
    }

    /// The depth of the schema of a value inside that of the one at this depth.
    fn inside(self) -> Depth {
        Depth {
            values: self.values + 1,
            ..self
        }
    }

    /// The depth of a schema that is `under` deep in the one at this depth.
    fn and(self, under: Depth) -> Depth {
        Depth {
            values: self.values + under.values,
            schemas: self.schemas + under.schemas,
        }
    }

    /// The deeper of two, in each way.
    fn max(self, other: Depth) -> Depth {
        Depth {
            values: self.values.max(other.values),
            schemas: self.schemas.max(other.schemas),
        }
    }

    /// Whether a load reads a schema at this depth, and those under it as deep as `under`.
    fn fits(self, under: Depth) -> bool {
        let deepest = self.and(under);
        deepest.values <= Depth::VALUES && deepest.schemas <= Depth::SCHEMAS
    }
}

/// What a `$ref` leads to.
#[derive(Clone, Copy)]
enum Target {
    /// A place of the documents, by its index among the targets.
    Found(usize),
    /// Nothing the load has, by its index among the missing.
    Missing(usize),
}

/// The places of the documents that a URI may name, and their `$ref`s.
#[derive(Default)]
struct Index<'d> {
    /// The documents with the URIs they were given with, the one to read first.
    documents: Vec<(&'d str, &'d JsonValue)>,
    /// The URIs of the documents, of the schemas with an `$id` and of what the `$ref`s lead to,
    /// without their fragments. All else tells one by its place here, so that each is kept
    /// once, however many `$ref`s are resolved against it (0.40 #77).
    uris: IndexSet<String>,
    /// From each URI that a document or a schema with an `$id` has to its root, under no name,
    /// and from the URI and an `$anchor` to the schema that has it, in the order they were
    /// added: the first of two with the same name counts, so that a place never changes once it
    /// is here.
    places: IndexMap<(usize, &'d str), &'d JsonValue>,
    references: Vec<Reference<'d>>,
    /// The number of JSON values, with the weight of what the shapes keep of them as written
    /// ([`kept_weight`]).
    values: u64,
    /// What the URIs take of the load's budget of text.
    texts: Texts,
}

/// A schema with a `$ref`.
struct Reference<'d> {
    schema: &'d JsonValue,
    /// The document it leads to, by the place of its URI among the index's.
    document: usize,
    /// Its fragment as written, with its `#`; empty where it has none.
    fragment: &'d str,
    /// Whether it is a relative path that no `$id` but relative paths stands between it and
    /// its document (see [`UnresolvedRef::by_path`]).
    by_path: bool,
}

impl<'d> Index<'d> {
    /// Reads `document`, given as the one `uri` names. The first added is the document a load
    /// reads: its own `$id` is the base [`SchemaLoader::load_asking`] gives paths from.
    fn add(&mut self, uri: &'d str, document: &'d JsonValue) {
        let first = self.documents.is_empty();
        self.documents.push((uri, document));
        let base = split_fragment(&resolve("", uri)).0.to_owned();
        let base = self.uris.insert_full(base).0;
        self.places.entry((base, "")).or_insert(document);
        // Iterative, so that a deep document cannot overflow the stack. A value is read as a
        // schema, or as a map from names to schemas (`properties`), whose own names are not
        // keywords.
        // With each value, its base, unless the budget had no room for it; and whether every
        // `$id` above it that is not the first document's own is a relative path, so that its
        // base is still a path from the document's.
        let mut pending = vec![(document, Some(base), true, true)];
        while let Some((node, mut base, schema, mut by_path)) = pending.pop() {
            self.values += 1;
            match node {
                JsonValue::Object(map) if schema => {
                    self.values = self.values.saturating_add(kept_weight(map));
                    let text = |key: &str| keyword_of(map, key).and_then(JsonValue::as_str);
                    let mut names = [None, text("$anchor")];
                    match text("$id").map(|id| (id, id.strip_prefix('#'))) {
                        // Until draft-07, an anchor was an `$id` that is a fragment alone.
                        Some((_, anchor @ Some(_))) => names[0] = anchor,
                        Some((id, None)) => {
                            base = self.resolved(base, split_fragment(id).0);
                            names[0] = Some("");
                            by_path &=
                                is_relative_path(id) || (first && std::ptr::eq(node, document));
                        }
                        None => {}
                    }
                    if let Some(base) = base {
                        for name in names.into_iter().flatten() {
                            self.places.entry((base, name)).or_insert(node);
                        }
                    }
                    if let Some(reference) = text("$ref") {
                        let path = split_fragment(reference).0;
                        if let Some(document) = self.resolved(base, path) {
                            self.references.push(Reference {
                                schema: node,
                                document,
                                fragment: &reference[path.len()..],
                                by_path: by_path && is_relative_path(reference),
                            });
                        }
                    }
                    for (key, value) in map {
                        match key.as_str() {
                            // Values, not schemas; and an extension's own, which nothing reads
                            // as a schema.
                            "enum" | "const" | "examples" | "default" => {}
                            _ if key.starts_with("x-") => {}
                            "properties" | "patternProperties" | "dependentSchemas"
                            | "dependencies" | "$defs" | "definitions" => {
                                pending.push((value, base, false, by_path));
                            }
                            _ => pending.push((value, base, true, by_path)),
                        }
                    }
                }
                JsonValue::Object(map) => {
                    let children = map.values();
                    pending.extend(children.map(|value| (value, base, true, by_path)));
                }
                JsonValue::Array(items) => {
                    let children = items.iter();
                    pending.extend(children.map(|value| (value, base, true, by_path)));
                }
                _ => {}
            }
        }
    }

    /// `reference`, which has no fragment, resolved against the URI at `base`: the place of what
    /// it gives among the index's URIs, added when it is new. `None` when the base is not known
    /// and the reference needs one, and when the budget has no room for the text.
    fn resolved(&mut self, base: Option<usize>, reference: &str) -> Option<usize> {
        // A fragment alone names a place of the base, whose text is not made again.
        if reference.is_empty() {
            return base;
        }
        let base = match is_absolute(reference) {
            true => "",
            false => self.uris.get_index(base?)?,
        };
        self.texts.allow(self.values);
        if !self.texts.room_for(base.len() + reference.len()) {
            return None;
        }
        let uri = resolve(base, reference);
        Some(self.uris.insert_full(uri).0)
    }

    /// Whether a document, or a schema with an `$id`, has the URI at `document`.
    fn has(&self, document: usize) -> bool {
        self.places.contains_key(&(document, ""))
    }

    /// Whether any of the `$ref`s, met by a load or not, leads to a document that is missing.
    fn misses_a_document(&self) -> bool {
        let mut documents = self.references.iter().map(|reference| reference.document);
        documents.any(|document| !self.has(document))
    }

    /// The place that `reference` leads to; `None` when its document is missing
    /// ([`Index::has`]), or is there without that place.
    fn find(&self, reference: &Reference<'d>) -> Option<&'d JsonValue> {
        let document = reference.document;
        let root = *self.places.get(&(document, ""))?;
        let fragment = percent_decode(split_fragment(reference.fragment).1)?;
        if fragment.is_empty() {
            Some(root)
        } else if fragment.starts_with('/') {
            root.pointer(&fragment)
        } else {
            self.places.get(&(document, &*fragment)).copied()
        }
    }
}

/// The schemas that the import of a document reads, found without reading them, so that the
/// documents a load misses are known before it: each schema is looked at once, whatever the
/// number of documents given on the way.
struct Reached<'d> {
    /// The schemas looked at, by their addresses.
    seen: HashSet<usize>,
    /// Those to look at, whose depths are not asked for.
    pending: Vec<(&'d JsonValue, Depth)>,
    /// The `$ref`s that led to nothing, by their places among the index's, each under the name
    /// that would change that, once the index has it: the URI of the document that is missing,
    /// or that URI and the `$anchor` its document does not have, as another document may hold a
    /// schema with that document's `$id`.
    waiting: HashMap<(usize, Cow<'d, str>), Vec<usize>>,
    /// The place of each schema with a `$ref` among those of the index, by its address.
    references: HashMap<usize, usize>,
    /// How many of the index's names, and how many of its `$ref`s, were looked at.
    looked_at: (usize, usize),
}

impl<'d> Reached<'d> {
    fn new(document: &'d JsonValue) -> Self {
        Reached {
            seen: HashSet::new(),
            pending: vec![(document, Depth::default())],
            waiting: HashMap::new(),
            references: HashMap::new(),
            looked_at: (0, 0),
        }
    }

    /// Goes on from where the last call stopped, with the documents `index` was given since:
    /// the documents missing for the `$ref`s met now, in that order, each by the place of its
    /// URI among the index's, with whether one of the `$ref`s leads there as a path
    /// ([`Reference::by_path`]).
    fn missing(&mut self, index: &Index<'d>) -> IndexMap<usize, bool> {
        let mut missing = IndexMap::new();
        let (names, references) = self.looked_at;
        for (at, reference) in index.references.iter().enumerate().skip(references) {
            self.references.insert(address(reference.schema), at);
        }
        self.looked_at = (index.places.len(), index.references.len());
        self.look(index, &mut missing);
        for &(document, name) in index.places.keys().skip(names) {
            let waiting = self.waiting.remove(&(document, Cow::Borrowed(name)));
            for at in waiting.unwrap_or_default() {
                self.follow(index, at, &mut missing);
                self.look(index, &mut missing);
            }
        }
        missing
    }

    /// Looks at the pending schemas, and at those they lead to, in the order the import reads
    /// them.
    fn look(&mut self, index: &Index<'d>, missing: &mut IndexMap<usize, bool>) {
        while let Some((schema, depth)) = self.pending.pop() {
            let Some(map) = schema.as_object() else {
                continue;
            };
            if !self.seen.insert(address(schema)) || unread_keyword(map).is_some() {
                continue;
            }
            let first = self.pending.len();
            subschemas(map, depth, &mut self.pending);
            self.pending[first..].reverse();
            // The target of a `$ref` is read before what is beside it.
            if keyword_of(map, "$ref").is_some_and(JsonValue::is_string)
                && let Some(at) = self.references.get(&address(schema))
            {
                self.follow(index, *at, missing);
            }
        }
    }

    /// Follows the `$ref` at `at` among those of `index`.
    fn follow(&mut self, index: &Index<'d>, at: usize, missing: &mut IndexMap<usize, bool>) {
        let reference = &index.references[at];
        if let Some(target) = index.find(reference) {
            return self.pending.push((target, Depth::default()));
        }
        let document = reference.document;
        let name = if index.has(document) {
            match percent_decode(split_fragment(reference.fragment).1) {
                Some(anchor) => anchor,
                None => return,
            }
        } else {
            *missing.entry(document).or_default() |= reference.by_path;
            Cow::Borrowed("")
        };
        self.waiting.entry((document, name)).or_default().push(at);
    }
}

/// The reading of one JSON Schema, and of the documents its `$ref`s lead to.
struct Importer<'d> {
    /// The documents with the URIs they were given with, the one to read first.
    documents: Vec<(&'d str, &'d JsonValue)>,
    /// The URIs of the index ([`Index::uris`]).
    uris: IndexSet<String>,
    /// What the `$ref` of each schema leads to, by the schema's address.
    references: HashMap<usize, Target>,
    /// The places that `$ref`s lead to.
    targets: Vec<&'d JsonValue>,
    /// Which of them are definitions, and what the others read.
    plan: Plan,
    /// The targets whose own places refer to their definitions too ([`Plan::apart`]), by their
    /// addresses, each with the text of a `$ref` to it.
    apart: ByAddress<(usize, &'d str)>,
    /// For each target that only refers to another, the last such target of its chain
    /// ([`last_in_chain`]).
    chains: Vec<Option<usize>>,
    /// The name of each target's definition, once a shape refers to it.
    names: Vec<Option<String>>,
    /// The document itself among the targets, when a `$ref` leads to it.
    root: Option<usize>,
    /// What `$ref`s lead to that is nowhere, whose places refer to it by its URI
    /// ([`Importer::nowhere`]): the document, by the place of its URI in `uris`, and the
    /// fragment as written; and whether it is the document that is missing.
    missing: IndexMap<(usize, &'d str), bool>,
    /// The `$ref`s the import met that lead to nothing: the schema's address, and its text
    /// and what it is missing.
    unresolved: IndexMap<usize, (&'d str, Option<usize>)>,
    /// The schemas whose `$ref` is a path from their document's folder
    /// ([`UnresolvedRef::by_path`]), by their addresses.
    by_path: HashSet<usize>,
    /// The schemas the import met with a keyword it does not read: their addresses, and the
    /// keyword.
    unread: IndexMap<usize, &'static str>,
    /// The schemas the import met with a tuple that says nothing of the items after it: their
    /// addresses.
    open_tuples: IndexSet<usize>,
    definitions: Definitions,
    /// How many times each name that was not free was asked for ([`Importer::free_name`]).
    renamed: HashMap<String, usize>,
    /// The definitions still to read: their names and their targets.
    pending: Vec<(String, &'d JsonValue)>,
    /// The schemas whose `$ref` to a definition is being copied, by their addresses.
    copying: Vec<usize>,
    /// The name of the definition that each schema with a `$ref` and keywords beside it is,
    /// by its address, once it leads back to itself.
    beside: ByAddress<String>,
    /// The index of each target among the targets, by its address.
    target_at: HashMap<usize, usize>,
    /// The schema read next whose `$ref` holds beside the keywords of another (see
    /// [`Importer::follow`]), by its address.
    inherit: Option<usize>,
    /// What the schemas read so far of the value being read give of what is in it.
    evaluated: Evaluated,
    /// The shapes left to copy where a shape repeats a part of its own.
    shape_copies: Copies,
    /// The schemas read less closely than they are written, as copies were left out under
    /// them ([`Copies`]): their addresses.
    simplified: IndexSet<usize>,
    /// The text the load may still make.
    texts: Texts,
    /// The weight of all that the load read, each time it did.
    #[cfg(test)]
    readings: u64,
    /// The weight of its areas, and the places of the targets they lead to.
    #[cfg(test)]
    areas: (u64, u64),
}

impl<'d> Importer<'d> {
    /// The import of `document`, the first of `index`.
    fn new(index: Index<'d>, document: &'d JsonValue) -> Self {
        let budget = load_budget(index.values);
        Importer::within(index, document, budget)
    }

    /// The import of `document` within `budget`.
    fn within(mut index: Index<'d>, document: &'d JsonValue, budget: u64) -> Self {
        let mut targets: IndexMap<usize, &'d JsonValue> = IndexMap::new();
        // The text of the first `$ref` to each target.
        let mut texts: Vec<&'d str> = Vec::new();
        let mut missing: IndexMap<(usize, &'d str), bool> = IndexMap::new();
        let mut references = HashMap::with_capacity(index.references.len());
        let mut by_path = HashSet::new();
        for reference in std::mem::take(&mut index.references) {
            let schema = address(reference.schema);
            if reference.by_path {
                by_path.insert(schema);
            }
            let target = match index.find(&reference) {
                Some(target) => {
                    let (target, before) = targets.insert_full(address(target), target);
                    if before.is_none() {
                        texts.push(reference.schema["$ref"].as_str().unwrap_or(ROOT));
                    }
                    Target::Found(target)
                }
                None => {
                    let place = (reference.document, reference.fragment);
                    let absent = !index.has(reference.document);
                    Target::Missing(missing.insert_full(place, absent).0)
                }
            };
            references.insert(schema, target);
        }
        let root = targets.get_index_of(&address(document));
        let target_at: HashMap<usize, usize> = (targets.keys().enumerate())
            .map(|(index, node)| (*node, index))
            .collect();
        let targets: Vec<&'d JsonValue> = targets.into_values().collect();

        // The graph of what the import reads: the areas of the targets and, last, that of the
        // document, unless it is a target itself.
        let mut areas = Vec::with_capacity(targets.len() + 1);
        let mut beside: HashSet<usize> = HashSet::new();
        let top = root.is_none().then_some(document);
        for start in targets.iter().copied().chain(top) {
            let mut area = Area::default();
            let mut pending = vec![(start, Depth::default())];
            while let Some((node, depth)) = pending.pop() {
                let map = node.as_object().filter(|map| !map.is_empty());
                let depth = map.map_or(Depth::default(), |_| depth);
                area.levels = area.levels.max(depth);
                if !std::ptr::eq(node, start)
                    && let Some(target) = target_at.get(&address(node))
                {
                    area.inside.push((*target, depth));
                    continue;
                }
                area.own += 1;
                let Some(map) = map else {
                    continue;
                };
                area.own = area.own.saturating_add(kept_weight(map));
                if unread_keyword(map).is_some() {
                    continue;
                }
                if let Some(Target::Found(target)) = references.get(&address(node)) {
                    if only_refers(node) {
                        area.refers.push(*target);
                    } else {
                        // Where a copy of the target leads back here, a reference stands for
                        // this schema, a definition of its own then.
                        area.own += 1;
                        beside.insert(*target);
                    }
                }
                subschemas(map, depth, &mut pending);
            }
            areas.push(area);
        }
        let plan = Plan::new(
            &areas,
            &beside,
            root.unwrap_or(targets.len()),
            index.values,
            budget,
        );
        let mut apart = ByAddress::default();
        for (target, text) in texts.into_iter().enumerate() {
            if plan.apart[target] {
                apart.or_insert_with(address(targets[target]), || (target, text));
            }
        }
        let next = targets
            .iter()
            .map(|node| match references.get(&address(node)) {
                Some(Target::Found(target)) if only_refers(node) => Some(*target),
                _ => None,
            });
        let chains = last_in_chain(&next.collect::<Vec<_>>());
        let mut texts = index.texts;
        texts.allow(index.values);
        Importer {
            documents: index.documents,
            uris: index.uris,
            references,
            names: vec![None; targets.len()],
            targets,
            plan,
            apart,
            chains,
            root,
            missing,
            unresolved: IndexMap::new(),
            by_path,
            unread: IndexMap::new(),
            open_tuples: IndexSet::new(),
            definitions: Definitions::new(),
            renamed: HashMap::new(),
            pending: Vec::new(),
            copying: Vec::new(),
            beside: ByAddress::default(),
            target_at,
            inherit: None,
            evaluated: Evaluated::default(),
            shape_copies: Copies::new(budget),
            simplified: IndexSet::new(),
            texts,
            #[cfg(test)]
            readings: 0,
            #[cfg(test)]
            areas: areas.iter().fold((0, 0), |(own, places), area| {
                let leads = area.refers.len() + area.inside.len();
                (own + area.own, places + leads as u64)
            }),
        }
    }

    /// Reads `document`, the first of the index, and the definitions found on the way.
    fn read(&mut self, document: &'d JsonValue) -> Result<(Schema, LoadReport), String> {
        let mut root = match self.root {
            Some(root) if self.plan.kept[root] => Shape::referring(self.define(root, ROOT)),
            _ => self.import(document, Depth::default())?,
        };
        let root_waits = self.leave_once(&mut root);
        // The definitions found on the way, and those their own shapes refer to; and those of them
        // where a shape waits for all to be read, by their places.
        let mut waiting = Vec::new();
        while let Some((name, target)) = self.pending.pop() {
            let mut shape = self.import(target, Depth::default())?;
            let waits = self.leave_once(&mut shape);
            let (at, _) = self.definitions.insert_full(name, shape);
            if let Some(repeated) = waits {
                waiting.push((at, target, repeated));
            }
        }
        if root_waits.is_some() || !waiting.is_empty() {
            let defined = Defined::new(&self.definitions, &mut self.shape_copies);
            if let Some(repeated) = root_waits {
                self.shape_copies.repeated = repeated;
                settle(&mut root, &defined, &mut self.shape_copies);
                self.note_cut(document, false);
            }
            for (at, target, repeated) in waiting {
                let mut shape = std::mem::take(&mut self.definitions[at]);
                self.shape_copies.repeated = repeated;
                settle(&mut shape, &defined, &mut self.shape_copies);
                self.definitions[at] = shape;
                self.note_cut(target, false);
            }
        }
        drop_unreferenced(&root, &mut self.definitions);
        let samples = document
            .get("x-jlens-samples")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        let report = self.report();
        let schema = Schema {
            root,
            samples,
            definitions: std::mem::take(&mut self.definitions),
        };
        Ok((schema, report))
    }

    /// Leaves each once in the long lists of `shape`, the document or a definition, once it is
    /// read ([`FEW_LISTED`]). Where something in it waits to be settled ([`settle`]), gives whether
    /// what waits may have the same twice: that is in none of these lists yet.
    fn leave_once(&mut self, shape: &mut Shape) -> Option<bool> {
        let repeated = std::mem::take(&mut self.shape_copies.repeated);
        if repeated {
            drop_repeats(shape);
        }
        std::mem::take(&mut self.shape_copies.unsettled).then_some(repeated)
    }

    /// The name of the definition that target `target` is, which is read later. `reference`
    /// is the `$ref` that leads to it.
    fn define(&mut self, target: usize, reference: &str) -> String {
        if let Some(name) = &self.names[target] {
            return name.clone();
        }
        let name = self.add_definition(reference, self.targets[target]);
        self.names[target] = Some(name.clone());
        name
    }

    /// Adds a definition of schema `node`, which is read later, named after `reference`, the
    /// `$ref` that leads to it, and answers with its name.
    fn add_definition(&mut self, reference: &str, node: &'d JsonValue) -> String {
        // `#/$defs/node` is named `node`, its escapes read, as the export writes it back; any
        // other by its text.
        let decoded = percent_decode(reference);
        let name = match decoded.as_deref().and_then(|r| r.strip_prefix(DEFINITIONS)) {
            Some(name) if !name.contains('/') => name.replace("~1", "/").replace("~0", "~"),
            _ => reference.to_owned(),
        };
        let name = self.free_name(name);
        // Its place among the definitions is that of the first reference to it.
        self.definitions.insert(name.clone(), Shape::default());
        self.pending.push((name.clone(), node));
        name
    }

    /// `name`, or one made from it when it is taken: with a `'` after it, and from the second time
    /// on the number of times it was asked for. One that was made so is made from the same: it
    /// would else be longer each time that a schema written back is read. Every place that refers
    /// to the definition holds its name, so none is longer than what weighs as one value: a longer
    /// one is cut to its two ends.
    fn free_name(&mut self, mut name: String) -> String {
        const MOST: usize = TEXT_PER_VALUE as usize;
        /// The room for a `'` and a number after it.
        const NUMBER: usize = 21;
        if name.len() > MOST {
            name = ends(&[&name]);
        }
        if !self.is_taken(&name) {
            return name;
        }
        if let Some(at) = name.rfind('\'')
            && name[at + 1..].bytes().all(|b| b.is_ascii_digit())
        {
            name.truncate(at);
        }
        if name.len() > MOST - NUMBER {
            name = ends(&[&name]);
        }
        let mut times = self.renamed.remove(&name).unwrap_or(0);
        let free = loop {
            times += 1;
            let free = match times {
                1 => format!("{name}'"),
                _ => format!("{name}'{times}"),
            };
            if !self.is_taken(&free) {
                break free;
            }
        };
        self.renamed.insert(name, times);
        free
    }

    /// Whether a definition has `name`, or a `$ref` that leads to nothing, which must stay so.
    fn is_taken(&self, name: &str) -> bool {
        let (document, _) = split_fragment(name);
        let fragment = &name[document.len()..];
        self.definitions.contains_key(name)
            || name == NOWHERE
            || (self.uris.get_index_of(document))
                .is_some_and(|document| self.missing.contains_key(&(document, fragment)))
    }

    /// The name that a place refers to where its `$ref` leads to nothing, the one at `missing`:
    /// the URI it resolves to, or [`NOWHERE`] when the budget has no room for it.
    fn nowhere(&mut self, missing: usize) -> String {
        let place = self.missing.get_index(missing);
        let uri = place.and_then(|((document, fragment), _)| {
            let document = self.uris.get_index(*document)?;
            let room = self.texts.room_for(document.len() + fragment.len());
            room.then(|| [document, *fragment].concat())
        });
        uri.unwrap_or_else(|| NOWHERE.to_owned())
    }

    /// The shape in the place of the `$ref` of schema `node`, and the fields its target
    /// requires without listing them, as [`Importer::import_part`] gives them. A definition is
    /// copied where `node` has keywords `beside` the `$ref` ([`BESIDE`]), which hold for it
    /// too, while the load's budget allows. They hold beside the `$ref` of the copy too, a
    /// target that only refers to another. A copy that would nest deeper than a load reads is
    /// a reference to a definition, whose own levels start at none.
    fn follow(
        &mut self,
        node: &'d JsonValue,
        reference: &'d str,
        depth: Depth,
        beside: bool,
    ) -> Result<(Shape, Vec<String>), String> {
        let name = match self.references.get(&address(node)).copied() {
            // A copy that leads back to `node` makes it a definition of its own (see
            // `import_part`); past the budget, the target is a definition.
            Some(Target::Found(target)) if beside => {
                let size = self.plan.sizes[target];
                if size <= self.plan.copies && self.fits(target, depth) {
                    self.plan.copies -= size;
                    self.copying.push(address(node));
                    self.inherit = Some(address(self.targets[target]));
                    let copy = self.import_part(self.targets[target], depth.same());
                    self.copying.pop();
                    return copy;
                }
                self.define(target, reference)
            }
            Some(Target::Found(target)) if self.plan.kept[target] || !self.fits(target, depth) => {
                self.define(target, reference)
            }
            Some(Target::Found(target)) => {
                return self.import_part(self.targets[target], depth.same());
            }
            // A name that the schema does not define: the place is unknown.
            Some(Target::Missing(missing)) => {
                self.unresolved
                    .insert(address(node), (reference, Some(missing)));
                self.nowhere(missing)
            }
            // Its base is not known: a schema where none is expected, under `examples` say,
            // that a `$ref` led to, or one whose URI the budget had no room for.
            None => {
                self.unresolved.insert(address(node), (reference, None));
                NOWHERE.to_owned()
            }
        };
        Ok((self.referring(name), Vec::new()))
    }

    /// The shape in a place that refers to definition `name`. Which of the items it gives is not
    /// known here; the fields that it does are told by its own shape, which the value may have.
    fn referring(&mut self, name: String) -> Shape {
        self.evaluated.items = usize::MAX;
        Shape::referring(name)
    }

    /// Whether a load reads a copy of `target` in the place of a `$ref` at `depth`. The targets
    /// it copies in turn are each asked about in their own places, so that a schema written
    /// back, where the copies are written whole, reads as itself.
    fn fits(&self, target: usize, depth: Depth) -> bool {
        depth.same().fits(self.plan.levels[target])
    }

    /// Whether the copy of the target of schema `node`'s `$ref` would be cut short at once, as
    /// the target is being copied already: a reference to it would stand for it, and the
    /// keywords beside the `$ref` for another value ([`Shape::references`]). A target that only
    /// refers to another is copied as that one ([`Importer::follow`]), which is looked at too, at
    /// the end of the chain of such targets: while one of them is being copied, so is the last.
    fn cut_short(&self, node: &JsonValue) -> bool {
        let target = |node: &JsonValue| match self.references.get(&address(node)) {
            Some(Target::Found(target)) => Some(*target),
            _ => None,
        };
        let copied = |target: usize| self.copying.contains(&address(self.targets[target]));
        target(node).is_some_and(|first| match self.chains[first] {
            Some(last) => copied(last) || target(self.targets[last]).is_some_and(copied),
            None => copied(first),
        })
    }

    /// What the import did not follow or read, and the open tuples it met, with the place of
    /// each schema.
    fn report(&mut self) -> LoadReport {
        let texts = &mut self.texts;
        // Their places are looked for only once there are some, as most loads have nothing to
        // report.
        let mut report = LoadReport::default();
        for (node, (reference, missing)) in &self.unresolved {
            let (uri, document) = match missing.and_then(|m| self.missing.get_index(m)) {
                Some(((document, fragment), absent)) => {
                    let document = self.uris[*document].as_str();
                    let uri = texts.join(&[document, fragment]);
                    (uri, absent.then(|| texts.join(&[document])))
                }
                None => ((*reference).to_owned(), None),
            };
            report.unresolved.push(UnresolvedRef {
                place: String::new(),
                reference: (*reference).to_owned(),
                uri,
                document,
                by_path: self.by_path.contains(node),
            });
        }
        for keyword in self.unread.values() {
            report.unread.push(UnreadKeyword {
                place: String::new(),
                keyword: (*keyword).to_owned(),
            });
        }
        for _ in &self.open_tuples {
            let place = String::new();
            report.open_tuples.push(OpenTuple { place });
        }
        for _ in &self.simplified {
            let place = String::new();
            report.simplified.push(Simplified { place });
        }
        let mut wanted = self.unresolved.len()
            + self.unread.len()
            + self.open_tuples.len()
            + self.simplified.len();
        for (uri, document) in &self.documents {
            // The JSON Pointer of the value looked at. It begins with those of the values around
            // it, each of whose lengths comes with what is inside it, so no other is kept.
            let mut pointer = String::new();
            let mut pending = vec![(*document, 0, None)];
            while wanted > 0
                && let Some((node, around, step)) = pending.pop()
            {
                pointer.truncate(around);
                if let Some(step) = step {
                    push_step(&mut pointer, step);
                }
                let around = pointer.len();
                let first = pending.len();
                match node {
                    JsonValue::Object(map) => {
                        let schema = address(node);
                        let mut found = |place: Option<&mut String>| {
                            if let Some(place) = place
                                && place.is_empty()
                            {
                                *place = texts.join(&[uri, "#", &pointer]);
                                wanted -= 1;
                            }
                        };
                        let at = self.unresolved.get_index_of(&schema);
                        found(at.map(|at| &mut report.unresolved[at].place));
                        let at = self.unread.get_index_of(&schema);
                        found(at.map(|at| &mut report.unread[at].place));
                        let at = self.open_tuples.get_index_of(&schema);
                        found(at.map(|at| &mut report.open_tuples[at].place));
                        let at = self.simplified.get_index_of(&schema);
                        found(at.map(|at| &mut report.simplified[at].place));
                        let children = map.iter().filter(|(_, value)| holds_values(value));
                        pending.extend(
                            children.map(|(name, value)| (value, around, Some(Step::Field(name)))),
                        );
                    }
                    JsonValue::Array(items) => {
                        let children = items.iter().enumerate();
                        let children = children.filter(|(_, value)| holds_values(value));
                        pending.extend(
                            children.map(|(i, value)| (value, around, Some(Step::Item(i)))),
                        );
                    }
                    _ => {}
                }
                // In their order, so that past the budget the first places are whole.
                pending[first..].reverse();
            }
        }
        report
    }

    /// The shape of schema `node` in a place of its own: a field, the items of an array, a
    /// definition, the document.
    fn import(&mut self, node: &'d JsonValue, depth: Depth) -> Result<Shape, String> {
        let outer = std::mem::take(&mut self.evaluated);
        let shape = self.import_beside(node, depth);
        self.evaluated = outer;
        shape
    }

    /// [`Importer::import`], for a schema of the value being read, which holds for some of the
    /// values only.
    fn import_beside(&mut self, node: &'d JsonValue, depth: Depth) -> Result<Shape, String> {
        let outer = std::mem::take(&mut self.shape_copies.cut);
        let (mut shape, unlisted) = self.import_part(node, depth)?;
        place_required(&mut shape, unlisted, &mut self.shape_copies);
        give_back(&mut shape);
        self.note_cut(node, outer);
        Ok(shape)
    }

    /// Reports schema `node` as read less closely than it is written when a copy was left out
    /// while it was read, but for those its parts read, which they report; then gives back
    /// `outer`, what the schema it is a part of had left out before.
    fn note_cut(&mut self, node: &JsonValue, outer: bool) {
        if std::mem::replace(&mut self.shape_copies.cut, outer) {
            self.simplified.insert(address(node));
        }
    }

    /// The shape of schema `node`, and the fields it requires that it does not list: the
    /// schema may be a part of another, a branch of `allOf` or the target of a `$ref`, whose
    /// other parts list them ([`place_required`] places those left).
    fn import_part(
        &mut self,
        node: &'d JsonValue,
        depth: Depth,
    ) -> Result<(Shape, Vec<String>), String> {
        // Besides the depth, the stack bounds the recursion: grown natively, checked in Wasm.
        if jlens_core::stack::exhausted() {
            return Err("the schema is nested too deep".into());
        }
        let outer = std::mem::take(&mut self.shape_copies.cut);
        let before = std::mem::take(&mut self.evaluated);
        let part = jlens_core::stack::grow(|| self.import_part_inner(node, depth));
        self.evaluated.add(before);
        self.note_cut(node, outer);
        part
    }

    // Each level of schemas has a frame of this one: what is not needed further down is in
    // functions of its own, and a result is handed on as it is. In Wasm the engine is asked for
    // room each time the stack is 32 KiB deeper (`jlens_core::stack`), which takes longer than a
    // small schema does to be read.
    fn import_part_inner(
        &mut self,
        node: &'d JsonValue,
        depth: Depth,
    ) -> Result<(Shape, Vec<String>), String> {
        #[cfg(test)]
        {
            self.readings += 1;
        }
        looked(1);
        // Whether the schema is copied beside the keywords of another, which hold for it too.
        let inherited = self.inherit.take() == Some(address(node));
        let map = match node {
            JsonValue::Object(map) if !map.is_empty() => map,
            // `true`, `false` or `{}`: nothing known. No level is counted for one, as a field
            // that is only required is written so, under the deepest that were read.
            _ => return Ok((Shape::default(), Vec::new())),
        };
        // Where a target that reads much is written stands a reference to its definition
        // ([`Plan::apart`]). It is read whole as that definition, at no depth, which nothing but
        // the definitions and the document has, and in a copy beside the keywords of another.
        if depth != Depth::default()
            && !inherited
            && let Some(&(target, reference)) = self.apart.get(address(node))
        {
            let name = self.define(target, reference);
            return Ok((self.referring(name), Vec::new()));
        }
        if !depth.fits(Depth::default()) {
            return Err("the schema is nested too deep".into());
        }
        // A schema with a keyword the load does not read says nothing of its place, as the
        // rest of it could forbid what the keyword allows.
        if let Some(keyword) = unread_keyword(map) {
            self.unread.entry(address(node)).or_insert(keyword);
            self.evaluated.add(Evaluated::ALL);
            return Ok((Shape::default(), Vec::new()));
        }
        let reference = keyword_of(map, "$ref").and_then(JsonValue::as_str);
        let beside = reference.is_some() && (inherited || beside_reference(map));
        // A target copied beside the keywords of another was looked at with them (see
        // `follow`): its chain is the other's.
        if let Some(reference) = reference
            && beside
            && (self.copying.contains(&address(node)) || (!inherited && self.cut_short(node)))
        {
            // The copy of its definition leads back to it, or would be cut short: it is a
            // definition of its own, the one it is already when a `$ref` leads to it, read
            // later with nothing being copied.
            let target = self.target_at.get(&address(node)).copied();
            let kept = target.filter(|t| self.plan.kept[*t]);
            let name = match (self.beside.get(address(node)), kept) {
                (Some(name), _) => name.clone(),
                (None, Some(target)) => self.define(target, reference),
                (None, None) => {
                    let name = self.add_definition(reference, node);
                    self.beside.or_insert_with(address(node), || name.clone());
                    name
                }
            };
            return Ok((self.referring(name), Vec::new()));
        }
        #[cfg(test)]
        {
            self.readings += kept_weight(map);
        }
        // With the fields required here or by a part that holds beside this schema.
        let (mut shape, mut required) = match reference {
            Some(reference) => self.follow(node, reference, depth, beside)?,
            None => Default::default(),
        };
        // The keywords that hold schemas are those of `subschemas`. The branches of `allOf`
        // all hold, and are merged with the rest; a value of `anyOf` or `oneOf` has the shape of
        // one branch or another.
        if let Some(JsonValue::Array(branches)) = keyword_of(map, "allOf") {
            for branch in branches {
                let (b, names) = self.import_part(branch, depth.same())?;
                merge_all(&mut shape, b, &mut self.shape_copies);
                required.extend(names);
            }
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(JsonValue::Array(branches)) = keyword_of(map, key) {
                // A branch `false` holds for no value.
                let branches = branches.iter().filter(|b| **b != JsonValue::Bool(false));
                let read = |branch| self.import_part(branch, depth.same());
                let branches = branches.map(read).collect::<Result<Vec<_>, _>>()?;
                let (branch, names) = one_of(branches, &mut self.shape_copies);
                merge_all(&mut shape, branch, &mut self.shape_copies);
                required.extend(names);
            }
        }
        take_types(map, &mut shape, &mut self.shape_copies);
        if let Some(JsonValue::Object(props)) = keyword_of(map, "properties") {
            let unlisted = |name: &&String| !shape.fields.contains_key(*name);
            let added = props.keys().filter(unlisted).count();
            make_room(&mut shape.fields, added);
            // Those that no other part lists, or some of its branches only, where these say what
            // their other fields are.
            let mut given: HashSet<&str> = HashSet::new();
            for (name, p) in props {
                let mut field_shape = self.import(p, depth.inside())?;
                if *p == JsonValue::Bool(false) {
                    // Dropped once nothing more is to be read of the object.
                    field_shape.absent = true;
                    self.shape_copies.unsettled = true;
                }
                // Those required are marked last, whichever part of the schema requires them.
                let presence = p
                    .as_object()
                    .and_then(|p| keyword_of(p, "x-jlens-presence"));
                let presence = presence.and_then(JsonValue::as_f64).unwrap_or(0.0);
                let whole = |field: &Field| !of_some(&field.shape);
                if shape.other_fields.is_some() && !shape.fields.get(name).is_some_and(whole) {
                    given.insert(name);
                }
                list_field(
                    &mut shape,
                    name,
                    field_shape,
                    presence,
                    &mut self.shape_copies,
                );
            }
            if let Some(other) = &shape.other_fields {
                let speaks = |name: &str, _: &Shape| given.contains(name);
                let copies = &mut self.shape_copies;
                say_others(&mut shape.fields, 0, &speaks, other, false, copies);
            }
            imply_type(&mut shape, JsonType::Object, &mut self.shape_copies);
        }
        if let Some(JsonValue::Array(own)) = keyword_of(map, "required") {
            required.extend(own.iter().filter_map(JsonValue::as_str).map(str::to_owned));
        }
        let other_fields = self.import_others(map, &mut shape, depth)?;
        let (open, other_items) = self.import_items(map, &mut shape, depth)?;
        if open {
            self.open_tuples.insert(address(node));
        }
        self.import_conditions(map, &mut shape, depth)?;
        if let Some(rest) = other_fields {
            self.other_fields_left(node, map, &mut shape, &required, rest);
        }
        if let Some(rest) = other_items {
            self.other_items_left(&mut shape, rest);
        }
        narrow_by_keywords(map, &mut shape, &mut self.shape_copies)?;
        // The fields required that the shape lists by now are marked; the others are left to
        // the schema this one is a part of, which may list them.
        let unlisted = mark_required(&mut shape, required, &mut self.shape_copies);
        Ok((shape, unlisted))
    }

    /// Reads into `shape` what the object schema `map` says of the fields besides those that it
    /// lists: its patterns, and `additionalProperties`. Answers with the shape that
    /// `unevaluatedProperties` gives where that is absent, `None` where it closes the object: it
    /// speaks of the fields that no schema of the value gives, once all are read
    /// ([`Importer::other_fields_left`]).
    fn import_others(
        &mut self,
        map: &'d Map<String, JsonValue>,
        shape: &mut Shape,
        depth: Depth,
    ) -> Result<Left, String> {
        // No pattern says nothing of the other fields: the object stays as open as it was.
        let patterns = (keyword_of(map, "patternProperties").and_then(JsonValue::as_object))
            .filter(|patterns| !patterns.is_empty());
        let additional = keyword_of(map, "additionalProperties");
        if patterns.is_some() || additional.is_some() {
            let mut other = OtherFields::default();
            other.patterns.reserve_exact(patterns.map_or(0, Map::len));
            for (pattern, p) in patterns.into_iter().flatten() {
                other
                    .patterns
                    .push((pattern.clone(), self.import(p, depth.inside())?));
            }
            // A pattern holds for the fields listed that it matches too: it only narrows what
            // `properties` say of one, but for what these do not tell of, as what is said of some
            // of its values. What is said of the others holds for those that a `$ref` or a branch
            // lists.
            let speaks = |name: &str, _: &Shape| lists_field(map, name);
            let copies = &mut self.shape_copies;
            say_others(&mut shape.fields, 0, &speaks, &other, true, copies);
            other.rest = match additional {
                Some(JsonValue::Bool(false)) => None,
                Some(rest) => {
                    self.evaluated.fields = true;
                    Some(Box::new(self.import(rest, depth.inside())?))
                }
                // A schema of patterns alone says nothing of the other fields.
                None => Some(Box::default()),
            };
            let speaks = |name: &str, _: &Shape| !lists_field(map, name);
            let copies = &mut self.shape_copies;
            say_others(&mut shape.fields, 0, &speaks, &other, false, copies);
            // Another `other_fields` is that of a `$ref` or a branch: these keywords hold
            // beside it, as `properties` do.
            match shape.other_fields.take() {
                Some(mut before) => {
                    let copies = &mut self.shape_copies;
                    keep_rest(shape, false, &before, &other, copies);
                    union_others(&mut before, other, Holds::Both, copies);
                    shape.other_fields = Some(before);
                }
                None => shape.other_fields = Some(Box::new(other)),
            }
            imply_type(shape, JsonType::Object, &mut self.shape_copies);
        }
        match other_properties(map).filter(|_| additional.is_none()) {
            None => Ok(None),
            Some(JsonValue::Bool(false)) => Ok(Some(None)),
            Some(rest) => Ok(Some(Some(Box::new(self.import(rest, depth.inside())?)))),
        }
    }

    /// Reads into `shape` what `rest` says (`None`: there is none) of the fields that no schema of
    /// the value gives, those of the schema `node`, whose keywords are `map`, and those beside it:
    /// `unevaluatedProperties`. One that holds for some of the values only gives fields to these
    /// alone, and the others have the shape of `rest`.
    ///
    /// One that only names a field, as those that require it do (`required` has the fields that
    /// every value has), does not give it. All of them are read by now: where it is known which
    /// ones give a field ([`Importer::look_for`]), it has the shape here that it has in every
    /// object, what each of these says or what `rest` does.
    fn other_fields_left(
        &mut self,
        node: &'d JsonValue,
        map: &'d Map<String, JsonValue>,
        shape: &mut Shape,
        required: &[String],
        mut rest: Option<Box<Shape>>,
    ) {
        let every = self.evaluated.fields;
        self.evaluated.fields |= rest.is_some();
        let mut other = (shape.other_fields.take()).unwrap_or_else(|| Box::new(any_fields()));
        // An object that `additionalProperties` closes has no field left.
        if other.rest.is_some() {
            let before = other.patterns.len();
            let mut asked = Asked::default();
            let given = add_given(&mut other, shape, &mut asked, &mut self.shape_copies);
            if !given {
                rest = Some(Box::new(Shape::lost()));
            }
            asked.ask(shape, required, rest.is_some());
            if !given || self.look_for(node, &mut asked).is_none() {
                for found in &mut asked.found {
                    found.gives = Gives::Unknown;
                }
            }
            let copies = &mut self.shape_copies;
            patterns_left(map, &mut other, before, rest.as_deref(), every, copies);
            let listed = shape.fields.len();
            asked.take_told(shape, copies);
            for (name, found) in asked.names.iter().zip(&mut asked.found) {
                if found.gives == Gives::Told {
                    let mut said = std::mem::take(&mut found.said);
                    if let Some(rest) = rest.as_deref().filter(|_| !found.all) {
                        said.push(copies.copy(rest).unwrap_or_else(Shape::lost));
                    }
                    let mut given = either(said, copies);
                    (given.partial, given.elsewhere) = (false, false);
                    *field_of(shape, name) = given;
                }
            }
            // The others that wait, and whether the schemas may give one that is not listed here.
            let mut others = every || asked.refers;
            for (name, found) in asked.names.iter().zip(&asked.found) {
                if found.waits && !shape.fields.contains_key(name) {
                    if found.named {
                        limit(field_of(shape, name));
                    } else {
                        others = true;
                    }
                }
            }
            if let Some(rest) = &mut rest {
                // One that none gives is listed: the schemas around this one could not tell that it
                // is none of the others, which they may give or not, nor of those of a pattern.
                for (name, found) in asked.names.iter().zip(&asked.found) {
                    if found.gives == Gives::Nothing {
                        let rest = copies.copy(rest).unwrap_or_else(Shape::lost);
                        merge_all(field_of(shape, name), rest, copies);
                    }
                }
                for (name, field) in shape.fields.iter_mut().take(listed) {
                    if !tells_all(&field.shape) && !asked.knows(name) && !lists_field(map, name) {
                        let mut rest = copies.copy_beside(rest);
                        limit(&mut rest);
                        add_condition(&mut field.shape, rest, copies);
                    }
                }
                limit(rest);
            }
            match (other.rest.as_deref_mut(), rest) {
                (Some(given), Some(rest)) if every => merge_all(given, *rest, copies),
                (Some(_), None) if every => {}
                (_, rest) => other.rest = rest,
            }
            let speaks = |name: &str, _: &Shape| !asked.knows(name);
            say_others(&mut shape.fields, listed, &speaks, &other, false, copies);
            // One that is listed, and told by some of them, is this in the values of the others.
            let completed = |field: &Field| is_told(&field.shape) && of_some(&field.shape);
            others |= shape.fields.values().any(completed);
            if let Some(rest) = other.rest.as_deref_mut().filter(|_| !others) {
                // Every field that the shape does not list is one that no schema gives: it is this,
                // for the schemas around this one too, and no longer what some of the values are of
                // one that is listed.
                rest.partial = false;
                for field in shape.fields.values_mut() {
                    if of_some(&field.shape) {
                        doubt(&mut field.shape, copies);
                    }
                }
            }
        }
        shape.other_fields = Some(other);
        imply_type(shape, JsonType::Object, &mut self.shape_copies);
    }

    /// Tells of each of the fields `asked` whether a schema of a value gives it, of `node` and
    /// those that hold beside its keywords, for some of the values or for all: one that lists it,
    /// has a pattern that may match its name, or says what the other fields are. It is unknown of
    /// one of which the shape of the value does not tell all that they say: one that a schema lists
    /// without telling what it is, which looks there as one that is only named, or that an `if`
    /// lists, as no shape has what it tests. Where a definition lists it, the shape has that, or
    /// refers to the definition, which says it. `None` where nothing is known of any.
    fn look_for(&mut self, node: &'d JsonValue, asked: &mut Asked) -> Option<()> {
        if !asked.is_open() {
            return None;
        }
        let mut patterns: IndexSet<&str> = IndexSet::new();
        // The targets of the `$ref`s, each looked at once.
        let mut followed: HashSet<usize> = HashSet::new();
        // With each, whether an `if` tests it, and whether a `$ref` leads to it; and the looks at
        // the definitions read apart, as many schemas may refer to one.
        let mut pending = vec![(node, false, false)];
        let mut apart = 0;
        while let Some((part, tested, led)) = pending.pop() {
            let JsonValue::Object(map) = part else {
                continue;
            };
            let own = std::ptr::eq(part, node);
            let counted = led && asked.refers;
            let parts = parts(map, if counted { LOOKS_APART } else { usize::MAX })?;
            let named = |key| keyword_of(map, key).and_then(JsonValue::as_object);
            let every = |key| keyword_of(map, key).is_some_and(|v| *v != JsonValue::Bool(false));
            let (listed, matched) = (named("properties"), named("patternProperties"));
            let looks = map.len()
                + parts.len()
                + listed.map_or(0, Map::len).min(asked.names.len())
                + matched.map_or(0, Map::len);
            if counted {
                apart += looks;
            }
            if apart > LOOKS_APART
                || unread_keyword(map).is_some()
                || every("additionalProperties")
                || (!own && every("unevaluatedProperties"))
                || !self.shape_copies.spend(looks as u64 * STEPS_PER_LOOK)
            {
                return None;
            }
            match listed {
                Some(listed) if listed.len() < asked.names.len() => {
                    for (name, schema) in listed {
                        if let Some(at) = asked.names.get_index_of(name) {
                            self.gives(schema, tested, &mut asked.found[at]);
                        }
                    }
                }
                Some(listed) => {
                    for (name, found) in asked.names.iter().zip(&mut asked.found) {
                        if let Some(schema) = listed.get(name) {
                            self.gives(schema, tested, found);
                        }
                    }
                }
                None => {}
            }
            if let Some(matched) = matched {
                for (pattern, schema) in matched {
                    if *schema != JsonValue::Bool(false) {
                        patterns.insert(pattern);
                    }
                }
            }
            for part in parts {
                pending.push((part, tested, led));
            }
            if let Some(test) = keyword_of(map, "if") {
                pending.push((test, true, led));
            }
            if keyword_of(map, "$ref").is_some_and(JsonValue::is_string) {
                let Some(Target::Found(found)) = self.references.get(&address(part)) else {
                    return None;
                };
                if followed.insert(*found) {
                    pending.push((self.targets[*found], tested, true));
                }
            }
        }
        for pattern in patterns {
            if !asked.is_open() {
                break;
            }
            let pattern = self.shape_copies.compile(pattern)?;
            for (name, found) in asked.names.iter().zip(&mut asked.found) {
                if found.gives != Gives::Unknown
                    && self.shape_copies.test(&pattern, name) != Some(Some(false))
                {
                    found.gives = Gives::Unknown;
                }
            }
        }
        Some(())
    }

    /// Adds to what is `found` of a field that `schema` is what one that lists it says of it, one
    /// that an `if` has where it is `tested`: whether the shape of the value tells what its values
    /// are, by a type, by the values that it lists, or by what its `$ref` leads to.
    fn gives(&self, mut schema: &'d JsonValue, tested: bool, found: &mut Found) {
        let mut gives = Gives::Unknown;
        if *schema == JsonValue::Bool(false) {
            return;
        }
        for _ in 0..MOST_REFERENCES {
            let JsonValue::Object(map) = schema else {
                break;
            };
            if tested || unread_keyword(map).is_some() {
                break;
            }
            let values = keyword_of(map, "enum").and_then(JsonValue::as_array);
            if !own_types(map).is_empty()
                || keyword_of(map, "const").is_some()
                || values.is_some_and(|values| !values.is_empty())
                || keyword_of(map, "properties").is_some_and(JsonValue::is_object)
            {
                gives = Gives::Told;
                break;
            }
            let Some(Target::Found(target)) = self.references.get(&address(schema)) else {
                break;
            };
            schema = self.targets[*target];
        }
        found.gives = found.gives.max(gives);
    }

    /// Reads into `shape` what the schema `map` says of some of its values only: what they are is
    /// what holds for them all, and the fields that it declares, or names, may be there.
    fn import_conditions(
        &mut self,
        map: &'d Map<String, JsonValue>,
        shape: &mut Shape,
        depth: Depth,
    ) -> Result<(), String> {
        let mut names: IndexSet<&str> = IndexSet::new();
        if let Some(test) = keyword_of(map, "if") {
            for test in tested(test) {
                names.extend(names_in(test));
                self.evaluated.add(Evaluated::by_test(test));
            }
            let told = ["then", "else"].map(|key| keyword_of(map, key));
            // One or the other holds for every value; one alone, for those of the test.
            let partial = told.contains(&None);
            let told = told
                .into_iter()
                .flatten()
                .filter(|s| **s != JsonValue::Bool(false));
            let read = |condition| self.import_beside(condition, depth.same());
            let told = told.map(read).collect::<Result<Vec<_>, _>>()?;
            let mut said = either(told, &mut self.shape_copies);
            if partial {
                limit(&mut said);
            }
            add_condition(shape, said, &mut self.shape_copies);
        }
        // Until draft-07, `dependencies` held both `dependentSchemas` and the lists of
        // `dependentRequired`.
        for key in ["dependentSchemas", "dependencies", "dependentRequired"] {
            let Some(JsonValue::Object(depending)) = keyword_of(map, key) else {
                continue;
            };
            for (name, condition) in depending {
                match condition {
                    JsonValue::Array(needed) => {
                        names.insert(name);
                        names.extend(needed.iter().filter_map(JsonValue::as_str));
                    }
                    condition => {
                        let mut said = self.import_beside(condition, depth.same())?;
                        // The field is there where the schema holds, which may say what it is.
                        let listed = said.fields.get(name);
                        if listed.is_none_or(|field| of_some(&field.shape)) {
                            names.insert(name);
                        }
                        limit(&mut said);
                        add_condition(shape, said, &mut self.shape_copies);
                    }
                }
            }
        }
        if !names.is_empty() {
            let mut named = named(names.into_iter().map(str::to_owned).collect());
            limit(&mut named);
            add_condition(shape, named, &mut self.shape_copies);
        }
        Ok(())
    }

    /// Reads the items of the array schema `map` into `shape`: one schema for every item
    /// (`items`), or one for each of the first items (`prefixItems`, or `items` as an array
    /// until draft-07) and one for the rest (`items` after `prefixItems`, `additionalItems`).
    /// The first items and the rest are merged, as a step over the array takes them all, and
    /// the first items are kept by position too ([`Shape::prefix_items`]), for a literal index.
    ///
    /// Answers whether the schema has an open tuple to report ([`OpenTuple`]): one with
    /// nothing that says what follows it, in a schema that does not know its items otherwise. And
    /// with the shape that `unevaluatedItems` gives, `None` where it closes the array, to the items
    /// that no schema of the value gives, once all are read ([`Importer::other_items_left`]).
    fn import_items(
        &mut self,
        map: &'d Map<String, JsonValue>,
        shape: &mut Shape,
        depth: Depth,
    ) -> Result<(bool, Left), String> {
        let (tuple, rest) = tuple_and_rest(map);
        self.evaluated.items = self.evaluated.items.max(items_given(map));
        // What `unevaluatedItems` says, read after the schemas of the tuple.
        let last = keyword_of(map, "unevaluatedItems");
        let last = last.filter(|last| rest.is_some_and(|rest| std::ptr::eq(rest, *last)));
        let rest = rest.filter(|_| last.is_none());
        let read_last = |importer: &mut Self| match last {
            None => Ok::<_, String>(None),
            Some(JsonValue::Bool(false)) => Ok(Some(None)),
            Some(rest @ JsonValue::Object(_)) => {
                Ok(Some(Some(Box::new(importer.import(rest, depth.inside())?))))
            }
            Some(_) => {
                importer.evaluated.items = usize::MAX;
                Ok(None)
            }
        };
        let Some(tuple) = tuple else {
            if let Some(items @ JsonValue::Object(_)) = keyword_of(map, "items") {
                // What a `$ref` or a branch says of the items holds too, and these items hold
                // at the positions it gives.
                let mut own = Shape::default();
                own.items = Some(Box::new(self.import(items, depth.inside())?));
                self.own_items(shape, own);
            } else if keyword_of(map, "items") == Some(&JsonValue::Bool(false)) {
                // No item at all, whatever the positions of a `$ref` or a branch: the array
                // is empty.
                shape.max_items = Some(0);
                imply_type(shape, JsonType::Array, &mut self.shape_copies);
            }
            return Ok((false, read_last(self)?));
        };
        let mut positions = Vec::with_capacity(tuple.len());
        for item in tuple {
            positions.push(self.import(item, depth.inside())?);
        }
        let closed = keyword_of(map, "maxItems")
            .and_then(JsonValue::as_u64)
            .is_some_and(|n| n <= tuple.len() as u64);
        // Nothing says what follows the tuple, not even an `unevaluatedItems` that `contains`
        // keeps from being the rest; the items a `$ref` or a branch gives are known all the same.
        let open = rest.is_none()
            && !closed
            && !tuple.is_empty()
            && keyword_of(map, "unevaluatedItems").is_none()
            && !knows_items(shape);
        let rest = match rest {
            Some(rest @ JsonValue::Object(_)) => Some(Some(self.import(rest, depth.inside())?)),
            Some(JsonValue::Bool(false)) => {
                // No item follows the tuple.
                let length = tuple.len() as u64;
                shape.max_items = Some(shape.max_items.map_or(length, |m| m.min(length)));
                Some(None)
            }
            _ if closed => Some(None),
            // Any item may follow the first ones: what they are is not known.
            _ => None,
        };
        // What a `$ref` or a branch gives holds beside the tuple: its items at the positions past
        // its own, and the items here at its positions past these; the items have both shapes.
        let mut own = Shape::default();
        if let Some(rest) = rest {
            let items = tuple_items(&positions, rest, &mut self.shape_copies);
            own.items = Some(Box::new(items));
        } else {
            // Some of the items are what the positions tell ([`settle`]).
            self.shape_copies.unsettled = true;
        }
        own.prefix_items = positions;
        self.own_items(shape, own);
        Ok((open, read_last(self)?))
    }

    /// Reads into `shape` what `rest` says (`None`: there is none) of the items that no schema of
    /// the value gives: `unevaluatedItems`. After the positions of the shape, where nothing else
    /// gives any, they close as those of a tuple do.
    fn other_items_left(&mut self, shape: &mut Shape, rest: Option<Box<Shape>>) {
        let copies = &mut self.shape_copies;
        let evaluated = self.evaluated.items;
        if rest.is_some() {
            self.evaluated.items = usize::MAX;
        }
        let lost = shape.items.as_ref().is_some_and(|items| items.lost);
        if rest.is_none() && evaluated < usize::MAX {
            let length = evaluated.max(shape.prefix_items.len()) as u64;
            shape.max_items = Some(shape.max_items.map_or(length, |m| m.min(length)));
        }
        let told = evaluated <= shape.prefix_items.len();
        if !told {
            // Those of some of the arrays: what gives the others may say nothing of them.
            doubt_items(shape, copies);
        }
        if let Some(rest) = &rest {
            // The positions that only some of the schemas give have this shape in the others.
            for position in shape.prefix_items.iter_mut().filter(|p| of_some(p)) {
                let mut rest = copies.copy_beside(rest);
                limit(&mut rest);
                add_condition(position, rest, copies);
            }
        }
        if told && !lost {
            shape.items = match (shape.prefix_items.is_empty(), rest) {
                (true, None) => None,
                (_, rest) => {
                    let items = tuple_items(&shape.prefix_items, rest.map(|rest| *rest), copies);
                    Some(Box::new(items))
                }
            };
        } else if let Some(mut rest) = rest {
            shape.items = Some(Box::new(match shape.items.take() {
                Some(items) if !items.partial => either(vec![*items, *rest], copies),
                // Those of some of the arrays: what gives the others may say nothing of them.
                items => {
                    let mut items = items.map_or_else(Shape::default, |items| *items);
                    doubt(&mut items, copies);
                    limit(&mut items);
                    limit(&mut rest);
                    add_condition(&mut items, *rest, copies);
                    items
                }
            }));
        }
        imply_type(shape, JsonType::Array, copies);
    }

    /// Reads into `shape` the items and the positions of `own`, which its schema gives itself
    /// beside those of a `$ref` or a branch: what is written there is said first.
    fn own_items(&mut self, shape: &mut Shape, mut own: Shape) {
        own.types.push(JsonType::Array);
        both_items(&mut own, shape, &mut self.shape_copies);
        shape.items = own.items.take();
        shape.prefix_items = std::mem::take(&mut own.prefix_items);
        imply_type(shape, JsonType::Array, &mut self.shape_copies);
    }
}

/// What `unevaluatedProperties` or `unevaluatedItems` says of what no schema of the value gives,
/// where there is one: its shape, or that there is none.
type Left = Option<Option<Box<Shape>>>;

/// What the schemas of a value give of what is in it, for `unevaluatedProperties` and
/// `unevaluatedItems`, which speak of the rest: those of the shape that they are read into tell
/// which fields these are, but for a schema that says of all the others that they may be anything.
#[derive(Debug, Clone, Copy, Default)]
struct Evaluated {
    /// Whether one gives every field.
    fields: bool,
    /// How many of the first items one gives, `usize::MAX` where it gives them all.
    items: usize,
}

impl Evaluated {
    const ALL: Evaluated = Evaluated {
        fields: true,
        items: usize::MAX,
    };

    fn add(&mut self, other: Evaluated) {
        self.fields |= other.fields;
        self.items = self.items.max(other.items);
    }

    /// What the schema `map`, one that an `if` tests, gives: no shape tells which fields those of
    /// its patterns are, nor what a `$ref` leads to, or a keyword that is not read.
    fn by_test(map: &Map<String, JsonValue>) -> Evaluated {
        let gives =
            |key| keyword_of(map, key).is_some_and(|given| *given != JsonValue::Bool(false));
        if gives("$ref") || unread_keyword(map).is_some() {
            return Evaluated::ALL;
        }
        let others = [
            "additionalProperties",
            "unevaluatedProperties",
            "patternProperties",
        ];
        Evaluated {
            fields: others.into_iter().any(gives),
            items: if gives("unevaluatedItems") {
                usize::MAX
            } else {
                items_given(map)
            },
        }
    }
}

/// How many of the first items the schema `map` gives, `usize::MAX` where it gives them all, or
/// those that `contains` finds: `unevaluatedItems` speaks of the others.
fn items_given(map: &Map<String, JsonValue>) -> usize {
    let (tuple, _) = tuple_and_rest(map);
    let rest = match tuple {
        Some(_) if keyword_of(map, "prefixItems").is_none() => "additionalItems",
        _ => "items",
    };
    match keyword_of(map, rest).is_some() || keyword_of(map, "contains").is_some() {
        true => usize::MAX,
        false => tuple.map_or(0, Vec::len),
    }
}

/// Whether `properties` of the schema `map` lists the field `name`.
fn lists_field(map: &Map<String, JsonValue>, name: &str) -> bool {
    (keyword_of(map, "properties").and_then(JsonValue::as_object))
        .is_some_and(|own| own.contains_key(name))
}

/// Which of the schemas of a value give a field, as they are written ([`Importer::look_for`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Gives {
    /// None does.
    Nothing,
    /// Some do, and the shape of the value tells what each of them says.
    Told,
    /// One may, and the shape does not tell what it says; or it is not asked.
    #[default]
    Unknown,
}

/// How many `$ref`s, one leading to another, are followed for what a field is
/// ([`Importer::gives`]).
const MOST_REFERENCES: usize = 8;

/// The most looks, of [`LOOKS_PER_VALUE`], that one schema takes at the definitions read apart from
/// it for what gives its fields ([`Importer::look_for`]): about as long as it takes to be read.
const LOOKS_APART: usize = 256;

/// The schemas that `map` has of its own value and that are read into the shape of it: not the one
/// that `if` tests, nor that of `not`, nor what its `$ref` leads to. `None` where a keyword has
/// more than `most`.
fn parts(map: &Map<String, JsonValue>, most: usize) -> Option<Vec<&JsonValue>> {
    let mut parts = Vec::new();
    for (key, value) in map {
        match (key.as_str(), value) {
            ("allOf" | "anyOf" | "oneOf", JsonValue::Array(schemas)) => {
                if schemas.len() > most {
                    return None;
                }
                parts.extend(schemas);
            }
            ("dependentSchemas" | "dependencies", JsonValue::Object(schemas)) => {
                if schemas.len() > most {
                    return None;
                }
                parts.extend(schemas.values());
            }
            ("then" | "else", schema) => parts.push(schema),
            _ => {}
        }
    }
    looked(parts.len());
    Some(parts)
}

/// The schemas of the value that `test`, the `if` of a schema, tests, itself among them, but for
/// those that a `$ref` leads to.
fn tested(test: &JsonValue) -> Vec<&Map<String, JsonValue>> {
    let (mut tested, mut pending) = (Vec::new(), vec![test]);
    while let Some(test) = pending.pop() {
        let JsonValue::Object(map) = test else {
            continue;
        };
        tested.push(map);
        pending.extend(parts(map, usize::MAX).unwrap_or_default());
        for key in ["if", "not"] {
            if let Some(test) = keyword_of(map, key) {
                pending.push(test);
            }
        }
    }
    tested
}

/// The names of fields that the schema `map` lists or requires.
fn names_in(map: &Map<String, JsonValue>) -> impl Iterator<Item = &str> {
    let listed = keyword_of(map, "properties").and_then(JsonValue::as_object);
    let required = keyword_of(map, "required").and_then(JsonValue::as_array);
    (listed.into_iter().flat_map(Map::keys).map(String::as_str))
        .chain(required.into_iter().flatten().filter_map(JsonValue::as_str))
}

/// What the schemas of an object say of some of its fields ([`Importer::other_fields_left`]).
#[derive(Default)]
struct Asked {
    names: IndexSet<String>,
    /// What is known of each of `names`, in their order.
    found: Vec<Found>,
    /// Whether the object, or some of those of a schema that waits beside it, has the shape of a
    /// definition, which may say more.
    refers: bool,
}

/// What the schemas of an object say of one of its fields.
#[derive(Default)]
struct Found {
    /// Whether they require it in every object.
    required: bool,
    /// Whether one that holds for some of the objects only says something of it.
    waits: bool,
    /// Whether one of these only says that it may be there.
    named: bool,
    gives: Gives,
    /// The shapes that they give to it, where the shape of the object tells them.
    said: Vec<Shape>,
    /// Whether one of these is that of every object, which those after it only narrow.
    all: bool,
}

impl Asked {
    /// What is known of the field `name`, which is one of them from here on.
    fn of(&mut self, name: &str) -> &mut Found {
        let at = self.names.get_index_of(name).unwrap_or_else(|| {
            self.found.push(Found::default());
            self.names.insert_full(name.to_owned()).0
        });
        &mut self.found[at]
    }

    /// Whether it is known what gives the field `name`.
    fn knows(&self, name: &str) -> bool {
        (self.names.get_index_of(name)).is_some_and(|at| self.found[at].gives != Gives::Unknown)
    }

    /// Whether there is one of which it may be known what gives it.
    fn is_open(&self) -> bool {
        self.found.iter().any(|found| found.gives != Gives::Unknown)
    }

    /// Asks what gives ([`Importer::look_for`]) the fields of the object `shape` that only some of
    /// its values have, or that its schemas require or wait beside it. Where it has no field but
    /// those that they give (`open` is false), of these the ones that something only names.
    fn ask(&mut self, shape: &Shape, required: &[String], open: bool) {
        for name in required {
            self.of(name).required = true;
        }
        for (name, field) in &shape.fields {
            if !tells_all(&field.shape) && (open || !is_told(&field.shape)) {
                self.of(name);
            }
        }
        for (name, found) in self.names.iter().zip(&mut self.found) {
            let asked = match shape.fields.get(name) {
                Some(Field { shape, .. }) => {
                    !(tells_all(shape) || shape.absent)
                        && (open || found.named || found.required || !is_told(shape))
                }
                None => open || found.named || (found.required && found.waits),
            };
            if asked {
                found.gives = Gives::Nothing;
            }
        }
    }

    /// Takes from the object `shape` what it says of each of the fields that a schema gives
    /// ([`Gives::Told`]), and a copy of what the schemas that wait beside it do.
    fn take_told(&mut self, shape: &mut Shape, copies: &mut Copies) {
        let mut told = false;
        for (name, found) in self.names.iter().zip(&mut self.found) {
            if found.gives == Gives::Told {
                told = true;
                if let Some(field) = shape.fields.get_mut(name) {
                    add_told(&mut found.said, std::mem::take(&mut field.shape));
                }
            }
        }
        // Those that wait beside the object, then those that wait beside these.
        let mut waiting = vec![(&*shape, true)];
        while told && !waiting.is_empty() {
            for (shape, every) in std::mem::take(&mut waiting) {
                for said in shape.conditions.iter().flat_map(|c| &c.said) {
                    let every = every && !of_some(said);
                    for (name, field) in &said.fields {
                        if let Some(at) = self.names.get_index_of(name)
                            && let found = &mut self.found[at]
                            && found.gives == Gives::Told
                            && !found.all
                        {
                            found.all = every && tells_all(&field.shape);
                            let given = copies.copy(&field.shape).unwrap_or_else(Shape::lost);
                            add_told(&mut found.said, given);
                        }
                    }
                    waiting.push((said, every));
                }
            }
        }
    }
}

/// The shape of the field `name` of the object `shape`, which lists it from here on.
fn field_of<'s>(shape: &'s mut Shape, name: &str) -> &'s mut Shape {
    let at = shape.fields.get_index_of(name).unwrap_or_else(|| {
        let field = Field::default();
        shape.fields.insert_full(name.to_owned(), field).0
    });
    &mut shape.fields[at].shape
}

/// Joins to `shape` the types that the schema `map` gives. Beside those of a `$ref` or of the
/// branches, a value has both ([`both_types`]). Apart from the recursion, as [`one_of`] is.
#[inline(never)]
fn take_types(map: &Map<String, JsonValue>, shape: &mut Shape, copies: &mut Copies) {
    let mut own = Shape::default();
    own.types = own_types(map);
    both_types(shape, &own, copies);
    drop_left_out(shape);
}

/// Lists the field `name`, whose own schema is `field_shape`, in the object `shape`. What a `$ref`
/// or a branch of `allOf` says of the field holds too; what is written there is said first. Apart
/// from the recursion, as [`one_of`] is.
#[inline(never)]
fn list_field(
    shape: &mut Shape,
    name: &str,
    mut field_shape: Shape,
    presence: f64,
    copies: &mut Copies,
) {
    match shape.fields.get_mut(name) {
        Some(before) => {
            let before_shape = std::mem::take(&mut before.shape);
            merge_all(&mut field_shape, before_shape, copies);
            before.shape = field_shape;
            before.presence = if before.required { 1.0 } else { presence };
        }
        None => {
            let field = Field {
                shape: field_shape,
                required: false,
                presence,
            };
            shape.fields.insert(name.to_owned(), field);
        }
    }
}

/// Reads into `shape` the keywords of the schema `map` that hold no schema, but for `type` and
/// `required`. Apart from the recursion, as [`one_of`] is.
#[inline(never)]
fn narrow_by_keywords(
    map: &Map<String, JsonValue>,
    shape: &mut Shape,
    copies: &mut Copies,
) -> Result<(), String> {
    // Those a `$ref` or a branch lists hold too, as `enum` and `const` do together.
    if let Some(JsonValue::Array(values)) = keyword_of(map, "enum") {
        let inferred =
            keyword_of(map, "x-jlens-enum-inferred").and_then(JsonValue::as_bool) == Some(true);
        let values = values.iter().map(|value| keep("enum", value));
        narrow_enumeration(shape, values.collect::<Result<_, _>>()?, inferred);
    }
    if let Some(value) = keyword_of(map, "const") {
        narrow_enumeration(shape, vec![keep("const", value)?], false);
    }
    // A value is one of those listed: where no `type` gives its types, theirs do.
    if (shape.types.is_empty() || shape.implied)
        && let Some(values) = &shape.enumeration
        && !values.is_empty()
    {
        shape.types = in_their_order(&values.iter().map(value_type).collect::<Vec<_>>());
        shape.implied = false;
        drop_left_out(shape);
    }
    if let Some(f) = keyword_of(map, "format").and_then(JsonValue::as_str) {
        shape.format = Some(f.to_owned());
    }
    // Beside the bounds of a closed tuple, or those a `$ref` or a branch gives, both hold
    // (as `merge_all` takes them).
    if let Some(n) = keyword_of(map, "minItems").and_then(JsonValue::as_u64) {
        let inferred = keyword_of(map, "x-jlens-min-items-inferred").and_then(JsonValue::as_bool)
            == Some(true);
        match shape.min_items {
            Some(m) if m > n => {}
            Some(m) if m == n => shape.min_items_inferred &= inferred,
            _ => {
                shape.min_items = Some(n);
                shape.min_items_inferred = inferred;
            }
        }
    }
    if let Some(n) = keyword_of(map, "maxItems").and_then(JsonValue::as_u64) {
        shape.max_items = Some(shape.max_items.map_or(n, |m| m.min(n)));
    }
    if let Some(n) = keyword_of(map, "minimum").and_then(JsonValue::as_f64) {
        shape.minimum = Some(shape.minimum.map_or(n, |m| m.max(n)));
    }
    if let Some(n) = keyword_of(map, "maximum").and_then(JsonValue::as_f64) {
        shape.maximum = Some(shape.maximum.map_or(n, |m| m.min(n)));
    }
    if let Some(t) = keyword_of(map, "title").and_then(JsonValue::as_str) {
        shape.label = Some(t.to_owned());
    }
    if let Some(d) = keyword_of(map, "description").and_then(JsonValue::as_str) {
        shape.description = Some(d.to_owned());
    }
    if let Some(JsonValue::Array(examples)) = keyword_of(map, "examples") {
        let examples = examples.iter().map(|value| keep("examples", value));
        shape.examples = examples.collect::<Result<_, _>>()?;
        copies.repeated |= shape.examples.len() > FEW_LISTED;
    }
    if let Some(d) = keyword_of(map, "x-jlens-domain").and_then(JsonValue::as_str) {
        shape.domain = Some(d.to_owned());
    }
    if keyword_of(map, "x-jlens-hidden").and_then(JsonValue::as_bool) == Some(true) {
        shape.hidden = true;
    }
    // Those of a `$ref` or a branch come after the schema's own.
    let own = map
        .iter()
        .filter(|(k, _)| k.starts_with("x-") && !READ_EXTENSIONS.contains(&k.as_str()));
    let mut extensions: IndexMap<String, JsonValue> =
        (own.map(|(k, v)| Ok((k.clone(), keep(k, v)?)))).collect::<Result<_, String>>()?;
    if !extensions.is_empty() {
        for (k, v) in std::mem::take(&mut shape.extensions) {
            extensions.entry(k).or_insert(v);
        }
        shape.extensions = extensions;
    }
    // OpenAPI 3.0: `null` besides the types the schema gives, or those of the definitions
    // it refers to.
    if keyword_of(map, "nullable") == Some(&JsonValue::Bool(true))
        && !(shape.types.is_empty() && shape.references.is_empty())
    {
        shape.types.push(JsonType::Null);
        shape.types = in_their_order(&shape.types);
        if let Some(values) = &mut shape.enumeration
            && !values.contains(&JsonValue::Null)
        {
            values.push(JsonValue::Null);
        }
    }
    if shape.lost {
        // Whatever its other keywords said since.
        lose(shape);
    }
    Ok(())
}

/// Adds to `other`, the other fields of the object `shape`, the patterns of the schemas that hold
/// for some of its values only, and to `asked` what these say of its fields; `false` past the
/// budget.
fn add_given(
    other: &mut OtherFields,
    shape: &Shape,
    asked: &mut Asked,
    copies: &mut Copies,
) -> bool {
    // The patterns of `other`, once one is looked for.
    let mut patterns: IndexSet<String> = IndexSet::new();
    asked.refers = !shape.references.is_empty();
    let mut pending: Vec<&Shape> = shape.conditions.iter().flat_map(|c| &c.said).collect();
    while let Some(said) = pending.pop() {
        if !copies.spend(1 + said.fields.len() as u64) {
            return false;
        }
        asked.refers |= !said.references.is_empty();
        pending.extend(said.conditions.iter().flat_map(|c| &c.said));
        for (name, field) in &said.fields {
            if !field.shape.absent {
                let found = asked.of(name);
                found.waits = true;
                found.named |= is_named(&field.shape);
            }
        }
        for (pattern, given) in said.other_fields.iter().flat_map(|other| &other.patterns) {
            let Some(mut given) = copies.copy(given) else {
                return false;
            };
            limit(&mut given);
            if patterns.is_empty() {
                patterns.extend(other.patterns.iter().map(|(pattern, _)| pattern.clone()));
            }
            match patterns.insert_full(pattern.clone()) {
                (at, false) => add_condition(&mut other.patterns[at].1, given, copies),
                (_, true) => other.patterns.push((pattern.clone(), given)),
            }
        }
    }
    true
}

/// Says of the patterns of `other`, the other fields of an object whose schema is `map`, what
/// `rest` does of the fields that no schema of the object gives: those that only some of the
/// schemas have give, in the values of the others, this shape or the one that a schema gives to
/// every field (`every`), which the first ones, as many as `before`, have by now.
fn patterns_left(
    map: &Map<String, JsonValue>,
    other: &mut OtherFields,
    before: usize,
    rest: Option<&Shape>,
    every: bool,
    copies: &mut Copies,
) {
    let every_other = other.rest.as_deref().filter(|_| every);
    let own = keyword_of(map, "patternProperties").and_then(JsonValue::as_object);
    for (at, (pattern, shape)) in other.patterns.iter_mut().enumerate() {
        if !of_some(shape) {
            // One of which nothing is known may be one that only some of them tell of.
            let own = own.is_some_and(|own| own.contains_key(pattern));
            if let Some(rest) = rest.filter(|_| !own && !is_told(shape)) {
                let mut rest = copies.copy_beside(rest);
                limit(&mut rest);
                add_condition(shape, rest, copies);
            }
            continue;
        }
        if let Some(rest) = rest {
            let mut rest = copies.copy(rest).unwrap_or_else(Shape::lost);
            limit(&mut rest);
            merge_all(shape, rest, copies);
        }
        if let Some(other) = every_other.filter(|_| at >= before) {
            let other = copies.copy(other).unwrap_or_else(Shape::lost);
            merge_all(shape, other, copies);
        }
    }
}

/// Adds to `said` what `shape`, that of a field, tells of it: where a schema only names it besides,
/// what the others say waits beside that.
fn add_told(said: &mut Vec<Shape>, mut shape: Shape) {
    if is_told(&shape) || shape.lost {
        return said.push(shape);
    }
    let mut waiting = shape.conditions.take().unwrap_or_default().said;
    if let Some(first) = waiting.first_mut() {
        annotate(first, &mut shape);
    }
    said.append(&mut waiting);
}

/// The shape of a value of one of `branches` (`anyOf`, `oneOf`), each with the fields it requires
/// without listing them, as [`Importer::import_part`] gives it, and the fields that every one of
/// them requires, whether it lists them or not. A branch that requires a field names it: an object
/// may have it, as one that a branch lists. Apart from the recursion that asks for it, as
/// [`mark_required`] is: what it keeps would be in the frame of every level.
#[inline(never)]
fn one_of(mut branches: Vec<(Shape, Vec<String>)>, copies: &mut Copies) -> (Shape, Vec<String>) {
    if branches.len() == 1 {
        return branches.pop().unwrap_or_default();
    }
    let mut every: Option<Vec<String>> = None;
    let mut alternatives = Vec::with_capacity(branches.len());
    for (mut branch, names) in branches {
        let listed = branch.fields.iter().filter(|(_, f)| f.required);
        let listed = listed.map(|(name, _)| name);
        every = Some(match every {
            None => names.iter().chain(listed).cloned().collect(),
            Some(mut all) => {
                let required = names.iter().chain(listed).map(String::as_str);
                let required: HashSet<&str> = required.collect();
                all.retain(|name| required.contains(name.as_str()));
                all
            }
        });
        // One that says what its other fields are gives them that shape.
        if !(branch.other_fields.as_deref()).is_some_and(gives_all) {
            place_required(&mut branch, names, copies);
        }
        alternatives.push(branch);
    }
    (either(alternatives, copies), every.unwrap_or_default())
}

/// Marks the fields of `shape` that `names` says are required, and answers with the names of
/// those it does not list, each once. A field that only some of the branches list
/// ([`Shape::partial`]) is there in the values of the others too, where nothing says what it is.
#[inline(never)]
fn mark_required(shape: &mut Shape, names: Vec<String>, copies: &mut Copies) -> Vec<String> {
    let mut unlisted: IndexSet<String> = IndexSet::new();
    // Those that a definition may list too, which is not known here.
    let mut elsewhere: Vec<String> = Vec::new();
    for name in names {
        let Some(field) = shape.fields.get_mut(&name) else {
            unlisted.insert(name);
            continue;
        };
        field.required = true;
        field.presence = 1.0;
        if field.shape.partial {
            doubt(&mut field.shape, copies);
        } else if field.shape.elsewhere {
            elsewhere.push(name);
        }
    }
    if !elsewhere.is_empty() {
        add_condition(shape, named(elsewhere), copies);
    }
    unlisted.into_iter().collect()
}

/// Adds to `shape`, the shape of a schema in a place of its own or that of a branch, the fields it
/// requires that no part of it lists (`names`), with the shape that its patterns or its other
/// fields give them, if any. An object that listed no field before stays one whose other fields
/// may be there. Where nothing here tells that the value is one, they wait for another schema that
/// does ([`Shape::conditions`]). One of which something that waits tells in every object, as `then`
/// and `else` do together, has that shape.
fn place_required(shape: &mut Shape, names: Vec<String>, copies: &mut Copies) {
    if names.is_empty() || shape.lost {
        return;
    }
    if !shape.is_object() {
        return add_condition(shape, named(names), copies);
    }
    let open = shape.fields.is_empty() && shape.other_fields.is_none();
    let other = shape.other_fields.as_deref();
    // Compiled once for all the names. Past the budget, nothing is known of the fields.
    let patterns: Option<Vec<Pattern>> = (other.iter().flat_map(|other| &other.patterns))
        .map(|(pattern, _)| copies.compile(pattern))
        .collect();
    let listed = shape.fields.len();
    make_room(&mut shape.fields, names.len());
    for name in names {
        let given = other.and_then(|other| {
            let Some(patterns) = &patterns else {
                return Some(Shape::lost());
            };
            let given = other.given(|at| copies.test(&patterns[at], &name).flatten())?;
            Some(copies.copy(given).unwrap_or_else(Shape::lost))
        });
        let mut given = given.unwrap_or_default();
        if of_some(&given) {
            doubt(&mut given, copies);
        }
        let field = Field {
            shape: given,
            required: true,
            presence: 1.0,
        };
        shape.fields.insert(name, field);
    }
    // What waits beside the object tells some of them in every object, as `then` and `else` do.
    for said in shape.conditions.iter().flat_map(|c| &c.said) {
        if of_some(said) {
            continue;
        }
        for (name, Field { shape: told, .. }) in &said.fields {
            if tells_all(told)
                && let Some(at) = shape.fields.get_index_of(name)
                && at >= listed
                && let Field { shape: mine, .. } = &mut shape.fields[at]
                && !(mine.lost || tells_all(mine))
                && let Some(told) = copies.copy(told)
            {
                *mine = told;
            }
        }
    }
    if open {
        shape.other_fields = Some(Box::new(any_fields()));
    }
}

/// Makes room in `fields` for `added` more, and for them alone where they are as many as those
/// there: a map grows by more than what it is asked. Fewer of them leave it to grow so, as each
/// schema of a chain that says something of one value may add a field, and would move them all.
fn make_room(fields: &mut IndexMap<String, Field>, added: usize) {
    if added >= fields.len() {
        fields.reserve_exact(added);
    }
}

/// Gives back the room that `shape`, which is read, has for more fields, patterns and positions
/// than it took: a map or a list grows by more than what it is given, and one that merged those
/// of two branches may have room for three times as many. A field takes over half a kilobyte.
fn give_back(shape: &mut Shape) {
    if shape.fields.capacity() > shape.fields.len() {
        shape.fields.shrink_to_fit();
    }
    shape.prefix_items.shrink_to_fit();
    if let Some(other) = &mut shape.other_fields {
        other.patterns.shrink_to_fit();
    }
}

/// Whether an object whose other fields are `other` has none.
fn is_closed(other: &OtherFields) -> bool {
    other.rest.is_none() && other.patterns.is_empty()
}

/// Adds to `shape` the types of `other`, a schema that holds beside it, as `type` beside a `$ref`
/// or a branch of `allOf` does: a value has the types both give, an integer being a number, or that
/// of a definition that `shape` refers to. Where the two have none in common, they are added as
/// they were before the intersection was read, as a schema that no value has says nothing a warning
/// could use.
///
/// Types that no `type` gives, but `properties` or `items` tell of ([`Shape::implied`]), narrow
/// none that one does: those keywords say nothing of the values that are no object, or no array.
fn both_types(shape: &mut Shape, other: &Shape, copies: &mut Copies) {
    use JsonType::{Integer, Number};
    let (types, implied) = (&other.types, other.implied);
    let refers = shape_only_refers(shape) || shape_only_refers(other);
    let bounded = refers || shape.bounded || other.bounded;
    if types.is_empty() {
        shape.bounded = shape.implied && bounded;
        return;
    }
    // A `type` says that the values may be arrays, though they may be those of definitions too.
    let holds =
        |s: &Shape| s.types.contains(&JsonType::Array) && (s.references.is_empty() || !s.implied);
    if (holds(shape) && !other.references.is_empty())
        || (holds(other) && !shape.references.is_empty())
    {
        add_arrays(shape, copies);
    }
    let untold = shape.types.is_empty();
    match (shape.implied, implied) {
        _ if untold => {}
        // The definitions may have values of the types that these keywords speak of.
        (false, true) if shape.references.is_empty() => return,
        (_, true) => {}
        (true, false) => {
            let before = std::mem::take(&mut shape.types);
            // The values that a branch says nothing of may be arrays too.
            if types.contains(&JsonType::Array) {
                doubt_items(shape, copies);
            }
            wait_for_types(shape, &before, other, types, copies);
        }
        (false, false) => {
            let mut common: Vec<JsonType> = Vec::new();
            for t in &shape.types {
                let kept = match t {
                    _ if types.contains(t) => Some(*t),
                    Number if types.contains(&Integer) => Some(Integer),
                    Integer if types.contains(&Number) => Some(Integer),
                    _ => None,
                };
                common.extend(kept.filter(|k| !common.contains(k)));
            }
            if !common.is_empty() {
                common = in_their_order(&common);
                let before = std::mem::replace(&mut shape.types, common.clone());
                wait_for_types(shape, &before, other, &common, copies);
                return;
            }
        }
    }
    shape.implied = implied && (untold || shape.implied);
    shape.bounded = shape.implied && bounded;
    add_types(shape, types);
}

/// Keeps the types that `shape` had before it was narrowed to `common`, `mine`, and those of
/// `other`, which holds beside it: where one of the two refers to definitions, their values have
/// any of the types of the other, if no `type` there gives them, which is not known here, and are
/// not those that it lists.
fn wait_for_types(
    shape: &mut Shape,
    mine: &[JsonType],
    other: &Shape,
    common: &[JsonType],
    copies: &mut Copies,
) {
    let refers = |s: &Shape| !s.references.is_empty();
    let lists = |s: &Shape| refers(s) && s.enumeration.is_some();
    let mut said = Shape::default();
    if refers(shape) {
        said.types.extend(&other.types);
    }
    if refers(other) {
        said.types.extend(mine);
    }
    let more = said.types.iter().any(|t| !common.contains(t));
    if more || lists(shape) || lists(other) {
        said.types = in_their_order(&said.types);
        add_condition(shape, said, copies);
    }
}

/// Adds `types` to those that the values of `shape` may have. A list of the values, beside
/// definitions whose values it does not list, is none of all the values when a type is added.
fn add_types(shape: &mut Shape, types: &[JsonType]) {
    let before = shape.types.len();
    shape.types.extend(types);
    shape.types = in_their_order(&shape.types);
    if before > 0 && shape.types.len() > before {
        shape.enumeration = None;
        shape.enumeration_inferred = false;
    }
}

/// Says beside `shape` that its values may be arrays of which it is not told what the items are: the
/// definitions that it refers to may say nothing of them, beside those whose items it tells
/// ([`Shape::elsewhere`]).
fn add_arrays(shape: &mut Shape, copies: &mut Copies) {
    let mut items = shape.prefix_items.iter().chain(shape.items.as_deref());
    if items.any(|items| items.elsewhere) {
        let mut arrays = Shape::default();
        arrays.types.push(JsonType::Array);
        add_condition(shape, arrays, copies);
    }
}

/// Reads in `shape` that a keyword of it speaks of values of type `t`, as `properties` does of
/// objects, which tells what they are where nothing else does.
fn imply_type(shape: &mut Shape, t: JsonType, copies: &mut Copies) {
    // Most schemas have a `type` that says so already, and no more is said of them.
    if shape.types == [t] && shape.references.is_empty() {
        return drop_left_out(shape);
    }
    let mut told = Shape::default();
    told.types.push(t);
    told.implied = true;
    both_types(shape, &told, copies);
    drop_left_out(shape);
}

/// Drops what `shape` says of the values that are objects, or arrays, where its types leave them
/// out.
fn drop_left_out(shape: &mut Shape) {
    if shape.types.is_empty() || !shape.references.is_empty() {
        return;
    }
    if !shape.types.contains(&JsonType::Object) {
        shape.fields = IndexMap::new();
        shape.other_fields = None;
    }
    if !shape.types.contains(&JsonType::Array) {
        shape.items = None;
        shape.prefix_items = Vec::new();
    }
}

/// The types that `type` gives in the schema `map`, in their order.
fn own_types(map: &Map<String, JsonValue>) -> Vec<JsonType> {
    let names = match keyword_of(map, "type") {
        Some(JsonValue::Array(names)) => names.as_slice(),
        Some(name) => std::slice::from_ref(name),
        None => &[],
    };
    let types = names
        .iter()
        .filter_map(|name| JsonType::from_name(name.as_str()?));
    in_their_order(&types.collect::<Vec<_>>())
}

/// `types` in their order, each once.
fn in_their_order(types: &[JsonType]) -> Vec<JsonType> {
    use JsonType::{Array, Boolean, Integer, Null, Number, Object, String};
    let all = [Null, Boolean, Integer, Number, String, Array, Object];
    all.into_iter().filter(|t| types.contains(t)).collect()
}

/// The shape of a value of one of `branches` (`anyOf`, `oneOf`): it has the types of any
/// branch, a field required only where every branch requires it, the field and the items of
/// each branch read the same way, and the values of the enumerations only where every branch
/// has one. A branch that gives no type leaves the value unknown, but for one that lists its
/// values (`const`, `enum`), whose types are theirs, and one that only refers to definitions,
/// which adds them, as shapes the value may have besides those of the other branches
/// ([`Shape::references`]).
///
/// What a branch says is said of some of the values only, and another may say nothing of it: the
/// shape tells which fields those are ([`Shape::partial`]) and, of a value that is unknown, what
/// the branches say ([`Shape::conditions`]), so that a schema beside them is not narrowed by one.
fn either(branches: Vec<Shape>, copies: &mut Copies) -> Shape {
    if jlens_core::stack::exhausted() {
        return Shape::lost();
    }
    let mut out = jlens_core::stack::grow(|| either_inner(branches, copies));
    if of_some(&out) {
        own_all(&mut out);
    }
    out
}

fn either_inner(mut branches: Vec<Shape>, copies: &mut Copies) -> Shape {
    // What is said beside a branch of values that are not all its own is another branch.
    let others: Vec<Shape> = branches.iter_mut().flat_map(other_branches).collect();
    branches.extend(others);
    looked(branches.len());
    // A field that the objects of a branch do not have is what the others say, where one has it.
    if branches.iter().any(|branch| branch.absent) {
        branches.retain(|branch| !branch.absent);
        if branches.is_empty() {
            return absent();
        }
    }
    if branches.len() == 1 {
        return branches.pop().unwrap_or_default();
    }
    // A branch that gives no type leaves the value open, whatever the others say. Its references
    // too: beside no type, they would stand for the definitions alone (see `shape::members`).
    if branches.is_empty() || branches.iter().any(|b| b.lost || !is_told(b)) {
        let mut out = Shape::default();
        for mut branch in branches {
            if !shape_only_refers(&branch) {
                copies.repeated |= annotate(&mut out, &mut branch);
            }
            out.partial |= branch.partial;
            out.elsewhere |= branch.elsewhere;
            limit(&mut branch);
            add_condition(&mut out, branch, copies);
        }
        return out;
    }
    branches.iter_mut().for_each(settle_branch);
    if !branches.iter().any(shape_only_refers) {
        return either_of(branches, copies);
    }
    let no_arrays = branches.iter().any(|b| leaves_out(b, JsonType::Array));
    let (references, others): (Vec<Shape>, Vec<Shape>) =
        branches.into_iter().partition(shape_only_refers);
    // The bounds beside a reference are of its values alone.
    let fewest = references.iter().map(|b| b.min_items).min().flatten();
    let most: Option<Vec<u64>> = references.iter().map(|b| b.max_items).collect();
    let alone = others.is_empty();
    let mut out = match alone {
        true => Shape::default(),
        false => either_of(others, copies),
    };
    if alone {
        out.min_items = fewest;
        out.max_items = most.into_iter().flatten().max();
    }
    for mut branch in references {
        (branch.min_items, branch.max_items) = (None, None);
        merge(&mut out, branch, copies);
    }
    if no_arrays {
        any_length(&mut out);
    }
    beside_definitions(&mut out, copies);
    out
}

/// The shape of a field that the objects do not have ([`Shape::absent`]).
fn absent() -> Shape {
    let mut shape = Shape::default();
    shape.absent = true;
    shape
}

/// Leaves the arrays of `shape` of any length: some of them are those of a schema that says nothing
/// of arrays.
fn any_length(shape: &mut Shape) {
    (shape.min_items, shape.max_items) = (None, None);
    shape.min_items_inferred = false;
}

/// The shapes of the other fields of `shape`.
fn other_shapes(shape: &mut Shape) -> impl Iterator<Item = &mut Shape> {
    shape.other_fields.iter_mut().flat_map(|other| {
        let patterns = other.patterns.iter_mut().map(|(_, shape)| shape);
        patterns.chain(other.rest.as_deref_mut())
    })
}

/// Leaves the object `shape` as open to other fields as its schemas do together: one that closes it
/// to them, or to all but those of its patterns, does not close the objects of another, which
/// `limited` tells of: [`limit`], or [`limit_beside`] where they are those of definitions alone.
fn leave_open(shape: &mut Shape, limited: fn(&mut Shape), copies: &mut Copies) {
    if let Some(other) = shape.other_fields.take_if(|other| other.rest.is_none()) {
        let mut said = object_of(*other);
        limited(&mut said);
        add_condition(shape, said, copies);
    }
}

/// Marks what `shape` says of what is inside its values as said of some of them only: the others
/// have the shape of a definition instead, and what that says is not known here ([`settle`]).
fn beside_definitions(shape: &mut Shape, copies: &mut Copies) {
    leave_open(shape, limit_beside, copies);
    let mut any = shape.min_items.is_some() || shape.max_items.is_some();
    let mut mark = |inside: &mut Shape| {
        limit_beside(inside);
        any = true;
    };
    shape
        .fields
        .values_mut()
        .for_each(|field| mark(&mut field.shape));
    shape.items.as_deref_mut().into_iter().for_each(&mut mark);
    shape.prefix_items.iter_mut().for_each(&mut mark);
    other_shapes(shape).for_each(&mut mark);
    copies.unsettled |= any;
}

/// Whether `shape` only refers to definitions: it says nothing of a value but that it has the
/// shape of one of them ([`Shape::references`]).
fn shape_only_refers(shape: &Shape) -> bool {
    shape.types.is_empty() && shape.enumeration.is_none() && !shape.references.is_empty()
}

/// Whether some of the values of `shape`, a branch, may be of type `t` without a word of it, as it
/// only tells of the values of other types.
fn leaves_out(shape: &Shape, t: JsonType) -> bool {
    is_open(shape) && !shape.types.contains(&t)
}

/// Whether `shape`, a branch, says nothing of the fields it does not list: it neither closes the
/// object to them, nor leaves all its fields unknown. One of which something waits
/// ([`Shape::conditions`]) may list others.
fn lists_alone(shape: &Shape) -> bool {
    leaves_out(shape, JsonType::Object)
        || (!shape.fields.is_empty() && shape.other_fields.is_none())
        || (shape.is_object() && waits_for_fields(shape))
}

/// [`either`], for branches that all tell what the value is, none by definitions alone.
fn either_of(mut branches: Vec<Shape>, copies: &mut Copies) -> Shape {
    if branches.len() == 1 {
        return branches.pop().unwrap_or_default();
    }
    // The values listed, where every branch lists them, a branch of `null` alone listing one: of
    // all the branches, which may be many of one value each, and then each once.
    let mut values: Option<Vec<JsonValue>> = Some(Vec::new());
    let mut listed = false;
    let mut values_inferred = false;
    // The items of the branches that are arrays, whether one of these says nothing of its items,
    // and whether another branch says nothing of arrays.
    let mut items: Vec<Shape> = Vec::new();
    let mut unknown_items = false;
    let no_arrays = branches.iter().any(|b| leaves_out(b, JsonType::Array));
    let some_others = branches.iter().any(lists_alone);
    let refers = branches.iter().any(|b| !b.references.is_empty());
    let mut positions = positions_of_either(&mut branches, copies);
    let fields = fields_of_either(&mut branches, copies);
    let others = others_of_either(&mut branches, copies);
    let mut out = Shape::default();
    for mut branch in branches {
        match (&mut values, branch.enumeration.take()) {
            (Some(all), Some(mut values)) => {
                listed = true;
                values_inferred |= branch.enumeration_inferred;
                all.append(&mut values);
            }
            (Some(all), None) if branch.types == [JsonType::Null] => all.push(JsonValue::Null),
            _ => values = None,
        }
        // The fields and the items are read as alternatives, so their shapes are taken: `merge`
        // reads the rest, and a field left with no shape still tells it that the object lists
        // the field.
        let arrays = tells_arrays(&branch);
        let mut tuple = std::mem::take(&mut branch.prefix_items);
        let known = knows_items(&branch);
        let branch_items = branch.items.take();
        if arrays {
            items.extend(branch_items.map(|items| *items));
            if !known {
                unknown_items = true;
                items.extend(tuple.drain(positions.len().min(tuple.len())..));
            }
        }
        merge(&mut out, branch, copies);
    }
    out.other_fields = others;
    for (name, (shape, required)) in fields {
        if let Some(field) = out.fields.get_mut(&name) {
            field.shape = shape;
            if !required && field.presence >= 1.0 {
                // One of the branches requires it, and another does not.
                field.presence = 0.0;
            }
            field.required = required;
        }
    }
    if some_others {
        other_shapes(&mut out).for_each(limit);
        leave_open(&mut out, limit, copies);
    }
    if unknown_items {
        let mut unknown = Shape::default();
        for mut items in items {
            limit(&mut items);
            add_condition(&mut unknown, items, copies);
        }
        limit(&mut unknown);
        out.items = (unknown.lost || unknown.conditions.is_some()).then(|| Box::new(unknown));
    } else if !items.is_empty() {
        out.items = Some(Box::new(either(items, copies)));
    }
    if no_arrays {
        let items = out.items.as_deref_mut();
        positions.iter_mut().chain(items).for_each(limit);
        any_length(&mut out);
    }
    out.prefix_items = positions;
    copies.unsettled |= some_others | no_arrays;
    if let Some(mut values) = values.filter(|_| listed) {
        keep_first(&mut values);
        out.enumeration = Some(values);
        out.enumeration_inferred = values_inferred;
    }
    if refers {
        beside_definitions(&mut out, copies);
    }
    out
}

/// The fields that `branches` list, for an object that has the shape of one of them or another:
/// the shape of each, which is that of one branch or another ([`either`]), and whether every one
/// requires it. The shape is partial where a branch neither lists the field nor says what its
/// other fields are. The shapes are taken from the branches, which list the fields still.
fn fields_of_either(
    branches: &mut [Shape],
    copies: &mut Copies,
) -> IndexMap<String, (Shape, bool)> {
    let count = branches.len();
    // Of each field, its shape in the branches that list it, whether all of them require it, and
    // how many of them say nothing of those they do not list.
    let mut listed: IndexMap<String, (Vec<Shape>, bool, usize)> = IndexMap::new();
    let mut alone = 0;
    for branch in branches.iter_mut() {
        let lists_alone = usize::from(lists_alone(branch));
        alone += lists_alone;
        for (name, field) in &mut branch.fields {
            let entry = listed.entry(name.clone());
            // Most are listed by one branch: a list that grows makes room for four at first, 2 KB.
            let first = || (Vec::with_capacity(1), true, 0);
            let (shapes, required, saying) = entry.or_insert_with(first);
            shapes.push(std::mem::take(&mut field.shape));
            *required &= field.required;
            *saying += lists_alone;
        }
    }
    let names: Vec<&str> = listed.keys().map(String::as_str).collect();
    let given = given_to_fields(&names, branches, copies);
    (listed.into_iter().zip(given))
        .map(|((name, (mut shapes, required, saying)), given)| {
            let required = required && shapes.len() == count;
            // Copied for one field at a time: what they take is given back before the next.
            shapes.reserve_exact(given.len());
            shapes.extend(given.into_iter().rev().cloned());
            let mut shape = either(shapes, copies);
            if saying < alone {
                limit(&mut shape);
            }
            (name, (shape, required))
        })
        .collect()
}

/// The fields that `branches` do not list, for an object that has the shape of one of them or
/// another ([`either_others`]); `None` where they say nothing of their fields. They are taken from
/// the branches.
fn others_of_either(branches: &mut [Shape], copies: &mut Copies) -> Option<Box<OtherFields>> {
    let silent = |s: &Shape| s.fields.is_empty() && s.other_fields.is_none();
    if branches.iter().all(silent) {
        return None;
    }
    // An object of which nothing is told may have any field, beside one that tells of its own.
    let others = branches.iter_mut().filter_map(|branch| {
        let others = branch.other_fields.take();
        let any = others.is_none() && branch.is_object() && branch.fields.is_empty();
        others
            .map(|others| *others)
            .or_else(|| any.then(any_fields))
    });
    let others: Vec<OtherFields> = others.collect();
    (!others.is_empty()).then(|| Box::new(either_others(others, copies)))
}

/// The other fields of an object that has those of one of `all` or another: it may have a field
/// that any of them may have, with the shape that one gives or another ([`either`]), and one that
/// says nothing of it leaves it unknown. A pattern takes the rest of those that do not have it
/// too, copied within the load's budget: past it, the object may have any field, of which nothing
/// is known.
///
/// What many say of one pattern, or of the rest, is joined at once: joined one by one, each would
/// be joined with what all those before it say.
fn either_others(mut all: Vec<OtherFields>, copies: &mut Copies) -> OtherFields {
    if all.len() < 2 {
        return all.pop().unwrap_or_default();
    }
    if all.iter().any(are_lost) {
        return lost_fields();
    }
    let join = |mut shapes: Vec<Shape>, copies: &mut Copies| match shapes.len() {
        0 | 1 => shapes.pop(),
        _ => Some(either(shapes, copies)),
    };
    // The shapes of each pattern, each with which of `all` gives it.
    let mut patterns: IndexMap<String, Vec<(usize, Shape)>> = IndexMap::new();
    for (at, other) in all.iter_mut().enumerate() {
        for (pattern, shape) in other.patterns.drain(..) {
            patterns.entry(pattern).or_default().push((at, shape));
        }
    }
    // Those whose rest says something, and those whose rest says nothing, by what it is said of
    // ([`Shape::partial`], [`Shape::elsewhere`]): what is told of the value later goes by that.
    let mut rests: Vec<Option<Box<Shape>>> = all.into_iter().map(|other| other.rest).collect();
    let (mut telling, mut open) = (Vec::new(), <[Vec<usize>; 4]>::default());
    for (at, rest) in rests.iter().enumerate() {
        match rest {
            Some(rest) if rest.says_nothing() => {
                open[usize::from(rest.partial) + 2 * usize::from(rest.elsewhere)].push(at);
            }
            Some(_) => telling.push(at),
            None => {}
        }
    }
    let after = |list: &[usize], at: usize| list.partition_point(|other| *other <= at);
    // The rest of those before the first that has the pattern, which no other pattern asks for
    // apart: they come in the order of the first that has each.
    let (mut before, mut joined) = (None::<Shape>, 0);
    let mut out = OtherFields::default();
    for (pattern, shapes) in patterns {
        let first = shapes[0].0;
        let new = rests[joined..first].iter_mut().filter_map(Option::take);
        before = join(
            before.into_iter().chain(new.map(|rest| *rest)).collect(),
            copies,
        );
        joined = first;
        let own: Vec<usize> = shapes.iter().map(|(at, _)| *at).collect();
        let is_own = |at: &usize| own.binary_search(at).is_ok();
        let telling = telling[after(&telling, first)..].iter();
        let telling = telling.filter(|at| !is_own(at)).filter_map(|at| {
            let rest = rests[*at].as_deref()?;
            Some((*at, rest))
        });
        // In the order of `all`, which both lists are in.
        let mut shapes = shapes.into_iter().map(|(_, shape)| shape);
        let mut of_all = Vec::with_capacity(own.len());
        for (at, rest) in before.iter().map(|rest| (0, rest)).chain(telling) {
            let taken = own.len() - shapes.len();
            let sooner = own.partition_point(|own| *own < at) - taken;
            of_all.extend(shapes.by_ref().take(sooner));
            let Some(rest) = copies.copy(rest) else {
                return lost_fields();
            };
            of_all.push(rest);
        }
        of_all.extend(shapes);
        // One that says nothing says what many of them do.
        for (of, open) in open.iter().enumerate() {
            if open[after(open, first)..].iter().any(|at| !is_own(at)) {
                let mut nothing = Shape::default();
                (nothing.partial, nothing.elsewhere) = (of & 1 != 0, of & 2 != 0);
                of_all.push(nothing);
            }
        }
        let shape = join(of_all, copies).unwrap_or_default();
        out.patterns.push((pattern, shape));
    }
    let new = rests.into_iter().flatten().map(|rest| *rest);
    out.rest = join(before.into_iter().chain(new).collect(), copies).map(Box::new);
    out
}

/// The shapes that `branches` give to each of the fields `names`, all those that any of them
/// lists: a field one lists may be one of another's other fields ([`Shape::other_field`]). One
/// that lists it, that is no object or that is closed to it gives none. Those of the last branch
/// come first, and the budget has room for a copy of each: past it, nothing is known of the
/// fields that a branch does not list, whatever another says ([`Shape::lost`]).
///
/// A shape of which nothing is known says of a field what many of them do, so a field takes the
/// first alone, that of the last branch that gives it one. Each branch may say nothing of any
/// field it does not list: they are asked together for as many fields as they list, not each for
/// every field.
fn given_to_fields<'b>(
    names: &[&str],
    branches: &'b [Shape],
    copies: &mut Copies,
) -> Vec<Vec<&'b Shape>> {
    let mut given: Vec<Vec<&Shape>> = vec![Vec::new(); names.len()];
    // For a shape that says nothing and for one that is lost: whether each field has taken it,
    // and, by their indices, the fields that had not when a branch last gave them one.
    let mut taken = [&*UNKNOWN, &*LOST].map(|shape| {
        let left: Vec<usize> = (0..names.len()).collect();
        (shape, vec![false; names.len()], left)
    });
    let mut tested = Tested::new(names);
    for branch in branches.iter().rev() {
        if !branch.is_object() || branch.fields.len() == names.len() {
            continue;
        }
        // What its patterns give, and what it gives to the fields that no pattern matches.
        let (mut matching, rest) = match branch.other_fields.as_deref() {
            Some(other) => match tested.by(&other.patterns, copies) {
                Some(matching) => (matching, other.rest.as_deref()),
                None => (IndexMap::new(), Some(&*LOST)),
            },
            None => (
                IndexMap::new(),
                branch.fields.is_empty().then_some(&*UNKNOWN),
            ),
        };
        let unlisted = |at: &usize| !branch.fields.contains_key(names[*at]);
        matching.retain(|at, _| unlisted(at));
        let unmatched = |at: &usize| unlisted(at) && !matching.contains_key(at);
        let count = names.len() - branch.fields.len() - matching.len();
        let mut shapes: Vec<(usize, &Shape)> = Vec::new();
        // The shape given, or the one that stands for it where it needs no copy.
        let mut known = |shape: &'b Shape, count: usize| match shape {
            shape if shape.says_nothing() => Err(0),
            shape if shape.lost || !copies.room_for(shape, count) => Err(1),
            shape => Ok(shape),
        };
        match rest.map(|rest| known(rest, count)) {
            None => {}
            Some(Ok(rest)) => {
                shapes.extend((0..names.len()).filter(unmatched).map(|at| (at, rest)));
            }
            Some(Err(which)) => {
                let (shape, taken, left) = &mut taken[which];
                left.retain(|at| !taken[*at]);
                let left = left.iter().copied().filter(unmatched);
                shapes.extend(left.map(|at| (at, *shape)));
            }
        }
        for (at, shape) in matching {
            shapes.push((at, known(shape, 1).unwrap_or_else(|which| taken[which].0)));
        }
        for (at, shape) in shapes {
            let which = taken.iter().position(|(one, ..)| std::ptr::eq(*one, shape));
            let before =
                which.is_some_and(|which| std::mem::replace(&mut taken[which].1[at], true));
            if !before {
                given[at].push(shape);
            }
        }
    }
    given
}

/// The names of fields, tested against the patterns of the objects that may have them: a
/// pattern that many objects have (`^x-`) is tested once.
struct Tested<'n> {
    names: &'n [&'n str],
    /// For each pattern, the names it matches or may match, by their indices, and whether it is
    /// known to.
    matching: HashMap<&'n str, Vec<(usize, bool)>>,
}

impl<'n> Tested<'n> {
    fn new(names: &'n [&'n str]) -> Self {
        Tested {
            names,
            matching: HashMap::new(),
        }
    }

    /// The shapes that `patterns`, those of an object, give to the names they match, by their
    /// indices ([`Shape::other_field`]); `None` where the tests pass the load's budget.
    fn by<'s: 'n>(
        &mut self,
        patterns: &'s [(String, Shape)],
        copies: &mut Copies,
    ) -> Option<IndexMap<usize, &'s Shape>> {
        let mut found: IndexMap<usize, &Shape> = IndexMap::new();
        for (pattern, shape) in patterns {
            if !self.matching.contains_key(pattern.as_str()) {
                let compiled = copies.compile(pattern)?;
                let mut matching = Vec::new();
                for (at, name) in self.names.iter().enumerate() {
                    let matches = copies.test(&compiled, name)?;
                    if matches != Some(false) {
                        matching.push((at, matches.is_some()));
                    }
                }
                self.matching.insert(pattern, matching);
            }
            let matching = &self.matching[pattern.as_str()];
            if !copies.spend(matching.len() as u64 * STEPS_PER_TEST) {
                return None;
            }
            for &(at, told) in matching {
                let known = told && !found.contains_key(&at);
                found.insert(at, if known { shape } else { &LOST });
            }
        }
        Some(found)
    }
}

/// Whether something is told of the items of all the arrays that `shape` is, not of some alone.
/// Items that may be anything, as `true` says and what is written back of those of which only some
/// are told ([`Shape::some_values`]), are as those of which nothing is said.
fn knows_items(shape: &Shape) -> bool {
    (shape.items.as_deref()).is_some_and(|items| items.lost || is_told(items))
}

/// Whether some of the values of `shape`, a branch, are arrays by its own types, or by a definition
/// that it refers to, of whose items it says something.
fn tells_arrays(shape: &Shape) -> bool {
    shape.types.contains(&JsonType::Array)
        || !shape.references.is_empty() && (shape.items.is_some() || !shape.prefix_items.is_empty())
}

/// The positions of an array that has the shape of one of `branches` or another
/// ([`Shape::prefix_items`]), of those that may be arrays: each position that every one of them
/// gives, by its tuple or else by a copy of the shape of all its items, up to the first that
/// one of them does not give: the items say what is known of those after it. One that the budget
/// has no copy for is lost, the last. One whose tuple is closed before a position has no item
/// there, and gives nothing. The positions given are taken from the branches.
fn positions_of_either(branches: &mut [Shape], copies: &mut Copies) -> Vec<Shape> {
    let mut arrays: Vec<&mut Shape> = (branches.iter_mut()).filter(|b| tells_arrays(b)).collect();
    let length = arrays.iter().map(|a| a.prefix_items.len()).max();
    let mut out = Vec::new();
    for index in 0..length.unwrap_or(0) {
        // An array whose tuple is closed before a position gives nothing there, nor after it.
        arrays.retain(|a| a.max_items.is_none_or(|m| (index as u64) < m));
        let given = |a: &Shape| index < a.prefix_items.len() || knows_items(a);
        if arrays.is_empty() || !arrays.iter().all(|a| given(a)) {
            break;
        }
        let mut alternatives = Vec::with_capacity(arrays.len());
        for array in &mut arrays {
            let position = match array.prefix_items.get_mut(index) {
                Some(position) => Some(std::mem::take(position)),
                None => (array.items.as_deref()).and_then(|i| copies.copy(i)),
            };
            let Some(position) = position else {
                out.push(Shape::lost());
                return out;
            };
            alternatives.push(position);
        }
        out.push(either(alternatives, copies));
    }
    out
}

/// The shape of every item of an array whose first items have the shapes of `positions`, and
/// the others that of `rest` (`None`: there are none). An item is at one position or another,
/// as a value of `anyOf` has one branch or another ([`either`]): where the items are tuples
/// themselves, a position of theirs is known only where every one of them gives it. The
/// positions are copied, within the load's budget: nothing is known of an item past it.
fn tuple_items(positions: &[Shape], rest: Option<Shape>, copies: &mut Copies) -> Shape {
    let mut alternatives: Vec<Shape> = positions.iter().map_while(|p| copies.copy(p)).collect();
    if alternatives.len() < positions.len() {
        alternatives.push(Shape::lost());
    }
    alternatives.extend(rest);
    either(alternatives, copies)
}

/// Merges into `shape` the items and the positions of `other`, which hold beside its own: those of
/// an array of both shapes.
fn both_items(shape: &mut Shape, other: &mut Shape, copies: &mut Copies) {
    leave_items(shape, other, copies);
    leave_items(other, shape, copies);
    let none = |s: &Shape| s.items.is_none() && s.prefix_items.is_empty();
    if none(shape) || none(other) {
        if none(shape) {
            shape.items = other.items.take();
            shape.prefix_items = std::mem::take(&mut other.prefix_items);
        }
        return;
    }
    let mut firsts = first_items(shape, other, copies);
    firsts.extend(first_items(other, shape, copies));
    // The items of each hold at the positions the other gives past its own: `allOf` of a tuple and
    // of `items` has a first item of both. Each position takes them before the positions merge.
    let (mine, theirs) = (shape.prefix_items.len(), other.prefix_items.len());
    let within = (other.items.as_deref())
        .is_none_or(|items| items_from(theirs, &mut shape.prefix_items, items, copies))
        && (shape.items.as_deref())
            .is_none_or(|items| items_from(mine, &mut other.prefix_items, items, copies));
    if !within {
        return lose_items(shape);
    }
    match (&mut shape.items, other.items.take()) {
        (Some(a), Some(b)) => merge_all(a, *b, copies),
        (slot @ None, Some(b)) => *slot = Some(b),
        _ => {}
    }
    // A position both have is merged, and one that only one has is kept.
    let positions = std::mem::take(&mut other.prefix_items);
    for (index, position) in positions.into_iter().enumerate() {
        match shape.prefix_items.get_mut(index) {
            Some(existing) => merge_all(existing, position, copies),
            None => shape.prefix_items.push(position),
        }
    }
    if let Some(items) = &mut shape.items {
        for first in firsts {
            add_condition(items, first, copies);
        }
    }
}

/// Leaves the items of `other` unknown where it only says what those of some of the arrays are and
/// `shape`, which holds beside it, is an array that says nothing of its items.
fn leave_items(shape: &Shape, other: &mut Shape, copies: &mut Copies) {
    if shape.types.contains(&JsonType::Array) && shape.items.is_none() {
        doubt_items(other, copies);
    }
}

/// Whether some of the values of `shape` are arrays, and it says nothing of items that `other`,
/// which holds beside it, tells of.
fn leaves_items(shape: &Shape, other: &Shape) -> bool {
    let more = other.prefix_items.len() > shape.prefix_items.len();
    let arrays = shape.types.contains(&JsonType::Array) && shape.items.is_none();
    arrays && (more || other.items.is_some())
}

/// The positions of `tuple`, an array that says nothing of the items after them, where `other`,
/// which holds beside it, says what every item is: some of the items are what a position says too.
fn first_items(tuple: &Shape, other: &Shape, copies: &mut Copies) -> Vec<Shape> {
    if knows_items(tuple) || !knows_items(other) {
        return Vec::new();
    }
    let said = tuple.prefix_items.iter().filter(|p| !p.says_nothing());
    let mut firsts: Vec<Shape> = said.map(|p| copies.copy_beside(p)).collect();
    firsts.iter_mut().for_each(limit);
    firsts
}

/// Merges `items`, which hold for every item of an array, into its `positions` from the one at
/// `first` on, by a copy for each: `false` past the load's budget.
fn items_from(first: usize, positions: &mut [Shape], items: &Shape, copies: &mut Copies) -> bool {
    let nothing = items.says_nothing();
    if nothing && !copies.walk(positions.len().saturating_sub(first)) {
        return false;
    }
    for position in positions.iter_mut().skip(first) {
        if !nothing {
            let Some(items) = copies.copy(items) else {
                return false;
            };
            merge_all(position, items, copies);
        } else if of_some(position) {
            doubt(position, copies);
        }
    }
    true
}

/// Narrows the values `shape` lists to those that `values` lists too, which hold beside them
/// (a branch of `allOf`, an `enum` beside a `const`), whatever the order: a value is one that
/// both list. The list is declared where either is ([`Shape::enumeration_inferred`]).
fn narrow_enumeration(shape: &mut Shape, values: Vec<JsonValue>, inferred: bool) {
    match &mut shape.enumeration {
        Some(mine) => {
            let theirs = Values::of(&values);
            mine.retain(|value| theirs.contains(value));
            shape.enumeration_inferred &= inferred;
        }
        None => {
            shape.enumeration = Some(values);
            shape.enumeration_inferred = inferred;
        }
    }
}

/// Drops the values that `shape` lists where it refers to definitions too, and has a type that
/// none of them is of: they are those of some of its values.
fn drop_partial_list(shape: &mut Shape) {
    let Some(values) = shape
        .enumeration
        .as_ref()
        .filter(|_| !shape.references.is_empty())
    else {
        return;
    };
    let listed = |t: &JsonType| {
        values
            .iter()
            .any(|v| one_number(value_type(v)) == one_number(*t))
    };
    if !shape.types.iter().all(listed) {
        shape.enumeration = None;
        shape.enumeration_inferred = false;
    }
}

/// `t`, an integer being a number.
fn one_number(t: JsonType) -> JsonType {
    match t {
        JsonType::Integer => JsonType::Number,
        t => t,
    }
}

/// The type that `enum` and `const` give `value`: a number is a `number`, whole or not.
fn value_type(value: &JsonValue) -> JsonType {
    match value {
        JsonValue::Null => JsonType::Null,
        JsonValue::Bool(_) => JsonType::Boolean,
        JsonValue::Number(_) => JsonType::Number,
        JsonValue::String(_) => JsonType::String,
        JsonValue::Array(_) => JsonType::Array,
        JsonValue::Object(_) => JsonType::Object,
    }
}

/// How two shapes merged hold of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// Both hold, as the branches of `allOf` do: a field either requires is required.
    Both,
    /// One or the other holds, as the branches of `anyOf` and the positions of a tuple do: a
    /// field is required only where both require it.
    Either,
}

/// Merges `other` into `shape`, a shape that holds or `other` does (union of types and
/// fields).
fn merge(shape: &mut Shape, other: Shape, copies: &mut Copies) {
    merge_as(shape, other, Holds::Either, copies);
}

/// Merges `other` into `shape`, a shape that holds as well as `other` does: a branch of
/// `allOf`, the target of a `$ref` beside the rest of its schema. As [`merge`], but a field
/// either requires is required.
fn merge_all(shape: &mut Shape, other: Shape, copies: &mut Copies) {
    merge_as(shape, other, Holds::Both, copies);
}

fn merge_as(shape: &mut Shape, other: Shape, holds: Holds, copies: &mut Copies) {
    if jlens_core::stack::exhausted() {
        return;
    }
    jlens_core::stack::grow(|| merge_as_inner(shape, other, holds, copies));
}

fn merge_as_inner(shape: &mut Shape, mut other: Shape, holds: Holds, copies: &mut Copies) {
    // A shape drops the shapes inside it without recursion, so its parts are taken, not moved.
    use std::mem::take;
    if holds == Holds::Both && (shape.absent || other.absent) {
        *shape = absent();
        return;
    }
    if holds == Holds::Both && (of_some(shape) || of_some(&other)) {
        // One says what some of the values are, which narrows nothing of what the other says of
        // them all.
        if !of_some(&other) {
            std::mem::swap(shape, &mut other);
            swap_annotations(shape, &mut other);
        }
        copies.repeated |= annotate(shape, &mut other);
        shape.hidden |= other.hidden;
        limit(&mut other);
        return add_condition(shape, other, copies);
    }
    shape.partial |= other.partial;
    shape.elsewhere |= other.elsewhere;
    if other.lost {
        lose(shape);
    }
    if shape.lost {
        copies.repeated |= annotate(shape, &mut other);
        return;
    }
    if let Some(conditions) = other.conditions.take() {
        add_all(shape, conditions.said, holds == Holds::Either);
    }
    // An object of either shape may have a field either may have. Of both, one that says
    // nothing of its fields leaves them to the other, as either does where neither says a thing.
    let silent = |s: &Shape| s.fields.is_empty() && s.other_fields.is_none();
    let either = holds == Holds::Either && !(silent(shape) && silent(&other));
    let open = |s: &mut Shape| -> Option<Box<OtherFields>> {
        match s.other_fields.take() {
            None if either && s.is_object() && s.fields.is_empty() => Some(Box::new(any_fields())),
            others => others,
        }
    };
    if holds == Holds::Both {
        others_in_both(shape, &other, copies);
        others_in_both(&mut other, shape, copies);
    }
    let (mine, theirs) = (open(shape), open(&mut other));
    shape.other_fields = match (mine, theirs) {
        (Some(mut a), Some(b)) => {
            if holds == Holds::Both {
                keep_rest(shape, !other.references.is_empty(), &a, &b, copies);
                if shape.lost {
                    copies.repeated |= annotate(shape, &mut other);
                    return;
                }
            }
            union_others(&mut a, *b, holds, copies);
            Some(a)
        }
        (a, b) => a.or(b),
    };
    let arrays = shape.types.contains(&JsonType::Array);
    let other_arrays = other.types.contains(&JsonType::Array);
    let numbers =
        |s: &Shape| (s.types.iter()).any(|t| matches!(t, JsonType::Number | JsonType::Integer));
    let (numeric, other_numeric) = (numbers(shape), numbers(&other));
    // What each says of the values it lists, before the types merge: `null` alone lists one,
    // and a shape that only refers to definitions leaves its values to them.
    let null_alone = |s: &Shape| s.enumeration.is_none() && s.types == [JsonType::Null];
    let (my_null, their_null) = (null_alone(shape), null_alone(&other));
    let (i_refer, they_refer) = (shape_only_refers(shape), shape_only_refers(&other));
    // Beside definitions, the values listed are not all that a value may be.
    let refers = |s: &Shape| !s.references.is_empty();
    let (mine_listed, theirs_listed) = (!refers(shape), !refers(&other));
    match holds {
        Holds::Both => {
            let silent = leaves_items(shape, &other) || leaves_items(&other, shape);
            both_items(shape, &mut other, copies);
            if silent {
                add_arrays(shape, copies);
            }
            both_types(shape, &other, copies);
        }
        Holds::Either => {
            shape.types.extend(&other.types);
            shape.types = in_their_order(&shape.types);
            let bounded = |s: &Shape| !s.implied || s.bounded;
            let bounded = bounded(shape) && bounded(&other);
            shape.implied |= other.implied;
            shape.bounded = shape.implied && bounded;
        }
    }
    let own = shape.references.len();
    copies.repeated |= own > FEW_LISTED;
    let has = |shape: &Shape, name: &String| {
        looked(own);
        shape.references[..own].contains(name)
    };
    for name in take(&mut other.references) {
        if own > FEW_LISTED || !has(shape, &name) {
            shape.references.push(name);
        }
    }
    if shape.fields.is_empty() {
        shape.fields = take(&mut other.fields);
    }
    for (name, field) in take(&mut other.fields) {
        match shape.fields.get_mut(&name) {
            Some(existing) => {
                match holds {
                    Holds::Both => existing.required |= field.required,
                    Holds::Either => existing.required &= field.required,
                }
                if holds == Holds::Both && existing.required {
                    existing.presence = 1.0;
                }
                merge_as(&mut existing.shape, field.shape, holds, copies);
            }
            None => {
                shape.fields.insert(name, field);
            }
        }
    }
    if holds == Holds::Both {
        // An array of both shapes: the more items either asks for, inferred only where no
        // declared bound is as high.
        match (shape.min_items, other.min_items) {
            (_, None) => {}
            (Some(a), Some(b)) if a > b => {}
            (Some(a), Some(b)) if a == b => shape.min_items_inferred &= other.min_items_inferred,
            (_, theirs) => {
                shape.min_items = theirs;
                shape.min_items_inferred = other.min_items_inferred;
            }
        }
    } else if !arrays {
        // An array of either shape: the fewer items, and only if both say.
        shape.min_items = other.min_items;
        shape.min_items_inferred = other.min_items_inferred;
    } else if other_arrays {
        shape.min_items = shape.min_items.zip(other.min_items).map(|(a, b)| a.min(b));
        shape.min_items_inferred &= shape.min_items.is_some();
        shape.min_items_inferred |= other.min_items_inferred && shape.min_items.is_some();
    }
    // A number of both shapes is within both bounds; of either, within the wider ones, and
    // only if both say.
    let bounds = |a: Option<f64>, b: Option<f64>, pick: fn(f64, f64) -> f64| match (a, b) {
        (Some(a), Some(b)) => Some(pick(a, b)),
        _ => None,
    };
    if holds == Holds::Both {
        let (minimum, maximum) = (
            shape.minimum.or(other.minimum),
            shape.maximum.or(other.maximum),
        );
        shape.minimum = bounds(shape.minimum, other.minimum, f64::max).or(minimum);
        shape.maximum = bounds(shape.maximum, other.maximum, f64::min).or(maximum);
        shape.hidden |= other.hidden;
    } else if !numeric {
        shape.minimum = other.minimum;
        shape.maximum = other.maximum;
    } else if other_numeric {
        shape.minimum = bounds(shape.minimum, other.minimum, f64::min);
        shape.maximum = bounds(shape.maximum, other.maximum, f64::max);
    }
    // Of both, the fewest that either allows; of either, the most, and only if both say.
    shape.max_items = match holds {
        Holds::Both => match (shape.max_items, other.max_items) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        },
        Holds::Either if !arrays => other.max_items,
        Holds::Either if other_arrays => {
            shape.max_items.zip(other.max_items).map(|(a, b)| a.max(b))
        }
        Holds::Either => shape.max_items,
    };
    // A value of both shapes is one that both list, whichever comes first. A value of either
    // is one that either lists, and only if both list theirs, as [`either_of`] reads branches.
    let theirs = other.enumeration.take();
    match (holds, shape.enumeration.as_mut(), theirs) {
        (Holds::Both, Some(_), Some(_)) if mine_listed && !theirs_listed => {}
        (Holds::Both, _, Some(values)) => {
            if theirs_listed && !mine_listed {
                shape.enumeration = None;
            }
            narrow_enumeration(shape, values, other.enumeration_inferred);
            if !theirs_listed {
                drop_partial_list(shape);
            }
        }
        (Holds::Both, _, None) | (Holds::Either, None, None) => {}
        (Holds::Either, Some(mine), Some(values)) => {
            unite(mine, values);
            shape.enumeration_inferred |= other.enumeration_inferred;
        }
        (Holds::Either, Some(_), None) if they_refer => {}
        (Holds::Either, Some(mine), None) if their_null => {
            if !mine.contains(&JsonValue::Null) {
                mine.push(JsonValue::Null);
            }
        }
        (Holds::Either, None, Some(mut values)) if i_refer || my_null => {
            if my_null && !values.contains(&JsonValue::Null) {
                values.insert(0, JsonValue::Null);
            }
            shape.enumeration = Some(values);
            shape.enumeration_inferred = other.enumeration_inferred;
        }
        (Holds::Either, _, _) => {
            shape.enumeration = None;
            shape.enumeration_inferred = false;
        }
    }
    copies.repeated |= annotate(shape, &mut other);
    drop_left_out(shape);
}

/// Says of the fields that `shape` lists and `other`, which holds beside it, does not what the
/// other fields of `other` do ([`say_others`]).
fn others_in_both(shape: &mut Shape, other: &Shape, copies: &mut Copies) {
    if shape.other_fields.as_deref().is_some_and(are_lost) {
        return;
    }
    if let Some(others) = other
        .other_fields
        .as_deref()
        .filter(|other| !is_closed(other))
    {
        if !copies.walk(shape.fields.len()) {
            return lose_fields(shape);
        }
        let speaks = |name: &str, _: &Shape| !other.fields.contains_key(name);
        say_others(&mut shape.fields, 0, &speaks, others, false, copies);
    }
}

/// How many a list of a shape has, the definitions that it refers to or its examples, from which
/// on what another schema adds to it is not looked for among them: each of thousands of branches
/// would be looked for among those of all the others. The load drops what is there twice once it
/// has read the schema ([`drop_repeats`]).
const FEW_LISTED: usize = 64;

/// Leaves each once in the long lists of `root` and of the shapes inside it.
fn drop_repeats(root: &mut Shape) {
    let mut pending = vec![root];
    while let Some(shape) = pending.pop() {
        if shape.references.len() > FEW_LISTED {
            let names: IndexSet<String> = shape.references.drain(..).collect();
            shape.references = names.into_iter().collect();
        }
        if shape.examples.len() > FEW_LISTED {
            keep_first(&mut shape.examples);
        }
        let (inside, of_some) = shape.inside_mut();
        pending.extend(inside.chain(of_some));
    }
}

/// Gives to `shape` the annotations of `other`, which another schema of its values has, where it
/// has none of its own: what says what the values are for, not what they may be. Tells whether an
/// example may be there twice ([`Copies::repeated`]).
fn annotate(shape: &mut Shape, other: &mut Shape) -> bool {
    let mut examples = std::mem::take(&mut other.examples);
    let repeated = shape.examples.len() > FEW_LISTED && !examples.is_empty();
    match repeated {
        true => shape.examples.append(&mut examples),
        false => unite(&mut shape.examples, examples),
    }
    for (keyword, value) in other.extensions.drain(..) {
        shape.extensions.entry(keyword).or_insert(value);
    }
    let texts = |s: &mut Shape| {
        let (domain, format) = (s.domain.take(), s.format.take());
        [domain, format, s.description.take(), s.label.take()]
    };
    let ([domain, format, description, label], theirs) = (texts(shape), texts(other));
    let [their_domain, their_format, their_description, their_label] = theirs;
    shape.domain = domain.or(their_domain);
    shape.format = format.or(their_format);
    shape.description = description.or(their_description);
    shape.label = label.or(their_label);
    repeated
}

/// Swaps the annotations of the two ([`annotate`]).
fn swap_annotations(shape: &mut Shape, other: &mut Shape) {
    use std::mem::swap;
    swap(&mut shape.examples, &mut other.examples);
    swap(&mut shape.extensions, &mut other.extensions);
    swap(&mut shape.domain, &mut other.domain);
    swap(&mut shape.format, &mut other.format);
    swap(&mut shape.description, &mut other.description);
    swap(&mut shape.label, &mut other.label);
}

/// Adds the other fields of `other` to those of `shape`: an object may have a field either may
/// have. Where one or the other holds (`holds`), [`either_others`]; where both hold, a field has
/// both shapes, a pattern of one takes the other's rest too, where that has one, and an object
/// that one closes to other fields is closed. The rest a pattern takes is copied, within the
/// load's budget: past it, the object may have any field, of which nothing is known.
fn union_others(shape: &mut OtherFields, other: OtherFields, holds: Holds, copies: &mut Copies) {
    if holds == Holds::Either {
        *shape = either_others(vec![std::mem::take(shape), other], copies);
        return;
    }
    if are_lost(shape) || are_lost(&other) {
        *shape = lost_fields();
        return;
    }
    // Joins the rest of one to each pattern of the other that is not one of its own too (`both`);
    // `false` past the budget.
    type Patterns = [(String, Shape)];
    let join_rest =
        |patterns: &mut Patterns, rest: Option<&Shape>, both: &[bool], copies: &mut Copies| {
            rest.is_none_or(|rest| {
                let alone = patterns.iter_mut().zip(both).filter(|(_, both)| !**both);
                alone.map(|((_, p), _)| p).all(|p| {
                    let rest = copies.copy(rest).map(|rest| merge_all(p, rest, copies));
                    rest.is_some()
                })
            })
        };
    let (mut patterns, mut theirs) = (std::mem::take(&mut shape.patterns), other.patterns);
    // Where each of theirs is among mine.
    let mut mine_in_both = vec![false; patterns.len()];
    let places: Vec<Option<usize>> = {
        let mine = patterns.iter().enumerate();
        let mine: HashMap<&str, usize> = mine.map(|(at, (p, _))| (p.as_str(), at)).collect();
        let places = theirs.iter().map(|(p, _)| mine.get(p.as_str()).copied());
        places.collect()
    };
    (places.iter().flatten()).for_each(|at| mine_in_both[*at] = true);
    let theirs_in_both: Vec<bool> = places.iter().map(Option::is_some).collect();
    let within = join_rest(&mut patterns, other.rest.as_deref(), &mine_in_both, copies)
        && join_rest(&mut theirs, shape.rest.as_deref(), &theirs_in_both, copies);
    if !within {
        *shape = lost_fields();
        return;
    }
    for ((pattern, p), at) in theirs.into_iter().zip(places) {
        match at {
            Some(at) => merge_all(&mut patterns[at].1, p, copies),
            None => patterns.push((pattern, p)),
        }
    }
    shape.patterns = patterns;
    shape.rest = shape.rest.take().zip(other.rest).map(|(mut a, b)| {
        merge_all(&mut a, *b, copies);
        a
    });
}

impl Shape {
    /// A copy without inference bookkeeping, as produced by a JSON Schema round trip.
    pub fn without_state(&self) -> Shape {
        jlens_core::stack::grow(|| self.without_state_inner())
    }

    fn without_state_inner(&self) -> Shape {
        let mut copy = Shape {
            types: self.types.clone(),
            fields: IndexMap::with_capacity(self.fields.len()),
            items: self.items.as_ref().map(|i| Box::new(i.without_state())),
            prefix_items: self.prefix_items.iter().map(Shape::without_state).collect(),
            minimum: self.minimum,
            maximum: self.maximum,
            format: self.format.clone(),
            enumeration: self.enumeration.as_deref().map(value_copies),
            enumeration_inferred: self.enumeration_inferred,
            min_items: self.min_items,
            min_items_inferred: self.min_items_inferred,
            max_items: self.max_items,
            extensions: keyword_copies(&self.extensions),
            domain: self.domain.clone(),
            examples: value_copies(&self.examples),
            description: self.description.clone(),
            label: self.label.clone(),
            hidden: self.hidden,
            references: self.references.clone(),
            other_fields: self.other_fields.as_ref().map(|other| {
                Box::new(OtherFields {
                    patterns: (other.patterns.iter())
                        .map(|(pattern, p)| (pattern.clone(), p.without_state()))
                        .collect(),
                    rest: (other.rest.as_ref()).map(|rest| Box::new(rest.without_state())),
                })
            }),
            some_values: self.some_values.iter().map(Shape::without_state).collect(),
            count: 0,
            objects: 0,
            strings: 0,
            seen: false,
            scalars: 0,
            distinct: None,
            common_format: None,
            implied: false,
            bounded: false,
            partial: false,
            elsewhere: false,
            lost: false,
            absent: false,
            conditions: None,
        };
        for (k, f) in &self.fields {
            copy.fields.insert(
                k.clone(),
                Field {
                    shape: f.shape.without_state(),
                    required: f.required,
                    presence: f.presence,
                },
            );
        }
        copy
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn round_trips_through_json_schema() {
        let mut schema = Schema::infer(&[
            json!({"id": 1, "kind": "a", "tags": ["x"], "owner": {"name": "Ann"}, "at": "2024-01-01"}),
            json!({"id": 2.5, "kind": "a", "tags": [], "at": "2024-02-01"}),
            json!({"id": 3, "kind": "b", "tags": ["y", "y"], "owner": null, "at": "2024-03-01"}),
        ]);
        schema.root.fields["kind"].shape.description = Some("Kind of thing".into());
        schema.root.fields["owner"].shape.fields["name"]
            .shape
            .domain = Some("people".into());
        let doc = schema.to_json_schema();
        assert_eq!(doc["$schema"], DIALECT);
        assert_eq!(doc["required"], json!(["id", "kind", "tags", "at"]));
        assert_eq!(
            doc["properties"]["owner"]["x-jlens-presence"],
            json!(2.0 / 3.0)
        );
        // `kind` was seen as `a` and `b`: its enumeration is a guess, and stays one.
        assert_eq!(doc["properties"]["kind"]["x-jlens-enum-inferred"], true);
        assert_eq!(
            doc["properties"]["owner"]["properties"]["name"]["x-jlens-domain"],
            "people"
        );
        let back = Schema::from_json_schema(&doc).unwrap();
        assert_eq!(back.root, schema.root.without_state());
        assert!(back.root.fields["kind"].shape.enumeration_inferred);
        assert_eq!(back.samples, 3);
    }

    #[test]
    fn imports_refs_and_combinators() {
        let doc = json!({
            "$defs": {"item": {"type": "object", "properties": {"sku": {"type": "string"}}}},
            "type": "object",
            "properties": {
                "items": {"type": "array", "items": {"$ref": "#/$defs/item"}},
                "status": {"anyOf": [{"const": "open"}, {"type": "null"}]}
            }
        });
        let schema = Schema::from_json_schema(&doc).unwrap();
        assert!(schema.shape_at("items[].sku").is_some());
        // A `const` gives the type of its value, and `null` alone is one value.
        let status = schema.shape_at("status").unwrap();
        assert_eq!(status.types, [JsonType::Null, JsonType::String]);
        assert_eq!(
            status.enumeration,
            Some(vec![json!("open"), JsonValue::Null])
        );
        assert!(!status.enumeration_inferred);
    }

    #[test]
    fn any_of_and_one_of_are_one_branch_or_another() {
        let object = |fields: JsonValue, required: JsonValue| json!({"type": "object", "properties": fields, "required": required});
        let a = object(
            json!({"id": {"type": "number"}, "a": {"type": "string"}}),
            json!(["id", "a"]),
        );
        let b = object(
            json!({"id": {"type": "string"}, "b": {"type": "string"}}),
            json!(["id", "b"]),
        );
        for key in ["anyOf", "oneOf"] {
            let schema = Schema::from_json_schema(&json!({key: [a, b]})).unwrap();
            let fields = &schema.root.fields;
            // Required by both branches, of the types of either.
            assert!(fields["id"].required, "{key}");
            assert_eq!(
                fields["id"].shape.types,
                [JsonType::Number, JsonType::String]
            );
            // Required by one branch only: a value of the other lacks it.
            assert!(!fields["a"].required && !fields["b"].required, "{key}");
            assert_eq!(fields["a"].presence, 0.0);
        }
        // `allOf` stays as it was: a field one branch requires is always there.
        let schema = Schema::from_json_schema(&json!({"allOf": [a, b]})).unwrap();
        assert!(schema.root.fields["a"].required && schema.root.fields["b"].required);

        // A branch that gives no type leaves the type unknown, even beside a `$ref` branch.
        let types = |doc: JsonValue| Schema::from_json_schema(&doc).unwrap().root.types.clone();
        assert_eq!(types(json!({"anyOf": [{"type": "string"}, {}]})), []);
        assert_eq!(types(json!({"oneOf": [{"type": "string"}, true]})), []);
        assert_eq!(
            types(json!({"anyOf": [{"type": "string"}, {"minLength": 1}]})),
            []
        );
        // But not the types given beside it, which every value has.
        assert_eq!(
            types(json!({"type": "string", "anyOf": [{"minLength": 1}, {"maxLength": 0}]})),
            [JsonType::String]
        );
        // A branch `false` holds for no value.
        assert_eq!(
            types(json!({"anyOf": [{"type": "string"}, false]})),
            [JsonType::String]
        );
        // The fields and items of the other branches are unknown too: kept with no type, they
        // were written back as `properties` and `items`, read as an object and an array
        // (0.39 #31, the property `a_schema_of_references_never_hangs`).
        let fields = json!({"type": "object", "properties": {"a": {"type": "string"}}});
        let items = json!({"type": "array", "items": {"type": "string"}});
        for doc in [
            json!({"anyOf": [{}, fields]}),
            json!({"anyOf": [{"minLength": 1}, items]}),
            json!({"properties": {"z": {"anyOf": [{}, fields]}}}),
        ] {
            let schema = Schema::from_json_schema(&doc).unwrap();
            let again = Schema::from_json_schema(&schema.to_json_schema()).unwrap();
            assert_eq!(again, schema, "{doc}");
        }
        let root_of = |doc: JsonValue| Schema::from_json_schema(&doc).unwrap().root;
        let shape = root_of(json!({"anyOf": [{}, fields, items]}));
        assert!(shape.types.is_empty() && shape.fields.is_empty() && shape.items.is_none());
        // That it is one of these is told of some of the values.
        let some: Vec<_> = shape
            .some_values
            .iter()
            .map(|s| s.types.as_slice())
            .collect();
        assert_eq!(some, [[JsonType::Object], [JsonType::Array]]);
        // A `type` beside them still holds, and the object stays open: that it may have the field
        // is all that is known of it, but for what it is in some of them.
        let shape = root_of(json!({"type": "object", "anyOf": [{}, fields]}));
        assert_eq!(shape.types, [JsonType::Object]);
        let field = &shape.fields["a"].shape;
        assert!(field.is_alike(&Shape::default()));
        assert_eq!(field.some_values[0].types, [JsonType::String]);
        let others = shape.other_fields.as_deref().unwrap();
        assert!(others.rest.as_deref().unwrap().says_nothing());

        // Enumerations: the values of every branch, where each lists them.
        let at = |doc: JsonValue| Schema::from_json_schema(&doc).unwrap().root;
        let shape = at(json!({"oneOf": [{"const": "a"}, {"enum": ["b", "c"]}]}));
        assert_eq!(shape.types, [JsonType::String]);
        assert_eq!(
            shape.enumeration,
            Some(vec![json!("a"), json!("b"), json!("c")])
        );
        let shape = at(json!({"anyOf": [{"const": "a"}, {"type": "string"}]}));
        assert_eq!(
            (shape.types.clone(), shape.enumeration.clone()),
            (vec![JsonType::String], None)
        );

        // The fields and the items the branches share are read the same way.
        let shape = at(json!({"anyOf": [
            {"type": "object", "properties": {"k": {"const": "x"}}},
            {"type": "object", "properties": {"k": {"const": "y"}}}
        ]}));
        assert_eq!(
            shape.fields["k"].shape.enumeration,
            Some(vec![json!("x"), json!("y")])
        );
        let shape = at(json!({"anyOf": [
            {"type": "array", "items": object(json!({"p": {"type": "number"}}), json!(["p"]))},
            {"type": "array", "items": object(json!({"q": {"type": "number"}}), json!(["q"]))}
        ]}));
        let items = shape.items.as_deref().unwrap();
        assert!(!items.fields["p"].required && !items.fields["q"].required);
        // An array whose items a branch does not give has unknown items: numbers, in some of them.
        let shape = at(json!({"anyOf": [
            {"type": "array", "items": {"type": "number"}},
            {"type": "array"}
        ]}));
        assert!(shape.known_items().is_none());
        let some = &shape.items.as_deref().unwrap().some_values;
        assert_eq!(some.len(), 1);
        assert_eq!(some[0].types, [JsonType::Number]);
    }

    /// A branch of `anyOf`: an object that lists some of four fields and says one thing or
    /// another of the rest, an array, a string.
    fn branch() -> impl Strategy<Value = Shape> {
        let others = prop::sample::select(vec![
            json!({"type": "object"}),
            json!({"type": "object", "additionalProperties": false}),
            json!({"type": "object", "additionalProperties": true}),
            json!({"type": "object", "additionalProperties": {"type": "string"}}),
            json!({"type": "object", "additionalProperties": {"description": "any"}}),
            json!({"type": "object", "additionalProperties": {"properties": {"a": {}}}}),
            json!({
                "type": "object",
                "patternProperties": {"^x-": {"type": "number"}},
                "additionalProperties": false
            }),
            // Two that may match one name, one of which nothing is known.
            json!({
                "type": "object",
                "patternProperties": {"^x-": {}, "a$": {"type": "number"}},
                "additionalProperties": {"type": "string"}
            }),
            // No regular expression, which may match any name.
            json!({"type": "object", "patternProperties": {"(": {"type": "number"}}}),
            json!({"type": "array", "prefixItems": [{"type": "string"}, {}], "items": false}),
            json!({
                "type": "array",
                "prefixItems": [{"type": "string"}],
                "items": {"type": "number"}
            }),
            json!({"type": ["array", "null"], "items": {"type": "object"}}),
            json!({"type": "string"}),
        ]);
        let listed = prop::sample::subsequence(vec!["a", "b", "x-a", "x-b"], 0..=4);
        let types = prop::sample::select(vec!["string", "number", "object"]);
        (others, listed, types).prop_map(|(mut schema, listed, a_type)| {
            if schema["type"] == "object" && !listed.is_empty() {
                let fields = listed
                    .iter()
                    .map(|&n| (n.to_owned(), json!({"type": a_type})));
                schema["properties"] = JsonValue::Object(fields.collect());
            }
            Schema::from_json_schema(&schema).unwrap().root
        })
    }

    proptest! {
        /// What the branches of `anyOf` give to the fields that others list is what each gives
        /// when asked for each field ([`Shape::other_field`]), with one of the shapes that say
        /// nothing, the last, for all of them, and one of those that are lost: the field is the
        /// same (0.40 #72). Past the budget, a shape left out leaves one that is lost in its place.
        #[test]
        fn branches_give_the_fields_that_others_list(
            branches in prop::collection::vec(branch(), 2..7),
            budget in 0u64..60,
        ) {
            let names: IndexSet<&str> = (branches.iter().flat_map(|b| b.fields.keys()))
                .map(String::as_str)
                .collect();
            let names = Vec::from_iter(names);
            let whole = given_to_fields(&names, &branches, &mut Copies::unlimited());
            let mut copies = Copies::new(budget);
            let within = given_to_fields(&names, &branches, &mut copies);
            let either = |shapes: &[&Shape]| {
                let shapes = shapes.iter().map(|&s| s.clone()).collect();
                either(shapes, &mut Copies::unlimited())
            };
            for (at, name) in names.iter().enumerate() {
                let each: Vec<&Shape> =
                    branches.iter().filter_map(|b| b.other_field(name)).collect();
                let last = each.iter().rposition(|s| s.says_nothing());
                let last_lost = each.iter().rposition(|s| s.lost);
                let one: Vec<&Shape> = (each.iter().enumerate())
                    .filter(|(i, s)| {
                        !(s.says_nothing() || s.lost) || [last, last_lost].contains(&Some(*i))
                    })
                    .map(|(_, s)| *s)
                    .collect();
                let given: Vec<&Shape> = whole[at].iter().rev().copied().collect();
                prop_assert_eq!(&given, &one, "{}", name);
                prop_assert_eq!(either(&each), either(&one), "{}", name);

                let lost = |given: &[&Shape]| given.iter().filter(|s| s.lost).count();
                let known = |given: &[&Shape]| {
                    given.iter().filter(|s| !s.says_nothing()).count() - lost(given)
                };
                let left_out = known(&whole[at]) - known(&within[at]);
                let once = lost(&within[at]) == 1;
                prop_assert!(left_out == 0 || (copies.cut && once), "{}", name);
            }
            if !copies.cut {
                prop_assert_eq!(whole, within);
            }
        }

        /// A union that its budget leaves whole is the one read with none.
        #[test]
        fn a_union_within_its_budget_is_whole(
            branches in prop::collection::vec(branch(), 2..7),
            budget in 0u64..200,
        ) {
            let mut copies = Copies::new(budget);
            let within = either(branches.clone(), &mut copies);
            let whole = either(branches, &mut Copies::unlimited());
            prop_assert!(copies.cut || within == whole, "{:?}\n{:?}", within, whole);
        }
    }

    #[test]
    fn a_merge_of_either_lists_values_only_where_both_do() {
        let of = |types: Vec<JsonType>, references: Vec<String>| {
            let mut shape = Shape::default();
            shape.types = types;
            shape.references = references;
            shape
        };
        let listing = |values: &[JsonValue], inferred: bool| {
            let mut shape = of(vec![JsonType::String], vec![]);
            shape.enumeration = Some(values.to_vec());
            shape.enumeration_inferred = inferred;
            shape
        };
        let merged = |mut a: Shape, b: Shape| {
            merge(&mut a, b, &mut Copies::unlimited());
            (a.enumeration.clone(), a.enumeration_inferred)
        };
        let (a, b, c) = (json!("a"), json!("b"), json!("c"));
        // Both list theirs: the values of either, a guess where either is one.
        assert_eq!(
            merged(
                listing(&[a.clone(), b.clone()], false),
                listing(&[b.clone(), c.clone()], true)
            ),
            (Some(vec![a.clone(), b.clone(), c.clone()]), true)
        );
        // One that lists none allows any value of its type, on either side.
        let string = || of(vec![JsonType::String], vec![]);
        assert_eq!(
            merged(listing(std::slice::from_ref(&a), false), string()),
            (None, false)
        );
        assert_eq!(
            merged(string(), listing(std::slice::from_ref(&a), true)),
            (None, false)
        );
        // `null` alone is one value, as in `either_of`.
        let null = || of(vec![JsonType::Null], vec![]);
        assert_eq!(
            merged(listing(std::slice::from_ref(&a), false), null()),
            (Some(vec![a.clone(), JsonValue::Null]), false)
        );
        assert_eq!(
            merged(null(), listing(std::slice::from_ref(&a), true)),
            (Some(vec![JsonValue::Null, a.clone()]), true)
        );
        // A shape that only refers to definitions leaves its values to them.
        let refers = || of(vec![], vec!["#/$defs/x".into()]);
        assert_eq!(
            merged(listing(std::slice::from_ref(&a), false), refers()),
            (Some(vec![a.clone()]), false)
        );
        assert_eq!(
            merged(refers(), listing(std::slice::from_ref(&a), false)),
            (Some(vec![a.clone()]), false)
        );
        // Through a schema: a branch that refers to a recursive definition keeps the list of
        // the others; one copied in place lists no values of its type.
        let root = |x: JsonValue| {
            let doc =
                json!({"$defs": {"x": x}, "anyOf": [{"enum": ["a", "b"]}, {"$ref": "#/$defs/x"}]});
            Schema::from_json_schema(&doc).unwrap().root.clone()
        };
        let recursive = root(json!({"type": "array", "items": {"$ref": "#/$defs/x"}}));
        assert_eq!(recursive.references.len(), 1);
        assert_eq!(recursive.enumeration, Some(vec![a, b]));
        assert_eq!(root(json!({"type": "string"})).enumeration, None);
    }

    #[test]
    fn min_items_declared_and_inferred() {
        // `tags` was empty in a sample, `codes` never.
        let schema = Schema::infer(&[
            json!({"tags": [], "codes": ["a"]}),
            json!({"tags": ["x"], "codes": ["b", "c"]}),
        ]);
        let doc = schema.to_json_schema();
        assert_eq!(doc["properties"]["tags"].get("minItems"), None);
        assert_eq!(doc["properties"]["codes"]["minItems"], 1);
        assert_eq!(
            doc["properties"]["codes"]["x-jlens-min-items-inferred"],
            true
        );
        let back = Schema::from_json_schema(&doc).unwrap();
        assert_eq!(back.root, schema.root.without_state());

        // Declared, in a branch of `anyOf` too, it is not marked as inferred.
        let doc = json!({
            "type": "object",
            "properties": {
                "a": {"type": "array", "minItems": 2},
                "b": {"anyOf": [{"type": "array", "minItems": 1}, {"type": "array", "minItems": 3}]},
                "c": {"anyOf": [{"type": "array", "minItems": 1}, {"type": "array"}]}
            }
        });
        let schema = Schema::from_json_schema(&doc).unwrap();
        let a = schema.shape_at("a").unwrap();
        assert_eq!((a.min_items, a.min_items_inferred), (Some(2), false));
        assert_eq!(schema.shape_at("b").unwrap().min_items, Some(1));
        assert_eq!(schema.shape_at("c").unwrap().min_items, None);
    }

    #[test]
    fn what_a_reading_takes_weighs() {
        let long = "a".repeat(2560);
        let keywords = |n: usize| (0..n).map(|i| (format!("k{i}"), json!(0)));
        let cases = [
            (json!({"type": "object", "minimum": 1, "allOf": [true]}), 0),
            (json!({"description": long, "enum": [1, long]}), 23),
            (json!({"x-a": [1, 2], "x-b": "", "x-c": long}), 15),
            // A field that is not listed, and a name past those of the fields.
            (
                json!({"properties": {"a": {}, "b": true}, "required": ["a", "b"]}),
                0,
            ),
            (json!({"properties": {"a": {}}, "required": ["a", "b"]}), 1),
            (
                json!({"properties": {"a": {}}, "required": ["a", "a", "a"]}),
                2,
            ),
            (json!({"required": ["a", long]}), 12),
            // The fields that no pattern matches.
            (json!({"patternProperties": {"a": {}}}), 1),
            (
                json!({"patternProperties": {"a": {}}, "additionalProperties": false}),
                0,
            ),
            (json!({"patternProperties": {}}), 0),
            // The fields that conditions name.
            (json!({"dependentRequired": {"a": ["b", long]}}), 13),
            (json!({"dependentSchemas": {"a": {}, "b": true}}), 2),
            (json!({"dependencies": {"a": ["b"], "c": {}}}), 3),
            (
                json!({"if": {"properties": {"a": {}}, "not": {"required": ["b"]}}}),
                2,
            ),
            // What is only looked at.
            (json!({"type": vec!["string"; 640]}), 10),
            (json!({"if": {"allOf": vec![true; 80]}}), 0),
            (json!({"if": {"allOf": vec![json!({}); 79]}}), 10),
            (JsonValue::Object(keywords(640).collect()), 10),
        ];
        for (at, (schema, weight)) in cases.iter().enumerate() {
            assert_eq!(
                kept_weight(schema.as_object().unwrap()),
                *weight,
                "case {at}"
            );
        }
    }

    #[test]
    fn a_text_past_the_budget_has_its_two_ends() {
        let long = "k".repeat(300);
        let mut texts = Texts::default();
        texts.allow(0);
        assert_eq!(texts.most, LEAST_BUDGET * TEXT_PER_VALUE);
        texts.made = texts.most - 700;
        assert_eq!(texts.join(&[&long, "#", "/a"]), format!("{long}#/a"));
        assert_eq!(texts.join(&[&long, "#", "/b"]), format!("{long}#/b"));
        let cut = |first: &str, last: &str| format!("{first}…{last}");
        let ks = |n: usize| "k".repeat(n);
        assert_eq!(
            texts.join(&[&long, "#", "/c"]),
            cut(&ks(100), &format!("{}#/c", ks(97)))
        );
        // One that weighs no more than the value it is for is always whole.
        assert_eq!(
            texts.join(&[&ks(250), "#/dddd"]),
            format!("{}#/dddd", ks(250))
        );
        assert_eq!(texts.most - texts.made, 94);
        // A character is whole or left out, at the end of a part or inside one.
        let accents = "é".repeat(150);
        assert_eq!(
            ends(&["a", &accents]),
            cut(&format!("a{}", "é".repeat(49)), &"é".repeat(50))
        );
        assert_eq!(
            ends(&[&accents, "a"]),
            cut(&"é".repeat(50), &format!("{}a", "é".repeat(49)))
        );
    }

    #[test]
    fn a_budget_in_proportion_to_the_schema_up_to_a_ceiling() {
        for (values, budget) in [
            (0, 100_000),
            (6_250, 100_000),
            (10_000, 160_000),
            (25_000, 400_000),
            // The document once, and half a million values again.
            (50_000, 550_000),
            (2_000_000, 2_500_000),
            (u64::MAX, u64::MAX),
        ] {
            assert_eq!(load_budget(values), budget, "{values}");
        }
    }

    #[test]
    fn other_fields_of_an_object() {
        let doc = json!({
            "$schema": DIALECT,
            "type": "object",
            "properties": {
                "meta": {"type": "object"},
                "sealed": {"type": "object", "additionalProperties": false},
                "open": {
                    "type": "object",
                    "properties": {"a": {"type": "number"}},
                    "additionalProperties": true
                },
                "labels": {"type": "object", "patternProperties": {"^x-": {"type": "string"}}},
                "tagged": {
                    "type": "object",
                    "patternProperties": {"^x-": {"type": "string"}},
                    "additionalProperties": false
                },
                "totals": {"type": "object", "additionalProperties": {"type": "number"}}
            }
        });
        let schema = Schema::from_json_schema(&doc).unwrap();
        assert_eq!(schema.to_json_schema(), doc);
        let at = |path: &str| schema.shape_at(path).map(|s| s.types.clone());
        assert_eq!(at("meta.any"), Some(vec![]));
        assert_eq!(at("sealed.any"), None);
        assert_eq!(at("open.any"), Some(vec![]));
        assert_eq!(at("labels.x-a"), Some(vec![JsonType::String]));
        assert_eq!(at("labels.any"), Some(vec![]));
        assert_eq!(at("tagged.x-a"), Some(vec![JsonType::String]));
        assert_eq!(at("tagged.any"), None);
        assert_eq!(at("totals.usd"), Some(vec![JsonType::Number]));

        // A pattern that is not a regular expression may match any name.
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "patternProperties": {"(": {"type": "string"}},
            "additionalProperties": false
        }))
        .unwrap();
        assert_eq!(schema.root.other_field("a").unwrap().types, []);

        // An object that is a map of itself is a recursive schema.
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "additionalProperties": {"$ref": "#"}
        }))
        .unwrap();
        assert_eq!(schema.definitions.len(), 1);
        let name = schema.shape_at("a.b.name").unwrap();
        assert_eq!(name.types, [JsonType::String]);

        // A recursive target that a branch which may be anything leaves out of the union is
        // what some of the values are: written back, it is read again.
        let doc = json!({
            "type": "object",
            "properties": {"r": {"anyOf": [{}, {"$ref": "#/$defs/c"}]}},
            "$defs": {"c": {"type": "object", "properties": {"z": {"$ref": "#/$defs/c"}}}}
        });
        let schema = Schema::from_json_schema(&doc).unwrap();
        let recursive = &schema.root.fields["r"].shape;
        assert!(recursive.types.is_empty() && recursive.references.is_empty());
        assert_eq!(recursive.some_values[0].references, ["c"]);
        assert_eq!(schema.definitions.len(), 1);
        assert_eq!(
            Schema::from_json_schema(&schema.to_json_schema()).unwrap(),
            schema
        );

        // Branches: an object of either may have a field either may have.
        let schema = Schema::from_json_schema(&json!({"anyOf": [
            {"type": "object", "properties": {"a": {"type": "number"}}},
            {"type": "object", "additionalProperties": {"type": "string"}}
        ]}))
        .unwrap();
        assert_eq!(
            schema.root.other_field("b").unwrap().types,
            [JsonType::String]
        );
        let schema = Schema::from_json_schema(&json!({"anyOf": [
            {"type": "object", "properties": {"a": {"type": "number"}}},
            {"type": "null"}
        ]}))
        .unwrap();
        assert!(schema.root.other_field("b").is_none());
        let schema = Schema::from_json_schema(&json!({"anyOf": [
            {"type": "object", "additionalProperties": false},
            {"type": "null"}
        ]}))
        .unwrap();
        assert!(schema.root.other_field("b").is_none());
        // An inferred object never seen with a field has none known.
        let schema = Schema::infer(&[json!({"meta": {}})]);
        assert_eq!(schema.shape_at("meta.any").unwrap().types, []);
    }

    /// What [`SchemaLoader::load_asking`] was until 0.40 #61: the whole load again after each
    /// round of questions, whose report names the documents to ask for. Those of one round are
    /// asked for in the order of `questions`: of two documents that claim one URI, the first
    /// given counts.
    fn loading_again(
        uri: &str,
        document: &JsonValue,
        questions: &[(String, Option<String>)],
        mut give: impl FnMut(&str, Option<&str>) -> Option<JsonValue>,
    ) -> Result<(Schema, LoadReport), String> {
        let base = match document.get("$id").and_then(JsonValue::as_str) {
            Some(id) => resolve(uri, split_fragment(id).0),
            None => uri.to_owned(),
        };
        let mut given: Vec<(String, JsonValue)> = Vec::new();
        let mut asked: Vec<String> = Vec::new();
        loop {
            let (schema, report) = (given.iter())
                .fold(SchemaLoader::new(), |loader, (uri, document)| {
                    loader.document(uri, document)
                })
                .load_at(uri, document)?;
            let before = given.len();
            let mut documents = report.documents();
            documents.sort_by_key(|uri| questions.iter().position(|(asked, _)| asked == uri));
            for missing in documents {
                if asked.len() == ASKED || asked.iter().any(|uri| uri == missing) {
                    continue;
                }
                asked.push(missing.to_owned());
                let beside = !is_file(missing)
                    || (report.unresolved.iter())
                        .any(|u| u.document.as_deref() == Some(missing) && u.by_path);
                let relative = beside.then(|| relative(&base, missing)).flatten();
                if let Some(document) = give(missing, relative.as_deref()) {
                    given.push((missing.to_owned(), document));
                }
            }
            if given.len() == before {
                return Ok((schema, report));
            }
        }
    }

    /// The documents of [`asking_is_loading_again`], by the names their `$ref`s give them.
    const NAMES: [&str; 6] = [
        "main.json",
        "a.json",
        "sub/b.json",
        "c.json",
        "/etc/d.json",
        "e.json",
    ];

    /// A schema with `$ref`s to those documents, under every keyword that holds schemas, read
    /// or not, and names of its own (`$id`, `$anchor`), those of the documents among them.
    fn schemas() -> impl Strategy<Value = JsonValue> {
        let id = prop::sample::select(vec![
            "c.json",
            "e.json",
            "sub/x.json",
            "/etc/d.json",
            "file:///etc/anchor.json",
            "https://example.com/z.json",
            "#t",
        ]);
        let target = prop::sample::select(vec![
            "#",
            "#t",
            "#/$defs/k",
            "a.json",
            "a.json#t",
            "a.json#/$defs/k",
            "sub/b.json",
            "sub/b.json#t",
            "b.json",
            "../a.json",
            "c.json",
            "c.json#t",
            "c.json#/$defs/k",
            "/etc/d.json",
            "../../etc/d.json",
            "e.json#%74",
            "e.json#/$defs/none",
            "z.json",
            "anchor.json",
            "file:///work/s/a.json",
            "gone.json",
        ]);
        let leaf = prop_oneof![
            6 => target.prop_map(|target| json!({"$ref": target})),
            1 => Just(json!({"type": "string"})),
            1 => Just(json!({"$anchor": "t", "type": "number"})),
            1 => Just(json!(false)),
        ];
        leaf.prop_recursive(3, 12, 3, move |inner| {
            let keys = prop::sample::select(vec![
                "properties",
                "patternProperties",
                "dependentSchemas",
                "dependencies",
                "$defs",
                "additionalProperties",
                "unevaluatedProperties",
                "additionalItems",
                "unevaluatedItems",
                "contains",
                "if",
                "then",
                "else",
                "items",
                "not",
                "examples",
                "allOf",
                "anyOf",
                "oneOf",
                "prefixItems",
                "items[]",
                "type",
                "$dynamicRef",
            ]);
            let member = (keys, prop::collection::vec(inner.clone(), 1..3));
            let members = prop::collection::vec(member, 1..5);
            (members, prop::option::weighted(0.3, id.clone()), inner).prop_map(
                |(members, id, first)| {
                    let mut map = Map::new();
                    if let JsonValue::Object(first) = first {
                        map.extend(first);
                    }
                    for (key, schemas) in members {
                        let value = match key {
                            "properties" | "patternProperties" | "dependentSchemas"
                            | "dependencies" | "$defs" => ["k", "l"]
                                .into_iter()
                                .map(str::to_owned)
                                .zip(schemas)
                                .collect::<Map<_, _>>()
                                .into(),
                            "allOf" | "anyOf" | "oneOf" | "prefixItems" | "items[]"
                            | "examples" => schemas.into(),
                            // Not read, rarely: the schema then says nothing of its place.
                            "type" if schemas.len() == 2 => json!("text"),
                            "type" => json!("object"),
                            "$dynamicRef" if schemas.len() == 2 => json!("#t"),
                            "$dynamicRef" => continue,
                            _ => schemas.into_iter().next().unwrap_or_default(),
                        };
                        map.insert(key.trim_end_matches("[]").into(), value);
                    }
                    if let Some(id) = id {
                        map.insert("$id".into(), id.into());
                    }
                    map.into()
                },
            )
        })
    }

    /// A schema of five definitions whose places refer to one another at random: alone, beside
    /// keywords that hold for the target, and to places inside others.
    fn referring() -> impl Strategy<Value = JsonValue> {
        let inside = prop_oneof![
            4 => Just(String::new()),
            4 => (1..5_usize).prop_map(|depth| "/properties/a".repeat(depth)),
            2 => (1..4_usize).prop_map(|depth| "/allOf/0".repeat(depth)),
            1 => prop::sample::select(vec!["/properties/b", "/items", "/allOf/0/properties/a"])
                .prop_map(str::to_owned),
        ];
        let target = prop_oneof![
            8 => (0..5, inside).prop_map(|(d, inside)| format!("#/$defs/d{d}{inside}")),
            1 => Just("#".to_owned()),
            1 => Just("#/properties/a".to_owned()),
        ];
        let leaf = prop_oneof![
            4 => target.clone().prop_map(|target| json!({"$ref": target})),
            2 => target.clone().prop_map(|target| json!({"$ref": target, "required": ["a"]})),
            1 => Just(json!({"type": "string"})),
        ];
        let place = leaf.prop_recursive(4, 16, 3, move |inner| {
            let some = prop::collection::vec(inner.clone(), 1..4);
            (some, 0..9_u8, target.clone()).prop_map(|(some, form, target)| {
                let fields: Map<String, JsonValue> =
                    (["a", "b", "c"].into_iter().map(str::to_owned))
                        .zip(some.iter().cloned())
                        .collect();
                match form {
                    0..=2 => json!({"type": "object", "properties": fields}),
                    3 => json!({"$ref": target, "properties": fields}),
                    4 => json!({"allOf": some}),
                    5 => json!({"anyOf": some}),
                    6 => json!({"items": some[0]}),
                    7 => json!({"prefixItems": some, "items": false}),
                    _ => json!({"type": "object", "additionalProperties": some[0]}),
                }
            })
        });
        prop::collection::vec(place, 6).prop_map(|mut places| {
            let first = places.pop().unwrap_or_default();
            let definitions: Map<String, JsonValue> = places
                .into_iter()
                .enumerate()
                .map(|(i, place)| (format!("d{i}"), place))
                .collect();
            json!({"properties": {"a": first, "b": {"$ref": "#/$defs/d0"}}, "$defs": definitions})
        })
    }

    /// Areas that lead to one another at random, and the targets of `$ref`s with keywords beside
    /// them. The last is the document's; each other one is inside one after it, or in none.
    fn areas() -> impl Strategy<Value = (Vec<Area>, HashSet<usize>)> {
        let place = any::<prop::sample::Index>;
        let area = (
            1..12_u64,
            prop::option::of(place()),
            prop::collection::vec(place(), 0..3),
            prop::bool::weighted(0.3),
        );
        prop::collection::vec(area, 2..8).prop_map(|drawn| {
            let count = drawn.len();
            let mut areas: Vec<Area> = Vec::new();
            areas.resize_with(count, Area::default);
            let mut beside = HashSet::new();
            for (node, (own, around, refers, is_beside)) in drawn.into_iter().enumerate() {
                areas[node].own = own;
                areas[node].refers = refers.iter().map(|target| target.index(count)).collect();
                if let Some(around) = around
                    && node + 1 < count
                {
                    let around = node + 1 + around.index(count - node - 1);
                    areas[around].inside.push((node, Depth::default()));
                }
                if is_beside {
                    beside.insert(node);
                }
            }
            (areas, beside)
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2_000))]

        /// All that a load may read by its plan is within the budget: the document, each
        /// definition, one more reading of each target that may become one, and the copies.
        #[test]
        fn a_plan_is_within_its_budget((areas, beside) in areas(), share in 1..16_u64) {
            let root = areas.len() - 1;
            let values = areas.iter().map(|area| area.own).sum::<u64>();
            let places = areas.iter().map(|area| area.refers.len() + area.inside.len());
            // With room for one reference in each place, as the budget of any load has.
            let budget = share * places.sum::<usize>() as u64;
            let plan = Plan::new(&areas, &beside, root, values, budget);
            let read = (0..areas.len()).map(|node| {
                let times = if plan.kept[node] {
                    1
                } else {
                    u64::from(node == root) + u64::from(beside.contains(&node))
                };
                times * plan.sizes[node]
            });
            let (read, most) = (read.sum::<u64>(), values + budget);
            prop_assert!(read + plan.copies <= most, "{read} + {} of {most}", plan.copies);
        }

        /// Whatever its `$ref`s, a load reads no more than its schemas once and the budget again
        /// (0.40 #79). The documents weigh here what the load reads of them, so that nothing is
        /// left unused, and the budget has room for one reference in each place, as that of any
        /// load has.
        #[test]
        fn a_load_reads_no_more_than_its_budget(document in referring(), budget in 0..200_u64) {
            let loader = SchemaLoader::new();
            let mut index = loader.index("", &document);
            let importer = Importer::within(loader.index("", &document), &document, 0);
            let (values, places) = importer.areas;
            index.values = values;
            let budget = budget.max(places);
            let mut importer = Importer::within(index, &document, budget);
            if importer.read(&document).is_ok() {
                let read = importer.readings;
                prop_assert!(read <= values + budget, "{read} of {values} + {budget}");
            }
        }

        /// Within any budget a load meets the same `$ref`s to nothing, so it reads every schema
        /// that the whole one does, and all that its shapes refer to is a definition or one of
        /// those.
        #[test]
        fn a_small_budget_leaves_nothing_out(document in referring(), budget in 0..300_u64) {
            let loader = SchemaLoader::new();
            let index = loader.index("", &document);
            let few = Importer::within(index, &document, budget).read(&document);
            let (Ok((schema, few)), Ok((_, all))) = (few, loader.load(&document)) else {
                return Ok(());
            };
            let places = |report: &LoadReport| -> BTreeSet<String> {
                report.unresolved.iter().map(|u| u.place.clone()).collect()
            };
            prop_assert_eq!(places(&few), places(&all));
            let mut pending = vec![&schema.root];
            pending.extend(schema.definitions.values());
            while let Some(shape) = pending.pop() {
                for name in &shape.references {
                    let known = schema.definitions.contains_key(name)
                        || few.unresolved.iter().any(|u| u.uri == *name);
                    prop_assert!(known, "{name} is nowhere");
                }
                pending.extend(shape.fields.values().map(|f| &f.shape));
                pending.extend(shape.items.as_deref());
                pending.extend(&shape.prefix_items);
                pending.extend(shape.other_fields.iter().flat_map(|other| {
                    other.patterns.iter().map(|(_, p)| p).chain(other.rest.as_deref())
                }));
            }
        }

        /// A load that finds its documents before it reads any asks for those it asked for when
        /// it read the schema again after each answer, with the same paths, and gives the same
        /// schema and report (0.40 #61).
        #[test]
        fn asking_is_loading_again(
            documents in prop::collection::vec(schemas(), NAMES.len()),
            given in prop::collection::vec(prop::bool::weighted(0.8), NAMES.len()),
        ) {
            let base = "file:///work/s/main.json";
            let uris: Vec<String> = NAMES.iter().map(|name| resolve(base, name)).collect();
            let answer = |uri: &str| {
                let at = uris.iter().position(|u| u == uri).filter(|at| given[*at]);
                at.map(|at| documents[at].clone())
            };
            let mut asked = Vec::new();
            let loaded = SchemaLoader::new().load_asking(base, &documents[0], |uri, relative| {
                asked.push((uri.to_owned(), relative.map(str::to_owned)));
                Ok(answer(uri))
            });
            let mut again = Vec::new();
            let expected = loading_again(base, &documents[0], &asked, |uri, relative| {
                again.push((uri.to_owned(), relative.map(str::to_owned)));
                answer(uri)
            });
            prop_assert_eq!(&asked, &again);
            prop_assert_eq!(loaded, expected);
        }
    }
}
