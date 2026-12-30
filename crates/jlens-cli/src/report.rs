//! Human-readable rendering of diagnostics, with the offending source line and a caret.

use std::cell::Cell;
use std::fmt::Write as _;
use std::ops::Range;

use jlens_core::{Diagnostic, Severity};
use unicode_width::UnicodeWidthChar as _;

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
        // A byte order mark is before the first line, as in an editor.
        let first = match source.strip_prefix('\u{feff}') {
            Some(text) => source.len() - text.len(),
            None => 0,
        };
        let after = source.match_indices('\n').map(|(at, _)| at + 1);
        Lines {
            source,
            starts: std::iter::once(first).chain(after).collect(),
            last: Cell::new((first, 1)),
        }
    }

    /// The 1-based line and column of a byte offset, the column counted in characters.
    pub fn location(&self, offset: usize) -> (usize, usize) {
        let offset = offset.clamp(self.starts[0], self.source.len());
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
    ///
    /// Of a long line it shows the part around the place: each of the 10,000 diagnostics of one of
    /// 40 KB wrote it whole, 600 MB in all (0.41 #20).
    pub fn render(&self, name: &str, d: &Diagnostic) -> String {
        let severity = match d.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let (line_no, column) = self.location(d.span.start);
        let line_start = self.starts[line_no - 1];
        let next = self.starts.get(line_no);
        let line_end = next.map_or(self.source.len(), |next| next - 1);
        let line = self.source[line_start..line_end].trim_end_matches('\r');
        let within =
            |offset: usize| offset.max(line_start).min(line_start + line.len()) - line_start;
        let start = within(d.span.start);
        let excerpt = Excerpt::of(line, start..within(d.span.end).max(start));
        let gutter = line_no.to_string().len();

        // The message keeps to its line, which a CI's problem matcher reads before ` --> `: the
        // service quotes a source of several lines by its first, and any other line break is a
        // space.
        let message: Vec<&str> = (d.message.split(['\n', '\r']))
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect();
        let (message, name) = (plain(&message.join(" ")), plain(name));
        let mut out = String::new();
        let _ = writeln!(out, "{severity}[{}]: {message}", d.code);
        let _ = writeln!(out, "{:gutter$}--> {name}:{line_no}:{column}", "");
        let _ = writeln!(out, "{:gutter$} |", "");
        let _ = writeln!(out, "{line_no} | {}", excerpt.text);
        let _ = writeln!(
            out,
            "{:gutter$} | {}{}",
            "",
            " ".repeat(excerpt.margin),
            "^".repeat(excerpt.marked)
        );
        out
    }
}

/// The part of a line that a report shows, and where in it the marks go under what it points at, in
/// columns.
struct Excerpt {
    text: String,
    margin: usize,
    marked: usize,
}

impl Excerpt {
    /// The columns of a line that are shown at most, and how many of them come before the place
    /// where as many follow it.
    const COLUMNS: usize = 140;
    const BEFORE: usize = 60;

    /// `line` around the bytes `marked`: all of it when it fits, and `…` where it is cut.
    fn of(line: &str, marked: Range<usize>) -> Excerpt {
        let (before, after) = line.split_at(marked.start);
        // Each side has the columns that the other leaves.
        let (_, follow) = fitting(after.chars(), Self::COLUMNS - Self::BEFORE);
        let (kept, margin) = fitting(before.chars().rev(), Self::COLUMNS - follow);
        let (end, _) = fitting(after.chars(), Self::COLUMNS - margin);
        let mut text = String::new();
        let cut = kept < before.len();
        text.extend(cut.then_some('…'));
        let shown = &line[before.len() - kept..before.len() + end];
        shown.chars().for_each(|c| show(c, &mut text));
        text.extend((end < after.len()).then_some('…'));
        let pointed = after[..end.min(marked.len())].chars().map(columns);
        Excerpt {
            text,
            margin: margin + usize::from(cut),
            marked: pointed.sum::<usize>().max(1),
        }
    }
}

/// The bytes of the first of `characters` that fit in `most` columns, and the columns they take.
fn fitting(characters: impl Iterator<Item = char>, most: usize) -> (usize, usize) {
    let (mut bytes, mut taken) = (0, 0);
    for c in characters {
        let width = columns(c);
        if taken + width > most {
            break;
        }
        bytes += c.len_utf8();
        taken += width;
    }
    (bytes, taken)
}

/// What a tab is shown as: how far one goes depends on the terminal, and on what is before it.
const TAB: &str = "    ";

/// Adds `c` to a line as a report shows it, in as many columns as [`columns`] tells.
fn show(c: char, line: &mut String) {
    match c {
        '\t' => line.push_str(TAB),
        c => line.push(symbol(c).unwrap_or(c)),
    }
}

/// The columns that a character takes where [`show`] shows it.
fn columns(c: char) -> usize {
    match c {
        '\t' => TAB.len(),
        c if symbol(c).is_some() => 1,
        c => c.width().unwrap_or(0),
    }
}

/// What stands for a character that is not shown as itself: one that a terminal obeys, as the start
/// of an escape sequence, a carriage return, which some read as the end of the line, and one that
/// changes the direction of what follows, or that nobody would see.
fn symbol(c: char) -> Option<char> {
    match c {
        '\0'..='\u{1f}' => char::from_u32(0x2400 + u32::from(c)),
        '\u{7f}' => Some('␡'),
        '\u{80}'..='\u{9f}'
        | '\u{ad}'
        | '\u{61c}'
        | '\u{200b}'
        | '\u{200e}'
        | '\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}'
        | '\u{feff}'
        | '\u{e0000}'..='\u{e007f}' => Some('\u{fffd}'),
        _ => None,
    }
}

