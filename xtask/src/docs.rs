//! `cargo xtask doc-check`: runs the JSONata examples of the documentation, and checks its links
//! and its tables.
//!
//! Examples are fenced blocks tagged `jsonata-example`:
//!
//! ````text
//! ```jsonata-example
//! input: address.json
//! Phone[type = 'mobile'].number
//! => "077 7700 1234"
//! ```
//! ````
//!
//! - Optional header lines come first. `input:` is followed by a file in `docs/examples/` or by
//!   inline JSON. `bindings:` is followed by a JSON object of variables. Without `input:`,
//!   there is no input document. `differs:` marks an example whose result differs in jsonata-js,
//!   with the reason; `benches/compare/doc-examples.mjs` skips it.
//! - The expression follows, on one or more lines, up to a line starting with `=>`.
//! - The expected result follows `=>`: JSON (which may span several lines), `undefined`,
//!   `error CODE`, or `*` for "any result" (for `$now()` and the like).

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use jlens_core::{Bindings, Expression, Options};
use serde_json::Value;

use crate::{compatibility, root};

pub fn check() -> Result<()> {
    let book = root().join("docs/src");
    let mut pages = Vec::new();
    collect_markdown(&book, &mut pages)?;
    pages.sort();
    // Markdown outside the book whose links and tables are checked too.
    let mut others = vec![
        root().join("README.md"),
        root().join("examples/web-editor/README.md"),
    ];
    for entry in fs::read_dir(root().join("crates"))? {
        let readme = entry?.path().join("README.md");
        if readme.exists() {
            others.push(readme);
        }
    }
    // The notes kept outside the book, which the book links to on GitHub.
    let mut notes = Vec::new();
    collect_markdown(&root().join("docs/notes"), &mut notes)?;
    notes.sort();
    others.extend(notes);

    let mut failures = Vec::new();
    let mut examples = 0;
    for page in &pages {
        let text = fs::read_to_string(page)?;
        examples += check_examples(page, &text, &mut failures)?;
    }
    let differences = compatibility::check(&mut failures)?;
    let mut anchors = AnchorCache::default();
    for page in pages.iter().chain(&others) {
        let text = fs::read_to_string(page)?;
        check_links(page, &text, &mut anchors, &mut failures)?;
        check_tables(page, &text, &mut failures);
    }
    check_summary(&book, &pages, &mut failures)?;

    for failure in &failures {
        eprintln!("{failure}\n");
    }
    if !failures.is_empty() {
        bail!("{} documentation problem(s)", failures.len());
    }
    println!(
        "{examples} examples, {differences} of compatibility.md's, and the links and tables of {} \
         pages are correct",
        pages.len() + others.len()
    );
    Ok(())
}

fn collect_markdown(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_markdown(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
    Ok(())
}

fn relative(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

/// The lines of a page that are in no code block, each with its number.
fn prose(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut in_code = false;
    text.lines().enumerate().filter_map(move |(n, line)| {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            return None;
        }
        (!in_code).then_some((n + 1, line))
    })
}

// --- Examples --------------------------------------------------------------------------------

#[derive(Debug, Default)]
pub(crate) struct Example {
    pub(crate) line: usize,
    pub(crate) input: Option<String>,
    pub(crate) bindings: Option<String>,
    pub(crate) expression: String,
    pub(crate) expected: String,
}

/// Runs the examples of one page; returns how many there were.
fn check_examples(page: &Path, text: &str, failures: &mut Vec<String>) -> Result<usize> {
    let mut count = 0;
    for example in examples(text) {
        count += 1;
        if let Err(problem) = run_example(&example) {
            failures.push(format!(
                "{}:{}: {problem}\n  expression: {}",
                relative(page),
                example.line,
                example.expression.replace('\n', "\n              ")
            ));
        }
    }
    Ok(count)
}

fn examples(text: &str) -> Vec<Example> {
    let mut out = Vec::new();
    let mut lines = text.lines().enumerate();
    while let Some((n, line)) = lines.next() {
        if line.trim_start() != "```jsonata-example" {
            continue;
        }
        // Examples inside list items are indented like their fence.
        let indent = line.len() - line.trim_start().len();
        let mut body = Vec::new();
        for (_, line) in lines.by_ref() {
            if line.trim_start().starts_with("```") {
                break;
            }
            let strip = line.len() - line.trim_start().len();
            body.push(&line[strip.min(indent)..]);
        }
        let mut example = Example {
            line: n + 1,
            ..Example::default()
        };
        let mut rest = body.as_slice();
        while let Some((first, tail)) = rest.split_first() {
            if let Some(input) = first.strip_prefix("input:") {
                example.input = Some(input.trim().to_owned());
            } else if let Some(bindings) = first.strip_prefix("bindings:") {
                example.bindings = Some(bindings.trim().to_owned());
            } else if first.starts_with("differs:") {
                // A documented difference from jsonata-js (for `benches/compare/doc-examples.mjs`).
            } else {
                break;
            }
            rest = tail;
        }
        let split = rest.iter().position(|l| l.starts_with("=>"));
        let (expression, expected) = match split {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, &[][..]),
        };
        example.expression = expression.join("\n");
        example.expected = expected
            .join("\n")
            .strip_prefix("=>")
            .unwrap_or("")
            .trim()
            .to_owned();
        out.push(example);
    }
    out
}

