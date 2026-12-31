//! What an expression uses of its schema.
//!
//! [`LanguageService::uses`] joins the fields an expression reads
//! ([`jlens_core::reads`], an upper bound) with what the schema says of each: an application
//! that stores the answer beside an expression can tell, when a new version of the schema
//! arrives, whether anything the expression uses changed.

mod places;
mod says;

use std::collections::BTreeMap;

use indexmap::IndexMap;
use jlens_core::reads::{Read, Reads};
use jlens_core::{Bindings, Expression, HostFunction};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::kept;
use crate::room::{Limits, Omitted, Room};
use crate::service::LanguageService;
use crate::shape::{JsonType, Schema, Summaries};
use places::{Place, Union, walk};
use says::Says;

/// What an expression uses of the schema of its input and of each variable, given by
/// [`LanguageService::uses`].
///
/// Each value read is a map from paths to what the schema says there ([`Use`]). In a path, `$` is
/// the value itself, `items[].type` the field `type` of the items of `items`, and a name that is
/// not a plain one is written between backquotes. Every value on the way to a field read has its
/// own path, and so do the items of an array.
///
/// What the schema describes without a name has a path too: `prices.*` for the fields that
/// `prices` does not list and may have ([`Shape::other_fields`](crate::Shape::other_fields)),
/// `headers./^x-/` for those whose name a pattern matches, both under a value read whole, and
/// `point[0]` for the item at a position of a tuple
/// ([`Shape::prefix_items`](crate::Shape::prefix_items)), beside `point[]`, its items at any.
/// [`Schema::shape_at`](crate::Schema::shape_at) reads the paths that have no pattern and no
/// position.
///
/// Its JSON form is `{"input": {path: Use}, "bindings": {name: {path: Use}}, "everyBinding":
/// true}`, without `input` when the expression does not read it and without `everyBinding`
/// when it is false, as that of [`Reads`]. Paths and names are written in order, so that two
/// equal answers have the same text.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Uses {
    /// What the expression uses of its input; `None` when it does not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<BTreeMap<String, Use>>,
    /// What it uses of each variable it reads, by name (without the `$`). The host functions
    /// declared to the service are left out, and so are the names that the expression binds
    /// itself wherever it reads them ([`Reads::locals`]), unless a variable is declared with
    /// that name.
    #[serde(default)]
    pub bindings: BTreeMap<String, BTreeMap<String, Use>>,
    /// Whether the expression may read any variable whole, as `$eval` can
    /// ([`Reads::every_binding`]): every variable declared with a schema is then in `bindings`,
    /// whole.
    #[serde(default, skip_serializing_if = "is_false")]
    pub every_binding: bool,
}

impl Uses {
    /// The answer of its JSON form, as an application keeps it beside an expression; the error
    /// says what is not in the form. Unlike the derived `Deserialize`, which takes an array for
    /// a struct's fields in order, it takes objects only.
    ///
    /// ```
    /// use jlens_schema::Uses;
    /// use serde_json::json;
    ///
    /// let kept = json!({"input": {"total": {"types": ["number"], "required": true}}});
    /// let uses = Uses::from_json(&kept).unwrap();
    /// assert_eq!(uses.input.unwrap()["total"].required, Some(true));
    /// assert!(Uses::from_json(&json!({"input": {"total": []}})).is_err());
    /// ```
    pub fn from_json(json: &JsonValue) -> Result<Uses, String> {
        fn paths(value: Option<&JsonValue>) -> bool {
            value
                .and_then(JsonValue::as_object)
                .is_none_or(|paths| paths.values().all(JsonValue::is_object))
        }
        let Some(members) = json.as_object() else {
            return Err("an answer must be an object".to_owned());
        };
        let bindings = members.get("bindings").and_then(JsonValue::as_object);
        if !paths(members.get("input"))
            || !bindings.is_none_or(|bindings| bindings.values().all(|value| paths(Some(value))))
        {
            return Err("what the schema says of a path must be an object".to_owned());
        }
        Uses::deserialize(json).map_err(|e| e.to_string())
    }
}

/// What the schema says of one value an expression reads (see [`Uses`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Use {
    /// The schema says nothing of this path: there is no schema for the value, or the field
    /// is not one of those it declares. Nothing else is set then, but `whole`, and `required`
    /// for a field that the object may have all the same.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unknown: bool,
    /// The expression reads the value whole (`*`, `**`, `$eval`, an operand, the result),
    /// not only some of its fields: every path the schema has under this one is listed too.
    #[serde(default, skip_serializing_if = "is_false")]
    pub whole: bool,
    /// The types the schema gives the value; none when it gives none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<JsonType>,
    /// The values the schema lists for it.
    #[serde(
        rename = "enum",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "kept::optional_values"
    )]
    pub enumeration: Option<Vec<JsonValue>>,
    /// The enumeration is closed: declared, not inferred from samples, and with no open
    /// domain, so that a value outside it is warned about (`W0206`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// The open domain of the value ([`Shape::domain`](crate::Shape::domain)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The string format of the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Whether the object that holds the field requires it: `false` for one that the schema
    /// does not name and the object may have
    /// ([`Shape::other_fields`](crate::Shape::other_fields)). `None` for a field that the object
    /// does not have (`W0201`), and for a path that is not a field: the value itself, the items of
    /// an array. A field is always there only when the fields on its way, which have their own
    /// paths, are required too, and the arrays among them always have an item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// The fewest items the array has ([`Shape::min_items`](crate::Shape::min_items)); `None` when
    /// it may be empty, or is not one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_items: Option<u64>,
    /// What is left out of this entry, as an answer that says at each path what a definition says
    /// once may be much larger than the schema ([`LanguageService::uses`]): the members, by their
    /// names in JSON (`enum`, `domain`, `format`), each with a digest of what it says. Two entries
    /// with the same digest say the same. At `$`, `paths` tells that not every path is listed, with a
    /// digest of the whole schema.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub omitted: BTreeMap<String, String>,
}

/// The path of a value itself: the input, or a variable.
pub(crate) const ROOT: &str = "$";

/// The name in [`Use::omitted`] of the paths not listed.
pub(crate) const PATHS: &str = "paths";

fn is_false(b: &bool) -> bool {
    !*b
}

impl Use {
    /// What the schema says of a value that may be anything, where it is `untyped`: a shape with no
    /// type, which accepts any value (`{}`), leaves the types unknown.
    fn of(says: &mut Says<'_>, untyped: bool, room: &mut Room) -> Use {
        let types = says.take_types();
        let mut omitted = Omitted::new();
        let enumeration = room.values("enum", &says.lists, says.is_alone(), &mut omitted);
        let domain = room.text("domain", says.domain, &mut omitted);
        let format = room.text("format", says.format, &mut omitted);
        Use {
            types: if untyped { Vec::new() } else { types },
            enumeration,
            closed: says.is_closed(),
            domain,
            format,
            min_items: says.min_items(),
            omitted,
            ..Use::default()
        }
    }
}

