use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use scarlett_runtime::api_runs::control::{
    Applied, Command, ControlChannel, ControlError, ControlStore, DiffSummary, Question,
    QuestionType, Run, Scope, Status, Timeline, TimelineEntry, transition,
};
use tower::ServiceExt;

use super::*;

const A: &str = "01JNQVR7M0EJ5GKAT2SC4ERS1Z";
const B: &str = "01JNQVR7M0EJ5GKAT2SC4ERS20";

#[derive(Clone, Default)]
struct Fake {
    runs: Arc<Mutex<HashMap<(String, String, String), Run>>>,
}

impl Fake {
    fn seed(&self, run: Run) {
        self.runs.lock().unwrap().insert(
            ("org".to_owned(), "project".to_owned(), run.id.to_string()),
            run,
        );
    }

    fn apply_sync(
        &self,
        scope: &Scope,
        id: &RunId,
        actor: &Actor,
        command: Command,
        expected_revision: Option<u64>,
    ) -> Result<Applied, ControlError> {
        let mut runs = self.runs.lock().unwrap();
        let key = (
            scope.org().to_owned(),
            scope.project().to_owned(),
            id.to_string(),
        );
        let run = runs.get(&key).cloned().ok_or(ControlError::NotFound)?;
        let applied = if matches!(command, Command::Rewind { .. }) {
            let applied = transition(&run, actor, &command, expected_revision)?;
            return Err(ControlError::ArchiveFailed {
                applied,
                detail: "archive unavailable".to_owned(),
            });
        } else {
            transition(&run, actor, &command, expected_revision)?
        };
        if let Some(inserted) = &applied.inserted {
            runs.insert(
                (
                    scope.org().to_owned(),
                    scope.project().to_owned(),
                    inserted.id.to_string(),
                ),
                inserted.clone(),
            );
        }
        runs.insert(key, applied.run.clone());
        Ok(applied)
    }
}

impl ControlStore for Fake {
    fn get<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Run, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            self.runs
                .lock()
                .unwrap()
                .get(&(
                    scope.org().to_owned(),
                    scope.project().to_owned(),
                    id.to_string(),
                ))
                .cloned()
                .ok_or(ControlError::NotFound)
        })
    }

    fn apply<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
        actor: &'a Actor,
        command: Command,
        expected_revision: Option<u64>,
    ) -> Pin<Box<dyn Future<Output = Result<Applied, ControlError>> + Send + 'a>> {
        Box::pin(async move { self.apply_sync(scope, id, actor, command, expected_revision) })
    }

    fn timeline<'a>(
        &'a self,
        scope: &'a Scope,
        id: &'a RunId,
    ) -> Pin<Box<dyn Future<Output = Result<Timeline, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            self.runs
                .lock()
                .unwrap()
                .get(&(
                    scope.org().to_owned(),
                    scope.project().to_owned(),
                    id.to_string(),
                ))
                .map(|run| run.timeline.clone())
                .ok_or(ControlError::NotFound)
        })
    }
}

fn context(worker: Option<RunId>) -> ControlContext {
    ControlContext {
        scope: Scope::new("org", "project").unwrap(),
        actor: worker.map_or_else(
            || Actor::User("user".to_owned()),
            |run_id| Actor::worker(run_id),
        ),
    }
}

struct Presenter;

impl RunPresenter for Presenter {
    fn present<'a>(
        &'a self,
        _scope: &'a Scope,
        run: &'a Run,
    ) -> Pin<Box<dyn Future<Output = Result<Value, ControlError>> + Send + 'a>> {
        Box::pin(async move {
            Ok(json!({
                "id": run.id.as_str(),
                "lifecycle": {
                    "status": {"kind": run.status.kind()},
                    "archived": run.archived,
                },
                "retried_from": run.retried_from.as_ref().map(|id| id.as_str()),
            }))
        })
    }
}

fn app(fake: &Fake) -> Router {
    ControlApi::new(Arc::new(fake.clone()), Arc::new(Presenter))
        .router()
        .layer(axum::Extension(context(None)))
        .layer(axum::middleware::from_fn(
            crate::units::contract::request_id::layer,
        ))
}

fn make(value: &str, status: Status) -> Run {
    Run::new(value.parse().unwrap(), status)
}

fn live(value: &str) -> Run {
    let mut run = make(value, Status::Running);
    run.channel = ControlChannel::Available {
        steerable: true,
        live_turn: true,
    };
    run
}

async fn send(
    router: Router,
    method: &str,
    uri: &str,
    body: Option<&str>,
) -> (StatusCode, Value, HeaderMap) {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    let request = if let Some(body) = body {
        builder.body(Body::from(body.to_owned())).unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, value, headers)
}

