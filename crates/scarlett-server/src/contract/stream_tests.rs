use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use super::stream::{Encoding, run_api_frame, run_api_page, follow_response, agent_api_frame};
use chrono::{TimeZone, Utc};
use http_body_util::BodyExt;
use scarlett_runtime::api_runs::{
    EventSource, EventSubscription, FailureReason, FollowConfig, FollowFrom, Following, ItemBody,
    RunStatus, SourceError, StreamItem, StreamPage, StreamPageRequest, follow,
};
use scarlett_scrub::{MARKER, Policy, Redactor};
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
fn run_api_lifecycle_frame_is_byte_exact() {
    let frame = run_api_frame(&lifecycle(2, RunStatus::Succeeded), None);
    let expected = format!(
        "data: {{\"run_id\":\"{RUN}\",\"stream_seq\":2,\"kind\":\"platform\",\"id\":\"2\",\"recorded_at\":1700000000123,\"item\":{{\"seq\":2,\"recorded_at\":1700000000123,\"record\":{{\"kind\":\"run.lifecycle\",\"transition\":\"succeeded\",\"status\":{{\"kind\":\"succeeded\",\"reason\":\"completed\"}}}}}}}}\n\n"
    );
    assert_eq!(&frame[..], expected.as_bytes());
}

#[test]
fn run_api_failure_reasons_and_record_items() {
    let cancelled = run_api_frame(
        &lifecycle(3, RunStatus::Failed(FailureReason::Cancelled)),
        None,
    );
    assert!(String::from_utf8_lossy(&cancelled).contains(
        "\"transition\":\"failed\",\"status\":{\"kind\":\"failed\",\"reason\":\"cancelled\"}"
    ));
    let item = run_api_frame(&record(5), None);
    assert!(std::str::from_utf8(&item).unwrap().contains(
        "\"record\":{\"kind\":\"flow.record\",\"execution\":0,\"seq\":4,\"origin\":\"engine\",\"body\":{\"k\":1}}"
    ));
    let page = run_api_page(&[record(5), lifecycle(6, RunStatus::Succeeded)], false, None)
        .expect("event page");
    assert!(String::from_utf8_lossy(&item).contains("\"log_id\":\"execution 0\""));
    assert_eq!(page["data"][0]["item"]["log_id"], "execution 0");
    assert!(page["data"][1]["item"].get("log_id").is_none());
}

#[test]
fn run_api_log_identifier_round_trips_from_event_page() {
    use scarlett_runtime::api_runs::run_logs::LogId;

    let page = run_api_page(&[record(5)], false, None).expect("event page");
    let text = page["data"][0]["item"]["log_id"].as_str().expect("log identifier");
    assert_eq!(text, "execution 0");
    let id: LogId = text.parse().expect("canonical identifier");
    assert_eq!(id, LogId::Execution(0));
    assert_eq!(id.to_string(), text);
    for invalid in ["execution 00", "execution +0", "execution 4294967296", "unknown"] {
        assert!(invalid.parse::<LogId>().is_err());
    }
}

#[test]
fn run_api_page_carries_the_contract_version_and_no_total() {
    let page = run_api_page(&[lifecycle(1, RunStatus::Running)], true, None).unwrap();
    assert_eq!(page["event_contract_version"], 6);
    assert_eq!(page["meta"], json!({"has_more": true}));
    assert_eq!(page["data"][0]["stream_seq"], 1);
    assert_eq!(
        page["data"][0]["item"]["record"]["status"],
        json!({"kind": "running"})
    );
}

