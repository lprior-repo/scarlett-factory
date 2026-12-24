use super::*;
use dioxus::core::{AttributeValue, Mutation};
use serde_json::json;

#[test]
fn channel_session_override_wins_and_blank_override_falls_back() {
    assert_eq!(
        transcript_session(Some("channel"), Some("session-1"), "thread-1"),
        "session-1"
    );
    assert_eq!(
        transcript_session(Some("channel"), Some(" "), "thread-1"),
        "channel"
    );
    assert_eq!(transcript_session(None, None, "thread-1"), "thread-1");
}

#[test]
fn only_user_signals_have_the_user_label() {
    let signal = |kind: &str| {
        serde_json::from_value::<Message>(json!({
        "id": "message",
        "role": "signal",
        "content": {"parts": [{"type": "text", "text": "text"}], "metadata": {"signal": {"type": kind}}},
    })).unwrap()
    };
    assert_eq!(role_label(&signal("user")), "You");
    assert_eq!(role_label(&signal("system")), "signal");
}

#[test]
fn state_signals_become_labelled_rows_and_internal_signals_stay_hidden() {
    let row = |signal: Value| {
        signal_row(&serde_json::from_value::<Message>(json!({
            "id": "message",
            "role": "signal",
            "content": {"parts": [{"type": "text", "text": "text"}], "metadata": {"signal": signal}},
        })).unwrap())
    };
    let shown = |label: &str| Some(SignalRow::Shown(label.to_owned()));
    let state = |id: &str, mode: &str| json!({"type": "state", "tagName": id, "metadata": {"state": {"id": id, "mode": mode}}});
    assert_eq!(
        row(state("factory-phase", "snapshot")),
        shown("Factory phase · snapshot")
    );
    assert_eq!(
        row(state("factory-work-item", "delta")),
        shown("Factory work item · delta")
    );
    assert_eq!(row(state("tasks", "snapshot")), Some(SignalRow::Hidden));
    assert_eq!(row(state("goal", "delta")), Some(SignalRow::Hidden));
    assert_eq!(
        row(json!({"type": "reactive", "tagName": "build-status"})),
        shown("Build status")
    );
    assert_eq!(
        row(json!({"type": "reactive", "tagName": "github-subscribe-pr"})),
        Some(SignalRow::Hidden)
    );
    assert_eq!(
        row(
            json!({"type": "reactive", "tagName": "system-reminder", "attributes": {"type": "dynamic-agents-md", "path": "docs/AGENTS.md"}})
        ),
        shown("Project instructions · docs/AGENTS.md"),
    );
    assert_eq!(
        row(
            json!({"type": "reactive", "tagName": "system-reminder", "attributes": {"type": "temporal-gap"}})
        ),
        Some(SignalRow::Hidden)
    );
    assert_eq!(row(json!({"type": "user"})), None);
}

#[test]
fn a_stored_failure_names_its_cause_instead_of_blaming_the_model() {
    let text = |part: Value| {
        let part: Part = serde_json::from_value(part).unwrap();
        match part_view(&part) {
            Some(PartView::Error(text)) => text,
            other => panic!("unexpected view {other:?}"),
        }
    };
    let provider = text(json!({"type": "error", "error": {"name": "ProviderStreamError"}}));
    assert!(provider.contains("model provider"));
    assert_eq!(text(json!({"type": "error"})), provider);
    assert!(
        text(json!({"type": "error", "error": {"name": "ToolRunError"}})).contains("tool failed")
    );
}

#[test]
fn a_refresh_drops_saved_and_settled_live_messages_but_keeps_the_new_turn() {
    let live = |id: &str, settled| approvals::LiveMessage {
        id: id.to_owned(),
        text: "partial text".to_owned(),
        settled,
        user: false,
    };
    let mut messages = vec![
        live("saved", false),
        live("phantom", true),
        live("new", false),
    ];
    reconcile_live(&mut messages, &page(&["saved"], false));
    assert_eq!(messages, [live("new", false)]);
}

fn page(ids: &[&str], has_more: bool) -> MessagesResponse {
    MessagesResponse {
        messages: ids
            .iter()
            .map(|id| Message {
                id: (*id).into(),
                role: "assistant".into(),
                content: Content::default(),
            })
            .collect(),
        has_more: Some(has_more),
    }
}

#[test]
fn reconnect_preserves_requested_depth_and_replaces_offsets_from_one_snapshot() {
    let mut before = Feed::snapshot(page(&["newer", "new", "older", "old"], true), 2);
    assert_eq!(before.begin_refresh(false), Some(2));
    let after = Feed::snapshot(page(&["fresh", "newer", "new", "older", "old"], true), 2);
    assert_eq!(
        after
            .messages
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["old", "older", "new", "newer", "fresh"]
    );
    assert_eq!(after.next_page, Some(2));
}