/// A field of a schema, or another value it describes, as [`Schema::fields`] lists it: what
/// completion and hover tell of it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListedField {
    /// The path, written as [`Uses`] writes it: `$` for the value itself, `items[]` for the
    /// items of `items`, a name that is not a plain one between backquotes.
    pub path: String,
    /// The types, as completion and hover give them (`array<object>`, `string | null`);
    /// `unknown` when the schema gives none.
    pub type_summary: String,
    /// What this tells is of some of the values only, and nothing tells what they all are
    /// ([`Shape::some_values`](crate::Shape::some_values)): the types, the enumeration and the rest
    /// are those that some of them have, or, under such a value, those of a field or of items that
    /// only some of them are known to have. One of the others may be anything, and no warning is
    /// given for it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub some_values: bool,
    /// The types the schema gives the value; none when it gives none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub types: Vec<JsonType>,
    /// Whether the object that holds the field requires it; `None` for a path that is not a
    /// field: the value itself, the items of an array.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    /// Its short display name (`title`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// What it means.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The values the schema lists for it.
    #[serde(
        rename = "enum",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "kept::optional_values"
    )]
    pub enumeration: Option<Vec<JsonValue>>,
    /// The enumeration is closed, as [`Use::closed`] tells.
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Its open domain ([`Shape::domain`](crate::Shape::domain)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Its string format.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Its own `x-` keywords, as written ([`Shape::extensions`](crate::Shape::extensions)): those
    /// of its place first, then those of the definitions it refers to.
    #[serde(
        default,
        skip_serializing_if = "IndexMap::is_empty",
        deserialize_with = "kept::keywords"
    )]
    pub extensions: IndexMap<String, JsonValue>,
    /// What is left out of this entry, as [`Use::omitted`] tells: `label`, `description` and
    /// `extensions` too, of which those of its place that are short are kept.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub omitted: BTreeMap<String, String>,
}

impl ListedField {
    fn of<'a>(
        path: String,
        place: &Place<'a>,
        summaries: &mut Summaries<'a>,
        room: &mut Room,
    ) -> ListedField {
        let (known, some) = (place.shapes.as_ref(), &place.some);
        // Beside what some of the values are, a shape that has no type tells nothing.
        let typed = !some.is_empty();
        let some_values = place.of_some || typed;
        let type_summary = match known {
            _ if typed => {
                let mut shapes = Vec::new();
                known.into_iter().for_each(|known| known.tell(&mut shapes));
                some.tell(&mut shapes);
                summaries.of(&shapes)
            }
            None => "unknown".to_owned(),
            // As the types: one written shape that may be anything makes the value so.
            Some(_) => summaries.of(&place.written),
        };
        let mut says = Says::default();
        place.written.iter().for_each(|s| says.name(s.shape));
        if let Some(known) = known {
            known.say(typed, &mut says);
            known.name(&mut says);
        }
        some.say(false, &mut says);
        some.name(&mut says);
        let untyped = !typed && known.is_some_and(Union::is_untyped);
        let mut told = Use::of(&mut says, untyped, room);
        let label = room.text("label", says.label, &mut told.omitted);
        let description = room.text("description", says.description, &mut told.omitted);
        let extensions = room.extensions(&says.keywords, &mut told.omitted);
        ListedField {
            path,
            type_summary,
            some_values,
            types: told.types,
            required: place.required,
            label,
            description,
            enumeration: told.enumeration,
            // Another value is of none of these.
            closed: told.closed && !some_values,
            domain: told.domain,
            format: told.format,
            extensions,
            omitted: told.omitted,
        }
    }
}

impl Schema {
    /// The fields of the schema, and the other values it describes, each with what completion
    /// and hover tell of it, in the order of their paths: what an application needs to build
    /// its own list of attributes, or to match the fields of two versions of a schema, without
    /// walking it. Overrides applied to the schema ([`Schema::apply_overrides`]) are in it; a
    /// hidden field ([`Shape::hidden`](crate::Shape::hidden)) and what is under it are left out.
    ///
    /// The paths are those of [`LanguageService::uses`] for an expression that reads the whole
    /// value, but those of what the schema describes without a name (`prices.*`, `point[0]`): `$`
    /// is the value itself, and a recursive schema is listed down to where it repeats, a thousand
    /// steps at most. Those of what only some of the values are known to have are listed too, and
    /// say so ([`ListedField::some_values`]), which no answer of [`LanguageService::uses`] has. The
    /// limits are those of its answers, and so is how an entry tells what it leaves out
    /// ([`ListedField::omitted`]).
    ///
    /// ```
    /// use jlens_schema::Schema;
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "required": ["status"],
    ///     "properties": {
    ///         "status": {
    ///             "title": "Status",
    ///             "type": "string",
    ///             "enum": ["open", "closed"],
    ///             "x-attribute-id": 17
    ///         },
    ///         "lines": {"type": "array", "items": {
    ///             "type": "object",
    ///             "properties": {"sku": {"type": "string", "x-jlens-domain": "products"}}
    ///         }},
    ///         "internal": {"type": "string", "x-jlens-hidden": true}
    ///     }
    /// }))
    /// .unwrap();
    /// let fields = schema.fields();
    /// let paths: Vec<&str> = fields.iter().map(|f| f.path.as_str()).collect();
    /// assert_eq!(paths, ["$", "lines", "lines[]", "lines[].sku", "status"]);
    /// assert_eq!(
    ///     serde_json::to_value(&fields[4]).unwrap(),
    ///     json!({
    ///         "path": "status",
    ///         "typeSummary": "string",
    ///         "types": ["string"],
    ///         "required": true,
    ///         "label": "Status",
    ///         "enum": ["open", "closed"],
    ///         "closed": true,
    ///         "extensions": {"x-attribute-id": 17}
    ///     })
    /// );
    /// assert_eq!(fields[3].domain.as_deref(), Some("products"));
    /// assert_eq!(fields[1].type_summary, "array<object>");
    /// ```
    pub fn fields(&self) -> Vec<ListedField> {
        let (listed, reading) = walk(Some(self), &Read::Whole, true);
        let (mut summaries, mut room) = (Summaries::default(), Room::within(Limits::now()));
        let mut fields: Vec<_> = (listed.into_iter())
            .map(|(path, (place, _))| ListedField::of(path, &place, &mut summaries, &mut room))
            .collect();
        // The first is `$`.
        if let (Some(root), Some(digest)) = (fields.first_mut(), reading.left_out()) {
            root.omitted.insert(PATHS.to_owned(), digest);
        }
        fields
    }
}

