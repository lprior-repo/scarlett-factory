use sha2::{Digest, Sha256};

pub const MESSAGE_EMBEDDING_CHARS_PER_TOKEN: f64 = 4.0;
pub const DEFAULT_MESSAGE_EMBEDDING_MAX_CHUNK_CHARS: usize = 16_384;
pub const EMBEDDER_LIMIT_HEADROOM: f64 = 0.75;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("semanticRecall.maxChunkChars must be a positive integer")]
    InvalidMaxChunkChars,
}

pub(crate) const fn is_js_space(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0D
            | 0x20
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

fn split_js_whitespace(units: &[u16]) -> Vec<&[u16]> {
    let mut words = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < units.len() {
        if is_js_space(units[i]) {
            words.push(&units[start..i]);
            while i < units.len() && is_js_space(units[i]) {
                i += 1;
            }
            start = i;
        } else {
            i += 1;
        }
    }
    words.push(&units[start..]);
    words
}

pub fn chunk_message_text(units: &[u16], max_chars: usize) -> Vec<Vec<u16>> {
    match bounded_chunks(units, max_chars, usize::MAX) {
        Some(chunks) => chunks,
        None => Vec::new(),
    }
}

pub(super) fn bounded_chunks(
    units: &[u16],
    max_chars: usize,
    limit: usize,
) -> Option<Vec<Vec<u16>>> {
    if max_chars == 0 {
        return Some(Vec::new());
    }
    let mut chunks: Vec<Vec<u16>> = Vec::new();
    let mut current: Vec<u16> = Vec::new();

    for word in split_js_whitespace(units) {
        if word.len() > max_chars {
            if !current.is_empty() {
                if chunks.len() == limit {
                    return None;
                }
                chunks.push(std::mem::take(&mut current));
            }
            let mut start = 0;
            while start < word.len() {
                let mut end = start + (word.len() - start).min(max_chars);
                if end < word.len()
                    && (0xD800..=0xDBFF).contains(&word[end - 1])
                    && (0xDC00..=0xDFFF).contains(&word[end])
                {
                    if end == start + 1 {
                        end += 1;
                    } else {
                        end -= 1;
                    }
                }
                if chunks.len() == limit {
                    return None;
                }
                chunks.push(word[start..end].to_vec());
                start = end;
            }
            continue;
        }
        let separator = usize::from(!current.is_empty());
        if current.len() + separator + word.len() > max_chars {
            if !current.is_empty() {
                if chunks.len() == limit {
                    return None;
                }
                chunks.push(std::mem::take(&mut current));
            }
            current = word.to_vec();
        } else {
            if !current.is_empty() {
                current.push(u16::from(b' '));
            }
            current.extend_from_slice(word);
        }
    }
    if !current.is_empty() {
        if chunks.len() == limit {
            return None;
        }
        chunks.push(current);
    }
    Some(chunks)
}

pub fn resolve_max_chunk_chars(
    max_chunk_chars: Option<f64>,
    max_input_tokens: Option<f64>,
) -> Result<usize, Error> {
    if let Some(explicit) = max_chunk_chars {
        return if is_js_safe_integer(explicit) && explicit > 0.0 {
            Ok(explicit as usize)
        } else {
            Err(Error::InvalidMaxChunkChars)
        };
    }
    if let Some(tokens) = max_input_tokens.filter(|t| is_js_safe_integer(*t) && *t > 0.0) {
        let chars = (tokens * MESSAGE_EMBEDDING_CHARS_PER_TOKEN * EMBEDDER_LIMIT_HEADROOM).floor();
        return Ok((chars as usize).max(1));
    }
    Ok(DEFAULT_MESSAGE_EMBEDDING_MAX_CHUNK_CHARS)
}

fn is_js_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER as f64
}

pub fn hash64(units: &[u16]) -> String {
    let text = String::from_utf16_lossy(units);
    format!("{:x}", xxhash_rust::xxh64::xxh64(text.as_bytes(), 0))
}

fn is_unsigned_integer_id(id: &str) -> bool {
    (1..=15).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

fn is_uuid(id: &str) -> bool {
    let groups = [8usize, 4, 4, 4, 12];
    let mut parts = id.split('-');
    groups.iter().all(|&len| {
        parts
            .next()
            .is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
    }) && parts.next().is_none()
}

pub fn message_vector_id(message_id: &str, chunk_index: usize) -> String {
    if chunk_index == 0 && (is_uuid(message_id) || is_unsigned_integer_id(message_id)) {
        return message_id.to_owned();
    }
    let payload = serde_json::json!(["message-vector", message_id, chunk_index]).to_string();
    let digest = Sha256::digest(payload.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 15) | 128;
    bytes[8] = (bytes[8] & 63) | 128;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}
