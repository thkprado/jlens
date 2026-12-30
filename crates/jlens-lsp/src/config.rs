//! The `jlens.json` configuration: which schema, variables and host functions apply to which
//! expression files. `jlens check` reads it too, so that the command line and the editors check
//! files alike.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use glob::Pattern;
use jlens_core::stack::with_headroom;
use jlens_core::{FromObject, drop_json, format_json, parse_json};
use jlens_schema::{FunctionDecl, JsonType, LanguageService, LoadReport, Schema, SchemaLoader};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::uri::uri_of;
use crate::{file, pattern};

/// The name of the configuration file, at the root of a workspace folder.
pub const FILE_NAME: &str = "jlens.json";

/// What applies to the files that match one pattern.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    /// A JSON Schema of the input documents, relative to the configuration's folder.
    pub schema: Option<PathBuf>,
    /// The variables the expressions are evaluated with: a JSON Schema of each value, or `null`.
    pub variables: serde_json::Map<String, Value>,
    /// The host functions the expressions are evaluated with.
    pub functions: Vec<FunctionDecl>,
    /// The JSON types the result of an expression is expected to have, as the conditions of a
    /// rules engine must give a boolean (`LanguageService::with_result_type`): one type's name,
    /// or an array of them. Empty when none is expected.
    /// `resultType` in the file.
    #[serde(deserialize_with = "one_or_more")]
    pub result_type: Vec<JsonType>,
    /// The path whose items the expressions are evaluated against, as the body of its steps
    /// (`items[]`, `LanguageService::with_context_path`); none for the document. `contextPath`
    /// in the file.
    pub context_path: Option<String>,
}

/// The settings that 0.35 renamed, with their names since: a file that still has an old one is
/// refused with the new one, where an unknown setting is only listed against all of them.
const RENAMED: [(&str, &str); 2] = [("result", "resultType"), ("context", "contextPath")];

/// Reads one JSON type's name, or a non-empty array of them.
fn one_or_more<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<JsonType>, D::Error> {
    let value = Value::deserialize(deserializer)?;
    JsonType::one_or_more(&value).map_err(|e| serde::de::Error::custom(format!("resultType {e}")))
}

/// One pattern of a configuration, with its settings.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The folder that the pattern and the schema path are relative to.
    pub root: PathBuf,
    /// The pattern of the paths, relative to `root`, that the settings apply to.
    pub pattern: Pattern,
    /// What applies to the matching files.
    pub settings: Settings,
}

/// `path` relative to `root`, when it is inside it. On Windows, where names that differ in case
/// name the same file, whatever the case of either.
pub(crate) fn relative_to<'p>(path: &'p Path, root: &Path) -> Option<&'p Path> {
    if !cfg!(windows) {
        return path.strip_prefix(root).ok();
    }
    let folded = |c: std::path::Component<'_>| c.as_os_str().to_string_lossy().to_lowercase();
    let mut rest = path.components();
    for name in root.components() {
        if folded(rest.next()?) != folded(name) {
            return None;
        }
    }
    Some(rest.as_path())
}

impl Entry {
    /// The language service of these settings. Problems (a missing schema, an invalid variable
    /// schema) are returned alongside, and leave the corresponding part out.
    pub fn service(&self) -> Made {
        self.service_with(Trust::Trusted)
    }

    /// The language service of these settings, reading files as `trust` allows: when
    /// [`Trust::Untrusted`], only those inside `root`.
    pub fn service_with(&self, trust: Trust) -> Made {
        self.settings.service_with(&self.root, trust)
    }

    /// Declares the variables, host functions, expected result type and context path of these
    /// settings to `service`, whatever its schema.
    pub fn declare(&self, service: LanguageService) -> Made {
        self.declare_with(service, Trust::Trusted)
    }

    /// Declares these settings to `service` as [`Entry::declare`] does, reading files as `trust`
    /// allows.
    pub fn declare_with(&self, service: LanguageService, trust: Trust) -> Made {
        self.settings.declare_with(service, &self.root, trust)
    }
}

/// Which files the schemas of a configuration may be read from. In both cases a path is
/// relative: an absolute path, or one with a drive, a share or a device, is never read, nor
/// is a file that a `$ref` names by an absolute path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Trust {
    /// Wherever the configuration's relative paths lead, `..` included: the command line, a
    /// workspace the editor trusts.
    #[default]
    Trusted,
    /// Only files inside the configuration's folder, symbolic links resolved: a workspace the
    /// editor does not trust (`jlens lsp --untrusted`). Nothing outside is looked at, not even
    /// to tell whether it is there: a link that leads out is not followed.
    Untrusted,
}

/// A language service made of some settings, with what was found on the way.
#[derive(Debug)]
pub struct Made {
    /// The service.
    pub service: LanguageService,
    /// What could not be read, which left a part of the settings out: a missing schema, an
    /// invalid variable schema.
    pub problems: Vec<String>,
    /// What the loads of the schemas tell ([`notes`]): the places the service leaves unknown,
    /// and the tuples that are open. [`Schemas`] tells it with the first service of a schema.
    pub notes: Vec<String>,
}

/// Reads the JSON Schema in the file `path`. A `$ref` to another document is followed into the
/// file at the same relative path from this one as between the two URIs (`common.json`,
/// `../shared/common.json`), when there is one, and never anywhere else: nothing is fetched, and
/// a `$ref` written as an absolute path, or resolved against an `$id` written as one, is not
/// followed. The documents of one load hold at
/// most [`MAX_LOAD_BYTES`]. The report names the `$ref`s that were not followed.
pub fn load_schema(path: &Path) -> Result<(Schema, LoadReport), String> {
    load_schema_within(path, None)
}

