//! The files the commands read, as text: UTF-8, or UTF-16 where a file's byte order mark says so.

use std::io::{BufRead, Cursor, ErrorKind, Read as _};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use jlens_lsp::file;

/// The text of the file at `path`, without the byte order mark that it may start with, which is
/// no part of the text.
pub fn read(path: &Path) -> Result<String> {
    read_marked(path).map(file::without_mark)
}

/// The text of the file at `path`, with its byte order mark: `check` tells of it, as an application
/// that reads the file may leave it in the text.
pub fn read_marked(path: &Path) -> Result<String> {
    let read = std::fs::read(path).and_then(file::decode);
    read.with_context(|| format!("reading {}", path.display()))
}

/// Expands glob patterns (Windows shells do not do it). A file that exists is read as itself,
/// though its name has `[` or another character of a pattern. What a pattern finds that is no file,
/// a folder or a link that leads nowhere, is left out, but a folder that cannot be listed fails, as
/// a file that cannot be read does: those in it would pass for files with no problem.
pub fn expand(patterns: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for pattern in patterns {
        if !pattern.contains(['*', '?', '[']) || Path::new(pattern).is_file() {
            files.push(PathBuf::from(pattern));
            continue;
        }
        let before = files.len();
        let found = glob::glob(pattern).with_context(|| format!("invalid pattern {pattern}"))?;
        for path in found {
            let path = path.map_err(|e| {
                let reading = format!("reading {}", e.path().display());
                anyhow::Error::new(std::io::Error::from(e)).context(reading)
            })?;
            match std::fs::metadata(&path) {
                Ok(found) if found.is_file() => files.push(path),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => bail!("reading {}: {e}", path.display()),
            }
        }
        if files.len() == before {
            bail!("no files match {pattern}");
        }
    }
    Ok(files)
}

/// The input of `--ndjson` in UTF-8, without a byte order mark, to be read a line at a time. One in
/// UTF-16 is read whole: its lines do not end where a byte of theirs is that of a line feed.
pub fn lines(mut reader: Box<dyn BufRead>) -> std::io::Result<Box<dyn BufRead>> {
    // The first line, and no more: another may be long in coming.
    let mut first = Vec::new();
    reader.read_until(b'\n', &mut first)?;
    if file::is_utf16(&first) {
        reader.read_to_end(&mut first)?;
        let text = file::without_mark(file::decode(first)?);
        return Ok(Box::new(Cursor::new(text.into_bytes())));
    }
    if first.starts_with("\u{feff}".as_bytes()) {
        first.drain(.."\u{feff}".len());
    }
    Ok(Box::new(Cursor::new(first).chain(reader)))
}
