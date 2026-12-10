//! Message-text chunking for embedding, a port of the original's
//! `chunkMessageText`, `resolveMaxChunkChars`, `hash64` and `messageVectorId`
//! (`@mastra/core/dist/run-registry-CCh16a_c.js` 32925-33050).
//!
//! The original works in UTF-16 code units: lengths, slices and `split(/\s+/)`
//! all count code units, and a chunk boundary can fall inside a surrogate pair.
//! Text is therefore taken and returned as `[u16]`, so a split pair or a lone
//! surrogate survives unchanged instead of being lost to UTF-8 conversion.

use sha2::{Digest, Sha256};

/// Average characters per English token; used to turn `maxInputTokens` into characters.
pub const MESSAGE_EMBEDDING_CHARS_PER_TOKEN: f64 = 4.0;
/// Ceiling used when neither an explicit limit nor an embedder limit is given.
pub const DEFAULT_MESSAGE_EMBEDDING_MAX_CHUNK_CHARS: usize = 16_384;
/// Fraction of the embedder's token limit actually used, leaving headroom.
pub const EMBEDDER_LIMIT_HEADROOM: f64 = 0.75;

/// Largest integer JavaScript represents exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The original throws `MASTRA_MEMORY_INVALID_MAX_CHUNK_CHARS` for this case.
    #[error("semanticRecall.maxChunkChars must be a positive integer")]
    InvalidMaxChunkChars,
}

/// JavaScript `\s` over UTF-16 code units: the ECMAScript WhiteSpace and
/// LineTerminator sets. Differs from Rust's `char::is_whitespace`: it includes
/// U+FEFF and excludes U+0085.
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

/// `text.split(/\s+/)` over code units. Like JS, a leading or trailing run yields
/// an empty word, and an empty input yields one empty word.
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

/// Splits `text` into chunks of at most `max_chars` UTF-16 code units, breaking on
/// whitespace where possible. A word longer than `max_chars` is cut by count, so
/// every chunk fits. Port of `chunkMessageText`, including its quirk that a
/// trailing separator is kept as a single space on the current chunk.
///
/// `max_chars` must be at least 1; the caller enforces this via [`resolve_max_chunk_chars`].
pub fn chunk_message_text(units: &[u16], max_chars: usize) -> Vec<Vec<u16>> {
    let mut chunks: Vec<Vec<u16>> = Vec::new();
    let mut current: Vec<u16> = Vec::new();

    for word in split_js_whitespace(units) {
        if word.len() > max_chars {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
            }
            chunks.extend(word.chunks(max_chars).map(<[u16]>::to_vec));
            continue;
        }
        // JS: `currentChunk ? " " + word : word`
        let separator = usize::from(!current.is_empty());
        if current.len() + separator + word.len() > max_chars {
            if !current.is_empty() {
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
        chunks.push(current);
    }
    chunks
}

/// Character ceiling per chunk: the explicit limit, else the embedder's
/// `maxInputTokens` converted to characters, else the default. Port of
/// `resolveMaxChunkChars`.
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
        // Number-valued JS arithmetic: floor of an f64 product, then at least 1.
        let chars = (tokens * MESSAGE_EMBEDDING_CHARS_PER_TOKEN * EMBEDDER_LIMIT_HEADROOM).floor();
        return Ok((chars as usize).max(1));
    }
    Ok(DEFAULT_MESSAGE_EMBEDDING_MAX_CHUNK_CHARS)
}

/// `Number.isSafeInteger` for an f64.
fn is_js_safe_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0 && value.abs() <= MAX_SAFE_INTEGER as f64
}

/// 64-bit XXH64 (seed 0), as lowercase hex without padding: the original's `hash64`,
/// `xxhash-wasm` `h64(text).toString(16)`. The hash runs over the UTF-8 bytes that
/// `TextEncoder` produces, so each unpaired surrogate hashes as U+FFFD.
pub fn hash64(units: &[u16]) -> String {
    let text = String::from_utf16_lossy(units);
    format!("{:x}", xxhash_rust::xxh64::xxh64(text.as_bytes(), 0))
}

/// `^\d{1,15}$` over ASCII digits, the original's `UNSIGNED_INTEGER_PATTERN`.
fn is_unsigned_integer_id(id: &str) -> bool {
    (1..=15).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`, case-insensitive.
fn is_uuid(id: &str) -> bool {
    let groups = [8usize, 4, 4, 4, 12];
    let mut parts = id.split('-');
    groups.iter().all(|&len| {
        parts
            .next()
            .is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
    }) && parts.next().is_none()
}

/// Vector row id for one chunk of a message. Chunk 0 keeps the message id when it
/// is a UUID or a small unsigned integer, so existing rows are replaced rather
/// than duplicated. Everything else gets a UUIDv8 derived from SHA-256 of
/// `JSON.stringify(["message-vector", messageId, chunkIndex])`. Port of
/// `messageVectorId`.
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