/// Evaluates an example; fails when its input or its bindings cannot be read.
pub(crate) fn evaluate(example: &Example) -> Result<jlens_core::Result<Option<Value>>, String> {
    let input = match &example.input {
        None => None,
        Some(spec) if spec.starts_with(['{', '[', '"']) || spec.parse::<f64>().is_ok() => Some(
            serde_json::from_str::<Value>(spec)
                .map_err(|e| format!("invalid inline input: {e}"))?,
        ),
        Some(file) => {
            let path = root().join("docs/examples").join(file);
            let text = fs::read_to_string(&path)
                .map_err(|e| format!("cannot read {}: {e}", relative(&path)))?;
            Some(serde_json::from_str(&text).map_err(|e| format!("invalid {file}: {e}"))?)
        }
    };
    let bindings: Bindings = match &example.bindings {
        None => Bindings::new(),
        Some(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map.into_iter().collect(),
            _ => return Err("bindings must be a JSON object".into()),
        },
    };
    let options = Options::new().timeout(Duration::from_secs(5));
    Ok(Expression::compile(&example.expression)
        .and_then(|expr| expr.evaluate_with(input.as_ref(), &bindings, &options)))
}

fn run_example(example: &Example) -> Result<(), String> {
    let expected = example.expected.as_str();
    if expected.is_empty() {
        return Err("no expected result (a line starting with `=>`)".into());
    }
    match (evaluate(example)?, expected) {
        (Ok(_), "*") => Ok(()),
        (Ok(None), "undefined") => Ok(()),
        (Err(err), code) if code.starts_with("error ") => {
            let want = code.trim_start_matches("error ").trim();
            if err.code() == want {
                Ok(())
            } else {
                Err(format!(
                    "expected error {want}, got {}: {}",
                    err.code(),
                    err.message()
                ))
            }
        }
        (Err(err), _) => Err(format!("failed with {}: {}", err.code(), err.message())),
        (Ok(actual), code) if code.starts_with("error ") => Err(format!(
            "expected {code}, got {}",
            actual.map_or("undefined".into(), |v| compact(&v))
        )),
        (Ok(actual), _) => {
            let want: Value = serde_json::from_str(expected)
                .map_err(|e| format!("the expected result is not JSON ({e}): {expected}"))?;
            match actual {
                Some(actual) if same(&actual, &want) => Ok(()),
                Some(actual) => Err(format!(
                    "expected {}\n  got      {}",
                    compact(&want),
                    compact(&actual)
                )),
                None => Err(format!("expected {}, got undefined", compact(&want))),
            }
        }
    }
}

/// JSON equality, with numbers compared as numbers (`1` equals `1.0`).
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((ka, va), (kb, vb))| ka == kb && same(va, vb))
        }
        _ => a == b,
    }
}

fn compact(v: &Value) -> String {
    jlens_core::format_json(v, false)
}

// --- Links ----------------------------------------------------------------------------------

#[derive(Default)]
struct AnchorCache(HashMap<PathBuf, BTreeSet<String>>);

impl AnchorCache {
    fn anchors(&mut self, page: &Path) -> Result<&BTreeSet<String>> {
        if !self.0.contains_key(page) {
            let text = fs::read_to_string(page)?;
            self.0.insert(page.to_owned(), heading_ids(&text));
        }
        Ok(&self.0[page])
    }
}

/// The ids mdBook gives to the headings of a page.
fn heading_ids(text: &str) -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (_, line) in prose(text) {
        let trimmed = line.trim_start_matches('#');
        if trimmed.len() == line.len() || !trimmed.starts_with(' ') {
            continue;
        }
        let base: String = strip_links(trimmed.trim())
            .chars()
            .filter_map(|c| {
                if c.is_alphanumeric() || c == '_' || c == '-' {
                    Some(c.to_ascii_lowercase())
                } else if c.is_whitespace() {
                    Some('-')
                } else {
                    None
                }
            })
            .collect();
        let n = seen.entry(base.clone()).or_insert(0);
        let id = if *n == 0 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        *n += 1;
        ids.insert(id);
    }
    ids
}

