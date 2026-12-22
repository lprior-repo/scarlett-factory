//! Strict terminal-classification pins for the bounded Responses receipt.
//!
//! Covers the full `TerminalOutcome` surface: authoritative completion,
//! tool use, every known failure variant, every indeterminate variant,
//! legacy fallback artifacts, document order, id/role/status gates,
//! contradiction precedence, Display redaction bounds, and the serde_json
//! default depth guard.

use bytes::Bytes;
use reqwest::header::HeaderMap;
use serde_json::json;

use super::{
    CompletedTerminal, IncompleteReason, Indeterminate, KnownTerminalFailure, TerminalCall,
    TerminalOutcome, ToolUseTerminal, classify_terminal,
};
use crate::turn::rig_http::once::OnceResponse;

fn once(status: u16, body: serde_json::Value) -> OnceResponse {
    OnceResponse {
        status,
        headers: HeaderMap::new(),
        body: Bytes::from(body.to_string()),
    }
}

fn once_raw(status: u16, body: Bytes) -> OnceResponse {
    OnceResponse {
        status,
        headers: HeaderMap::new(),
        body,
    }
}

/// A message item stating role `assistant` with the given output-text
/// parts, the strict contract's canonical shape.
fn message_item(texts: &[&str]) -> serde_json::Value {
    json!({
        "type": "message",
        "role": "assistant",
        "content": texts
            .iter()
            .map(|text| json!({"type": "output_text", "text": text}))
            .collect::<Vec<_>>(),
    })
}

fn message_text_part(text: &str) -> serde_json::Value {
    json!({"type": "output_text", "text": text})
}

fn completed_body(output: serde_json::Value) -> serde_json::Value {
    json!({"id": "resp_1", "status": "completed", "output": output})
}

fn status_body(status: serde_json::Value, output: serde_json::Value) -> serde_json::Value {
    json!({"id": "resp_1", "status": status, "output": output})
}

#[test]
fn classify_completes_on_authoritative_body() {
    let response = once(
        200,
        completed_body(json!([
            message_item(&["final answer part one "]),
            message_item(&["part two"]),
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Completed(CompletedTerminal {
            response_id: "resp_1".to_owned(),
            text_parts: vec!["final answer part one ".to_owned(), "part two".to_owned()],
            assembled_text: "final answer part one part two".to_owned(),
            reasoning_summaries: vec![],
        })
    );
}

#[test]
fn classify_requires_explicit_string_status() {
    // Absent status is a strict defect: lenient status-absent-means-stop
    // does not apply to a queue-only completion receipt.
    assert_eq!(
        classify_terminal(&once(
            200,
            json!({"id": "resp_1", "output": [message_item(&["ok"])]})
        )),
        TerminalOutcome::Indeterminate(Indeterminate::MissingStatus)
    );
    for status in [
        json!(200),
        json!(null),
        json!(true),
        json!({"completed": true}),
    ] {
        let body = json!({"id": "resp_1", "status": status, "output": [message_item(&["ok"])]});
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Indeterminate(Indeterminate::MalformedStatus),
            "status {status}"
        );
    }
    // Exact match is case-sensitive.
    assert_eq!(
        classify_terminal(&once(
            200,
            status_body(json!("COMPLETED"), json!([message_item(&["ok"])]))
        )),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::UnknownStatus {
            status: "COMPLETED".to_owned(),
        })
    );
}

#[test]
fn classify_completed_contradictions_stay_known() {
    // completed + non-null incomplete_details: typed Incomplete wins.
    let body = json!({"id": "resp_1", "status": "completed",
        "incomplete_details": {"reason": "max_output_tokens"},
        "output": [message_item(&["ok"])]});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::MaxOutputTokens,
        })
    );
    // Null details state nothing: completed holds.
    let body = json!({"id": "resp_1", "status": "completed",
        "incomplete_details": null, "output": [message_item(&["ok"])]});
    assert!(matches!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::Completed(_)
    ));
    // completed + non-null error: ProviderError with extracted fields.
    let body = json!({"id": "resp_1", "status": "completed",
        "error": {"code": "boom", "message": "kaboom"},
        "output": [message_item(&["ok"])]});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderError {
            code: Some("boom".to_owned()),
            message: Some("kaboom".to_owned()),
        })
    );
    // Null error states nothing.
    let body = json!({"id": "resp_1", "status": "completed", "error": null,
        "output": [message_item(&["ok"])]});
    assert!(matches!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::Completed(_)
    ));
    // Non-object error still marks failure; extracted fields absent.
    let body = json!({"id": "resp_1", "status": "completed", "error": "boom",
        "output": [message_item(&["ok"])]});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderError {
            code: None,
            message: None,
        })
    );
}

