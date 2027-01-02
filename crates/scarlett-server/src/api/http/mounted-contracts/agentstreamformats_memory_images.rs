use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const THREAD: &str = "image-memory-thread";
const RESOURCE: &str = "local";

fn frames(bytes: &[u8]) -> TestResult<Vec<Value>> {
    Ok(std::str::from_utf8(bytes)?
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn image_urls(request: &Value) -> Vec<&str> {
    request["input"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["content"].as_array())
        .flatten()
        .filter(|part| part["type"] == "input_image")
        .filter_map(|part| part["image_url"].as_str())
        .collect()
}

#[tokio::test]
async fn stream_preserves_image_formats_and_order_at_the_provider() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let uri = format!("data:image/png;base64,{PNG}");
    let http = "http://example.invalid/image.png";
    let https = "https://example.invalid/a%20b.png?q=%26%23&x=+";
    let mut large_bytes = STANDARD.decode(PNG)?;
    large_bytes.resize(256 * 1024, 0);
    let large_raw = STANDARD.encode(large_bytes);
    let large = format!("data:image/png;base64,{large_raw}");
    let mut body = execution_body();
    body["messages"] = json!([{"role":"user","content":[
        {"type":"text","text":"Compare these images"},
        {"type":"image","image":PNG,"mediaType":"image/png"},
        {"type":"image","image":PNG},
        {"type":"image","url":PNG},
        {"type":"image","image":uri},
        {"type":"file","data":uri},
        {"type":"image","image":http},
        {"type":"image","image":https},
        {"type":"image","url":{"type":"url","url":https}},
        {"type":"image","image":large},
        {"type":"image","image":large_raw},
        {"type":"image","image":""},
        {"type":"image","image":{"type":"data","data":""}},
        {"type":"image","url":""}
    ]}]);
    let (status, _, bytes) = raw(&router, Method::POST, "/api/agents/workflow-builder/stream", Some(body)).await?;
    server.abort();
    assert_eq!(status, StatusCode::OK);
    let events = frames(&bytes)?;
    assert!(events.iter().any(|event| event["type"] == "finish"));
    let captured = requests.lock().expect("provider capture");
    let request = captured.first().ok_or("missing provider request")?;
    assert_eq!(image_urls(request), [uri.as_str(), uri.as_str(), uri.as_str(), uri.as_str(), uri.as_str(), http, https, https, large.as_str(), large.as_str()]);
    assert!(!request.to_string().contains("Attachment unavailable"));
    Ok(())
}

#[tokio::test]
async fn memory_stream_preserves_image_and_returns_scope_then_recalls_image() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let uri = format!("data:image/png;base64,{PNG}");
    let mut body = execution_body();
    body["memory"] = json!({"thread":THREAD,"resource":RESOURCE});
    let url = "http://example.invalid/image.png?name=a%26b#view";
    body["messages"] = json!([{"role":"user","content":[
        {"type":"text","text":"Compare these images"}, {"type":"file","data":uri}, {"type":"image","url":url}
    ]}]);
    let path = "/api/agents/code-agent/stream";
    let (status, _, bytes) = raw(&router, Method::POST, path, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let events = frames(&bytes)?;
    let finish = events.iter().find(|event| event["type"] == "finish").ok_or("missing finish event")?;
    assert_eq!(finish["payload"]["response"]["threadId"], THREAD);
    assert_eq!(finish["payload"]["response"]["resourceId"], RESOURCE);
    assert!(finish["payload"]["messages"]["user"][0]["content"].as_array().is_some_and(|parts| parts.iter().any(|part| part["data"] == uri)));
    let (status, memory) = send(&router, Method::GET, &format!("/api/memory/threads/{THREAD}/messages?resourceId={RESOURCE}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{memory}");
    assert!(memory["messages"].as_array().is_some_and(|messages| {
        messages.iter().any(|message| {
            message["role"] == "user" && message["content"]["parts"].as_array().is_some_and(|parts| parts.iter().any(|part| part["data"] == uri))
        })
    }), "{memory}");
    body["messages"] = json!("Describe the earlier image");
    body["runId"] = json!("recall-image-memory");
    body["memory"]["readOnly"] = json!(true);
    let (status, _, bytes) = raw(&router, Method::POST, path, Some(body)).await?;
    server.abort();
    assert_eq!(status, StatusCode::OK);
    assert!(frames(&bytes)?.iter().any(|event| event["type"] == "finish"));
    let captured = requests.lock().expect("provider capture");
    assert_eq!(captured.len(), 2);
    assert_eq!(image_urls(captured.first().ok_or("missing first request")?), [uri.as_str(), url]);
    assert_eq!(image_urls(captured.last().ok_or("missing recall request")?), [uri.as_str(), url]);
    Ok(())
}

#[tokio::test]
async fn empty_processor_config_and_read_only_memory_round_trip_on_stored_agent() -> TestResult {
    let fx = fixture().await?;
    let (base, requests, server) = provider().await?;
    let router = routed(router_for(&fx).await?, base);
    let id = "memory-processor-contract-agent";
    for (processor, read_only) in [(json!([]), false), (json!({"steps":[]}), true)] {
        let agent_id = format!("{id}-{read_only}");
        let config = json!({"type":"inline","config":{"options":{"readOnly":read_only}}});
        let (status, created) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
            "id":agent_id,"name":"Memory processor contract","instructions":"Answer briefly",
            "model":{"provider":"openai","name":"gpt-4o-mini"},"inputProcessors":processor,"memory":config
        }))).await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        let (status, detail) = send(&router, Method::GET, &format!("/api/stored/agents/{agent_id}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["memory"]["config"]["options"]["readOnly"], read_only);
        let mut body = execution_body();
        body["memory"] = json!({"thread":agent_id,"resource":RESOURCE});
        let (status, _, bytes) = raw(&router, Method::POST, &format!("/api/agents/{agent_id}/stream"), Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
        let events = frames(&bytes)?;
        let finish = events.iter().find(|event| event["type"] == "finish").ok_or("missing finish event")?;
        assert_eq!(finish["payload"]["response"]["threadId"], agent_id);
        assert_eq!(finish["payload"]["response"]["resourceId"], RESOURCE);
    }
    let (status, created) = send(&router, Method::POST, "/api/stored/agents", Some(json!({
        "id":"invalid-empty-processor-agent","name":"Invalid processor","instructions":"Answer briefly",
        "model":{"provider":"openai","name":"gpt-4o-mini"},
        "inputProcessors":{"steps":[],"unexpected":true}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, _, _) = raw(&router, Method::POST, "/api/agents/invalid-empty-processor-agent/stream", Some(execution_body())).await?;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    server.abort();
    assert_eq!(requests.lock().expect("provider capture").len(), 2);
    Ok(())
}
