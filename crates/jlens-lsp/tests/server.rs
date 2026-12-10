//! The server end to end: a client talks to it over an in-memory connection.

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use jlens_lsp::config::Trust;
use lsp_server::{Connection, Message, Notification, Request, RequestId, Response};
use serde_json::{Value, json};

struct Client {
    connection: Connection,
    server: Option<JoinHandle<Result<(), jlens_lsp::Error>>>,
    next_id: i32,
    /// Notifications received while waiting for responses.
    notifications: Vec<Notification>,
}

/// A workspace folder in the temporary directory, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("jlens-lsp-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn write(&self, relative: &str, contents: &str) {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn uri(&self, relative: &str) -> String {
        uri(&self.0.join(relative))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn uri(path: &Path) -> String {
    url::Url::from_file_path(path).unwrap().to_string()
}

fn order_schema() -> String {
    let schema = jlens_schema::Schema::infer(&[json!({
        "customer": {"login": "alice", "name": "Acme"},
        "items": [{"code": "1", "type": "apparel", "unitPrice": 10.5, "quantity": 2}]
    })]);
    schema.to_json_schema().to_string()
}

impl Client {
    /// Starts a server on this workspace folder and initializes it with these client
    /// capabilities and options.
    fn start(folder: Option<&Path>, capabilities: Value, options: Value) -> (Client, Value) {
        Client::start_with(folder, capabilities, options, Trust::Trusted)
    }

    /// Starts a server as [`Client::start`] does, reading schemas as `trust` allows.
    fn start_with(
        folder: Option<&Path>,
        capabilities: Value,
        options: Value,
        trust: Trust,
    ) -> (Client, Value) {
        let (server, connection) = Connection::memory();
        let handle = std::thread::spawn(move || jlens_lsp::run_with(&server, trust));
        let mut client = Client {
            connection,
            server: Some(handle),
            next_id: 0,
            notifications: Vec::new(),
        };
        let folders = match folder {
            Some(f) => json!([{"uri": uri(f), "name": "work"}]),
            None => Value::Null,
        };
        let result = client.request(
            "initialize",
            json!({
                "capabilities": capabilities,
                "workspaceFolders": folders,
                "initializationOptions": options,
            }),
        );
        client.notify("initialized", json!({}));
        (client, result.expect("initialize succeeds"))
    }

    fn notify(&self, method: &str, params: Value) {
        let notification = Notification::new(method.into(), params);
        self.connection.sender.send(notification.into()).unwrap();
    }

    fn recv(&self) -> Message {
        self.connection
            .receiver
            .recv_timeout(Duration::from_secs(10))
            .expect("a message from the server")
    }

    /// Sends a request and waits for its response, keeping the notifications that arrive.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, (i32, String)> {
        self.next_id += 1;
        let id = RequestId::from(self.next_id);
        let request = Request::new(id.clone(), method.into(), params);
        self.connection.sender.send(request.into()).unwrap();
        loop {
            match self.recv() {
                Message::Response(Response {
                    id: rid,
                    response_result,
                }) if rid == id => return response_result.map_err(|e| (e.code, e.message)),
                Message::Response(_) => {}
                Message::Notification(n) => self.notifications.push(n),
                // Requests from the server, such as `client/registerCapability`, succeed.
                Message::Request(r) => {
                    let response = Response::new_ok(r.id, Value::Null);
                    self.connection.sender.send(response.into()).unwrap();
                }
            }
        }
    }

    /// Waits for the next diagnostics published for `uri`.
    fn diagnostics(&mut self, uri: &str) -> Vec<(String, String, Value)> {
        let matches = |n: &Notification| {
            n.method == "textDocument/publishDiagnostics" && n.params["uri"] == uri
        };
        let notification = match self.notifications.iter().position(matches) {
            Some(i) => self.notifications.remove(i),
            None => loop {
                match self.recv() {
                    Message::Notification(n) if matches(&n) => break n,
                    Message::Notification(n) => self.notifications.push(n),
                    Message::Request(r) => {
                        let response = Response::new_ok(r.id, Value::Null);
                        self.connection.sender.send(response.into()).unwrap();
                    }
                    Message::Response(_) => {}
                }
            },
        };
        notification.params["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                (
                    d["code"].as_str().unwrap().to_owned(),
                    d["message"].as_str().unwrap().to_owned(),
                    d["range"].clone(),
                )
            })
            .collect()
    }

    fn open(&mut self, uri: &str, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": uri, "languageId": "jsonata", "version": 1, "text": text}}),
        );
    }

    fn at(&mut self, method: &str, uri: &str, line: u32, character: u32) -> Value {
        self.request(
            method,
            json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": character}}),
        )
        .unwrap()
    }

    /// The messages the server showed.
    fn shown(&self) -> Vec<&str> {
        self.notifications
            .iter()
            .filter(|n| n.method == "window/showMessage")
            .map(|n| n.params["message"].as_str().unwrap())
            .collect()
    }

    fn shutdown(mut self) {
        self.request("shutdown", Value::Null).unwrap();
        self.notify("exit", Value::Null);
        let result = self.server.take().unwrap().join().unwrap();
        assert!(result.is_ok(), "{result:?}");
    }
}