/// Reads the JSON Schema in the file `path` as [`load_schema`] does, and when `within` is a
/// folder, only from files inside it, the schema's own included.
fn load_schema_within(path: &Path, within: Option<&Path>) -> Result<(Schema, LoadReport), String> {
    let mut reader = Reader::new(within)?;
    let document = reader.read(path)?;
    let uri = uri_of(path).unwrap_or_default();
    let folder = path.parent().unwrap_or(Path::new(""));
    let loaded = SchemaLoader::new().load_asking(&uri, &document, |_, relative| {
        reader.beside(folder, relative)
    });
    drop_json(document);
    loaded.map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads the JSON Schema `document`, written in a file of `folder`, as [`load_schema`] reads
/// one: its `$ref`s to files are relative to `folder`.
pub fn load_schema_in(folder: &Path, document: &Value) -> Result<(Schema, LoadReport), String> {
    load_schema_in_within(folder, document, None)
}

fn load_schema_in_within(
    folder: &Path,
    document: &Value,
    within: Option<&Path>,
) -> Result<(Schema, LoadReport), String> {
    let mut reader = Reader::new(within)?;
    SchemaLoader::new().load_asking(&folder_uri(folder), document, |_, relative| {
        reader.beside(folder, relative)
    })
}

/// The URI of `folder`, which ends with a slash, so that a reference is resolved inside it;
/// empty for a relative path.
fn folder_uri(folder: &Path) -> String {
    let uri = uri_of(folder).unwrap_or_default();
    match uri.is_empty() || uri.ends_with('/') {
        true => uri,
        false => uri + "/",
    }
}

/// The most bytes the documents of one load may hold in all, the schema's own included: 64 MiB.
/// A load past it fails.
pub const MAX_LOAD_BYTES: u64 = 64 << 20;

/// Reads the documents of one load: the bytes left of [`MAX_LOAD_BYTES`], and the folder the
/// files must be in, if any.
struct Reader {
    left: u64,
    within: Option<Folder>,
}

impl Reader {
    fn new(within: Option<&Path>) -> Result<Reader, String> {
        let within = within
            .map(|folder| Folder::new(folder).map_err(|e| format!("{}: {e}", folder.display())));
        Ok(Reader {
            left: MAX_LOAD_BYTES,
            within: within.transpose()?,
        })
    }

    /// The document at `relative` from `folder`, a path a `$ref` leads to; `None` when it is
    /// not a file, or not one this reader may read.
    fn beside(&mut self, folder: &Path, relative: Option<&str>) -> Result<Option<Value>, String> {
        let Some(relative) = relative else {
            return Ok(None);
        };
        if plain_relative(Path::new(relative)).is_err() {
            return Ok(None);
        }
        let path = folder.join(relative);
        let file = match &self.within {
            Some(folder) => folder.file(&path).ok().flatten(),
            None => Some(path.clone()),
        };
        match file {
            Some(file) if file.is_file() => self.read_file(&path, &file).map(Some),
            _ => Ok(None),
        }
    }

    /// Reads the document at `path`, which must be one this reader may read.
    fn read(&mut self, path: &Path) -> Result<Value, String> {
        let file = match &self.within {
            Some(folder) => folder
                .file(path)
                .map(|file| file.ok_or_else(|| folder.outside(path))),
            None => Ok(Ok(path.to_owned())),
        };
        let file = file.map_err(|e| format!("{}: {e}", path.display()))??;
        self.read_file(path, &file)
    }

    /// Reads the document in `file`, the one that `path` names.
    fn read_file(&mut self, path: &Path, file: &Path) -> Result<Value, String> {
        let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
        let text = read_text(file).map_err(|e| failed(&e))?;
        let size = text.len() as u64;
        if size > self.left {
            return Err(failed(&format!(
                "the documents of one schema hold more than {} MiB in all",
                MAX_LOAD_BYTES >> 20
            )));
        }
        self.left -= size;
        parse_json(&text).map_err(|e| failed(&e))
    }
}

/// The folder whose files alone are read, in a workspace that is not trusted.
struct Folder {
    given: PathBuf,
    /// The same with its links resolved.
    real: PathBuf,
}

impl Folder {
    /// The links on the way to one file, at most: more, or links that lead to each other, are
    /// an error, as they are for the system.
    const LINKS: usize = 40;

    fn new(folder: &Path) -> std::io::Result<Folder> {
        Ok(Folder {
            given: folder.to_owned(),
            real: std::fs::canonicalize(folder)?,
        })
    }

    /// The file that `path` names, with its links resolved, and on Windows its junctions;
    /// `None` when it, or a link on the way to it, leads out of the folder. The links are
    /// resolved here, one at a time, and a name is looked at only once it is known to be
    /// inside: `canonicalize` would ask the system about what is outside, which may be a server
    /// that a repository chose, and tell a file that is there from one that is not (0.40 #61).
    ///
    /// It is this file that is opened, so that what is read is what was checked.
    fn file(&self, path: &Path) -> std::io::Result<Option<PathBuf>> {
        let names = |path: &Path| -> Vec<std::ffi::OsString> {
            let names = path.components().map(|c| c.as_os_str().to_owned());
            names.rev().collect()
        };
        let Some(rest) = after(path, &self.given) else {
            return Ok(None);
        };
        let mut rest = names(&rest);
        let mut file = self.real.clone();
        let mut links = 0;
        while let Some(name) = rest.pop() {
            match name.to_str() {
                Some(".") => continue,
                // No link is left in `file`, so its parent is the folder it is in.
                Some("..") => {
                    file.pop();
                    continue;
                }
                _ => file.push(&name),
            }
            // On the way back to the folder, after a `..`: a folder it is in, and no link.
            if relative_to(&self.real, &file).is_some() {
                continue;
            }
            if relative_to(&file, &self.real).is_none() {
                return Ok(None);
            }
            if !std::fs::symlink_metadata(&file)?.is_symlink() {
                continue;
            }
            links += 1;
            if links > Folder::LINKS {
                return Err(std::io::Error::other("too many symbolic links"));
            }
            let target = std::fs::read_link(&file)?;
            file.pop();
            if target.has_root() {
                let inside = after(&target, &self.given).or_else(|| after(&target, &self.real));
                let Some(inside) = inside else {
                    return Ok(None);
                };
                file.clone_from(&self.real);
                rest.extend(names(&inside));
            } else {
                rest.extend(names(&target));
            }
        }
        Ok(relative_to(&file, &self.real).is_some().then_some(file))
    }

    /// Why `path`, which has no [`Folder::file`], is not read.
    fn outside(&self, path: &Path) -> String {
        format!(
            "{}: outside the folder {}, in a workspace that is not trusted",
            path.display(),
            self.given.display()
        )
    }
}

/// What is left of `path` after `folder`, both absolute, when it starts with it by its names. On
/// Windows, a `..` takes back the name before it, link or not, as the system reads a path, the
/// case of ASCII letters does not count, and a verbatim prefix (`\\?\C:\`) is the drive it names.
fn after(path: &Path, folder: &Path) -> Option<PathBuf> {
    if !cfg!(windows) {
        return path.strip_prefix(folder).ok().map(Path::to_owned);
    }
    let plain = |path: &Path| uri_of(path).map(|uri| uri.to_lowercase());
    let (names, inside) = (plain(path)?, plain(folder)?);
    let rest = names.strip_prefix(inside.trim_end_matches('/'))?;
    let folders = folder.components().count();
    (rest.is_empty() || rest.starts_with('/'))
        .then(|| by_name(path).components().skip(folders).collect())
}

/// `path` with its `.` and `..` resolved by their names.
fn by_name(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            other => resolved.push(other),
        }
    }
    resolved
}

