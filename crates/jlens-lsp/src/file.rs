//! The text of a file, as editors and shells write it.
//!
//! Expressions, JSON documents and `jlens.json` are UTF-8. Some programs write a byte order mark
//! before it, which is no part of the text: read as one, it makes another name of the first name of
//! an expression, and no JSON of a document. After a mark that says so a file is UTF-16, as Windows
//! PowerShell writes what a `>` is given: `jlens schema uses … > uses.json`, say.

use std::io::{Error, ErrorKind, Result};

/// The mark, as the first character of a text.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// The text of a file that holds `bytes`: UTF-8, or UTF-16 after the byte order mark of one. A
/// mark stays, as the first character ([`without_mark`]). The error tells the line and the column,
/// in characters, of the first that is not text.
pub fn decode(bytes: Vec<u8>) -> Result<String> {
    let Some(unit) = utf16(&bytes) else {
        return String::from_utf8(bytes).or_else(|e| utf8(e.as_bytes()).map(str::to_owned));
    };
    let (units, rest) = bytes.as_chunks::<2>();
    let mut text = String::with_capacity(units.len());
    for c in char::decode_utf16(units.iter().map(|bytes| unit(*bytes))) {
        match c {
            Ok(c) => text.push(c),
            Err(_) => return Err(not_text("UTF-16", &text)),
        }
    }
    match rest {
        [] => Ok(text),
        _ => Err(not_text("UTF-16", &text)),
    }
}

/// The text of `bytes` in UTF-8, such as one line of a file. The error is that of [`decode`].
pub fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|e| {
        let before = std::str::from_utf8(&bytes[..e.valid_up_to()]);
        not_text("UTF-8", before.unwrap_or_default())
    })
}

/// Whether `bytes`, the first of a file, say that it is UTF-16.
pub fn is_utf16(bytes: &[u8]) -> bool {
    utf16(bytes).is_some()
}

/// `text` without the byte order mark that it starts with, if it does.
pub fn without_mark(mut text: String) -> String {
    if text.starts_with(BYTE_ORDER_MARK) {
        text.drain(..BYTE_ORDER_MARK.len_utf8());
    }
    text
}

/// How the units of a file in UTF-16 are read, by its byte order mark.
fn utf16(bytes: &[u8]) -> Option<fn([u8; 2]) -> u16> {
    match bytes {
        [0xff, 0xfe, ..] => Some(u16::from_le_bytes),
        [0xfe, 0xff, ..] => Some(u16::from_be_bytes),
        _ => None,
    }
}

/// The error of a file that is not text just after `before`, worded as `serde_json` tells a place.
fn not_text(encoding: &str, before: &str) -> Error {
    let before = before.strip_prefix(BYTE_ORDER_MARK).unwrap_or(before);
    let line = before.matches('\n').count() + 1;
    let last = before.rsplit('\n').next().unwrap_or_default();
    let column = last.chars().count() + 1;
    let place = format!("invalid {encoding} at line {line} column {column}");
    Error::new(ErrorKind::InvalidData, place)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_of(text: &str, unit: fn(u16) -> [u8; 2]) -> Vec<u8> {
        text.encode_utf16().flat_map(unit).collect()
    }

    #[test]
    fn a_file_is_read_as_its_mark_says() {
        for text in ["", "a", "{\"é\": \"𝄞\"}\r\n", "\u{feff}\u{feff}a"] {
            let marked = format!("\u{feff}{text}");
            let written = [
                marked.clone().into_bytes(),
                utf16_of(&marked, u16::to_le_bytes),
                utf16_of(&marked, u16::to_be_bytes),
            ];
            for bytes in written {
                let read = decode(bytes).unwrap();
                assert_eq!(read, marked);
                assert_eq!(without_mark(read), text);
            }
        }
        // Without a mark, UTF-8 it is.
        assert_eq!(decode(b"a + 1".to_vec()).unwrap(), "a + 1");
        assert_eq!(without_mark("a\u{feff}".to_owned()), "a\u{feff}");
    }

    #[test]
    fn what_is_no_text_is_told_with_its_place() {
        let wrong = |bytes: Vec<u8>| decode(bytes).unwrap_err().to_string();
        assert_eq!(wrong(b"\xe9".to_vec()), "invalid UTF-8 at line 1 column 1");
        let place = "invalid UTF-8 at line 2 column 4";
        assert_eq!(wrong(b"[1]\n\"\xc3\xa9x\xff\"".to_vec()), place);
        assert_eq!(utf8(b"\n\xc3\xa9xx\xff").unwrap_err().to_string(), place);
        // The mark is no column of the first line.
        let place = "invalid UTF-8 at line 1 column 2";
        assert_eq!(wrong(b"\xef\xbb\xbfa\xc3".to_vec()), place);
        // Half a character, and half a unit.
        let place = "invalid UTF-16 at line 2 column 2";
        for end in [&[0x00, 0xd8][..], &[0x61]] {
            let mut bytes = utf16_of("\u{feff}a\nb", u16::to_le_bytes);
            bytes.extend(end);
            assert_eq!(wrong(bytes), place);
        }
    }
}
