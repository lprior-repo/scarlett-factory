//! Port of the query-parameter guards in `@mastra/factory` `routes/knowledge.js`: `boundedId`,
//! `boundedLimit`, the search-query cap, and the project-id shape check (`UUID_RE`).
use crate::js::{to_number, trim, utf16_len};

pub const ID_LIMIT: usize = 256;
pub const SEARCH_QUERY_LIMIT: usize = 128;
pub const MAX_PAGE_LIMIT: u64 = 100;
pub const MAX_GRAPH_PAGES: u64 = 500;

/// A present `limit`-style value that is not an integer in `1..=max`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange;

/// `boundedId`: a trimmed, non-empty id no longer than `ID_LIMIT` UTF-16 units; anything else is
/// dropped rather than refused.
pub fn bounded_id(value: Option<&str>) -> Option<&str> {
    let trimmed = trim(value?);
    (!trimmed.is_empty() && utf16_len(trimmed) <= ID_LIMIT).then_some(trimmed)
}

/// `boundedLimit`: `Ok(None)` when absent, `Ok(Some(n))` for an integer in `1..=max` after
/// `Number(text)` coercion, and `Err(OutOfRange)` otherwise (including `""`, `"1.5"`, `"Infinity"`).
pub fn bounded_limit(value: Option<&str>, max: u64) -> Result<Option<u64>, OutOfRange> {
    let Some(text) = value else {
        return Ok(None);
    };
    let parsed = to_number(text);
    if parsed.fract() != 0.0 || parsed < 1.0 || parsed > max as f64 {
        return Err(OutOfRange);
    }
    Ok(Some(parsed as u64))
}

/// The `q` guard: the trimmed query, `None` when it is empty (the route answers with no results),
/// and `Err(())` when it exceeds `SEARCH_QUERY_LIMIT`.
pub fn search_query(raw: Option<&str>) -> Result<Option<&str>, TooLong> {
    let query = trim(raw.unwrap_or(""));
    if query.is_empty() {
        return Ok(None);
    }
    if utf16_len(query) > SEARCH_QUERY_LIMIT {
        return Err(TooLong);
    }
    Ok(Some(query))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooLong;

/// `UUID_RE`: `8-4-4-4-12` hex digits, either case, nothing before or after.
pub fn is_project_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(index, byte)| match index {
        8 | 13 | 18 | 23 => *byte == b'-',
        _ => byte.is_ascii_hexdigit(),
    })
}