#[test]
fn classify_incomplete_taxonomy_precedes_error_and_details_gates() {
    // The body-status taxonomy fires before the contradiction gates on the
    // success path: an `incomplete` status carrying a non-null error object
    // is a typed Incomplete failure. ProviderError is documented for a
    // `completed` status contradiction only.
    let body = json!({"id": "resp_1", "status": "incomplete",
        "incomplete_details": {"reason": "max_output_tokens"},
        "error": {"code": "boom", "message": "kaboom"}});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::MaxOutputTokens,
        })
    );
    // A `completed` status contradicting itself with both non-null
    // incomplete_details and error resolves as Incomplete first: contract
    // item 5 lists incomplete_details before error.
    let body = json!({"id": "resp_1", "status": "completed",
        "incomplete_details": {"reason": "content_filter"},
        "error": {"code": "c", "message": "m"},
        "output": [message_item(&["partial answer"])]});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::ContentFilter,
        })
    );
}

#[test]
fn classify_requires_nonempty_string_response_id() {
    let output = json!([message_item(&["ok"])]);
    let cases = [
        json!({"status": "completed", "output": output.clone()}),
        json!({"id": "", "status": "completed", "output": output.clone()}),
        json!({"id": 42, "status": "completed", "output": output}),
    ];
    for body in cases {
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Indeterminate(Indeterminate::MissingResponseId)
        );
    }
    // Tool use carries the same gate.
    let body = json!({"status": "completed",
        "output": [{"type": "function_call", "name": "t", "arguments": "{}"}]});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::Indeterminate(Indeterminate::MissingResponseId)
    );
}

#[test]
fn classify_requires_assistant_role() {
    let role_body = |role: serde_json::Value| {
        json!({"id": "resp_1", "status": "completed",
            "output": [{"type": "message", "role": role, "content": [message_text_part("ok")]}]})
    };
    for role in [json!("system"), json!("tool"), json!("developer")] {
        assert_eq!(
            classify_terminal(&once(200, role_body(role.clone()))),
            TerminalOutcome::Indeterminate(Indeterminate::NonAssistantRole {
                role: role.as_str().map(str::to_owned),
            }),
            "role {role}"
        );
    }
    // Absent role is a defect, not a silent assistant.
    assert_eq!(
        classify_terminal(&once(
            200,
            json!({"id": "resp_1", "status": "completed",
            "output": [{"type": "message", "content": [message_text_part("ok")]}]})
        )),
        TerminalOutcome::Indeterminate(Indeterminate::NonAssistantRole { role: None })
    );
}

