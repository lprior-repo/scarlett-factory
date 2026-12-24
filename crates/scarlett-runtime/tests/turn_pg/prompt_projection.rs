use scarlett_runtime::turn::thread_history::ThreadHistory;
use scarlett_runtime::turn_pg::history::{
    OwnedThreadHistory, project_prompt_rows, project_prompt_rows_stable,
};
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

    // One byte under the final serialized newest exchange yields an empty chat,
    // never a projection that starts on assistant or tool messages.
    let newest = project_prompt_rows(&rows[2..], usize::MAX).expect("newest exchange projects");
    let tight = chat_bytes(&newest) - 1;
    let chat = project_prompt_rows(&rows, tight).expect("tight budget projects");
    assert!(chat.is_empty(), "no fitting whole exchange means no chat");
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

fn chat_bytes(chat: &[Value]) -> usize {
    serde_json::to_string(chat).expect("chat serializes").len()
}

fn escaping_args(repetitions: usize) -> Value {
    // Quotes, backslashes, and newlines expand again when the projected chat
    // serializes the JSON-encoded `arguments` and tool-result content strings.
    let text = "\"\\\n".repeat(repetitions);
    json!({"cmd": text})
}

#[test]
fn serialized_chat_budget_accounts_for_escaping() {
    // Both exchanges fit the row-priced budget, but the projected chat
    // inflates each tool call because `arguments` are escaped JSON strings.
    // The final serialized chat must fit the budget, so the older exchange is
    // dropped whole.
    let mut rows = vec![
        signal_row("u0", "old question", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a0",
            vec![invocation(
                "result",
                "OLD",
                "shell",
                Some(escaping_args(100)),
            )],
            "2026-12-09T00:00:01.000Z",
        ),
        signal_row("u1", "new question", "2026-12-09T00:00:02.000Z"),
        assistant_row(
            "a1",
            vec![invocation("result", "NEW", "shell", Some(json!("ok")))],
            "2026-12-09T00:00:03.000Z",
        ),
    ];
    for assistant_index in [1, 3] {
        let invocation = &mut rows[assistant_index]["content"]["parts"][0]["toolInvocation"];
        invocation["args"] = escaping_args(100);
        invocation["result"] = escaping_args(100);
    }
    let row_priced: usize = rows.iter().map(row_bytes).sum();
    let unbounded = project_prompt_rows(&rows, usize::MAX).expect("both exchanges project");
    assert_eq!(unbounded.len(), 6, "two full exchanges");
    assert!(
        chat_bytes(&unbounded) > row_priced,
        "the projection must serialize larger than the raw rows for this input"
    );

    let chat = project_prompt_rows(&rows, row_priced).expect("budget projects");
    assert!(
        chat_bytes(&chat) <= row_priced,
        "final serialized chat {} exceeds budget {}",
        chat_bytes(&chat),
        row_priced
    );
    assert_eq!(chat[0]["content"], json!("new question"));
    assert!(chat.iter().all(|m| m["content"] != json!("old question")));
    assert_eq!(chat[1]["tool_calls"][0]["id"], json!("NEW"));
    assert_paired(&chat);
}