/// The paths `read` reaches in a value described by `schema`, each with what it says there. Put in
/// the map one by one, as the variables are: `collect` sorts a list first, whose code for each
/// kind of map makes the WebAssembly package more than 1 KiB larger, compressed.
fn collect(schema: Option<&Schema>, read: &Read) -> BTreeMap<String, Use> {
    let mut out = BTreeMap::new();
    let (listed, reading) = walk(schema, read, false);
    let mut room = Room::within(Limits::now());
    for (path, (place, whole)) in listed {
        let mut entry = match &place.shapes {
            Some(shapes) => {
                let mut says = Says::default();
                shapes.say(false, &mut says);
                Use::of(&mut says, shapes.is_untyped(), &mut room)
            }
            None => Use::default(),
        };
        entry.unknown = place.shapes.is_none();
        entry.whole = whole;
        entry.required = place.required;
        if path == ROOT
            && let Some(digest) = reading.left_out()
        {
            entry.omitted.insert(PATHS.to_owned(), digest);
        }
        out.insert(path, entry);
    }
    out
}

impl LanguageService {
    /// The fields of the schema of the service's input, as [`Schema::fields`] lists them;
    /// none without a schema.
    pub fn fields(&self) -> Vec<ListedField> {
        self.schema
            .as_deref()
            .map(Schema::fields)
            .unwrap_or_default()
    }

    /// What an expression uses of the schema of its input and of the variables declared to the
    /// service, from the fields it reads ([`Expression::reads`](jlens_core::Expression::reads),
    /// or `reads_with` when host functions are marked as not reading their context).
    ///
    /// The answer follows the analysis of the reads, which is an upper bound: the fields the
    /// expression names, those of a predicate included, and the whole value where the analysis
    /// cannot follow it (`*`, `**`, `$eval`, a value given to a host function), with every
    /// path the schema has under it. It does not depend on the rest of the schema: two schemas
    /// that give equal answers differ in nothing the expression uses, whose result has the same
    /// type with both, and the same warnings. Not told are the names that `W0201` suggests, which
    /// definition a place has where a recursive schema repeats, and whether the items that a path
    /// goes over without reading them (`rows.%.id`) are arrays themselves.
    ///
    /// A new version of this crate may tell more of one schema: answers are compared with answers
    /// of the same version.
    ///
    /// Under a value read whole, a recursive schema is listed down to where it repeats: what
    /// is under a definition is listed once, at the place nearest to the value read whole, and
    /// the path of another value of that definition is the last on its way. No path has more than
    /// a thousand steps under such a value, as no value nests more.
    ///
    /// Where the values of a recursive schema may be arrays of one another, each name that the
    /// expression reads doubles the paths: `a.b` is `a[].b`, `[].a.b` and `[].a[].b` too. Past
    /// tens of thousands of them, what is under a definition is listed once there too, at the
    /// place nearest to the input.
    ///
    /// An answer has an entry for each place, and a schema says once what many places have. What
    /// takes more than 256 bytes (an enumeration, a domain, a format) is told at the first entry that
    /// has it, and at the others while what they say again takes no more than 8 MiB, for the input and
    /// for each variable; past that it is left out, with a digest of it ([`Use::omitted`]). An answer
    /// holds up to 256 MiB for each of them, some 500,000 paths, or 16 times the bytes of the schema
    /// where that is more: past it the nearest paths are listed, and `$` says so.
    ///
    /// ```
    /// use jlens_core::Expression;
    /// use jlens_schema::{LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "required": ["items"],
    ///     "properties": {
    ///         "customer": {"type": "object", "properties": {"name": {"type": "string"}}},
    ///         "items": {"type": "array", "items": {
    ///             "type": "object",
    ///             "required": ["type"],
    ///             "properties": {
    ///                 "type": {"type": "string", "enum": ["book", "toy"]},
    ///                 "price": {"type": "number"}
    ///             }
    ///         }}
    ///     }
    /// }))
    /// .unwrap();
    /// let service = LanguageService::new(Some(schema));
    /// let expression = Expression::compile(r#"$sum(items[type = "book"].price)"#).unwrap();
    /// let uses = service.uses(&expression.reads());
    /// assert_eq!(
    ///     serde_json::to_value(&uses).unwrap(),
    ///     json!({
    ///         "input": {
    ///             "$": {"types": ["object"]},
    ///             "items": {"types": ["array"], "required": true},
    ///             "items[]": {"types": ["object"]},
    ///             "items[].price": {"whole": true, "types": ["number"], "required": false},
    ///             "items[].type": {
    ///                 "whole": true, "types": ["string"], "enum": ["book", "toy"],
    ///                 "closed": true, "required": true
    ///             }
    ///         },
    ///         "bindings": {}
    ///     })
    /// );
    /// ```
    pub fn uses(&self, reads: &Reads) -> Uses {
        let declared = |name: &str| self.variables.get(name).map(Option::as_deref);
        let mut bindings: BTreeMap<String, BTreeMap<String, Use>> = BTreeMap::new();
        for (name, read) in reads.bindings() {
            // A host function is not a value the schemas describe, nor is a variable of the
            // expression's own, a label of a path that may end before it (0.40 #76).
            let host = || self.functions.contains_key(name);
            if declared(name).is_some() || !reads.locals().contains(name) && !host() {
                bindings.insert(name.clone(), collect(declared(name).flatten(), read));
            }
        }
        // `$eval` may read any of them whole, one the expression reads in part too.
        if reads.every_binding() {
            for (name, schema) in &self.variables {
                let schema = schema.as_deref();
                if schema.is_some() || bindings.contains_key(name) {
                    bindings.insert(name.clone(), collect(schema, &Read::Whole));
                }
            }
        }
        Uses {
            input: reads
                .input()
                .map(|read| collect(self.schema.as_deref(), read)),
            bindings,
            every_binding: reads.every_binding(),
        }
    }