#[test]
fn classify_preserves_document_order_for_mixed_parts() {
    let response = once(
        200,
        completed_body(json!([
            {"type": "reasoning", "summary": [{"text": "thinking about it"}]},
            message_item(&["first ", "second"]),
            {"type": "reasoning", "content": [{"text": "more thinking"}]},
            message_item(&["third"]),
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Completed(CompletedTerminal {
            response_id: "resp_1".to_owned(),
            text_parts: vec!["first ".to_owned(), "second".to_owned(), "third".to_owned(),],
            assembled_text: "first secondthird".to_owned(),
            reasoning_summaries: vec!["thinking about it".to_owned(), "more thinking".to_owned()],
        })
    );
}

#[test]
fn classify_all_empty_text_is_empty_assistant_text() {
    let response = once(
        200,
        completed_body(json!([
            message_item(&["", ""]),
            {"type": "reasoning", "summary": [{"text": "silent reasoning"}]},
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::EmptyAssistantText)
    );
}

#[test]
fn classify_empty_output_array_is_empty_assistant_text() {
    let response = once(200, completed_body(json!([])));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::EmptyAssistantText)
    );
}

#[test]
fn classify_whitespace_and_raw_string_parts() {
    // Whitespace-only text is non-empty by construction.
    let response = once(200, completed_body(json!([message_item(&["   "])])));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Completed(CompletedTerminal {
            response_id: "resp_1".to_owned(),
            text_parts: vec!["   ".to_owned()],
            assembled_text: "   ".to_owned(),
            reasoning_summaries: vec![],
        })
    );
    // Raw string parts count as text (rig-core `text_of` basis); empty
    // strings contribute nothing.
    let response = once(
        200,
        completed_body(json!([{"type": "message", "role": "assistant",
            "content": ["", message_text_part("real text")]}])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Completed(CompletedTerminal {
            response_id: "resp_1".to_owned(),
            text_parts: vec!["real text".to_owned()],
            assembled_text: "real text".to_owned(),
            reasoning_summaries: vec![],
        })
    );
}

#[test]
fn classify_legacy_fallback_artifacts() {
    // Exact synthetic shape from responses_stream::finish.
    assert_eq!(
        classify_terminal(&once(200, json!({"output": []}))),
        TerminalOutcome::Indeterminate(Indeterminate::LegacyFallbackSynthetic)
    );
    // Near-shape with extra keys classifies on its own signals.
    let body = json!({"output": [], "status": "completed", "id": "resp_1"});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::Indeterminate(Indeterminate::EmptyAssistantText)
    );
    // No status: the status gate fires before the output scan.
    let body = json!({"output": [], "trace": "x"});
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::Indeterminate(Indeterminate::MissingStatus)
    );
    // Lossy-string fallback body (reply_source.rs), recognized on the
    // non-success path too.
    assert_eq!(
        classify_terminal(&once(500, json!("raw provider body that did not parse"))),
        TerminalOutcome::Indeterminate(Indeterminate::LegacyFallbackBody)
    );
}

#[test]
fn classify_tool_use_preserves_verbatim_calls_in_order() {
    let response = once(
        200,
        completed_body(json!([
            {"type": "function_call", "id": "fc_1", "call_id": "call_1",
             "name": "read_file", "arguments": "{\"path\":\"a.txt\"}"},
            {"type": "message", "role": "assistant",
             "content": [message_text_part("checking the file")]},
            {"type": "function_call", "id": "fc_2", "call_id": "call_2",
             "name": "write_file", "arguments": "{\"path\":\"b.txt\",\"content\":\"x\"}"},
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::ToolUse(ToolUseTerminal {
            response_id: "resp_1".to_owned(),
            calls: vec![
                TerminalCall {
                    item_id: Some("fc_1".to_owned()),
                    call_id: Some("call_1".to_owned()),
                    name: Some("read_file".to_owned()),
                    arguments: Some("{\"path\":\"a.txt\"}".to_owned()),
                },
                TerminalCall {
                    item_id: Some("fc_2".to_owned()),
                    call_id: Some("call_2".to_owned()),
                    name: Some("write_file".to_owned()),
                    arguments: Some("{\"path\":\"b.txt\",\"content\":\"x\"}".to_owned()),
                },
            ],
        })
    );
}

#[test]
fn classify_custom_tool_call_keeps_input_verbatim() {
    let response = once(
        200,
        completed_body(json!([
            {"type": "custom_tool_call", "id": "ct_1", "call_id": "call_ct",
             "name": "shell", "input": "echo hello"},
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::ToolUse(ToolUseTerminal {
            response_id: "resp_1".to_owned(),
            calls: vec![TerminalCall {
                item_id: Some("ct_1".to_owned()),
                call_id: Some("call_ct".to_owned()),
                name: Some("shell".to_owned()),
                arguments: Some("echo hello".to_owned()),
            }],
        })
    );
}

#[test]
fn classify_call_arguments_nonstring_is_verbatim_json_or_nothing() {
    // rig-core `arguments_of` basis: any non-empty value is kept as its
    // JSON text; null and empty string state nothing.
    let response = once(
        200,
        completed_body(json!([
            {"type": "function_call", "id": "fc_1", "name": "t", "arguments": {"nested": true}},
            {"type": "function_call", "id": "fc_2", "name": "u", "arguments": null},
            {"type": "function_call", "id": "fc_3", "name": "v", "arguments": ""},
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::ToolUse(ToolUseTerminal {
            response_id: "resp_1".to_owned(),
            calls: vec![
                TerminalCall {
                    item_id: Some("fc_1".to_owned()),
                    call_id: None,
                    name: Some("t".to_owned()),
                    arguments: Some("{\"nested\":true}".to_owned()),
                },
                TerminalCall {
                    item_id: Some("fc_2".to_owned()),
                    call_id: None,
                    name: Some("u".to_owned()),
                    arguments: None,
                },
                TerminalCall {
                    item_id: Some("fc_3".to_owned()),
                    call_id: None,
                    name: Some("v".to_owned()),
                    arguments: None,
                },
            ],
        })
    );
}

#[test]
fn classify_status_precedence_over_scanned_output() {
    // failed with non-empty assistant text and a call: status taxonomy wins.
    let response = once(
        200,
        json!({"id": "resp_1", "status": "failed",
            "error": {"code": "c", "message": "m"},
            "output": [message_item(&["some text"]),
                       {"type": "function_call", "id": "fc_1", "name": "t", "arguments": "{}"}]}),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderFailed {
            status: "failed".to_owned(),
            code: Some("c".to_owned()),
            message: Some("m".to_owned()),
        })
    );
    // incomplete with calls and a refusal present: status wins.
    let response = once(
        200,
        json!({"id": "resp_1", "status": "incomplete",
            "incomplete_details": {"reason": "content_filter"},
            "output": [{"type": "function_call", "id": "fc_1", "name": "t", "arguments": "{}"},
                       {"type": "message", "role": "assistant",
                        "content": [{"type": "refusal", "refusal": "r"}]}]}),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::ContentFilter,
        })
    );
}

#[test]
fn classify_failure_status_taxonomy() {
    // cancelled with no error object: fields absent.
    let response = once(200, status_body(json!("cancelled"), json!([])));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderFailed {
            status: "cancelled".to_owned(),
            code: None,
            message: None,
        })
    );
    // incomplete with max_output_tokens.
    let response = once(
        200,
        json!({"id": "resp_1", "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"}, "output": []}),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::MaxOutputTokens,
        })
    );
    // incomplete with an unknown reason: verbatim Other.
    let response = once(
        200,
        json!({"id": "resp_1", "status": "incomplete",
            "incomplete_details": {"reason": "rate_limited"}, "output": []}),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::Other("rate_limited".to_owned()),
        })
    );
    // incomplete without details: Unstated.
    let response = once(200, status_body(json!("incomplete"), json!([])));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::Unstated,
        })
    );
}

