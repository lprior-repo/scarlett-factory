use super::{AgentConfig, MAX_INSTRUCTIONS_CHARS, MAX_MODEL_CHARS, validate_editor};

#[test]
fn editor_fields_accept_only_the_supported_stored_agent_config() {
    let supported: AgentConfig = serde_json::from_value(serde_json::json!({
        "id":"agent-1",
        "instructions":"Use durable instructions",
        "model":{"provider":"openai","name":"gpt-4o-mini"},
        "resolvedVersionId":"version-2"
    }))
    .unwrap();
    assert_eq!(
        supported.editable_fields().unwrap(),
        ("Use durable instructions", "gpt-4o-mini")
    );

    let block_instructions: AgentConfig = serde_json::from_value(serde_json::json!({
        "id":"agent-1",
        "instructions":[{"type":"text","content":"generated"}],
        "model":{"provider":"openai","name":"gpt-4o-mini"}
    }))
    .unwrap();
    assert!(block_instructions.editable_fields().is_err());

    let other_provider: AgentConfig = serde_json::from_value(serde_json::json!({
        "id":"agent-1",
        "instructions":"plain",
        "model":{"provider":"anthropic","name":"claude"}
    }))
    .unwrap();
    assert!(other_provider.editable_fields().is_err());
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
fn preview_stream_requires_finish_and_done_and_rejects_suspension() {
    let mut saw_finish = false;
    let mut saw_failure = false;
    let mut saw_done = false;
    let mut reply_chars = 0;
    super::accept_sse_frame(
        "data: {\"type\":\"finish\",\"payload\":{\"output\":{\"steps\":[{\"finishReason\":\"suspended\"}]}}}",
        &mut saw_finish,
        &mut saw_failure,
        &mut saw_done,
        &mut reply_chars,
        &mut |_| {},
    )
    .unwrap();
    assert!(!super::successful_terminal(
        saw_finish,
        saw_failure,
        saw_done
    ));
    super::accept_sse_frame(
        "data: [DONE]",
        &mut saw_finish,
        &mut saw_failure,
        &mut saw_done,
        &mut reply_chars,
        &mut |_| {},
    )
    .unwrap();
    assert!(!super::successful_terminal(
        saw_finish,
        saw_failure,
        saw_done
    ));

    saw_finish = false;
    saw_failure = false;
    saw_done = false;
    super::accept_sse_frame(
        "data: {\"type\":\"finish\",\"payload\":{\"output\":{\"steps\":[{\"finishReason\":\"stop\"}]},\"stepResult\":{\"reason\":\"stop\"}}}",
        &mut saw_finish,
        &mut saw_failure,
        &mut saw_done,
        &mut reply_chars,
        &mut |_| {},
    )
    .unwrap();
    assert!(!super::successful_terminal(
        saw_finish,
        saw_failure,
        saw_done
    ));
    super::accept_sse_frame(
        "data: [DONE]",
        &mut saw_finish,
        &mut saw_failure,
        &mut saw_done,
        &mut reply_chars,
        &mut |_| {},
    )
    .unwrap();
    assert!(super::successful_terminal(
        saw_finish,
        saw_failure,
        saw_done
    ));
}

#[test]
fn preview_stream_parser_emits_text_deltas_and_surfaces_stream_errors() {
    let mut reply = String::new();
    let mut saw_finish = false;
    let mut saw_failure = false;
    let mut saw_done = false;
    let mut reply_chars = 0;
    super::accept_sse_frame(
        "data: {\"type\":\"text-delta\",\"payload\":{\"text\":\"hé\"}}",
        &mut saw_finish,
        &mut saw_failure,
        &mut saw_done,
        &mut reply_chars,
        &mut |text| reply.push_str(text),
    )
    .unwrap();
    assert_eq!(reply, "hé");

    let error = super::accept_sse_frame(
        "data: {\"type\":\"error\",\"payload\":{\"error\":{\"message\":\"provider failed\"}}}",
        &mut saw_finish,
        &mut saw_failure,
        &mut saw_done,
        &mut reply_chars,
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(error, "provider failed");
}

#[test]
fn preview_stream_framer_accepts_lf_and_crlf_frames() {
    assert_eq!(
        super::next_sse_frame("data: first\n\ndata: second"),
        Some((11, 2))
    );
    assert_eq!(
        super::next_sse_frame("data: first\r\n\r\ndata: second"),
        Some((11, 4))
    );
    assert_eq!(super::next_sse_frame("data: unfinished"), None);
}
