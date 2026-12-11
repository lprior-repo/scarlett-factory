//! Server-Sent Events reader for OpenAI Responses streams.

use serde_json::Value;

/// Returns the JSON payload of every `data:` line, in order, skipping `[DONE]`.
pub fn data_events(body: &str) -> Result<Vec<Value>, serde_json::Error> {
    let mut out = Vec::new();
    for line in body.lines() {
        let Some(payload) = line.strip_prefix("data: ") else {
            continue;
        };
        if payload == "[DONE]" {
            continue;
        }
        out.push(serde_json::from_str(payload)?);
    }
    Ok(out)
}
