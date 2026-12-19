use scarlett_runtime::turn::thread_history::ThreadHistory;
use scarlett_runtime::turn_pg::history::{OwnedThreadHistory, project_prompt_rows};
use serde_json::{Value, json};

const THREAD: &str = "prompt-projection-thread";
const RESOURCE: &str = "local";
const INTERRUPTED: &str = "Tool call was interrupted before its result was stored";

fn signal_row(id: &str, text: &str, created: &str) -> Value {
    json!({
        "id": id,
        "role": "signal",
        "type": "user",
        "createdAt": created,
        "threadId": THREAD,
        "resourceId": RESOURCE,
        "content": {"format": 2, "parts": [{"type": "text", "text": text, "createdAt": created}]},
    })
}

fn assistant_row(id: &str, parts: Vec<Value>, created: &str) -> Value {
    json!({
        "id": id,
        "role": "assistant",
        "type": "v2",
        "createdAt": created,
        "threadId": THREAD,
        "resourceId": RESOURCE,
        "content": {"format": 2, "parts": parts},
    })
}

fn text_part(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

fn invocation(state: &str, call_id: &str, name: &str, result: Option<Value>) -> Value {
    let mut invocation = json!({
        "state": state,
        "toolCallId": call_id,
        "toolName": name,
        "args": {"q": "rows"},
    });
    if let Some(result) = result {
        invocation["result"] = result;
    }
    json!({"type": "tool-invocation", "toolInvocation": invocation})
}

fn row_bytes(row: &Value) -> usize {
    serde_json::to_string(row).expect("row serializes").len()
}

fn tool_messages(chat: &[Value]) -> Vec<&Value> {
    chat.iter()
        .filter(|message| message["role"] == json!("tool"))
        .collect()
}

fn assert_paired(chat: &[Value]) {
    // Every tool result must follow an assistant message declaring its call,
    // and every declared call must receive a result.
    let mut open: Vec<(usize, String)> = Vec::new();
    for (index, message) in chat.iter().enumerate() {
        match message["role"].as_str() {
            Some("assistant") => {
                if let Some(calls) = message["tool_calls"].as_array() {
                    for call in calls {
                        open.push((index, call["id"].as_str().unwrap().to_owned()));
                    }
                }
            }
            Some("tool") => {
                let id = message["tool_call_id"]
                    .as_str()
                    .expect("tool result has id");
                let position = open
                    .iter()
                    .position(|(_, open_id)| open_id == id)
                    .unwrap_or_else(|| panic!("tool result {id} has no matching call"));
                assert!(
                    open[position].0 < index,
                    "tool result {id} precedes its call"
                );
                open.remove(position);
            }
            _ => {}
        }
    }
    assert!(open.is_empty(), "calls without results remain: {open:?}");
}

#[test]
fn pending_tool_states_project_complete_exchanges() {
    for state in [
        "call",
        "partial-call",
        "approval-requested",
        "approval-responded",
    ] {
        let rows = vec![
            signal_row("u1", "go", "2026-12-09T00:00:00.000Z"),
            assistant_row(
                "a1",
                vec![text_part("working"), invocation(state, "X", "search", None)],
                "2026-12-09T00:00:01.000Z",
            ),
        ];
        let chat = project_prompt_rows(&rows, usize::MAX).expect("pending state projects");
        assert_eq!(chat.len(), 3, "state {state}: user, assistant, tool");
        assert_eq!(chat[0]["role"], json!("user"));
        assert_eq!(chat[0]["content"], json!("go"));
        assert_eq!(chat[1]["role"], json!("assistant"));
        assert_eq!(chat[1]["tool_calls"][0]["id"], json!("X"));
        assert_eq!(chat[2]["role"], json!("tool"));
        assert_eq!(chat[2]["tool_call_id"], json!("X"));
        assert_eq!(chat[2]["content"], json!(INTERRUPTED));
        assert_paired(&chat);
    }
}

#[test]
fn failed_tool_states_project_as_denials_with_reasons() {
    let with_reason = vec![
        signal_row("u1", "go", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a1",
            vec![invocation("output-error", "X", "shell", None)],
            "2026-12-09T00:00:01.000Z",
        ),
    ];
    let mut failed = with_reason.clone();
    failed[1]["content"]["parts"][0]["error"] = json!("disk on fire");
    let chat = project_prompt_rows(&failed, usize::MAX).expect("error projects");
    assert_eq!(chat[1]["role"], json!("assistant"));
    assert_eq!(chat[2]["content"], json!("disk on fire"));
    assert_paired(&chat);

    let bare = vec![
        signal_row("u1", "go", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a1",
            vec![invocation("output-error", "X", "shell", None)],
            "2026-12-09T00:00:01.000Z",
        ),
    ];
    let chat = project_prompt_rows(&bare, usize::MAX).expect("bare error projects");
    assert_eq!(chat[2]["content"], json!("Tool execution failed"));
    assert_paired(&chat);

    // An existing denial reason survives untouched.
    let mut denied = vec![
        signal_row("u1", "go", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a1",
            vec![invocation("output-denied", "X", "shell", None)],
            "2026-12-09T00:00:01.000Z",
        ),
    ];
    denied[1]["content"]["parts"][0]["toolInvocation"]["approval"] =
        json!({"approved": false, "reason": "user said no"});
    let chat = project_prompt_rows(&denied, usize::MAX).expect("denial projects");
    assert_eq!(chat[2]["content"], json!("user said no"));
    assert_paired(&chat);
}

#[test]
fn byte_budget_keeps_only_newest_whole_exchanges() {
    let big_result = "x".repeat(100_000);
    let rows = vec![
        signal_row("u0", "old question", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a0",
            vec![invocation(
                "result",
                "OLD",
                "search",
                Some(json!(big_result)),
            )],
            "2026-12-09T00:00:01.000Z",
        ),
        signal_row("u1", "new question", "2026-12-09T00:00:02.000Z"),
        assistant_row(
            "a1",
            vec![invocation("result", "NEW", "search", Some(json!("small")))],
            "2026-12-09T00:00:03.000Z",
        ),
    ];
    let budget = row_bytes(&rows[2]) + row_bytes(&rows[3]) + 64;
    let chat = project_prompt_rows(&rows, budget).expect("budget projects");
    assert_eq!(chat[0]["role"], json!("user"));
    assert_eq!(chat[0]["content"], json!("new question"));
    assert!(
        chat.iter()
            .all(|message| message["content"] != json!("old question")),
        "the older exchange must be dropped whole"
    );
    assert_eq!(chat[1]["tool_calls"][0]["id"], json!("NEW"));
    assert_eq!(chat[2]["tool_call_id"], json!("NEW"));
    assert_paired(&chat);

    // A budget too small for the newest user row yields an empty chat, never
    // a projection that starts on assistant or tool messages.
    let tight = row_bytes(&rows[3]) - 1;
    let chat = project_prompt_rows(&rows, tight).expect("tight budget projects");
    assert!(chat.is_empty(), "no fitting user row means no chat");
}

#[test]
fn window_cut_mid_exchange_starts_at_the_next_user_turn() {
    // Simulates the bounded load window opening on an assistant row: the
    // leading exchange's tool messages must not leak into the projection.
    let rows = vec![
        assistant_row(
            "a0",
            vec![invocation(
                "result",
                "ORPHAN",
                "search",
                Some(json!("stale")),
            )],
            "2026-12-09T00:00:00.000Z",
        ),
        signal_row("u1", "fresh", "2026-12-09T00:00:01.000Z"),
        assistant_row(
            "a1",
            vec![invocation("result", "FRESH", "search", Some(json!("ok")))],
            "2026-12-09T00:00:02.000Z",
        ),
    ];
    let chat = project_prompt_rows(&rows, usize::MAX).expect("cut window projects");
    assert_eq!(chat[0]["role"], json!("user"));
    assert_eq!(chat[0]["content"], json!("fresh"));
    assert_eq!(tool_messages(&chat).len(), 1);
    assert_eq!(chat[1]["tool_calls"][0]["id"], json!("FRESH"));
    assert_eq!(chat[2]["tool_call_id"], json!("FRESH"));
    assert_paired(&chat);
}

#[test]
fn duplicate_call_ids_keep_exactly_one_tool_result() {
    let rows = vec![
        signal_row("u1", "go", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a1",
            vec![
                invocation("result", "DUP", "search", Some(json!("first"))),
                invocation("result", "DUP", "search", Some(json!("second"))),
            ],
            "2026-12-09T00:00:01.000Z",
        ),
    ];
    let chat = project_prompt_rows(&rows, usize::MAX).expect("duplicate projects");
    assert_eq!(chat[1]["tool_calls"].as_array().unwrap().len(), 1);
    let tools = tool_messages(&chat);
    assert_eq!(tools.len(), 1, "the second result is orphaned and dropped");
    assert_eq!(tools[0]["tool_call_id"], json!("DUP"));
    assert_eq!(tools[0]["content"], json!("\"first\""));
    assert_paired(&chat);
}

#[test]
fn unportable_row_shapes_never_brick_the_projection() {
    let mut stray_tool_row = signal_row("t0", "stray", "2026-12-08T23:59:59.000Z");
    stray_tool_row["role"] = json!("tool");

    let mut odd_signal = signal_row("u1", "hi", "2026-12-09T00:00:00.000Z");
    odd_signal["type"] = json!("data-user-message");
    odd_signal["content"]["parts"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "type": "data-user-message",
            "data": {"contents": "hi"},
        }));

    let mut parts_without_content = signal_row("u2", "dropped", "2026-12-09T00:00:00.500Z");
    parts_without_content["content"]
        .as_object_mut()
        .unwrap()
        .remove("parts");

    let assistant = assistant_row(
        "a1",
        vec![
            json!({"type": "file", "data": "payload"}),
            json!({"type": "tool-invocation", "toolInvocation": {
                "state": "call", "toolCallId": "NONAME", "args": {},
            }}),
            text_part("ok"),
            invocation("partial-call", "W", "search", None),
        ],
        "2026-12-09T00:00:01.000Z",
    );

    let rows = vec![stray_tool_row, odd_signal, parts_without_content, assistant];
    let chat = project_prompt_rows(&rows, usize::MAX).expect("odd shapes project");
    assert_eq!(chat[0]["role"], json!("user"));
    assert_eq!(chat[0]["content"], json!("hi"));
    assert_eq!(chat[1]["role"], json!("assistant"));
    assert_eq!(chat[1]["content"], json!("ok"));
    assert_eq!(chat[1]["tool_calls"][0]["id"], json!("W"));
    assert_eq!(chat[2]["content"], json!(INTERRUPTED));
    assert_paired(&chat);
}

