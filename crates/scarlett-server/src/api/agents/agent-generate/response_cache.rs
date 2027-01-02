use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use serde_json::Value;

const MAX_ENTRIES: usize = 256;
const MAX_RESPONSE_BYTES: usize = 262_144;
const MAX_TTL_SECONDS: u64 = 3600;

type Entry = (Instant, HeaderMap, Value);
static CACHE: LazyLock<Mutex<HashMap<blake3::Hash, Entry>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(super) fn ttl(input: &Value) -> Result<Option<Duration>, &'static str> {
    let Some(config) = input.get("responseCache") else { return Ok(None) };
    let Some(fields) = config.as_object() else { return Err("Expected an object") };
    let Some(seconds) = fields.get("ttlSeconds").and_then(Value::as_u64) else {
        return Err("Expected ttlSeconds between 1 and 3600");
    };
    if fields.len() != 1 || !(1..=MAX_TTL_SECONDS).contains(&seconds) {
        return Err("Expected ttlSeconds between 1 and 3600");
    }
    Ok(Some(Duration::from_secs(seconds)))
}

pub(super) fn key(org: &str, project: &str, user: &str, agent: &str, provider: &str, body: &Value) -> Option<blake3::Hash> {
    let body = serde_json::to_vec(body).ok()?;
    let mut hash = blake3::Hasher::new();
    for part in [org.as_bytes(), project.as_bytes(), user.as_bytes(), agent.as_bytes(), provider.as_bytes(), body.as_slice()] {
        hash.update(&(part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    Some(hash.finalize())
}

pub(super) fn get(key: &blake3::Hash) -> Option<(HeaderMap, Value)> {
    let mut cache = CACHE.lock().ok()?;
    let now = Instant::now();
    cache.retain(|_, (expires, _, _)| *expires > now);
    cache.get(key).map(|(_, headers, body)| (headers.clone(), body.clone()))
}

pub(super) fn insert(key: blake3::Hash, ttl: Duration, headers: HeaderMap, body: &Value) {
    if serde_json::to_vec(body).map_or(true, |bytes| bytes.len() > MAX_RESPONSE_BYTES) {
        return;
    }
    let Ok(mut cache) = CACHE.lock() else { return };
    let now = Instant::now();
    cache.retain(|_, (expires, _, _)| *expires > now);
    if cache.len() >= MAX_ENTRIES && !cache.contains_key(&key) { return; }
    cache.insert(key, (now + ttl, headers, body.clone()));
}
