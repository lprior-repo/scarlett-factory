use bytes::Bytes;
use http::HeaderMap;
use serde_json::{Value, json};

use super::{
    CompletedTerminal, IncompleteReason, Indeterminate, KnownTerminalFailure, TerminalCall,
    TerminalOutcome, classify_terminal,
};
use crate::rig_http::once::OnceResponse;

fn receipt(status: u16, body: &Value) -> OnceResponse {
    OnceResponse {
        status,
        headers: HeaderMap::new(),
        body: Bytes::from(body.to_string()),
    }
}

fn raw_receipt(status: u16, body: &'static [u8]) -> OnceResponse {
    OnceResponse {
        status,
        headers: HeaderMap::new(),
        body: Bytes::from_static(body),
    }
}

fn message_item(texts: &[&str]) -> Value {
    json!({
        "type": "message",
        "content": texts.iter().map(|text| json!({"type": "output_text", "text": text})).collect::<Vec<_>>(),
    })
}

fn completed_body(output: Value) -> Value {
    json!({"id": "resp_1", "status": "completed", "output": output})
}

#[test]
fn classify_returns_completed_with_assembled_text_when_single_message_completes() {
    let outcome = classify_terminal(&receipt(
        200,
        &completed_body(json!([message_item(&["hello world"])])),
    ));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "hello world");
    assert_eq!(completed.text_parts, vec!["hello world".to_owned()]);
    assert_eq!(completed.response_id.as_deref(), Some("resp_1"));
    assert!(completed.reasoning_summaries.is_empty());
}

#[test]
fn classify_preserves_document_order_when_message_parts_span_items() {
    let body = completed_body(json!([
        message_item(&["first ", "second"]),
        message_item(&["third"]),
        message_item(&["fourth"]),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(
        completed.text_parts,
        vec![
            "first ".to_owned(),
            "second".to_owned(),
            "third".to_owned(),
            "fourth".to_owned(),
        ]
    );
    assert_eq!(completed.assembled_text, "first secondthirdfourth");
}

#[test]
fn classify_treats_absent_status_as_completed_per_rig_core_basis() {
    let body = json!({"id": "resp_2", "output": [message_item(&["ok"])]});
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "ok");
}

#[test]
fn classify_returns_empty_assistant_text_when_all_text_parts_are_empty() {
    let body = completed_body(json!([json!({
        "type": "message",
        "content": [
            {"type": "output_text", "text": ""},
            {"type": "output_text", "text": ""},
        ],
    })]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::EmptyAssistantText)
    );
}

#[test]
fn classify_returns_empty_assistant_text_when_output_array_is_empty_with_completed_status() {
    let outcome = classify_terminal(&receipt(200, &completed_body(json!([]))));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::EmptyAssistantText)
    );
}

#[test]
fn classify_counts_whitespace_text_as_nonempty() {
    let outcome = classify_terminal(&receipt(
        200,
        &completed_body(json!([message_item(&[" "])])),
    ));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, " ");
}

#[test]
fn classify_returns_legacy_fallback_synthetic_for_the_stream_finish_shape() {
    let outcome = classify_terminal(&receipt(200, &json!({"output": []})));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::LegacyFallbackSynthetic)
    );
}

#[test]
fn classify_returns_legacy_fallback_body_when_payload_is_a_lossy_string() {
    let outcome = classify_terminal(&raw_receipt(200, b"<html>gateway error</html>"));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::PayloadUnparseable)
    );
    let outcome = classify_terminal(&receipt(200, &json!("raw provider words")));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::LegacyFallbackBody)
    );
}

