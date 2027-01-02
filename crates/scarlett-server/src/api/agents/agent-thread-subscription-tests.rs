use std::collections::HashSet;

use serde_json::{Value, json};

use super::replay::{HistoryFilter, pending_approvals, skip_approval, take_stamp};
use super::{HistoryPage, Input};

fn push(
    filter: &mut HistoryFilter,
    event: Value,
    stamp: Option<i64>,
    boundary_ms: i64,
    history: &HashSet<String>,
    output: &mut String,
) {
    filter.push(event, stamp, boundary_ms, "t1", history, output);
}

fn saved_finish(ids: &[&str]) -> Value {
    json!({
        "type":"finish",
        "runId":"r1",
        "from":"AGENT",
        "payload":{"response":{"uiMessages":ids.iter().map(|id| json!({
            "id":id,
            "role":"assistant",
            "metadata":{"threadId":"t1"},
        })).collect::<Vec<_>>()}},
    })
}

fn types(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|event| event.get("type").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[test]
fn history_replay_drops_a_run_whose_saved_output_is_in_history() {
    let history = HashSet::from(["m1".to_owned()]);
    let mut filter = HistoryFilter::default();
    let mut output = String::new();
    push(
        &mut filter,
        json!({"type":"text-delta","payload":{"id":"text","delta":"saved"}}),
        Some(900),
        1_000,
        &history,
        &mut output,
    );
    push(
        &mut filter,
        json!({"type":"tool-call","payload":{"toolCallId":"c1"}}),
        Some(910),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(output, "");
    push(
        &mut filter,
        saved_finish(&["m1"]),
        Some(920),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(output, "");
    filter.settle(&mut output);
    assert_eq!(output, "");
}

#[test]
fn history_replay_sends_a_newer_tool_round_after_a_save() {
    let history = HashSet::from(["m1".to_owned()]);
    let mut filter = HistoryFilter::default();
    let mut output = String::new();
    push(
        &mut filter,
        saved_finish(&["m1"]),
        Some(900),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(output, "");
    push(
        &mut filter,
        json!({"type":"tool-call-approval","payload":{"toolCallId":"c2"}}),
        Some(950),
        1_000,
        &history,
        &mut output,
    );
    push(
        &mut filter,
        json!({"type":"tool-result","payload":{"toolCallId":"c2"}}),
        Some(1_100),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(types(&output), ["tool-call-approval", "tool-result"]);
}

#[test]
fn history_replay_sends_an_event_journaled_at_the_boundary_millisecond() {
    let history = HashSet::from(["m1".to_owned()]);
    let mut filter = HistoryFilter::default();
    let mut output = String::new();
    push(
        &mut filter,
        json!({"type":"text-delta","payload":{"id":"text","delta":"equal"}}),
        Some(1_000),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(types(&output), ["text-delta"]);
}

#[test]
fn history_replay_sends_old_journal_rows_without_a_stamp() {
    let history = HashSet::from(["m1".to_owned()]);
    let mut filter = HistoryFilter::default();
    let mut output = String::new();
    push(
        &mut filter,
        json!({"type":"text-delta","payload":{"id":"text","delta":"legacy"}}),
        None,
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(types(&output), ["text-delta"]);
    filter.settle(&mut output);
    assert_eq!(types(&output), ["text-delta"]);
}

#[test]
fn history_replay_keeps_output_that_was_never_saved() {
    let history = HashSet::from(["m1".to_owned()]);
    let mut filter = HistoryFilter::default();
    let mut output = String::new();
    push(
        &mut filter,
        json!({"type":"text-delta","payload":{"id":"text","delta":"read only"}}),
        Some(900),
        1_000,
        &history,
        &mut output,
    );
    push(
        &mut filter,
        saved_finish(&["other"]),
        Some(910),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(types(&output), ["text-delta", "finish"]);
    filter.settle(&mut output);
    assert_eq!(types(&output), ["text-delta", "finish"]);
}

#[test]
fn history_replay_flushes_a_paused_run_that_has_no_finish_event() {
    let history = HashSet::new();
    let mut filter = HistoryFilter::default();
    let mut output = String::new();
    push(
        &mut filter,
        json!({"type":"text-delta","payload":{"id":"text","delta":"partial"}}),
        Some(900),
        1_000,
        &history,
        &mut output,
    );
    assert_eq!(output, "");
    filter.settle(&mut output);
    assert_eq!(types(&output), ["text-delta"]);
}

#[test]
fn replay_strips_the_journal_stamp_from_client_events() {
    let mut event = json!({"type":"text-delta","journaledAt":42,"payload":{"delta":"x"}});
    assert_eq!(take_stamp(&mut event), Some(42));
    assert!(event.get("journaledAt").is_none());
    assert_eq!(event["payload"]["delta"], "x");
    let mut legacy = json!({"type":"text-delta","payload":{}});
    assert_eq!(take_stamp(&mut legacy), None);
}

#[test]
fn pending_approvals_exclude_answered_and_optional_calls() {
    let snapshot = json!({
        "status":"suspended",
        "calls":[
            {"toolCallId":"c1","requiresApproval":true,"approved":true},
            {"toolCallId":"c2","requiresApproval":true,"approved":null},
            {"toolCallId":"c3","requiresApproval":false,"approved":null},
        ],
    });
    assert_eq!(
        pending_approvals(&snapshot),
        HashSet::from(["c2".to_owned()])
    );
}

#[test]
fn pending_approvals_include_the_rollback_call_of_a_resuming_run() {
    let snapshot = json!({
        "status":"resuming",
        "rollbackCall":{"toolCallId":"c9","requiresApproval":true,"approved":null},
        "calls":[{"toolCallId":"c9","requiresApproval":true,"approved":null}],
    });
    assert_eq!(
        pending_approvals(&snapshot),
        HashSet::from(["c9".to_owned()])
    );
}

#[test]
fn answered_then_resumed_run_only_replays_the_pending_approval() {
    let pending = HashSet::from(["c2".to_owned()]);
    let answered =
        json!({"type":"tool-call-approval","payload":{"toolCallId":"c1","requiresApproval":true}});
    let current =
        json!({"type":"tool-call-approval","payload":{"toolCallId":"c2","requiresApproval":true}});
    let stale_suspended = json!({"type":"tool-call-suspended","payload":{"toolCallId":"c1"}});
    let answered_call =
        json!({"type":"tool-call","payload":{"toolCallId":"c1","requiresApproval":true}});
    let ordinary_call =
        json!({"type":"tool-call","payload":{"toolCallId":"c1","requiresApproval":false}});
    assert!(skip_approval(&answered, &pending));
    assert!(skip_approval(&stale_suspended, &pending));
    assert!(skip_approval(&answered_call, &pending));
    assert!(!skip_approval(&current, &pending));
    assert!(!skip_approval(&ordinary_call, &pending));
}

#[test]
fn subscribe_input_defaults_to_live_only() {
    let input = Input::parse(&json!({"threadId":"t1"})).expect("valid subscribe input");
    assert_eq!(input.thread_id, "t1");
    assert_eq!(input.resource_id, None);
    assert_eq!(input.history, None);
    assert!(!input.with_run_status);
}

#[test]
fn subscribe_input_reads_history_options() {
    let input = Input::parse(&json!({
        "threadId":"t1",
        "resourceId":"r1",
        "withRunStatus":true,
        "withInitialHistory":{"perPage":5}
    }))
    .expect("valid subscribe input");
    assert_eq!(input.resource_id.as_deref(), Some("r1"));
    assert_eq!(input.history, Some(HistoryPage::Limit(5)));
    assert!(input.with_run_status);

    let all = Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":false}}))
        .expect("perPage false requests all history");
    assert_eq!(all.history, Some(HistoryPage::All));

    let default = Input::parse(&json!({"threadId":"t1","withInitialHistory":true}))
        .expect("boolean history uses the default page");
    assert_eq!(default.history, Some(HistoryPage::Default));
}

#[test]
fn subscribe_input_rejects_invalid_fields() {
    assert_eq!(Input::parse(&json!({})), Err("threadId"));
    assert_eq!(Input::parse(&json!({"threadId":""})), Err("threadId"));
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":0}})),
        Err("withInitialHistory.perPage")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":-2}})),
        Err("withInitialHistory.perPage")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withInitialHistory":{"perPage":"many"}})),
        Err("withInitialHistory.perPage")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","withRunStatus":"yes"})),
        Err("withRunStatus")
    );
    assert_eq!(
        Input::parse(&json!({"threadId":"t1","resourceId":7})),
        Err("resourceId")
    );
}

#[test]
fn message_ids_collects_only_string_ids() {
    let messages = vec![
        json!({"id":"m1"}),
        json!({"id":4}),
        json!({"role":"user"}),
        json!({"id":"m2"}),
    ];
    let ids = super::message_ids(&messages);
    assert_eq!(ids.len(), 2);
    assert!(ids.contains("m1"));
    assert!(ids.contains("m2"));
}
