//! The transport: messages read from one stream and written to another.
//!
//! `lsp_server::Connection::stdio` ends at the first message that it cannot read, and the server
//! with it. An editor writes such messages: a text of its may hold half a surrogate pair, as any
//! string of JavaScript may, which its JSON writes as `\ud83d`, and no string of Rust holds it. So
//! a character cut in half by an edit took the diagnostics and the completion away until the editor
//! was started again (0.41 #19). This one reads such a half as U+FFFD, and answers any other message
//! that it cannot read with an error, as JSON-RPC says.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use lsp_server::{Connection, ErrorCode, Message};
use lsp_types::notification::{Exit, Notification as _};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::Trust;
use crate::server::{Error, run_with};

/// Runs the server on the messages of `input`, writing its own to `output`, until the client asks
/// it to exit or closes `input`.
pub fn run<R, W>(input: R, output: W, trust: Trust) -> Result<(), Error>
where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let (server, client) = Connection::memory();
    let Connection { sender, receiver } = client;
    // The reader answers what it cannot read itself: the message has no id to answer to, which
    // those of the connection must have.
    let output = Arc::new(Mutex::new(output));
    let shared = Arc::clone(&output);
    let writer = named("jlens-lsp-writer").spawn(move || {
        let write = |message: Message| message.write(&mut *lock(&shared));
        receiver.into_iter().try_for_each(write)
    })?;
    let reader = named("jlens-lsp-reader").spawn(move || {
        let mut input = BufReader::new(input);
        while let Some(text) = body(&mut input)? {
            let message = match read(text) {
                Ok(message) => message,
                Err(refused) => {
                    refused.write(&mut *lock(&output))?;
                    continue;
                }
            };
            let exit = matches!(&message, Message::Notification(n) if n.method == Exit::METHOD);
            if sender.send(message).is_err() || exit {
                break;
            }
        }
        Ok(())
    })?;
    let ended = run_with(&server, trust);
    // The writer ends with the messages sent; the reader, only when the client has no more.
    drop(server);
    let written = join(writer);
    ended?;
    join(reader)?;
    Ok(written?)
}

fn named(name: &str) -> thread::Builder {
    thread::Builder::new().name(name.to_owned())
}