#[test]
fn classify_returns_tool_use_with_verbatim_calls_when_function_call_stated() {
    let body = completed_body(json!([
        message_item(&["calling now"]),
        json!({
            "type": "function_call",
            "id": "item_1",
            "call_id": "call_1",
            "name": "web_search",
            "arguments": "{\"query\": \"rust\"}",
        }),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::ToolUse(tool_use) = outcome else {
        unreachable!("expected tool use, got {outcome:?}");
    };
    assert_eq!(tool_use.response_id.as_deref(), Some("resp_1"));
    assert_eq!(
        tool_use.calls,
        vec![TerminalCall {
            item_id: Some("item_1".to_owned()),
            call_id: Some("call_1".to_owned()),
            name: Some("web_search".to_owned()),
            arguments: Some("{\"query\": \"rust\"}".to_owned()),
        }]
    );
}

#[test]
fn classify_returns_tool_use_with_input_verbatim_when_custom_tool_call_stated() {
    let body = completed_body(json!([{
        "type": "custom_tool_call",
        "call_id": "call_9",
        "name": "shell",
        "input": "ls -la",
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::ToolUse(tool_use) = outcome else {
        unreachable!("expected tool use, got {outcome:?}");
    };
    assert_eq!(
        tool_use.calls,
        vec![TerminalCall {
            item_id: None,
            call_id: Some("call_9".to_owned()),
            name: Some("shell".to_owned()),
            arguments: Some("ls -la".to_owned()),
        }]
    );
}

#[test]
fn classify_preserves_call_order_when_multiple_calls_stated() {
    let body = completed_body(json!([
        json!({"type": "function_call", "call_id": "a", "name": "first", "arguments": "{}"}),
        json!({"type": "function_call", "call_id": "b", "name": "second", "arguments": "{}"}),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::ToolUse(tool_use) = outcome else {
        unreachable!("expected tool use, got {outcome:?}");
    };
    let call_ids: Vec<_> = tool_use
        .calls
        .iter()
        .filter_map(|call| call.call_id.clone())
        .collect();
    assert_eq!(call_ids, vec!["a".to_owned(), "b".to_owned()]);
}

#[test]
fn classify_returns_refusal_when_refusal_part_stated() {
    let body = completed_body(json!([{
        "type": "message",
        "content": [{"type": "refusal", "refusal": "I cannot help with that."}],
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
            refusals: vec!["I cannot help with that.".to_owned()],
        })
    );
}

#[test]
fn classify_returns_refusal_over_completed_text_when_both_stated() {
    let body = completed_body(json!([
        message_item(&["here is what I will do"]),
        json!({
            "type": "message",
            "content": [{"type": "refusal", "refusal": "then the hard part"}],
        }),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
            refusals: vec!["then the hard part".to_owned()],
        })
    );
}

#[test]
fn classify_returns_refusal_when_part_states_refusal_without_type() {
    let body = completed_body(json!([{
        "type": "message",
        "content": [{"refusal": "no type refusal"}],
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
            refusals: vec!["no type refusal".to_owned()],
        })
    );
}

#[test]
fn classify_returns_incomplete_max_output_tokens_when_reason_stated() {
    let body = json!({
        "status": "incomplete",
        "incomplete_details": {"reason": "max_output_tokens"},
        "output": [message_item(&["partial"]),],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::MaxOutputTokens,
        })
    );
}

#[test]
fn classify_returns_incomplete_content_filter_when_reason_stated() {
    let body = json!({
        "status": "incomplete",
        "incomplete_details": {"reason": "content_filter"},
        "output": [],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::ContentFilter,
        })
    );
}

#[test]
fn classify_returns_incomplete_other_with_verbatim_reason_when_unrecognized() {
    let body = json!({
        "status": "incomplete",
        "incomplete_details": {"reason": "rate_limit"},
        "output": [],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::Other("rate_limit".to_owned()),
        })
    );
}

#[test]
fn classify_returns_incomplete_unstated_when_reason_absent() {
    let body = json!({"status": "incomplete", "output": []});
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Incomplete {
            reason: IncompleteReason::Unstated,
        })
    );
}

#[test]
fn classify_returns_provider_failed_with_error_fields_when_status_failed() {
    let body = json!({
        "status": "failed",
        "error": {"code": "server_error", "message": "upstream exploded"},
        "output": [],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    // rig-core basis: status drives the outcome; the structured `error`
    // object supplies the message text for failed/cancelled statuses.
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderFailed {
            status: "failed".to_owned(),
            code: Some("server_error".to_owned()),
            message: Some("upstream exploded".to_owned()),
        })
    );
}

#[test]
fn classify_returns_provider_failed_without_error_fields_when_status_failed() {
    let body = json!({
        "status": "failed",
        "output": [{"type": "message", "id": "m1", "role": "assistant", "content": []}],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderFailed {
            status: "failed".to_owned(),
            code: None,
            message: None,
        })
    );
}

#[test]
fn classify_returns_provider_failed_when_status_cancelled() {
    let body = json!({"status": "cancelled", "output": []});
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderFailed {
            status: "cancelled".to_owned(),
            code: None,
            message: None,
        })
    );
}

#[test]
fn classify_returns_ended_while_when_status_queued_or_in_progress() {
    for status in ["queued", "in_progress"] {
        let body = json!({"status": status, "output": []});
        let outcome = classify_terminal(&receipt(200, &body));
        assert_eq!(
            outcome,
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::EndedWhile {
                status: status.to_owned(),
            }),
            "status {status} must end while"
        );
    }
}

#[test]
fn classify_returns_unknown_status_for_undocumented_status_strings() {
    for status in ["weird", ""] {
        let body = json!({"status": status, "output": []});
        let outcome = classify_terminal(&receipt(200, &body));
        assert_eq!(
            outcome,
            TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::UnknownStatus {
                status: status.to_owned(),
            }),
            "status {status:?} must be unknown"
        );
    }
}

#[test]
fn classify_returns_provider_error_when_200_carries_non_null_error() {
    let body = json!({
        "id": "resp_3",
        "status": "completed",
        "error": {"code": "invalid_request", "message": "bad input"},
        "output": [message_item(&["should never complete"]),],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::ProviderError {
            code: Some("invalid_request".to_owned()),
            message: Some("bad input".to_owned()),
        })
    );
}

#[test]
fn classify_treats_null_error_field_as_no_error() {
    let mut body = completed_body(json!([message_item(&["clean"])]));
    if let Some(object) = body.as_object_mut() {
        object.insert("error".to_owned(), json!(null));
    }
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "clean");
}

#[test]
fn classify_never_completes_when_500_carries_completed_body() {
    let body = completed_body(json!([message_item(&["success words"])]));
    let outcome = classify_terminal(&receipt(500, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status: 500 })
    );
}

#[test]
fn classify_returns_http_error_with_extracted_fields_for_429_with_structured_error() {
    let body = json!({
        "error": {"code": "rate_limit_exceeded", "message": "slow down"},
        "trace": "ZZRAWZZZZ-secret-trace",
    });
    let outcome = classify_terminal(&receipt(429, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::HttpError {
            status: 429,
            code: Some("rate_limit_exceeded".to_owned()),
            message: Some("slow down".to_owned()),
        })
    );
    let display = format!("{outcome}");
    assert!(display.contains("429"));
    assert!(display.contains("rate_limit_exceeded"));
    assert!(!display.contains("ZZRAWZZZZ-secret-trace"));
}

#[test]
fn classify_returns_http_error_when_error_field_is_non_null_non_object() {
    let outcome = classify_terminal(&raw_receipt(503, b"{\"error\": \"boom\"}"));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::HttpError {
            status: 503,
            code: None,
            message: None,
        })
    );
}

