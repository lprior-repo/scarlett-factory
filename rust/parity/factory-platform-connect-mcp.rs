use super::super::{PLATFORM_CLIENT, PlatformConfig, is_plain_segment, reqwest};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderValue};
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Tools = BTreeMap<String, Option<String>>;
const VERSION: &str = "2025-06-18";
const MAX_PAGES: u32 = 32;
const MAX_BYTES: usize = 4 * 1024 * 1024;

struct Session<'a> {
    config: &'a PlatformConfig,
    url: String,
    session: Option<HeaderValue>,
    version: HeaderValue,
}

impl<'a> Session<'a> {
    async fn send(&self, message: Value) -> Option<reqwest::Response> {
        let client = PLATFORM_CLIENT.as_ref()?;
        let mut request = self
            .config
            .with_auth(client.post(&self.url))
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json");
        if message["method"] != "initialize" {
            request = request.header("mcp-protocol-version", self.version.clone());
        }
        if let Some(session) = &self.session {
            request = request.header("mcp-session-id", session.clone());
        }
        let response = request.body(message.to_string()).send().await.ok()?;
        response.status().is_success().then_some(response)
    }

    async fn open(config: &'a PlatformConfig, id: &str) -> Option<Self> {
        if !is_plain_segment(id) {
            return None;
        }
        let mut transport = Session {
            config,
            url: config.endpoint(&format!("/v2/connections/{id}/mcp")),
            session: None,
            version: HeaderValue::from_static(VERSION),
        };
        let response = transport.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"Scarlett","version":env!("CARGO_PKG_VERSION")}
        }})).await?;
        if let Some(session) = response.headers().get("mcp-session-id") {
            if session.is_empty() || session.len() > 1024 {
                return None;
            }
            let mut session = session.clone();
            session.set_sensitive(true);
            transport.session = Some(session);
        }
        let result = reply(response, 1).await?;
        let version = result["protocolVersion"].as_str()?;
        if !matches!(
            version,
            "2024-11-05" | "2025-03-26" | VERSION | "2025-11-25"
        ) {
            return None;
        }
        transport.version = HeaderValue::from_str(version).ok()?;
        transport
            .send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await?;
        Some(transport)
    }

    async fn read_tools(&self, provider: &str, tools: &mut Tools) -> Option<()> {
        let mut params = json!({});
        for id in 2..MAX_PAGES + 2 {
            let response = self
                .send(json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":params}))
                .await?;
            let result = reply(response, id).await?;
            for tool in result["tools"].as_array()? {
                if let Some(visibility) = tool
                    .pointer("/_meta/ui/visibility")
                    .and_then(Value::as_array)
                    && !visibility.iter().any(|v| v == "model")
                {
                    continue;
                }
                let name = tool["name"].as_str()?;
                if name.is_empty() || name.len() > 256 || tools.len() >= super::MAX_TOOLS {
                    return None;
                }
                let description = tool["description"].as_str();
                if description.is_some_and(|d| d.len() > 16_384) {
                    return None;
                }
                tools
                    .entry(format!("{provider}_{name}"))
                    .or_insert_with(|| description.map(str::to_owned));
            }
            match result.get("nextCursor") {
                None | Some(Value::Null) => return Some(()),
                Some(Value::String(cursor))
                    if !cursor.is_empty()
                        && cursor.len() <= 4096
                        && params["cursor"] != *cursor =>
                {
                    params["cursor"] = json!(cursor)
                }
                _ => return None,
            }
        }
        None
    }
}

fn matching(bytes: &[u8], id: u32) -> Option<Value> {
    let mut message = serde_json::from_slice::<Value>(bytes).ok()?;
    if message["jsonrpc"] != "2.0" || message["id"] != id || !message["result"].is_object() {
        return None;
    }
    Some(message["result"].take())
}

fn append_sse_data(line: &[u8], data: &mut Vec<u8>) {
    if let Some(field) = line.strip_prefix(b"data:") {
        data.extend_from_slice(field.strip_prefix(b" ").unwrap_or(field));
        data.push(b'\n');
    }
}

async fn reply(mut response: reqwest::Response, id: u32) -> Option<Value> {
    let sse = response
        .headers()
        .get(CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .eq_ignore_ascii_case("text/event-stream");
    let mut bytes = Vec::new();
    let mut data = Vec::new();
    let mut start = 0;
    let mut scan = 0;
    let mut skip_lf = false;
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_BYTES.saturating_sub(bytes.len()) {
            return None;
        }
        bytes.extend_from_slice(&chunk);
        if !sse {
            continue;
        }
        while scan < bytes.len() {
            if skip_lf {
                skip_lf = false;
                if bytes[scan] == b'\n' {
                    scan += 1;
                    start = scan;
                    continue;
                }
            }
            if matches!(bytes[scan], b'\r' | b'\n') {
                let empty = scan == start;
                append_sse_data(&bytes[start..scan], &mut data);
                skip_lf = bytes[scan] == b'\r';
                scan += 1;
                start = scan;
                if empty {
                    if let Some(result) = matching(&data, id) {
                        return Some(result);
                    }
                    data.clear();
                }
            } else {
                scan += 1;
            }
        }
    }
    if sse {
        append_sse_data(&bytes[start..], &mut data);
        matching(&data, id)
    } else {
        matching(&bytes, id)
    }
}

pub(super) async fn discover(
    config: &PlatformConfig,
    provider: &str,
    ids: &[&str],
) -> Option<Tools> {
    let mut tools = BTreeMap::new();
    for id in ids {
        let session = Session::open(config, id).await?;
        let result = session.read_tools(provider, &mut tools).await;
        if let Some(key) = session.session {
            let _ = config
                .with_auth(PLATFORM_CLIENT.as_ref()?.delete(&session.url))
                .header("mcp-session-id", key)
                .header("mcp-protocol-version", session.version)
                .send()
                .await;
        }
        result?;
    }
    Some(tools)
}