#[test]
fn projection_preserves_the_durable_transcript() {
    let rows = vec![
        signal_row("u1", "go", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a1",
            vec![
                text_part("working"),
                invocation("call", "X", "search", None),
                invocation("result", "Y", "fetch", Some(json!("done"))),
            ],
            "2026-12-09T00:00:01.000Z",
        ),
    ];
    let history = OwnedThreadHistory::from_rows(rows.clone());
    assert_eq!(history.stored_rows().expect("stored rows"), rows);
    assert_eq!(history.rows(), rows.as_slice());
    let chat = history.prompt_messages().expect("prompt projects");
    assert_eq!(chat[0]["content"], json!("go"));
    assert_eq!(chat[1]["tool_calls"][0]["id"], json!("X"));
    assert_eq!(chat[2]["content"], json!(INTERRUPTED));
    assert_eq!(chat[3]["role"], json!("tool"));
    assert_eq!(chat[3]["tool_call_id"], json!("Y"));
    assert_eq!(chat[3]["content"], json!("\"done\""));
    assert_paired(&chat);
    // Projection is a pure read: the durable rows are untouched.
    assert_eq!(history.stored_rows().expect("stored rows again"), rows);
}

#[test]
fn empty_rows_project_an_empty_chat() {
    let chat = project_prompt_rows(&[], usize::MAX).expect("empty projects");
    assert!(chat.is_empty());
}
