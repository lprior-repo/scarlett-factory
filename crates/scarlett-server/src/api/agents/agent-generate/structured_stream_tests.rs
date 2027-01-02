use super::*;
use axum::body::to_bytes;

#[tokio::test]
async fn structured_values_are_validated_before_projection() -> Result<(), Box<dyn std::error::Error>> {
    let nested = json!({"type":"object","properties":{"nested":{"type":"object","properties":{"value":{"type":"integer"}},"required":["value"]}},"required":["nested"]});
    let cases = [
        (nested.clone(), json!({"nested":{"value":3}}), true),
        (nested, json!({"nested":{"value":"bad"}}), false),
        (json!({"type":"object","properties":{}}), json!({}), true),
        (json!({"type":"object","properties":{"optional":{"type":"string"}}}), json!({}), true),
        (json!({"type":"object","properties":{"value":{"anyOf":[{"type":"string"},{"type":"integer"}]}}}), json!({"value":3}), true),
        (json!({"type":"object","properties":{"elements":{"type":"array","items":{"type":"integer"}}}}), json!({"elements":[1,2]}), true),
        (json!({"$schema":"http://json-schema.org/draft-07/schema#","type":"object","description":"result","properties":{"name":{"type":"string","description":"label"}}}), json!({"name":"a"}), true),
    ];
    for (schema, value, valid) in cases {
        let text = value.to_string();
        let frame = json!({"type":"response.completed","response":{"id":"r","output":[{"id":"m","content":[{"type":"output_text","text":text}]}]}});
        let split = text.len() / 2;
        let first = json!({"type":"response.output_text.delta","item_id":"m","delta":&text[..split]});
        let second = json!({"type":"response.output_text.delta","item_id":"m","delta":&text[split..]});
        let body = format!("data: {first}\n\ndata: {second}\n\ndata: {frame}\n\n");
        let upstream = StreamReply { status: 200, headers: HeaderMap::new(), body: Box::pin(stream::iter([Ok(Bytes::from(body))])) };
        let response = relay(RelayInput {
            provider: AgentProvider::Native(WireKind::OpenAi), upstream: Some(upstream), approval: None, resume: None,
            agent_id: "agent", model_id: "model", turns: &[], headers: &HeaderMap::new(), retry: None,
            memory: None, subscription: None, journal: None, builder: None, structured_schema: Some(schema.clone()),
            run_id: "run", stop_when: None, on_suspended: None, events: None,
        }, None, None).await;
        let bytes = to_bytes(response.into_body(), 65536).await?;
        let body = std::str::from_utf8(&bytes)?;
        let events: Vec<Value> = body.lines().filter_map(|line| line.strip_prefix("data: ")).filter_map(|line| serde_json::from_str(line).ok()).collect();
        let chunks: String = events.iter().filter(|event| event["type"] == "text-delta").filter_map(|event| event["payload"]["text"].as_str()).collect();
        assert_eq!(chunks, text);
        assert_eq!(events.iter().any(|event| event["type"] == "object" && event["payload"]["object"] == value), valid);
        assert_eq!(events.iter().any(|event| event["type"] == "error"), !valid);
        let terminal = events.last().ok_or("missing terminal event")?;
        assert_eq!(terminal["type"], "finish");
        assert_eq!(terminal["payload"]["stopCause"], if valid { "model_finished" } else { "error" });
        assert!(body.ends_with(DONE));
    }
    Ok(())
}