#[test]
fn agent_api_chunks_are_record_separated_json() {
    let start = agent_api_frame(&lifecycle(1, RunStatus::Running), None);
    let start_str = String::from_utf8_lossy(&start).to_string();
    assert!(start_str.contains("\"type\":\"workflow-start\""));
    assert!(start_str.contains(&format!("\"payload\":{{\"workflowId\":\"{RUN}\"}}")));
    assert!(start_str.ends_with('\u{1e}'));
    let done = agent_api_frame(&lifecycle(4, RunStatus::Succeeded), None);
    let done_str = String::from_utf8_lossy(&done).to_string();
    assert!(done_str.contains("\"type\":\"workflow-finish\""));
    assert!(done_str.contains("\"workflowStatus\":\"success\""));
    assert!(done_str.contains("\"output\":"));
    assert!(done_str.contains("\"metadata\":{}"));
    let canceled = agent_api_frame(
        &lifecycle(5, RunStatus::Failed(FailureReason::Cancelled)),
        None,
    );
    assert!(
        String::from_utf8_lossy(&canceled).contains("\"type\":\"workflow-canceled\",\"runId\":")
    );
    let failed = agent_api_frame(
        &lifecycle(6, RunStatus::Failed(FailureReason::WorkflowError)),
        None,
    );
    let failed_str = String::from_utf8_lossy(&failed).to_string();
    assert!(failed_str.contains("\"workflowStatus\":\"failed\""));
    assert!(failed_str.contains("\"metadata\":"));
    let rec = agent_api_frame(&record(2), None);
    let rec_str = String::from_utf8_lossy(&rec).to_string();
    assert!(rec_str.contains("\"type\":\"workflow-step-output\""));
    assert!(rec_str.contains("\"output\":{\"k\":1}"));
}

const SECRET: &str = concat!("test", "-value", "-9384");

fn fail_config() -> FollowConfig {
    FollowConfig {
        poll: Duration::from_millis(1),
        ..FollowConfig::default()
    }
}

fn redactor() -> Redactor {
    Redactor::new(
        Policy::Secrets,
        [("SCARLETT_TEST_SECRET".to_owned(), SECRET.to_owned())],
    )
    .expect("redactor builds")
}

fn secret_record(seq: u64) -> StreamItem {
    StreamItem {
        run: run(),
        seq,
        recorded_at: at(),
        body: ItemBody::Record {
            execution: 0,
            seq: 0,
            origin: "engine".to_owned(),
            body: json!({"token": SECRET}),
        },
    }
}

#[test]
fn redactor_scrubs_secret_from_data_frames() {
    let redactor = redactor();
    let frame = run_api_frame(&secret_record(1), Some(&redactor));
    let text = String::from_utf8_lossy(&frame).to_string();
    assert!(!text.contains(SECRET), "secret leaked: {text}");
    assert!(text.contains(scarlett_scrub::MARKER));
    let body = text.trim_start_matches("data: ").trim_end().trim();
    let parsed: serde_json::Value = serde_json::from_str(body).expect("frame stays valid JSON");
    assert_eq!(parsed["stream_seq"], 1);
    assert_eq!(parsed["item"]["record"]["body"], json!({"token": MARKER}));
    assert!(!parsed.to_string().contains(SECRET));
    let agent_api = agent_api_frame(&secret_record(1), Some(&redactor));
    assert_eq!(agent_api.last(), Some(&super::stream::AGENT_API_SEPARATOR));
    let parsed: serde_json::Value =
        serde_json::from_slice(&agent_api[..agent_api.len() - 1]).expect("chunk stays valid JSON");
    assert_eq!(parsed["type"], "workflow-step-output");
    assert_eq!(parsed["payload"]["body"], json!({"token": MARKER}));
    assert_eq!(parsed["payload"]["output"], json!({"token": MARKER}));
    assert!(!parsed.to_string().contains(SECRET));
}

#[test]
fn redacted_run_api_page_has_the_exact_marker_shape() {
    let page = run_api_page(&[secret_record(1)], true, Some(&redactor())).unwrap();
    assert_eq!(page["event_contract_version"], 6);
    assert_eq!(page["meta"], json!({"has_more": true}));
    assert_eq!(page["data"].as_array().unwrap().len(), 1);
    assert_eq!(page["data"][0]["stream_seq"], 1);
    assert_eq!(
        page["data"][0]["item"]["record"]["body"],
        json!({"token": MARKER})
    );
    assert!(!page.to_string().contains(SECRET));
}

