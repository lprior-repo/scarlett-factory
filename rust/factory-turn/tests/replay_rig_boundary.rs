//! Replays `fixtures/rig_boundary_oracle.jsonl`, the 21 provider requests the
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

/// A conversation as (speaker, the text of each part of its turn).
type TurnList = Vec<(Speaker, Vec<String>)>;

/// The conversation a captured Messages body carries: its system array, then
/// its messages in order. Each content block is one part of its turn.
<<<<<<< HEAD
fn messages_turns(body: &Value) -> Result<TurnList, Box<dyn Error>> {
=======
fn messages_turns(body: &Value) -> Result<Vec<(Speaker, Vec<String>)>, Box<dyn Error>> {
>>>>>>> origin/main
    let mut turns = Vec::new();
    for part in body["system"].as_array().ok_or("system is not an array")? {
        turns.push((Speaker::System, vec![text_of(part["text"].as_str())?]));
    }
    for message in body["messages"]
        .as_array()
        .ok_or("messages is not an array")?
    {
        let speaker = speaker_of(message["role"].as_str())?;
        turns.push((speaker, parts_of(&message["content"])?));
    }
    Ok(turns)
}

/// The conversation a captured Responses body carries. System and assistant
/// items hold a plain string; user items hold `input_text` parts.
<<<<<<< HEAD
fn responses_turns(body: &Value) -> Result<TurnList, Box<dyn Error>> {
=======
fn responses_turns(body: &Value) -> Result<Vec<(Speaker, Vec<String>)>, Box<dyn Error>> {
>>>>>>> origin/main
    let mut turns = Vec::new();
    for item in body["input"].as_array().ok_or("input is not an array")? {
        let speaker = speaker_of(item["role"].as_str())?;
        turns.push((speaker, parts_of(&item["content"])?));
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

/// A string content is one part; a content array holds one part per block.
fn parts_of(content: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    if let Some(text) = content.as_str() {
        return Ok(vec![text.to_owned()]);
    }
    let parts = content
        .as_array()
        .ok_or("content is neither a string nor an array")?;
    parts
        .iter()
        .map(|part| text_of(part["text"].as_str()))
        .collect()
}

fn text_of(text: Option<&str>) -> Result<String, Box<dyn Error>> {
    Ok(text.ok_or("a part carries no text")?.to_owned())
}

fn replay_line(line: &str) -> TestResult {
    let case: Value = serde_json::from_str(line)?;
    let path = case["path"].as_str().ok_or("line without path")?;
    let expected = &case["body"];
    let streaming = expected["stream"] == Value::Bool(true);
    let mode = if streaming {
        Mode::Streaming
    } else {
        Mode::Unary
    };
    let model = expected["model"].as_str().ok_or("body without model")?;

    let owned = match path {
        "/v1/messages" => messages_turns(expected)?,
        "/v1/responses" => responses_turns(expected)?,
        other => return Err(format!("unexpected path {other}").into()),
    };
    let part_refs: Vec<Vec<&str>> = owned
        .iter()
        .map(|(_, parts)| parts.iter().map(String::as_str).collect())
        .collect();
    let turns: Vec<Turn<'_>> = owned
        .iter()
        .zip(&part_refs)
        .map(|((speaker, _), parts)| Turn {
            speaker: *speaker,
            parts,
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
    assert_eq!(lines.len(), 21, "fixture holds the 21 captured requests");
    for (index, line) in lines.iter().enumerate() {
        replay_line(line).map_err(|error| format!("line {}: {error}", index + 1))?;
    }
    Ok(())
}

/// The marker for a blank-only conversation is the first candidate, `U+E000 0
/// U+E000`. A model id holding that text is not user text: restoring the
/// marker must leave it alone, on both wires.
#[test]
fn marker_text_in_model_id_is_left_alone() -> TestResult {
    let marker = "\u{E000}0\u{E000}";
    let model = format!("{marker}-model");
    let blank = ["   "];
    let turns = [Turn {
        speaker: Speaker::User,
        parts: &blank,
    }];
    let exchange = Exchange {
        model: &model,
        max_tokens: Some(CAPTURED_MAX_TOKENS),
        turns: &turns,
    };

    let messages = anthropic_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(messages.body["model"], model.as_str(), "messages model");
    assert_eq!(
        messages.body["messages"][0]["content"][0]["text"], "   ",
        "messages user text"
    );

    let input = responses_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(input.body["model"], model.as_str(), "responses model");
    assert_eq!(
        input.body["input"][0]["content"][0]["text"], "   ",
        "responses user text"
    );
    Ok(())
}

/// A whitespace-only prompt after history: rig drops its text block, so the
/// boundary must put the prompt back byte-exact, last, after the history.
#[test]
fn blank_prompt_after_history_is_sent_exact() -> TestResult {
    let turns = [
        Turn {
            speaker: Speaker::User,
            parts: &["hi"],
        },
        Turn {
            speaker: Speaker::Assistant,
            parts: &["yo"],
        },
        Turn {
            speaker: Speaker::User,
            parts: &["  \n"],
        },
    ];
    let exchange = Exchange {
        model: "claude-sonnet-4-5",
        max_tokens: Some(64),
        turns: &turns,
    };

    let anthropic = anthropic_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        anthropic.body,
        serde_json::json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 64,
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hi"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "yo"}]},
                {"role": "user", "content": [{"type": "text", "text": "  \n"}]},
            ],
        })
    );

    let responses = responses_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        responses.body,
        serde_json::json!({
            "model": "claude-sonnet-4-5",
            "max_output_tokens": 64,
            "input": [
                {"content": [{"type": "input_text", "text": "hi"}], "role": "user"},
                {"content": "yo", "role": "assistant"},
                {"content": [{"type": "input_text", "text": "  \n"}], "role": "user"},
            ],
        })
    );
    Ok(())
}

/// A whitespace-only prompt with no history: both bodies still carry it, so
/// the Responses `input` is never empty.
#[test]
fn blank_only_prompt_is_sent_exact() -> TestResult {
    let turns = [Turn {
        speaker: Speaker::User,
        parts: &[" \t"],
    }];
    let exchange = Exchange {
        model: "claude-sonnet-4-5",
        max_tokens: Some(64),
        turns: &turns,
    };

    let anthropic = anthropic_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        anthropic.body["messages"],
        serde_json::json!([{"role": "user", "content": [{"type": "text", "text": " \t"}]}])
    );

    let responses = responses_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        responses.body["input"],
        serde_json::json!([{"content": [{"type": "input_text", "text": " \t"}], "role": "user"}])
    );
    Ok(())
}

