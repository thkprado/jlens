//! File system paths of `file:` URIs, and the URIs of paths.

use std::path::{Component, Path, PathBuf, Prefix};

/// The `file:` URI of an absolute path, as [`path_of`] reads it back: `None` for a relative
/// path, one that is not Unicode, or a Windows path that is neither on a drive nor on a share
/// (`\work`, which names a folder of the current drive).
/// Its `.` and `..` are resolved as in a URI, and a verbatim prefix (`\\?\C:\`, as
/// `canonicalize` writes paths on Windows) is read as the drive or share it names.
pub fn uri_of(path: &Path) -> Option<String> {
    let mut uri = String::from("file://");
    let mut rooted = false;
    let mut prefixed = false;
    // Where each name of the path starts in `uri`, so that `..` removes the last one.
    let mut names: Vec<usize> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                prefixed = true;
                match prefix.kind() {
                    Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                        uri.push('/');
                        uri.push(char::from(drive));
                        uri.push(':');
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        encode(server.to_str()?, &mut uri);
                        uri.push('/');
                        encode(share.to_str()?, &mut uri);
                    }
                    _ => return None,
                }
            }
            Component::RootDir => rooted = true,
            Component::Normal(name) => {
                names.push(uri.len());
                uri.push('/');
                encode(name.to_str()?, &mut uri);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(start) = names.pop() {
                    uri.truncate(start);
                }
            }
        }
    }
    if !rooted || (cfg!(windows) && !prefixed) {
        return None;
    }
    // A root, of the file system, a drive or a share, ends with its slash.
    if names.is_empty() {
        uri.push('/');
    }
    Some(uri)
}

/// Percent-encodes what is not an unreserved character of a URI.
fn encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
}

/// The path of a `file:` URI: `file:///home/a/b.jsonata`, `file:///c%3A/a/b.jsonata`, or a UNC
/// path such as `file://server/share/b.jsonata` on Windows, whose host must be a server's name
/// (not `.` or `?`, which name devices and verbatim paths) and whose share must be named.
/// Other URIs (`untitled:`) have none, nor does a path holding a NUL.
pub fn path_of(uri: &str) -> Option<PathBuf> {
    let scheme = uri.get(..5)?;
    if !scheme.eq_ignore_ascii_case("file:") {
        return None;
    }
    let rest = &uri[5..];
    let rest = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let (host, path) = match rest.strip_prefix("//") {
        Some(authority) => match authority.find('/') {
            Some(i) => (&authority[..i], &authority[i..]),
            None => (authority, "/"),
        },
        None => ("", rest),
    };
    let (host, path) = (decode(host)?, decode(path)?);
    if host.contains('\0') || path.contains('\0') {
        return None;
    }
    let host = if host.eq_ignore_ascii_case("localhost") {
        ""
    } else {
        &host
    };
    to_path(host, &path)
}

/// Percent-decodes, failing on malformed escapes and on text that is not UTF-8.
fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(windows)]
fn to_path(host: &str, path: &str) -> Option<PathBuf> {
    let path = path.replace('/', "\\");
    if !host.is_empty() {
        // A server's name, and a share: `\\.\pipe` and `\\?\C:` are not shares, and a
        // separator in the host would move the share.
        let server = host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'))
            && host.chars().any(|c| c != '.');
        let share = path.strip_prefix('\\').and_then(|p| p.split('\\').next());
        let share = share.is_some_and(|s| !s.is_empty() && !s.contains([':', '?', '*']));
        return (server && share).then(|| PathBuf::from(format!(r"\\{host}{path}")));
    }
    // `\c:\a` is `c:\a`.
    let bytes = path.as_bytes();
    match bytes {
        [b'\\', drive, b':', ..] if drive.is_ascii_alphabetic() => Some(PathBuf::from(&path[1..])),
        _ => None,
    }
}