    /// What `expression` uses of the schemas of the service, as [`uses`](Self::uses) gives it
    /// for the fields the expression reads, with a call to a host function declared to the
    /// service ([`with_function`](Self::with_function)) taken as reading its arguments alone,
    /// and the context that a `-` of its signature may take.
    ///
    /// That is what the host functions of the WebAssembly, Python and Java packages do, which
    /// receive their arguments and nothing else, and in Rust those marked
    /// [`without_input`](HostFunction::without_input). When a declared function reads the
    /// context of its call ([`HostCall::input`](jlens_core::HostCall::input)), give the
    /// expression's own reads to [`uses`](Self::uses): there the call of a function reads its
    /// context whole, so `$describe(items[0])` uses the whole input, and here `items` alone.
    /// A function declared with a signature that is not one is taken that way too.
    ///
    /// ```
    /// use jlens_core::Expression;
    /// use jlens_schema::{FunctionDecl, LanguageService, Schema};
    /// use serde_json::json;
    ///
    /// let schema = Schema::from_json_schema(&json!({
    ///     "type": "object",
    ///     "properties": {
    ///         "items": {"type": "array", "items": {"type": "string"}},
    ///         "total": {"type": "number"}
    ///     }
    /// }))
    /// .unwrap();
    /// let service = LanguageService::new(Some(schema))
    ///     .with_function(FunctionDecl::new("describe", "Describes a value"));
    /// let expression = Expression::compile("$describe(items[0])").unwrap();
    /// let uses = service.uses_of(&expression);
    /// assert_eq!(
    ///     serde_json::to_value(&uses).unwrap(),
    ///     json!({
    ///         "input": {
    ///             "$": {"types": ["object"]},
    ///             "items": {"whole": true, "types": ["array"], "required": false},
    ///             "items[]": {"types": ["string"]}
    ///         },
    ///         "bindings": {}
    ///     })
    /// );
    /// // The reads alone take the call as reading the input whole.
    /// assert!(service.uses(&expression.reads()).input.unwrap().contains_key("total"));
    /// ```
    ///
    /// The functions declared to the service are taken for all those of the application, as
    /// [`Expression::reads_with`] takes those of its bindings: a variable that is none of them is a
    /// value wherever the expression puts it.
    pub fn uses_of(&self, expression: &Expression) -> Uses {
        self.uses(&expression.reads_with(&self.host_bindings()))
    }

    /// Bindings with a host function for each function declared to the service, marked as
    /// reading its arguments alone, for the analysis of what an expression reads.
    pub(crate) fn host_bindings(&self) -> Bindings {
        let mut bindings = Bindings::new();
        // A declared variable hides the function of its name.
        let functions = (self.functions.values()).filter(|f| !self.variables.contains_key(&f.name));
        for function in functions {
            let host = match &function.signature {
                Some(signature) => HostFunction::with_signature(signature, |_, _| Ok(None)),
                None => Ok(HostFunction::new(0, |_, _| Ok(None))),
            };
            // A signature that is not one tells nothing of the context: the call reads it.
            if let Ok(host) = host {
                bindings = bindings.function(function.name.clone(), host.without_input());
            }
        }
        bindings
    }
}

#[cfg(test)]
mod tests {
    use super::places::DEEPEST;
    use super::*;
    use crate::Schema;
    use crate::room::tests::within;
    use jlens_core::Expression;
    use serde_json::json;

    fn schema() -> Schema {
        Schema::from_json_schema(&json!({
            "type": "object",
            "required": ["customer"],
            "properties": {
                "customer": {
                    "type": "object",
                    "required": ["login"],
                    "properties": {
                        "login": {"type": "string", "format": "email"},
                        "country": {"type": "string", "x-jlens-domain": "countries"},
                        "odd.name": {"type": ["string", "null"]}
                    }
                },
                "status": {"enum": ["open", "closed"], "x-jlens-enum-inferred": true},
                "items": {"type": "array", "items": {
                    "type": "object",
                    "properties": {
                        "type": {"type": "string", "enum": ["a", "b"]},
                        "tags": {"type": "array", "items": {"type": "array", "items": {
                            "type": "object",
                            "properties": {"name": {"type": "string"}}
                        }}}
                    }
                }}
            }
        }))
        .unwrap()
    }

    fn uses(service: &LanguageService, text: &str) -> JsonValue {
        let reads = Expression::compile(text).unwrap().reads();
        serde_json::to_value(service.uses(&reads)).unwrap()
    }

    #[test]
    fn a_declared_function_reads_its_arguments_alone() {
        use crate::FunctionDecl;
        let service = LanguageService::new(Some(schema()))
            .with_variable("x", None)
            .with_function(FunctionDecl::new("plain", ""))
            .with_function(FunctionDecl::new("context", "").signature("<s-:s>"))
            .with_function(FunctionDecl::new("broken", "").signature("<n<s>>"));
        let of = |text: &str| {
            let expression = Expression::compile(text).unwrap();
            serde_json::to_value(service.uses_of(&expression)).unwrap()
        };
        let paths = |uses: &JsonValue| -> Vec<String> {
            uses["input"]
                .as_object()
                .map(|input| input.keys().cloned().collect())
                .unwrap_or_default()
        };
        // Nothing of the input, where the reads alone take it whole.
        assert_eq!(of("$plain(1)"), json!({"bindings": {}}));
        assert!(uses(&service, "$plain(1)")["input"]["$"]["whole"] == json!(true));
        assert_eq!(
            paths(&of("$plain(customer.login)")),
            ["$", "customer", "customer.login"]
        );
        assert_eq!(
            of("$plain($x)")["bindings"],
            json!({"x": {"$": {"unknown": true, "whole": true}}})
        );
        // A `-` takes the context when the argument is left out: a string here, with no field.
        assert_eq!(paths(&of("status.$context()")), ["$", "status"]);
        assert_eq!(
            of("$context()")["input"],
            json!({"$": {"types": ["object"]}})
        );
        // A signature that is not one, and a function that is not declared, read the context.
        assert_eq!(of("$broken(1)")["input"]["$"]["whole"], json!(true));
        assert_eq!(of("$other(1)")["input"]["$"]["whole"], json!(true));
    }

    /// A name that the expression binds itself wherever it reads it is a variable of the
    /// service's only if it is declared (0.40 #76); one it also reads elsewhere is one anyway.
    #[test]
    fn a_name_of_the_expression_counts_if_declared() {
        let service = LanguageService::new(Some(schema()));
        let limits = Schema::from_json_schema(&json!({"properties": {"type": {"type": "string"}}}));
        let declared = LanguageService::new(Some(schema()))
            .with_variable_schema("o", limits.unwrap())
            .with_variable("x", None);
        let used = json!({
            "$": {"types": ["object"]},
            "type": {"whole": true, "types": ["string"], "required": false}
        });
        let unknown = json!({"$": {"unknown": true, "whole": true}});
        for (text, alone, with) in [
            ("items.tags@$o{'k': $o.type}", json!({}), json!({"o": used})),
            (
                "(status ? $x := 1 : 0; $x)",
                json!({}),
                json!({"x": unknown}),
            ),
            (
                "(items.tags@$o; $o)",
                json!({"o": unknown}),
                json!({"o": {
                    "$": {"whole": true, "types": ["object"]},
                    "type": {"types": ["string"], "required": false}
                }}),
            ),
        ] {
            assert_eq!(uses(&service, text)["bindings"], alone, "{text}");
            assert_eq!(uses(&declared, text)["bindings"], with, "{text}");
        }
    }

    fn input(text: &str) -> JsonValue {
        uses(&LanguageService::new(Some(schema())), text)["input"].clone()
    }