fn range(start: (u32, u32), end: (u32, u32)) -> Value {
    json!({"start": {"line": start.0, "character": start.1}, "end": {"line": end.0, "character": end.1}})
}

fn labels(completion: &Value) -> Vec<&str> {
    completion
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect()
}

#[test]
fn negotiates_the_position_encoding() {
    let (client, result) = Client::start(None, json!({}), Value::Null);
    let capabilities = &result["capabilities"];
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    assert_eq!(capabilities["textDocumentSync"], 2);
    assert_eq!(result["serverInfo"]["name"], "jlens");
    client.shutdown();

    let (client, result) = Client::start(
        None,
        json!({"general": {"positionEncodings": ["utf-8", "utf-16"]}}),
        Value::Null,
    );
    assert_eq!(result["capabilities"]["positionEncoding"], "utf-8");
    client.shutdown();
}

#[test]
fn diagnostics_follow_the_document() {
    let folder = Folder::new("diagnostics");
    folder.write("schemas/order.json", &order_schema());
    folder.write(
        "jlens.json",
        r#"{"rules/**/*.jsonata": {"schema": "schemas/order.json"}}"#,
    );
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);

    let rule = folder.uri("rules/a.jsonata");
    client.open(&rule, "'é' & customer.Login");
    let diagnostics = client.diagnostics(&rule);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let (code, message, at) = &diagnostics[0];
    assert_eq!(code, "W0201");
    assert!(message.contains("did you mean `login`"), "{message}");
    assert_eq!(*at, range((0, 15), (0, 20)), "UTF-16 range");

    // An incremental change fixes the field.
    client.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": rule, "version": 2},
            "contentChanges": [{"range": range((0, 15), (0, 16)), "text": "l"}]
        }),
    );
    assert!(client.diagnostics(&rule).is_empty());

    // Files that no pattern matches are checked without a schema.
    let other = folder.uri("other.jsonata");
    client.open(&other, "customer.Login +");
    let codes: Vec<String> = client
        .diagnostics(&other)
        .into_iter()
        .map(|d| d.0)
        .collect();
    assert_eq!(codes, ["S0207"]);

    client.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": rule}}),
    );
    assert!(client.diagnostics(&rule).is_empty());
    client.shutdown();
}

#[test]
fn completion_of_enumerated_values() {
    let folder = Folder::new("values");
    folder.write(
        "status.json",
        r#"{"type": "object", "properties": {"status": {"enum": ["open", "closed"]}}}"#,
    );
    folder.write("jlens.json", r#"{"*.jsonata": {"schema": "status.json"}}"#);
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "'𝄞' & (status = \"cl\")");
    client.diagnostics(&rule);

    let completion = client.at("textDocument/completion", &rule, 0, 20);
    assert_eq!(labels(&completion), ["\"closed\""]);
    // The literal is not in this quote, but the filter text opens with it.
    assert_eq!(completion[0]["filterText"], Value::Null);
    let item = &completion[0];
    assert_eq!(item["kind"], 20, "an enum member");
    // The whole literal is replaced, in UTF-16 units.
    assert_eq!(item["textEdit"]["range"], range((0, 17), (0, 21)));
    assert_eq!(item["textEdit"]["newText"], "\"closed\"");
}