/// Fails unless `path` is relative and plain: names, `.` and `..`, with no root, drive, share or
/// device prefix (`/etc`, `C:x`, `\\server\share`, `\\.\pipe`), and on Windows no name
/// holding a colon (another drive, or a file's stream).
fn plain_relative(path: &Path) -> Result<(), String> {
    use std::path::Component;
    let plain = path.components().all(|c| match c {
        Component::Normal(name) => !(cfg!(windows) && name.to_string_lossy().contains(':')),
        Component::CurDir | Component::ParentDir => true,
        Component::Prefix(_) | Component::RootDir => false,
    });
    match plain {
        true => Ok(()),
        false => Err(format!(
            "{}: not read, as it is not a path relative to the folder of {FILE_NAME} \
             (an absolute path, a drive, a share or a device)",
            path.display()
        )),
    }
}

/// The most bytes a configuration or a schema file may hold: 32 MiB. A larger one is reported,
/// and not read.
pub const MAX_FILE_BYTES: u64 = 32 << 20;

/// The text of the file at `path`, which must be a regular file of at most [`MAX_FILE_BYTES`],
/// without the byte order mark that it may start with. A workspace is not always trusted: a device
/// (`/dev/zero`, `CON`) or a pipe would block the server or never end, so it is refused before it is
/// opened.
fn read_text(path: &Path) -> std::io::Result<String> {
    use std::io::{Error, ErrorKind, Read};
    let too_large = || {
        Error::new(
            ErrorKind::InvalidData,
            format!("the file is larger than {} MiB", MAX_FILE_BYTES >> 20),
        )
    };
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        return Err(Error::new(ErrorKind::InvalidInput, "not a regular file"));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    // The file may grow after its size was read: the read stops past the limit.
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_large());
    }
    file::decode(bytes).map(file::without_mark)
}

/// What a load did not follow or read, for a person: a line for each document that was not
/// found, one for each `$ref` to a place its document does not have, one for each keyword
/// that was not read, and one for the tuples that say nothing of the items after them. `what`
/// names the schema.
pub fn notes(what: &str, report: &LoadReport) -> Vec<String> {
    let mut notes = Vec::new();
    let mut references: HashMap<&str, usize> = HashMap::new();
    for document in (report.unresolved.iter()).filter_map(|u| u.document.as_deref()) {
        *references.entry(document).or_default() += 1;
    }
    for document in report.documents() {
        let references = references[document];
        notes.push(format!(
            "{what}: {references} $ref(s) to {document} not followed, as the document was not \
             found: nothing is checked under them"
        ));
    }
    for unresolved in report.unresolved.iter().filter(|u| u.document.is_none()) {
        notes.push(format!(
            "{what}: $ref {:?} at {} not followed, as {} is not in its document: nothing is \
             checked under it",
            unresolved.reference, unresolved.place, unresolved.uri
        ));
    }
    for unread in &report.unread {
        let why = match unread.keyword.as_str() {
            "type" => "names what is not a JSON type",
            _ => "is not read",
        };
        notes.push(format!(
            "{what}: {} at {} {why}: nothing is checked under it",
            unread.keyword, unread.place
        ));
    }
    // One line for them all: a schema may be full of tuples that are open on purpose.
    let tuples: Vec<&str> = report
        .open_tuples
        .iter()
        .map(|t| t.place.as_str())
        .collect();
    if let Some(places) = some_places(&tuples) {
        notes.push(format!(
            "{what}: {} tuple(s) say nothing of the items after them, at {places}: their \
             items are checked only at a literal index inside the tuple",
            tuples.len()
        ));
    }
    // One line too: the schemas under one that repeats its parts are many.
    let simplified: Vec<&str> = report.simplified.iter().map(|s| s.place.as_str()).collect();
    if let Some(places) = some_places(&simplified) {
        notes.push(format!(
            "{what}: {} schema(s) repeat their parts past the load's budget, at {places}: \
             the copies are left out, and nothing is checked where they stood",
            simplified.len()
        ));
    }
    notes
}

/// The first few of `places`, and how many more there are; `None` when there is none.
fn some_places(places: &[&str]) -> Option<String> {
    /// The places one line names.
    const NAMED: usize = 3;
    let (first, others) = places.split_first()?;
    let mut text = (*first).to_owned();
    for place in others.iter().take(NAMED - 1) {
        text.push_str(", ");
        text.push_str(place);
    }
    if places.len() > NAMED {
        text.push_str(&format!(" and {} more", places.len() - NAMED));
    }
    Some(text)
}

impl Settings {
    /// The language service of these settings, whose schema path is relative to `root`.
    /// Problems (a missing schema, an invalid variable schema) are returned alongside, and leave
    /// the corresponding part out. The schema is read as [`load_schema`] reads it, for this
    /// service alone: [`Schemas`] makes the services of many entries.
    pub fn service(&self, root: &Path) -> Made {
        self.service_with(root, Trust::Trusted)
    }

    /// The language service of these settings as [`Settings::service`] makes it, reading files
    /// as `trust` allows: when [`Trust::Untrusted`], only those inside `root`.
    pub fn service_with(&self, root: &Path, trust: Trust) -> Made {
        Schemas::new(trust).service_of(self, root)
    }

    /// Declares the variables, host functions, expected result type and context path of these
    /// settings to `service`, whatever its schema. A `$ref` to a file in a variable's schema is
    /// relative to `root`, the configuration's folder ([`load_schema_in`]). Problems (an invalid
    /// variable schema, a context path that is not a path) are returned alongside.
    pub fn declare(&self, service: LanguageService, root: &Path) -> Made {
        self.declare_with(service, root, Trust::Trusted)
    }

    /// Declares these settings to `service` as [`Settings::declare`] does, reading files as
    /// `trust` allows.
    pub fn declare_with(&self, service: LanguageService, root: &Path, trust: Trust) -> Made {
        Schemas::new(trust).declare_to(self, service, root)
    }
}

/// Makes the language services of a configuration's entries, reading each schema once however many
/// of them name it. The services share it: read again and kept for each, one of 100 KB that the
/// entries of 1,000 rules name took 5 s and 1.6 GB (0.41 #20).
///
/// A schema that changes after it was read is not read again: a new `Schemas` reads it.
#[derive(Debug, Default)]
pub struct Schemas {
    trust: Trust,
    read: HashMap<Named, Result<Arc<Schema>, String>>,
}

/// What names a schema: with the folder that its paths are relative to, and that the files it may be
/// read from lie in.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Named {
    /// That of the documents, by the path of its file.
    File(PathBuf, PathBuf),
    /// That of a variable, by the variable's name and the schema's text.
    Variable(PathBuf, String, String),
}

impl Schemas {
    /// Schemas read from the files that `trust` allows.
    pub fn new(trust: Trust) -> Self {
        Schemas {
            trust,
            read: HashMap::new(),
        }
    }

    /// The language service of `entry`, as [`Entry::service_with`] makes it.
    pub fn service(&mut self, entry: &Entry) -> Made {
        self.service_of(&entry.settings, &entry.root)
    }

    /// Declares the settings of `entry` to `service`, as [`Entry::declare_with`] does.
    pub fn declare(&mut self, entry: &Entry, service: LanguageService) -> Made {
        self.declare_to(&entry.settings, service, &entry.root)
    }

