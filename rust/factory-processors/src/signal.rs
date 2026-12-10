//! The state-signal snapshot a processor emits, and the shared helpers every
//! `computeStateSignal` port uses (`escapeText`, the cache-key digest, `??` on the previous key).

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// A `mode: "snapshot"` state signal. Field order matches the original object literal.
#[derive(Clone, Debug, PartialEq)]
pub struct StateSnapshot {
    pub id: &'static str,
    pub cache_key: String,
    pub tag_name: &'static str,
    pub contents: String,
    pub value: Value,
    /// `None` leaves the key out, as JavaScript does for an `undefined` property.
    pub attributes: Option<Map<String, Value>>,
}

impl StateSnapshot {
    /// The JSON the step wrapper receives. `metadata.value` mirrors `value` in every processor.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("id".to_owned(), json!(self.id));
        out.insert("cacheKey".to_owned(), json!(self.cache_key));
        out.insert("mode".to_owned(), json!("snapshot"));
        out.insert("tagName".to_owned(), json!(self.tag_name));
        out.insert("contents".to_owned(), json!(self.contents));
        out.insert("value".to_owned(), self.value.clone());
        if let Some(attributes) = &self.attributes {
            out.insert("attributes".to_owned(), Value::Object(attributes.clone()));
        }
        out.insert("metadata".to_owned(), json!({ "value": self.value }));
        Value::Object(out)
    }
}

/// `escapeText` from the processor modules: `&`, `<`, `>` only.
pub fn escape_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `sha256(JSON.stringify(value))` as lowercase hex, first 16 characters.
pub fn digest16(serialized: &str) -> String {
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex.truncate(16);
    hex
}

/// `tracking?.currentCacheKey ?? lastSnapshot?.metadata?.state?.cacheKey`.
pub fn previous_cache_key<'a>(
    tracking: Option<&'a str>,
    last_meta: Option<&'a str>,
) -> Option<&'a str> {
    tracking.or(last_meta)
}
