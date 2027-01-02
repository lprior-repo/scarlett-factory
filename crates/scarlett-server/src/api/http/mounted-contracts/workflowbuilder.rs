use super::*;
use crate::units::agent_generate::ProviderEndpointOverride;
use axum::{
    Json,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};

pub(super) fn answer(stream: bool, id: &str, continued: bool) -> Response {
    let definition = json!({"id":id,"inputSchema":{"type":"object"},"outputSchema":{"type":"object"},"graph":[{"type":"sleep","id":"pause","duration":1}]});
    let output = if continued {
        json!([{"id":"message","type":"message","role":"assistant","content":[{"type":"output_text","text":"Saved."}]}])
    } else {
        json!([
            {"id":"fc1","type":"function_call","call_id":"save","name":"save-workflow","arguments":definition.to_string(),"status":"completed"},
            {"id":"fc2","type":"function_call","call_id":"list","name":"list-available-workflows","arguments":"{}","status":"completed"}
        ])
    };
    let response = json!({"id":"result","status":"completed","output":output,"usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}});
    if !stream {
        return Json(response).into_response();
    }
    let mut body = String::new();
    let mut emit = |item: Value| body.push_str(&format!("data: {item}\n\n"));
    if continued {
        emit(json!({"type":"response.output_text.delta","item_id":"message","delta":"Saved."}));
    } else if let Some(items) = output.as_array() {
        for item in items {
            emit(json!({"type":"response.output_item.added","item":item}));
            emit(
                json!({"type":"response.function_call_arguments.delta","item_id":item["id"],"delta":item["arguments"]}),
            );
            emit(
                json!({"type":"response.function_call_arguments.done","item_id":item["id"],"arguments":item["arguments"]}),
            );
            emit(json!({"type":"response.output_item.done","item":item}));
        }
    }
    emit(json!({"type":"response.completed","response":response}));
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

#[tokio::test]
async fn generated_saves_are_visible_to_the_next_tool_call_on_both_transports() -> TestResult {
    let fx = fixture().await?;
    for (action, id) in [
        ("generate", "unary-builder-save"),
        ("stream", "stream-builder-save"),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let captured = Arc::new(Mutex::new(Vec::new()));
        let requests = captured.clone();
        let provider = Router::new().route(
            "/v1/responses",
            post(move |Json(input): Json<Value>| {
                let requests = requests.clone();
                async move {
                    let mut calls = requests.lock().unwrap();
                    let stream = input["stream"] == true;
                    calls.push(input);
                    answer(stream, id, calls.len() > 1)
                }
            }),
        );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, provider).await;
        });
        let router = router_for(&fx)
            .await?
            .layer(axum::Extension(ProviderEndpointOverride {
                base,
                key: "local-test-key".to_owned(),
            }));
        let (status,_,bytes)=raw(&router,Method::POST,&format!("/api/agents/workflow-builder/{action}"),Some(json!({"messages":[{"role":"user","content":"Make a wait workflow and show the catalog"}],"model":"openai/gpt-4o-mini","activeTools":["save-workflow","list-available-workflows"]}))).await?;
        task.abort();
        let text = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{action}: {text}");
        assert!(text.contains("Saved."), "{text}");
        {
            let requests = captured.lock().unwrap();
            assert_eq!(requests.len(), 2, "{text}");
            let results = requests[1]["input"]
                .as_array()
                .ok_or("missing continuation")?
                .iter()
                .filter(|item| item["type"] == "function_call_output")
                .map(|item| {
                    serde_json::from_str::<Value>(item["output"].as_str().unwrap_or_default())
                })
                .collect::<Result<Vec<_>, _>>()?;
            assert_eq!(results.len(), 2, "{results:?}");
            assert_eq!(results[0], json!({"ok":true,"id":id}));
            assert!(
                results[1]["workflows"]
                    .as_array()
                    .is_some_and(|flows| flows.iter().any(|w| w["id"] == id)),
                "{results:?}"
            );
        }
        let (status, body) = send(
            &router,
            Method::GET,
            &format!("/api/stored/workflows/{id}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["graph"][0]["duration"], 1);
    }
    Ok(())
}

#[tokio::test]
async fn code_agent_creation_requires_a_real_successful_builder_save() -> TestResult {
    let fx = fixture().await?;
    let path = "/api/agents/code-agent/tools/create-workflow/execute";
    for (id, skip_save) in [
        ("delegated-wait", false),
        ("hallucinated", true),
        ("", false),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let captured = Arc::new(Mutex::new(Vec::new()));
        let requests = captured.clone();
        let provider = Router::new().route(
            "/v1/responses",
            post(move |Json(input): Json<Value>| {
                let requests = requests.clone();
                async move {
                    let mut calls = requests.lock().unwrap();
                    calls.push(input);
                    answer(true, id, skip_save || calls.len() > 1)
                }
            }),
        );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, provider).await;
        });
        let router = router_for(&fx)
            .await?
            .layer(axum::Extension(ProviderEndpointOverride {
                base,
                key: "local-test-key".to_owned(),
            }));
        let prompt = "Make a workflow:  wait one second.";
        let (status, body) = super::agentworkflowmanagement::execute_approved_workflow_tool(
            &router, path, &format!("create-workflow-{id}"), json!({
            "data":{"request":prompt},
            "requestContext":{"controller":{"session":{"modelId":"openai/gpt-4o-mini"}},
            "scarlett__threadId":"private-parent-thread", "scarlett__resourceId":"private-parent-resource"}
        })).await?;
        task.abort();
        {
            let calls = captured.lock().unwrap();
            let first = calls
                .first()
                .ok_or_else(|| format!("No builder request: {body}"))?;
            assert_eq!(first["model"], "gpt-4o-mini");
            assert!(first["input"].to_string().contains(prompt), "{first}");
            assert!(!first.to_string().contains("private-parent-"));
        }
        if skip_save || id.is_empty() {
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
            let error = body["error"].as_str().ok_or("no failure reason")?;
            assert!(
                error.contains(if skip_save {
                    "never called save-workflow"
                } else {
                    "save-workflow:"
                }),
                "{body}"
            );
            assert!(body.get("workflowId").is_none());
        } else {
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body, json!({"summary":"Saved.","workflowId":id}));
            let (status, detail) = send(
                &router,
                Method::GET,
                "/api/stored/workflows/delegated-wait",
                None,
            )
            .await?;
            assert_eq!(status, StatusCode::OK, "{detail}");
            assert_eq!(detail["graph"][0]["duration"], 1);
        }
    }
    Ok(())
}
