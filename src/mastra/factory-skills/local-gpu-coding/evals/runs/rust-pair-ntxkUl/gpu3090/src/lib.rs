#![no_std]
#![forbid(unsafe_code)]

/// Error types for [`parse_selection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    /// Input is empty.
    Empty,
    /// Input exceeds 256 bytes.
    TooLong,
    /// Invalid character or structure in a token.
    InvalidSyntax,
    /// A value exceeds 63.
    OutOfRange,
    /// Range start is greater than end.
    ReversedRange,
}

/// Parse a GPU selection string into a 64-bit bitmask.
///
/// Grammar: comma-separated list of tokens. Each token is either a single
/// decimal number (0-63) or a range `a-b` where `a <= b`. Leading zeros are
/// allowed. Duplicates and overlapping ranges are unioned.
///
/// # Errors
///
/// - `TooLong`: input exceeds 256 bytes (checked first).
/// - `Empty`: input is empty.
/// - `InvalidSyntax`: non-digit character, empty token, multiple hyphens.
/// - `OutOfRange`: a value exceeds 63.
/// - `ReversedRange`: range start is greater than end.
pub fn parse_selection(input: &str) -> Result<u64, ParseError> {
    if input.len() > 256 {
        return Err(ParseError::TooLong);
    }
    if input.is_empty() {
        return Err(ParseError::Empty);
    }

    let mut mask: u64 = 0;
    for token in input.split(',') {
        mask |= parse_token(token)?;
    }
    Ok(mask)
}

fn parse_token(token: &str) -> Result<u64, ParseError> {
    let mut parts = token.splitn(3, '-');
    let first = parts.next().ok_or(ParseError::InvalidSyntax)?;
    let second = parts.next();
    if parts.next().is_some() {
        return Err(ParseError::InvalidSyntax);
    }

    match second {
        None => {
            let value = parse_digits(first.as_bytes())?;
            if value > 63 {
                return Err(ParseError::OutOfRange);
            }
            let bit = match 1u64.checked_shl(value) {
                Some(b) => b,
                None => return Err(ParseError::OutOfRange),
            };
            Ok(bit)
        }
        Some(end_str) => {
            let start = parse_digits(first.as_bytes())?;
            let end = parse_digits(end_str.as_bytes())?;
            if start > 63 || end > 63 {
                return Err(ParseError::OutOfRange);
            }
            if start > end {
                return Err(ParseError::ReversedRange);
            }
            let mut bits: u64 = 0;
            for bit in start..=end {
                let b = match 1u64.checked_shl(bit) {
                    Some(v) => v,
                    None => return Err(ParseError::OutOfRange),
                };
                bits |= b;
            }
            Ok(bits)
        }
    }
}

fn parse_digits(bytes: &[u8]) -> Result<u8, ParseError> {
    let mut value: u8 = 0;
    let mut has_digit = false;
    for &b in bytes {
        has_digit = true;
        if b < b'0' || b > b'9' {
            return Err(ParseError::InvalidSyntax);
        }
        let digit = b.wrapping_sub(b'0');
        value = value.saturating_mul(10).saturating_add(digit);
    }
    if !has_digit {
        return Err(ParseError::InvalidSyntax);
    }
    Ok(value)
}