#[test]
fn a_full_refresh_window_cannot_displace_the_oldest_loaded_message() {
    let before = Feed::snapshot(page(&["newer", "new", "older", "old"], true), 2);
    assert!(!covers_loaded_history(
        &page(&["fresh", "newer", "new", "older"], true),
        &before.messages
    ));
    assert!(!covers_loaded_history(
        &page(&["newer", "new", "old"], true),
        &before.messages
    ));
    assert!(covers_loaded_history(
        &page(&["fresh", "newer", "new", "older", "old"], true),
        &before.messages
    ));
    assert!(covers_loaded_history(
        &page(&["newer"], false),
        &before.messages
    ));
}

#[test]
fn multiple_refreshes_keep_an_in_flight_older_page_in_the_requested_snapshot() {
    let mut before = Feed::snapshot(page(&["first"], true), 1);
    assert_eq!(before.begin_refresh(true), Some(2));
    assert_eq!(before.begin_refresh(true), None);
    assert_eq!(before.begin_refresh(false), Some(2));
    assert_eq!(before.begin_refresh(false), Some(2));
}

#[test]
fn persisted_task_failures_are_visible_alongside_successful_results_and_the_reply() {
    fn transcript() -> Element {
        let response = serde_json::from_value(json!({"messages":[
            {"id":"reply","role":"assistant","content":{"format":2,"parts":[
                {"type":"text","text":"I could check the tasks after retrying."}
            ]}},
            {"id":"tools","role":"assistant","content":{"format":2,"parts":[
                {"type":"tool-invocation","toolInvocation":{
                    "toolCallId":"failed-check","toolName":"task_check","state":"result",
                    "args":{},"errorText":"Failed to check tasks: database unavailable"
                }},
                {"type":"tool-invocation","toolInvocation":{
                    "toolCallId":"failed-write","toolName":"task_write","state":"output-error",
                    "args":{},"errorText":"Tool input validation failed for task_write"
                }},
                {"type":"tool-invocation","toolInvocation":{
                    "toolCallId":"retried-check","toolName":"task_check","state":"result",
                    "args":{},"result":{"tasks":[]}
                }}
            ]}}
        ]}))
        .expect("controller thread messages response");
        transcript_body(
            &Feed::snapshot(response, 1),
            EventHandler::new(|()| {}),
            false,
        )
    }

    let edits = VirtualDom::new(transcript).rebuild_to_vec().edits;
    let text: Vec<_> = edits
        .iter()
        .filter_map(|edit| match edit {
            Mutation::CreateTextNode { value, .. } | Mutation::SetText { value, .. } => {
                Some(value.as_str())
            }
            _ => None,
        })
        .collect();
    assert!(text.contains(&"Tool task_check · output-error"));
    assert!(text.contains(&"Failed to check tasks: database unavailable"));
    assert!(text.contains(&"Tool task_write · output-error"));
    assert!(text.contains(&"Tool input validation failed for task_write"));
    assert_eq!(
        text.iter()
            .filter(|&&label| label == "Tool task_check · result")
            .count(),
        1,
        "only the retry should be labeled as a successful result"
    );
    assert!(text.iter().any(|text| {
        serde_json::from_str::<Value>(text).is_ok_and(|result| result == json!({"tasks": []}))
    }));
    assert!(text.contains(&"I could check the tasks after retrying."));
    assert_eq!(
        edits
            .iter()
            .filter(|edit| matches!(
                edit,
                Mutation::SetAttribute {
                    name: "open",
                    value: AttributeValue::Bool(true),
                    ..
                }
            ))
            .count(),
        2,
        "failed tools should be expanded without expanding the successful retry"
    );
}

#[test]
fn banner_stays_until_the_exact_persisted_assistant_error_is_visible()
-> Result<(), serde_json::Error> {
    let old_failure =
        json!({"id":"old-error","role":"assistant","content":{"parts":[{"type":"error"}]}});
    let new_failure =
        json!({"id":"new-error","role":"assistant","content":{"parts":[{"type":"error"}]}});
    let held = approvals::TurnFailure::Saved("new-error".to_owned());
    let before = Feed::snapshot(
        serde_json::from_value(json!({"messages":[old_failure.clone()]}))?,
        1,
    );
    assert!(show_turn_failure(Some(&held), Some(&before)));
    let after = Feed::snapshot(
        serde_json::from_value(json!({"messages":[new_failure, old_failure]}))?,
        1,
    );
    assert!(!show_turn_failure(Some(&held), Some(&after)));
    assert!(show_turn_failure(
        Some(&approvals::TurnFailure::Unsaved),
        Some(&after)
    ));
    Ok(())
}
