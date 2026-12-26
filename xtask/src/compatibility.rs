//! The examples of `docs/src/language/compatibility.md`: what jsonata-js and jlens give for each
//! row of its tables, in `tests/conformance/compatibility.txt`, whose head documents its format.
//! `cargo xtask doc-check` runs them in jlens, and `benches/compare/doc-examples.mjs` in the
//! jsonata-js the page is about, so that a row that no longer tells what the engines do fails:
//! five described a jsonata-js before 2.3.3 (0.41 #12).

use std::fs;

use anyhow::Result;
use jlens_core::format_json;
use serde_json::Value;

use crate::docs::{Example, evaluate};
use crate::root;

const PAGE: &str = "docs/src/language/compatibility.md";
const EXAMPLES: &str = "tests/conformance/compatibility.txt";

/// The examples of one row of the page.
#[derive(Debug)]
struct Row {
    line: usize,
    /// How the row's first cell starts.
    topic: String,
    not_run: bool,
    examples: Vec<Example>,
}

/// Runs the examples in jlens, and checks that they cover the rows of the page; returns how many
/// there are.
pub fn check(failures: &mut Vec<String>) -> Result<usize> {
    let rows = match rows(&fs::read_to_string(root().join(EXAMPLES))?) {
        Ok(rows) => rows,
        Err((line, problem)) => {
            failures.push(format!("{EXAMPLES}:{line}: {problem}"));
            return Ok(0);
        }
    };
    let page = fs::read_to_string(root().join(PAGE))?;
    let topics: Vec<(usize, &str)> = topics(&page).collect();
    let mut shown = vec![false; topics.len()];
    let mut count = 0;
    for row in &rows {
        let problem = match row_of(&topics, &row.topic) {
            Err(problem) => Some(problem),
            Ok(i) if shown[i] => Some("the row was here before"),
            Ok(i) => {
                shown[i] = true;
                match (row.not_run, row.examples.is_empty()) {
                    (true, false) => Some("a row that is not run has examples"),
                    (false, true) => Some("the row has neither examples nor `not run:`"),
                    _ => None,
                }
            }
        };
        if let Some(problem) = problem {
            failures.push(format!("{EXAMPLES}:{}: {problem}: {}", row.line, row.topic));
        }
        for example in &row.examples {
            count += 1;
            if let Err(problem) = run(example) {
                failures.push(format!("{EXAMPLES}:{}: {problem}", example.line));
            }
        }
    }
    for ((line, topic), _) in topics.iter().zip(&shown).filter(|(_, shown)| !**shown) {
        failures.push(format!(
            "{PAGE}:{line}: the row has no examples in {EXAMPLES}, nor why it has none:\n  {topic}"
        ));
    }
    Ok(count)
}

/// The place of the row that `start` names: its whole first cell, or the start of it alone.
fn row_of(topics: &[(usize, &str)], start: &str) -> Result<usize, &'static str> {
    if let Some(i) = topics.iter().position(|(_, topic)| *topic == start) {
        return Ok(i);
    }
    let mut found = (0..topics.len()).filter(|&i| topics[i].1.starts_with(start));
    match (found.next(), found.next()) {
        (Some(i), None) => Ok(i),
        (None, _) => Err("no row of the page starts so"),
        _ => Err("several rows of the page start so"),
    }
}

/// The first cell of each row of the page's tables, with its line.
fn topics(page: &str) -> impl Iterator<Item = (usize, &str)> {
    let rows = page.lines().enumerate().filter_map(|(n, line)| {
        let cells = line.strip_prefix("| ")?;
        // The end of a cell is a `|` that no `\` escapes.
        let end = cells
            .match_indices('|')
            .find(|(i, _)| !cells[..*i].ends_with('\\'))?;
        Some((n + 1, cells[..end.0].trim_end()))
    });
    rows.filter(|(_, topic)| *topic != "Topic")
}