#[cfg(not(windows))]
fn to_path(host: &str, path: &str) -> Option<PathBuf> {
    (host.is_empty() && path.starts_with('/')).then(|| PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_schemes_and_malformed_uris_have_no_path() {
        assert_eq!(path_of("untitled:Untitled-1"), None);
        assert_eq!(path_of("http://example.com/a"), None);
        assert_eq!(path_of("file"), None);
        assert_eq!(path_of("file:///a%2"), None);
        assert_eq!(path_of("file:///a%zz"), None);
        assert_eq!(path_of("file:///%ff"), None, "not UTF-8");
    }

    /// The paths are those that the `url` crate encodes in its URIs.
    #[test]
    fn paths_agree_with_the_url_crate() {
        let paths: &[&str] = if cfg!(windows) {
            &[
                r"C:\work\rules\a.jsonata",
                r"d:\a b\é 𝄞.jsonata",
                r"\\server\share\x.jsonata",
                r"C:\",
                r"\\server\share\",
            ]
        } else {
            &["/work/rules/a.jsonata", "/a b/é 𝄞#?%.jsonata", "/"]
        };
        for path in paths {
            let uri = url::Url::from_file_path(path).unwrap();
            assert_eq!(
                path_of(uri.as_str()).as_deref(),
                Some(std::path::Path::new(path)),
                "{uri}"
            );
            // The URI of a path reads back as the path, and resolves as the `url` crate's.
            let own = uri_of(Path::new(path)).expect(path);
            assert_eq!(path_of(&own).as_deref(), Some(Path::new(path)), "{own}");
            assert_eq!(
                url::Url::parse(&own)
                    .unwrap()
                    .to_file_path()
                    .ok()
                    .as_deref(),
                Some(Path::new(path)),
                "{own}"
            );
        }
        assert_eq!(uri_of(Path::new("rules/a.jsonata")), None);
        assert_eq!(uri_of(Path::new("")), None);
    }

    /// A path through `..` names the file a URI resolves to (`"schema": "../x.json"`).
    #[test]
    fn dots_are_resolved() {
        let (path, uri) = if cfg!(windows) {
            (r"C:\work\rules\.\..\x.json", "file:///C:/work/x.json")
        } else {
            ("/work/rules/./../x.json", "file:///work/x.json")
        };
        assert_eq!(uri_of(Path::new(path)).as_deref(), Some(uri));
        let root = if cfg!(windows) { r"C:\..\.." } else { "/../.." };
        let expected = if cfg!(windows) {
            "file:///C:/"
        } else {
            "file:///"
        };
        assert_eq!(uri_of(Path::new(root)).as_deref(), Some(expected));
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_paths_are_their_drives_and_shares() {
        assert_eq!(
            uri_of(Path::new(r"\\?\C:\work\x.json")),
            uri_of(Path::new(r"C:\work\x.json"))
        );
        assert_eq!(
            uri_of(Path::new(r"\\?\UNC\server\share\x.json")),
            uri_of(Path::new(r"\\server\share\x.json"))
        );
        assert_eq!(uri_of(Path::new(r"\\?\Volume{1}\x.json")), None);
        // Rooted, but on no drive: the current drive's, which a URI cannot name.
        assert_eq!(uri_of(Path::new(r"\work\x.json")), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_uris_as_editors_send_them() {
        // VS Code encodes the drive's colon and lowercases the letter.
        assert_eq!(
            path_of("file:///d%3A/work/a.jsonata"),
            Some(PathBuf::from(r"d:\work\a.jsonata"))
        );
        assert_eq!(
            path_of("file://localhost/C:/a"),
            Some(PathBuf::from(r"C:\a"))
        );
        assert_eq!(path_of("file:///work/a"), None, "no drive");
        // Hosts that name no server, or a share that is not one (roadmap 0.40 #36).
        for uri in [
            "file://./pipe/foo",
            "file://%3F/C:/Windows/win.ini",
            "file://?/C:/a",
            "file://a%5Cb/c",
            "file://a%2Fb/c/d",
            "file://../c/d",
            "file://server",
            "file://server/",
            "file://server//a",
            "file://server/c:/a",
            "file:///C:/a%00b",
        ] {
            assert_eq!(path_of(uri), None, "{uri}");
        }
        assert_eq!(
            path_of("file://%6Cocalhost/C:/a.jsonata"),
            Some(PathBuf::from(r"C:\a.jsonata"))
        );
        assert_eq!(
            path_of("file://my-server.corp/share$/a"),
            Some(PathBuf::from(r"\\my-server.corp\share$\a"))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_uris_as_editors_send_them() {
        assert_eq!(
            path_of("file://localhost/home/a"),
            Some(PathBuf::from("/home/a"))
        );
        assert_eq!(
            path_of("file:///home/a?query#fragment"),
            Some(PathBuf::from("/home/a"))
        );
        assert_eq!(path_of("file://server/share/a"), None, "a remote host");
        assert_eq!(
            path_of("file://%6Cocalhost/home/a"),
            Some(PathBuf::from("/home/a")),
            "decoded before it is compared"
        );
        assert_eq!(path_of("file:///home/a%00b"), None);
    }
}