/// `[text](target)` becomes `text`.
fn strip_links(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match (after.find("]("), after.find(')')) {
            (Some(close), Some(end)) if close < end => {
                out.push_str(&after[..close]);
                rest = &after[end + 1..];
            }
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The prefixes of links to the repository's main branch on GitHub.
const REPO_URLS: [&str; 2] = [
    "https://github.com/thkprado/jlens/blob/main/",
    "https://github.com/thkprado/jlens/tree/main/",
];

fn check_links(
    page: &Path,
    text: &str,
    anchors: &mut AnchorCache,
    failures: &mut Vec<String>,
) -> Result<()> {
    for (n, line) in prose(text) {
        for target in link_targets(line) {
            // A link to this repository on GitHub is checked against the working tree.
            let in_repo = REPO_URLS
                .iter()
                .find_map(|prefix| target.strip_prefix(prefix));
            if in_repo.is_none() && (target.contains("://") || target.starts_with("mailto:")) {
                continue;
            }
            let link = in_repo.unwrap_or(&target);
            let (file, anchor) = match link.split_once('#') {
                Some((file, anchor)) => (file, Some(anchor)),
                None => (link, None),
            };
            let resolved = if in_repo.is_some() {
                root().join(file)
            } else if file.is_empty() {
                page.to_owned()
            } else {
                page.parent().unwrap().join(file)
            };
            let problem = if !resolved.exists() {
                Some(format!("broken link `{target}`: no such file"))
            } else if let Some(anchor) = anchor
                && resolved.extension().is_some_and(|e| e == "md")
                && !anchors
                    .anchors(&resolved.canonicalize().context("resolving a link")?)?
                    .contains(anchor)
            {
                Some(format!("broken link `{target}`: no heading `#{anchor}`"))
            } else {
                None
            };
            if let Some(problem) = problem {
                failures.push(format!("{}:{n}: {problem}", relative(page)));
            }
        }
    }
    Ok(())
}

/// The targets of the inline links of a line, outside code spans.
fn link_targets(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut code = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => code = !code,
            b']' if !code && bytes.get(i + 1) == Some(&b'(') => {
                if let Some(end) = line[i + 2..].find(')') {
                    let target = line[i + 2..i + 2 + end].trim();
                    // `[text](target "title")`
                    let target = target.split_whitespace().next().unwrap_or("");
                    if !target.is_empty() {
                        out.push(target.to_owned());
                    }
                    i += 2 + end;
                }
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// Every page of the book must be listed in SUMMARY.md.
fn check_summary(book: &Path, pages: &[PathBuf], failures: &mut Vec<String>) -> Result<()> {
    let summary = fs::read_to_string(book.join("SUMMARY.md"))?;
    let listed: BTreeSet<String> = link_targets_all(&summary).into_iter().collect();
    for page in pages {
        let rel = page
            .strip_prefix(book)
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "/");
        if rel != "SUMMARY.md" && !listed.contains(&rel) {
            failures.push(format!("docs/src/{rel}: not listed in SUMMARY.md"));
        }
    }
    Ok(())
}

fn link_targets_all(text: &str) -> Vec<String> {
    text.lines().flat_map(link_targets).collect()
}

// --- Tables ---------------------------------------------------------------------------------

/// Every row of a table must have as many cells as its header. A page shows no more of a row
/// than that, so one that a `|` splits loses its last cells.
fn check_tables(page: &Path, text: &str, failures: &mut Vec<String>) {
    // The line of the last row, and the cells of its table's header.
    let mut last: Option<(usize, usize)> = None;
    for (n, line) in prose(text) {
        // A table may be in a list or in a quote.
        let row = line.trim_start_matches([' ', '>']).trim_end();
        if !row.starts_with('|') {
            continue;
        }
        // A cell follows each `|`, but one that ends the row.
        let cells = pipes(row).filter(|i| i + 1 < row.len()).count();
        let header = match last {
            Some((line, header)) if line + 1 == n => header,
            _ => cells,
        };
        if cells != header {
            failures.push(format!(
                "{}:{n}: the row has {cells} cells, and the table's header {header} (a `|` in a \
                 cell needs a `\\` before it, in code too)",
                relative(page)
            ));
        }
        last = Some((n, header));
    }
}

/// Where a row of a table has a `|` that no `\` escapes, which ends a cell, in code too.
pub(crate) fn pipes(row: &str) -> impl Iterator<Item = usize> {
    row.match_indices('|')
        .map(|(i, _)| i)
        .filter(|&i| !row[..i].ends_with('\\'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_a_pipe_splits_fails() {
        let page = "| Topic | Code |\n|---|---|\n| `a \\| b` | `S0101` |\n| `a | b` | `S0101` |\n\
                    | one |\n| no pipe | at the end\n\n| another | table | here |\n|---|---|---|\n\
                    ```text\n| in | code |\n| | | |\n```\n> | quoted |\n> |---|\n> | `|x|` |\n";
        let mut failures = Vec::new();
        check_tables(Path::new("page.md"), page, &mut failures);
        let found: Vec<_> = failures
            .iter()
            .map(|failure| failure.split_once(" cells").unwrap().0)
            .collect();
        assert_eq!(
            found,
            [
                "page.md:4: the row has 3",
                "page.md:5: the row has 1",
                "page.md:16: the row has 3",
            ]
        );
    }

    #[test]
    fn links_are_read_outside_code() {
        let page = root().join("docs/src/SUMMARY.md");
        let text =
            "# A title\n[a](#a-title)\n```\n[b](none.md)\n```\n[c](none.md) `[d](none.md)`\n";
        let mut failures = Vec::new();
        let mut anchors = AnchorCache::default();
        anchors
            .0
            .insert(page.canonicalize().unwrap(), heading_ids(text));
        check_links(&page, text, &mut anchors, &mut failures).unwrap();
        assert_eq!(
            failures,
            ["docs/src/SUMMARY.md:6: broken link `none.md`: no such file"]
        );
    }
}
