//! GPU bit selection mask parser.
//!
//! Parses range-list selection syntax into a 64-bit bitmask.
//! Grammar: comma-separated list of tokens; each token is a single
//! non-negative decimal integer or two integers separated by a hyphen.
//! Values must be 0..=63. Duplicates and overlapping ranges form a union.
//!
//! # Errors
//!
//! - `TooLong` — UTF-8 byte length exceeds 256
//! - `Empty` — entirely empty input
//! - `InvalidSyntax` — malformed token (empty, non-digit, extra separators)
//! - `OutOfRange` — endpoint greater than 63 (any overflowing nonzero number)
//! - `ReversedRange` — descending range
//!
//! Error precedence: `TooLong` → Empty → `InvalidSyntax` → `OutOfRange` → `ReversedRange`.
//! The first error encountered wins; no partial mask is ever returned.

#![no_std]
#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    Empty,
    TooLong,
    InvalidSyntax,
    OutOfRange,
    ReversedRange,
}

/// Parse a range-list selection string into a 64-bit bitmask.
///
/// # Errors
///
/// Returns a `ParseError` variant describing the first error encountered,
/// or `Ok(u64)` with the selection bitmask.
pub fn parse_selection(input: &str) -> Result<u64, ParseError> {
    if input.len() > 256 {
        return Err(ParseError::TooLong);
    }

    if input.is_empty() {
        return Err(ParseError::Empty);
    }

    let mut mask: u64 = 0;
    for token in input.split(',') {
        if token.is_empty() {
            return Err(ParseError::InvalidSyntax);
        }

        parse_token(token, &mut mask)?;
    }

    Ok(mask)
}

fn parse_token(token: &str, mask: &mut u64) -> Result<(), ParseError> {
    match token.split_once('-') {
        None => {
            // Single value: must be all digits.
            validate_digits(token)?;
            let val = parse_nonneg(token)?;
            if val > 63 {
                return Err(ParseError::OutOfRange);
            }
            let shift = u32::try_from(val).map_err(|_| ParseError::OutOfRange)?;
            let bit = 1u64.checked_shl(shift).ok_or(ParseError::OutOfRange)?;
            *mask |= bit;
        }
        Some((start_str, end_str)) => {
            // Range: both endpoints must be all digits.
            if start_str.is_empty() || end_str.is_empty() {
                return Err(ParseError::InvalidSyntax);
            }
            validate_digits(start_str)?;
            validate_digits(end_str)?;

            let start = parse_nonneg(start_str)?;
            let end = parse_nonneg(end_str)?;

            if start > 63 || end > 63 {
                return Err(ParseError::OutOfRange);
            }
            if start > end {
                return Err(ParseError::ReversedRange);
            }

            let start = u32::try_from(start).map_err(|_| ParseError::OutOfRange)?;
            let end = u32::try_from(end).map_err(|_| ParseError::OutOfRange)?;

            for i in start..=end {
                let bit = 1u64.checked_shl(i).ok_or(ParseError::OutOfRange)?;
                *mask |= bit;
            }
        }
    }

    Ok(())
}

/// Validate that a string contains only ASCII digits.
fn validate_digits(s: &str) -> Result<(), ParseError> {
    if s.is_empty() {
        return Err(ParseError::InvalidSyntax);
    }
    for &b in s.as_bytes() {
        if !b.is_ascii_digit() {
            return Err(ParseError::InvalidSyntax);
        }
    }
    Ok(())
}

/// Parse a validated string of ASCII digits as an unsigned integer.
/// Assumes `validate_digits()` has already been called.
fn parse_nonneg(s: &str) -> Result<u64, ParseError> {
    let mut result: u64 = 0;
    for &b in s.as_bytes() {
        let digit = u64::from(b.wrapping_sub(b'0'));
        let product = result.checked_mul(10).ok_or(ParseError::OutOfRange)?;
        let sum = product.checked_add(digit).ok_or(ParseError::OutOfRange)?;
        result = sum;
    }
    Ok(result)
}
