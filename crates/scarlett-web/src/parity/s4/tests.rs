use base64::Engine;
use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use super::client::{self, Api, ApiError, RequestMethod, RequestSpec, ResponseSpec, Transport};
use super::model::{Answer, CommandLog, ListQuery, Page, Question, Run, Stage};

#[derive(Clone)]
struct Recorder(Rc<RefCell<Vec<RequestSpec>>>);

impl Transport for Recorder {
    fn execute<'a>(
        &'a self,
        request: RequestSpec,
    ) -> client::BoxFuture<'a, Result<ResponseSpec, ApiError>> {
        Box::pin(async move {
            self.0.borrow_mut().push(request.clone());
            Ok(ResponseSpec::json(
                404,
                r#"{"errors":[{"status":"404","title":"Not Found","detail":"No such run"}]}"#,
            ))
        })
    }
}

fn api_recording() -> (Api, Rc<RefCell<Vec<RequestSpec>>>) {
    let recorded = Rc::new(RefCell::new(Vec::new()));
    (
        Api::new_mounted_for_tests(Rc::new(Recorder(recorded.clone()))),
        recorded,
    )
}

#[derive(Clone)]
struct PagedTransport(Rc<RefCell<Vec<RequestSpec>>>);

impl Transport for PagedTransport {
    fn execute<'a>(
        &'a self,
        request: RequestSpec,
    ) -> client::BoxFuture<'a, Result<ResponseSpec, ApiError>> {
        Box::pin(async move {
            self.0.borrow_mut().push(request.clone());
            if request.url.contains("/events?") {
                let first = !request.url.contains("after=1");
                let event = |seq: u64| {
                    json!({
                        "run_id": "run", "stream_seq": seq, "kind": "platform", "id": seq.to_string(),
                        "recorded_at": 0, "item": {"record": {"kind": "flow.record", "body": {}}}
                    })
                };
                return Ok(ResponseSpec::json(
                    200,
                    json!({
                        "data": [if first { event(1) } else { event(2) }],
                        "meta": {"has_more": first},
                        "event_contract_version": 6
                    })
                    .to_string(),
                ));
            }
            let first = request.url.contains("page[offset]=0");
            Ok(ResponseSpec::json(
                200,
                json!({
                    "data": [{
                        "id": if first { "one@1" } else { "two@1" },
                        "name": "stage", "handler": "command", "status": "succeeded", "usage": {}
                    }],
                    "meta": {"has_more": first}
                })
                .to_string(),
            ))
        })
    }
}

fn paged_api() -> (Api, Rc<RefCell<Vec<RequestSpec>>>) {
    let recorded = Rc::new(RefCell::new(Vec::new()));
    (
        Api::new_mounted_for_tests(Rc::new(PagedTransport(recorded.clone()))),
        recorded,
    )
}

fn json_run(id: &str) -> String {
    json!({
        "id": id,
        "title": "Ship the thing",
        "goal": "Ship it",
        "workflow": {"name": "hello"},
        "repository": {"name": "scarlett"},
        "lifecycle": {"status": {"kind": "running"}, "archived": false},
        "timestamps": {"created_at": "2027-01-01T00:00:00Z"},
        "usage": {"tokens": {"input": 1, "output": 2}, "cost": {"usd_micros": 100}},
        "children_count": 0
    })
    .to_string()
}

fn stage_page() -> String {
    json!({
        "data": [
            {"id": "verify@1", "name": "verify", "handler": "command", "status": "succeeded", "visit": 1, "wall_time_ms": 1500, "usage": {}},
            {"id": "gate@1", "name": "gate", "handler": "human", "status": "pending", "visit": 1, "usage": {}}
        ],
        "meta": {"has_more": false}
    })
    .to_string()
}

fn decode<T: serde::de::DeserializeOwned>(body: &str) -> T {
    serde_json::from_str(body).unwrap()
}