#[test]
fn newest_exchange_over_serialized_budget_projects_empty() {
    // The raw row fits the budget, but its serialized chat — escaping and the
    // synthesized tool result included — does not. The projection must emit
    // nothing rather than start mid-exchange, and never lose stored rows.
    let mut rows = vec![
        signal_row("u1", "only question", "2026-12-09T00:00:00.000Z"),
        assistant_row(
            "a1",
            vec![invocation("call", "X", "shell", None)],
            "2026-12-09T00:00:01.000Z",
        ),
    ];
    // args with escaping: the raw row is small, the projected chat is larger.
    rows[1]["content"]["parts"][0]["toolInvocation"]["args"] = escaping_args(400);
    let raw_rows = rows.iter().map(row_bytes).sum::<usize>();
    let unbounded = project_prompt_rows(&rows, usize::MAX).expect("unbounded projects");
    let chat_size = chat_bytes(&unbounded);
    assert!(
        chat_size > raw_rows,
        "escaping must inflate the projection for this input"
    );

    let between = raw_rows + (chat_size - raw_rows) / 2;
    let history = OwnedThreadHistory::from_rows(rows.clone());
    let chat = project_prompt_rows(history.rows(), between).expect("between budgets projects");
    assert!(chat.is_empty(), "no fitting whole exchange means no chat");
    assert_eq!(
        history
            .stored_rows()
            .expect("stored transcript remains available"),
        rows,
        "budgeting the chat must not truncate the durable transcript"
    );
    assert_eq!(
        project_prompt_rows(&rows, chat_size).expect("exact budget projects"),
        unbounded,
        "the exact serialized size fits"
    );
    assert_eq!(
        project_prompt_rows(&rows, chat_size - 1).expect("one under projects"),
        Vec::<Value>::new(),
        "one byte under drops the whole exchange"
    );
}

#[test]
fn stable_projection_holds_leading_anchor_byte_identical_across_five_plus_turns() {
    let mut rows = Vec::new();
    for turn in 0..24 {
        rows.push(signal_row(
            &format!("u{turn:02}"),
            &format!("question-{turn:02}-{}", "q".repeat(90)),
            &format!("2026-12-09T00:00:{turn:02}.000Z"),
        ));
        rows.push(assistant_row(
            &format!("a{turn:02}"),
            vec![text_part(&format!("answer-{turn:02}-{}", "r".repeat(90)))],
            &format!("2026-12-09T00:00:{turn:02}.500Z"),
        ));
    }

    let budget = 2_600;
    let mut snapshots: Vec<Vec<Value>> = Vec::new();
    let mut first_drop = None;
    for exchanges in 1..=24 {
        let chat = project_prompt_rows_stable(&rows[..exchanges * 2], budget)
            .expect("stable projection succeeds");
        assert!(chat_bytes(&chat) <= budget);
        assert_paired(&chat);
        if first_drop.is_none()
            && chat[0]["content"]
                .as_str()
                .is_some_and(|c| !c.starts_with("question-00-"))
        {
            first_drop = Some(exchanges - 1);
        }
        snapshots.push(chat);
    }

    let drop_idx = first_drop.expect("budget must trigger chunk eviction");
    let anchor = serde_json::to_vec(&snapshots[drop_idx][0]).expect("anchor serializes");
    for offset in 0..5 {
        let chat = &snapshots[drop_idx + offset];
        assert_eq!(
            serde_json::to_vec(&chat[0]).expect("head serializes"),
            anchor,
            "messages[0] must remain byte-identical at turn offset {offset}"
        );
        if offset > 0 {
            let prev = &snapshots[drop_idx + offset - 1];
            assert_eq!(
                &chat[..prev.len()],
                prev.as_slice(),
                "prefix must be strictly append-only across consecutive turns"
            );
        }
    }
}

#[test]
fn stable_projection_never_drops_final_exchange_when_it_alone_fits() {
    let rows = vec![
        signal_row("u0", &"a".repeat(200), "2026-12-09T00:00:00.000Z"),
        assistant_row("a0", vec![text_part("ok")], "2026-12-09T00:00:01.000Z"),
        signal_row("u1", &"b".repeat(700), "2026-12-09T00:00:02.000Z"),
        assistant_row("a1", vec![text_part("final")], "2026-12-09T00:00:03.000Z"),
    ];
    let final_only = project_prompt_rows_stable(&rows[2..], usize::MAX).expect("final projects");
    let budget = chat_bytes(&final_only) + 100;
    let both = project_prompt_rows_stable(&rows, usize::MAX).expect("both project");
    assert!(chat_bytes(&both) > budget);

    let chat = project_prompt_rows_stable(&rows, budget).expect("stable projection fits final");
    assert_eq!(chat, final_only);
}
