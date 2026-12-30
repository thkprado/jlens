//! The server: the message loop, the open documents and the requests.

use std::any::Any;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use jlens_schema::{CompletionKind, LanguageService};
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, RequestId, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidChangeWorkspaceFolders, DidCloseTextDocument,
    DidOpenTextDocument, DidSaveTextDocument, Exit, LogMessage, Notification as _,
    PublishDiagnostics, ShowMessage,
};
use lsp_types::request::{
    Completion, HoverRequest, RegisterCapability, Request as _, SignatureHelpRequest,
};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    Diagnostic, DiagnosticSeverity, DidChangeTextDocumentParams, DidChangeWatchedFilesParams,
    DidChangeWatchedFilesRegistrationOptions, DidChangeWorkspaceFoldersParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    Documentation, FileSystemWatcher, GlobPattern, Hover, HoverContents, HoverParams,
    HoverProviderCapability, InitializeParams, LogMessageParams, MarkupContent, MarkupKind,
    MessageType, NumberOrString, ParameterInformation, ParameterLabel, PositionEncodingKind,
    PublishDiagnosticsParams, Registration, RegistrationParams, ServerCapabilities, ServerInfo,
    ShowMessageParams, SignatureHelp, SignatureHelpOptions, SignatureHelpParams,
    SignatureInformation, TextDocumentSyncCapability, TextDocumentSyncKind, TextEdit, Uri,
    WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities,
};
use serde_json::Value;

use crate::config::{self, Entry, Finder, Schemas, Trust};
use crate::text::{Encoding, LineIndex, apply_changes};

/// The error type of the server.
pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// The error [`run`] ends with when the client sends `exit` before `shutdown`; the protocol asks
/// the server's process to exit with code 1 then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExitBeforeShutdown;

impl std::fmt::Display for ExitBeforeShutdown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the client asked the server to exit before shutting it down")
    }
}

impl std::error::Error for ExitBeforeShutdown {}

struct Document {
    text: String,
    version: i32,
}

/// Where a document's language service comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    /// An entry of the initialization options.
    Init(usize),
    /// An entry of the `jlens.json` of a workspace folder.
    Folder(usize, usize),
    /// No configuration applies.
    Default,
}

/// The entries of a configuration, with what finds the one that applies to a document.
#[derive(Default)]
struct Configured {
    entries: Vec<Entry>,
    finder: Finder,
}

impl From<Vec<Entry>> for Configured {
    fn from(entries: Vec<Entry>) -> Self {
        let finder = Finder::new(&entries);
        Configured { entries, finder }
    }
}

struct Server<'c> {
    connection: &'c Connection,
    encoding: Encoding,
    /// The workspace folders, each with its `jlens.json`.
    folders: Vec<(PathBuf, Configured)>,
    /// The initialization options, relative to the first folder.
    init: Configured,
    documents: HashMap<Uri, Document>,
    services: HashMap<Source, LanguageService>,
    /// The schemas of the services, read once for them all.
    schemas: Schemas,
    next_request: i32,
    trust: Trust,
}

/// Runs the server on `connection` until the client asks it to exit: answers `initialize`, then
/// handles requests and notifications.
///
/// A request that panics is answered with an `InternalError`, and a notification that panics is
/// logged: the server keeps running. The panic is printed to the standard error, which clients
/// show in their log.
///
/// An `exit` notification before the `shutdown` request ends the server with
/// [`ExitBeforeShutdown`].
pub fn run(connection: &Connection) -> Result<(), Error> {
    run_with(connection, Trust::Trusted)
}

