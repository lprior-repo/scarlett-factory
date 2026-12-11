#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utf16JsonErrorPosition {
    pub position: usize,
    pub line: usize,
    pub column: usize,
}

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
