use gloo_net::http::{Request, Response};
use serde_json::{Value, json};

use super::client::{Choice, read_choices};

const PROTOCOL: &str = "2025-03-26";

pub(super) fn rpc_result(text: &str, id: u64) -> Result<Value, String> {
    let mut messages = Vec::new();
    for part in text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .chain([text])
    {
        match serde_json::from_str::<Value>(part.trim()) {
            Ok(message) => messages.push(message),
            Err(_) => {}
        }
    }
    for message in messages {
        let Value::Object(mut fields) = message else {
            continue;
        };
        if fields.get("id") != Some(&json!(id)) {
            continue;
        }
        if let Some(Value::Object(mut error)) = fields.remove("error") {
            if let Some(Value::String(message)) = error.remove("message") {
                return Err(message);
            }
        }
        return Ok(match fields.remove("result") {
            Some(result) => result,
            None => Value::Null,
        });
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
    if (200..300).contains(&response.status()) {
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
    let Value::Object(mut fields) = result else {
        return Ok(read_choices(&Value::Null, "tools"));
    };
    let tools = match fields.remove("tools") {
        Some(Value::Array(tools)) => tools
            .into_iter()
            .map(|tool| {
                let Value::Object(mut fields) = tool else {
                    return json!({"id": Value::Null, "name": Value::Null, "description": Value::Null});
                };
                let name = fields.remove("name");
                let description = fields.remove("description");
                json!({"id": name, "name": name, "description": description})
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(read_choices(&Value::Array(tools), "tools"))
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