/// A lifted system turn between two user turns: the Messages body takes the
/// system text out of `messages`, so the two user texts sit side by side and
/// go out as one user message with both text parts.
#[test]
fn system_between_users_merges_on_mid_conversation_model() -> TestResult {
    let turns = [
        Turn {
            speaker: Speaker::User,
            parts: &["first"],
        },
        Turn {
            speaker: Speaker::System,
            parts: &["Be brief"],
        },
        Turn {
            speaker: Speaker::User,
            parts: &["second"],
        },
    ];
    let exchange = Exchange {
        model: "claude-opus-4-8",
        max_tokens: Some(64),
        turns: &turns,
    };

    let anthropic = anthropic_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        anthropic.body,
        serde_json::json!({
            "model": "claude-opus-4-8",
            "max_tokens": 64,
            "system": [{"type": "text", "text": "Be brief"}],
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "first"},
                    {"type": "text", "text": "second"},
                ]},
            ],
        })
    );
    Ok(())
}

/// A whitespace-only user turn is sent byte-exact in any position, not only as
/// the prompt: here it is the first conversation turn, after a system turn.
#[test]
fn blank_user_turn_before_history_is_sent_exact() -> TestResult {
    let turns = [
        Turn {
            speaker: Speaker::System,
            parts: &["Be brief"],
        },
        Turn {
            speaker: Speaker::User,
            parts: &[" \t"],
        },
        Turn {
            speaker: Speaker::Assistant,
            parts: &["ok"],
        },
        Turn {
            speaker: Speaker::User,
            parts: &["go"],
        },
    ];
    let exchange = Exchange {
        model: "claude-sonnet-4-5",
        max_tokens: Some(64),
        turns: &turns,
    };

    let anthropic = anthropic_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        anthropic.body,
        serde_json::json!({
            "model": "claude-sonnet-4-5",
            "max_tokens": 64,
            "system": [{"type": "text", "text": "Be brief"}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": " \t"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "ok"}]},
                {"role": "user", "content": [{"type": "text", "text": "go"}]},
            ],
        })
    );
    Ok(())
}

/// Adjacent user turns are separate turns: the Responses input keeps one user
/// item per turn, while the Messages converter joins them into one message.
#[test]
fn adjacent_user_turns_stay_apart_on_responses() -> TestResult {
    let turns = [
        Turn {
            speaker: Speaker::User,
            parts: &["first"],
        },
        Turn {
            speaker: Speaker::User,
            parts: &["second"],
        },
    ];
    let exchange = Exchange {
        model: "gpt-4o-mini",
        max_tokens: Some(64),
        turns: &turns,
    };

    let responses = responses_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        responses.body,
        serde_json::json!({
            "model": "gpt-4o-mini",
            "max_output_tokens": 64,
            "input": [
                {"content": [{"type": "input_text", "text": "first"}], "role": "user"},
                {"content": [{"type": "input_text", "text": "second"}], "role": "user"},
            ],
        })
    );

    let anthropic = anthropic_body(CAPTURED_KEY, &exchange, Mode::Unary)?;
    assert_eq!(
        anthropic.body["messages"],
        serde_json::json!([
            {"role": "user", "content": [
                {"type": "text", "text": "first"},
                {"type": "text", "text": "second"},
            ]},
        ])
    );
    Ok(())
}