#[test]
fn completion_hover_and_signature_help() {
    let folder = Folder::new("completion");
    folder.write("order.json", &order_schema());
    folder.write(
        "jlens.json",
        r#"{"*.jsonata": {
            "schema": "order.json",
            "variables": {"minimum": {"type": "number"}},
            "functions": [{"name": "shipping", "signature": "<ns:n>", "params": ["weight", "region"], "summary": "Shipping cost"}]
        }}"#,
    );
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "(\n  '𝄞' & items[type = 'x'].unit\n)");
    client.diagnostics(&rule);

    let completion = client.at("textDocument/completion", &rule, 1, 31);
    assert_eq!(labels(&completion), ["unitPrice"]);
    let item = &completion[0];
    assert_eq!(item["kind"], 5, "a field");
    assert_eq!(
        item["textEdit"]["range"],
        range((1, 27), (1, 31)),
        "UTF-16 range"
    );
    assert_eq!(item["textEdit"]["newText"], "unitPrice");
    assert_eq!(item["detail"], "number");

    // Variables and declared functions; the service's order is kept.
    client.notify(
        "textDocument/didChange",
        json!({"textDocument": {"uri": rule, "version": 2}, "contentChanges": [{"text": "$s"}]}),
    );
    let completion = client.at("textDocument/completion", &rule, 0, 2);
    let found = labels(&completion);
    assert_eq!(found[0], "$shipping", "{found:?}");
    let sort: Vec<&str> = completion
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["sortText"].as_str().unwrap())
        .collect();
    assert!(sort.is_sorted(), "{sort:?}");

    client.notify(
        "textDocument/didChange",
        json!({"textDocument": {"uri": rule, "version": 3}, "contentChanges": [{"text": "$shipping(2, customer.login)"}]}),
    );
    let hover = client.at("textDocument/hover", &rule, 0, 3);
    assert_eq!(hover["contents"]["kind"], "markdown");
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("Shipping cost"),
        "{hover}"
    );
    assert_eq!(hover["range"], range((0, 0), (0, 9)));
    let hover = client.at("textDocument/hover", &rule, 0, 24);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .starts_with("`login`: string"),
        "{hover}"
    );

    let help = client.at("textDocument/signatureHelp", &rule, 0, 13);
    assert_eq!(
        help["signatures"][0]["label"],
        "$shipping($weight, $region)"
    );
    assert_eq!(help["activeParameter"], 1);
    assert!(
        help["signatures"][0]["documentation"]["value"]
            .as_str()
            .unwrap()
            .contains("<ns:n>")
    );
    assert_eq!(
        client.at("textDocument/signatureHelp", &rule, 0, 0),
        Value::Null
    );

    // Declared functions are known, and checked against their signature.
    let calls = folder.uri("calls.jsonata");
    client.open(
        &calls,
        "$shipping(2, 'eu') + $shiping(2, 'eu') + $shipping(2)",
    );
    let codes: Vec<String> = client
        .diagnostics(&calls)
        .into_iter()
        .map(|d| d.0)
        .collect();
    assert_eq!(codes, ["W0202", "W0203"]);
    client.shutdown();
}

#[test]
fn utf8_positions_when_negotiated() {
    let (mut client, _) = Client::start(
        None,
        json!({"general": {"positionEncodings": ["utf-8"]}}),
        Value::Null,
    );
    let doc = "untitled:rule";
    client.open(doc, "'é' & $upp");
    client.diagnostics(doc);
    let completion = client.at("textDocument/completion", doc, 0, 11);
    assert_eq!(labels(&completion), ["$uppercase"]);
    assert_eq!(completion[0]["textEdit"]["range"], range((0, 7), (0, 11)));
    client.shutdown();
}