#[test]
fn classify_returns_non_success_unstructured_when_error_absent() {
    let outcome = classify_terminal(&raw_receipt(502, b"{\"detail\": \"nope\"}"));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnstructured { status: 502 })
    );
}

#[test]
fn classify_returns_non_success_unparseable_when_body_is_not_json() {
    let outcome = classify_terminal(&raw_receipt(500, b"<html>502 bad gateway</html>"));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::NonSuccessUnparseable { status: 500 })
    );
}

#[test]
fn classify_returns_success_unconfirmed_for_non_200_success_codes() {
    for status in [201_u16, 202, 204] {
        let outcome = classify_terminal(&receipt(
            status,
            &completed_body(json!([message_item(&["x"])])),
        ));
        assert_eq!(
            outcome,
            TerminalOutcome::Indeterminate(Indeterminate::SuccessUnconfirmed { status }),
            "status {status} must be unconfirmed"
        );
    }
}

#[test]
fn classify_returns_redirect_receipt_for_307() {
    let outcome = classify_terminal(&raw_receipt(307, b""));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::Redirect { status: 307 })
    );
}

#[test]
fn classify_returns_payload_unparseable_for_malformed_json_on_200() {
    let outcome = classify_terminal(&raw_receipt(
        200,
        b"{\"status\": \"completed\", \"output\": [",
    ));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::PayloadUnparseable)
    );
}

#[test]
fn classify_returns_payload_unparseable_for_non_utf8_body_on_200() {
    let outcome = classify_terminal(&raw_receipt(200, &[0xff, 0xfe, 0x00]));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::PayloadUnparseable)
    );
}

#[test]
fn classify_returns_payload_not_object_for_array_body_on_200() {
    let outcome = classify_terminal(&raw_receipt(200, b"[1, 2, 3]"));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::PayloadNotObject)
    );
}

#[test]
fn classify_returns_missing_output_when_output_field_absent() {
    let outcome = classify_terminal(&receipt(200, &json!({"status": "completed"})));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::MissingOutput)
    );
}

#[test]
fn classify_returns_malformed_output_when_output_is_not_an_array() {
    let outcome = classify_terminal(&receipt(
        200,
        &json!({"status": "completed", "output": "text"}),
    ));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::MalformedOutput)
    );
}

