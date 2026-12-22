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
    Some(position_from_units(prefix.encode_utf16()))
}

pub fn utf16_json_error_position_units(
    units: &[u16],
    offset: usize,
) -> Option<Utf16JsonErrorPosition> {
    if offset > units.len() {
        return None;
    }
    Some(position_from_units(units[..offset].iter().copied()))
}

fn position_from_units(units: impl Iterator<Item = u16>) -> Utf16JsonErrorPosition {
    let (position, line, column, _) = units.fold(
        (0, 1, 1, false),
        |(position, line, column, previous_was_cr), unit| {
            let position = position + 1;
            match unit {
                0x0D => (position, line + 1, 1, true),
                0x0A if previous_was_cr => (position, line, column, false),
                0x0A => (position, line + 1, 1, false),
                _ => (position, line, column + 1, false),
            }
        },
    );
    Utf16JsonErrorPosition {
        position,
        line,
        column,
    }
}