#[test]
fn classify_ended_while_statuses() {
    for status in ["queued", "in_progress"] {
        let response = once(200, status_body(json!(status), json!([])));
        assert_eq!(
            classify_terminal(&response),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::EndedWhile {
                status: status.to_owned(),
            }),
            "status {status}"
        );
    }
}

#[test]
fn classify_unknown_status_is_exact_match() {
    for status in ["weird", "", "Completed"] {
        let response = once(200, status_body(json!(status), json!([])));
        assert_eq!(
            classify_terminal(&response),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::UnknownStatus {
                status: status.to_owned(),
            }),
            "status {status:?}"
        );
    }
}

#[test]
fn classify_refusal_precedence() {
    // Each case must resolve to Refusal regardless of competing signals:
    // completed text elsewhere, a preceding tool call, text+refusal in one
    // part (untyped and output_text), and a bare refusal part.
    let cases: Vec<(serde_json::Value, Vec<String>)> = vec![
        (
            json!([message_item(&["full answer text"]),
                   {"type": "message", "role": "assistant",
                    "content": [{"type": "refusal", "refusal": "I can't help with that"}]}]),
            vec!["I can't help with that".to_owned()],
        ),
        (
            json!([{"type": "function_call", "id": "fc_1", "name": "tool_a",
                    "arguments": "{}"},
                   {"type": "message", "role": "assistant",
                    "content": [{"type": "refusal", "refusal": "no"}]}]),
            vec!["no".to_owned()],
        ),
        (
            json!([{"type": "message", "role": "assistant",
                    "content": [{"text": "here is the answer",
                                  "refusal": "I can't do that"}]}]),
            vec!["I can't do that".to_owned()],
        ),
        (
            json!([{"type": "message", "role": "assistant",
                    "content": [{"type": "output_text", "text": "done",
                                  "refusal": "no"}]}]),
            vec!["no".to_owned()],
        ),
        (
            json!([{"type": "message", "role": "assistant",
                    "content": [{"refusal": "bare refusal"}]}]),
            vec!["bare refusal".to_owned()],
        ),
    ];
    for (output, refusals) in cases {
        assert_eq!(
            classify_terminal(&once(200, completed_body(output))),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal { refusals })
        );
    }
}

