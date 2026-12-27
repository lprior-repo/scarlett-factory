//! Synthetic unit fixtures for the native trace query. No live DB/API/provider
//! execution; the preview fixtures exercise the pinned trim/fill pipeline and the
//! request fixtures exercise the zod-aligned request contract and keyset cursor.
use super::cursor::{decode_base64url_lenient, encode_cursor, sha256_hex, stable_stringify};
use super::predicate::FIELD_NOT_ALLOWED;
use super::preview::{read_preview, truncate_preview};
use super::{
    AGGREGATED_ROOTS, GENERIC, NON_ENV_WHERE, Planned, ROOT_UNDEFINED, Rejection, TIME_RANGE_ORDER,
    parse_query,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

fn valid_body() -> Value {
    json!({
        "rootSource": "legacy",
        "timeRange": {"from": "2024-01-01T00:00:00.000Z", "to": "2024-01-02T00:00:00.000Z"},
    })
}

fn parse(body: &Value) -> Result<super::Plan, Rejection> {
    parse_query(Some(body))
}

#[test]
fn binding_treats_the_explicit_legacy_source_as_the_default() {
    let mut body = valid_body();
    let first = parse(&body).expect("valid");
    body.as_object_mut().expect("object").remove("rootSource");
    let second = parse(&body).expect("valid");
    assert_eq!(first.binding, second.binding);
    assert_eq!(first.binding.len(), 64);
}

#[test]
fn stable_stringify_sorts_object_keys() {
    assert_eq!(
        stable_stringify(&json!({"b": 1, "a": 2})),
        "{\"a\":2,\"b\":1}"
    );
}

#[test]
fn missing_root_reports_undefined_at_root_path() {
    let err = parse_query(None).expect_err("absent root");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(issues[0].path, Vec::<Value>::new());
            assert_eq!(issues[0].message, ROOT_UNDEFINED);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn missing_time_range_reports_field_issue_first() {
    let err = parse_query(Some(&json!({}))).expect_err("empty body invalid");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(issues[0].path, vec![Value::from("timeRange")]);
            assert_eq!(issues[0].message, GENERIC);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn root_source_wrong_type_is_root_source_issue() {
    let mut body = valid_body();
    body["rootSource"] = json!(42);
    let err = parse(&body).expect_err("typed rootSource");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(issues[0].path, vec![Value::from("rootSource")]);
            assert_eq!(
                issues[0].message,
                "Invalid option: expected one of \"legacy\"|\"aggregated\"",
            );
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn unrecognized_top_level_key_reports_root_path() {
    let mut body = valid_body();
    body.as_object_mut()
        .unwrap()
        .insert("bogus".into(), json!(1));
    let err = parse(&body).expect_err("unrecognized key");
    match err {
        Rejection::Validation(issues) => assert!(issues.iter().any(|i| i.path.is_empty())),
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn from_not_before_to_is_rejected() {
    let mut body = valid_body();
    body["timeRange"] =
        json!({"from": "2024-01-02T00:00:00.000Z", "to": "2024-01-01T00:00:00.000Z"});
    let err = parse(&body).expect_err("reversed range");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(issues[0].path, vec![Value::from("timeRange")]);
            assert_eq!(issues[0].message, TIME_RANGE_ORDER);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn pagination_rejects_unrecognized_keys() {
    let mut body = valid_body();
    body["pagination"] = json!({"page": 0, "perPage": 10, "unexpected": true});
    let err = parse(&body).expect_err("strict pagination object");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].path, vec![Value::from("pagination")]);
            assert_eq!(issues[0].message, GENERIC);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn environment_equality_is_supported_and_cursor_round_trips() {
    let mut body = valid_body();
    body["where"] =
        json!({"op": "eq", "left": {"path": "environment"}, "right": {"literal": "prod"}});
    let plan = parse(&body).expect("env eq supported");
    match &plan.planned {
        Some(Planned::Comparison {
            field,
            operator,
            value,
        }) => {
            assert_eq!(field, "environment");
            assert_eq!(operator, "eq");
            assert_eq!(value, &json!("prod"));
        }
        other => panic!("expected env comparison, got {other:?}"),
    }

    let cursor = encode_cursor(&plan.binding, json!("2024-01-01T12:00:00.000Z"), "trace-1");
    body["page"] = json!({"after": cursor});
    let replayed = parse(&body).expect("cursor matches binding");
    assert_eq!(replayed.cursor_trace.as_deref(), Some("trace-1"));
    assert_eq!(
        replayed.cursor_sort.as_deref(),
        Some("2024-01-01T12:00:00.000Z")
    );
}

#[test]
fn spans_relation_plans_and_binds_the_child_literal() {
    let mut body = valid_body();
    body["where"] = json!({"spans": {"some": {
        "op": "eq", "left": {"path": "name"}, "right": {"literal": "Chat Span"}
    }}});
    let plan = parse(&body).expect("spans.some name eq executable");
    match &plan.planned {
        Some(Planned::Relation {
            collection,
            quantifier,
            predicate,
        }) => {
            assert_eq!(collection, "spans");
            assert_eq!(quantifier, "some");
            match predicate.as_ref() {
                Planned::Comparison { field, value, .. } => {
                    assert_eq!(field, "name");
                    assert_eq!(value, &json!("Chat Span"));
                }
                other => panic!("child plan {other:?}"),
            }
        }
        other => panic!("relation plan {other:?}"),
    }
    // The binding covers the whole planned tree, so a changed child literal or
    // quantifier conflicts with a cursor issued for the original query.
    let baseline = parse(&valid_body()).expect("no where");
    assert_ne!(plan.binding, baseline.binding);
    body["where"] = json!({"spans": {"none": {
        "op": "eq", "left": {"path": "name"}, "right": {"literal": "Chat Span"}
    }}});
    let flipped = parse(&body).expect("spans.none name eq executable");
    assert_ne!(flipped.binding, plan.binding);
    body["where"] = json!({"spans": {"some": {
        "op": "eq", "left": {"path": "${name}"}, "right": {"literal": "Chat Span"}
    }}});
    let normalized = parse(&body).expect("template path normalizes");
    assert_eq!(normalized.binding, plan.binding);
}

#[test]
fn relation_child_span_id_is_rejected_at_the_child_path() {
    let mut body = valid_body();
    body["where"] = json!({"spans": {"some": {"op": "exists", "path": "spanId"}}});
    let err = parse(&body).expect_err("spanId absent from the trace registry");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(
                issues[0].path,
                vec![
                    Value::from("where"),
                    Value::from("spans"),
                    Value::from("some"),
                    Value::from("path")
                ]
            );
            assert_eq!(issues[0].message, FIELD_NOT_ALLOWED);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn deferred_relation_children_stay_unsupported_not_rejected() {
    let mut body = valid_body();
    body["where"] = json!({"scores": {"some": {
        "op": "eq", "left": {"path": "scorerId"}, "right": {"literal": "judge"}
    }}});
    let err = parse(&body).expect_err("scores relation deferred");
    match err {
        Rejection::Unsupported(message) => assert_eq!(message, NON_ENV_WHERE),
        other => panic!("expected unsupported, got {other:?}"),
    }

    let mut body = valid_body();
    body["where"] = json!({"spans": {"some": {
        "op": "matches", "left": {"path": "name"}, "right": {"literal": "hello"}
    }}});
    let err = parse(&body).expect_err("spans matches deferred");
    match err {
        Rejection::Unsupported(message) => assert_eq!(message, NON_ENV_WHERE),
        other => panic!("expected unsupported, got {other:?}"),
    }
}

#[test]
fn relation_child_unknown_field_uses_the_child_registry_path() {
    let mut body = valid_body();
    body["where"] = json!({"spans": {"some": {
        "op": "eq", "left": {"path": "bogus"}, "right": {"literal": "x"}
    }}});
    let err = parse(&body).expect_err("unknown child field");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(
                issues[0].path,
                vec![
                    Value::from("where"),
                    Value::from("spans"),
                    Value::from("some"),
                    Value::from("left"),
                    Value::from("path")
                ]
            );
            assert_eq!(issues[0].message, FIELD_NOT_ALLOWED);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn environment_and_relation_conjunction_stays_executable() {
    let mut body = valid_body();
    body["where"] = json!({"op": "and", "args": [
        {"op": "eq", "left": {"path": "environment"}, "right": {"literal": "local"}},
        {"spans": {"some": {"op": "exists", "path": "error"}}}
    ]});
    let plan = parse(&body).expect("executable conjunction");
    match &plan.planned {
        Some(Planned::Boolean { args, .. }) => assert_eq!(args.len(), 2),
        other => panic!("expected boolean, got {other:?}"),
    }
}

#[test]
fn root_span_id_is_absent_from_the_trace_registry() {
    let mut body = valid_body();
    body["where"] = json!({"op": "eq", "left": {"path": "spanId"}, "right": {"literal": "s1"}});
    let err = parse(&body).expect_err("spanId absent at root");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(
                issues[0].path,
                vec![Value::from("where"), "left".into(), "path".into()]
            );
            assert_eq!(issues[0].message, FIELD_NOT_ALLOWED);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn mismatched_cursor_binding_is_conflict() {
    let mut body = valid_body();
    body["where"] =
        json!({"op": "eq", "left": {"path": "environment"}, "right": {"literal": "prod"}});
    let plan = parse(&body).expect("env eq supported");
    let other_binding = sha256_hex("different-material");
    let cursor = encode_cursor(&other_binding, json!("2024-01-01T12:00:00.000Z"), "trace-1");
    body["page"] = json!({"after": cursor});
    let err = parse(&body).expect_err("binding mismatch");
    assert!(matches!(err, Rejection::CursorConflict));
    assert_eq!(plan.binding.len(), 64);
}

#[test]
fn non_string_sort_value_for_started_at_is_malformed() {
    let mut body = valid_body();
    let plan = parse(&body).expect("valid");
    let cursor = encode_cursor(&plan.binding, json!(12345), "trace-1");
    body["page"] = json!({"after": cursor});
    let err = parse(&body).expect_err("numeric sort for startedAt");
    assert!(matches!(err, Rejection::CursorMalformed));
}

#[test]
fn aggregated_root_is_unsupported() {
    let mut body = valid_body();
    body["rootSource"] = json!("aggregated");
    let err = parse(&body).expect_err("aggregated root");
    match err {
        Rejection::Unsupported(message) => assert_eq!(message, AGGREGATED_ROOTS),
        other => panic!("expected unsupported, got {other:?}"),
    }
}

#[test]
fn valid_pinned_field_entity_name_is_unsupported_not_rejected() {
    let mut body = valid_body();
    body["where"] =
        json!({"op": "eq", "left": {"path": "entityName"}, "right": {"literal": "agent"}});
    let err = parse(&body).expect_err("entityName eq unsupported");
    match err {
        Rejection::Unsupported(message) => assert_eq!(message, NON_ENV_WHERE),
        other => panic!("expected unsupported, got {other:?}"),
    }
}

#[test]
fn unrecognized_where_field_is_rejected_at_path() {
    let mut body = valid_body();
    body["where"] = json!({"op": "eq", "left": {"path": "bogusField"}, "right": {"literal": "x"}});
    let err = parse(&body).expect_err("unknown field");
    match err {
        Rejection::Validation(issues) => {
            assert_eq!(
                issues[0].path,
                vec![Value::from("where"), "left".into(), "path".into()]
            );
            assert_eq!(issues[0].message, FIELD_NOT_ALLOWED);
        }
        other => panic!("expected validation, got {other:?}"),
    }
}

#[test]
fn trace_body_budget_covers_json_escaping_at_the_exact_boundary() {
    use super::{MAX_TRACE_BYTES, Reply, encode_page};

    let raw = Value::String("x".repeat(MAX_TRACE_BYTES - 2));
    let Ok(Reply::Encoded(bytes)) = encode_page(&raw) else {
        panic!("an exactly fitting encoded response must succeed");
    };
    assert_eq!(bytes.len(), MAX_TRACE_BYTES);
    let raw = Value::String("\0".repeat(MAX_TRACE_BYTES / 6 + 1));
    let Ok(Reply::Json(status, body)) = encode_page(&raw) else {
        panic!("a response that grows beyond the budget after escaping must fail");
    };
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "TRACE_QUERY_RESOURCE_LIMIT");
}

#[test]
fn base64url_round_trips_and_lenient_decode_ignores_junk() {
    let encoded = URL_SAFE_NO_PAD.encode(b"{\"version\":1}");
    assert_eq!(
        decode_base64url_lenient(&encoded).as_deref(),
        Some(b"{\"version\":1}".as_slice())
    );
    assert!(decode_base64url_lenient(&format!("!!{encoded}")).is_some());
}

// Synthetic read-side preview fixtures; no live DB/API/provider execution.
#[test]
fn stored_preview_is_trimmed_without_truncation() {
    let got = read_preview(Some(&json!("  hello world  ")), &Value::Null);
    assert_eq!(got, json!("hello world"));
    // The supplied branch does not cap length.
    let long = "x".repeat(150);
    let got = read_preview(Some(&json!(long.clone())), &Value::Null);
    assert_eq!(got, json!(long));
}

#[test]
fn whitespace_only_stored_preview_is_null() {
    let got = read_preview(Some(&json!("   \t\n ")), &Value::Null);
    assert_eq!(got, Value::Null);
}

#[test]
fn missing_preview_fills_from_string_payload_with_ellipsis() {
    let payload = json!("a".repeat(150));
    let got = read_preview(None, &payload);
    assert_eq!(got, json!(format!("{}…", "a".repeat(100))));
}

#[test]
fn short_string_payload_preview_is_not_truncated() {
    let got = read_preview(None, &json!("short body"));
    assert_eq!(got, json!("short body"));
}

#[test]
fn message_list_preview_uses_last_user_message() {
    let payload = json!({"messages": [
        {"role": "system", "content": "sys"},
        {"role": "user", "content": "first"},
        {"role": "user", "content": "  second  "}
    ]});
    let got = read_preview(None, &payload);
    assert_eq!(got, json!("second"));
}

#[test]
fn message_list_falls_back_to_last_non_system_message() {
    let payload = json!({"messages": [
        {"role": "system", "content": "sys"},
        {"role": "assistant", "content": "assistant text"}
    ]});
    let got = read_preview(None, &payload);
    assert_eq!(got, json!("assistant text"));
}

#[test]
fn object_text_field_preview_is_trimmed() {
    let got = read_preview(None, &json!({"text": "  body text  "}));
    assert_eq!(got, json!("body text"));
}

#[test]
fn object_message_field_preview_used_when_text_absent() {
    let got = read_preview(None, &json!({"message": "msg body"}));
    assert_eq!(got, json!("msg body"));
}

#[test]
fn signal_preview_is_labelled_by_tag() {
    let payload = json!({"__isCreatedSignal": true, "type": "tool", "tagName": "skill", "attributes": {"name": "search"}, "contents": "did thing"});
    let got = read_preview(None, &payload);
    assert_eq!(got, json!("Skill search: did thing"));
}

#[test]
fn jsonb_payload_falls_back_to_compact_json() {
    let got = read_preview(None, &json!({"b": 1, "a": 2}));
    assert_eq!(got, json!("{\"b\":1,\"a\":2}"));
}

#[test]
fn truncate_preview_cuts_before_high_surrogate() {
    // 99 ASCII chars then one astral char: UTF-16 index 99 is a high surrogate.
    let text = format!("{}😀", "a".repeat(99));
    let got = truncate_preview(&text, 100).expect("truncated");
    assert_eq!(got, format!("{}…", "a".repeat(99)));
}

#[test]
fn truncate_preview_empty_after_trim_is_none() {
    assert_eq!(truncate_preview("   ", 100), None);
}
