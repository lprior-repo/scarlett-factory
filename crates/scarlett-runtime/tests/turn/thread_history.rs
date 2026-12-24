use scarlett_runtime::turn::thread_history::chat_history;
use serde_json::{Value, json};

fn user_row(created_at: &str, text: &str) -> Value {
    json!({
        "role": "signal",
        "type": "user",
        "createdAt": created_at,
        "content": {"parts": [{"type": "text", "text": text}]},
    })
}

#[test]
fn refuses_row_without_created_at() {
    let row = json!({
        "role": "signal",
        "type": "user",
        "content": {"parts": [{"type": "text", "text": "hi"}]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn refuses_unported_assistant_part() {
    let row = json!({
        "role": "assistant",
        "createdAt": "2026-01-01T00:00:00.001Z",
        "content": {"parts": [{"type": "reasoning", "text": "hmm"}]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn refuses_tool_invocation_without_result() {
    let row = json!({
        "role": "assistant",
        "createdAt": "2026-01-01T00:00:00.001Z",
        "content": {"parts": [{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "call",
                "toolCallId": "c1",
                "toolName": "echo",
                "args": {"text": "x"},
            },
        }]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn refuses_unported_row_role() {
    let row = json!({
        "role": "system",
        "createdAt": "2026-01-01T00:00:00.001Z",
        "content": {"parts": [{"type": "text", "text": "x"}]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn orders_rows_by_created_at() -> Result<(), Box<dyn std::error::Error>> {
    let rows = [
        user_row("2026-01-01T00:00:00.002Z", "second"),
        json!({
            "role": "user",
            "type": "text",
            "createdAt": "2026-01-01T00:00:00.001Z",
            "content": {"format": 2, "parts": [{"type": "text", "text": "first"}]},
        }),
    ];
    let chat = chat_history(&rows)?;
    assert_eq!(
        chat,
        vec![
            json!({"role": "user", "content": "first"}),
            json!({"role": "user", "content": "second"}),
        ]
    );
    Ok(())
}

fn assistant_row(parts: Value) -> Value {
    json!({
        "role": "assistant",
        "createdAt": "2026-01-01T00:00:00.002Z",
        "content": {"parts": parts},
    })
}

#[test]
fn denied_call_becomes_tool_message_with_reason_and_error_part_is_skipped()
-> Result<(), Box<dyn std::error::Error>> {
    let row = assistant_row(json!([
        {"type": "error", "error": {"message": "boom"}},
        {"type": "tool-invocation", "toolInvocation": {
            "state": "output-denied",
            "toolCallId": "c1",
            "toolName": "echo",
            "args": {"text": "x"},
            "approval": {"reason": "not today"},
        }},
    ]));
    let messages = chat_history(&[row])?;
    assert_eq!(
        messages,
        vec![
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "echo", "arguments": "{\"text\":\"x\"}"},
            }]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "not today"}),
        ]
    );
    Ok(())
}

#[test]
fn step_start_separates_steps_and_keeps_each_call_with_its_own_step()
-> Result<(), Box<dyn std::error::Error>> {
    let row = assistant_row(json!([
        {"type": "step-start", "model": "m"},
        {"type": "tool-invocation", "toolInvocation": {
            "state": "result",
            "toolCallId": "c1",
            "toolName": "echo",
            "args": {"text": "x"},
            "result": {"echoed": "x"},
        }},
        {"type": "step-start", "model": "m"},
        {"type": "text", "text": "done"},
    ]));
    let messages = chat_history(&[row])?;
    assert_eq!(
        messages,
        vec![
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "echo", "arguments": "{\"text\":\"x\"}"},
            }]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "{\"echoed\":\"x\"}"}),
            json!({"role": "assistant", "content": "done"}),
        ]
    );
    Ok(())
}

#[test]
fn prompt_window_never_starts_with_an_orphan_tool_result()
-> Result<(), scarlett_runtime::turn::FactoryError> {
    use scarlett_runtime::turn::thread_history::recent_chat;

    let rows = [
        user_row("1", &"old".repeat(1024)),
        json!({"role":"assistant","createdAt":"2","content":{"parts":[{
            "type":"tool-invocation","toolInvocation":{
                "state":"result","toolCallId":"c1","toolName":"echo","args":{},"result":"ok"
            }
        }]}}),
        user_row("3", "new"),
    ];
    assert_eq!(recent_chat(&rows, 4096)?, chat_history(&rows)?);
    assert_eq!(recent_chat(&rows, 512)?, chat_history(&rows[2..])?);
    assert!(recent_chat(&rows, 1)?.is_empty());
    Ok(())
}

#[test]
fn recent_chat_stable_keeps_prefix_anchor_across_consecutive_turns()
-> Result<(), scarlett_runtime::turn::FactoryError> {
    use scarlett_runtime::turn::thread_history::recent_chat_stable;

    let mut rows = Vec::new();
    for turn in 0..20 {
        rows.push(user_row(
            &format!("2026-01-01T00:00:{turn:02}.000Z"),
            &format!("prompt-{turn:02}-{}", "u".repeat(90)),
        ));
        rows.push(json!({
            "role": "assistant",
            "createdAt": format!("2026-01-01T00:00:{turn:02}.500Z"),
            "content": {"parts": [{"type": "text", "text": format!("answer-{turn:02}-{}", "a".repeat(90))}]},
        }));
    }

    let budget = 3_600;
    let mut snapshots = Vec::new();
    let mut first_drop = None;
    for exchanges in 1..=20 {
        let chat = recent_chat_stable(&rows[..exchanges * 2], budget)?;
        assert!(!chat.is_empty());
        if first_drop.is_none()
            && chat[0]["content"]
                .as_str()
                .is_some_and(|c| !c.starts_with("prompt-00-"))
        {
            first_drop = Some(exchanges - 1);
        }
        snapshots.push(chat);
    }

    let drop_idx = first_drop.expect("budget must trigger chunk drop");
    let anchor = serde_json::to_vec(&snapshots[drop_idx][0]).expect("serialize anchor");
    for offset in 0..5 {
        let current = &snapshots[drop_idx + offset];
        assert_eq!(
            serde_json::to_vec(&current[0]).expect("serialize head"),
            anchor,
            "messages[0] must remain byte-identical for 5+ turns after eviction (offset {offset})"
        );
        if offset > 0 {
            let prev = &snapshots[drop_idx + offset - 1];
            assert_eq!(&current[..prev.len()], prev.as_slice());
        }
    }
    Ok(())
}

#[test]
fn truncate_wire_tool_result_preserves_valid_json_and_error_tails() {
    use scarlett_runtime::turn::thread_history::truncate_wire_tool_result;

    // 1. Structured cargo-like object with noisy stdout & stderr
    let cargo = json!({
        "status": "failed",
        "exit_code": 101,
        "stdout": format!("START-STDOUT\n{}\nFAILED: test_edge_case", "line\n".repeat(4_000)),
        "stderr": format!("START-STDERR\n{}\nerror[E0599]: no method named `foo`", "warn\n".repeat(4_000)),
        "duration_millis": 999,
    });
    let bounded = truncate_wire_tool_result(&cargo, 4 * 1024);
    assert!(bounded.len() <= 4 * 1024);
    let parsed: Value = serde_json::from_str(&bounded).expect("must be valid JSON");
    assert_eq!(parsed["status"], "failed");
    assert_eq!(parsed["exit_code"], 101);
    assert_eq!(parsed["duration_millis"], 999);
    let stdout = parsed["stdout"].as_str().expect("stdout");
    let stderr = parsed["stderr"].as_str().expect("stderr");
    assert!(stdout.contains("START-STDOUT"));
    assert!(stdout.contains("... [truncated "));
    assert!(stdout.contains("FAILED: test_edge_case"));
    assert!(stderr.contains("START-STDERR"));
    assert!(stderr.contains("... [truncated "));
    assert!(stderr.contains("error[E0599]: no method named `foo`"));

    // 2. Oversized array falls back to valid JSON truncation envelope
    let big_array: Value = Value::Array((0..2_000).map(|i| json!({"item": i})).collect());
    let bounded_arr = truncate_wire_tool_result(&big_array, 2 * 1024);
    assert!(bounded_arr.len() <= 2 * 1024);
    let parsed_arr: Value =
        serde_json::from_str(&bounded_arr).expect("array envelope is valid JSON");
    assert_eq!(parsed_arr["truncated"], true);
    assert!(
        parsed_arr["preview"]
            .as_str()
            .expect("preview")
            .contains("... [truncated ")
    );
}

#[test]
fn rig_memory_context_budget_helper_estimates_tokens_and_compaction() {
    use rig_memory::CompactionSettings;
    use scarlett_runtime::turn::thread_history::{
        estimate_wire_chat_tokens, evaluate_context_budget,
    };

    let messages = vec![
        json!({"role": "system", "content": "You are a helpful assistant."}),
        json!({"role": "user", "content": "a".repeat(8_000)}),
    ];
    let tools = vec![json!({
        "type": "function",
        "function": {
            "name": "run_cargo_test",
            "description": "Run cargo test in the sandbox",
            "parameters": {"type": "object", "properties": {"package": {"type": "string"}}}
        }
    })];
    let estimated = estimate_wire_chat_tokens(&messages, &tools);
    assert!(
        estimated >= 2_000,
        "expected >= 2000 tokens, got {estimated}"
    );

    let settings = CompactionSettings {
        enabled: true,
        reserve_tokens: 1_000,
        keep_recent_tokens: 500,
    };
    let tight = evaluate_context_budget(&messages, &tools, 2_500, settings, None);
    assert!(tight.should_compact);
    assert_eq!(tight.estimated_tokens, estimated);

    let roomy = evaluate_context_budget(&messages, &tools, 32_000, settings, None);
    assert!(!roomy.should_compact);
}

#[tokio::test]
async fn controller_turn_canonicalizes_wire_args_and_bounds_wire_tool_output_while_storing_full_result()
-> Result<(), Box<dyn std::error::Error>> {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    use rig_core::completion::Usage as RigUsage;
    use rig_core::conversation::MessageId as RigMessageId;
    use rig_memory::{Anchor as RigAnchor, CompactionSettings};
    use scarlett_runtime::turn::FactoryError;
    use scarlett_runtime::turn::controller_chat::{
        AsyncChatProvider, AsyncChatReply, CancelFlag, TurnFuture,
    };
    use scarlett_runtime::turn::controller_turn::{
        ApprovalDecision, AsyncApprovalGate, AsyncEventSink, AsyncRowSink, AsyncToolRunner,
        AsyncTurnDeps, Clock, IdSource, RequestBudget, TurnConfig, send_async_streaming,
    };
    use scarlett_runtime::turn::thread_history::{
        ThreadHistory, WIRE_TOOL_RESULT_MAX_BYTES, evaluate_context_budget,
    };

    struct StaticIds(usize);
    impl IdSource for StaticIds {
        fn next_id(&mut self) -> String {
            self.0 += 1;
            format!("id-{}", self.0)
        }
    }
    struct StaticClock;
    impl Clock for StaticClock {
        fn now(&self) -> String {
            "2026-12-09T00:00:00.000Z".to_owned()
        }
    }
    struct EmptyHistory;
    impl ThreadHistory for EmptyHistory {
        fn stored_rows(&self) -> Result<Vec<Value>, FactoryError> {
            Ok(Vec::new())
        }
    }
    struct ApproveAll;
    impl AsyncApprovalGate for ApproveAll {
        fn arm<'a>(
            &'a mut self,
            _call_id: &'a str,
            _name: &'a str,
            _args: &'a Value,
        ) -> TurnFuture<'a, Result<(), FactoryError>> {
            Box::pin(async { Ok(()) })
        }
        fn decide<'a>(
            &'a mut self,
            _call_id: &'a str,
            _name: &'a str,
            _args: &'a Value,
        ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
            Box::pin(async { Ok(ApprovalDecision::Approved) })
        }
    }
    struct MemorySink;
    impl AsyncRowSink for MemorySink {
        fn save<'a>(&'a mut self, _rows: &'a [Value]) -> TurnFuture<'a, Result<(), FactoryError>> {
            Box::pin(async { Ok(()) })
        }
        fn reserve_request<'a>(
            &'a mut self,
            _logical_turn_id: &'a str,
            current: RequestBudget,
            request_tokens: usize,
        ) -> TurnFuture<'a, Result<Option<RequestBudget>, FactoryError>> {
            Box::pin(async move { Ok(current.after_request(request_tokens)) })
        }
    }
    struct CaptureEvents(Vec<Value>);
    impl AsyncEventSink for CaptureEvents {
        fn emit<'a>(&'a mut self, event: Value) -> TurnFuture<'a, Result<(), FactoryError>> {
            self.0.push(event);
            Box::pin(async { Ok(()) })
        }
    }
    struct BigOutputTool(Value);
    impl AsyncToolRunner for BigOutputTool {
        fn run<'a>(
            &'a mut self,
            _name: &'a str,
            _args: &'a Value,
        ) -> TurnFuture<'a, Result<Value, FactoryError>> {
            let payload = self.0.clone();
            Box::pin(async move { Ok(payload) })
        }
    }
    struct ScriptedProvider {
        rounds: Vec<Vec<Value>>,
        requests: Mutex<Vec<Value>>,
    }
    impl AsyncChatProvider for ScriptedProvider {
        fn stream<'a>(
            &'a self,
            request: &'a Value,
            _cancel: &'a CancelFlag,
        ) -> TurnFuture<'a, Result<AsyncChatReply, FactoryError>> {
            let mut requests = self.requests.lock().expect("lock requests");
            let index = requests.len();
            requests.push(request.clone());
            drop(requests);
            let chunks: Vec<Result<Value, FactoryError>> = self
                .rounds
                .get(index)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(Ok)
                .collect();
            Box::pin(async move {
                Ok(AsyncChatReply::Stream(Box::pin(futures::stream::iter(
                    chunks,
                ))))
            })
        }
    }

    let noisy_stdout = format!(
        "HEAD-MARKER\n{}\nTAIL-ERROR: assertion failed",
        "x".repeat(80_000)
    );
    let full_payload = json!({
        "status": "failed",
        "exit_code": 101,
        "stdout": noisy_stdout,
        "stderr": "STDERR-TAIL: error[E0308]",
    });
    let raw_spaced_args = "{  \"b\" : 2 ,  \"a\" : [ 1 , 2 ]  }";
    let provider = ScriptedProvider {
        rounds: vec![
            vec![
                json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"run_cargo_test","arguments":raw_spaced_args}}]},"finish_reason":null}]}),
                json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
                json!({"choices":[{"delta":{},"finish_reason":null}],"usage":{"prompt_tokens":1200,"completion_tokens":40,"total_tokens":1240,"prompt_tokens_details":{"cached_tokens":900}}}),
            ],
            vec![
                json!({"choices":[{"delta":{"content":"fixed"},"finish_reason":null}]}),
                json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
            ],
        ],
        requests: Mutex::new(Vec::new()),
    };
    let mut ids = StaticIds(0);
    let clock = StaticClock;
    let mut tools = BigOutputTool(full_payload.clone());
    let mut approval = ApproveAll;
    let history = EmptyHistory;
    let mut sink = MemorySink;
    let mut events = CaptureEvents(Vec::new());
    let cancel = Arc::new(AtomicBool::new(false));
    let config = TurnConfig {
        model: "test-model".to_owned(),
        provider: "test-provider".to_owned(),
        instructions: "system".to_owned(),
        logical_turn_id: "turn-1".to_owned(),
        thread_id: "thread-1".to_owned(),
        resource_id: "resource-1".to_owned(),
        tools: vec![
            json!({"type":"function","function":{"name":"run_cargo_test","description":"run tests","parameters":{"type":"object"}}}),
        ],
        max_steps: 4,
        yolo: true,
    };

    let completion = send_async_streaming(
        &config,
        "run tests",
        AsyncTurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &clock,
            tools: &mut tools,
            approval: &mut approval,
            cancel,
            history: &history,
            sink: &mut sink,
        },
        &mut events,
    )
    .await?;

    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    let round2_messages = requests[1]["messages"].as_array().expect("messages array");
    let wire_args = round2_messages[2]["tool_calls"][0]["function"]["arguments"]
        .as_str()
        .expect("wire arguments");
    assert_eq!(wire_args, "{\"b\":2,\"a\":[1,2]}");

    let reprojected = chat_history(&completion.rows)?;
    let reprojected_args = reprojected[1]["tool_calls"][0]["function"]["arguments"]
        .as_str()
        .expect("reprojected arguments");
    assert_eq!(wire_args, reprojected_args);

    let wire_content = round2_messages[3]["content"]
        .as_str()
        .expect("wire tool result");
    assert!(wire_content.len() <= WIRE_TOOL_RESULT_MAX_BYTES);
    let parsed_wire: Value = serde_json::from_str(wire_content)?;
    assert_eq!(parsed_wire["status"], "failed");
    assert_eq!(parsed_wire["exit_code"], 101);
    let wire_stdout = parsed_wire["stdout"].as_str().expect("stdout");
    assert!(wire_stdout.contains("HEAD-MARKER"));
    assert!(wire_stdout.contains("... [truncated "));
    assert!(wire_stdout.contains("TAIL-ERROR: assertion failed"));
    assert_eq!(
        wire_content,
        reprojected[2]["content"]
            .as_str()
            .expect("reprojected content")
    );

    // Durable stored_tool_part preserves the full untruncated payload.
    assert_eq!(
        completion.rows[1]["content"]["parts"][0]["toolInvocation"]["result"],
        full_payload
    );

    // Anchored context budget with rig_memory::Anchor counts reported input + trailing delta.
    let mut usage = RigUsage::new();
    usage.input_tokens = Some(1_200);
    let anchor = RigAnchor {
        usage,
        through: "m2".parse::<RigMessageId>()?,
    };
    let report = evaluate_context_budget(
        round2_messages,
        &config.tools,
        64_000,
        CompactionSettings::default(),
        Some(anchor),
    );
    assert_eq!(report.anchored_input_tokens, Some(1_200));
    assert!(report.estimated_tokens > 1_200);
    assert!(!report.should_compact);
    Ok(())
}