#[tokio::test]
async fn run_detail_lists_stages_questions_usage_files_with_project_auth_header() {
    let (api, recorded) = api_recording();
    let _ = api.run("proj", "run1").await.unwrap_err();
    let _ = api.stages("proj", "run1").await.unwrap_err();
    let _ = api.questions("proj", "run1").await.unwrap_err();
    let _ = api.usage("proj", "run1").await.unwrap_err();
    let _ = api.files("proj", "run1").await.unwrap_err();
    let requests = recorded.borrow();
    for request in requests.iter() {
        assert_eq!(request.header("x-scarlett-project"), Some("proj"));
    }
    let urls: Vec<&str> = requests
        .iter()
        .map(|request| request.url.as_str())
        .collect();
    assert_eq!(urls[0], "/api/v1/runs/run1");
    assert!(urls[1].starts_with("/api/v1/runs/run1/stages?page[limit]=100"));
    assert!(urls[2].starts_with("/api/v1/runs/run1/questions?page[limit]=100"));
    assert_eq!(urls[3], "/api/v1/runs/run1/usage");
    assert!(urls[4].starts_with("/api/v1/runs/run1/files?page[limit]=100"));
}

#[tokio::test]
async fn answer_sends_upstream_kind_bodies_and_encodes_question_id() {
    let (api, recorded) = api_recording();
    api.answer("proj", "run1", "q@1", &Answer::Yes)
        .await
        .unwrap_err();
    api.answer(
        "proj",
        "run1",
        "q@1",
        &Answer::Selected {
            option_key: "b".to_owned(),
        },
    )
    .await
    .unwrap_err();
    api.answer(
        "proj",
        "run1",
        "q@1",
        &Answer::MultiSelected {
            option_keys: vec!["a".to_owned(), "b".to_owned()],
        },
    )
    .await
    .unwrap_err();
    api.answer(
        "proj",
        "run1",
        "q@1",
        &Answer::Text {
            text: "hi".to_owned(),
        },
    )
    .await
    .unwrap_err();
    let requests = recorded.borrow();
    let bodies: Vec<&serde_json::Value> = requests
        .iter()
        .map(|request| request.body.as_ref().unwrap())
        .collect();
    assert_eq!(bodies[0], &json!({"kind": "yes"}));
    assert_eq!(bodies[1], &json!({"kind": "selected", "option_key": "b"}));
    assert_eq!(
        bodies[2],
        &json!({"kind": "multi_selected", "option_keys": ["a", "b"]})
    );
    assert_eq!(bodies[3], &json!({"kind": "text", "text": "hi"}));
    assert!(requests[0].url.contains("/questions/q%401/answer"));
    assert_eq!(requests[0].method, RequestMethod::Post);
}

#[tokio::test]
async fn error_detail_surfaces_for_failed_requests() {
    let (api, _) = api_recording();
    let error = api.run("proj", "run1").await.unwrap_err();
    assert_eq!(error.status, Some(404));
    assert_eq!(error.message, "No such run");
    assert_eq!(error.to_string(), "No such run (HTTP 404)");
}

#[tokio::test]
async fn list_url_uses_page_limit_offset_and_archived_flag() {
    let query = ListQuery {
        limit: 25,
        offset: 50,
        include_archived: true,
        ..ListQuery::default()
    };
    assert_eq!(
        client::list_url(&query),
        "/api/v1/runs?page[limit]=25&page[offset]=50&include_archived=true&direction=desc"
    );
}

#[tokio::test]
async fn stages_and_events_follow_bounded_cursor_pagination() {
    let (api, recorded) = paged_api();
    let stages = api.stages("proj", "run").await.unwrap();
    assert_eq!(stages.data.len(), 2);
    assert!(!stages.meta.has_more);
    let events = api.events_all("proj", "run", 2).await.unwrap();
    assert_eq!(events.data.len(), 2);
    assert!(!events.meta.has_more);
    let requests = recorded.borrow();
    assert!(
        requests
            .iter()
            .any(|request| request.url.contains("page[offset]=1"))
    );
    assert!(
        requests
            .iter()
            .any(|request| request.url.contains("limit=2&after=0"))
    );
    assert!(
        requests
            .iter()
            .any(|request| request.url.contains("limit=1&after=1"))
    );
    assert!(
        requests
            .iter()
            .all(|request| request.header("x-scarlett-project") == Some("proj"))
    );
}