#[test]
fn classify_structural_item_and_part_defects() {
    let cases: Vec<(serde_json::Value, Indeterminate)> = vec![
        (
            completed_body(json!([{"type": "mystery_item"}, message_item(&["text"])])),
            Indeterminate::UnsupportedItem {
                item_type: Some("mystery_item".to_owned()),
            },
        ),
        (
            completed_body(json!([{"type": "message", "role": "assistant",
                "content": [{"type": "image_url", "image_url": {"url": "x"}}]}])),
            Indeterminate::UnsupportedPart {
                part_type: Some("image_url".to_owned()),
            },
        ),
        (
            completed_body(json!([{"type": "message", "role": "assistant",
                "content": [{"type": "output_text"}]}])),
            Indeterminate::MalformedTextPart,
        ),
        (
            completed_body(json!([{"type": "message", "role": "assistant",
                "content": [{"type": "refusal"}]}])),
            Indeterminate::MalformedTextPart,
        ),
        (
            completed_body(json!([{"type": "message", "role": "assistant",
                "content": "flat text"}])),
            Indeterminate::MessageContentNotArray,
        ),
    ];
    for (body, expected) in cases {
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Indeterminate(expected)
        );
    }
}

#[test]
fn classify_untyped_text_field_part_counts_as_text() {
    let response = once(
        200,
        completed_body(json!([
            {"type": "message", "role": "assistant",
             "content": [{"text": "untyped text"}]},
        ])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Completed(CompletedTerminal {
            response_id: "resp_1".to_owned(),
            text_parts: vec!["untyped text".to_owned()],
            assembled_text: "untyped text".to_owned(),
            reasoning_summaries: vec![],
        })
    );
}

#[test]
fn classify_reasoning_is_non_effect_text() {
    // Summary preferred over content; content fallback when summary empty;
    // malformed reasoning parts skipped, never gating completion.
    let cases: Vec<(serde_json::Value, Vec<String>)> = vec![
        (
            json!({"type": "reasoning",
                   "summary": [{"text": "summary line one"},
                               {"text": "summary line two"}],
                   "content": [{"text": "raw chain"}]}),
            vec!["summary line one\n\nsummary line two".to_owned()],
        ),
        (
            json!({"type": "reasoning", "summary": [],
                   "content": [{"text": "raw thinking"}]}),
            vec!["raw thinking".to_owned()],
        ),
        (
            json!({"type": "reasoning", "summary": [{"text": 42}, {"not_text": true}]}),
            vec![],
        ),
    ];
    for (reasoning, expected_reasoning) in cases {
        let body = completed_body(json!([reasoning, message_item(&["answer"])]));
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Completed(CompletedTerminal {
                response_id: "resp_1".to_owned(),
                text_parts: vec!["answer".to_owned()],
                assembled_text: "answer".to_owned(),
                reasoning_summaries: expected_reasoning,
            })
        );
    }
}

