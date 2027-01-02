use std::num::NonZeroUsize;

pub const MAX_DOCUMENT_BYTES: usize = 262_144;
pub const MAX_CHUNK_CHARS: usize = 16_384;
pub const MIN_CHUNK_CHARS: usize = 2;
pub const MAX_CHUNKS: usize = 4096;

#[derive(Clone, Copy, Debug, serde::Deserialize)]
pub enum DocumentFormat {
    #[serde(rename = "text/plain")]
    PlainText,
    #[serde(rename = "application/json")]
    Json,
}

#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    #[error("Document exceeds the byte limit")]
    TooLarge,
    #[error("Document is not valid JSON")]
    InvalidJson,
    #[error("maxChunkChars must be between {MIN_CHUNK_CHARS} and {MAX_CHUNK_CHARS}")]
    InvalidChunkSize,
    #[error("Document produces too many chunks; increase maxChunkChars")]
    TooManyChunks,
    #[error("Document contains invalid UTF-16")]
    InvalidChunk,
}

pub struct Document {
    text: String,
}

impl Document {
    pub fn ingest(source: String, format: DocumentFormat) -> Result<Self, DocumentError> {
        if source.len() > MAX_DOCUMENT_BYTES {
            return Err(DocumentError::TooLarge);
        }
        let text = match format {
            DocumentFormat::PlainText => source,
            DocumentFormat::Json => flatten_json(&source)?,
        };
        Ok(Self { text })
    }

    pub fn chunks(&self, size: NonZeroUsize) -> Result<Vec<String>, DocumentError> {
        let size = size.get();
        if !(MIN_CHUNK_CHARS..=MAX_CHUNK_CHARS).contains(&size) {
            return Err(DocumentError::InvalidChunkSize);
        }
        let units: Vec<u16> = self.text.encode_utf16().collect();
        super::chunk::bounded_chunks(&units, size, MAX_CHUNKS)
            .ok_or(DocumentError::TooManyChunks)?
            .iter()
            .map(|units| String::from_utf16(units).map_err(|_| DocumentError::InvalidChunk))
            .collect()
    }
}

fn flatten_json(source: &str) -> Result<String, DocumentError> {
    use serde_json::Value;

    let root: Value = serde_json::from_str(source).map_err(|_| DocumentError::InvalidJson)?;
    let mut text = String::new();
    let mut pending: Vec<(Option<String>, Value)> = vec![(None, root)];
    while let Some((label, value)) = pending.pop() {
        if let Some(label) = label {
            append(&mut text, &label)?;
        }
        match value {
            Value::String(value) => append(&mut text, &value)?,
            Value::Array(values) => pending.extend(values.into_iter().rev().map(|v| (None, v))),
            Value::Object(values) => pending.extend(
                values
                    .into_iter()
                    .rev()
                    .map(|(key, value)| (Some(key), value)),
            ),
            Value::Null => append(&mut text, "null")?,
            Value::Bool(value) => append(&mut text, if value { "true" } else { "false" })?,
            Value::Number(value) => append(&mut text, &value.to_string())?,
        }
    }
    Ok(text)
}

fn append(text: &mut String, value: &str) -> Result<(), DocumentError> {
    let separator = usize::from(!text.is_empty());
    if text.len() + separator + value.len() > MAX_DOCUMENT_BYTES {
        return Err(DocumentError::TooLarge);
    }
    if separator != 0 {
        text.push(' ');
    }
    text.push_str(value);
    Ok(())
}