    fn service_of(&mut self, settings: &Settings, root: &Path) -> Made {
        let mut problems = Vec::new();
        let mut notes = Vec::new();
        let mut service = LanguageService::new(None);
        if let Some(path) = &settings.schema {
            let named = Named::File(root.to_owned(), path.clone());
            let loaded = self.read(named, root, &mut notes, |within| {
                plain_relative(path)?;
                let path = root.join(path);
                let (schema, report) = load_schema_within(&path, within)?;
                Ok((schema, report, format!("schema {}", path.display())))
            });
            match loaded {
                Ok(schema) => service = service.with_schema(schema),
                Err(e) => problems.push(format!("schema {e}")),
            }
        }
        let mut made = self.declare_to(settings, service, root);
        problems.append(&mut made.problems);
        notes.append(&mut made.notes);
        Made {
            service: made.service,
            problems,
            notes,
        }
    }

    fn declare_to(
        &mut self,
        settings: &Settings,
        mut service: LanguageService,
        root: &Path,
    ) -> Made {
        let mut problems = Vec::new();
        let mut notes = Vec::new();
        for (name, doc) in &settings.variables {
            let name = name.strip_prefix('$').unwrap_or(name);
            if doc.is_null() {
                service = service.with_variable(name, None);
                continue;
            }
            let text = format_json(doc, false);
            let named = Named::Variable(root.to_owned(), name.to_owned(), text);
            let loaded = self.read(named, root, &mut notes, |within| {
                let (schema, report) = load_schema_in_within(root, doc, within)?;
                Ok((schema, report, format!("variable ${name}")))
            });
            service = match loaded {
                Ok(schema) => service.with_variable_schema(name, schema),
                Err(e) => {
                    problems.push(format!("variable ${name}: {e}"));
                    service.with_variable(name, None)
                }
            };
        }
        for decl in &settings.functions {
            let mut decl = decl.clone();
            if decl.name.starts_with('$') {
                decl.name.remove(0);
            }
            service = service.with_function(decl);
        }
        if !settings.result_type.is_empty() {
            service = service.with_result_type(settings.result_type.iter().copied());
        }
        if let Some(path) = &settings.context_path {
            // One that is no path declares a context of which nothing is known.
            if let Err(e) = LanguageService::check_context_path(path) {
                problems.push(format!("contextPath {e}"));
            }
            service = service.with_context_path(path);
        }
        Made {
            service,
            problems,
            notes,
        }
    }

    /// The schema that `named` names, relative to `root`. The first time, `load` reads it, with what
    /// its notes call it, from the files in the folder it is given, if any, and `notes` takes them.
    fn read(
        &mut self,
        named: Named,
        root: &Path,
        notes: &mut Vec<String>,
        load: impl FnOnce(Option<&Path>) -> Result<(Schema, LoadReport, String), String>,
    ) -> Result<Arc<Schema>, String> {
        if let Some(read) = self.read.get(&named) {
            return read.clone();
        }
        let within = (self.trust == Trust::Untrusted).then_some(root);
        let read = load(within).map(|(schema, report, what)| {
            notes.extend(self::notes(&what, &report));
            Arc::new(schema)
        });
        self.read.insert(named, read.clone());
        read
    }
}

/// What the settings of a file take of the stack to be read by `serde`, a recursion over the
/// schemas of their variables, as deep as the file may nest (1,000 levels): 0.7 MiB in a release
/// build, and 2 in a debug one.
const ROOM: usize = 4 << 20;

/// Reads a configuration object (`{"<pattern>": {settings}}`) whose paths are relative to `root`.
pub fn parse(value: &Value, root: &Path) -> Result<Vec<Entry>, String> {
    let Value::Object(map) = value else {
        return Err("the configuration must be an object of patterns".into());
    };
    map.iter()
        .map(|(pattern, settings)| {
            for (old, new) in RENAMED {
                if settings.get(old).is_some() {
                    return Err(format!(
                        "pattern {pattern:?}: the setting `{old}` is now `{new}`"
                    ));
                }
            }
            // A derived `Deserialize` would take an array for its fields in order.
            let read = || FromObject::<Settings>::deserialize(settings);
            let read = with_headroom(ROOM, read).ok_or("the stack has no room for the settings")?;
            Ok(Entry {
                root: root.to_owned(),
                pattern: Pattern::new(pattern).map_err(|e| format!("pattern {pattern:?}: {e}"))?,
                settings: read.map_err(|e| format!("pattern {pattern:?}: {e}"))?.0,
            })
        })
        .collect()
}

/// Reads `jlens.json` in `root`. A missing file is an empty configuration.
pub fn load(root: &Path) -> Result<Vec<Entry>, String> {
    load_with(root, Trust::Trusted)
}

/// Reads `jlens.json` in `root` as [`load`] does, and when `trust` is [`Trust::Untrusted`],
/// only if the file, its symbolic links resolved, is inside `root`: a link that leads out is an
/// error, whether there is a file at its end or not.
pub fn load_with(root: &Path, trust: Trust) -> Result<Vec<Entry>, String> {
    let path = root.join(FILE_NAME);
    let file = match trust {
        Trust::Trusted => std::fs::metadata(&path).map(|_| Ok(path.clone())),
        Trust::Untrusted => Folder::new(root).and_then(|folder| {
            let file = folder.file(&path)?;
            Ok(file.ok_or_else(|| folder.outside(&path)))
        }),
    };
    match file {
        Ok(file) => read_configuration(&path, &file?, root),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Reads the configuration in the file `path`, whose paths are relative to `root`, as [`load`]
/// reads `jlens.json`: only a regular file of at most [`MAX_FILE_BYTES`] is read.
pub fn load_file(path: &Path, root: &Path) -> Result<Vec<Entry>, String> {
    read_configuration(path, path, root)
}

/// Reads the configuration in `file`, the one that `path` names, as [`load_file`] does.
fn read_configuration(path: &Path, file: &Path, root: &Path) -> Result<Vec<Entry>, String> {
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let text = read_text(file).map_err(|e| failed(&e))?;
    let value = parse_json(&text).map_err(|e| failed(&e))?;
    let entries = parse(&value, root).map_err(|e| failed(&e));
    drop_json(value);
    entries
}

/// The first entry whose pattern matches `path`, with its index. A [`Finder`] finds those of many
/// paths.
pub fn find<'e>(entries: &'e [Entry], path: &Path) -> Option<(usize, &'e Entry)> {
    let index = Finder::new(entries).find(path)?;
    Some((index, &entries[index]))
}

/// Finds which of some entries applies to a file. It looks a pattern that is one path up, so that an
/// entry for each of many files does not have each compared with all.
#[derive(Debug, Clone, Default)]
pub struct Finder {
    folders: Vec<Patterns>,
}

/// The patterns of the entries relative to one folder.
#[derive(Debug, Clone)]
struct Patterns {
    root: PathBuf,
    /// The first entry of each path that is a pattern, by its [`pattern::key`].
    paths: HashMap<String, usize>,
    /// The entries whose pattern has a wildcard, in their order.
    wild: Vec<(usize, pattern::Pattern)>,
}

/// Whether two names that differ in case are two files.
const CASE_SENSITIVE: bool = !cfg!(windows);

impl Finder {
    /// Finds among `entries`, which it tells by their index.
    pub fn new(entries: &[Entry]) -> Finder {
        let mut folders: Vec<Patterns> = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            // Those of one configuration are all relative to its folder.
            if folders.last().is_none_or(|last| last.root != entry.root) {
                folders.push(Patterns {
                    root: entry.root.clone(),
                    paths: HashMap::new(),
                    wild: Vec::new(),
                });
            }
            let Some(folder) = folders.last_mut() else {
                continue;
            };
            let text = entry.pattern.as_str();
            match pattern::one_path(text, CASE_SENSITIVE) {
                Some(path) => {
                    folder.paths.entry(path).or_insert(index);
                }
                None => folder.wild.push((index, pattern::Pattern::new(text))),
            }
        }
        Finder { folders }
    }

    /// The index of the first entry whose pattern matches `path`.
    pub fn find(&self, path: &Path) -> Option<usize> {
        self.folders.iter().find_map(|folder| folder.find(path))
    }
}