#[tokio::test]
async fn missing_principal_is_a_run_api_401_with_request_id() {
    let fake = Fake::default();
    let router = ControlApi::new(Arc::new(fake), Arc::new(Presenter))
        .router()
        .layer(axum::middleware::from_fn(
            crate::units::contract::request_id::layer,
        ));
    let (status, body, headers) =
        send(router, "POST", &format!("/api/v1/runs/{A}/cancel"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["errors"][0]["detail"], "Authentication required.");
    assert_eq!(
        body["request_id"],
        headers["x-request-id"].to_str().unwrap()
    );
}

#[tokio::test]
async fn terminal_cancel_returns_run_api_409_and_request_id() {
    let fake = Fake::default();
    fake.seed(make(A, Status::Succeeded));
    let (status, body, headers) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        "Run is already terminal and cannot be cancelled."
    );
    assert_eq!(body["request_id"], headers["x-request-id"].to_str().unwrap());
}

#[tokio::test]
async fn live_cancel_is_accepted_and_unknown_run_is_404() {
    let fake = Fake::default();
    fake.seed(live(A));
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body["id"], A);
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{B}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], "Run not found.");
}

#[tokio::test]
async fn invalid_id_and_blank_steer_are_400() {
    let fake = Fake::default();
    let (status, body, _) = send(app(&fake), "POST", "/api/v1/runs/not-a-ulid/cancel", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], "Invalid run ID.");
    assert_eq!(body["errors"][0]["status"], "400");
    fake.seed(make(A, Status::Submitted));
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/steer"),
        Some(r#"{"text":"   "}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], "Steer text must not be empty.");
}