#[tokio::test]
async fn redactor_scrubs_secret_from_error_frames() {
    let following = follow(
        Failing {
            message: format!("upstream rejected token {SECRET}"),
            pages: std::sync::Mutex::new(0),
        },
        run(),
        FollowFrom::After(0),
        fail_config(),
    )
    .await
    .unwrap();
    let response = follow_response(following, Encoding::RunApiSse, Some(redactor()));
    let collected = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&collected).to_string();
    assert!(text.contains("\"error\":"), "expected error frame: {text}");
    assert!(
        !text.contains(SECRET),
        "secret leaked in error frame: {text}"
    );
    let frames: Vec<&str> = text
        .split("\n\n")
        .filter(|frame| !frame.is_empty())
        .collect();
    assert_eq!(frames.len(), 2, "{text}");
    let first: serde_json::Value =
        serde_json::from_str(frames[0].strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(first["stream_seq"], 1);
    assert_eq!(
        first["item"]["record"],
        json!({
            "kind": "flow.record",
            "execution": 0,
            "seq": 4,
            "origin": "engine",
            "body": {"k": 1}
        })
    );
    let error: serde_json::Value =
        serde_json::from_str(frames[1].strip_prefix("data: ").unwrap()).unwrap();
    assert_eq!(
        error,
        json!({
            "error": format!("event source: upstream rejected token {MARKER}"),
            "retryable": true
        })
    );
}

#[tokio::test]
async fn run_api_response_has_sse_headers() {
    let response = follow_response(closed_following().await, Encoding::RunApiSse, None);
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .unwrap(),
        "text/event-stream"
    );
    assert_eq!(
        response
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .unwrap(),
        "no-cache"
    );
}

async fn closed_following() -> Following {
    struct Empty;
    struct Watch;

    impl EventSubscription for Watch {
        fn changed(
            &mut self,
        ) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + '_>> {
            Box::pin(async { std::future::pending::<Result<(), SourceError>>().await })
        }
    }

    impl EventSource for Empty {
        type Subscription = Watch;

        fn subscribe(&self, _run: Uuid) -> Result<Watch, SourceError> {
            Ok(Watch)
        }

        fn read_page(
            &self,
            request: StreamPageRequest,
        ) -> Pin<Box<dyn Future<Output = Result<StreamPage, SourceError>> + Send + '_>> {
            Box::pin(async move {
                let items = if request.after == 0 {
                    vec![lifecycle(1, RunStatus::Succeeded)]
                } else {
                    Vec::new()
                };
                Ok(StreamPage {
                    items,
                    head: 1,
                    status: RunStatus::Succeeded,
                    has_more: false,
                })
            })
        }
    }

    follow(Empty, run(), FollowFrom::After(0), FollowConfig::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn head_started_follower_closes_without_delivering_replayed_items() {
    let following = follow(
        Fixture {
            fail_after_pages: false,
            pages: std::sync::Mutex::new(vec![
                StreamPage {
                    items: vec![record(1)],
                    head: 1,
                    status: RunStatus::Succeeded,
                    has_more: false,
                },
                StreamPage {
                    items: Vec::new(),
                    head: 1,
                    status: RunStatus::Succeeded,
                    has_more: false,
                },
            ]),
        },
        run(),
        FollowFrom::Head,
        fail_config(),
    )
    .await
    .unwrap();
    let response = follow_response(following, Encoding::RunApiSse, None);
    let collected = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&collected).to_string();
    assert!(
        text.is_empty(),
        "head-started finished run must close cleanly: {text}"
    );
}

#[tokio::test]
async fn terminal_item_is_delivered_before_the_stream_closes() {
    let following = closed_following().await;
    let response = follow_response(following, Encoding::RunApiSse, None);
    let collected = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&collected).to_string();
    assert!(text.contains("\"kind\":\"run.lifecycle\""), "{text}");
    assert!(text.contains("\"transition\":\"succeeded\""), "{text}");
}

