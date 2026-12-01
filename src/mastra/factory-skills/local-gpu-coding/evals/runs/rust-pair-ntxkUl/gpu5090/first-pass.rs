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
//! - `Empty` — no tokens
//! - `InvalidSyntax` — malformed token
//! - `OutOfRange` — endpoint greater than 63 (any overflowing nonzero number)
//! - `ReversedRange` — descending range
//!
//! Error precedence: TooLong → Empty → InvalidSyntax → OutOfRange → ReversedRange.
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
/// # Examples
///
/// ```
/// // select bits 0, 2, 3, 4, and 63
/// let mask = parse_selection("0,2-4,63").unwrap();
/// assert!(mask & (1 << 0) != 0);
/// assert!(mask & (1 << 2) != 0);
/// assert!(mask & (1 << 63) != 0);
/// ```
pub fn parse_selection(input: &str) -> Result<u64, ParseError> {
    if input.as_bytes().len() > 256 {
        return Err(ParseError::TooLong);
    }

    let mut tokens = input.split(',');

    let mut mask: u64 = 0;
    let mut has_token = false;

    while let Some(token) = tokens.next() {
        if !has_token && token.is_empty() {
            return Err(ParseError::Empty);
        }
        has_token = true;

        if token.is_empty() {
            return Err(ParseError::InvalidSyntax);
        }

        let result = parse_token(token, &mut mask);
        if result.is_err() {
            return result;
        }
    }

    if !has_token {
        return Err(ParseError::Empty);
    }

    Ok(mask)
}

fn parse_token(token: &str, mask: &mut u64) -> Result<(), ParseError> {
    if token.len() == 0 {
        return Err(ParseError::InvalidSyntax);
    }

    let bytes = token.as_bytes();

    // Determine if this is a single value or a range.
    // Valid single: all digits (at least one).
    // Valid range: digits + hyphen + digits.
    // Anything else: InvalidSyntax.
    let mut has_hyphen = false;
    let mut hyphen_idx = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'-' {
            if has_hyphen {
                // More than one hyphen.
                return Err(ParseError::InvalidSyntax);
            }
            has_hyphen = true;
            hyphen_idx = i;
        } else if !b.is_ascii_digit() {
            // Non-digit, non-hyphen character.
            return Err(ParseError::InvalidSyntax);
        }
    }

    if has_hyphen {
        // Range token: parse endpoints.
        let start = &token[..hyphen_idx];
        let end = &token[hyphen_idx + 1..];
        if start.is_empty() || end.is_empty() {
            return Err(ParseError::InvalidSyntax);
        }

        let start = parse_nonneg(start)?;
        let end = parse_nonneg(end)?;

        if start > 63 || end > 63 {
            return Err(ParseError::OutOfRange);
        }

        if start > end {
            return Err(ParseError::ReversedRange);
        }

        // Apply range bits.
        let start = start as u8;
        let end = end as u8;
        for i in start..=end {
            let bit = 1u64 << i;
            *mask = *mask | bit;
        }
    } else {
        // Single value token.
        let val = parse_nonneg(token)?;

        if val > 63 {
            return Err(ParseError::OutOfRange);
        }

        let bit = 1u64 << val;
        *mask = *mask | bit;
    }

    Ok(())
}

/// Parse a string of ASCII digits as an unsigned integer,
/// returning an OutOfRange error if the value would not fit
/// in a u64 or if any non-digit character is encountered.
/// Leading zeros are accepted and ignored.
fn parse_nonneg(s: &str) -> Result<u64, ParseError> {
    if s.is_empty() {
        return Err(ParseError::InvalidSyntax);
    }

    let mut result: u64 = 0;
    for &b in s.as_bytes() {
        let digit = b.wrapping_sub(b'0') as u64;
        if digit > 9 {
            return Err(ParseError::InvalidSyntax);
        }

        // Check for overflow before multiplying.
        if result > u64::MAX / 10 {
            return Err(ParseError::OutOfRange);
        }
        result = result * 10;

        if result > u64::MAX - digit {
            return Err(ParseError::OutOfRange);
        }
        result = result + digit;
    }

    Ok(result)
}