//! The Anthropic messages of a turn whose history ends in a tool call, its result, and a task-state
//! signal. The expected messages are the original Mastra provider body for that turn, recorded
//! through the fake provider (Anthropic request 2 of the task-state oracle).

use factory_turn::state_signal::StateSignal;
use factory_turn::turn_messages::{Message, Part, Role, ToolOutput};
use mastra_harness::messages::UserTurn;
use mastra_harness::request::{anthropic, turn_body};

/// The agent instructions the recorded oracles send as the system prompt.
const RECORDED_INSTRUCTIONS: &str = "Be helpful";
use serde_json::{Value, json};
use std::collections::BTreeMap;

const RECORDED: &str = include_str!("fixtures/anthropic-task-state-messages.json");

fn history() -> Vec<Message> {
    let call_id = "toolu_7c901a76b6631c73ca4e";
    let input = json!({"tasks": [
        {"activeForm": "Writing tests", "content": "Write tests", "id": "task_a", "status": "in_progress"},
        {"activeForm": "Shipping", "content": "Ship", "id": "task_b", "status": "pending"},
    ]});
    let output = json!({
        "content": "Tasks updated: [0/2 completed]\nCurrently: Writing tests (task_a)\nTask IDs:\n- task_a: Write tests (in_progress)\n- task_b: Ship (pending)",
        "isError": false,
        "tasks": [
            {"activeForm": "Writing tests", "content": "Write tests", "id": "task_a", "status": "in_progress"},
            {"activeForm": "Shipping", "content": "Ship", "id": "task_b", "status": "pending"},
        ],
    });
    let attributes = BTreeMap::from([("count".to_owned(), "2".to_owned())]);
    vec![
        Message {
            role: Role::Assistant,
            parts: vec![Part::ToolCall {
                id: call_id.to_owned(),
                name: "task_write".to_owned(),
                input: input.clone(),
            }],
        },
        Message {
            role: Role::Tool,
            parts: vec![Part::ToolResult {
                id: call_id.to_owned(),
                name: "task_write".to_owned(),
                input,
                output: ToolOutput::Json(output),
            }],
        },
        Message {
            role: Role::User,
            parts: vec![Part::Signal {
                state_id: "tasks".to_owned(),
                record: json!({}),
                signal: StateSignal {
                    tag_name: "current-task-list".to_owned(),
                    attributes,
                    contents: "\n  ▸ [in_progress] {id: task_a} Write tests\n  ○ [pending] {id: task_b} Ship\n".to_owned(),
                },
            }],
        },
    ]
}

#[test]
fn tool_result_and_signal_share_one_user_message_as_recorded() {
    let recorded: Value = serde_json::from_str(RECORDED).expect("recorded messages");
    let prompt = recorded[0]["content"][0]["text"]
        .as_str()
        .expect("recorded user text");
    let body = turn_body(
        &anthropic(),
        RECORDED_INSTRUCTIONS,
        &UserTurn::text(prompt),
        &history(),
    )
    .expect("turn body");
    assert_eq!(body["messages"], recorded);
}
