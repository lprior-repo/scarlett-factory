use std::sync::Mutex;
use std::sync::atomic::AtomicBool;

use serde_json::{Value, json};

use super::super::context_tests::{
    ApproveAll, BigOutputTool, CaptureEvents, EmptyHistory, MemorySink, ScriptedProvider,
    StaticClock, StaticIds,
};
use super::super::{AsyncTurnDeps, TurnConfig, send_async_streaming};
use super::{CLEARED_TOOL_RESULT, DROPPED_HISTORY, SUMMARY_REQUEST};

/// The request size from which the router answers 400.
const ROUTER_LIMIT_BYTES: usize = 377_856;

/// A round calling the tool, reporting `prompt_tokens` for the request it answered.
fn tool_round(call: usize, prompt_tokens: u64) -> Vec<Value> {
    parallel_round(call..=call, prompt_tokens)
}

fn parallel_round(calls: std::ops::RangeInclusive<usize>, prompt_tokens: u64) -> Vec<Value> {
    let calls: Vec<Value> = calls
        .enumerate()
        .map(|(index, call)| json!({"index":index,"id":format!("c{call}"),"function":{"name":"read","arguments":format!("{{\"page\":{call}}}")}}))
        .collect();
    vec![
        json!({"choices":[{"delta":{"tool_calls":calls},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
        json!({"choices":[{"delta":{},"finish_reason":null}],"usage":{"prompt_tokens":prompt_tokens,"completion_tokens":10,"total_tokens":prompt_tokens + 10}}),
    ]
}

fn text_round(text: &str) -> Vec<Value> {
    vec![
        json!({"choices":[{"delta":{"content":text},"finish_reason":null}]}),
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
    ]
}

/// The requests of a turn whose tool returns about 12k tokens a call.
async fn requests(rounds: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    requests_for("fix the failing build", rounds).await
}

async fn requests_for(prompt: &str, rounds: Vec<Vec<Value>>) -> Vec<Vec<Value>> {
    let provider = ScriptedProvider {
        rounds,
        requests: Mutex::new(Vec::new()),
    };
    let mut ids = StaticIds(0);
    let clock = StaticClock;
    let mut tools = BigOutputTool {
        payload: json!({"status":"ok","stdout":"x".repeat(80_000)}),
    };
    let mut approval = ApproveAll;
    let history = EmptyHistory;
    let mut sink = MemorySink;
    let mut events = CaptureEvents(Vec::new());
    let config = TurnConfig {
        model: "test-model".to_owned(),
        provider: "test-provider".to_owned(),
        instructions: "system".to_owned(),
        logical_turn_id: "turn-1".to_owned(),
        thread_id: "thread-1".to_owned(),
        resource_id: "resource-1".to_owned(),
        tools: vec![
            json!({"type":"function","function":{"name":"read","description":"read","parameters":{"type":"object"}}}),
        ],
        max_steps: 12,
        yolo: true,
    };
    send_async_streaming(
        &config,
        prompt,
        AsyncTurnDeps {
            provider: &provider,
            ids: &mut ids,
            clock: &clock,
            tools: &mut tools,
            approval: &mut approval,
            cancel: std::sync::Arc::new(AtomicBool::new(false)),
            history: &history,
            sink: &mut sink,
        },
        &mut events,
    )
    .await
    .expect("turn completes");
    provider
        .requests
        .into_inner()
        .expect("requests")
        .into_iter()
        .map(|request| request["messages"].as_array().expect("messages").clone())
        .collect()
}

fn tool_contents(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().expect("content"))
        .collect()
}

/// Every tool result follows the reply that called it, as providers require.
fn assert_exchanges_whole(messages: &[Value]) {
    let mut called: Vec<&str> = Vec::new();
    for message in messages {
        if let Some(calls) = message["tool_calls"].as_array() {
            called.extend(calls.iter().filter_map(|call| call["id"].as_str()));
        }
        if let Some(id) = message["tool_call_id"].as_str() {
            assert!(called.contains(&id), "orphaned tool result {id}");
        }
    }
}

#[tokio::test]
async fn old_tool_output_is_cleared_without_a_model_call_when_that_is_enough() {
    let sent = requests(vec![
        tool_round(1, 1_000),
        tool_round(2, 14_000),
        tool_round(3, 28_000),
        tool_round(4, 96_000),
        text_round("done"),
    ])
    .await;

    assert_eq!(sent.len(), 5, "clearing must not cost a request");
    let before = tool_contents(&sent[3]);
    assert!(before.iter().all(|content| *content != CLEARED_TOOL_RESULT));
    let after = tool_contents(&sent[4]);
    assert_eq!(after[..3], [CLEARED_TOOL_RESULT; 3]);
    assert!(after[3].len() > 40_000, "the unread result stays whole");
    assert_exchanges_whole(&sent[4]);
}

#[tokio::test]
async fn a_large_context_is_replaced_by_a_summary_asked_over_the_cached_prefix() {
    let sent = requests(vec![
        tool_round(1, 1_000),
        tool_round(2, 14_000),
        tool_round(3, 28_000),
        tool_round(4, 150_000),
        text_round("checkpoint: page 4 is next"),
        text_round("done"),
    ])
    .await;

    assert_eq!(sent.len(), 6);
    let summary_request = &sent[4];
    let asked = summary_request.last().expect("instruction");
    assert_eq!(asked["content"], SUMMARY_REQUEST);
    assert_eq!(
        summary_request[..sent[3].len()],
        sent[3][..],
        "the summary request must extend the previous request byte for byte"
    );

    let compacted = &sent[5];
    assert_eq!(compacted[0]["role"], "system");
    let summary = compacted[1]["content"].as_str().expect("summary");
    assert!(summary.contains("checkpoint: page 4 is next"));
    assert!(summary.contains("fix the failing build"));
    assert_eq!(
        compacted.len(),
        6,
        "system, summary and two complete recent exchanges"
    );
    assert_eq!(compacted[3]["tool_call_id"], "c3");
    assert_eq!(compacted[5]["tool_call_id"], "c4");
    assert_exchanges_whole(compacted);
}

#[tokio::test]
async fn a_failed_summary_falls_back_to_clearing_and_is_not_paid_for_again() {
    let sent = requests(vec![
        tool_round(1, 1_000),
        tool_round(2, 14_000),
        tool_round(3, 28_000),
        tool_round(4, 150_000),
        text_round(""),
        tool_round(5, 150_000),
        text_round("done"),
    ])
    .await;

    assert_eq!(sent.len(), 7);
    assert_eq!(tool_contents(&sent[5])[..3], [CLEARED_TOOL_RESULT; 3]);
    assert!(
        sent[6]
            .iter()
            .all(|message| message["content"] != SUMMARY_REQUEST)
    );
    assert_exchanges_whole(&sent[6]);
}

fn assert_router_accepts(sent: &[Vec<Value>]) {
    for messages in sent {
        let bytes = serde_json::to_vec(messages).expect("messages").len();
        assert!(bytes < ROUTER_LIMIT_BYTES, "sent {bytes} bytes");
        assert_exchanges_whole(messages);
    }
}

#[tokio::test]
async fn parallel_results_too_large_for_one_request_keep_only_the_newest() {
    let sent = requests(vec![parallel_round(1..=9, 1_000), text_round("done")]).await;

    assert_eq!(sent.len(), 2);
    assert_router_accepts(&sent);
    let results = tool_contents(&sent[1]);
    assert_eq!(results.len(), 9);
    assert_eq!(results[0], CLEARED_TOOL_RESULT);
    assert!(results[8].len() > 40_000, "the newest result stays whole");
}

#[tokio::test]
async fn a_summary_request_fits_the_router_after_a_jump_in_size() {
    let mut rounds: Vec<Vec<Value>> = (1..=5)
        .map(|call| tool_round(call, call as u64 * 8_000))
        .collect();
    rounds.push(parallel_round(6..=10, 48_000));
    rounds.push(text_round("checkpoint: page 10 is next"));
    rounds.push(text_round("done"));
    let sent = requests(rounds).await;

    assert_eq!(sent.len(), 8);
    assert_eq!(
        sent[6].last().expect("instruction")["content"],
        SUMMARY_REQUEST
    );
    let summary = sent[7][1]["content"].as_str().expect("summary");
    assert!(summary.contains("checkpoint: page 10 is next"));
    assert_router_accepts(&sent);
}

#[tokio::test]
async fn long_replies_after_a_failed_summary_drop_the_oldest_rounds() {
    let wordy = |call: usize| {
        let mut round = tool_round(call, call as u64 * 8_000);
        round.insert(
            0,
            json!({"choices":[{"delta":{"content":"y".repeat(60_000)},"finish_reason":null}]}),
        );
        round
    };
    let mut rounds: Vec<Vec<Value>> = (1..=3).map(wordy).collect();
    rounds.push(text_round(""));
    rounds.extend((4..=10).map(wordy));
    rounds.push(text_round("done"));
    let sent = requests(rounds).await;

    assert_eq!(sent.len(), 12);
    assert_eq!(
        sent[3].last().expect("instruction")["content"],
        SUMMARY_REQUEST
    );
    assert_router_accepts(&sent);
    let dropped = sent
        .iter()
        .filter_map(|messages| messages[1]["content"].as_str())
        .find(|content| content.starts_with(DROPPED_HISTORY))
        .expect("the oldest rounds are dropped");
    assert!(dropped.contains("fix the failing build"));
}

#[tokio::test]
async fn a_typed_message_too_long_for_the_router_is_sent_without_its_middle() {
    for filler in ["x", "\"\n", "é", "\u{1}"] {
        let prompt = format!("FIRST WORDS {} LAST WORDS", filler.repeat(400_000));
        let sent = requests_for(&prompt, vec![tool_round(1, 40_000), text_round("done")]).await;

        assert_eq!(sent.len(), 2, "{filler:?}");
        assert_router_accepts(&sent);
        let request = sent[0][1]["content"].as_str().expect("request");
        assert!(request.starts_with("FIRST WORDS "), "{filler:?}");
        assert!(request.ends_with(" LAST WORDS"), "{filler:?}");
        let (head, rest) = request.split_once("\n\n[").expect("notice");
        let (omitted, rest) = rest.split_once(" bytes of this message").expect("notice");
        let (_, tail) = rest.split_once("]\n\n").expect("notice");
        assert_eq!(
            head.len() + omitted.parse::<usize>().expect("count") + tail.len(),
            prompt.len(),
            "{filler:?}"
        );
        let result = tool_contents(&sent[1])[0];
        assert!(result.len() > 40_000, "the tool output still fits");
    }
}

#[tokio::test]
async fn a_long_typed_message_that_fits_is_sent_whole() {
    let prompt = "x".repeat(300_000);
    let sent = requests_for(&prompt, vec![text_round("done")]).await;

    assert_eq!(sent[0][1]["content"], prompt);
    assert_router_accepts(&sent);
}

#[tokio::test]
async fn a_request_the_router_would_refuse_by_size_is_compacted_first() {
    let mut rounds: Vec<Vec<Value>> = (1..=10)
        .map(|call| tool_round(call, call as u64 * 8_000))
        .collect();
    rounds.push(text_round("done"));
    let sent = requests(rounds).await;

    assert_eq!(sent.len(), 11, "clearing must not cost a request");
    assert_router_accepts(&sent);
}
