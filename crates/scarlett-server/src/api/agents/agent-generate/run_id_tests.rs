use super::*;
use axum::body::to_bytes;

fn message_ids(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .filter(|event| event["type"] != "error")
        .filter_map(|event| event.pointer("/payload/messageId").and_then(Value::as_str))
        .collect()
}

#[test]
fn request_run_id_preserves_valid_opaque_strings() {
    let supplied = "run/opaque ?#%";
    assert_eq!(request_run_id(&json!({"runId":supplied})), Ok(supplied.to_owned()));
    for invalid in ["", "  ", "with\ncontrol", &"x".repeat(257)] {
        assert!(request_run_id(&json!({"runId":invalid})).is_err(), "{invalid:?}");
    }
}

#[test]
fn request_run_id_rejects_non_string_values() {
    for (value, kind) in [
        (json!(null), "null"),
        (json!(false), "boolean"),
        (json!(17), "number"),
        (json!([]), "array"),
        (json!({}), "object"),
    ] {
        assert_eq!(
            request_run_id(&json!({"runId":value})),
            Err(format!("Invalid input: expected string, received {kind}"))
        );
    }
}

#[test]
fn request_run_id_generates_distinct_values_when_omitted() {
    let first = request_run_id(&json!({})).expect("omitted run ID generates a UUID");
    let second = request_run_id(&json!({})).expect("omitted run ID generates a UUID");
    assert!(!first.is_empty());
    assert_ne!(first, second);
    assert!(uuid::Uuid::parse_str(&first).is_ok());
}

#[tokio::test]
async fn omitted_run_ids_produce_distinct_synthetic_wire_values() {
    let first = request_run_id(&json!({})).expect("first request gets a run ID");
    let second = request_run_id(&json!({})).expect("second request gets a run ID");
    let first_response = stream_events::missing_key_stream_error(
        &[],
        "agent",
        "provider",
        "model",
        "missing key",
        &first,
        &HeaderMap::new(),
    );
    let second_response = stream_events::missing_key_stream_error(
        &[],
        "agent",
        "provider",
        "model",
        "missing key",
        &second,
        &HeaderMap::new(),
    );
    let first_body = to_bytes(first_response.into_body(), 16_384)
        .await
        .expect("first synthetic stream body is readable");
    let second_body = to_bytes(second_response.into_body(), 16_384)
        .await
        .expect("second synthetic stream body is readable");
    let extract_run_ids = |bytes: &[u8]| -> Result<Vec<String>, Box<dyn std::error::Error>> {
        Ok(std::str::from_utf8(bytes)?
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter(|line| *line != "[DONE]")
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .filter_map(|event| event["runId"].as_str().map(str::to_owned))
            .collect())
    };
    assert_eq!(
        extract_run_ids(&first_body).expect("first event stream parses"),
        vec![first.clone(); 5]
    );
    assert_eq!(
        extract_run_ids(&second_body).expect("second event stream parses"),
        vec![second.clone(); 5]
    );
    assert_ne!(first, second);
}

#[tokio::test]
async fn synthesized_provider_error_repeats_supplied_run_id_in_every_wire_event() {
    let run_id = "opaque / run";
    let response = stream_events::missing_key_stream_error(
        &[],
        "agent",
        "provider",
        "model",
        "missing key",
        run_id,
        &HeaderMap::new(),
    );
    let body = to_bytes(response.into_body(), 16_384)
        .await
        .expect("synthetic stream body is readable");
    let text = std::str::from_utf8(&body).expect("synthetic event stream is UTF-8");
    let events = text
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()
        .expect("all synthetic events are JSON");
    assert_eq!(events.len(), 5);
    assert!(events.iter().all(|event| event["runId"] == run_id));
    for (event, kind) in
        events
            .iter()
            .zip(["start", "step-start", "error", "step-finish", "finish"])
    {
        assert_eq!(event["type"], kind);
        if kind == "error" {
            assert!(event["payload"].get("messageId").is_none());
        }
    }
    let ids = message_ids(&events);
    assert_eq!(ids.len(), 4);
    assert!(ids.iter().all(|id| *id == ids[0]));
    assert_eq!(ids[0].len(), 36);
    assert!(uuid::Uuid::parse_str(ids[0]).is_ok());
}

#[tokio::test]
async fn synthetic_error_streams_generate_distinct_message_ids_per_response() {
    let response = |run_id: &str| {
        stream_events::missing_key_stream_error(
            &[],
            "agent",
            "provider",
            "model",
            "missing key",
            run_id,
            &HeaderMap::new(),
        )
    };
    let first = to_bytes(response("r1").into_body(), 16_384)
        .await
        .expect("first synthetic stream body is readable");
    let second = to_bytes(response("r2").into_body(), 16_384)
        .await
        .expect("second synthetic stream body is readable");
    let ids = |bytes: &[u8]| -> Vec<String> {
        std::str::from_utf8(bytes)
            .expect("synthetic event stream is UTF-8")
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter(|line| *line != "[DONE]")
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter_map(|event| {
                event
                    .pointer("/payload/messageId")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    };
    let first = ids(&first);
    let second = ids(&second);
    assert_eq!(first.len(), 4);
    assert_eq!(second.len(), 4);
    assert!(first.iter().all(|id| id == &first[0]));
    assert!(second.iter().all(|id| id == &second[0]));
    assert_ne!(first[0], second[0]);
}