struct Fixture {
    pages: std::sync::Mutex<Vec<StreamPage>>,
    fail_after_pages: bool,
}

struct Watch;

impl EventSubscription for Watch {
    fn changed(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SourceError>> + Send + '_>> {
        Box::pin(async { std::future::pending::<Result<(), SourceError>>().await })
    }
}

struct Failing {
    message: String,
    pages: std::sync::Mutex<usize>,
}

impl EventSource for Failing {
    type Subscription = Watch;

    fn subscribe(&self, _run: Uuid) -> Result<Watch, SourceError> {
        Ok(Watch)
    }

    fn read_page(
        &self,
        request: StreamPageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<StreamPage, SourceError>> + Send + '_>> {
        let mut served = self.pages.lock().unwrap();
        if *served == 0 {
            *served = 1;
            return Box::pin(async move {
                Ok(StreamPage {
                    items: vec![record(1)],
                    head: 1,
                    status: RunStatus::Running,
                    has_more: false,
                })
            });
        }
        let message = self.message.clone();
        Box::pin(async move {
            let _ = request;
            Err(SourceError::Failed(message))
        })
    }
}

impl EventSource for Fixture {
    type Subscription = Watch;

    fn subscribe(&self, _run: Uuid) -> Result<Watch, SourceError> {
        Ok(Watch)
    }

    fn read_page(
        &self,
        request: StreamPageRequest,
    ) -> Pin<Box<dyn Future<Output = Result<StreamPage, SourceError>> + Send + '_>> {
        Box::pin(async move {
            let mut pages = self.pages.lock().unwrap();
            if pages.is_empty() {
                return Err(if self.fail_after_pages {
                    SourceError::Failed("database unavailable".to_owned())
                } else {
                    SourceError::NotFound
                });
            }
            if request.after >= pages[0].head {
                return Ok(StreamPage {
                    items: Vec::new(),
                    head: request.after,
                    status: RunStatus::Succeeded,
                    has_more: false,
                });
            }
            Ok(pages.remove(0))
        })
    }
}

#[tokio::test]
async fn response_streams_replay_then_live_then_completes() {
    let source = Fixture {
        fail_after_pages: false,
        pages: std::sync::Mutex::new(vec![
            StreamPage {
                items: vec![record(1), record(2)],
                head: 4,
                status: RunStatus::Running,
                has_more: true,
            },
            StreamPage {
                items: vec![record(3), lifecycle(4, RunStatus::Succeeded)],
                head: 4,
                status: RunStatus::Succeeded,
                has_more: false,
            },
        ]),
    };
    let following = follow(source, run(), FollowFrom::After(0), FollowConfig::default())
        .await
        .unwrap();
    let response = follow_response(following, Encoding::RunApiSse, None);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    let seqs: Vec<u64> = text
        .split("\n\n")
        .filter(|frame| !frame.is_empty())
        .map(|frame| {
            let value: serde_json::Value =
                serde_json::from_str(frame.strip_prefix("data: ").unwrap()).unwrap();
            value["stream_seq"].as_u64().unwrap()
        })
        .collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
}

#[tokio::test]
async fn response_makes_source_failure_visible_and_retryable() {
    let source = Fixture {
        fail_after_pages: true,
        pages: std::sync::Mutex::new(vec![StreamPage {
            items: vec![record(1)],
            head: 2,
            status: RunStatus::Running,
            has_more: true,
        }]),
    };
    let following = follow(source, run(), FollowFrom::After(0), FollowConfig::default())
        .await
        .unwrap();
    let response = follow_response(following, Encoding::RunApiSse, None);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    let mut frames = text.split("\n\n").filter(|frame| !frame.is_empty());
    let first = frames.next().unwrap();
    assert!(first.contains("\"stream_seq\":1"));
    let error = frames.next().unwrap();
    assert!(error.contains("\"error\":"), "{error}");
    assert!(error.contains("\"retryable\":true"));
    assert!(frames.next().is_none());
}

