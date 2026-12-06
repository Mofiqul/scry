//! LSP positions are `(line, character)` where "character" counts UTF-16 units by default, or
//! UTF-8 bytes / UTF-32 code points when negotiated. The editor counts code points.

use lsp_types::Position;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf16,
    Utf32,
}

impl Encoding {
    /// From the server's `positionEncoding` (missing means UTF-16).
    pub fn from_name(name: Option<&str>) -> Self {
        match name {
            Some("utf-8") => Encoding::Utf8,
            Some("utf-32") => Encoding::Utf32,
            _ => Encoding::Utf16,
        }
    }

    fn width(self, c: char) -> usize {
        match self {
            Encoding::Utf8 => c.len_utf8(),
            Encoding::Utf16 => c.len_utf16(),
            Encoding::Utf32 => 1,
        }
    }
}

/// Byte offset of each line start.
fn line_start(text: &str, line: usize) -> Option<usize> {
    if line == 0 {
        return Some(0);
    }
    text.match_indices('\n').nth(line - 1).map(|(i, _)| i + 1)
}

/// The LSP position of a byte offset.
pub fn position_of(text: &str, offset: usize, encoding: Encoding) -> Position {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    let character = text[start..offset].chars().map(|c| encoding.width(c)).sum::<usize>();
    Position::new(line as u32, character as u32)
}

/// The byte offset of an LSP position (clamped to the line and the text).
pub fn offset_of(text: &str, position: Position, encoding: Encoding) -> usize {
    let Some(start) = line_start(text, position.line as usize) else { return text.len() };
    let line = text[start..].split('\n').next().unwrap_or("");
    let mut units = 0usize;
    for (i, c) in line.char_indices() {
        if units >= position.character as usize {
            return start + i;
        }
        units += encoding.width(c);
    }
    start + line.len()
}

/// An LSP position re-expressed in code points, as the editor counts them.
pub fn to_char_position(text: &str, position: Position, encoding: Encoding) -> Position {
    if encoding == Encoding::Utf32 {
        return position;
    }
    position_of(text, offset_of(text, position, encoding), Encoding::Utf32)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "ab\nlet é = \"😀\"; x\n";

    #[test]
    fn offsets_and_positions_in_each_encoding() {
        let x = TEXT.find('x').unwrap();
        assert_eq!(position_of(TEXT, x, Encoding::Utf8), Position::new(1, 17));
        assert_eq!(position_of(TEXT, x, Encoding::Utf16), Position::new(1, 14), "😀 is two UTF-16 units");
        assert_eq!(position_of(TEXT, x, Encoding::Utf32), Position::new(1, 13));
        for encoding in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
            assert_eq!(offset_of(TEXT, position_of(TEXT, x, encoding), encoding), x, "{encoding:?}");
        }
    }

    #[test]
    fn positions_convert_to_characters_and_clamp() {
        assert_eq!(to_char_position(TEXT, Position::new(1, 14), Encoding::Utf16), Position::new(1, 13));
        assert_eq!(offset_of(TEXT, Position::new(0, 99), Encoding::Utf16), 2, "past the line end: its end");
        assert_eq!(offset_of(TEXT, Position::new(9, 0), Encoding::Utf16), TEXT.len(), "past the text: its end");
        assert_eq!(Encoding::from_name(None), Encoding::Utf16);
        assert_eq!(Encoding::from_name(Some("utf-32")), Encoding::Utf32);
    }
}
