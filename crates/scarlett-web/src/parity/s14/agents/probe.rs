use gloo_net::http::{Request, Response};
use serde_json::{Value, json};

use super::client::{Choice, read_choices};

const PROTOCOL: &str = "2025-03-26";

pub(super) fn rpc_result(text: &str, id: u64) -> Result<Value, String> {
    let messages = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .chain([text])
        .filter_map(|part| serde_json::from_str::<Value>(part.trim()).ok());
    for message in messages {
        if message["id"] == json!(id) {
            if let Some(error) = message["error"]["message"].as_str() {
                return Err(error.to_owned());
            }
            return Ok(message["result"].clone());
        }
    }
    Err("The server did not answer with an MCP response".into())
}

async fn call(url: &str, session: Option<&str>, body: Value) -> Result<Response, String> {
    let mut request = Request::post(url).header("accept", "application/json, text/event-stream");
    if let Some(session) = session {
        request = request
            .header("mcp-session-id", session)
            .header("mcp-protocol-version", PROTOCOL);
    }
    let response = request
        .json(&body)
        .map_err(|error| error.to_string())?
        .send()
        .await
        .map_err(|error| error.to_string())?;
    if response.ok() {
        Ok(response)
    } else {
        Err(format!("The server returned HTTP {}", response.status()))
    }
}

async fn text(response: Response) -> Result<String, String> {
    response.text().await.map_err(|error| error.to_string())
}

pub(super) async fn list_tools(url: &str) -> Result<Vec<Choice>, String> {
    let hello = call(
        url,
        None,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "scarlett", "version": "1.0.0"}
        }}),
    )
    .await?;
    let session = hello.headers().get("mcp-session-id");
    rpc_result(&text(hello).await?, 1)?;
    call(
        url,
        session.as_deref(),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await?;
    let listed = call(
        url,
        session.as_deref(),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
    )
    .await?;
    let result = rpc_result(&text(listed).await?, 2)?;
    let tools: Value = result["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| json!({"id": tool["name"], "name": tool["name"], "description": tool["description"]}))
        .collect();
    Ok(read_choices(&tools, "tools"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_from_json_and_event_streams() {
        let answer = json!({"jsonrpc": "2.0", "id": 2, "result": {"tools": []}});
        assert_eq!(rpc_result(&answer.to_string(), 2), Ok(json!({"tools": []})));
        assert_eq!(
            rpc_result(&format!("event: message\ndata: {answer}\n\n"), 2),
            Ok(json!({"tools": []}))
        );
        assert_eq!(
            rpc_result(
                &json!({"id": 2, "error": {"message": "denied"}}).to_string(),
                2
            ),
            Err("denied".to_owned())
        );
        assert!(rpc_result("<html>", 2).is_err());
    }
}