fn lock<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn join(thread: JoinHandle<io::Result<()>>) -> io::Result<()> {
    thread
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn invalid(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Reads the headers of a message, and gives its body; `None` at the end of the input. Where the
/// headers are not such, nothing tells where the next message starts, which is an error.
fn body(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.strip_suffix("\r\n");
        if header == Some("") {
            break;
        }
        let Some((name, value)) = header.and_then(|header| header.split_once(':')) else {
            return Err(invalid(format!(
                "a message with a malformed header {line:?}"
            )));
        };
        if name.eq_ignore_ascii_case("Content-Length") {
            let value = value.trim().parse::<u64>();
            length = Some(value.map_err(|_| invalid(format!("a message with {line:?}")))?);
        }
    }
    let length = length.ok_or_else(|| invalid("a message with no Content-Length".into()))?;
    let mut body = Vec::new();
    input.take(length).read_to_end(&mut body)?;
    match body.len() as u64 == length {
        true => Ok(Some(body)),
        false => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// A message that was not read, as the error that answers it.
struct Refused {
    /// The message's own, where it could be read, and `null` as JSON-RPC asks where not.
    id: Value,
    code: ErrorCode,
    why: String,
}

impl Refused {
    fn write(&self, output: &mut impl Write) -> io::Result<()> {
        let error = json!({"code": self.code as i32, "message": self.why});
        let answer = json!({"jsonrpc": "2.0", "id": self.id, "error": error}).to_string();
        write!(output, "Content-Length: {}\r\n\r\n{answer}", answer.len())?;
        output.flush()
    }
}

/// Reads a message from its JSON text.
fn read(mut text: Vec<u8>) -> Result<Message, Refused> {
    mend(&mut text);
    serde_json::from_slice::<Message>(&text).map_err(|e| {
        /// What answers a message, read with no limit to what nests beside it.
        #[derive(Deserialize)]
        struct Told {
            #[serde(default)]
            id: Value,
        }
        let told = serde_json::from_slice::<Told>(&text);
        Refused {
            code: match told {
                Ok(_) => ErrorCode::InvalidRequest,
                Err(_) => ErrorCode::ParseError,
            },
            id: told.map_or(Value::Null, |told| told.id),
            why: format!("jlens: a message that could not be read: {e}"),
        }
    })
}

/// Writes U+FFFD in place of each half of a surrogate pair that its other half does not follow, as
/// JavaScript reads such a text into UTF-8. It counts as one UTF-16 unit too, so that the positions
/// that the editor gives stay right.
fn mend(json: &mut [u8]) {
    /// The UTF-16 unit that `\uXXXX` at `at` is an escape of.
    fn unit(json: &[u8], at: usize) -> Option<u16> {
        let digits = json.get(at..at + 6)?.strip_prefix(b"\\u")?;
        u16::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
    }
    let mut at = 0;
    while let Some(next) = (json.get(at..)).and_then(|rest| rest.iter().position(|b| *b == b'\\')) {
        at += next;
        at += match (unit(json, at), unit(json, at + 6)) {
            (Some(0xD800..=0xDBFF), Some(0xDC00..=0xDFFF)) => 12,
            (Some(0xD800..=0xDFFF), _) => {
                json[at + 2..at + 6].copy_from_slice(b"fffd");
                6
            }
            // Another escape: the character after the backslash starts none.
            _ => 2,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a client writes: the messages, each with its header.
    fn written(messages: &[&str]) -> Vec<u8> {
        let message = |m: &&str| format!("Content-Length: {}\r\n\r\n{m}", m.len());
        messages.iter().map(message).collect::<String>().into()
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            lock(&self.0).write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Runs a server on what a client writes, and gives how it ended and what it wrote.
    fn talk(input: Vec<u8>) -> (Result<(), String>, Vec<Value>) {
        let output = Shared::default();
        let ended = run(io::Cursor::new(input), output.clone(), Trust::Trusted);
        let bytes = std::mem::take(&mut *lock(&output.0));
        let mut bytes = io::Cursor::new(bytes);
        let mut messages = Vec::new();
        while let Some(body) = body(&mut bytes).unwrap() {
            messages.push(serde_json::from_slice(&body).unwrap());
        }
        (ended.map_err(|e| e.to_string()), messages)
    }

    const START: &str =
        r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"capabilities":{}}}"#;
    const STARTED: &str = r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#;
    const SHUTDOWN: &str = r#"{"jsonrpc":"2.0","id":"end","method":"shutdown"}"#;
    const EXIT: &str = r#"{"jsonrpc":"2.0","method":"exit"}"#;

    fn open(text: &str) -> String {
        let document = r#"{"uri":"untitled:a","languageId":"jsonata","version":1,"text":"#;
        format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{{"textDocument":{document}"{text}"}}}}}}"#
        )
    }

    /// Of each publication of `messages`, where the errors `S0211` start.
    fn published(messages: &[Value]) -> Vec<Vec<u64>> {
        let publications =
            (messages.iter()).filter(|m| m["method"] == "textDocument/publishDiagnostics");
        publications
            .map(|m| {
                let diagnostics = m["params"]["diagnostics"].as_array().unwrap().iter();
                let errors = diagnostics.filter(|d| d["code"] == "S0211");
                let start = |d: &Value| d["range"]["start"]["character"].as_u64().unwrap();
                errors.map(start).collect()
            })
            .collect()
    }

    /// Each half of a pair, alone, ended the server: `\ud83d` in a text is what an editor writes
    /// where an edit cut an emoji (0.41 #19).
    #[test]
    fn half_a_surrogate_pair_is_read_as_a_replacement_character() {
        // The error is at the second `+`, whose position counts each half as one unit.
        for (text, at) in [
            (r"'\ud83d' + + 1", 6),
            (r"'\ude00' + + 1", 6),
            (r"'\ud83d\ude00' + + 1", 7),
            (r"'\ude00\ud83d' + + 1", 7),
            (r"'\ud83d\ud83d\ude00\\\\ud83d' + + 1", 15),
            (r"'\ud83d\\n\ude00' + + 1", 9),
        ] {
            let opened = open(text);
            let (ended, messages) = talk(written(&[START, STARTED, &opened, SHUTDOWN, EXIT]));
            assert_eq!(ended, Ok(()), "{text}");
            assert_eq!(published(&messages), [[at]], "{text}: {messages:?}");
        }
    }

    #[test]
    fn a_message_that_cannot_be_read_is_answered_and_the_next_one_read() {
        let deep = format!(
            r#"{{"jsonrpc":"2.0","id":7,"method":"x","params":{}{}}}"#,
            "[".repeat(5_000),
            "]".repeat(5_000)
        );
        let answers = |message: &str| {
            let opened = open("+");
            let input = written(&[START, STARTED, message, &opened, SHUTDOWN, EXIT]);
            let (ended, messages) = talk(input);
            assert_eq!(ended, Ok(()), "{message:.80}");
            assert_eq!(published(&messages).len(), 1, "{message:.80}");
            let answers = messages.iter().filter(|m| m.get("error").is_some());
            answers
                .map(|m| (m["id"].clone(), m["error"]["code"].clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(answers("{"), [(Value::Null, json!(-32700))]);
        assert_eq!(answers(""), [(Value::Null, json!(-32700))]);
        for message in ["[]", r#"{"jsonrpc":"2.0"}"#] {
            assert_eq!(
                answers(message),
                [(Value::Null, json!(-32600))],
                "{message}"
            );
        }
        assert_eq!(answers(&deep), [(json!(7), json!(-32600))]);
        // Not UTF-8, which only bytes can say.
        let mut input = written(&[START, STARTED]);
        input.extend(b"Content-Length: 3\r\n\r\n\"\xff\"");
        input.extend(written(&[SHUTDOWN, EXIT]));
        let (ended, messages) = talk(input);
        assert_eq!(ended, Ok(()));
        assert!(
            messages.iter().any(|m| m["error"]["code"] == -32700),
            "{messages:?}"
        );
    }

    #[test]
    fn the_end_of_the_input_ends_the_server() {
        let (ended, messages) = talk(written(&[START, STARTED, &open("+")]));
        assert_eq!((ended, published(&messages).len()), (Ok(()), 1));
        let (ended, _) = talk(written(&[START, STARTED, EXIT]));
        assert!(ended.unwrap_err().contains("before shutting it down"));
        // Where a header cannot be read, the next message has no start.
        for broken in [
            "nothing\r\n\r\n",
            "Content-Length: many\r\n\r\n",
            "\r\n",
            "Content-Length: 9\r\n\r\n{}",
        ] {
            let mut input = written(&[START, STARTED]);
            input.extend(broken.as_bytes());
            let (ended, messages) = talk(input);
            assert!(ended.is_err(), "{broken:?}");
            assert_eq!(messages.len(), 1, "{broken:?}");
        }
    }

    #[test]
    fn headers_are_read_whatever_their_case_and_order() {
        let mut input = io::Cursor::new(
            b"content-type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length:2\r\n\r\n{}"
                .to_vec(),
        );
        assert_eq!(body(&mut input).unwrap().unwrap(), b"{}");
        assert!(body(&mut input).unwrap().is_none());
    }
}