/// Runs the server as [`run`] does, reading the configurations and their schemas as `trust`
/// allows: when [`Trust::Untrusted`], only from files inside the workspace folder whose
/// configuration names them, `jlens.json` included, for a workspace the editor does not trust.
pub fn run_with(connection: &Connection, trust: Trust) -> Result<(), Error> {
    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params)?;
    let encoding = negotiate_encoding(&params);
    let capabilities = capabilities(encoding);
    connection.initialize_finish(
        id,
        serde_json::json!({
            "capabilities": capabilities,
            "serverInfo": ServerInfo {
                name: "jlens".into(),
                version: Some(env!("CARGO_PKG_VERSION").into()),
            },
        }),
    )?;

    let mut server = Server {
        connection,
        encoding,
        folders: folders(&params),
        init: Configured::default(),
        documents: HashMap::new(),
        services: HashMap::new(),
        schemas: Schemas::new(trust),
        next_request: 0,
        trust,
    };
    if let Some(options) = params
        .initialization_options
        .clone()
        .filter(|o| !o.is_null())
    {
        let root = server.folders.first().map_or_else(
            || std::env::current_dir().unwrap_or_default(),
            |(r, _)| r.clone(),
        );
        match config::parse(&options, &root) {
            Ok(entries) => server.init = entries.into(),
            Err(e) => server.warn(format!("jlens initialization options: {e}"))?,
        }
    }
    server.load_folders()?;
    if supports_watching(&params) {
        server.watch_configuration()?;
    }

    for message in &connection.receiver {
        match message {
            Message::Request(request) => {
                if connection.handle_shutdown(&request)? {
                    return Ok(());
                }
                let (id, method) = (request.id.clone(), request.method.clone());
                // A panic leaves the server's state usable: the documents hold the text of the
                // last change, and the services are only read.
                let response = catch_unwind(AssertUnwindSafe(|| server.request(request)))
                    .unwrap_or_else(|panic| {
                        Response::new_err(
                            id,
                            ErrorCode::InternalError as i32,
                            format!("jlens: {method} failed: {}", panic_message(&*panic)),
                        )
                    });
                connection.sender.send(response.into())?;
            }
            Message::Notification(notification) => {
                if notification.method == Exit::METHOD {
                    return Err(ExitBeforeShutdown.into());
                }
                let method = notification.method.clone();
                match catch_unwind(AssertUnwindSafe(|| server.notification(notification))) {
                    Ok(result) => result?,
                    Err(panic) => server.send_notification::<LogMessage>(LogMessageParams {
                        typ: MessageType::ERROR,
                        message: format!("jlens: {method} failed: {}", panic_message(&*panic)),
                    })?,
                }
            }
            Message::Response(_) => {}
        }
    }
    Ok(())
}

/// The message a panic was raised with.
fn panic_message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic without a message")
}

/// UTF-8 when the client offers it, UTF-16 (the protocol's default) otherwise.
fn negotiate_encoding(params: &InitializeParams) -> Encoding {
    let offered = params
        .capabilities
        .general
        .as_ref()
        .and_then(|g| g.position_encodings.as_ref());
    match offered {
        Some(kinds) if kinds.contains(&PositionEncodingKind::UTF8) => Encoding::Utf8,
        _ => Encoding::Utf16,
    }
}

fn capabilities(encoding: Encoding) -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(match encoding {
            Encoding::Utf8 => PositionEncodingKind::UTF8,
            Encoding::Utf16 => PositionEncodingKind::UTF16,
        }),
        text_document_sync: Some(TextDocumentSyncCapability::Kind(
            TextDocumentSyncKind::INCREMENTAL,
        )),
        completion_provider: Some(CompletionOptions {
            // A quote opens a string literal, where the values of an enumeration are completed.
            trigger_characters: Some([".", "$", "[", "`", "\"", "'"].map(String::from).to_vec()),
            ..Default::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".into(), ",".into()]),
            retrigger_characters: None,
            work_done_progress_options: Default::default(),
        }),
        // Folders added to or removed from the workspace are followed, each with its
        // `jlens.json`.
        workspace: Some(WorkspaceServerCapabilities {
            workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                supported: Some(true),
                change_notifications: Some(lsp_types::OneOf::Left(true)),
            }),
            file_operations: None,
        }),
        ..Default::default()
    }
}

/// The workspace folders, or the root of the workspace for older clients.
fn folders(params: &InitializeParams) -> Vec<(PathBuf, Configured)> {
    #[allow(deprecated)] // `root_uri` is how clients without workspace folders send the root.
    let uris: Vec<&Uri> = match &params.workspace_folders {
        Some(folders) if !folders.is_empty() => folders.iter().map(|f| &f.uri).collect(),
        _ => params.root_uri.iter().collect(),
    };
    uris.into_iter()
        .filter_map(path_of)
        .map(|path| (path, Configured::default()))
        .collect()
}