impl Patterns {
    fn find(&self, path: &Path) -> Option<usize> {
        let relative = relative_to(path, &self.root)?;
        let names = relative.components();
        let names: Vec<_> = names.map(|c| c.as_os_str().to_string_lossy()).collect();
        let relative = names.join("/");
        let named = self.paths.get(&pattern::key(&relative, CASE_SENSITIVE));
        let relative: Vec<char> = relative.chars().collect();
        let before = |index: usize| named.is_none_or(|named| index < *named);
        let mut wild = (self.wild.iter()).take_while(|(index, _)| before(*index));
        wild.find(|(_, pattern)| pattern.matches(&relative, CASE_SENSITIVE))
            .map(|(index, _)| index)
            .or(named)
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::json;

    /// A folder's URI ends with one slash, the root's too (roadmap 0.38 #26).
    #[test]
    fn a_folder_uri_ends_with_one_slash() {
        let (folder, root, expected, expected_root) = if cfg!(windows) {
            (r"C:\work", r"C:\", "file:///C:/work/", "file:///C:/")
        } else {
            ("/work", "/", "file:///work/", "file:///")
        };
        assert_eq!(folder_uri(Path::new(folder)), expected);
        assert_eq!(folder_uri(Path::new(root)), expected_root);
        assert_eq!(folder_uri(Path::new("work")), "");
    }

    #[test]
    fn the_result_type_and_the_context_path_are_declared() {
        let root = Path::new("/work");
        let entries = parse(
            &json!({
                "conditions/*.jsonata": {"resultType": "boolean"},
                "items/*.jsonata": {"resultType": ["number", "string"], "contextPath": "items[]"},
                "*.jsonata": {}
            }),
            root,
        )
        .unwrap();
        let schema = Schema::infer(&[json!({"total": 1, "items": [{"price": 2}]})]);
        let codes = |entry: &Entry, text: &str| -> Vec<String> {
            let service = entry
                .declare(LanguageService::new(Some(schema.clone())))
                .service;
            service
                .diagnostics(text)
                .into_iter()
                .map(|d| d.code)
                .collect()
        };
        assert_eq!(entries[0].settings.result_type, [JsonType::Boolean]);
        assert_eq!(codes(&entries[0], "total"), ["W0212"]);
        assert_eq!(codes(&entries[0], "total > 1"), [""; 0]);
        assert_eq!(codes(&entries[1], "price"), [""; 0]);
        assert_eq!(codes(&entries[1], "total"), ["W0201", "W0214"]);
        assert_eq!(codes(&entries[1], "price > 1"), ["W0212"]);
        assert_eq!(codes(&entries[2], "total"), [""; 0]);
    }

    /// One that is no path is a problem of the configuration, and not the document's root
    /// (0.40 #60).
    #[test]
    fn a_context_path_that_is_no_path_is_a_problem() {
        let settings = |path: &str| {
            let schema = json!({"type": "object", "properties": {"items": {"type": "array"}}});
            let schema = jlens_schema::Schema::from_json_schema(&schema).unwrap();
            let entries = parse(
                &json!({"*.jsonata": {"contextPath": path}}),
                Path::new("/work"),
            );
            let service = LanguageService::new(Some(schema));
            entries.unwrap()[0]
                .settings
                .declare(service, Path::new("/work"))
        };
        let made = settings("items..price");
        assert_eq!(made.problems.len(), 1, "{:?}", made.problems);
        assert!(made.problems[0].starts_with("contextPath `items..price` is not a path"));
        assert!(made.service.diagnostics("price").is_empty());
        assert!(settings("items[].price").problems.is_empty());
    }

    #[test]
    fn patterns_match_paths_relative_to_the_root() {
        let root = Path::new("/work");
        let entries = parse(
            &json!({
                "rules/*.jsonata": {"variables": {"minimum": {"type": "number"}}},
                "**/*.jsonata": {}
            }),
            root,
        )
        .unwrap();
        let index = |p: &str| find(&entries, &root.join(p)).map(|(i, _)| i);
        assert_eq!(index("rules/a.jsonata"), Some(0));
        assert_eq!(index("rules/deep/a.jsonata"), Some(1));
        assert_eq!(index("a.jsonata"), Some(1));
        assert_eq!(index("a.json"), None);
        assert_eq!(
            find(&entries, Path::new("/elsewhere/a.jsonata")).map(|(i, _)| i),
            None
        );
    }

    /// The first entry whose pattern the `glob` crate matches with the path.
    fn one_by_one(entries: &[Entry], path: &Path) -> Option<usize> {
        let options = glob::MatchOptions {
            case_sensitive: CASE_SENSITIVE,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        };
        entries.iter().position(|entry| {
            relative_to(path, &entry.root).is_some_and(|relative| {
                let names = relative.components();
                let names: Vec<_> = names.map(|c| c.as_os_str().to_string_lossy()).collect();
                entry.pattern.matches_with(&names.join("/"), options)
            })
        })
    }

    proptest! {
        /// A pattern that is one path is looked up, and the others asked in turn, up to it.
        #[test]
        fn a_finder_finds_the_first_entry_that_matches(
            patterns in prop::collection::vec((0..2_usize, "([ab]|B|é|/|\\*|\\*\\*/|\\?|\\[ab\\]|\\.){0,5}"), 0..12),
            path in "([ab]|B|é|/|\\.){0,5}",
            outside in any::<bool>(),
        ) {
            let roots = [Path::new("/work"), Path::new("/work/a")];
            let entries: Vec<Entry> = patterns
                .iter()
                .filter_map(|(root, pattern)| Some(Entry {
                    root: roots[*root].to_owned(),
                    pattern: Pattern::new(pattern).ok()?,
                    settings: Settings::default(),
                }))
                .collect();
            let folder = if outside { "/works" } else { "/work" };
            let path = PathBuf::from(format!("{folder}/{path}"));
            prop_assert_eq!(Finder::new(&entries).find(&path), one_by_one(&entries, &path));
        }
    }

    /// Each of the entries of a thousand rules read the schema that they all name, and kept it
    /// (0.41 #20).
    #[test]
    fn a_schema_is_read_once_for_all_the_entries_that_name_it() {
        let root = std::env::temp_dir().join(format!("jlens-lsp-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("order.json");
        let order = json!({"properties": {
            "total": {"type": "number"},
            "customer": {"$ref": "missing.json"}
        }, "additionalProperties": false});
        std::fs::write(&path, order.to_string()).unwrap();
        let settings = json!({"schema": "order.json", "variables": {"o": {"$ref": "order.json"}}});
        let entries = parse(
            &json!({"a.jsonata": settings, "b.jsonata": settings}),
            &root,
        )
        .unwrap();
        let wrong = |made: &Made| {
            let diagnostics = made
                .service
                .diagnostics("total + totl + $o.total + $o.totl");
            let spans = diagnostics.into_iter().map(|d| (d.code, d.span.start));
            spans.collect::<Vec<_>>()
        };
        let expected = [("W0201".to_owned(), 8), ("W0201".to_owned(), 29)];

        let mut schemas = Schemas::new(Trust::Trusted);
        let first = schemas.service(&entries[0]);
        std::fs::remove_file(&path).unwrap();
        let second = schemas.service(&entries[1]);
        for made in [&first, &second] {
            assert_eq!(made.problems, [""; 0]);
            assert_eq!(wrong(made), expected);
        }
        // What the load did not follow is told once, for the schema and for the variable's.
        assert_eq!(first.notes.len(), 2, "{:?}", first.notes);
        assert_eq!(second.notes, [""; 0]);
        // One declared to a service of another schema reads no file for it.
        let other = Schema::infer(&[json!({"totl": 1, "total": 2})]);
        let declared = schemas.declare(&entries[1], LanguageService::new(Some(other)));
        assert_eq!(wrong(&declared), expected[1..]);
        // Read anew, it is not there.
        let anew = Schemas::new(Trust::Trusted).service(&entries[1]);
        assert_eq!(anew.problems.len(), 1, "{:?}", anew.problems);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Windows PowerShell writes a byte order mark, and UTF-16 for `>`: "expected value at line 1
    /// column 1" was all that told of the first (0.41 #20).
    #[test]
    fn files_are_read_whatever_their_mark() {
        let root = std::env::temp_dir().join(format!("jlens-lsp-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let utf8 = |text: &str| format!("\u{feff}{text}").into_bytes();
        let utf16 = |text: &str| -> Vec<u8> {
            let units = utf8(text);
            let units = std::str::from_utf8(&units).unwrap().encode_utf16();
            units.flat_map(u16::to_le_bytes).collect()
        };
        let configuration = r#"{"*.jsonata": {"schema": "order.json"}}"#;
        let schema = r#"{"properties": {"preço": {}}, "additionalProperties": false}"#;
        for write in [&utf8 as &dyn Fn(&str) -> Vec<u8>, &utf16] {
            std::fs::write(root.join(FILE_NAME), write(configuration)).unwrap();
            std::fs::write(root.join("order.json"), write(schema)).unwrap();
            let made = load(&root).unwrap()[0].service();
            assert_eq!(made.problems, [""; 0]);
            assert_eq!(made.service.diagnostics("preço"), []);
            assert_eq!(made.service.diagnostics("preco")[0].code, "W0201");
        }
        std::fs::write(root.join(FILE_NAME), b"{\n\"\xe9\": {}}").unwrap();
        let told = load(&root).unwrap_err();
        assert!(told.ends_with("invalid UTF-8 at line 2 column 2"), "{told}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_configurations_are_reported() {
        let root = Path::new("/work");
        assert!(parse(&json!([]), root).is_err());
        let err = parse(&json!({"*.jsonata": {"schemas": "x"}}), root).unwrap_err();
        assert!(err.contains("schemas"), "{err}");
        for result in [json!("text"), json!([]), json!(["boolean", 1]), json!(true)] {
            let err = parse(&json!({"*.jsonata": {"resultType": result}}), root).unwrap_err();
            assert!(err.contains("resultType"), "{err}");
        }
        // The names of 0.34 are refused with the names since.
        for (old, new) in [("result", "resultType"), ("context", "contextPath")] {
            let err = parse(&json!({"*.jsonata": {old: "boolean"}}), root).unwrap_err();
            assert!(err.contains(&format!("`{old}` is now `{new}`")), "{err}");
        }
        assert!(parse(&json!({"[": {}}), root).is_err());
        // An array was taken for the settings in their order, and so was a function's; one with
        // no name was completed as `$` (0.40 #62).
        for settings in [
            json!(["order.schema.json"]),
            json!([]),
            json!({"functions": [["tax", "<n:n>"]]}),
            json!({"functions": [{"signature": "<n:n>"}]}),
            json!({"functions": [{"name": "$"}]}),
        ] {
            let err = parse(&json!({"*.jsonata": settings}), root).unwrap_err();
            assert!(err.contains("*.jsonata"), "{err}");
        }
    }

    /// A schema written from samples nests two levels of JSON text for each level of their
    /// fields. One of 63 nested objects was refused as nested too deep: in a file, in a document
    /// a `$ref` leads to, and in `jlens.json` (0.41 #16).
    #[test]
    fn a_schema_as_deep_as_its_samples_is_read() {
        fn run() {
            let root = std::env::temp_dir().join(format!("jlens-lsp-deep-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
            let sample = (0..80).fold(json!("x"), |inside, _| json!({ "a": inside }));
            let written = Schema::infer(&[sample]).to_json_schema();
            let deep = jlens_core::format_json(&written, false);
            write("deep.json", &deep);
            write(
                "order.json",
                r#"{"properties": {"deep": {"$ref": "deep.json"}}}"#,
            );
            write(
                FILE_NAME,
                &format!(
                    r#"{{"*.jsonata": {{"schema": "order.json", "variables": {{"v": {deep}}}}}}}"#
                ),
            );
            let last = "a.".repeat(62);
            let (schema, _) = load_schema(&root.join("deep.json")).unwrap();
            assert!(schema.shape_at(&format!("{last}a")).is_some());
            let made = load(&root).unwrap()[0].service();
            assert_eq!((made.problems, made.notes), (Vec::new(), Vec::new()));
            for value in ["deep", "$v"] {
                let codes = |field: &str| -> Vec<String> {
                    let read = format!("{value}.{last}{field}");
                    let diagnostics = made.service.diagnostics(&read);
                    diagnostics.into_iter().map(|d| d.code).collect()
                };
                assert_eq!((codes("a"), codes("b")), (vec![], vec!["W0201".to_owned()]));
            }

            // As deep as the text may be, in keywords that are not read.
            let most = format!(r#"{{"default": {}1{}}}"#, "[".repeat(996), "]".repeat(996));
            write("order.json", &most);
            write(
                FILE_NAME,
                &format!(
                    r#"{{"*.jsonata": {{"schema": "order.json", "variables": {{"v": {most}}}}}}}"#
                ),
            );
            let entries = load(&root).unwrap();
            assert!(entries[0].service().problems.is_empty());
            drop(entries);
            write(FILE_NAME, &format!("[{most},{}", "[".repeat(1_000)));
            assert!(load(&root).unwrap_err().contains("more than 1000 levels"));
            let _ = std::fs::remove_dir_all(&root);
        }
        // The stack of a process's first thread on Windows.
        let thread = std::thread::Builder::new().stack_size(1 << 20);
        thread.spawn(run).unwrap().join().unwrap();
    }

    /// Only regular files of at most `MAX_FILE_BYTES` are read (roadmap 0.39 #27): a device
    /// would block the server, or fill its memory.
    #[test]
    fn only_regular_files_of_a_bounded_size_are_read() {
        let root = std::env::temp_dir().join(format!("jlens-lsp-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("jlens.json")).unwrap();
        let err = load(&root).unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        std::fs::remove_dir(root.join("jlens.json")).unwrap();
        assert_eq!(load(&root).unwrap().len(), 0, "a missing file is empty");

        let large = std::fs::File::create(root.join("large.json")).unwrap();
        large.set_len(MAX_FILE_BYTES + 1).unwrap();
        drop(large);
        let err = load_schema(&root.join("large.json")).unwrap_err();
        assert!(err.contains("larger than 32 MiB"), "{err}");
        let _ = std::fs::remove_dir_all(&root);

        #[cfg(unix)]
        let device = "/dev/zero";
        #[cfg(windows)]
        let device = "CON";
        #[cfg(any(unix, windows))]
        assert!(load_schema(Path::new(device)).is_err());
    }

    /// Only plain relative paths are read, and a load reads a bounded total (0.39 #50).
    #[test]
    fn paths_are_plain_relative_and_a_load_is_bounded() {
        for path in ["a.json", "./s/a.json", "../shared/a.json"] {
            assert!(plain_relative(Path::new(path)).is_ok(), "{path}");
        }
        let mut refused = vec!["/etc/a.json"];
        if cfg!(windows) {
            refused.extend([
                r"C:\a.json",
                "C:a.json",
                r"\\server\share\a.json",
                r"\\.\pipe\p",
                r"\\?\C:\a.json",
                "a.json:stream",
                "s/D:/a.json",
            ]);
        }
        for path in refused {
            assert!(plain_relative(Path::new(path)).is_err(), "{path}");
        }

        let root = std::env::temp_dir().join(format!("jlens-lsp-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::write(root.join("work/a.json"), r#"{"type": "string"}"#).unwrap();
        std::fs::write(root.join("b.json"), r#"{"type": "number"}"#).unwrap();
        let mut reader = Reader::new(None).unwrap();
        reader.left = 30;
        assert!(reader.read(&root.join("work/a.json")).is_ok());
        let err = reader.read(&root.join("b.json")).unwrap_err();
        assert!(err.contains("more than 64 MiB in all"), "{err}");

        let work = root.join("work");
        let mut reader = Reader::new(Some(&work)).unwrap();
        assert!(reader.beside(&work, Some("a.json")).unwrap().is_some());
        assert_eq!(reader.beside(&work, Some("../b.json")).unwrap(), None);
        assert_eq!(
            reader
                .beside(&work, Some("../work/a.json"))
                .unwrap()
                .map(|_| ()),
            Some(())
        );
        let err = reader.read(&work.join("../b.json")).unwrap_err();
        assert!(err.contains("outside the folder"), "{err}");
        // A symbolic link inside the folder to a file outside it is not read.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("b.json"), work.join("link.json")).unwrap();
            let err = reader.read(&work.join("link.json")).unwrap_err();
            assert!(err.contains("outside the folder"), "{err}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// In a workspace that is not trusted, a path outside is refused by its names before the
    /// file system is asked about it, whether its file exists or not, and `jlens.json` is read
    /// only from inside the folder (roadmap 0.40 #36).
    #[test]
    fn untrusted_workspaces_read_nothing_outside() {
        let root = std::env::temp_dir().join(format!("jlens-lsp-untrusted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(root.join("secret.json"), r#"{"*.jsonata": {"token": 1}}"#).unwrap();
        let mut reader = Reader::new(Some(&work)).unwrap();
        for name in ["secret.json", "missing.json"] {
            let err = reader.read(&work.join("..").join(name)).unwrap_err();
            assert!(err.contains("outside the folder"), "{err}");
        }

        std::fs::write(work.join(FILE_NAME), r#"{"*.jsonata": {}}"#).unwrap();
        assert_eq!(load_with(&work, Trust::Untrusted).unwrap().len(), 1);
        std::fs::remove_file(work.join(FILE_NAME)).unwrap();
        assert!(load_with(&work, Trust::Untrusted).unwrap().is_empty());
        // A link to a file outside: read when trusted, refused when not.
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(root.join("secret.json"), work.join(FILE_NAME));
        #[cfg(windows)]
        let linked =
            std::os::windows::fs::symlink_file(root.join("secret.json"), work.join(FILE_NAME));
        // Windows makes links only for an administrator or in developer mode.
        if linked.is_ok() {
            let err = load_with(&work, Trust::Trusted).unwrap_err();
            assert!(err.contains("token"), "{err}");
            let err = load_with(&work, Trust::Untrusted).unwrap_err();
            assert!(err.contains("outside the folder"), "{err}");
            assert!(!err.contains("token"), "{err}");
            // Whether the file is there or not is not told (0.40 #61).
            std::fs::remove_file(root.join("secret.json")).unwrap();
            assert!(load_with(&work, Trust::Trusted).unwrap().is_empty());
            assert_eq!(load_with(&work, Trust::Untrusted).unwrap_err(), err);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Makes `link` lead to the folder `target`: a symbolic link, and on Windows a junction,
    /// which anyone may make there.
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let mklink = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                // Its separators are its own, and a `/` is an option.
                .args([link, target].map(|path| path.components().collect::<PathBuf>()))
                .output()
                .unwrap();
            assert!(mklink.status.success(), "{mklink:?}");
        }
    }

    /// In a workspace that is not trusted, a `$ref` through a link that leads out of the folder
    /// is not followed, whether there is a file at its end or not, and leaves its place unknown
    /// and no other; one through a link that stays inside is followed (0.40 #61).
    #[test]
    fn a_link_out_of_an_untrusted_workspace_is_not_followed() {
        let root = std::env::temp_dir().join(format!("jlens-lsp-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join("work");
        std::fs::create_dir_all(work.join("shared/deep")).unwrap();
        std::fs::create_dir_all(root.join("outside")).unwrap();
        let field = r#"{"type": "object", "properties": {"known": {"type": "string"}}}"#;
        for file in [
            "outside/there.json",
            "work/shared/deep/a.json",
            "work/b.json",
        ] {
            std::fs::write(root.join(file), field).unwrap();
        }
        link_folder(&root.join("outside"), &work.join("out"));
        // Through another link, and back in by the way out.
        link_folder(&work.join("out"), &work.join("again"));
        link_folder(&root, &work.join("above"));
        link_folder(&work.join("shared"), &work.join("in"));
        link_folder(&work.join("in/deep"), &work.join("chain"));
        link_folder(&work.join("gone"), &work.join("nowhere"));
        // A link that leads to itself.
        std::fs::create_dir(work.join("loop")).unwrap();
        link_folder(&work.join("loop"), &work.join("other"));
        std::fs::remove_dir(work.join("loop")).unwrap();
        link_folder(&work.join("other"), &work.join("loop"));

        let folder = Folder::new(&work).unwrap();
        let file = |path: &str| folder.file(&work.join(path));
        for path in [
            "out/there.json",
            "out/missing.json",
            "out",
            "again/there.json",
            "again/missing.json",
            "above/outside/there.json",
            "../outside/there.json",
            "../missing.json",
            "..",
        ] {
            assert_eq!(file(path).unwrap(), None, "{path}");
        }
        let a = folder.real.join("shared").join("deep").join("a.json");
        for path in [
            "shared/deep/a.json",
            "in/deep/a.json",
            "chain/a.json",
            "../work/in/deep/a.json",
            "./shared/../in/deep/./a.json",
        ] {
            assert_eq!(file(path).unwrap().as_ref(), Some(&a), "{path}");
        }
        // As the system reads it: on Windows, `..` takes back the name of the link.
        let back = file("chain/../../b.json");
        match cfg!(windows) {
            true => assert_eq!(back.unwrap(), None),
            false => assert_eq!(back.unwrap(), Some(folder.real.join("b.json"))),
        }
        assert!(file("nowhere/a.json").is_err());
        assert!(file("loop/a.json").is_err());
        // A relative link, which a junction is not: what is not there would be an error, were it
        // looked for.
        #[cfg(unix)]
        for (link, target) in [("up", "../outside"), ("up-in", "shared/../../missing")] {
            std::os::unix::fs::symlink(target, work.join(link)).unwrap();
            assert_eq!(
                file(&format!("{link}/missing.json")).unwrap(),
                None,
                "{link}"
            );
        }

        let schema = r#"{"type": "object", "properties": {
            "a": {"$ref": "in/deep/a.json"}, "b": {"$ref": "b.json"},
            "there": {"$ref": "out/there.json"}, "missing": {"$ref": "out/missing.json"},
            "loop": {"$ref": "loop/a.json"}}}"#;
        std::fs::write(work.join("order.json"), schema).unwrap();
        let path = work.join("order.json");
        let (schema, report) = load_schema_within(&path, Some(&work)).unwrap();
        let unresolved: Vec<&str> = (report.unresolved.iter())
            .map(|u| u.reference.as_str())
            .collect();
        assert_eq!(
            unresolved,
            ["out/there.json", "out/missing.json", "loop/a.json"]
        );
        let service = LanguageService::new(Some(schema));
        let warned = service.diagnostics("[a.other, b.other, there.other, missing.other, other]");
        assert_eq!(warned.len(), 3, "{warned:?}");
        // The schema's own file, through a link: refused, there or not.
        for name in ["out/there.json", "out/missing.json"] {
            let err = load_schema_within(&work.join(name), Some(&work)).unwrap_err();
            assert!(err.contains("outside the folder"), "{err}");
        }
        assert!(load_schema_within(&work.join("chain/a.json"), Some(&work)).is_ok());
        // Trusted, every link is followed.
        let (_, report) = load_schema(&path).unwrap();
        assert_eq!(report.unresolved.len(), 2, "{report:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_tuples_share_one_note() {
        let tuple = json!({"prefixItems": [{"type": "number"}]});
        let schema = |count: usize| {
            let properties: serde_json::Map<String, Value> = (0..count)
                .map(|i| (format!("p{i}"), tuple.clone()))
                .collect();
            json!({"properties": properties})
        };
        let note = |count: usize| {
            let (_, report) = SchemaLoader::new().load(&schema(count)).unwrap();
            notes("schema s.json", &report)
        };
        assert_eq!(note(0), [""; 0]);
        assert_eq!(
            note(2),
            [
                "schema s.json: 2 tuple(s) say nothing of the items after them, at \
              #/properties/p0, #/properties/p1: their items are checked only at a literal \
              index inside the tuple"
            ]
        );
        let many = note(5);
        assert_eq!(many.len(), 1);
        assert!(
            many[0].contains("at #/properties/p0, #/properties/p1, #/properties/p2 and 2 more:"),
            "{many:?}"
        );
    }

    #[test]
    fn simplified_schemas_share_one_note() {
        // A closed tuple nested 25 deep repeats its positions past the load's budget.
        let mut nested = json!({"type": "string"});
        for _ in 0..25 {
            nested = json!({"type": "array", "prefixItems": [nested], "items": false});
        }
        let (_, report) = SchemaLoader::new().load(&nested).unwrap();
        let notes = notes("schema s.json", &report);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("repeat their parts past the load's budget, at #/prefixItems/0"));
        assert!(
            notes[0].contains(" more: the copies are left out"),
            "{notes:?}"
        );
    }

    #[test]
    fn services_report_their_problems() {
        let entries = parse(
            &json!({"*": {
                "schema": "missing.json",
                "variables": {"$limit": {"type": "number"}, "bad": 7, "any": null, "$$x": null},
                "functions": [{"name": "$rate", "summary": "A rate"}, {"name": "$$f"}]
            }}),
            Path::new("/work"),
        )
        .unwrap();
        let Made {
            service,
            problems,
            notes,
        } = entries[0].service();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert_eq!(notes, [""; 0]);
        let labels: Vec<String> = service
            .complete("$", 1)
            .items
            .into_iter()
            .map(|i| i.label)
            .collect();
        // A name loses one `$` at most: `$$x` is the variable `$x` (0.40 #10).
        for expected in ["$limit", "$bad", "$any", "$rate", "$$x", "$$f"] {
            assert!(
                labels.iter().any(|l| l == expected),
                "{expected} in {labels:?}"
            );
        }
    }
}
