use crate::memory::js::{to_number, trim, utf16_len};

pub const ID_LIMIT: usize = 256;
pub const SEARCH_QUERY_LIMIT: usize = 128;
pub const MAX_PAGE_LIMIT: u64 = 100;
pub const MAX_GRAPH_PAGES: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutOfRange;

pub fn bounded_id(value: Option<&str>) -> Option<&str> {
    let trimmed = trim(value?);
    (!trimmed.is_empty() && utf16_len(trimmed) <= ID_LIMIT).then_some(trimmed)
}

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
