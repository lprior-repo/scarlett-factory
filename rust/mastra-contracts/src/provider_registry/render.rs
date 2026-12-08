//! File bodies for the registry writer (registry-generator-DZqo-E_s.js:185-220): `JSON.stringify(x, null, 2)` for
//! the registry JSON and each per-provider capability file, plus the `encodeURIComponent` file names.

use super::{Capabilities, Registry};
use crate::js_json::{
    contains_lone_surrogate, lone_surrogates_as_replacement, ordered_entries, write_js_string,
    write_js_value,
};
use serde_json::{Map, Value};
use std::collections::HashSet;

const SPACE: &str = "  ";

/// The registry JSON file. The shared global cache also carries the top-level `models` key; the dist file does not.
pub fn registry_json(registry: &Registry, include_models_key: bool) -> String {
    let mut out = String::from("{\n  \"providers\": ");
    write_pretty_map(&registry.providers, 1, &mut out);
    if include_models_key {
        out.push_str(",\n  \"models\": ");
        write_pretty_map(&registry.models, 1, &mut out);
    }
    out.push_str(",\n  \"version\": \"1.0.0\"\n}");
    out
}

/// Capability files as `(file name, body)`, in the order the original writes them: providers in the order their IDs
/// first appear across attachment, temperature, structured output and reasoning. Empty when no map has an entry.
/// A provider ID with a lone surrogate has no file name (`encodeURIComponent` throws), so its entry is an error.
pub fn capability_files(
    capabilities: &Capabilities,
) -> Vec<Result<(String, String), UriMalformed>> {
    let maps = [
        ("attachment", &capabilities.attachment),
        ("temperature", &capabilities.temperature),
        ("structuredOutput", &capabilities.structured_output),
        ("reasoning", &capabilities.reasoning),
    ];
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for (_, map) in &maps {
        for id in map.keys() {
            if seen.insert(id.as_str()) {
                ids.push(id.as_str());
            }
        }
    }
    ids.into_iter()
        .map(|id| -> Result<(String, String), UriMalformed> {
            let name = encode_uri_component(id)?;
            let members: Vec<(&str, &Value)> = maps
                .iter()
                .filter_map(|(name, map)| map.get(id).map(|value| (*name, value)))
                .collect();
            let mut body = String::new();
            write_pretty_members(&members, 0, &mut body);
            Ok((format!("{name}.json"), body))
        })
        .collect()
}

/// A string `encodeURIComponent` rejects: it holds a lone surrogate.
#[derive(Debug)]
pub struct UriMalformed;

impl std::fmt::Display for UriMalformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("URI malformed")
    }
}

impl std::error::Error for UriMalformed {}

/// `encodeURIComponent`: keeps `A-Za-z0-9` and `-_.!~*'()`, percent-encodes every other UTF-8 byte in uppercase hex.
pub fn encode_uri_component(text: &str) -> Result<String, UriMalformed> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    if contains_lone_surrogate(text) {
        return Err(UriMalformed);
    }
    let decoded = lone_surrogates_as_replacement(text);
    let mut out = String::with_capacity(decoded.len());
    for byte in decoded.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
    }
    Ok(out)
}

fn write_pretty(value: &Value, depth: usize, out: &mut String) {
    match value {
        Value::Object(map) => write_pretty_map(map, depth, out),
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        Value::Array(items) => {
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(",\n");
                }
                push_indent(depth + 1, out);
                write_pretty(item, depth + 1, out);
            }
            out.push('\n');
            push_indent(depth, out);
            out.push(']');
        }
        other => write_js_value(other, out),
    }
}

fn write_pretty_map(map: &Map<String, Value>, depth: usize, out: &mut String) {
    let members: Vec<(&str, &Value)> = ordered_entries(map)
        .into_iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    write_pretty_members(&members, depth, out);
}

fn write_pretty_members(members: &[(&str, &Value)], depth: usize, out: &mut String) {
    if members.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push_str("{\n");
    for (index, (key, value)) in members.iter().enumerate() {
        if index > 0 {
            out.push_str(",\n");
        }
        push_indent(depth + 1, out);
        write_js_string(key, out);
        out.push_str(": ");
        write_pretty(value, depth + 1, out);
    }
    out.push('\n');
    push_indent(depth, out);
    out.push('}');
}

fn push_indent(depth: usize, out: &mut String) {
    for _ in 0..depth {
        out.push_str(SPACE);
    }
}