#[test]
fn classify_defect_precedence() {
    // The first structural defect in document order wins, over calls and
    // refusals alike.
    let cases: Vec<(serde_json::Value, Indeterminate)> = vec![
        (
            json!([{"type": "function_call", "id": "fc_1", "name": "tool_a",
                    "arguments": "{}"},
                   {"type": "mystery"}]),
            Indeterminate::UnsupportedItem {
                item_type: Some("mystery".to_owned()),
            },
        ),
        (
            json!([{"type": "first_defect"}, {"type": "second_defect"}]),
            Indeterminate::UnsupportedItem {
                item_type: Some("first_defect".to_owned()),
            },
        ),
        (
            json!([{"type": "message", "role": "assistant",
                    "content": [{"type": "refusal", "refusal": "no"}]},
                   {"type": "mystery"}]),
            Indeterminate::UnsupportedItem {
                item_type: Some("mystery".to_owned()),
            },
        ),
        (
            json!([{"type": "message", "role": "assistant"}, {"type": "mystery"}]),
            Indeterminate::MessageContentMissing,
        ),
    ];
    for (output, expected) in cases {
        assert_eq!(
            classify_terminal(&once(200, completed_body(output))),
            TerminalOutcome::Indeterminate(expected)
        );
    }
}

#[test]
fn classify_http_range_precedence() {
    // Only exact 200 is authoritative success; other 2xx are unconfirmed.
    for status in [201u16, 202, 204] {
        let response = once(status, completed_body(json!([message_item(&["ok"])])));
        assert_eq!(
            classify_terminal(&response),
            TerminalOutcome::Indeterminate(Indeterminate::SuccessUnconfirmed { status }),
            "status {status}"
        );
    }
    // 3xx wins over body signals: a completed body behind a redirect is
    // still a redirect; the bounded transport never follows.
    let response = once(307, completed_body(json!([message_item(&["ok"])])));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::Redirect { status: 307 })
    );
    let response = once(307, json!({"error": {"code": "c", "message": "m"}}));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::Redirect { status: 307 })
    );
}

#[test]
fn classify_non_success_with_structured_error_is_known() {
    let response = once(
        429,
        json!({"error": {"code": "rate_limit", "message": "slow down"}}),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::HttpError {
            status: 429,
            code: Some("rate_limit".to_owned()),
            message: Some("slow down".to_owned()),
        })
    );
}

#[test]
fn classify_non_success_without_structured_error_is_indeterminate() {
    // Non-object error: failure stated, fields absent.
    let response = once(500, json!({"error": "gateway down"}));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::HttpError {
            status: 500,
            code: None,
            message: None,
        })
    );
    // Null error states nothing.
    let response = once(500, json!({"error": null}));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status: 500 })
    );
    // No error at all.
    let response = once(503, json!({"detail": "service unavailable"}));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status: 503 })
    );
    // Unparseable body on a non-success receipt.
    let response = once_raw(500, Bytes::from_static(b"<html>500</html>"));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnparseable { status: 500 })
    );
}

