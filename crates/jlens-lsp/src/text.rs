//! Positions in documents: LSP line/character pairs and byte offsets.

use std::cell::OnceCell;

use jlens_core::Offsets;
use lsp_types::{Position, Range, TextDocumentContentChangeEvent};

/// How the `character` of a position counts: UTF-16 code units (the LSP default) or bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf16,
    Utf8,
}

/// The start of each line of a text, for converting between positions and byte offsets.
///
/// A line ends with `\n`, `\r\n` or a `\r` alone, as the protocol says and the editors that send
/// positions read it: counted without the last, every position after one was in the line before
/// (0.41 #19).
pub struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
    encoding: Encoding,
    /// The UTF-16 offsets of the text, which its first position asks for: counted from the start
    /// of the line, those of the many problems of one long line would each walk it.
    units: OnceCell<Offsets>,
}

impl<'a> LineIndex<'a> {
    pub fn new(text: &'a str, encoding: Encoding) -> Self {
        let bytes = text.as_bytes();
        let ends = |at: usize| match bytes[at] {
            b'\n' => true,
            b'\r' => bytes.get(at + 1) != Some(&b'\n'),
            _ => false,
        };
        let mut starts = vec![0];
        starts.extend((0..bytes.len()).filter(|at| ends(*at)).map(|at| at + 1));
        LineIndex {
            text,
            starts,
            encoding,
            units: OnceCell::new(),
        }
    }

    fn units(&self) -> &Offsets {
        self.units.get_or_init(|| Offsets::new(self.text))
    }

    /// The byte offset of a position. A position past the end of its line is the end of the line;
    /// a line past the end of the text is the end of the text; a position inside a character is
    /// the start of the character.
    pub fn offset(&self, position: Position) -> usize {
        let Some(&start) = self.starts.get(position.line as usize) else {
            return self.text.len();
        };
        let character = position.character as usize;
        let offset = match self.encoding {
            Encoding::Utf16 => {
                let units = self.units();
                units.to_byte(units.to_utf16(start).saturating_add(character))
            }
            Encoding::Utf8 => self.whole(start.saturating_add(character)),
        };
        offset.min(self.line_end(position.line as usize))
    }

    /// The position of a byte offset (clamped to the text, and to the start of a character).
    pub fn position(&self, offset: usize) -> Position {
        let offset = self.whole(offset);
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let start = self.starts[line];
        let character = match self.encoding {
            Encoding::Utf16 => self.units().to_utf16(offset) - self.units().to_utf16(start),
            Encoding::Utf8 => offset - start,
        };
        Position::new(line as u32, character as u32)
    }

    /// `offset`, or the start of the character that it is inside, or the end of the text.
    fn whole(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }

    pub fn range(&self, span: jlens_core::Span) -> Range {
        Range::new(self.position(span.start), self.position(span.end))
    }

    /// The end of a line's text, before its line break.
    fn line_end(&self, line: usize) -> usize {
        match self.starts.get(line + 1) {
            None => self.text.len(),
            Some(next) if self.text[self.starts[line]..*next].ends_with("\r\n") => next - 2,
            Some(next) => next - 1,
        }
    }
}

