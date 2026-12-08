//! Wire format of OpenAI-compatible `/embeddings` calls, byte-for-byte with the
//! original's `doEmbed` (`@ai-sdk/openai-compatible` dist ~1379-1430 and
//! `@ai-sdk/openai` dist ~4424-4460).
//!
//! The body is built by hand because Rig 0.47.1's OpenAI embedding wire omits
//! `encoding_format`, which the original always sends. Only construction and
//! parsing live here; the HTTP call belongs to the caller.

use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("embedding response is not valid JSON: {0}")]
    InvalidJson(String),
    #[error("embedding response has no data array")]
    MissingData,
    #[error("embedding entry is not an array of numbers")]
    InvalidEmbedding,
}

/// JSON body of a `/embeddings` request. Key order is `model`, `input`,
/// `encoding_format`; the original's `dimensions` and `user` are `undefined`
/// unless configured, and `JSON.stringify` drops them, so they are omitted.
pub fn request_body(model: &str, input: &[String]) -> String {
    json!({
        "model": model,
        "input": input,
        "encoding_format": "float",
    })
    .to_string()
}

/// Headers the original sends with every embedding call before any extra
/// provider headers. `content-type` and `authorization` are the pinned ones; the
/// remaining headers (`user-agent`, `accept`, …) come from the HTTP client.
pub fn request_headers(api_key: &str) -> [(&'static str, String); 2] {
    [
        ("authorization", format!("Bearer {api_key}")),
        ("content-type", "application/json".to_owned()),
    ]
}

/// `data[].embedding` in response order. The original does `response.data.map(...)`
/// and never sorts by `index`, so the array order is the output order.
pub fn parse_embeddings(body: &str) -> Result<Vec<Vec<f64>>, Error> {
    let value: Value = serde_json::from_str(body).map_err(|e| Error::InvalidJson(e.to_string()))?;
    let data = value
        .get("data")
        .and_then(Value::as_array)
        .ok_or(Error::MissingData)?;
    data.iter()
        .map(|item| {
            item.get("embedding")
                .and_then(Value::as_array)
                .ok_or(Error::InvalidEmbedding)?
                .iter()
                .map(|n| n.as_f64().ok_or(Error::InvalidEmbedding))
                .collect::<Result<Vec<f64>, Error>>()
        })
        .collect()
}