#[test]
fn the_configuration_is_reloaded_when_it_changes() {
    let folder = Folder::new("reload");
    folder.write("order.json", &order_schema());
    let (mut client, _) = Client::start(
        Some(&folder.0),
        json!({"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}}),
        Value::Null,
    );
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "customer.Login");
    assert!(client.diagnostics(&rule).is_empty(), "no schema yet");

    folder.write("jlens.json", r#"{"*.jsonata": {"schema": "order.json"}}"#);
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": folder.uri("jlens.json"), "type": 1}]}),
    );
    let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
    assert_eq!(codes, ["W0201"]);

    // A broken configuration is reported, and leaves the files without settings.
    folder.write("jlens.json", "{oops");
    client.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": folder.uri("jlens.json"), "type": 2}]}),
    );
    assert!(client.diagnostics(&rule).is_empty());
    let warning = client
        .notifications
        .iter()
        .find(|n| n.method == "window/showMessage")
        .expect("a warning");
    assert!(
        warning.params["message"]
            .as_str()
            .unwrap()
            .contains("jlens.json"),
        "{:?}",
        warning.params
    );
    client.shutdown();
}

/// Folders added to the workspace bring their `jlens.json`, and removed ones take it away
/// (roadmap 0.39 #27).
#[test]
fn workspace_folders_are_followed() {
    let first = Folder::new("folders-first");
    let second = Folder::new("folders-second");
    second.write("order.json", &order_schema());
    second.write("jlens.json", r#"{"*.jsonata": {"schema": "order.json"}}"#);
    let (mut client, result) = Client::start(Some(&first.0), json!({}), Value::Null);
    assert_eq!(
        result["capabilities"]["workspace"]["workspaceFolders"],
        json!({"supported": true, "changeNotifications": true})
    );
    let rule = second.uri("rule.jsonata");
    client.open(&rule, "customer.Login");
    assert!(client.diagnostics(&rule).is_empty(), "not in a folder yet");

    let folder = json!([{"uri": uri(&second.0), "name": "second"}]);
    client.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event": {"added": folder, "removed": []}}),
    );
    let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
    assert_eq!(codes, ["W0201"]);

    client.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event": {"added": [], "removed": folder}}),
    );
    assert!(client.diagnostics(&rule).is_empty(), "the folder is gone");
    client.shutdown();
}

/// A schema that is not a regular file is reported, and not read: a device would block the
/// server (roadmap 0.39 #27).
#[cfg(unix)]
#[test]
fn a_device_is_not_read_as_a_schema() {
    let folder = Folder::new("device");
    // An absolute path is refused (0.39 #50): this one climbs to the root.
    let climb = "../".repeat(folder.0.components().count());
    folder.write(
        "jlens.json",
        &format!(r#"{{"*.jsonata": {{"schema": "{climb}dev/zero"}}}}"#),
    );
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "customer.Login");
    assert!(client.diagnostics(&rule).is_empty());
    let warning = (client.notifications.iter())
        .find(|n| n.method == "window/showMessage")
        .expect("a warning");
    let message = warning.params["message"].as_str().unwrap();
    assert!(message.contains("not a regular file"), "{message}");
    client.shutdown();
}

#[test]
fn initialization_options_configure_files_too() {
    let folder = Folder::new("options");
    folder.write("order.json", &order_schema());
    folder.write("jlens.json", r#"{"*.jsonata": {}}"#);
    let options =
        json!({"special/*.jsonata": {"schema": "order.json", "variables": {"$limit": null}}});
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), options);
    let rule = folder.uri("special/rule.jsonata");
    client.open(&rule, "customer.Login > $limit");
    let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
    assert_eq!(codes, ["W0201"], "the options come before jlens.json");
    let completion = client.at("textDocument/completion", &rule, 0, 23);
    assert!(labels(&completion).contains(&"$limit"));
    client.shutdown();
}

