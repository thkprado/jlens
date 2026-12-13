//! The crate's two exceptions to the workspace lint (ADR 0021): `unsafe` appears only in
//! `#[unsafe(no_mangle)]`, inside the exports' macro, and in the calls that read mimalloc's
//! counters, one per platform (0.40 #1, #23), with the declaration of Windows's, and
//! `allow(unsafe_code)` only on those two modules. Every Rust file of the crate is scanned, not
//! only `src/`, since a `#[path]` module can live elsewhere. Comments and string literals are
//! skipped.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|name| name != "target" && name != ".venv")
            {
                rust_files(&path, files);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            files.push(path);
        }
    }
}

/// The line with the contents of its string literals removed (one-line literals only, which is
/// all this crate has) and its comment cut off.
fn code(line: &str) -> String {
    let mut code = String::new();
    let (mut in_string, mut escaped) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_string {
            match (escaped, c) {
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => escaped = false,
            }
        } else if c == '/' && chars.peek() == Some(&'/') {
            break;
        } else {
            in_string = c == '"';
            code.push(c);
        }
    }
    code
}

/// The lines of the crate's Rust files that contain `word`, as `path:line: text`.
fn lines_with(word: &str) -> Vec<String> {
    lines_in(Path::new(env!("CARGO_MANIFEST_DIR")), word)
}

/// The Python package's crate, which has the same exception for the same call, and whose Rust
/// `cargo test` does not reach (its own tests are Python's).
fn python() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../jlens-python")
}

/// The lines of the Rust files under `root` that contain `word`, as `path:line: text`.
fn lines_in(root: &Path, word: &str) -> Vec<String> {
    let mut files = Vec::new();
    rust_files(root, &mut files);
    files.sort();
    let mut found = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            let code = code(line);
            let mut words = code.split(|c: char| !(c.is_alphanumeric() || c == '_'));
            if words.any(|w| w == word) {
                let name = path.strip_prefix(root).unwrap().to_string_lossy();
                found.push(format!(
                    "{}:{}: {}",
                    name.replace('\\', "/"),
                    number + 1,
                    line.trim()
                ));
            }
        }
    }
    found
}

#[test]
fn unsafe_only_in_the_exports_attribute_and_the_allocators_calls() {
    let found = lines_with("unsafe");
    assert_eq!(found.len(), 4, "{found:#?}");
    allocator_lines(&found[..3]);
    assert!(
        found[3].starts_with("src/exports.rs:") && found[3].ends_with(": #[unsafe(no_mangle)]"),
        "{found:#?}"
    );
    calls(include_str!("../src/allocator.rs"));
}

/// The allocator module's lines with `unsafe`: the block that calls `mi_process_info`, the
/// declaration of `mi_stats_get`, and the call to it.
fn allocator_lines(found: &[String]) {
    let ends = [
        ": unsafe {",
        ": unsafe extern \"C\" {",
        ": let read = unsafe { mi_stats_get(&mut stats) };",
    ];
    for (line, end) in found.iter().zip(ends) {
        assert!(
            line.starts_with("src/allocator.rs:") && line.ends_with(end),
            "{found:#?}"
        );
    }
}

/// The `unsafe` blocks of an allocator module call one function each, mimalloc's
/// `mi_process_info` outside Windows and `mi_stats_get` on Windows, and its `extern` block
/// declares that one function alone.
fn calls(allocator: &str) {
    let blocks: Vec<_> = allocator
        .match_indices("unsafe {")
        .map(|(at, _)| {
            let block = &allocator[at..];
            &block[..block.find("};").unwrap()]
        })
        .collect();
    assert_eq!(blocks.len(), 2, "{blocks:#?}");
    for block in &blocks {
        assert_eq!(block.matches('(').count(), 1, "{block}");
    }
    assert!(
        blocks[0].contains("libmimalloc_sys::mi_process_info("),
        "{blocks:#?}"
    );
    assert_eq!(
        blocks[1], "unsafe { mi_stats_get(&mut stats) ",
        "{blocks:#?}"
    );
    let declared = &allocator[allocator.find("unsafe extern \"C\" {").unwrap()..];
    let declared = &declared[..declared.find("\n}").unwrap()];
    assert_eq!(declared.matches("fn ").count(), 1, "{declared}");
    assert!(
        declared.contains("fn mi_stats_get(stats: *mut Stats) -> bool;"),
        "{declared}"
    );
    let windows = |at: usize| allocator[..at].trim_end().ends_with("#[cfg(windows)]");
    let at = |text: &str| allocator.find(text).unwrap();
    assert!(windows(at("unsafe extern")), "the declaration is Windows's");
    let functions: Vec<_> = allocator.match_indices("fn native_memory()").collect();
    assert_eq!(functions.len(), 2, "one per platform");
    let attribute = |at: usize| {
        let before = allocator[..at].trim_end();
        let before = &before[..before.rfind('\n').unwrap()];
        before[before.rfind('\n').unwrap() + 1..].trim().to_owned()
    };
    let attributes: Vec<_> = functions.iter().map(|(at, _)| attribute(*at)).collect();
    assert_eq!(
        attributes,
        ["#[cfg(not(windows))]", "#[cfg(windows)]"],
        "each platform's call in its own function"
    );
    assert!(at("mi_process_info(") < functions[1].0, "outside Windows");
    assert!(at("unsafe { mi_stats_get") > functions[1].0, "on Windows");
}

#[test]
fn the_python_crate_has_only_the_allocators_calls() {
    let root = python();
    let found = lines_in(&root, "unsafe");
    assert_eq!(found.len(), 3, "{found:#?}");
    allocator_lines(&found);
    calls(&std::fs::read_to_string(root.join("src/allocator.rs")).unwrap());
    let found = lines_in(&root, "unsafe_code");
    assert_eq!(found.len(), 1, "{found:#?}");
    let lib = std::fs::read_to_string(root.join("src/lib.rs")).unwrap();
    let lib: Vec<_> = lib.lines().map(str::trim).collect();
    let allow = lib.iter().position(|line| *line == "#[allow(unsafe_code)]");
    assert_eq!(
        allow.and_then(|at| lib.get(at + 1)),
        Some(&"mod allocator;"),
        "the allow is on the allocator module"
    );
}

#[test]
fn the_lint_is_allowed_on_the_two_modules_only() {
    let found = lines_with("unsafe_code");
    assert_eq!(found.len(), 2, "{found:#?}");
    for line in &found {
        assert!(
            line.starts_with("src/lib.rs:") && line.ends_with(": #[allow(unsafe_code)]"),
            "{found:#?}"
        );
    }
    let lib: Vec<_> = include_str!("../src/lib.rs")
        .lines()
        .map(str::trim)
        .collect();
    let modules: Vec<_> = lib
        .iter()
        .enumerate()
        .filter(|(_, line)| **line == "#[allow(unsafe_code)]")
        .map(|(at, _)| lib.get(at + 1).copied())
        .collect();
    assert_eq!(
        modules,
        [Some("pub mod allocator;"), Some("pub mod exports;")],
        "the allows are on the two modules"
    );
}
