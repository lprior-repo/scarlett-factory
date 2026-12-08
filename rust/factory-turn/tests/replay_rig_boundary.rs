//! Replays `fixtures/rig_boundary_oracle.jsonl`, the 19 provider requests the
//! shipped Mastra original sent (captured from its outbound HTTP). Each line's
//! body is taken apart into the conversation it carries, rebuilt through the
//! rig-backed `rig_boundary` bodies, and must encode to exactly the captured
//! body and path.

use std::error::Error;

use factory_turn::rig_boundary::{Exchange, Speaker, Turn, anthropic_body, responses_body};
use rig_core::wire::Mode;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/rig_boundary_oracle.jsonl");
const CAPTURED_KEY: &str = "test-key";
/// The Messages body's `max_tokens` on every captured line.
const CAPTURED_MAX_TOKENS: u64 = 64_000;

/// The conversation a captured Messages body carries: its system array, then
/// its messages in order.
fn messages_turns(body: &Value) -> Result<Vec<(Speaker, String)>, Box<dyn Error>> {
    let mut turns = Vec::new();
    for part in body["system"].as_array().ok_or("system is not an array")? {
        turns.push((Speaker::System, text_of(part["text"].as_str())?));
    }
    for message in body["messages"].as_array().ok_or("messages is not an array")? {
        let speaker = speaker_of(message["role"].as_str())?;
        turns.push((speaker, joined_text(&message["content"])?));
    }
    Ok(turns)
}

/// The conversation a captured Responses body carries. System and assistant
/// items hold a plain string; user items hold `input_text` parts.
fn responses_turns(body: &Value) -> Result<Vec<(Speaker, String)>, Box<dyn Error>> {
    let mut turns = Vec::new();
    for item in body["input"].as_array().ok_or("input is not an array")? {
        let speaker = speaker_of(item["role"].as_str())?;
        turns.push((speaker, joined_text(&item["content"])?));
    }
    Ok(turns)
}

fn speaker_of(role: Option<&str>) -> Result<Speaker, Box<dyn Error>> {
    match role {
        Some("system") => Ok(Speaker::System),
        Some("user") => Ok(Speaker::User),
        Some("assistant") => Ok(Speaker::Assistant),
        other => Err(format!("unexpected role {other:?}").into()),
    }
}

/// A string content as is, or the text parts of a content array joined.
fn joined_text(content: &Value) -> Result<String, Box<dyn Error>> {
    if let Some(text) = content.as_str() {
        return Ok(text.to_owned());
    }
    let parts = content.as_array().ok_or("content is neither a string nor an array")?;
    let mut text = String::new();
    for part in parts {
        text.push_str(&text_of(part["text"].as_str())?);
    }
    Ok(text)
}

fn text_of(text: Option<&str>) -> Result<String, Box<dyn Error>> {
    Ok(text.ok_or("a part carries no text")?.to_owned())
}

fn replay_line(line: &str) -> TestResult {
    let case: Value = serde_json::from_str(line)?;
    let path = case["path"].as_str().ok_or("line without path")?;
    let expected = &case["body"];
    let streaming = expected["stream"] == Value::Bool(true);
    let mode = if streaming { Mode::Streaming } else { Mode::Unary };
    let model = expected["model"].as_str().ok_or("body without model")?;

    let owned = match path {
        "/v1/messages" => messages_turns(expected)?,
        "/v1/responses" => responses_turns(expected)?,
        other => return Err(format!("unexpected path {other}").into()),
    };
    let turns: Vec<Turn<'_>> = owned
        .iter()
        .map(|(speaker, text)| Turn {
            speaker: *speaker,
            text,
        })
        .collect();
    let exchange = Exchange {
        model,
        max_tokens: (path == "/v1/messages").then_some(CAPTURED_MAX_TOKENS),
        turns: &turns,
    };

    let request = match path {
        "/v1/messages" => anthropic_body(CAPTURED_KEY, &exchange, mode)?,
        _ => responses_body(CAPTURED_KEY, &exchange, mode)?,
    };
    assert_eq!(request.path, path, "path");
    // Value equality. This capture stores every object's keys sorted, so it
    // cannot pin wire key order; the byte-order oracles are `turn_loop.json`
    // and `anthropic_wire.json`.
    assert_eq!(request.body, *expected, "body for {path}");
    Ok(())
}

#[test]
fn every_captured_request_is_reproduced() -> TestResult {
    let lines: Vec<&str> = FIXTURE.lines().collect();
    assert_eq!(lines.len(), 19, "fixture holds the 19 captured requests");
    for (index, line) in lines.iter().enumerate() {
        replay_line(line).map_err(|error| format!("line {}: {error}", index + 1))?;
    }
    Ok(())
}
