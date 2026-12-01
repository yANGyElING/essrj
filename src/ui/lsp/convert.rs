//! Translating between the positions a language server speaks and the ones
//! the editor does.
//!
//! A server counts columns in UTF-16 code units unless it negotiated
//! otherwise. The editor keeps byte offsets into its rope, and
//! gpui-component's own LSP plumbing (`RopeExt::position_to_offset`, the
//! diagnostic set, the completion menu) reads a [`Position`]'s `character` as
//! a count of `char`s. So everything crossing the boundary is converted here,
//! once: server → editor positions before they reach gpui-component, editor
//! byte offsets → server positions before a request goes out.
//!
//! The three agree on ASCII and part ways on everything else: `é` is one
//! char and one UTF-16 unit but two bytes; `🎉` is one char, two UTF-16
//! units and four bytes.

use gpui_component::{Rope, RopeExt as _};
use lsp_types::Position;

/// What a server's `character` counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    pub(crate) fn from_kind(kind: Option<&lsp_types::PositionEncodingKind>) -> Self {
        match kind.map(|k| k.as_str()) {
            Some("utf-8") => Self::Utf8,
            Some("utf-32") => Self::Utf32,
            _ => Self::Utf16,
        }
    }

    fn units(self, c: char) -> usize {
        match self {
            Self::Utf8 => c.len_utf8(),
            Self::Utf16 => c.len_utf16(),
            Self::Utf32 => 1,
        }
    }
}

/// The server's column for the byte offset `byte` into `line`.
pub(crate) fn column_of_byte(line: &str, byte: usize, enc: Encoding) -> u32 {
    line.char_indices()
        .take_while(|(i, _)| *i < byte)
        .map(|(_, c)| enc.units(c))
        .sum::<usize>() as u32
}

/// The byte offset into `line` of the server's column `units`. A column past
/// the end of the line lands at its end; one inside a character (half a
/// surrogate pair) lands before that character.
pub(crate) fn byte_of_column(line: &str, units: u32, enc: Encoding) -> usize {
    let units = units as usize;
    let mut seen = 0;
    for (i, c) in line.char_indices() {
        let next = seen + enc.units(c);
        if next > units {
            return i;
        }
        seen = next;
    }
    line.len()
}

fn line_text(rope: &Rope, row: usize) -> String {
    rope.slice_line(row).to_string()
}

/// A byte offset in the editor → a server position.
pub(crate) fn offset_to_lsp(rope: &Rope, offset: usize, enc: Encoding) -> Position {
    let point = rope.offset_to_point(offset);
    let line = line_text(rope, point.row);
    Position::new(point.row as u32, column_of_byte(&line, point.column, enc))
}

/// A server position → a byte offset in the editor, clamped into the text.
#[cfg(test)]
pub(crate) fn lsp_to_offset(rope: &Rope, pos: Position, enc: Encoding) -> usize {
    let row = pos.line as usize;
    if row >= rope.lines_len() {
        return rope.len();
    }
    let line = line_text(rope, row);
    rope.line_start_offset(row) + byte_of_column(&line, pos.character, enc)
}

/// A server position → the char-counted position gpui-component expects.
pub(crate) fn lsp_to_editor(rope: &Rope, pos: Position, enc: Encoding) -> Position {
    if enc == Encoding::Utf32 {
        return pos;
    }
    let row = pos.line as usize;
    if row >= rope.lines_len() {
        return pos;
    }
    let line = line_text(rope, row);
    let byte = byte_of_column(&line, pos.character, enc);
    Position::new(pos.line, line[..byte].chars().count() as u32)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn pos(line: u32, character: u32) -> Position {
        Position::new(line, character)
    }
    #[test]
    fn columns_count_utf16_units_by_default() {
        // a é 🎉 b: bytes 0,1,3,7 — UTF-16 units 0,1,2,4 — chars 0,1,2,3.
        let line = "aé🎉b";
        let enc = Encoding::Utf16;
        assert_eq!(column_of_byte(line, 0, enc), 0);
        assert_eq!(column_of_byte(line, 1, enc), 1);
        assert_eq!(column_of_byte(line, 3, enc), 2);
        assert_eq!(column_of_byte(line, 7, enc), 4);
        assert_eq!(column_of_byte(line, 8, enc), 5);
        assert_eq!(byte_of_column(line, 2, enc), 3);
        assert_eq!(byte_of_column(line, 4, enc), 7);
        assert_eq!(byte_of_column(line, 5, enc), 8);
        // Half a surrogate pair lands before the character, never inside it.
        assert_eq!(byte_of_column(line, 3, enc), 3);
        // Past the end of the line: the end of the line.
        assert_eq!(byte_of_column(line, 99, enc), 8);
    }

    #[test]
    fn utf8_and_utf32_count_bytes_and_chars() {
        let line = "aé🎉b";
        assert_eq!(column_of_byte(line, 7, Encoding::Utf8), 7);
        assert_eq!(byte_of_column(line, 3, Encoding::Utf8), 3);
        assert_eq!(column_of_byte(line, 7, Encoding::Utf32), 3);
        assert_eq!(byte_of_column(line, 3, Encoding::Utf32), 7);
    }

    #[test]
    fn rope_offsets_and_server_positions_round_trip() {
        let rope = Rope::from("fn a() {}\nlet 🎉 = \"é\";\n");
        let enc = Encoding::Utf16;
        let second = "fn a() {}\n".len();
        let quote = second + "let 🎉 = ".len();
        assert_eq!(offset_to_lsp(&rope, quote, enc), pos(1, 9));
        assert_eq!(lsp_to_offset(&rope, pos(1, 9), enc), quote);
        // A line past the end of the text clamps to the end.
        assert_eq!(lsp_to_offset(&rope, pos(9, 0), enc), rope.len());
        // And the editor's own positions count chars.
        assert_eq!(lsp_to_editor(&rope, pos(1, 9), enc), pos(1, 8));
        assert_eq!(lsp_to_editor(&rope, pos(0, 3), enc), pos(0, 3));
    }
}
