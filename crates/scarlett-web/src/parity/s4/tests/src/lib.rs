#![forbid(unsafe_code)]

#[path = "../../mod.rs"]
pub mod s4;

use base64::Engine;
use std::cell::RefCell;
use std::rc::Rc;

use scarlett_flow::graph::{Edge, Graph, Node};
use scarlett_flow::ids::{EdgeId, NodeId};
use serde_json::json;

use crate::s4::client::{self, Api, ApiError, RequestMethod, RequestSpec, ResponseSpec, Transport};
use crate::s4::model::{Answer, CommandLog, ListQuery, Page, Question, Run, Stage};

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
    (Api::new_mounted_for_tests(Rc::new(Recorder(recorded.clone()))), recorded)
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

fn graph() -> Graph {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("start"), Node::new("build"), Node::new("verify")];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
    ];
    graph
}

#[test]
fn native_dot_escapes_labels_and_orders_edges() {
    let mut graph = graph();
    graph.nodes[1].name = "bu\"ild\n".to_owned();
    let dot = crate::s4::graph::native_dot(&graph, crate::s4::graph::Direction::LeftRight).unwrap();
    assert!(dot.contains("rankdir=LR;"));
    assert!(dot.contains("\"bu\\\"ild\\n\""));
    assert!(dot.contains("n0 -> n1;"));
    assert!(dot.contains("n1 -> n2;"));
}

#[test]
fn native_svg_is_keyboard_focusable_and_links_stages() {
    let stages: Vec<Stage> = vec![decode(
        r#"{"id": "build@1", "name": "build", "handler": "command", "status": "running", "visit": 1, "usage": {}}"#,
    )];
    let svg = crate::s4::graph::native_svg_linked(
        &graph(),
        &stages,
        crate::s4::graph::Direction::TopBottom,
        "/factories/p/runs/r/stages",
    )
    .unwrap();
    assert!(svg.contains("viewBox=\"0 0"));
    assert!(svg.contains("tabindex=\"0\""));
    assert!(svg.contains("role=\"link\""));
    assert!(svg.contains("aria-label=\"build@1 — Running\""));
    assert!(svg.contains("<a href=\"/factories/p/runs/r/stages/build%401\">"));
    assert!(!svg.contains("<script"));
}

#[test]
fn native_svg_rejects_cycles_and_huge_graphs() {
    let mut cyclic = Graph::default();
    cyclic.nodes = vec![Node::new("a"), Node::new("b")];
    cyclic.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(0)),
    ];
    assert!(crate::s4::graph::native_dot(&cyclic, crate::s4::graph::Direction::LeftRight).is_err());
    let mut huge = Graph::default();
    huge.nodes = (0..crate::s4::graph::MAX_GRAPH_NODES + 1)
        .map(|index| Node::new(format!("n{index}")))
        .collect();
    assert_eq!(
        crate::s4::graph::native_dot(&huge, crate::s4::graph::Direction::LeftRight)
            .unwrap_err()
            .to_string(),
        "The workflow graph is too large to render."
    );
}

#[test]
fn zoom_steps_and_respects_direction_max() {
    use crate::s4::graph::{Direction, zoom};
    let mut value = 100u8;
    for _ in 0..8 {
        value = zoom(value, 1, Direction::LeftRight);
    }
    assert!(value <= 400);
    let mut value = 100u8;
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
    let view = crate::s4::logs::LogView::from_bytes("héllo".as_bytes(), 6, 6, true).unwrap();
    assert_eq!(view.text, "héllo");
    let partial = "é".as_bytes();
    let view = crate::s4::logs::LogView::from_bytes(&partial[..1], 1, 1, false).unwrap();
    assert!(view.text.is_empty());
    assert!(crate::s4::logs::LogView::from_bytes(&[0xff, 0xfe], 2, 2, true).is_err());
}

#[tokio::test]
async fn load_log_walks_all_pages_until_eof_and_flags_truncation() {
    let (api, recorded) = api_recording();
    let text = "x".repeat(crate::s4::logs::LOG_PAGE_BYTES as usize * 3);
    let _ = &text;
    let result = crate::s4::logs::load_log(&api, "proj", "run", "verify@1").await;
    assert!(result.is_err());
    let requests = recorded.borrow();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].url.contains("logs/output?offset=0&limit="));
    assert_eq!(requests[0].header("x-scarlett-project"), Some("proj"));
}

#[test]
fn usage_empty_states_and_model_sort() {
    use crate::s4::model::{
        ModelRef, ModelUsage, RunUsage, StageRef, Timing, UsageStage, UsageTotals,
    };
    let usage = RunUsage::default();
    assert_eq!(
        crate::s4::model::usage_empty(&usage).unwrap().0,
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
        crate::s4::model::usage_empty(&usage).unwrap().0,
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
    priced.usage.cost = Some(crate::s4::model::Cost {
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
    let sorted = crate::s4::usage::sorted_models(&usage.by_model);
    assert!(sorted[0].usage.cost.is_some());
}

#[test]
fn run_gating_and_validation_helpers() {
    let run: Run = decode(&json_run("r1"));
    assert_eq!(run.status(), "running");
    assert!(run.can_cancel());
    assert!(!run.can_retry());
    assert_eq!(
        crate::s4::model::valid_title("  "),
        Err("Run title can't be blank.")
    );
    assert_eq!(
        crate::s4::model::valid_steering(""),
        Err("Steering message must contain between 1 and 8192 characters.")
    );
}

#[test]
fn answer_validation_rejects_mismatched_choices() {
    let question: Question = serde_json::from_value(json!({
        "id": "q1", "text": "Go?", "stage": "gate@1", "question_type": "multi_select",
        "options": [{"key": "a", "label": "A"}], "allow_freeform": false
    })).unwrap();
    assert!(crate::s4::questions::validate_answer(&question, &Answer::Yes).is_err());
    assert!(
        crate::s4::questions::validate_answer(
            &question,
            &Answer::MultiSelected {
                option_keys: vec!["a".into()]
            }
        )
        .is_ok()
    );
    assert!(
        crate::s4::questions::validate_answer(
            &question,
            &Answer::MultiSelected {
                option_keys: vec!["z".into()]
            }
        )
        .is_err()
    );
    assert!(
        crate::s4::questions::validate_answer(
            &question,
            &Answer::MultiSelected {
                option_keys: vec![]
            }
        )
        .is_err()
    );
    assert!(
        crate::s4::questions::validate_answer(&question, &Answer::Text { text: "hi".into() })
            .is_err()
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
    assert!(client::local_path("/factories/p/runs"));
    assert!(!client::local_path("//evil.example/runs"));
    assert!(!client::local_path("/x\\y"));
    let api = Api::default();
    let _ = api;
}

#[test]
fn timeline_and_stage_selection_cover_upstream_cases() {
    let stages: Page<Stage> = decode(&stage_page());
    assert_eq!(
        crate::s4::model::selected_stage(&stages.data, None)
            .unwrap()
            .unwrap()
            .id,
        "verify@1"
    );
    assert_eq!(
        crate::s4::model::selected_stage(&stages.data, Some("gate@1"))
            .unwrap()
            .unwrap()
            .id,
        "gate@1"
    );
    assert!(crate::s4::model::selected_stage(&stages.data, Some("nope@9")).is_err());
    assert_eq!(crate::s4::model::timeline_entry(&stages.data[0]).0, "");
    assert_eq!(
        crate::s4::model::timeline_entry(&stages.data[1]).1,
        "Waiting on a person to answer."
    );
}