/// `fixtures/workspace` is checked by the CLI tests of `jlens check` too: both find the same
/// problems through its `jlens.json`.
#[test]
fn the_workspace_fixture_is_checked_as_by_the_cli() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("fixtures/workspace");
    let (mut client, _) = Client::start(Some(&root), json!({}), Value::Null);
    let mut codes = |name: &str| {
        let path = root.join(name);
        let uri = uri(&path);
        client.open(&uri, &std::fs::read_to_string(&path).unwrap());
        let codes: Vec<String> = client.diagnostics(&uri).into_iter().map(|d| d.0).collect();
        codes
    };
    assert!(codes("rules/discount.jsonata").is_empty());
    assert_eq!(codes("rules/mistakes.jsonata"), ["W0201", "W0204", "W0202"]);
    // The expected result type and the context of `jlens.json`.
    assert!(codes("conditions/large.jsonata").is_empty());
    assert_eq!(codes("conditions/vip.jsonata"), ["W0214"]);
    assert!(codes("lines/subtotal.jsonata").is_empty());
    assert_eq!(codes("lines/label.jsonata"), ["W0212"]);
    client.shutdown();
}

#[test]
fn unknown_and_invalid_requests_fail_cleanly() {
    let (mut client, _) = Client::start(None, json!({}), Value::Null);
    let (code, _) = client
        .request("textDocument/definition", json!({}))
        .unwrap_err();
    assert_eq!(code, -32601, "method not found");
    let (code, _) = client
        .request("textDocument/completion", json!({"oops": 1}))
        .unwrap_err();
    assert_eq!(code, -32602, "invalid params");
    // Documents that are not open have nothing to offer.
    assert_eq!(
        client.at("textDocument/hover", "file:///nowhere.jsonata", 0, 0),
        Value::Null
    );
    // Changes to documents that are not open, and unknown notifications, are ignored.
    client.notify(
        "textDocument/didChange",
        json!({"textDocument": {"uri": "file:///nowhere.jsonata", "version": 2}, "contentChanges": [{"text": "x"}]}),
    );
    client.notify("$/unknown", json!({}));
    // Malformed notifications are reported, and do not stop the server.
    client.notify("textDocument/didOpen", json!({"textDocument": 1}));
    // Positions past the end of the text are clamped.
    client.open("untitled:a", "items");
    client.diagnostics("untitled:a");
    assert!(client.request(
        "textDocument/completion",
        json!({"textDocument": {"uri": "untitled:a"}, "position": {"line": 99, "character": 99}}),
    )
    .is_ok());
    client.shutdown();
}

/// A `$ref` to a file is followed from the schema's folder, a variable's from the
/// configuration's, and what is not followed is shown once (roadmap 0.33 #10).
#[test]
fn a_schema_follows_the_files_beside_it() {
    let folder = Folder::new("references");
    folder.write(
        "schemas/order.json",
        r#"{"$id": "https://example.com/s/order.json", "type": "object", "properties": {
            "customer": {"$ref": "../shared/common.json#/$defs/person"},
            "carrier": {"$ref": "carrier.json"},
            "point": {"type": "array", "prefixItems": [{"type": "number"}]}}}"#,
    );
    folder.write(
        "shared/common.json",
        r#"{"$defs": {"person": {"type": "object", "properties": {"name": {"type": "string"}}}}}"#,
    );
    folder.write(
        "jlens.json",
        r#"{"*.jsonata": {"schema": "schemas/order.json",
            "variables": {"buyer": {"$ref": "shared/common.json#/$defs/person"}}}}"#,
    );
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "customer.nme & $buyer.nme & carrier.anything");
    let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
    assert_eq!(codes, ["W0201", "W0201"]);
    let shown: Vec<&str> = client
        .notifications
        .iter()
        .filter(|n| n.method == "window/showMessage")
        .map(|n| n.params["message"].as_str().unwrap())
        .collect();
    // And the schema's tuple, which says nothing of the items after it (roadmap 0.35 #6).
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(
        shown[0].contains("https://example.com/s/carrier.json"),
        "{shown:?}"
    );
    assert!(
        shown[1].contains("1 tuple(s)") && shown[1].contains("#/properties/point"),
        "{shown:?}"
    );
    client.shutdown();
}