#[tokio::test]
async fn steer_of_submitted_run_is_coded_409() {
    let fake = Fake::default();
    fake.seed(make(A, Status::Submitted));
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/steer"),
        Some(r#"{"text":"try another approach"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["errors"][0]["detail"], "Run is not currently running.");
    assert_eq!(body["errors"][0]["code"], "run_not_steerable");
    assert_eq!(body["errors"][0]["status"], "409");
}

#[tokio::test]
async fn pause_reports_paused_through_presenter() {
    let fake = Fake::default();
    fake.seed(live(A));
    let (status, body, _) =
        send(app(&fake), "POST", &format!("/api/v1/runs/{A}/pause"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], A);
    assert_eq!(body["lifecycle"]["status"]["kind"], "paused");
}

fn question(id: &str, text: &str) -> Question {
    Question {
        id: id.parse().unwrap(),
        text: text.to_owned(),
        stage: "gate".to_owned(),
        question_type: QuestionType::YesNo,
        default_answer: None,
        options: Vec::new(),
        allow_freeform: false,
        timeout_seconds: None,
        context_display: None,
    }
}

#[tokio::test]
async fn questions_paginate_and_duplicate_answer_applies_once() {
    let fake = Fake::default();
    let mut run = make(A, Status::Blocked);
    run.questions = vec![question("q-001", "First?"), question("q-002", "Second?")];
    fake.seed(run);
    let (status, body, _) = send(
        app(&fake),
        "GET",
        &format!("/api/v1/runs/{A}/questions?page[limit]=1&page[offset]=1"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["id"], "q-002");
    assert_eq!(body["meta"]["has_more"], false);
    let (status, _, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/questions/q-001/answer"),
        Some(r#"{"kind":"yes"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/questions/q-001/answer"),
        Some(r#"{"kind":"yes"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        "Question no longer exists or was already answered."
    );
}

#[tokio::test]
async fn fork_returns_lineage_and_timeline_lists_entries() {
    let fake = Fake::default();
    let mut run = make(A, Status::Running);
    run.checkpoint_push = true;
    run.timeline.entries = vec![TimelineEntry {
        ordinal: 1,
        checkpoint_seq: 11,
        execution: 3,
        firing: 1,
        attempt: 1,
        node_name: "build".to_owned(),
        visit: 1,
        stage: Some("build@1".to_owned()),
        workspace: None,
        run_commit_sha: Some("sha-1".to_owned()),
        diff_summary: Some(DiffSummary {
            files_changed: 2,
            additions: 4,
            deletions: 1,
        }),
    }];
    fake.seed(run);
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/fork"),
        Some(r#"{"target":"@1"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["source_run_id"], A);
    assert_eq!(body["target"], "@1");
    assert_eq!(body["checkpoint_sha"], "sha-1");
    let (status, body, _) = send(
        app(&fake),
        "GET",
        &format!("/api/v1/runs/{A}/timeline"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["entries"][0]["node_name"], "build");
    assert_eq!(body["entries"][0]["run_commit_sha"], "sha-1");
    assert_eq!(body["forked_from"], Value::Null);
}

#[tokio::test]
async fn idle_steer_is_pending_and_legacy_answer_variants_are_rejected() {
    let fake = Fake::default();
    let mut idle = make(A, Status::Running);
    idle.channel = ControlChannel::Available {
        steerable: true,
        live_turn: false,
    };
    fake.seed(idle);
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/steer"),
        Some(r#"{"text":"next"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, json!({"outcome": "pending"}));
    let (status, _, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/questions/q-001/answer"),
        Some(r#"{"kind":"timeout"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn worker_cannot_read_an_unrelated_run_timeline_or_questions() {
    let fake = Fake::default();
    fake.seed(live(A));
    fake.seed(live(B));
    let router = ControlApi::new(Arc::new(fake), Arc::new(Presenter))
        .router()
        .layer(axum::Extension(context(Some(A.parse().unwrap()))))
        .layer(axum::middleware::from_fn(
            crate::units::contract::request_id::layer,
        ));
    let (status, body, _) = send(
        router.clone(),
        "GET",
        &format!("/api/v1/runs/{A}/timeline"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["errors"][0]["detail"], "Authentication required.");
    let (status, _, _) = send(router, "GET", &format!("/api/v1/runs/{B}/questions"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn rewind_archive_failure_returns_207_with_lineage_body() {
    let fake = Fake::default();
    let mut source = make(A, Status::Succeeded);
    source.checkpoint_push = true;
    source.timeline.entries = vec![TimelineEntry {
        ordinal: 1,
        checkpoint_seq: 11,
        execution: 3,
        firing: 1,
        attempt: 1,
        node_name: "build".to_owned(),
        visit: 1,
        stage: Some("build@1".to_owned()),
        workspace: None,
        run_commit_sha: Some("sha-1".to_owned()),
        diff_summary: None,
    }];
    fake.seed(source);
    let (status, body, _) = send(
        app(&fake),
        "POST",
        &format!("/api/v1/runs/{A}/rewind"),
        Some(r#"{"target":"@1"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::MULTI_STATUS);
    assert_eq!(body["source_run_id"], A);
    assert_eq!(body["archived"], false);
    assert_eq!(body["archive_error"], "archive unavailable");
    assert!(body["new_run_id"].as_str().is_some());
    assert_ne!(body["new_run_id"], body["source_run_id"]);
}

#[test]
fn route_metadata_covers_every_control_operation() {
    assert_eq!(ROUTES.len(), 14);
    assert!(ROUTES.iter().all(|route| route.operation.ends_with("Run")
        || route.operation == "getRunTimeline"
        || route.operation == "listRunQuestions"
        || route.operation == "submitRunAnswer"));
}

#[tokio::test]
async fn question_total_counts_every_pending_question() {
    let fake = Fake::default();
    let mut run = make(A, Status::Blocked);
    run.questions = vec![
        question("q-001", "First?"),
        question("q-002", "Second?"),
        question("q-003", "Third?"),
    ];
    fake.seed(run);
    let uri = format!("/api/v1/runs/{A}/questions?page[limit]=1");
    let (status, body, _) = send(app(&fake), "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"][0]["id"], "q-001");
    assert_eq!(body["meta"], json!({"has_more": true, "total": 3}));
}

#[tokio::test]
async fn request_ids_are_unique_random_uuids() {
    let fake = Fake::default();
    let mut seen = Vec::new();
    for _ in 0..2 {
        let (status, body, headers) = send(
            app(&fake),
            "POST",
            &format!("/api/v1/runs/{A}/cancel"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let value = headers["x-request-id"].to_str().unwrap().to_owned();
        assert_eq!(body["request_id"], value);
        let id = uuid::Uuid::parse_str(&value).unwrap();
        assert_eq!(id.get_version_num(), 4);
        assert!(id.as_u128() & 0xffff_ffff_0000_0000 != 0);
        seen.push(id);
    }
    assert_ne!(seen[0], seen[1]);
}

#[tokio::test]
async fn blank_steer_with_interrupt_names_steer_and_precedes_lookup() {
    let fake = Fake::default();
    for body in [r#"{"text":" "}"#, r#"{"text":" ","interrupt":true}"#] {
        let uri = format!("/api/v1/runs/{A}/steer");
        let (status, body, headers) = send(app(&fake), "POST", &uri, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errors"][0]["detail"], "Steer text must not be empty.");
        assert_eq!(
            body["request_id"],
            headers["x-request-id"].to_str().unwrap()
        );
    }
}