/// `text`, a message or a file's name, as a report shows it.
pub fn plain(text: &str) -> String {
    let shown = |c| match c {
        '\t' => ' ',
        c => symbol(c).unwrap_or(c),
    };
    text.chars().map(shown).collect()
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

    fn warning(message: &str, start: usize, end: usize) -> Diagnostic {
        Diagnostic {
            severity: Severity::Warning,
            code: "W0000".into(),
            message: message.into(),
            span: jlens_core::ast::Span { start, end },
        }
    }

    #[test]
    fn keeps_a_message_on_its_line() {
        let d = warning("because of a[\r\n  b\n]; and so on", 0, 1);
        let text = render("a[\n  b\n]", "<expr>", &d);
        assert!(
            text.starts_with("warning[W0000]: because of a[ b ]; and so on\n --> <expr>:1:1\n"),
            "{text}"
        );
    }

    /// The line and the marks under it of a report of `marked`, the first in `source`.
    fn shown(source: &str, marked: &str) -> (String, String) {
        let start = source.find(marked).unwrap();
        let text = render(source, "x", &warning("", start, start + marked.len()));
        let mut lines = text.lines().skip(3).map(|line| line[4..].to_owned());
        (lines.next().unwrap(), lines.next().unwrap())
    }

    /// The marks were as many columns after the margin as characters before what they point at,
    /// where a tab takes more than one, some characters two and an accent of its own none
    /// (0.41 #20).
    #[test]
    fn the_marks_are_under_what_they_point_at() {
        for (source, marked, line, marks) in [
            (
                "\t\t$x := bogus(",
                "bogus",
                "        $x := bogus(",
                "              ^^^^^",
            ),
            ("a\t+\tb", "b", "a    +    b", "          ^"),
            ("'承認' & b", "b", "'承認' & b", "         ^"),
            ("'承認' & b", "'承認'", "'承認' & b", "^^^^^^"),
            (
                "'e\u{301}\u{302}' & b",
                "b",
                "'e\u{301}\u{302}' & b",
                "      ^",
            ),
            ("a & b\r\nc", "b", "a & b", "    ^"),
            // An empty place, at the end of the line.
            ("a +\r\n", "\r", "a +", "   ^"),
        ] {
            assert_eq!(shown(source, marked), (line.into(), marks.into()));
        }
    }

    /// The text of a file reached the terminal, or the log of a CI, as it was: with an escape
    /// sequence that colours or erases what is there, or a carriage return that makes what follows
    /// a line of its own.
    #[test]
    fn what_a_terminal_obeys_is_shown() {
        let line = "a\u{1b}[31m & \r::error::b & '\u{202e}\u{7f}\u{9b}'";
        let expected = "a␛[31m & ␍::error::b & '\u{fffd}␡\u{fffd}'";
        assert_eq!(
            shown(line, "::error"),
            (expected.into(), "          ^^^^^^^".into())
        );
        let d = warning("Unknown $\u{1b}[31m\ta", 0, 1);
        let text = render("a", "rules/\n::error::.jsonata", &d);
        let head = "warning[W0000]: Unknown $␛[31m a\n --> rules/␊::error::.jsonata:1:1\n";
        assert!(text.starts_with(head), "{text}");
    }

    /// A line that is long is shown around the place, and the rest of it is not read.
    #[test]
    fn a_long_line_is_shown_around_the_place() {
        let digits = |length: usize| -> String {
            (0..length)
                .map(|i| (b'0' + (i % 10) as u8) as char)
                .collect()
        };
        // One that fits is shown whole, wherever the place is.
        for at in [0, 70, 139] {
            let line = format!("{}x{}", digits(at), digits(139 - at));
            assert_eq!(shown(&line, "x"), (line, " ".repeat(at) + "^"));
        }
        // Past it, 140 columns of it: 60 before the place, or more where fewer follow.
        let source = format!("{}x{}", digits(500), digits(500));
        let (line, marks) = shown(&source, "x");
        assert_eq!(line, format!("…{}…", &source[440..580]));
        assert_eq!(marks, " ".repeat(61) + "^");
        let source = format!("{}x{}", digits(500), digits(9));
        let (line, marks) = shown(&source, "x");
        assert_eq!(line, format!("…{}", &source[370..]));
        assert_eq!(marks, " ".repeat(131) + "^");
        let source = format!("{}x{}", digits(9), digits(500));
        let (line, marks) = shown(&source, "x");
        assert_eq!(line, format!("{}…", &source[..140]));
        assert_eq!(marks, " ".repeat(9) + "^");
        // What is pointed at may be longer too.
        let source = format!("{}{}", digits(100), "x".repeat(500));
        let (line, marks) = shown(&source, &"x".repeat(500));
        assert_eq!(line, format!("…{}…", &source[40..180]));
        assert_eq!(marks, " ".repeat(61) + &"^".repeat(80));
    }

    /// The mark is no character of the first line, as an editor counts its columns.
    #[test]
    fn a_byte_order_mark_takes_no_column() {
        let source = "\u{feff}a + b\nc";
        let lines = Lines::of(source);
        let offsets = [0, 3, 7, 9, 10, 99];
        let places = offsets.map(|offset| lines.location(offset));
        assert_eq!(places, [(1, 1), (1, 1), (1, 5), (2, 1), (2, 2), (2, 2)]);
        assert_eq!(shown(source, "\u{feff}"), ("a + b".into(), "^".into()));
        assert_eq!(shown(source, "b"), ("a + b".into(), "    ^".into()));
        assert_eq!(Lines::of("\u{feff}").location(0), (1, 1));
    }
}