/// Applies the changes of a `didChange` notification, in order: the positions of each are those of
/// the text that the one before leaves.
///
/// An editor that changes many places at once, as to replace a word everywhere, sends them from the
/// last to the first (Visual Studio Code does), where each leaves the text before it as it was. Those
/// are made at once: one at a time, each would read the lines of the whole text again.
pub fn apply_changes(
    text: &mut String,
    changes: Vec<TextDocumentContentChangeEvent>,
    encoding: Encoding,
) {
    let mut changes = changes.into_iter().peekable();
    while let Some(change) = changes.next() {
        let Some(range) = change.range else {
            *text = change.text;
            continue;
        };
        let index = LineIndex::new(text, encoding);
        let place = |range: Range| {
            let start = index.offset(range.start);
            start..index.offset(range.end).max(start)
        };
        let mut edits = vec![(place(range), change.text)];
        // Those that end before the last one starts are of this text too. One that ends right there
        // may not be, as the text put there may go on with its line.
        while let Some(before) = changes.peek().and_then(|next| Some(place(next.range?)))
            && edits
                .last()
                .is_some_and(|(last, _)| before.end < last.start)
            && let Some(change) = changes.next()
        {
            edits.push((before, change.text));
        }
        let mut changed = String::with_capacity(text.len());
        let mut rest = 0;
        for (place, new) in edits.iter().rev() {
            changed.push_str(&text[rest..place.start]);
            changed.push_str(new);
            rest = place.end;
        }
        changed.push_str(&text[rest..]);
        *text = changed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_code_units_or_bytes() {
        let text = "a𝄞é\r\nb";
        let utf16 = LineIndex::new(text, Encoding::Utf16);
        assert_eq!(utf16.offset(Position::new(0, 1)), 1);
        assert_eq!(utf16.offset(Position::new(0, 3)), 5); // after 𝄞 (two code units)
        assert_eq!(utf16.offset(Position::new(0, 2)), 1); // inside 𝄞: its start
        assert_eq!(utf16.offset(Position::new(0, 4)), 7);
        assert_eq!(utf16.offset(Position::new(0, 99)), 7); // past the end of the line, before \r
        assert_eq!(utf16.offset(Position::new(1, 0)), 9);
        assert_eq!(utf16.offset(Position::new(5, 0)), text.len());
        assert_eq!(utf16.position(5), Position::new(0, 3));
        assert_eq!(utf16.position(6), Position::new(0, 3)); // inside é
        assert_eq!(utf16.position(10), Position::new(1, 1));
        assert_eq!(utf16.position(99), Position::new(1, 1));

        let utf8 = LineIndex::new(text, Encoding::Utf8);
        assert_eq!(utf8.offset(Position::new(0, 5)), 5);
        assert_eq!(utf8.position(7), Position::new(0, 7));
    }

    /// A `\r` alone was a character of its line (0.41 #19).
    #[test]
    fn a_carriage_return_alone_ends_a_line() {
        let index = LineIndex::new("ab\r", Encoding::Utf16);
        assert_eq!(index.offset(Position::new(0, 3)), 2);
        assert_eq!(index.offset(Position::new(1, 0)), 3);
        let text = "a\rb\r\nc\n\rd";
        for encoding in [Encoding::Utf16, Encoding::Utf8] {
            let index = LineIndex::new(text, encoding);
            for (line, name) in ["a", "b", "c", "", "d"].iter().enumerate() {
                let start = index.offset(Position::new(line as u32, 0));
                let end = index.offset(Position::new(line as u32, 9));
                assert_eq!(&text[start..end], *name);
                assert_eq!(index.position(start), Position::new(line as u32, 0));
            }
        }
    }

    /// Each position was counted from the start of its line, and each change of many read the lines
    /// of the whole text (0.41 #19).
    #[test]
    fn many_changes_from_the_last_to_the_first_are_one() {
        let mut text = "é𝄞 a\rb a\r\na".repeat(50);
        let expected = text.replace('a', "xé");
        let index = LineIndex::new(&text, Encoding::Utf16);
        let places = text.match_indices('a').map(|(at, a)| {
            let range = Range::new(index.position(at), index.position(at + a.len()));
            TextDocumentContentChangeEvent {
                range: Some(range),
                range_length: None,
                text: "xé".into(),
            }
        });
        let mut changes: Vec<_> = places.collect();
        changes.reverse();
        apply_changes(&mut text, changes, Encoding::Utf16);
        assert_eq!(text, expected);
    }

    /// One that ends where the one before starts reads the text that is there since.
    #[test]
    fn changes_that_touch_are_made_one_after_the_other() {
        let insert = |line, character, text: &str| TextDocumentContentChangeEvent {
            range: Some(Range::new(
                Position::new(line, character),
                Position::new(line, character),
            )),
            range_length: None,
            text: text.into(),
        };
        for (text, changes, expected) in [
            (
                "ab\n",
                vec![insert(0, 2, "XYZ"), insert(0, 4, "-")],
                "abXY-Z\n",
            ),
            (
                "a\rb",
                vec![insert(1, 0, "\n"), insert(1, 0, "-")],
                "a\r\n-b",
            ),
        ] {
            let mut text = text.to_owned();
            apply_changes(&mut text, changes, Encoding::Utf16);
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn changes_apply_in_order() {
        let mut text = String::from("items.\nprice");
        let change = |range: Option<Range>, text: &str| TextDocumentContentChangeEvent {
            range,
            range_length: None,
            text: text.into(),
        };
        apply_changes(
            &mut text,
            vec![
                change(
                    Some(Range::new(Position::new(0, 6), Position::new(0, 6))),
                    "𝄞",
                ),
                change(
                    Some(Range::new(Position::new(1, 0), Position::new(1, 5))),
                    "tax",
                ),
                // Reversed ranges are treated as empty.
                change(
                    Some(Range::new(Position::new(0, 8), Position::new(0, 6))),
                    "!",
                ),
            ],
            Encoding::Utf16,
        );
        assert_eq!(text, "items.𝄞!\ntax");
        apply_changes(&mut text, vec![change(None, "new")], Encoding::Utf16);
        assert_eq!(text, "new");
    }
}

#[cfg(test)]
mod properties {
    use super::*;
    use proptest::prelude::*;

    /// The position of the character at `index` of `chars`, counted the slow way.
    fn position_of(chars: &[char], index: usize, encoding: Encoding) -> Position {
        let before = &chars[..index];
        let ends = |i: &usize| match chars[*i] {
            '\r' => chars.get(i + 1) != Some(&'\n'),
            c => c == '\n',
        };
        let line = (0..index).filter(ends).count();
        let start = (0..index).rev().find(ends).map_or(0, |i| i + 1);
        let character: usize = before[start..]
            .iter()
            .map(|c| match encoding {
                Encoding::Utf16 => c.len_utf16(),
                Encoding::Utf8 => c.len_utf8(),
            })
            .sum();
        Position::new(line as u32, character as u32)
    }

    fn text() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop::sample::select(&["a", "é", "𝄞", "\n", "\r\n", "\r", " ", "$", "."][..]),
            0..30,
        )
        .prop_map(|parts| parts.concat())
    }

    proptest! {
        #[test]
        fn edits_at_character_boundaries_splice_the_text(
            start in text(),
            edits in prop::collection::vec((any::<prop::sample::Index>(), any::<prop::sample::Index>(), text(), any::<bool>()), 1..6),
            utf8 in any::<bool>(),
            at_once in any::<bool>(),
        ) {
            let encoding = if utf8 { Encoding::Utf8 } else { Encoding::Utf16 };
            let mut text = start.clone();
            let mut model: Vec<char> = start.chars().collect();
            let mut changes = Vec::new();
            let mut last = 0;
            for (a, b, insert, before) in edits {
                // Some follow the one before from the last to the first, as an editor sends them.
                let most = if before { last } else { model.len() };
                // Positions between a `\r` and its `\n` are not character positions of a line.
                let boundaries: Vec<usize> = (0..=most)
                    .filter(|&i| !(i > 0 && model[i - 1] == '\r' && model.get(i) == Some(&'\n')))
                    .collect();
                let (mut from, mut to) = (*a.get(&boundaries), *b.get(&boundaries));
                if from > to {
                    std::mem::swap(&mut from, &mut to);
                }
                let range = Range::new(position_of(&model, from, encoding), position_of(&model, to, encoding));
                changes.push(TextDocumentContentChangeEvent { range: Some(range), range_length: None, text: insert.clone() });
                model.splice(from..to, insert.chars());
                last = from;
                if !at_once {
                    apply_changes(&mut text, std::mem::take(&mut changes), encoding);
                    prop_assert_eq!(&text, &model.iter().collect::<String>());
                }
            }
            apply_changes(&mut text, changes, encoding);
            prop_assert_eq!(&text, &model.iter().collect::<String>());
        }

        #[test]
        fn any_position_converts_without_panicking(text in text(), line in 0u32..12, character in 0u32..40, offset in 0usize..120) {
            for encoding in [Encoding::Utf8, Encoding::Utf16] {
                let index = LineIndex::new(&text, encoding);
                let byte = index.offset(Position::new(line, character));
                prop_assert!(byte <= text.len() && text.is_char_boundary(byte));
                let position = index.position(offset);
                prop_assert!(index.offset(position) <= text.len());
            }
        }
    }
}
