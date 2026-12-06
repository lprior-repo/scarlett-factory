//! Maps UTF-8 byte offsets to V8 JSON diagnostic positions.

/// A V8-style JSON diagnostic position: `position` is a zero-based UTF-16
/// offset, while `line` and `column` are one-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utf16JsonErrorPosition {
    pub position: usize,
    pub line: usize,
    pub column: usize,
}

/// Converts a UTF-8 byte offset into V8 JSON diagnostic coordinates.
///
/// Returns `None` when `byte_offset` is out of range or is not a UTF-8
/// character boundary. `byte_offset == source.len()` is valid. V8 counts
/// UTF-16 code units for positions and columns, treats CR, LF, and CRLF as
/// line breaks, and does not treat U+2028 or U+2029 as JSON diagnostic line
/// breaks.
pub fn utf16_json_error_position(
    source: &str,
    byte_offset: usize,
) -> Option<Utf16JsonErrorPosition> {
    let prefix = source.get(..byte_offset)?;
    let (position, line, column, _) = prefix.chars().fold(
        (0, 1, 1, false),
        |(position, line, column, previous_was_cr), character| {
            let position = position + character.len_utf16();
            match character {
                '\r' => (position, line + 1, 1, true),
                '\n' if previous_was_cr => (position, line, 1, false),
                '\n' => (position, line + 1, 1, false),
                _ => (position, line, column + character.len_utf16(), false),
            }
        },
    );

    Some(Utf16JsonErrorPosition {
        position,
        line,
        column,
    })
}