#[test]
fn completion_filters_on_the_text_it_replaces() {
    let folder = Folder::new("filter");
    folder.write("order.json", &order_schema());
    folder.write("jlens.json", r#"{"*.jsonata": {"schema": "order.json"}}"#);
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    // VS Code filters the items on the text of the range they replace: the backquote is part
    // of it, so the filter text has it too.
    client.open(&rule, "`cust");
    client.diagnostics(&rule);
    let completion = client.at("textDocument/completion", &rule, 0, 5);
    let item = &completion[0];
    assert_eq!(item["label"], "customer");
    assert_eq!(item["textEdit"]["range"], range((0, 0), (0, 5)));
    assert_eq!(item["filterText"], "`customer`");
    client.shutdown();
}

#[test]
fn a_schema_in_a_parent_folder_follows_the_files_beside_it() {
    let folder = Folder::new("parent");
    folder.write(
        "shared/order.json",
        r#"{"type": "object", "properties": {"customer": {"$ref": "../shared/common.json#/$defs/person"}}}"#,
    );
    folder.write(
        "shared/common.json",
        r#"{"$defs": {"person": {"type": "object", "properties": {"name": {"type": "string"}}}}}"#,
    );
    folder.write(
        "work/jlens.json",
        r#"{"*.jsonata": {"schema": "../shared/order.json"}}"#,
    );
    let work = folder.0.join("work");
    let (mut client, _) = Client::start(Some(&work), json!({}), Value::Null);
    let rule = uri(&work.join("rule.jsonata"));
    client.open(&rule, "customer.nme");
    let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
    assert_eq!(codes, ["W0201"]);
    let shown: Vec<&Value> = client
        .notifications
        .iter()
        .filter(|n| n.method == "window/showMessage")
        .map(|n| &n.params["message"])
        .collect();
    assert!(shown.is_empty(), "{shown:?}");
    client.shutdown();
}

/// Windows paths differ in case only where they name the same file.
#[cfg(windows)]
#[test]
fn a_folder_matches_its_files_whatever_their_case() {
    let folder = Folder::new("Case");
    folder.write("order.json", &order_schema());
    folder.write(
        "jlens.json",
        r#"{"Rules/*.jsonata": {"schema": "order.json"}}"#,
    );
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let path = folder.0.join("rules").join("rule.jsonata");
    let lower = PathBuf::from(path.to_string_lossy().to_lowercase());
    let rule = uri(&lower);
    client.open(&rule, "customer.nme");
    let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
    assert_eq!(codes, ["W0201"]);
    client.shutdown();
}

/// A string completed in `'` that holds a `'` is inserted in `"`: VS Code filters on the text
/// it replaces, `'it`, so the filter text opens with `'` (0.39 #50).
#[test]
fn a_value_in_the_other_quote_is_filtered_on_the_quote_typed() {
    let folder = Folder::new("other-quote");
    folder.write(
        "status.json",
        r#"{"type": "object", "properties": {"status": {"enum": ["it's", "its"]}}}"#,
    );
    folder.write("jlens.json", r#"{"*.jsonata": {"schema": "status.json"}}"#);
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "status = 'it");
    client.diagnostics(&rule);
    let completion = client.at("textDocument/completion", &rule, 0, 12);
    assert_eq!(labels(&completion), ["\"it's\"", "'its'"]);
    assert_eq!(completion[0]["filterText"], "'it's\"");
    assert_eq!(completion[0]["textEdit"]["newText"], "\"it's\"");
    assert_eq!(completion[1]["filterText"], Value::Null);
    client.shutdown();
}

/// A configuration's paths are relative: an absolute schema path is reported and not read
/// (0.39 #50).
#[test]
fn an_absolute_schema_path_is_not_read() {
    let folder = Folder::new("absolute");
    folder.write("order.json", &order_schema());
    let absolute = folder.0.join("order.json");
    let config = json!({"*.jsonata": {"schema": absolute}});
    folder.write("jlens.json", &config.to_string());
    let (mut client, _) = Client::start(Some(&folder.0), json!({}), Value::Null);
    let rule = folder.uri("rule.jsonata");
    client.open(&rule, "customer.Login");
    assert!(client.diagnostics(&rule).is_empty(), "no schema");
    let shown = client.shown();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(
        shown[0].contains("not a path relative to the folder of jlens.json"),
        "{shown:?}"
    );
    client.shutdown();
}

/// In a workspace the editor does not trust, nothing outside the folder is read: neither a
/// schema in a parent folder nor a document a `$ref` leads to there (0.39 #50).
#[test]
fn an_untrusted_workspace_reads_nothing_outside_its_folder() {
    let folder = Folder::new("untrusted");
    folder.write(
        "shared/common.json",
        r#"{"$defs": {"person": {"type": "object", "properties": {"name": {"type": "string"}}}}}"#,
    );
    folder.write("shared/order.json", &order_schema());
    folder.write(
        "work/order.json",
        r#"{"type": "object", "properties": {
            "customer": {"$ref": "../shared/common.json#/$defs/person"},
            "buyer": {"$ref": "common.json#/$defs/person"}}}"#,
    );
    folder.write(
        "work/common.json",
        r#"{"$defs": {"person": {"type": "object", "properties": {"name": {"type": "string"}}}}}"#,
    );
    folder.write(
        "work/jlens.json",
        r#"{"outside/*.jsonata": {"schema": "../shared/order.json"},
            "*.jsonata": {"schema": "order.json"}}"#,
    );
    let work = folder.0.join("work");
    for trust in [Trust::Trusted, Trust::Untrusted] {
        let (mut client, _) = Client::start_with(Some(&work), json!({}), Value::Null, trust);
        let rule = uri(&work.join("rule.jsonata"));
        client.open(&rule, "customer.nme & buyer.nme");
        let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
        let outside = uri(&work.join("outside").join("rule.jsonata"));
        client.open(&outside, "customer.Login");
        let outside_codes: Vec<String> = (client.diagnostics(&outside).into_iter())
            .map(|d| d.0)
            .collect();
        let shown: Vec<String> = client.shown().into_iter().map(str::to_owned).collect();
        match trust {
            Trust::Trusted => {
                assert_eq!(codes, ["W0201", "W0201"]);
                assert_eq!(outside_codes, ["W0201"]);
                assert!(shown.is_empty(), "{shown:?}");
            }
            Trust::Untrusted => {
                // `buyer` is beside the schema; `customer` leads outside: not followed.
                assert_eq!(codes, ["W0201"]);
                assert!(outside_codes.is_empty());
                assert_eq!(shown.len(), 2, "{shown:?}");
                assert!(shown.iter().any(|m| m.contains("common.json not followed")));
                assert!(
                    shown.iter().any(|m| m.contains("outside the folder")),
                    "{shown:?}"
                );
            }
        }
        client.shutdown();
    }
}