#[test]
fn classify_200_with_unparseable_body_is_indeterminate() {
    // Malformed JSON and non-UTF8 bytes both fail the parse.
    for body in [b"{not json".to_vec(), vec![0xff, 0xfe]] {
        let response = once_raw(200, Bytes::from(body));
        assert_eq!(
            classify_terminal(&response),
            TerminalOutcome::Indeterminate(Indeterminate::PayloadUnparseable)
        );
    }
}

#[test]
fn classify_success_respects_serde_default_depth_guard() {
    let body_at = |depth: usize| {
        format!(
            "{{\"id\": {}, \"status\": \"completed\", \"output\": []}}",
            "[".repeat(depth) + "\"x\"" + &"]".repeat(depth)
        )
    };
    // 130 levels past serde_json's default guard (de.rs remaining_depth).
    let response = once_raw(200, Bytes::from(body_at(130)));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::PayloadUnparseable)
    );
    // 120 levels parse fine; the non-string id is a separate strict defect.
    let response = once_raw(200, Bytes::from(body_at(120)));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::MissingResponseId)
    );
}

#[test]
fn classify_non_object_body_is_indeterminate() {
    let response = once(200, json!([1, 2, 3]));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::PayloadNotObject)
    );
}

#[test]
fn classify_missing_or_malformed_output_is_indeterminate() {
    let response = once(200, json!({"id": "resp_1", "status": "completed"}));
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::MissingOutput)
    );
    let response = once(
        200,
        json!({"id": "resp_1", "status": "completed", "output": "text"}),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::MalformedOutput)
    );
}

#[test]
fn classify_5xx_with_completed_body_is_non_success_unstructured() {
    let response = once(
        500,
        completed_body(json!([message_item(&["looks fine but failed"])])),
    );
    assert_eq!(
        classify_terminal(&response),
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status: 500 })
    );
}

#[test]
fn classify_failure_displays_never_echo_raw_provider_body() {
    const MARKER: &str = "ZZBODYZZZZRAWPROVIDERBLOB";
    let poisoned = |mut body: serde_json::Value| {
        body["trace"] = json!(MARKER);
        body["internal"] = json!({"debug": MARKER});
        body
    };
    let cases = vec![
        (
            once(
                200,
                poisoned(json!({"status": "completed",
                    "error": {"code": "c1", "message": "m1"}})),
            ),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderError {
                code: Some("c1".to_owned()),
                message: Some("m1".to_owned()),
            }),
        ),
        (
            once(
                200,
                poisoned(json!({"status": "failed",
                    "error": {"code": "c2", "message": "m2"}})),
            ),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderFailed {
                status: "failed".to_owned(),
                code: Some("c2".to_owned()),
                message: Some("m2".to_owned()),
            }),
        ),
        (
            once(
                200,
                poisoned(json!({"status": "incomplete",
                    "incomplete_details": {"reason": "max_output_tokens"}})),
            ),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
                reason: IncompleteReason::MaxOutputTokens,
            }),
        ),
        (
            once(200, poisoned(json!({"status": "queued"}))),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::EndedWhile {
                status: "queued".to_owned(),
            }),
        ),
        (
            once(200, poisoned(json!({"status": "weird_status_blob"}))),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::UnknownStatus {
                status: "weird_status_blob".to_owned(),
            }),
        ),
        (
            once(
                200,
                poisoned(json!({"id": "resp_1", "status": "completed",
                "output": [{"type": "message", "role": "assistant",
                    "content": [{"type": "refusal", "refusal": "I refuse"}]}]})),
            ),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
                refusals: vec!["I refuse".to_owned()],
            }),
        ),
        (
            once(
                500,
                poisoned(json!({"error": {"code": "c3", "message": "m3"}})),
            ),
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::HttpError {
                status: 500,
                code: Some("c3".to_owned()),
                message: Some("m3".to_owned()),
            }),
        ),
    ];
    for (response, expected) in cases {
        let outcome = classify_terminal(&response);
        assert_eq!(outcome, expected);
        let display = outcome.to_string();
        assert!(
            !display.contains(MARKER),
            "raw provider body leaked into display: {display}"
        );
    }
}

