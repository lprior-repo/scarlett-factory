use std::num::NonZeroUsize;

use axum::http::StatusCode;
use scarlett_runtime::embed::document::{
    Document, DocumentFormat, MAX_CHUNK_CHARS, MAX_CHUNKS, MAX_DOCUMENT_BYTES, MIN_CHUNK_CHARS,
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const ID: &str = "chunk-document";

pub(super) fn schema() -> (Value, Value) {
    let input = json!({
        "content":{"type":"string","maxLength":MAX_DOCUMENT_BYTES},
        "mediaType":{"type":"string","enum":["text/plain","application/json"]},
        "maxChunkChars":{"type":"integer","minimum":MIN_CHUNK_CHARS,"maximum":MAX_CHUNK_CHARS}
    });
    let output = json!({
        "type":"object",
        "properties":{"chunks":{"type":"array","items":{"type":"string"},"maxItems":MAX_CHUNKS}},
        "required":["chunks"],
        "additionalProperties":false
    });
    (input, output)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    content: String,
    media_type: DocumentFormat,
    max_chunk_chars: NonZeroUsize,
}

pub(super) fn execute(data: &Value) -> (StatusCode, Value) {
    let input = match Input::deserialize(data) {
        Ok(input) => input,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                json!({"error":"Expected content, supported mediaType, and positive maxChunkChars"}),
            );
        }
    };
    match Document::ingest(input.content, input.media_type)
        .and_then(|document| document.chunks(input.max_chunk_chars))
    {
        Ok(chunks) => (StatusCode::OK, json!({"chunks":chunks})),
        Err(error) => (StatusCode::BAD_REQUEST, json!({"error":error.to_string()})),
    }
}