#[test]
fn classify_returns_unsupported_item_when_item_type_unknown() {
    let body = completed_body(json!([
        message_item(&["before"]),
        json!({"type": "web_search_call", "id": "ws_1"}),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::UnsupportedItem {
            item_type: Some("web_search_call".to_owned()),
        })
    );
}

#[test]
fn classify_returns_unsupported_part_when_content_part_type_unknown() {
    let body = completed_body(json!([{
        "type": "message",
        "content": [
            {"type": "output_text", "text": "ok"},
            {"type": "image", "image": "base64data"},
        ],
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::UnsupportedPart {
            part_type: Some("image".to_owned()),
        })
    );
}

#[test]
fn classify_returns_message_content_not_array_when_content_is_scalar() {
    let body = completed_body(json!([{"type": "message", "content": "just words"}]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::MessageContentNotArray)
    );
}

#[test]
fn classify_returns_malformed_text_part_when_output_text_part_has_no_text() {
    let body = completed_body(json!([{
        "type": "message",
        "content": [{"type": "output_text"}],
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::MalformedTextPart)
    );
}

#[test]
fn classify_counts_raw_string_content_part_as_text() {
    let body = completed_body(json!([{
        "type": "message",
        "content": ["bare words"],
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "bare words");
}

#[test]
fn classify_counts_untyped_part_with_text_field_as_text() {
    let body = completed_body(json!([{
        "type": "message",
        "content": [{"text": "field words"}],
    }]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "field words");
}

#[test]
fn classify_carries_reasoning_summary_as_typed_non_effect_text() {
    let body = completed_body(json!([
        json!({
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "thinking hard"}],
        }),
        message_item(&["the answer"]),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "the answer");
    assert_eq!(
        completed.reasoning_summaries,
        vec!["thinking hard".to_owned()]
    );
}

#[test]
fn classify_falls_back_to_reasoning_content_when_summary_absent() {
    let body = completed_body(json!([
        json!({
            "type": "reasoning",
            "content": [{"type": "reasoning_text", "text": "raw reasoning"}],
        }),
        message_item(&["the answer"]),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(
        completed.reasoning_summaries,
        vec!["raw reasoning".to_owned()]
    );
}

#[test]
fn classify_ignores_malformed_reasoning_parts_without_gating_completion() {
    let body = completed_body(json!([
        json!({"type": "reasoning", "summary": [{"nope": 1}]}),
        message_item(&["the answer"]),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    let TerminalOutcome::Completed(completed) = outcome else {
        unreachable!("expected completed, got {outcome:?}");
    };
    assert_eq!(completed.assembled_text, "the answer");
    assert!(completed.reasoning_summaries.is_empty());
}

#[test]
fn classify_defect_wins_over_refusal_in_document_order() {
    let body = completed_body(json!([
        json!({
            "type": "message",
            "content": [{"type": "refusal", "refusal": "refused"}],
        }),
        json!({"type": "mystery_item"}),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Indeterminate(Indeterminate::UnsupportedItem {
            item_type: Some("mystery_item".to_owned()),
        })
    );
}

#[test]
fn classify_refusal_wins_over_calls() {
    let body = completed_body(json!([
        json!({
            "type": "message",
            "content": [{"type": "refusal", "refusal": "refused"}],
        }),
        json!({"type": "function_call", "call_id": "c1", "name": "tool", "arguments": "{}"}),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::KnownTerminalFailure(KnownTerminalFailure::Refusal {
            refusals: vec!["refused".to_owned()],
        })
    );
}

#[test]
fn classify_failure_display_never_echoes_raw_provider_body() {
    let body = json!({
        "status": "failed",
        "error": {"code": "server_error", "message": "upstream exploded"},
        "internal": "ZZBODYZZZZ-raw-provider-blob",
        "output": [],
    });
    let outcome = classify_terminal(&receipt(200, &body));
    let display = format!("{outcome}");
    assert!(display.contains("upstream exploded"));
    assert!(display.contains("server_error"));
    assert!(!display.contains("ZZBODYZZZZ-raw-provider-blob"));
}

#[test]
fn classify_completed_display_shows_only_assembled_text() {
    let body = completed_body(json!([message_item(&["final words"])]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(format!("{outcome}"), "completed: final words");
}

#[test]
fn classify_completed_terminal_fields_are_exact_for_multi_part_with_reasoning() {
    let body = completed_body(json!([
        json!({
            "type": "reasoning",
            "summary": [{"type": "summary_text", "text": "plan"}],
        }),
        message_item(&["alpha", "beta"]),
    ]));
    let outcome = classify_terminal(&receipt(200, &body));
    assert_eq!(
        outcome,
        TerminalOutcome::Completed(CompletedTerminal {
            response_id: Some("resp_1".to_owned()),
            text_parts: vec!["alpha".to_owned(), "beta".to_owned()],
            assembled_text: "alphabeta".to_owned(),
            reasoning_summaries: vec!["plan".to_owned()],
        })
    );
}