    /// What the schema describes without a name has a path, that `Schema::shape_at` reads where
    /// it has no position and no pattern, which it takes for the name of a field.
    #[test]
    fn the_paths_without_a_name() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "prices": {"type": "object", "additionalProperties": {"type": "number"}},
                "headers": {"type": "object", "patternProperties": {"^x-": {"type": "string"}}},
                "point": {
                    "type": "array", "prefixItems": [{"type": "integer"}, {"type": "null"}],
                    "items": false
                }
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let all = uses(&service, "[prices, headers, point]")["input"].clone();
        for (path, types, shape) in [
            ("prices.*", json!(["number"]), Some("number")),
            ("headers./^x-/", json!(["string"]), Some("unknown")),
            (
                "point[]",
                json!(["null", "integer"]),
                Some("integer | null"),
            ),
            ("point[0]", json!(["integer"]), None),
            ("point[1]", json!(["null"]), None),
        ] {
            assert_eq!(all[path]["types"], types, "{path}");
            let found = schema.shape_at(path).map(|shape| shape.type_summary());
            assert_eq!(found.as_deref(), shape, "{path}");
        }
        // They are not among the fields that the schema lists.
        let listed: Vec<String> = schema.fields().into_iter().map(|f| f.path).collect();
        assert_eq!(listed, ["$", "headers", "point", "point[]", "prices"]);
    }

    #[test]
    fn the_fields_named_with_those_of_a_predicate() {
        assert_eq!(
            input("items[type = 'a'].tags.name"),
            json!({
                "$": {"types": ["object"]},
                "items": {"types": ["array"], "required": false},
                "items[]": {"types": ["object"]},
                "items[].type": {
                    "whole": true, "types": ["string"], "enum": ["a", "b"], "closed": true,
                    "required": false
                },
                "items[].tags": {"types": ["array"], "required": false},
                "items[].tags[]": {"types": ["array"]},
                "items[].tags[][]": {"types": ["object"]},
                "items[].tags[][].name": {"whole": true, "types": ["string"], "required": false}
            })
        );
    }

    #[test]
    fn what_the_schema_says_of_a_field() {
        let all = input("[customer.login, customer.country, customer.`odd.name`, status]");
        assert_eq!(
            all["customer.login"],
            json!({"whole": true, "types": ["string"], "format": "email", "required": true})
        );
        assert_eq!(
            all["customer.country"],
            json!({"whole": true, "types": ["string"], "domain": "countries", "required": false})
        );
        assert_eq!(
            all["customer.`odd.name`"],
            json!({"whole": true, "types": ["null", "string"], "required": false})
        );
        // An inferred enumeration is not closed.
        assert_eq!(
            all["status"],
            json!({"whole": true, "types": ["string"], "enum": ["open", "closed"], "required": false})
        );
        assert_eq!(
            all["customer"],
            json!({"types": ["object"], "required": true})
        );
        // Every path is one the schema reads.
        let schema = schema();
        for path in all.as_object().unwrap().keys() {
            assert!(schema.shape_at(path).is_some(), "{path}");
        }
    }

    #[test]
    fn a_field_the_schema_does_not_have() {
        assert_eq!(
            input("customer.Login.x & items.price & status.a"),
            json!({
                "$": {"types": ["object"]},
                "customer": {"types": ["object"], "required": true},
                "customer.Login": {"unknown": true},
                "customer.Login.x": {"unknown": true, "whole": true},
                "items": {"types": ["array"], "required": false},
                "items[]": {"types": ["object"]},
                "items[].price": {"unknown": true, "whole": true},
                "status": {"types": ["string"], "enum": ["open", "closed"], "required": false},
                "status.a": {"unknown": true, "whole": true}
            })
        );
    }

    #[test]
    fn a_field_an_open_object_may_have() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "meta": {"type": "object"},
                "totals": {"type": "object", "additionalProperties": {"type": "number"}}
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        assert_eq!(
            uses(&service, "meta.a & totals.usd")["input"],
            json!({
                "$": {"types": ["object"]},
                "meta": {"types": ["object"], "required": false},
                "meta.a": {"unknown": true, "whole": true, "required": false},
                "totals": {"types": ["object"], "required": false},
                "totals.usd": {"types": ["number"], "required": false, "whole": true}
            })
        );
    }

    /// What no name leads to under a value read whole: the fields that the schema does not name,
    /// those of a pattern, and the positions of a tuple (0.41 #17).
    #[test]
    fn a_value_read_whole_lists_what_has_no_name() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {
                "prices": {"type": "object", "additionalProperties": {"type": "number"}},
                "headers": {
                    "type": "object",
                    "properties": {"host": {"type": "string"}},
                    "patternProperties": {"^x-": {"type": "string"}, "a/b\\/c": {"type": "null"}},
                    "additionalProperties": true
                },
                "closed": {"type": "object", "properties": {"a": {}}, "additionalProperties": false},
                "point": {
                    "type": "array", "minItems": 2,
                    "prefixItems": [{"type": "integer"}, {"type": "object", "properties": {
                        "*": {"type": "string"}
                    }}]
                }
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let input = |text: &str| uses(&service, text)["input"].clone();
        assert_eq!(
            input("$sum(prices.*)"),
            json!({
                "$": {"types": ["object"]},
                "prices": {"whole": true, "types": ["object"], "required": false},
                "prices.*": {"types": ["number"], "required": false}
            })
        );
        assert_eq!(
            input("headers.*"),
            json!({
                "$": {"types": ["object"]},
                "headers": {"whole": true, "types": ["object"], "required": false},
                "headers.host": {"types": ["string"], "required": false},
                "headers./^x-/": {"types": ["string"], "required": false},
                "headers./a\\/b\\/c/": {"types": ["null"], "required": false},
                "headers.*": {"unknown": true, "required": false}
            })
        );
        assert_eq!(
            input("closed"),
            json!({
                "$": {"types": ["object"]},
                "closed": {"whole": true, "types": ["object"], "required": false},
                "closed.a": {"required": false}
            })
        );
        // The items after the positions may be anything, as the schema does not close them.
        assert_eq!(
            input("point"),
            json!({
                "$": {"types": ["object"]},
                "point": {"whole": true, "types": ["array"], "required": false, "minItems": 2},
                "point[0]": {"types": ["integer"]},
                "point[1]": {"types": ["object"]},
                "point[1].`*`": {"types": ["string"], "required": false}
            })
        );
        // An index may take one position, and the field be read of it alone.
        assert_eq!(
            input("point[1].name"),
            json!({
                "$": {"types": ["object"]},
                "point": {"types": ["array"], "required": false, "minItems": 2},
                "point.name": {"unknown": true, "whole": true},
                "point[0]": {"types": ["integer"]},
                "point[0].name": {"unknown": true, "whole": true},
                "point[1]": {"types": ["object"]},
                "point[1].name": {"unknown": true, "whole": true}
            })
        );
        // The list of the fields has those alone, and what some of the items have, those at a
        // position.
        let fields = schema.fields().into_iter().map(|f| (f.path, f.some_values));
        let (some, fields): (Vec<_>, Vec<_>) = fields.partition(|(_, some)| *some);
        let paths = |of: Vec<(String, bool)>| of.into_iter().map(|(p, _)| p).collect::<Vec<_>>();
        assert_eq!(
            paths(fields),
            [
                "$",
                "closed",
                "closed.a",
                "headers",
                "headers.host",
                "point",
                "prices"
            ]
        );
        assert_eq!(paths(some), ["point[]", "point[].`*`"]);
    }

    /// Tuples of definitions that lead to one another by a number of paths that doubles at each:
    /// the answer lists each once.
    #[test]
    fn tuples_that_lead_to_one_another_are_listed_once() {
        let levels = 40;
        let mut defs = serde_json::Map::new();
        for i in 0..levels {
            let next = json!({"$ref": format!("#/$defs/d{}", (i + 1) % levels)});
            defs.insert(
                format!("d{i}"),
                json!({"type": "array", "prefixItems": [next, next, {
                    "type": "object", "properties": {"name": {"type": "string"}}
                }]}),
            );
        }
        let schema = Schema::from_json_schema(&json!({
            "$defs": defs, "type": "object", "properties": {"a": {"$ref": "#/$defs/d0"}}
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        for text in ["a", "a.name", "a[0][1].name"] {
            let paths = uses(&service, text)["input"].as_object().unwrap().len();
            assert!((levels..=8 * levels).contains(&paths), "{text}: {paths}");
        }
    }

    /// Each name read of a value that may be an array of others like it, or one of them, is read by
    /// twice as many paths: past a number, what is under a definition is listed once, by the path
    /// with the fewest steps.
    #[test]
    fn paths_that_double_at_each_name_are_bounded() {
        let node = json!({"$ref": "#/$defs/node"});
        let schema = Schema::from_json_schema(&json!({
            "$ref": "#/$defs/node",
            "$defs": {"node": {
                "type": ["object", "array"], "properties": {"a": node, "b": node}, "items": node
            }}
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        // `a`, `a[]`, `[].a` and `[].a[]` lead to those of `b`, and what is under each is listed.
        let few = uses(&service, "a.b");
        let few = few["input"].as_object().unwrap();
        assert!(
            ["a.b", "a[].b", "[].a.b", "[].a[].b", "[].a[].b.a"]
                .iter()
                .all(|p| few.contains_key(*p))
        );
        let names = 60;
        let path = vec!["a"; names].join(".");
        let many = uses(&service, &path);
        let many = many["input"].as_object().unwrap();
        assert!(many.len() < 70_000, "{}", many.len());
        for steps in 1..=names {
            assert_eq!(
                many[&path[..2 * steps - 1]]["types"],
                json!(["array", "object"])
            );
        }
    }

    /// So is what is under a definition where very many of its values are read whole.
    #[test]
    fn many_values_read_whole_are_bounded() {
        let node = json!({"$ref": "#/$defs/node"});
        let mut fields: serde_json::Map<_, _> = (0..100)
            .map(|i| (format!("t{i}"), json!({"type": "string"})))
            .collect();
        fields.insert("next".to_owned(), node.clone());
        let values: serde_json::Map<_, _> = (0..1_000)
            .map(|i| (format!("v{i:03}"), node.clone()))
            .collect();
        let names: Vec<_> = values.keys().cloned().collect();
        let schema = json!({
            "type": "object",
            "properties": values,
            "$defs": {"node": {"type": "object", "properties": fields}}
        });
        let service = LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()));
        let few = uses(&service, "[v000, v999]");
        assert!(
            ["v000.t0", "v999.t0"]
                .iter()
                .all(|p| few["input"][p].is_object())
        );
        let many = uses(&service, &format!("[{}]", names.join(", ")));
        let many = many["input"].as_object().unwrap();
        assert!((60_000..64_000).contains(&many.len()), "{}", many.len());
        assert!(names.iter().all(|name| many[name]["whole"] == true));
        assert!(many.contains_key("v000.t99") && !many.contains_key("v999.t0"));
    }

    /// No value has more than a thousand levels, and the paths of a chain of definitions stop there:
    /// their text grew as the square of it.
    #[test]
    fn a_chain_of_definitions_is_listed_as_deep_as_a_value_nests() {
        let links = 2_500;
        let link =
            |i| json!({"type": "object", "properties": {"n": {"$ref": format!("#/$defs/d{i}")}}});
        let defs: serde_json::Map<_, _> = (0..links)
            .map(|i| (format!("d{i}"), link((i + 1) % links)))
            .collect();
        let schema = json!({"$ref": "#/$defs/d0", "$defs": defs});
        let schema = Schema::from_json_schema(&schema).unwrap();
        assert_eq!(schema.fields().len(), DEEPEST + 1);
        let service = LanguageService::new(Some(schema));
        let paths = uses(&service, "n")["input"].as_object().unwrap().len();
        assert_eq!(paths, DEEPEST + 2);
    }

    #[test]
    fn a_value_needed_without_its_fields() {
        assert_eq!(
            input("$count(items)"),
            json!({
                "$": {"types": ["object"]},
                "items": {"types": ["array"], "required": false}
            })
        );
    }

    #[test]
    fn a_value_read_whole_lists_what_is_under_it() {
        let under = input("customer.*");
        assert_eq!(
            under.as_object().unwrap().keys().collect::<Vec<_>>(),
            [
                "$",
                "customer",
                "customer.`odd.name`",
                "customer.country",
                "customer.login"
            ]
        );
        assert_eq!(under["customer"]["whole"], true);
        assert_eq!(under["customer.login"].get("whole"), None);

        // `$eval` reads the input whole, and every variable.
        let service = LanguageService::new(Some(schema()))
            .with_variable(
                "limits",
                Some(schema().root.fields["customer"].shape.clone()),
            )
            .with_variable("free", None);
        let all = uses(&service, "$eval('1')");
        assert_eq!(all["everyBinding"], true);
        assert_eq!(all["input"]["$"]["whole"], true);
        assert_eq!(all["input"].as_object().unwrap().len(), 13);
        assert!(all["input"]["items[].tags[][].name"].is_object());
        assert_eq!(all["bindings"]["limits"]["$"]["whole"], true);
        assert_eq!(all["bindings"]["limits"].as_object().unwrap().len(), 4);
        assert_eq!(all["bindings"].get("free"), None);
    }

    #[test]
    fn variables_and_host_functions() {
        let service = LanguageService::new(None)
            .with_variable("order", Some(schema().root))
            .with_variable("free", None)
            .with_function(crate::FunctionDecl::new("rate", ""));
        assert_eq!(
            uses(
                &service,
                "$order.customer.login & $free.a & $other & $rate(1)"
            ),
            json!({
                // The call of a host function reads its context.
                "input": {"$": {"unknown": true, "whole": true}},
                "bindings": {
                    "order": {
                        "$": {"types": ["object"]},
                        "customer": {"types": ["object"], "required": true},
                        "customer.login": {
                            "whole": true, "types": ["string"], "format": "email",
                            "required": true
                        }
                    },
                    "free": {"$": {"unknown": true}, "a": {"unknown": true, "whole": true}},
                    "other": {"$": {"unknown": true, "whole": true}}
                }
            })
        );
    }

    #[test]
    fn the_root_as_an_array_and_the_json_form() {
        let schema = Schema::from_json_schema(&json!({
            "type": "array",
            "items": {"type": "object", "properties": {"a": {"type": "integer"}}}
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema.clone()));
        let reads = Expression::compile("a > 1").unwrap().reads();
        let uses = service.uses(&reads);
        let json = serde_json::to_value(&uses).unwrap();
        assert_eq!(
            json,
            json!({
                "input": {
                    "$": {"types": ["array"]},
                    "[]": {"types": ["object"]},
                    "[].a": {"whole": true, "types": ["integer"], "required": false}
                },
                "bindings": {}
            })
        );
        assert!(schema.shape_at("[].a").is_some());
        assert_eq!(serde_json::from_value::<Uses>(json).unwrap(), uses);
        assert!(serde_json::from_value::<Uses>(json!({"inputs": {}})).is_err());
    }

    /// Schemas of three fields that may each be any of several definitions, which lead back to them, so
    /// that a load keeps each once. Each has what one of the rules needs by which what a definition
    /// stands for is read once.
    fn unions() -> Vec<LanguageService> {
        let to = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
        let any = || to("any");
        let or_null = || json!({"anyOf": [any(), {"type": "null"}]});
        let object = |fields: JsonValue| json!({"type": "object", "properties": fields});
        let text = || json!({"type": "string"});
        let and = |mut one: JsonValue, more: JsonValue| {
            let JsonValue::Object(more) = more else {
                panic!("{more}");
            };
            one.as_object_mut().unwrap().extend(more);
            one
        };
        let next = || object(json!({"next": any()}));
        // What tells of some of its values alone, by its own name.
        let some = |name: &str, mut fields: JsonValue| {
            fields["self"] = to(name);
            json!({"if": {}, "then": object(fields)})
        };
        let unions = [
            // Some of the values have a field that all of another have, with more under it, and one
            // more.
            vec![
                object(json!({"next": any(), "kind": object(json!({"id": text()}))})),
                some(
                    "d1",
                    json!({"kind": object(json!({"more": text()})), "extra": {"type": "integer"}}),
                ),
            ],
            // The same types twice, once beside a value of which nothing is known.
            vec![
                json!({"type": ["object", "null"], "properties": {"next": any()}}),
                json!({"anyOf": [
                    to("d2"),
                    {"type": ["object", "null"], "properties": {"back": to("d1")}}
                ]}),
                and(some("d2", json!({})), json!({"title": "Third"})),
            ],
            // Hidden, but for one, whichever comes last.
            vec![and(next(), json!({"x-jlens-hidden": true})), next()],
            vec![next(), and(next(), json!({"x-jlens-hidden": true}))],
            vec![and(next(), json!({"x-jlens-hidden": true}))],
            // Arrays, of which one may have one item, or of which one holds itself, and tuples.
            vec![
                json!({"type": "array", "items": any(), "minItems": 3}),
                json!({"type": "array", "items": or_null(), "minItems": 1}),
            ],
            vec![
                json!({"type": "array", "items": any()}),
                object(json!({"next": any(), "name": text()})),
            ],
            vec![
                json!({"type": "array", "prefixItems": [any(), text()], "minItems": 2}),
                object(json!({"next": or_null(), "name": text()})),
            ],
            // What a value is called, and the values that it may have.
            vec![
                and(
                    next(),
                    json!({"title": "One", "enum": [{}, {"next": 1}, {}], "x-id": 1}),
                ),
                and(
                    next(),
                    json!({
                        "description": "The other", "enum": [{"next": 1}, {"next": 1.0}],
                        "x-id": 2, "x-more": true
                    }),
                ),
            ],
            vec![
                and(
                    some("d0", json!({})),
                    json!({"title": "Any", "x-jlens-domain": "any"}),
                ),
                and(next(), json!({"x-jlens-domain": "codes", "format": "date"})),
            ],
            vec![
                and(next(), json!({"enum": [{}, {"next": 1}]})),
                and(
                    next(),
                    json!({"x-jlens-domain": "others", "format": "uuid"}),
                ),
            ],
            // Fields that they do not name, and an object of which no field is told.
            vec![
                and(next(), json!({"additionalProperties": or_null()})),
                and(
                    next(),
                    json!({"patternProperties": {"^x-": any(), "^y/": {"type": "null"}}}),
                ),
                json!({"type": "object", "if": {}, "then": {"properties": {"next": any()}}}),
            ],
            // A field that one requires, and that refers to what holds it, in two ways: the second says
            // more of its own.
            vec![
                and(
                    object(json!({"next": any(), "name": text()})),
                    json!({"required": ["next", "name"], "x-jlens-domain": "codes"}),
                ),
                and(
                    object(json!({"next": and(or_null(), json!({"x-jlens-domain": "own"}))})),
                    json!({"required": ["next"]}),
                ),
            ],
        ];
        let service = |union: &Vec<JsonValue>| {
            let names = (0..union.len()).map(|i| format!("d{i}"));
            let refs: Vec<JsonValue> = names.clone().map(|name| to(&name)).collect();
            let definitions = names.zip(union.iter().cloned());
            let mut definitions: serde_json::Map<String, JsonValue> = definitions.collect();
            definitions.insert("any".to_owned(), json!({"anyOf": refs}));
            let own = object(json!({"own": and(text(), json!({"title": "Own"})), "next": {}}));
            let beside = json!({"anyOf": [any(), own]});
            let fields = json!({"a": any(), "b": or_null(), "c": beside});
            let schema = and(object(fields), json!({"$defs": definitions}));
            LanguageService::new(Some(Schema::from_json_schema(&schema).unwrap()))
        };
        unions.iter().map(service).collect()
    }

    /// What `service` tells of all that it has, and of some fields.
    fn told(service: &LanguageService, limits: Limits) -> (Vec<ListedField>, Vec<JsonValue>) {
        let texts = [
            "**",
            "[a.next.next, b.next.name, c.own, c.kind]",
            "b.next.*",
        ];
        within(limits, || {
            let uses = texts.iter().map(|text| uses(service, text));
            (service.fields(), uses.collect())
        })
    }

    /// What a definition stands for is read once for all the places that refer to it, and told at each as
    /// if it alone read it (0.41 #29).
    #[test]
    fn what_is_read_once_is_told_the_same_at_each_place() {
        for (at, service) in unions().iter().enumerate() {
            let told = |few| {
                let limits = Limits {
                    few,
                    ..Limits::OURS
                };
                told(service, limits)
            };
            let (once, each) = (told(0), told(usize::MAX));
            assert_eq!(once.0, each.0, "union {at}");
            for (once, each) in once.1.iter().zip(&each.1) {
                assert_eq!(once, each, "union {at}");
            }
        }
    }

    /// Wherever an answer stops, each entry that it has tells all of its place (0.41 #29).
    #[test]
    fn an_entry_of_an_answer_that_stops_tells_all_of_its_place() {
        for (at, service) in unions().iter().enumerate() {
            let whole = told(service, Limits::OURS);
            let mut stopped = 0;
            for held in (0..12_000).step_by(100) {
                let limits = Limits {
                    held,
                    of_schema: 0,
                    ..Limits::OURS
                };
                let part = told(service, limits);
                for field in &part.0 {
                    let mut field = field.clone();
                    stopped += usize::from(field.omitted.remove("paths").is_some());
                    assert!(whole.0.contains(&field), "union {at}, {held}: {field:?}");
                }
                for (part, whole) in part.1.iter().zip(&whole.1) {
                    for (path, one) in part["input"].as_object().unwrap() {
                        let mut one = one.clone();
                        if path == "$" {
                            one.as_object_mut().unwrap().remove("omitted");
                        }
                        // Of the positions of tuples that are read alike, the nearest is listed, and
                        // not the last found.
                        match whole["input"].get(path) {
                            Some(told) => assert_eq!(&one, told, "union {at}, {held}: {path}"),
                            None => {
                                assert!(path.contains(['0', '1']), "union {at}, {held}: {path}")
                            }
                        }
                    }
                }
            }
            assert!(stopped > 0, "union {at}");
        }
    }

    /// The nearest places are not those that were found first, and may take less: an answer that has them
    /// as the others were too many says that it does not list all, even where they fit (0.41 #22).
    #[test]
    fn an_answer_of_the_nearest_says_so_where_they_fit() {
        let of = |name: &str| json!({"$ref": format!("#/$defs/{name}")});
        // One that leads back to itself is not copied to where it is referred to.
        let tuple = |name| {
            json!({"type": "array", "prefixItems": [
                {"type": "object", "properties": {"a": {"type": "string"}, "next": of(name)}}
            ]})
        };
        // What `t[1][0]` may be is some of what `t[0][0]` may.
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {"t": {"type": "array", "prefixItems": [
                {"anyOf": [of("one"), of("two")]},
                {"anyOf": [of("one"), {"type": "string"}]}
            ]}},
            "$defs": {"one": tuple("one"), "two": tuple("two")}
        }));
        let service = LanguageService::new(Some(schema.unwrap()));
        let told = |held| {
            let limits = Limits {
                held,
                of_schema: 0,
                ..Limits::OURS
            };
            within(limits, || uses(&service, "t.a"))["input"].clone()
        };
        let whole = told(usize::MAX);
        let whole = whole.as_object().unwrap();
        assert!(whole.contains_key("t[1][0].a"), "{whole:?}");
        let mut fit = 0;
        for held in (0..12_000).step_by(50) {
            let part = told(held);
            let part = part.as_object().unwrap();
            let says = part["$"].get("omitted").is_some();
            assert!(says || part.len() == whole.len(), "{held}: {part:?}");
            fit += usize::from(says && part.contains_key("t[0][0].a"));
        }
        assert!(fit > 0);
    }

    /// All that is under each place is a product, where a schema has the same in many: what an answer may
    /// hold is in proportion to the schema (0.41 #29).
    #[test]
    fn what_an_answer_may_hold_is_in_proportion_to_the_schema() {
        let of = |field: JsonValue| {
            let fields = (0..100).map(|i| (format!("f{i}"), field.clone()));
            let fields: serde_json::Map<String, JsonValue> = fields.collect();
            let schema = json!({"type": "object", "properties": fields});
            let schema = Schema::from_json_schema(&schema).unwrap();
            LanguageService::new(Some(schema))
        };
        let limits = Limits {
            held: 10_000,
            ..Limits::OURS
        };
        let description = json!({"description": "long ".repeat(20)});
        let [short, long] = [json!({}), description].map(|field| {
            let service = of(field);
            within(limits, || (service.fields(), uses(&service, "**")))
        });
        assert!((20..100).contains(&short.0.len()), "{}", short.0.len());
        assert!(short.0[0].omitted.contains_key("paths"));
        let input = short.1["input"].as_object().unwrap();
        assert_eq!(input.len(), short.0.len());
        assert_eq!(input["$"]["omitted"]["paths"], short.0[0].omitted["paths"]);
        assert_eq!(long.0.len(), 101);
        assert!(long.0[0].omitted.is_empty());
    }

    /// A schema made by hand may tell of the items of a value that has no type, as none that is loaded
    /// does. What many places have of it is told as if each read it alone (0.41 #29).
    #[test]
    fn a_schema_made_by_hand_is_told_the_same_at_each_place() {
        let any = json!({"$ref": "#/$defs/any"});
        let mut schema = Schema::from_json_schema(&json!({
            "type": "object",
            "properties": {"a": any, "b": any},
            "$defs": {
                "any": {"anyOf": [{"$ref": "#/$defs/one"}, {"$ref": "#/$defs/list"}]},
                "one": {"type": "object", "properties": {"next": any}},
                "list": {"type": "array", "items": any}
            }
        }))
        .unwrap();
        schema.definitions["list"].types.clear();
        let service = LanguageService::new(Some(schema));
        let told = |few| {
            let limits = Limits {
                few,
                ..Limits::OURS
            };
            within(limits, || (service.fields(), uses(&service, "[a, **]")))
        };
        let (fields, whole) = told(0);
        assert_eq!(
            (&fields, &whole),
            (&told(usize::MAX).0, &told(usize::MAX).1)
        );
        assert!(whole["input"].get("a[]").is_some(), "{whole}");
        assert!(fields.iter().any(|field| field.path == "a[]"));
    }

    #[test]
    fn an_array_of_unknown_items_beside_a_recursive_one_leaves_the_items_unknown() {
        let schema = Schema::from_json_schema(&json!({
            "type": "object",
            "$defs": {"list": {"type": "array", "items": {
                "type": "object",
                "properties": {"a": {"type": "string"}, "next": {"$ref": "#/$defs/list"}}
            }}},
            "properties": {
                "arr": {"anyOf": [{"$ref": "#/$defs/list"}, {"type": "array"}]},
                "known": {"$ref": "#/$defs/list"}
            }
        }))
        .unwrap();
        let service = LanguageService::new(Some(schema));
        let input = &uses(&service, "arr.a")["input"];
        assert_eq!(input["arr[]"], json!({"unknown": true}));
        assert_eq!(input["arr[].a"], json!({"unknown": true, "whole": true}));
        // The list alone keeps its items.
        let input = &uses(&service, "known.a")["input"];
        assert_eq!(input["known[]"], json!({"types": ["object"]}));
    }
}
