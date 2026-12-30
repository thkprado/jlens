//! Human-readable rendering of diagnostics, with the offending source line and a caret.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::Write as _;

use jlens_core::{Diagnostic, Severity};

/// A source and where its lines start, found once for all the diagnostics of it: looked for again
/// for each, those of 40,000 diagnostics in as many lines took 5 s.
pub struct Lines<'a> {
    source: &'a str,
    starts: Vec<usize>,
    /// The last place told, and its column: a line may be the whole source, and its diagnostics
    /// come one after another.
    last: Cell<(usize, usize)>,
}

impl<'a> Lines<'a> {
    pub fn of(source: &'a str) -> Self {
        let after = source.match_indices('\n').map(|(at, _)| at + 1);
        Lines {
            source,
            starts: std::iter::once(0).chain(after).collect(),
            last: Cell::new((0, 1)),
        }
    }

    /// The 1-based line and column of a byte offset, the column counted in characters.
    pub fn location(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.source.len());
        let line = self.starts.partition_point(|start| *start <= offset);
        let start = self.starts[line - 1];
        let (last, column) = self.last.get();
        let (from, column) = match (start..=offset).contains(&last) {
            true => (last, column),
            false => (start, 1),
        };
        let column = column + self.source[from..offset].chars().count();
        self.last.set((offset, column));
        (line, column)
    }

    /// Renders a diagnostic like:
    ///
    /// ```text
    /// error[S0202]: Expected "]", got ";"
    ///   --> <expr>:1:16
    ///    |
    ///  1 | Account.Order[0;].Product
    ///    |                ^
    /// ```
    pub fn render(&self, name: &str, d: &Diagnostic) -> String {
        let source = self.source;
        let severity = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let start = d.span.start.min(source.len());
        let (line_no, column) = self.location(start);
        let line_start = self.starts[line_no - 1];
        let next = self.starts.get(line_no);
        let line_end = next.map_or(source.len(), |next| next - 1);
        let line_text = source[line_start..line_end].trim_end_matches('\r');
        let end = d.span.end.clamp(start, line_end);
        let width = source[start..end].chars().count().max(1);
        let gutter = line_no.to_string().len();

        // The message keeps to its line, which a CI's problem matcher reads before ` --> `: the
        // service quotes a source of several lines by its first, and any other line break is a
        // space.
        let message = if d.message.contains(['\n', '\r']) {
            Cow::Owned(
                d.message
                    .split(['\n', '\r'])
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        } else {
            Cow::Borrowed(d.message.as_str())
        };
        let mut out = String::new();
        let _ = writeln!(out, "{severity}[{}]: {message}", d.code);
        let _ = writeln!(out, "{:gutter$}--> {name}:{line_no}:{column}", "");
        let _ = writeln!(out, "{:gutter$} |", "");
        let _ = writeln!(out, "{line_no} | {line_text}");
        let _ = writeln!(
            out,
            "{:gutter$} | {}{}",
            "",
            " ".repeat(column - 1),
            "^".repeat(width)
        );
        out
    }
}

/// [`Lines::render`], for a diagnostic that is alone.
pub fn render(source: &str, name: &str, d: &Diagnostic) -> String {
    Lines::of(source).render(name, d)
}

/// [`Lines::location`], for a place that is alone.
pub fn location(source: &str, offset: usize) -> (usize, usize) {
    Lines::of(source).location(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_at_the_offending_token() {
        let ast = jlens_core::parse_recover("Account.Order[0;].Product");
        let text = render("Account.Order[0;].Product", "<expr>", &ast.diagnostics[0]);
        assert_eq!(
            text,
            "error[S0202]: Expected \"]\", got \";\"\n --> <expr>:1:16\n  |\n1 | Account.Order[0;].Product\n  |                ^\n"
        );
    }

    #[test]
    fn handles_later_lines_and_end_of_input() {
        let src = "(\n  $a := 1;\n  $a +\n)";
        let ast = jlens_core::parse_recover(src);
        let text = render(src, "rule.jsonata", &ast.diagnostics[0]);
        assert!(text.contains("--> rule.jsonata:4:1"), "{text}");
    }

    #[test]
    fn places_told_in_any_order() {
        for source in ["", "a", "aé\n\n𝄞b\r\nc", "\n", "é\n"] {
            let mut offsets: Vec<usize> = (0..=source.len() + 1)
                .filter(|at| *at > source.len() || source.is_char_boundary(*at))
                .collect();
            let onwards = offsets.clone();
            offsets.extend(onwards.iter().rev());
            offsets.extend(
                onwards
                    .iter()
                    .flat_map(|at| [*at, onwards[at % onwards.len()]]),
            );
            let lines = Lines::of(source);
            for at in offsets {
                let before = &source[..at.min(source.len())];
                let line = before.matches('\n').count() + 1;
                let column = before.rsplit('\n').next().unwrap().chars().count() + 1;
                assert_eq!(lines.location(at), (line, column), "{source:?} at {at}");
            }
        }
    }

    #[test]
    fn keeps_a_message_on_its_line() {
        let d = Diagnostic {
            severity: Severity::Warning,
            code: "W0000".into(),
            message: "because of a[\r\n  b\n]; and so on".into(),
            span: jlens_core::ast::Span { start: 0, end: 1 },
        };
        let text = render("a[\n  b\n]", "<expr>", &d);
        assert!(
            text.starts_with("warning[W0000]: because of a[ b ]; and so on\n --> <expr>:1:1\n"),
            "{text}"
        );
    }
}
