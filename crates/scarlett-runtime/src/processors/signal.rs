use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq)]
pub struct StateSnapshot {
    pub id: &'static str,
    pub cache_key: String,
    pub tag_name: &'static str,
    pub contents: String,
    pub value: Value,
    pub attributes: Option<Map<String, Value>>,
}

impl StateSnapshot {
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

pub fn escape_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn digest16(serialized: &str) -> String {
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex.truncate(16);
    hex
}

pub fn previous_cache_key<'a>(
    tracking: Option<&'a str>,
    last_meta: Option<&'a str>,
) -> Option<&'a str> {
    tracking.or(last_meta)
}