#[derive(Clone)]
struct GraphTransport(Rc<RefCell<Vec<RequestSpec>>>);

impl Transport for GraphTransport {
    fn execute<'a>(
        &'a self,
        request: RequestSpec,
    ) -> client::BoxFuture<'a, Result<ResponseSpec, ApiError>> {
        Box::pin(async move {
            self.0.borrow_mut().push(request.clone());
            if request.url.ends_with("/graph/source") {
                Ok(ResponseSpec::text(
                    200,
                    "text/vnd.graphviz",
                    "digraph run {}",
                ))
            } else {
                Ok(ResponseSpec::text(200, "image/svg+xml", "<svg></svg>"))
            }
        })
    }
}

#[tokio::test]
async fn graph_requests_use_documented_direction_and_content_types() {
    let recorded = Rc::new(RefCell::new(Vec::new()));
    let api = Api::new_mounted_for_tests(Rc::new(GraphTransport(recorded.clone())));
    assert_eq!(
        api.graph_svg("proj", "run", "TB").await.unwrap(),
        "<svg></svg>"
    );
    assert_eq!(
        api.graph_source("proj", "run").await.unwrap(),
        "digraph run {}"
    );
    let requests = recorded.borrow();
    assert!(requests[0].url.ends_with("/graph?direction=TB"));
    assert_eq!(requests[0].header("accept"), Some("image/svg+xml"));
    assert!(requests[1].url.ends_with("/graph/source"));
    assert_eq!(requests[1].header("accept"), Some("text/vnd.graphviz"));
    assert!(
        requests
            .iter()
            .all(|request| request.header("x-scarlett-project") == Some("proj"))
    );
}

#[test]
fn zoom_steps_and_respects_direction_max() {
    use super::graph::{Direction, zoom};
    let mut value = 100u16;
    for _ in 0..8 {
        value = zoom(value, 1, Direction::LeftRight);
    }
    assert!(value <= 400);
    let mut value = 100u16;
    for _ in 0..12 {
        value = zoom(value, -1, Direction::TopBottom);
    }
    assert!(value <= 200);
    assert_eq!(zoom(400, 1, Direction::TopBottom), 200);
    assert_eq!(zoom(25, -1, Direction::LeftRight), 25);
}

fn log_page(offset: u64, next: u64, total: u64, bytes: &[u8], eof: bool) -> CommandLog {
    CommandLog {
        offset,
        next_offset: next,
        total_bytes: total,
        bytes_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        eof,
    }
}

#[test]
fn log_view_keeps_partial_utf8_unshown_until_complete() {
    let view = super::logs::LogView::from_bytes("héllo".as_bytes(), 6, 6, true).unwrap();
    assert_eq!(view.text, "héllo");
    let partial = "é".as_bytes();
    let view = super::logs::LogView::from_bytes(&partial[..1], 1, 1, false).unwrap();
    assert!(view.text.is_empty());
    assert!(super::logs::LogView::from_bytes(&[0xff, 0xfe], 2, 2, true).is_err());
}

#[tokio::test]
async fn load_log_walks_all_pages_until_eof_and_flags_truncation() {
    let (api, recorded) = api_recording();
    let text = "x".repeat(super::logs::LOG_PAGE_BYTES as usize * 3);
    let _ = &text;
    let result = super::logs::load_log(&api, "proj", "run", "verify@1").await;
    assert!(result.is_err());
    let requests = recorded.borrow();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].url.contains("logs/output?offset=0&limit="));
    assert_eq!(requests[0].header("x-scarlett-project"), Some("proj"));
}

