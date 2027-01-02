use super::{AgentConfig, MAX_INSTRUCTIONS_CHARS, MAX_MODEL_CHARS, validate_editor};

#[test]
fn editor_fields_accept_only_the_supported_stored_agent_config() -> Result<(), Box<dyn std::error::Error>> {
    let supported: AgentConfig = serde_json::from_value(serde_json::json!({
        "id":"agent-1",
        "instructions":"Use durable instructions",
        "model":{"provider":"openai","name":"gpt-4o-mini"},
        "resolvedVersionId":"version-2"
    }))?;
    assert_eq!(
        supported.editable_fields()?,
        ("Use durable instructions", "gpt-4o-mini")
    );

    let block_instructions: AgentConfig = serde_json::from_value(serde_json::json!({
        "id":"agent-1",
        "instructions":[{"type":"text","content":"generated"}],
        "model":{"provider":"openai","name":"gpt-4o-mini"}
    }))?;
    assert!(block_instructions.editable_fields().is_err());

    let other_provider: AgentConfig = serde_json::from_value(serde_json::json!({
        "id":"agent-1",
        "instructions":"plain",
        "model":{"provider":"anthropic","name":"claude"}
    }))?;
    assert!(other_provider.editable_fields().is_err());
    Ok(())
}

#[test]
fn editor_rejects_oversized_instructions_and_non_native_model_ids() {
    assert!(validate_editor(&"x".repeat(MAX_INSTRUCTIONS_CHARS), "gpt-4o-mini").is_ok());
    assert!(validate_editor(&"x".repeat(MAX_INSTRUCTIONS_CHARS + 1), "gpt-4o-mini").is_err());
    assert!(validate_editor("plain", &"m".repeat(MAX_MODEL_CHARS + 1)).is_err());
    assert!(validate_editor("plain", "gpt / latest").is_err());
    assert!(validate_editor("plain", "gpt-4o-mini").is_ok());
}

#[test]
fn stored_preview_surfaces_a_native_tool_approval() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Arc;
    use crate::screens::agent_builder::{ClientError, RequestSpec, StreamEvent, Transport};
    use serde_json::{Value, json};

    #[derive(Default)]
    struct PreviewServer(std::sync::atomic::AtomicUsize);
    impl Transport for PreviewServer {
        fn execute(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, ClientError>>>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Box::pin(async move { Err(ClientError::new(None, format!("unexpected request: {request:?}"))) })
        }

        fn stream(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<StreamEvent>, ClientError>>>> {
            assert_eq!(request.url, "/api/agents/research/stream");
            assert_eq!(request.body.as_ref().map(|body| &body["messages"]), Some(&json!("Read the document")));
            let call = json!({"toolCallId":"call-one","toolName":"read_document","args":{"id":"document-one"},"requiresApproval":true,"approvalBinding":{"nonce":"binding-one"}});
            Box::pin(async move { Ok(vec![
                StreamEvent::Data(json!({"type":"tool-call-approval","runId":"run-one","payload":call})),
                StreamEvent::Data(json!({"type":"finish","runId":"run-one","payload":{"finishReason":"suspended"}})),
                StreamEvent::Data(json!("[DONE]")),
            ]) })
        }
    }
    let server = Arc::new(PreviewServer::default());
    crate::api::set_test_transport(Some(server.clone()));
    let pause = futures::executor::block_on(super::preview("research", "Read the document", None, |_| {}));
    crate::api::set_test_transport(None);
    assert_eq!(pause?.pending.len(), 1);
    assert_eq!(server.0.load(std::sync::atomic::Ordering::Relaxed), 0, "unexpected non-stream requests");
    Ok(())
}