fn supports_watching(params: &InitializeParams) -> bool {
    params
        .capabilities
        .workspace
        .as_ref()
        .and_then(|w| w.did_change_watched_files.as_ref())
        .and_then(|d| d.dynamic_registration)
        .unwrap_or(false)
}

/// The file system path of a `file:` URI.
fn path_of(uri: &Uri) -> Option<PathBuf> {
    crate::uri::path_of(uri.as_str())
}

/// Whether two folders are one: on Windows, whatever the case of their names.
fn same_folder(a: &Path, b: &Path) -> bool {
    config::relative_to(a, b).is_some_and(|rest| rest.as_os_str().is_empty())
        && config::relative_to(b, a).is_some()
}

impl Server<'_> {
    fn send_notification<N: lsp_types::notification::Notification>(
        &self,
        params: N::Params,
    ) -> Result<(), Error> {
        let notification = Notification::new(N::METHOD.into(), params);
        self.connection.sender.send(notification.into())?;
        Ok(())
    }

    fn warn(&self, message: String) -> Result<(), Error> {
        self.send_notification::<ShowMessage>(ShowMessageParams {
            typ: MessageType::WARNING,
            message,
        })
    }

    /// Reads the `jlens.json` of every folder and forgets the services built from the previous
    /// configuration.
    fn load_folders(&mut self) -> Result<(), Error> {
        let mut problems = Vec::new();
        let trust = self.trust;
        for (root, configured) in &mut self.folders {
            let entries = config::load_with(root, trust).unwrap_or_else(|e| {
                problems.push(e);
                Vec::new()
            });
            *configured = entries.into();
        }
        self.services.clear();
        self.schemas = Schemas::new(trust);
        for problem in problems {
            self.warn(problem)?;
        }
        Ok(())
    }

    /// Asks the client to report changes to JSON files: configurations and schemas.
    fn watch_configuration(&mut self) -> Result<(), Error> {
        let options = DidChangeWatchedFilesRegistrationOptions {
            watchers: vec![FileSystemWatcher {
                glob_pattern: GlobPattern::String("**/*.json".into()),
                kind: None,
            }],
        };
        let params = RegistrationParams {
            registrations: vec![Registration {
                id: "jlens-watch-json".into(),
                method: DidChangeWatchedFiles::METHOD.into(),
                register_options: Some(serde_json::to_value(options)?),
            }],
        };
        self.next_request += 1;
        let request = Request::new(
            RequestId::from(format!("jlens-{}", self.next_request)),
            RegisterCapability::METHOD.into(),
            params,
        );
        self.connection.sender.send(request.into())?;
        Ok(())
    }

    /// The language service of a document, built on first use from the configuration entry that
    /// matches its path.
    fn service(&mut self, uri: &Uri) -> Result<&LanguageService, Error> {
        let path = path_of(uri);
        let source = path.as_deref().map_or(Source::Default, |path| {
            if let Some(i) = self.init.finder.find(path) {
                return Source::Init(i);
            }
            for (f, (_, configured)) in self.folders.iter().enumerate() {
                if let Some(i) = configured.finder.find(path) {
                    return Source::Folder(f, i);
                }
            }
            Source::Default
        });
        if !self.services.contains_key(&source) {
            let made = match source {
                Source::Init(i) => self.schemas.service(&self.init.entries[i]),
                Source::Folder(f, i) => self.schemas.service(&self.folders[f].1.entries[i]),
                Source::Default => config::Made {
                    service: LanguageService::new(None),
                    problems: Vec::new(),
                    notes: Vec::new(),
                },
            };
            for problem in made.problems.into_iter().chain(made.notes) {
                self.warn(problem)?;
            }
            self.services.insert(source, made.service);
        }
        Ok(&self.services[&source])
    }

    fn publish_diagnostics(&mut self, uri: &Uri) -> Result<(), Error> {
        let Some(document) = self.documents.get(uri) else {
            return Ok(());
        };
        let (text, version) = (document.text.clone(), document.version);
        let encoding = self.encoding;
        let diagnostics = self.service(uri)?.diagnostics(&text);
        let index = LineIndex::new(&text, encoding);
        let diagnostics = diagnostics
            .into_iter()
            .map(|d| Diagnostic {
                range: index.range(d.span),
                severity: Some(match d.severity {
                    jlens_core::Severity::Error => DiagnosticSeverity::ERROR,
                    jlens_core::Severity::Warning => DiagnosticSeverity::WARNING,
                }),
                code: Some(NumberOrString::String(d.code)),
                source: Some("jlens".into()),
                message: d.message,
                ..Default::default()
            })
            .collect();
        self.send_notification::<PublishDiagnostics>(PublishDiagnosticsParams {
            uri: uri.clone(),
            diagnostics,
            version: Some(version),
        })
    }

    /// The parameters of a notification; malformed ones are logged and the notification ignored.
    fn params<P: serde::de::DeserializeOwned>(
        &self,
        notification: Notification,
        method: &str,
    ) -> Result<Option<P>, Error> {
        match notification.extract::<P>(method) {
            Ok(params) => Ok(Some(params)),
            Err(e) => {
                self.send_notification::<LogMessage>(LogMessageParams {
                    typ: MessageType::ERROR,
                    message: format!("jlens: invalid {method} notification: {e}"),
                })?;
                Ok(None)
            }
        }
    }

    fn notification(&mut self, notification: Notification) -> Result<(), Error> {
        match notification.method.as_str() {
            DidOpenTextDocument::METHOD => {
                let Some(params) = self.params::<DidOpenTextDocumentParams>(
                    notification,
                    DidOpenTextDocument::METHOD,
                )?
                else {
                    return Ok(());
                };
                let uri = params.text_document.uri;
                self.documents.insert(
                    uri.clone(),
                    Document {
                        text: params.text_document.text,
                        version: params.text_document.version,
                    },
                );
                self.publish_diagnostics(&uri)
            }
            DidChangeTextDocument::METHOD => {
                let Some(params) = self.params::<DidChangeTextDocumentParams>(
                    notification,
                    DidChangeTextDocument::METHOD,
                )?
                else {
                    return Ok(());
                };
                let uri = params.text_document.uri;
                let encoding = self.encoding;
                if let Some(document) = self.documents.get_mut(&uri) {
                    apply_changes(&mut document.text, params.content_changes, encoding);
                    document.version = params.text_document.version;
                }
                self.publish_diagnostics(&uri)
            }
            DidCloseTextDocument::METHOD => {
                let Some(params) = self.params::<DidCloseTextDocumentParams>(
                    notification,
                    DidCloseTextDocument::METHOD,
                )?
                else {
                    return Ok(());
                };
                self.documents.remove(&params.text_document.uri);
                self.send_notification::<PublishDiagnostics>(PublishDiagnosticsParams {
                    uri: params.text_document.uri,
                    diagnostics: Vec::new(),
                    version: None,
                })
            }
            DidSaveTextDocument::METHOD => {
                let Some(params) = self.params::<DidSaveTextDocumentParams>(
                    notification,
                    DidSaveTextDocument::METHOD,
                )?
                else {
                    return Ok(());
                };
                if params.text_document.uri.as_str().ends_with(".json") {
                    self.reload()?;
                }
                Ok(())
            }
            DidChangeWatchedFiles::METHOD => {
                let Some(_) = self.params::<DidChangeWatchedFilesParams>(
                    notification,
                    DidChangeWatchedFiles::METHOD,
                )?
                else {
                    return Ok(());
                };
                self.reload()
            }
            DidChangeWorkspaceFolders::METHOD => {
                let Some(params) = self.params::<DidChangeWorkspaceFoldersParams>(
                    notification,
                    DidChangeWorkspaceFolders::METHOD,
                )?
                else {
                    return Ok(());
                };
                let removed: Vec<PathBuf> = (params.event.removed.iter())
                    .filter_map(|f| path_of(&f.uri))
                    .collect();
                self.folders
                    .retain(|(root, _)| !removed.iter().any(|r| same_folder(r, root)));
                for path in params.event.added.iter().filter_map(|f| path_of(&f.uri)) {
                    if !self
                        .folders
                        .iter()
                        .any(|(root, _)| same_folder(root, &path))
                    {
                        self.folders.push((path, Configured::default()));
                    }
                }
                self.reload()
            }
            #[cfg(test)]
            tests::PANIC => panic!("a test panic"),
            _ => Ok(()),
        }
    }

    /// Reloads the configuration (and, through it, the schemas), and checks the open documents
    /// again.
    fn reload(&mut self) -> Result<(), Error> {
        self.load_folders()?;
        let uris: Vec<Uri> = self.documents.keys().cloned().collect();
        for uri in uris {
            self.publish_diagnostics(&uri)?;
        }
        Ok(())
    }

    fn request(&mut self, request: Request) -> Response {
        let id = request.id.clone();
        let result = match request.method.as_str() {
            Completion::METHOD => request
                .extract::<CompletionParams>(Completion::METHOD)
                .map_err(|e| e.to_string())
                .and_then(|(_, p)| self.completion(p))
                .and_then(to_value),
            HoverRequest::METHOD => request
                .extract::<HoverParams>(HoverRequest::METHOD)
                .map_err(|e| e.to_string())
                .and_then(|(_, p)| self.hover(p))
                .and_then(to_value),
            SignatureHelpRequest::METHOD => request
                .extract::<SignatureHelpParams>(SignatureHelpRequest::METHOD)
                .map_err(|e| e.to_string())
                .and_then(|(_, p)| self.signature_help(p))
                .and_then(to_value),
            #[cfg(test)]
            tests::PANIC => panic!("a test panic"),
            method => {
                return Response::new_err(
                    id,
                    ErrorCode::MethodNotFound as i32,
                    format!("unsupported request: {method}"),
                );
            }
        };
        match result {
            Ok(value) => Response::new_ok(id, value),
            Err(message) => Response::new_err(id, ErrorCode::InvalidParams as i32, message),
        }
    }

    /// The text of an open document, and its language service.
    fn document(&mut self, uri: &Uri) -> Result<Option<(String, &LanguageService)>, String> {
        let Some(document) = self.documents.get(uri) else {
            return Ok(None);
        };
        let text = document.text.clone();
        let service = self.service(uri).map_err(|e| e.to_string())?;
        Ok(Some((text, service)))
    }

    fn completion(
        &mut self,
        params: CompletionParams,
    ) -> Result<Option<CompletionResponse>, String> {
        let position = params.text_document_position.position;
        let encoding = self.encoding;
        let Some((text, service)) =
            self.document(&params.text_document_position.text_document.uri)?
        else {
            return Ok(None);
        };
        let index = LineIndex::new(&text, encoding);
        let completions = service.complete(&text, index.offset(position));
        let range = index.range(completions.range);
        // The quote the replaced text opens with, if any.
        let opening = text[completions.range.start..]
            .chars()
            .next()
            .filter(|c| matches!(c, '\'' | '"'));
        let items = completions
            .items
            .into_iter()
            .enumerate()
            .map(|(rank, item)| CompletionItem {
                // VS Code filters the items on the text of the range they replace, which may
                // start with a backquote or a quote that the label has not.
                // A string completed in `'` may be inserted in `"` (`'it` gives `"it's"`): the
                // filter text opens with the quote typed.
                filter_text: match (opening, item.insert_text.chars().next()) {
                    (Some(typed), Some(quote @ ('\'' | '"'))) if typed != quote => {
                        Some(format!("{typed}{}", &item.insert_text[1..]))
                    }
                    _ => (item.insert_text != item.label).then(|| item.insert_text.clone()),
                },
                label: item.label,
                kind: Some(match item.kind {
                    CompletionKind::Field => CompletionItemKind::FIELD,
                    CompletionKind::Variable => CompletionItemKind::VARIABLE,
                    CompletionKind::Function => CompletionItemKind::FUNCTION,
                    CompletionKind::Keyword => CompletionItemKind::KEYWORD,
                    CompletionKind::Operator => CompletionItemKind::OPERATOR,
                    CompletionKind::Value => CompletionItemKind::ENUM_MEMBER,
                }),
                detail: item.detail,
                documentation: item
                    .documentation
                    .map(markdown)
                    .map(Documentation::MarkupContent),
                // The service ranks its items: keep its order.
                sort_text: Some(format!("{rank:05}")),
                text_edit: Some(TextEdit::new(range, item.insert_text).into()),
                ..Default::default()
            })
            .collect();
        Ok(Some(CompletionResponse::Array(items)))
    }

    fn hover(&mut self, params: HoverParams) -> Result<Option<Hover>, String> {
        let position = params.text_document_position_params.position;
        let encoding = self.encoding;
        let Some((text, service)) =
            self.document(&params.text_document_position_params.text_document.uri)?
        else {
            return Ok(None);
        };
        let index = LineIndex::new(&text, encoding);
        Ok(service
            .hover(&text, index.offset(position))
            .map(|hover| Hover {
                contents: HoverContents::Markup(markdown(hover.contents)),
                range: Some(index.range(hover.range)),
            }))
    }

    fn signature_help(
        &mut self,
        params: SignatureHelpParams,
    ) -> Result<Option<SignatureHelp>, String> {
        let position = params.text_document_position_params.position;
        let encoding = self.encoding;
        let Some((text, service)) =
            self.document(&params.text_document_position_params.text_document.uri)?
        else {
            return Ok(None);
        };
        let index = LineIndex::new(&text, encoding);
        let Some(help) = service.signature_help(&text, index.offset(position)) else {
            return Ok(None);
        };
        let label = format!("{}({})", help.name, help.params.join(", "));
        let mut documentation = help.summary;
        if !help.signature.is_empty() {
            documentation = format!("`{}`\n\n{documentation}", help.signature);
        }
        Ok(Some(SignatureHelp {
            signatures: vec![SignatureInformation {
                label,
                documentation: Some(Documentation::MarkupContent(markdown(documentation))),
                parameters: Some(
                    help.params
                        .into_iter()
                        .map(|p| ParameterInformation {
                            label: ParameterLabel::Simple(p),
                            documentation: None,
                        })
                        .collect(),
                ),
                active_parameter: None,
            }],
            active_signature: Some(0),
            active_parameter: Some(help.active_param as u32),
        }))
    }
}