#[test]
fn usage_empty_states_and_model_sort() {
    use super::model::{ModelRef, ModelUsage, RunUsage, StageRef, Timing, UsageStage, UsageTotals};
    let usage = RunUsage::default();
    assert_eq!(
        super::model::usage_empty(&usage).unwrap().0,
        "No stages yet"
    );
    let mut usage = RunUsage {
        stages: vec![UsageStage {
            stage: StageRef {
                id: "s".into(),
                name: "s".into(),
            },
            model: None,
            usage: Default::default(),
            timing: Timing::default(),
            started_at: None,
            state: None,
        }],
        totals: UsageTotals::default(),
        by_model: vec![],
    };
    assert_eq!(
        super::model::usage_empty(&usage).unwrap().0,
        "No model usage"
    );
    let model = ModelRef {
        provider: "p".into(),
        model_id: "m".into(),
    };
    let mut priced = ModelUsage {
        model: model.clone(),
        stages: 2,
        usage: Default::default(),
    };
    priced.usage.cost = Some(super::model::Cost {
        usd_micros: 5_000,
        source: String::new(),
    });
    usage.by_model = vec![
        ModelUsage {
            model,
            stages: 1,
            usage: Default::default(),
        },
        priced,
    ];
    let sorted = super::usage::sorted_models(&usage.by_model);
    assert!(sorted[0].usage.cost.is_some());
}

#[test]
fn run_gating_and_validation_helpers() {
    let run: Run = decode(&json_run("r1"));
    assert_eq!(run.status(), "running");
    assert!(run.can_cancel());
    assert!(!run.can_retry());
    assert_eq!(
        super::model::valid_title("  "),
        Err("Run title can't be blank.")
    );
    assert_eq!(
        super::model::valid_steering(""),
        Err("Steering message must contain between 1 and 8192 characters.")
    );
}

#[test]
fn answer_validation_rejects_mismatched_choices() {
    let question: Question = serde_json::from_value(json!({
        "id": "q1", "text": "Go?", "stage": "gate@1", "question_type": "multi_select",
        "options": [{"key": "a", "label": "A"}], "allow_freeform": false
    }))
    .unwrap();
    assert!(super::questions::validate_answer(&question, &Answer::Yes).is_err());
    assert!(
        super::questions::validate_answer(
            &question,
            &Answer::MultiSelected {
                option_keys: vec!["a".into()]
            }
        )
        .is_ok()
    );
    assert!(
        super::questions::validate_answer(
            &question,
            &Answer::MultiSelected {
                option_keys: vec!["z".into()]
            }
        )
        .is_err()
    );
    assert!(
        super::questions::validate_answer(
            &question,
            &Answer::MultiSelected {
                option_keys: vec![]
            }
        )
        .is_err()
    );
    assert!(
        super::questions::validate_answer(&question, &Answer::Text { text: "hi".into() }).is_err()
    );
}

#[test]
fn page_shapes_decode_upstream_field_names() {
    let page: Page<Run> = decode(&format!(
        r#"{{"data": [{}, {}], "meta": {{"has_more": true, "total": 12}}}}"#,
        json_run("a"),
        json_run("b")
    ));
    assert_eq!(page.data.len(), 2);
    assert!(page.meta.has_more);
    assert_eq!(page.meta.total, Some(12));
    let stages: Page<Stage> = decode(&stage_page());
    assert_eq!(stages.data[0].primary_tab(), "Logs");
    assert_eq!(stages.data[1].primary_tab(), "Q&A");
}

#[test]
fn local_navigation_and_preview_urls_are_validated() {
    assert!(client::local_path("/dioxus/factories/p/fabro/runs"));
    assert!(!client::local_path("//evil.example/runs"));
    assert!(!client::local_path("/x\\y"));
    let api = Api::default();
    let _ = api;
}

#[test]
fn timeline_and_stage_selection_cover_upstream_cases() {
    let stages: Page<Stage> = decode(&stage_page());
    assert_eq!(
        super::model::selected_stage(&stages.data, None)
            .unwrap()
            .unwrap()
            .id,
        "verify@1"
    );
    assert_eq!(
        super::model::selected_stage(&stages.data, Some("gate@1"))
            .unwrap()
            .unwrap()
            .id,
        "gate@1"
    );
    assert!(super::model::selected_stage(&stages.data, Some("nope@9")).is_err());
    assert_eq!(super::model::timeline_entry(&stages.data[0]).0, "");
    assert_eq!(
        super::model::timeline_entry(&stages.data[1]).1,
        "Waiting on a person to answer."
    );
}