#[test]
fn formatting_omits_provider_content_and_headers() {
    const MARKER: &str = "private-marker";
    let cases = [
        completed_body(json!([message_item(&[MARKER])])),
        completed_body(json!([{"type":"function_call","arguments":MARKER}])),
        completed_body(
            json!([{"type":"message","role":"assistant","content":[{"refusal":MARKER}]}]),
        ),
        completed_body(json!([{"type": MARKER}])),
        json!({"status":"failed","error":{"message":MARKER}}),
        json!({"status":"incomplete","incomplete_details":{"reason":MARKER}}),
        json!({"status":MARKER}),
    ];
    for body in cases {
        let mut receipt = once(200, body);
        receipt
            .headers
            .insert("x-provider", http::HeaderValue::from_static(MARKER));
        let outcome = receipt.classify_terminal();
        let diagnostic = format!("{receipt:?} {outcome:?} {outcome}");
        assert!(!diagnostic.contains(MARKER));
    }
}

#[test]
fn gateway_status_without_error_does_not_prove_a_provider_failure() {
    for status in ["failed", "incomplete", "cancelled"] {
        let receipt = once(502, json!({"status": status, "error": null}));
        assert_eq!(
            receipt.classify_terminal(),
            TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status: 502 })
        );
    }
}

#[test]
fn scan_part_accepts_legacy_untyped_text_refusal_and_raw_strings() {
    let body = completed_body(json!([{
        "type": "message",
        "role": "assistant",
        "content": [
            "raw string",
            {"text": "untyped text"},
            {"refusal": "untyped refusal"},
        ],
    }]));
    assert_eq!(
        classify_terminal(&once(200, body)),
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
            refusals: vec!["untyped refusal".to_owned()],
        })
    );
}

#[test]
fn scan_part_rejects_unknown_typed_parts_even_with_text_or_refusal() {
    for part in [
        json!({"type": "audio", "text": "misleading text"}),
        json!({"type": "audio", "refusal": "misleading refusal"}),
        json!({"type": null, "text": "not actually untyped"}),
    ] {
        let body = completed_body(json!([{
            "type": "message",
            "role": "assistant",
            "content": [part],
        }]));
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Indeterminate(Indeterminate::UnsupportedPart {
                part_type: part
                    .get("type")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            })
        );
    }
}

#[test]
fn scan_part_rejects_empty_or_malformed_refusals() {
    for part in [
        json!({"refusal": ""}),
        json!({"refusal": null}),
        json!({"refusal": 9}),
        json!({"type": "refusal", "refusal": ""}),
        json!({"type": "refusal", "refusal": null}),
        json!({"type": "output_text", "text": "answer", "refusal": 9}),
    ] {
        let body = completed_body(json!([{
            "type": "message",
            "role": "assistant",
            "content": [part, {"type": "output_text", "text": "elsewhere valid"}],
        }]));
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Indeterminate(Indeterminate::MalformedTextPart)
        );
    }
}

#[test]
fn scan_item_rejects_explicit_noncompleted_status() {
    for (status, expected) in [
        (json!("in_progress"), Some("in_progress".to_owned())),
        (json!("incomplete"), Some("incomplete".to_owned())),
        (json!(null), None),
        (json!(false), None),
    ] {
        let body = completed_body(json!([{
            "type": "message",
            "role": "assistant",
            "status": status,
            "content": [{"type": "output_text", "text": "partial"}],
        }]));
        assert_eq!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Indeterminate(Indeterminate::ItemNotCompleted { status: expected })
        );
    }
}

#[test]
fn scan_item_allows_missing_or_completed_item_status() {
    let bodies = [
        completed_body(json!([{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "answer"}],
        }])),
        completed_body(json!([{
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": "answer"}],
        }])),
    ];
    for body in bodies {
        assert!(matches!(
            classify_terminal(&once(200, body)),
            TerminalOutcome::Completed(_)
        ));
    }
}