fn markdown(value: String) -> MarkupContent {
    MarkupContent {
        kind: MarkupKind::Markdown,
        value,
    }
}

fn to_value<T: serde::Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The method of the request and the notification that panic, in tests only.
    pub(super) const PANIC: &str = "jlens/testPanic";

    #[test]
    fn a_panic_is_answered_and_the_server_keeps_running() {
        let (server, client) = Connection::memory();
        let handle = std::thread::spawn(move || run(&server));
        let mut next = 0;
        let logged = std::cell::Cell::new(false);
        let mut request = |method: &str, params: Value| {
            next += 1;
            let request = Request::new(RequestId::from(next), method.into(), params);
            client.sender.send(request.into()).unwrap();
            loop {
                match client.receiver.recv().unwrap() {
                    Message::Response(response) => return response,
                    Message::Notification(n) if n.method == LogMessage::METHOD => {
                        assert!(n.params["message"].as_str().unwrap().contains(PANIC));
                        logged.set(true);
                    }
                    _ => {}
                }
            }
        };
        let notify = |method: &str, params: Value| {
            let notification = Notification::new(method.into(), params);
            client.sender.send(notification.into()).unwrap();
        };

        request("initialize", serde_json::json!({"capabilities": {}}));
        notify("initialized", serde_json::json!({}));
        let error = request(PANIC, Value::Null).response_result.unwrap_err();
        assert_eq!(error.code, ErrorCode::InternalError as i32);
        assert!(error.message.contains("a test panic"), "{}", error.message);

        // After a notification that panics too, the server still answers.
        notify(PANIC, Value::Null);
        let uri = "file:///panic.jsonata";
        notify(
            DidOpenTextDocument::METHOD,
            serde_json::json!({
                "textDocument": {"uri": uri, "languageId": "jsonata", "version": 1, "text": "$sum"},
            }),
        );
        let hover = request(
            HoverRequest::METHOD,
            serde_json::json!({
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 2},
            }),
        );
        assert!(hover.response_result.unwrap()["contents"].is_object());
        assert!(logged.get(), "the panicking notification is logged");

        request("shutdown", Value::Null);
        notify("exit", Value::Null);
        handle.join().unwrap().unwrap();
    }
}
