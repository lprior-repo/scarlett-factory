use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::journeys::{PROVIDER, events, publish_agent, register_provider};
use crate::e2e_support::{Caller, Reply, Stack};

const AGENT: &str = "stream-agent";

fn deep_number(value: &Value, key: &str) -> Option<i64> {
    match value {
        Value::Object(map) => map
            .get(key)
            .and_then(Value::as_i64)
            .or_else(|| map.values().find_map(|inner| deep_number(inner, key))),
        Value::Array(items) => items.iter().find_map(|inner| deep_number(inner, key)),
        _ => None,
    }
}

fn kinds(frames: &[Value]) -> Vec<&str> {
    frames
        .iter()
        .map(|frame| frame["type"].as_str().unwrap_or_default())
        .collect()
}

fn position(kinds: &[&str], kind: &str) -> usize {
    kinds.iter().position(|seen| *seen == kind).unwrap_or(usize::MAX)
}

fn ask(text: &str) -> Value {
    json!({"messages":[{"role":"user","content":text}]})
}

async fn start() -> anyhow::Result<(Stack, Caller)> {
    let stack = Stack::start().await?;
    register_provider(&stack).await?;
    let project = stack.project("streams").await?;
    let owner = Caller::project(project);
    publish_agent(&stack, &owner, AGENT, json!({})).await?;
    Ok((stack, owner))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn a_stream_delivers_the_scripted_words_in_order_with_usage_and_one_final_event()
-> anyhow::Result<()> {
    let (stack, owner) = start().await?;
    stack.provider().script([Reply::text("one two three")]);
    let streamed = stack
        .post(&owner, &format!("/api/agents/{AGENT}/stream"), &ask("count"))
        .await?;
    anyhow::ensure!(streamed.status == 200, "stream: {} {}", streamed.status, streamed.text);
    let frames = events(&streamed.text);
    let order = kinds(&frames);
    let words: Vec<&str> = frames
        .iter()
        .filter(|frame| frame["type"] == "text-delta")
        .filter_map(|frame| frame["payload"]["text"].as_str())
        .collect();
    anyhow::ensure!(words == ["one ", "two ", "three"], "deltas {words:?} in {order:?}");
    anyhow::ensure!(order.first() == Some(&"start"), "first event: {order:?}");
    anyhow::ensure!(order.last() == Some(&"finish"), "last event: {order:?}");
    anyhow::ensure!(
        order.iter().filter(|kind| **kind == "finish").count() == 1
            && !order.contains(&"error")
            && !order.contains(&"abort"),
        "one finish and no error: {order:?}"
    );
    let first_delta = position(&order, "text-delta");
    let last_delta = order.iter().rposition(|kind| *kind == "text-delta").unwrap_or(0);
    anyhow::ensure!(
        position(&order, "text-start") < first_delta
            && last_delta < position(&order, "text-end")
            && position(&order, "text-end") < position(&order, "step-finish")
            && position(&order, "step-finish") < position(&order, "finish"),
        "event order: {order:?}"
    );
    let finish = &frames[frames.len() - 1];
    anyhow::ensure!(
        deep_number(finish, "inputTokens") == Some(11) && deep_number(finish, "outputTokens") == Some(7),
        "final event usage: {finish}"
    );
    anyhow::ensure!(
        streamed.text.trim_end().ends_with("data: [DONE]"),
        "stream ends with the done marker: {}",
        streamed.text
    );
    let requests = stack.provider().requests();
    anyhow::ensure!(requests.len() == 1, "one provider call: {requests:?}");
    anyhow::ensure!(requests[0]["stream"] == true, "provider was asked to stream: {}", requests[0]);
    anyhow::ensure!(
        requests[0]["messages"]
            .as_array()
            .and_then(|messages| messages.last())
            .is_some_and(|last| last["content"] == "count"),
        "the user message reached the provider: {}",
        requests[0]
    );
    anyhow::ensure!(
        requests[0]["model"] == "scripted",
        "provider model {PROVIDER}: {}",
        requests[0]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn generate_returns_the_exact_text_and_usage() -> anyhow::Result<()> {
    let (stack, owner) = start().await?;
    stack.provider().script([Reply::text("exact words")]);
    let answer = stack
        .post(&owner, &format!("/api/agents/{AGENT}/generate"), &ask("go"))
        .await?;
    anyhow::ensure!(answer.status == 200, "generate: {} {}", answer.status, answer.text);
    anyhow::ensure!(answer.json["text"] == "exact words", "text: {}", answer.text);
    anyhow::ensure!(
        deep_number(&answer.json["usage"], "inputTokens") == Some(11)
            && deep_number(&answer.json["usage"], "outputTokens") == Some(7),
        "usage: {}",
        answer.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn a_provider_that_breaks_midway_ends_the_stream_with_one_error_and_no_finish()
-> anyhow::Result<()> {
    let (stack, owner) = start().await?;
    stack
        .provider()
        .script([Reply::Cut("partial words here".to_owned())]);
    let streamed = stack
        .post(&owner, &format!("/api/agents/{AGENT}/stream"), &ask("cut"))
        .await?;
    anyhow::ensure!(streamed.status == 200, "stream: {} {}", streamed.status, streamed.text);
    let frames = events(&streamed.text);
    let order = kinds(&frames);
    let delivered: String = frames
        .iter()
        .filter(|frame| frame["type"] == "text-delta")
        .filter_map(|frame| frame["payload"]["text"].as_str())
        .collect();
    anyhow::ensure!(
        !delivered.is_empty() && "partial words here".starts_with(&delivered),
        "the words before the break arrive unchanged: {delivered:?} in {order:?}"
    );
    anyhow::ensure!(!order.contains(&"finish"), "no finish after a break: {order:?}");
    let errors: Vec<&Value> = frames.iter().filter(|frame| frame["type"] == "error").collect();
    anyhow::ensure!(errors.len() == 1, "exactly one error event: {order:?}");
    anyhow::ensure!(
        errors[0]["payload"]["error"]["message"] == "Model provider response failed",
        "error message: {}",
        errors[0]
    );
    anyhow::ensure!(
        order.last() == Some(&"error"),
        "nothing follows the error: {order:?}"
    );
    stack.provider().script([Reply::text("healthy again")]);
    let after = stack
        .post(&owner, &format!("/api/agents/{AGENT}/generate"), &ask("again"))
        .await?;
    anyhow::ensure!(
        after.status == 200 && after.json["text"] == "healthy again",
        "the agent serves the next request: {} {}",
        after.status,
        after.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn a_client_that_disconnects_closes_the_provider_stream() -> anyhow::Result<()> {
    let (stack, owner) = start().await?;
    stack
        .provider()
        .script([Reply::Stall("slow words never finish".to_owned())]);
    let abandoned = tokio::time::timeout(
        Duration::from_secs(3),
        stack.post(&owner, &format!("/api/agents/{AGENT}/stream"), &ask("hang")),
    )
    .await;
    anyhow::ensure!(abandoned.is_err(), "the stalled stream must still be open after 3 seconds");
    let deadline = Instant::now() + Duration::from_secs(20);
    while stack.provider().closed_streams() == 0 {
        anyhow::ensure!(
            Instant::now() < deadline,
            "the provider connection stayed open after the client left"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    stack.provider().script([Reply::text("still serving")]);
    let after = stack
        .post(&owner, &format!("/api/agents/{AGENT}/generate"), &ask("ping"))
        .await?;
    anyhow::ensure!(
        after.status == 200 && after.json["text"] == "still serving",
        "the agent serves the next request: {} {}",
        after.status,
        after.text
    );
    Ok(())
}