#[tokio::test]
async fn terminal_status_without_item_surfaces_non_retryable_error_frame() {
    let source = Fixture {
        fail_after_pages: false,
        pages: std::sync::Mutex::new(vec![
            StreamPage {
                items: vec![record(1)],
                head: 1,
                status: RunStatus::Succeeded,
                has_more: false,
            },
            StreamPage {
                items: Vec::new(),
                head: 1,
                status: RunStatus::Succeeded,
                has_more: false,
            },
        ]),
    };
    let following = follow(source, run(), FollowFrom::After(0), fail_config())
        .await
        .unwrap();
    let response = follow_response(following, Encoding::RunApiSse, None);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    let mut frames = text.split("\n\n").filter(|frame| !frame.is_empty());
    assert!(frames.next().unwrap().contains("\"stream_seq\":1"));
    let error = frames.next().unwrap();
    assert!(
        error.contains("run finished before its terminal event was published"),
        "{error}"
    );
    assert!(error.contains("\"retryable\":false"));
    assert!(frames.next().is_none());
}

#[tokio::test]
async fn agent_api_response_emits_record_and_lifecycle_chunks() {
    let source = Fixture {
        fail_after_pages: false,
        pages: std::sync::Mutex::new(vec![StreamPage {
            items: vec![record(1), lifecycle(2, RunStatus::Succeeded)],
            head: 2,
            status: RunStatus::Succeeded,
            has_more: false,
        }]),
    };
    let following = follow(source, run(), FollowFrom::After(0), FollowConfig::default())
        .await
        .unwrap();
    let response = follow_response(following, Encoding::AgentApiChunks, None);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("workflow-step-output"), "{text}");
    assert!(text.contains("workflow-finish"), "{text}");
    assert!(text.ends_with('\u{1e}'));
    let chunks: Vec<&str> = text
        .split('\u{1e}')
        .filter(|chunk| !chunk.is_empty())
        .collect();
    assert_eq!(chunks.len(), 2);
    let step: serde_json::Value = serde_json::from_str(chunks[0]).unwrap();
    assert_eq!(step["type"], "workflow-step-output");
    assert_eq!(step["payload"]["output"], json!({"k": 1}));
    let finish: serde_json::Value = serde_json::from_str(chunks[1]).unwrap();
    assert_eq!(finish["type"], "workflow-finish");
    assert_eq!(finish["payload"]["workflowStatus"], "success");
}

#[tokio::test]
async fn agent_api_source_failure_is_a_redacted_workflow_finish_chunk() {
    let following = follow(
        Failing {
            message: format!("upstream rejected token {SECRET}"),
            pages: std::sync::Mutex::new(0),
        },
        run(),
        FollowFrom::After(0),
        fail_config(),
    )
    .await
    .unwrap();
    let response = follow_response(following, Encoding::AgentApiChunks, Some(redactor()));
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(text.ends_with('\u{1e}'), "{text}");
    assert!(!text.contains(SECRET), "secret leaked: {text}");
    let chunks: Vec<&str> = text
        .split('\u{1e}')
        .filter(|chunk| !chunk.is_empty())
        .collect();
    assert_eq!(chunks.len(), 2, "{text}");
    let step: serde_json::Value = serde_json::from_str(chunks[0]).unwrap();
    assert_eq!(step["type"], "workflow-step-output");
    let parsed: serde_json::Value =
        serde_json::from_str(chunks[1]).expect("chunk stays valid JSON");
    assert_eq!(parsed["type"], "workflow-finish");
    assert_eq!(parsed["payload"]["workflowStatus"], "failed");
    assert_eq!(parsed["payload"]["metadata"]["retryable"], true);
    let message = parsed["payload"]["metadata"]["errorMessage"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(
        message,
        format!("event source: upstream rejected token {MARKER}")
    );
    assert_eq!(
        parsed["payload"]["metadata"]["error"].as_str(),
        Some(message)
    );
    assert_eq!(
        parsed["payload"]["metadata"],
        json!({
            "error": message,
            "errorMessage": message,
            "retryable": true
        })
    );
}