/// `exit` before `shutdown` ends the server with an error (0.39 #50).
#[test]
fn exit_before_shutdown_ends_the_server_with_an_error() {
    let (mut client, _) = Client::start(None, json!({}), Value::Null);
    client.notify("exit", Value::Null);
    let error = client.server.take().unwrap().join().unwrap().unwrap_err();
    assert!(error.is::<jlens_lsp::ExitBeforeShutdown>(), "{error}");
}

/// Windows folders added and removed in another case are the same folders (0.39 #50).
#[cfg(windows)]
#[test]
fn workspace_folders_are_compared_whatever_their_case() {
    let first = Folder::new("folders-case-first");
    let second = Folder::new("Folders-Case-Second");
    second.write("order.json", &order_schema());
    second.write("jlens.json", r#"{"*.jsonata": {"schema": "order.json"}}"#);
    let (mut client, _) = Client::start(Some(&first.0), json!({}), Value::Null);
    let rule = second.uri("rule.jsonata");
    client.open(&rule, "customer.Login");
    client.diagnostics(&rule);
    let lower = PathBuf::from(second.0.to_string_lossy().to_lowercase());
    for added in [&second.0, &lower] {
        let folder = json!([{"uri": uri(added), "name": "second"}]);
        client.notify(
            "workspace/didChangeWorkspaceFolders",
            json!({"event": {"added": folder, "removed": []}}),
        );
        let codes: Vec<String> = client.diagnostics(&rule).into_iter().map(|d| d.0).collect();
        assert_eq!(codes, ["W0201"]);
    }
    let folder = json!([{"uri": uri(&lower), "name": "second"}]);
    client.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({"event": {"added": [], "removed": folder}}),
    );
    assert!(client.diagnostics(&rule).is_empty(), "the folder is gone");
    client.shutdown();
}
