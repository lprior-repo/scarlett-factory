use super::stream::{fabro_frame, fabro_page, mastra_frame};
use chrono::{TimeZone, Utc};
use scarlett_runtime::api_runs::{FailureReason, ItemBody, RunStatus, StreamItem};
use serde_json::json;
use uuid::Uuid;

fn run() -> Uuid {
    Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef)
}

fn at() -> chrono::DateTime<Utc> {
    Utc.timestamp_millis_opt(1_700_000_000_123)
        .single()
        .unwrap_or_default()
}

fn lifecycle(seq: u64, status: RunStatus) -> StreamItem {
    StreamItem {
        run: run(),
        seq,
        recorded_at: at(),
        body: ItemBody::Lifecycle { status },
    }
}

fn record(seq: u64) -> StreamItem {
    StreamItem {
        run: run(),
        seq,
        recorded_at: at(),
        body: ItemBody::Record {
            execution: 0,
            seq: 4,
            origin: "engine".to_owned(),
            body: json!({"k": 1}),
        },
    }
}

const RUN: &str = "014D2PF2DBSQQG28T5CY4TQKFF";

#[test]
fn fabro_lifecycle_frame_is_byte_exact() {
    let frame = fabro_frame(&lifecycle(2, RunStatus::Succeeded), None);
    let expected = format!(
        "data: {{\"run_id\":\"{RUN}\",\"stream_seq\":2,\"kind\":\"platform\",\"id\":\"2\",\"recorded_at\":1700000000123,\"item\":{{\"seq\":2,\"recorded_at\":1700000000123,\"record\":{{\"kind\":\"run.lifecycle\",\"transition\":\"succeeded\",\"status\":{{\"kind\":\"succeeded\",\"reason\":\"completed\"}}}}}}}}\n\n"
    );
    assert_eq!(&frame[..], expected.as_bytes());
}

#[test]
fn fabro_failure_reasons_and_record_items() {
    let cancelled = fabro_frame(&lifecycle(3, RunStatus::Failed(FailureReason::Cancelled)), None);
    assert!(String::from_utf8_lossy(&cancelled).contains(
        "\"transition\":\"failed\",\"status\":{\"kind\":\"failed\",\"reason\":\"cancelled\"}"
    ));
    let item = fabro_frame(&record(5), None);
    assert!(std::str::from_utf8(&item).unwrap().contains(
        "\"record\":{\"kind\":\"flow.record\",\"execution\":0,\"seq\":4,\"origin\":\"engine\",\"body\":{\"k\":1}}"
    ));
}

#[test]
fn fabro_page_carries_the_contract_version_and_no_total() {
    let page = fabro_page(&[lifecycle(1, RunStatus::Running)], true, None).unwrap();
    assert_eq!(page["event_contract_version"], 6);
    assert_eq!(page["meta"], json!({"has_more": true}));
    assert_eq!(page["data"][0]["stream_seq"], 1);
    assert_eq!(page["data"][0]["item"]["record"]["status"], json!({"kind": "running"}));
}

#[test]
fn mastra_chunks_are_record_separated_json() {
    let start = mastra_frame(&lifecycle(1, RunStatus::Running), None).unwrap();
    let expected = format!(
        "{{\"type\":\"workflow-start\",\"runId\":\"{RUN}\",\"from\":\"WORKFLOW\",\"payload\":{{\"runId\":\"{RUN}\"}},\"index\":0}}\u{1e}"
    );
    assert_eq!(&start[..], expected.as_bytes());
    let done = mastra_frame(&lifecycle(4, RunStatus::Succeeded), None).unwrap();
    assert!(std::str::from_utf8(&done).unwrap().contains(
        "\"type\":\"workflow-finish\""
    ) && std::str::from_utf8(&done).unwrap().contains("\"workflowStatus\":\"success\""));
    let canceled = mastra_frame(&lifecycle(5, RunStatus::Failed(FailureReason::Cancelled)), None).unwrap();
    assert!(std::str::from_utf8(&canceled).unwrap().contains("\"type\":\"workflow-canceled\",\"runId\":"));
    assert_eq!(mastra_frame(&record(2), None), None);
}
