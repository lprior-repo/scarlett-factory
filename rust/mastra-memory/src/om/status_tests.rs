use serde_json::{Value, json};

use super::error::OmError;
use super::record::ObservationalMemoryRecord;
use super::status::{StatusInput, om_status_part};

fn record(id: &str, generation_count: i64) -> ObservationalMemoryRecord {
    ObservationalMemoryRecord {
        id: id.to_owned(),
        scope: "thread".to_owned(),
        thread_id: None,
        resource_id: "res".to_owned(),
        created_at_ms: 0,
        updated_at_ms: 0,
        last_observed_at_ms: None,
        origin_type: "initial".to_owned(),
        generation_count,
        active_observations: String::new(),
        buffered_observation_chunks: None,
        buffered_observations: None,
        buffered_observation_tokens: None,
        buffered_reflection: None,
        buffered_reflection_tokens: None,
        buffered_reflection_input_tokens: None,
        reflected_observation_line_count: None,
        total_tokens_observed: 0,
        observation_token_count: 0,
        pending_message_tokens: 0,
        is_reflecting: false,
        is_observing: false,
        is_buffering_observation: false,
        is_buffering_reflection: false,
        last_buffered_at_tokens: 0,
        last_buffered_at_time_ms: None,
        config: json!({}),
        metadata: None,
        observed_message_ids: None,
        observed_timezone: None,
        superseded_by: None,
    }
}

fn input(
    pending_tokens: i64,
    threshold: f64,
    effective_observation_threshold: f64,
    current_observation_tokens: i64,
    buffer_activation: f64,
    message_tokens_max: f64,
) -> StatusInput {
    StatusInput {
        pending_tokens,
        threshold,
        effective_observation_threshold,
        current_observation_tokens,
        buffer_activation,
        message_tokens_max,
    }
}

fn serialized(value: &Value) -> String {
    value.to_string()
}

#[test]
fn no_chunks_matches_node_payload_bytes_with_thread_id() -> Result<(), OmError> {
    let r = record("r1", 0);
    let part = om_status_part(
        &r,
        Some("t1"),
        3,
        &input(500, 1000.0, 4000.0, 120, 0.8, 1000.0),
    )?;
    assert_eq!(
        serialized(&part),
        r#"{"type":"data-om-status","data":{"windows":{"active":{"messages":{"tokens":500,"threshold":1000},"observations":{"tokens":120,"threshold":4000}},"buffered":{"observations":{"chunks":0,"messageTokens":0,"projectedMessageRemoval":0,"observationTokens":0,"status":"idle"},"reflection":{"inputObservationTokens":0,"observationTokens":0,"status":"idle"}}},"recordId":"r1","threadId":"t1","stepNumber":3,"generationCount":0},"transient":true}"#,
    );
    Ok(())
}

#[test]
fn running_chunks_without_thread_id_omit_the_key() -> Result<(), OmError> {
    let mut r = record("r2", 2);
    r.buffered_observation_chunks = Some(json!([
        { "id": "c1", "tokenCount": 40, "messageTokens": 300 },
        { "id": "c2", "tokenCount": 35, "messageTokens": 2000 }
    ]));
    r.is_buffering_observation = true;
    r.buffered_reflection = Some("x".to_owned());
    r.buffered_reflection_tokens = Some(9);
    r.buffered_reflection_input_tokens = Some(77);
    let part = om_status_part(&r, None, 7, &input(2100, 1000.0, 4000.0, 900, 0.8, 1000.0))?;
    assert_eq!(
        serialized(&part),
        r#"{"type":"data-om-status","data":{"windows":{"active":{"messages":{"tokens":2100,"threshold":1000},"observations":{"tokens":900,"threshold":4000}},"buffered":{"observations":{"chunks":2,"messageTokens":2100,"projectedMessageRemoval":300,"observationTokens":75,"status":"running"},"reflection":{"inputObservationTokens":77,"observationTokens":9,"status":"complete"}}},"recordId":"r2","stepNumber":7,"generationCount":2},"transient":true}"#,
    );
    Ok(())
}

#[test]
fn string_chunks_complete_match_node_payload_bytes() -> Result<(), OmError> {
    let mut r = record("r3", 1);
    r.buffered_observation_chunks = Some(json!(
        "[{\"id\":\"c9\",\"tokenCount\":10.5,\"messageTokens\":0}]"
    ));
    let part = om_status_part(
        &r,
        Some("t3"),
        1,
        &input(0, 1000.0, 4000.0, 0, 1500.0, 1000.0),
    )?;
    assert_eq!(
        serialized(&part),
        r#"{"type":"data-om-status","data":{"windows":{"active":{"messages":{"tokens":0,"threshold":1000},"observations":{"tokens":0,"threshold":4000}},"buffered":{"observations":{"chunks":1,"messageTokens":0,"projectedMessageRemoval":0,"observationTokens":10.5,"status":"complete"},"reflection":{"inputObservationTokens":0,"observationTokens":0,"status":"idle"}}},"recordId":"r3","threadId":"t3","stepNumber":1,"generationCount":1},"transient":true}"#,
    );
    Ok(())
}

#[test]
fn null_chunk_token_fields_read_as_zero() -> Result<(), OmError> {
    let mut r = record("r4", 0);
    r.buffered_observation_chunks =
        Some(json!([{ "id": "c", "tokenCount": null, "messageTokens": null }]));
    let part = om_status_part(&r, Some("t4"), 0, &input(10, 100.0, 200.0, 5, 0.5, 100.0))?;
    assert_eq!(
        serialized(&part),
        r#"{"type":"data-om-status","data":{"windows":{"active":{"messages":{"tokens":10,"threshold":100},"observations":{"tokens":5,"threshold":200}},"buffered":{"observations":{"chunks":1,"messageTokens":0,"projectedMessageRemoval":0,"observationTokens":0,"status":"complete"},"reflection":{"inputObservationTokens":0,"observationTokens":0,"status":"idle"}}},"recordId":"r4","threadId":"t4","stepNumber":0,"generationCount":0},"transient":true}"#,
    );
    Ok(())
}