/// Reads the examples, or fails with a line and what is wrong there.
fn rows(text: &str) -> Result<Vec<Row>, (usize, String)> {
    let mut rows: Vec<Row> = Vec::new();
    let mut example = Example::default();
    for (n, line) in text.lines().enumerate() {
        let at = n + 1;
        if line.starts_with('#') || line.is_empty() {
            if !example.expression.is_empty() || example.input.is_some() {
                return Err((at, "the example has no result of jlens".into()));
            }
        } else if let Some(topic) = line.strip_prefix("row: ") {
            rows.push(Row {
                line: at,
                topic: topic.to_owned(),
                not_run: false,
                examples: Vec::new(),
            });
        } else if let Some(row) = rows.last_mut() {
            if line.starts_with("not run: ") {
                row.not_run = true;
            } else if let Some(input) = line.strip_prefix("input: ") {
                example.input = Some(input.to_owned());
            } else if let Some(bindings) = line.strip_prefix("bindings: ") {
                example.bindings = Some(bindings.to_owned());
            } else if line.starts_with("jsonata-js => ") {
                // For `benches/compare/doc-examples.mjs`.
            } else if let Some(expected) = line
                .strip_prefix("jlens => ")
                .or(line.strip_prefix("both => "))
            {
                example.expected = expected.to_owned();
                row.examples.push(std::mem::take(&mut example));
            } else if example.expression.is_empty() {
                example.line = at;
                example.expression = line.to_owned();
            } else {
                example.expression += "\n";
                example.expression += line;
            }
        } else {
            return Err((at, "an example before the first row".into()));
        }
    }
    Ok(rows)
}

/// Whether jlens gives the example's result.
fn run(example: &Example) -> Result<(), String> {
    let (want, position) = match example.expected.split_once(" at ") {
        Some((error, position)) if error.starts_with("error ") => (error, Some(position)),
        _ => (example.expected.as_str(), None),
    };
    let want = match serde_json::from_str::<Value>(want) {
        Ok(json) => format_json(&json, false),
        Err(_) => want.to_owned(),
    };
    let result = evaluate(example)?;
    let got = match &result {
        Ok(None) => "undefined".to_owned(),
        Ok(Some(value)) => format_json(value, false),
        Err(error) => format!("error {}", error.code()),
    };
    let at = result.err().and_then(|error| error.position());
    if got == want && position.is_none_or(|p| at.is_some_and(|at| at.to_string() == p)) {
        return Ok(());
    }
    Err(format!(
        "{}\n  expected {}\n  got      {got}{}",
        example.expression,
        example.expected,
        at.map_or(String::new(), |at| format!(" at {at}"))
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rows_and_examples() {
        let text = "# A comment.\n\nrow: One\nnot run: a limit\n\nrow: `a\\|b`\ninput: 1\n\
                    $ +\n1\njsonata-js => error T2001\njlens => 2\n\n$x\nboth => undefined\n";
        let rows = rows(text).unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].not_run && rows[0].examples.is_empty());
        let [first, second] = rows[1].examples.as_slice() else {
            panic!("two examples");
        };
        assert_eq!(first.expression, "$ +\n1");
        assert_eq!(first.input.as_deref(), Some("1"));
        assert_eq!((first.line, first.expected.as_str()), (8, "2"));
        assert_eq!(second.input, None);
        assert_eq!(run(first), Ok(()));
        assert_eq!(run(second), Ok(()));
        let page = "| Topic | x |\n|---|---|\n| One | y |\n| `a\\|b` c | z |\ntext\n";
        let topics: Vec<_> = topics(page).collect();
        assert_eq!(topics, [(3, "One"), (4, "`a\\|b` c")]);
    }

    #[test]
    fn a_row_is_named_by_its_first_cell_or_its_start() {
        let topics = [(1, "One"), (2, "One more"), (3, "Two")];
        assert_eq!(row_of(&topics, "One"), Ok(0));
        assert_eq!(row_of(&topics, "One m"), Ok(1));
        assert_eq!(row_of(&topics, "T"), Ok(2));
        assert!(row_of(&topics, "O").is_err());
        assert!(row_of(&topics, "Three").is_err());
    }

    #[test]
    fn a_wrong_answer_or_position_fails() {
        let example = |expression: &str, expected: &str| Example {
            expression: expression.into(),
            expected: expected.into(),
            ..Example::default()
        };
        assert_eq!(
            run(&example("{'b': 1, 'a': 1e3}", r#"{"b": 1, "a": 1000}"#)),
            Ok(())
        );
        assert!(run(&example("{'b': 1, 'a': 2}", r#"{"a": 2, "b": 1}"#)).is_err());
        assert_eq!(run(&example("1 + 'a'", "error T2002")), Ok(()));
        assert_eq!(run(&example("1 + 'a'", "error T2002 at 3")), Ok(()));
        assert!(run(&example("1 + 'a'", "error T2002 at 4")).is_err());
        assert!(run(&example("1 + 'a'", "error T2001")).is_err());
    }
}
