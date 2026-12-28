//! A local HTTP server: of the pages that test the WebAssembly package, which post their results to
//! it, and of the web editor (`cargo xtask serve`).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use anyhow::{Context, Result, bail};

use crate::{root, site};

/// What a page posts: `/progress` with what it is about to do, then `/passed` or `/failed` with
/// what there is to tell.
pub enum News {
    Progress(String),
    Ended { passed: bool, log: String },
}

/// Serves the files under a folder on a free local port, from background threads.
pub struct Server {
    port: u16,
    pub news: Receiver<News>,
}

/// The longest body that is read: more than any page posts.
const MAX_BODY: usize = 16 << 20;

impl Server {
    pub fn start(dir: PathBuf) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let (sender, news) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (dir, sender) = (dir.clone(), sender.clone());
                thread::spawn(move || {
                    let _ = respond(stream, &dir, &sender);
                });
            }
        });
        Ok(Self { port, news })
    }

    /// The address of `path`, which starts with a slash.
    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

/// Whether `relative` names a file below the served folder, checked before anything is read:
/// no `..`, no root, and on Windows no drive, share or device (`C:/`, a backslash, a colon).
fn below(relative: &str) -> bool {
    !relative.contains(['\\', ':'])
        && Path::new(relative)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn respond(mut stream: TcpStream, dir: &Path, sender: &Sender<News>) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    reader.read_line(&mut request)?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let Some((name, value)) = line.split_once(':') else {
            break;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse()?;
        }
    }
    let mut request = request.split_whitespace();
    let method = request.next().unwrap_or("GET");
    let path = request.next().unwrap_or("/");
    let path = path.split(['?', '#']).next().unwrap_or("/");
    if method == "POST" {
        if length > MAX_BODY {
            bail!("a body of {length} bytes");
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let body = String::from_utf8_lossy(&body).into_owned();
        let news = match path {
            "/progress" => Some(News::Progress(body)),
            "/passed" | "/failed" => Some(News::Ended {
                passed: path == "/passed",
                log: body,
            }),
            _ => None,
        };
        let status = if news.is_some() {
            "204 No Content"
        } else {
            "404 Not Found"
        };
        // Answered once it is told: the page goes on knowing that it was heard.
        if let Some(news) = news {
            sender.send(news).context("nobody listens")?;
        }
        write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\n\r\n")?;
        return Ok(());
    }
    let relative = path.trim_start_matches('/');
    let safe = below(relative);
    let mut file = dir.join(relative);
    if safe && file.is_dir() {
        file = file.join("index.html");
    }
    match safe.then(|| fs::read(&file)) {
        Some(Ok(body)) => {
            let content_type = match file.extension().and_then(|e| e.to_str()) {
                Some("html") => "text/html; charset=utf-8",
                Some("js" | "mjs") => "text/javascript; charset=utf-8",
                Some("wasm") => "application/wasm",
                Some("json") => "application/json",
                Some("css") => "text/css",
                Some("jsonata" | "txt" | "md") => "text/plain; charset=utf-8",
                _ => "application/octet-stream",
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
                 Cache-Control: no-store\r\nConnection: close\r\n\r\n",
                body.len()
            )?;
            stream.write_all(&body)?;
        }
        _ => {
            write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )?;
        }
    }
    Ok(())
}

/// Serves the repository, or with `site` the site built by `cargo xtask site`, and prints the
/// address of the web editor.
pub fn forever(site: bool) -> Result<()> {
    let (dir, what, editor) = if site {
        let dir = site::dir();
        if !dir.join("index.html").is_file() {
            bail!("{} is not built; run `cargo xtask site`", dir.display());
        }
        (dir, "site", "/editor/")
    } else {
        (root(), "repository", "/examples/web-editor/")
    };
    let server = Server::start(dir)?;
    println!("serving the {what} at {}", server.url("/"));
    println!("web editor: {}", server.url(editor));
    println!("press Ctrl+C to stop");
    loop {
        thread::park();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_below_the_folder_are_served() {
        for served in ["", "index.html", "crates/jlens-wasm/pkg/jlens_wasm.js"] {
            assert!(below(served), "{served}");
        }
        for refused in [
            "..",
            "a/../../b",
            "./a",
            "/etc/passwd",
            "C:/Windows/win.ini",
            "C:Windows",
            "a\\..\\..\\b",
            "//host/share/a",
            "a/b:stream",
        ] {
            assert!(!below(refused), "{refused}");
        }
    }

    #[test]
    fn a_page_is_served_and_heard() {
        let server = Server::start(root()).unwrap();
        let ask = |request: String| {
            let mut stream = TcpStream::connect(("127.0.0.1", server.port)).unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        };
        let get = |path: &str| ask(format!("GET {path} HTTP/1.1\r\nHost: a\r\n\r\n"));
        let post = |path: &str, body: &str| {
            ask(format!(
                "POST {path} HTTP/1.1\r\nHost: a\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            ))
        };
        assert!(get("/LICENSE?a#b").contains("MIT"));
        assert!(get("/../LICENSE").starts_with("HTTP/1.1 404"));
        assert!(post("/progress", "a case: é").starts_with("HTTP/1.1 204"));
        assert!(post("/failed", "1 failed\nb").starts_with("HTTP/1.1 204"));
        assert!(post("/LICENSE", "x").starts_with("HTTP/1.1 404"));
        assert!(matches!(server.news.recv(), Ok(News::Progress(p)) if p == "a case: é"));
        assert!(matches!(
            server.news.recv(),
            Ok(News::Ended { passed: false, log }) if log == "1 failed\nb"
        ));
        assert!(server.news.try_recv().is_err());
    }
}
