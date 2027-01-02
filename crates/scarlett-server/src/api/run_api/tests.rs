use std::collections::{HashMap, HashSet};
use super::sessions::{ListOrder, ProjectedSession, RunSessionMetadata, StoreError};
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::model::{ModelCatalog, ModelOffering};
use super::router;
use super::sessions::{
    AccessControl, AccessKind, ApiError, LeaseClaim, MemorySessionStore, Scope, SessionService,
    SessionStore, StaticRuns, TurnEngine, TurnEventSink, TurnFailure, TurnOutcome, TurnRequest,
    TurnRunFuture, Ulid,
};

const RUN: &str = "01HZX6M0P7SE4VJ9Y3X2B8E9QF";
const TURN: &str = "01HZX6M29F1CD5YYMHT1F5D7WQ";
const OTHER_TURN: &str = "01HZX6M29F1CD5YYMHT1F5D7WR";

const PROJECT_HEADER: &str = "x-scarlett-project";

struct Access {
    scope: Scope,
    kinds: std::sync::Mutex<Vec<AccessKind>>,
}

#[async_trait::async_trait]
impl AccessControl for Access {
    async fn authorize(
        &self,
        request: crate::request_view::RequestView<'_>,
        kind: AccessKind,
    ) -> Result<Scope, ApiError> {
        self.kinds.lock().unwrap().push(kind);
        let Some(project) = request
            .headers
            .get(PROJECT_HEADER)
            .and_then(|value| value.to_str().ok())
        else {
            return Err(ApiError::bad_request(format!(
                "Missing {PROJECT_HEADER} header."
            )));
        };
        if project != self.scope.project_id.as_ref() {
            return Err(ApiError::not_found("Project not found."));
        }
        Ok(self.scope.clone())
    }
}

struct Immediate;

impl TurnEngine for Immediate {
    fn run(
        &self,
        request: TurnRequest,
        _events: TurnEventSink,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        Box::pin(async move {
            let _ = request;
            TurnOutcome::Succeeded {
                output: Some("done".to_owned()),
            }
        })
    }
}

struct Gated(Arc<tokio::sync::Notify>);

impl TurnEngine for Gated {
    fn run(
        &self,
        _request: TurnRequest,
        _events: TurnEventSink,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        let release = self.0.clone();
        Box::pin(async move {
            release.notified().await;
            TurnOutcome::Succeeded {
                output: Some("done".to_owned()),
            }
        })
    }
}

struct Blocking;

impl TurnEngine for Blocking {
    fn run(
        &self,
        _request: TurnRequest,
        _events: TurnEventSink,
        cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        Box::pin(async move {
            cancel.cancelled().await;
            TurnOutcome::Interrupted
        })
    }
}

struct Panicking;

impl TurnEngine for Panicking {
    fn run(
        &self,
        _request: TurnRequest,
        _events: TurnEventSink,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        Box::pin(async move { panic!("engine failed") })
    }
}

struct Failing;

impl TurnEngine for Failing {
    fn run(
        &self,
        _request: TurnRequest,
        _events: TurnEventSink,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        Box::pin(async move {
            TurnOutcome::Failed(TurnFailure {
                error: "provider unavailable".to_owned(),
                output: None,
                code: "model_unavailable",
                retryable: false,
            })
        })
    }
}

fn catalog() -> ModelCatalog {
    ModelCatalog {
        offerings: vec![ModelOffering {
            provider: "openai".to_owned(),
            model: "gpt-5.4".to_owned(),
            aliases: vec!["gpt54".to_owned()],
            api_model: None,
            priority: 1,
            default: true,
            enabled: true,
        }],
        provider_aliases: vec![],
    }
}

fn service(store: Arc<dyn SessionStore>, engine: Arc<dyn TurnEngine>) -> SessionService {
    let runs = StaticRuns {
        runs: HashMap::from([
            (("org".into(), "project".into(), RUN.to_owned()), true),
            (("org".into(), "other".into(), RUN.to_owned()), true),
        ]),
    };
    SessionService::new(
        store,
        Arc::new(runs),
        catalog(),
        HashSet::from(["openai".to_owned()]),
        engine,
    )
}

fn access(project: &str) -> Arc<Access> {
    Arc::new(Access {
        scope: Scope::new("org", project),
        kinds: std::sync::Mutex::new(vec![]),
    })
}

fn request(
    app: axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> impl Future<Output = Response> + Send + 'static {
    request_as(app, method, uri, body, Some("project"))
}

fn request_as(
    app: axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    project: Option<&str>,
) -> impl Future<Output = Response> + Send + 'static {
    let uri = uri.to_owned();
    let project = project.map(str::to_owned);
    async move {
        let body = body.map_or_else(Body::empty, |value| Body::from(value.to_string()));
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(&uri)
            .header("content-type", "application/json");
        if let Some(project) = project {
            builder = builder.header(PROJECT_HEADER, project);
        }
        app.oneshot(builder.body(body).unwrap()).await.unwrap()
    }
}

fn event_names(body: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(body)
        .lines()
        .filter_map(|line| line.strip_prefix("event:"))
        .map(|name| name.trim().to_owned())
        .collect()
}

pub(super) async fn next_sse(body: &mut Body, buffered: &mut Vec<u8>) -> String {
    loop {
        if let Some(end) = buffered.windows(2).position(|window| window == b"\n\n") {
            let frame = buffered.drain(..end + 2).collect::<Vec<_>>();
            return String::from_utf8(frame).unwrap();
        }
        let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        buffered.extend_from_slice(&frame.into_data().unwrap());
    }
}

async fn json(
    response: impl std::future::Future<Output = Response>,
) -> (StatusCode, HeaderMap, Value) {
    let response = response.await;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap())
}

async fn create(app: axum::Router) -> String {
    let (status, _, value) = json(request(
        app,
        Method::POST,
        &format!("/api/v1/runs/{RUN}/sessions"),
        Some(json!({"title":"Ask Scarlett"})),
    ))
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    value["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn session_requests_reject_oversized_fields_without_creating_events() {
    let store = MemorySessionStore::new();
    let app = router(service(store, Arc::new(Immediate)), access("project"));
    let (status, _, _) = json(request(
        app.clone(), Method::POST, &format!("/api/v1/runs/{RUN}/sessions"),
        Some(json!({"title": "x".repeat(4097)})),
    )).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, _, sessions) = json(request(
        app.clone(), Method::GET, &format!("/api/v1/runs/{RUN}/sessions"), None,
    )).await;
    assert_eq!(sessions["data"], json!([]));
    let id = create(app.clone()).await;
    let (status, _, _) = json(request(
        app.clone(), Method::POST, &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"input": "x".repeat(262_145)})),
    )).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, _, events) = json(request(
        app, Method::GET, &format!("/api/v1/sessions/{id}/events"), None,
    )).await;
    assert_eq!(events["data"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn pair_routes_and_validation_use_the_public_contract() {
    let app = router(
        service(MemorySessionStore::new(), Arc::new(Immediate)),
        access("project"),
    );
    let (status, _, value) = json(request(
        app.clone(),
        Method::GET,
        &format!("/api/v1/runs/{RUN}/pair"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(value["errors"][0]["detail"], "Pair storage unavailable.");
    for (method, suffix) in [
        (Method::POST, "pair"),
        (Method::GET, "pair/pair-id"),
        (Method::DELETE, "pair/pair-id"),
        (Method::POST, "pair/pair-id/messages"),
        (Method::GET, "pair/pair-id/transcript"),
    ] {
        let (status, headers, value) = json(request(
            app.clone(),
            method,
            &format!("/api/v1/runs/{RUN}/{suffix}"),
            Some(json!({})),
        ))
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(value["errors"][0]["detail"], "Pair storage unavailable.");
        assert!(headers.get("x-request-id").is_some());
    }
    let (status, _, value) = json(request(
        app.clone(),
        Method::GET,
        "/api/v1/runs/not-a-ulid/pair",
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["errors"][0]["detail"], "Invalid run ID.");
    let (status, _, value) = json(request(
        app,
        Method::POST,
        &format!("/api/v1/runs/{RUN}/sessions"),
        Some(json!({"model":" "})),
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        value["errors"][0]["detail"],
        "Session model must not be empty."
    );
    let app = router(
        service(MemorySessionStore::new(), Arc::new(Immediate)),
        access("project"),
    );
    let (status, _, value) = json(request_as(
        app.clone(),
        Method::GET,
        &format!("/api/v1/runs/{RUN}/pair"),
        None,
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        value["errors"][0]["detail"]
            .as_str()
            .unwrap()
            .contains(PROJECT_HEADER)
    );
    let (status, _, value) = json(request_as(
        app,
        Method::GET,
        &format!("/api/v1/runs/{RUN}/pair"),
        None,
        Some("foreign"),
    ))
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(value["errors"][0]["detail"], "Project not found.");
}

#[tokio::test]
async fn sessions_are_isolated_and_survive_service_recreation() {
    let store = MemorySessionStore::new();
    let app = router(
        service(store.clone(), Arc::new(Immediate)),
        access("project"),
    );
    let id = create(app.clone()).await;
    let (status, _, created) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/runs/{RUN}/sessions"),
        Some(json!({"model":"openai/not-a-real-model"})),
    ))
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(created["model"], "not-a-real-model");
    assert_eq!(created["provider"], "openai");
    let other = router(service(store.clone(), Arc::new(Immediate)), access("other"));
    let (status, _, value) = json(request_as(
        other,
        Method::GET,
        &format!("/api/v1/sessions/{id}"),
        None,
        Some("other"),
    ))
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(value["errors"][0]["detail"], "Session not found.");
    let restarted = router(service(store, Arc::new(Immediate)), access("project"));
    let (status, _, detail) = json(request(
        restarted.clone(),
        Method::GET,
        &format!("/api/v1/sessions/{id}"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["last_seq"], 1);
    assert!(detail.get("messages").is_none());
    let (status, _, events) = json(request(
        restarted,
        Method::GET,
        &format!("/api/v1/sessions/{id}/events?since_seq=1&limit=1"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(events["data"].as_array().unwrap().len(), 1);
    assert_eq!(events["data"][0]["event"], "run.session.created");
    assert_eq!(events["meta"]["has_more"], false);
}

#[tokio::test]
async fn immediate_turn_replays_and_closes_after_success() {
    let store = MemorySessionStore::new();
    let app = router(service(store, Arc::new(Immediate)), access("project"));
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers().get("x-scarlett-turn-id").unwrap(), TURN);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let names = event_names(&bytes);
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "run.session.turn.started")
            .count(),
        1
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "run.session.user_message")
            .count(),
        1
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "run.session.turn.succeeded")
            .count(),
        1
    );
    let (_, _, detail) = json(request(
        app,
        Method::GET,
        &format!("/api/v1/sessions/{id}"),
        None,
    ))
    .await;
    assert_eq!(detail["status"], "idle");
    assert_eq!(detail["last_seq"], 4);
}

#[tokio::test]
async fn second_turn_replays_only_its_own_events() {
    let store = MemorySessionStore::new();
    let app = router(service(store, Arc::new(Immediate)), access("project"));
    let id = create(app.clone()).await;
    let first = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    let _ = to_bytes(first.into_body(), 1024 * 1024).await.unwrap();
    let second = request(
        app,
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":OTHER_TURN,"input":"again"})),
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    let bytes = to_bytes(second.into_body(), 1024 * 1024).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let names = event_names(text.as_bytes());
    assert_eq!(
        names,
        [
            "run.session.turn.started",
            "run.session.user_message",
            "run.session.turn.succeeded"
        ]
    );
    assert_eq!(text.matches(OTHER_TURN).count(), 3);
    assert!(!text.contains(TURN));
}

#[tokio::test]
async fn active_turn_conflicts_and_interrupt_closes_the_original_stream() {
    let store = MemorySessionStore::new();
    let app = router(service(store, Arc::new(Blocking)), access("project"));
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, headers, value) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":OTHER_TURN,"input":"again"})),
    ))
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(headers.get("x-scarlett-active-turn-id").unwrap(), TURN);
    assert_eq!(value["errors"][0]["code"], "session_active_turn");
    let (status, _, interrupted) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(interrupted["event"], "run.session.turn.interrupt_requested");
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        to_bytes(response.into_body(), 1024 * 1024),
    )
    .await
    .unwrap()
    .unwrap();
    let names = event_names(&bytes);
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "run.session.turn.started")
            .count(),
        1
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "run.session.user_message")
            .count(),
        1
    );
    assert_eq!(
        names
            .iter()
            .filter(|name| name.as_str() == "run.session.turn.interrupted")
            .count(),
        1
    );
    let (status, _, _) = json(request(
        app,
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn concurrent_interrupts_persist_only_one_terminal_event() {
    let store = MemorySessionStore::new();
    let app = router(
        service(store.clone(), Arc::new(Blocking)),
        access("project"),
    );
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut requests = Vec::new();
    for _ in 0..8 {
        let uri = format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt");
        requests.push(tokio::spawn(request(app.clone(), Method::POST, &uri, None)));
    }
    let mut statuses = Vec::new();
    for request in requests {
        statuses.push(request.await.unwrap().status());
    }
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::ACCEPTED)
            .count(),
        1
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|status| **status == StatusCode::CONFLICT)
            .count(),
        7
    );
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        to_bytes(response.into_body(), 1024 * 1024),
    )
    .await
    .unwrap()
    .unwrap();
    let events = stored_events(&store, &id).await;
    let terminals: Vec<_> = events.iter().filter(|event| event.ends_turn()).collect();
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].event, "run.session.turn.interrupted");
}

#[tokio::test]
async fn panicking_engine_releases_the_active_turn() {
    let store = MemorySessionStore::new();
    let app = router(
        service(store.clone(), Arc::new(Panicking)),
        access("project"),
    );
    let id = create(app.clone()).await;
    for turn in [TURN, OTHER_TURN] {
        let response = request(
            app.clone(),
            Method::POST,
            &format!("/api/v1/sessions/{id}/turns"),
            Some(json!({"turn_id":turn,"input":"hello"})),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            to_bytes(response.into_body(), 1024 * 1024),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            event_names(&bytes).last().map(String::as_str),
            Some("run.session.turn.failed")
        );
        let events = stored_events(&store, &id).await;
        let terminals: Vec<_> = events
            .iter()
            .filter(|event| event.ends_turn() && event.turn_id() == Some(turn.parse().unwrap()))
            .collect();
        assert_eq!(terminals.len(), 1, "{events:?}");
        assert_eq!(terminals[0].event, "run.session.turn.failed");
        assert_eq!(
            terminals[0].properties["error"],
            json!("Turn engine panicked.")
        );
        let (status, _, detail) = json(request(
            app.clone(),
            Method::GET,
            &format!("/api/v1/sessions/{id}"),
            None,
        ))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(detail["status"], "failed");
        assert!(detail["active_turn"].is_null());
    }
}

#[tokio::test]
async fn failed_turn_is_visible_and_retry_metadata_is_preserved() {
    let store = MemorySessionStore::new();
    let app = router(service(store, Arc::new(Failing)), access("project"));
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(text.contains("model_unavailable"));
    assert!(text.contains("provider unavailable"));
    let (_, _, detail) = json(request(
        app,
        Method::GET,
        &format!("/api/v1/sessions/{id}"),
        None,
    ))
    .await;
    assert_eq!(detail["status"], "failed");
    assert!(detail["active_turn"].is_null());
}

#[tokio::test]
async fn attach_replays_existing_events_and_forwards_live_events_once() {
    let store = MemorySessionStore::new();
    let app = router(service(store, Arc::new(Immediate)), access("project"));
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::GET,
        &format!("/api/v1/sessions/{id}/attach?since_seq=1"),
        None,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut buffered = Vec::new();
    assert!(
        next_sse(&mut body, &mut buffered)
            .await
            .contains("event: run.session.created")
    );
    let response = request(
        app,
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    let _ = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let mut names = Vec::new();
    for _ in 0..3 {
        names.extend(event_names(
            next_sse(&mut body, &mut buffered).await.as_bytes(),
        ));
    }
    assert_eq!(
        names,
        [
            "run.session.turn.started",
            "run.session.user_message",
            "run.session.turn.succeeded"
        ]
    );
}

struct ReplayHandoffStore {
    inner: Arc<MemorySessionStore>,
    inject: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl SessionStore for ReplayHandoffStore {
    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: Value,
        ts: jiff::Timestamp,
    ) -> Result<super::sessions::SessionEvent, super::sessions::StoreError> {
        self.inner
            .append(scope, run_id, session_id, event, properties, ts)
            .await
    }

    async fn list_from(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        since_seq: u32,
        limit: usize,
    ) -> Result<Vec<super::sessions::SessionEvent>, super::sessions::StoreError> {
        let events = self
            .inner
            .list_from(scope, session_id, since_seq, limit)
            .await?;
        if self
            .inject
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
        {
            self.inner
                .append(
                    scope,
                    &RUN.parse().unwrap(),
                    session_id,
                    "run.session.test.handoff",
                    json!({}),
                    jiff::Timestamp::now(),
                )
                .await?;
        }
        Ok(events)
    }

    async fn project(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<ProjectedSession>, StoreError> {
        self.inner.project(scope, session_id).await
    }

    async fn project_run_page(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RunSessionMetadata>, StoreError> {
        self.inner.project_run_page(scope, run_id, order, limit, offset).await
    }

    async fn last_seq(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<u32>, super::sessions::StoreError> {
        self.inner.last_seq(scope, session_id).await
    }

    async fn owner(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<Ulid>, super::sessions::StoreError> {
        self.inner.owner(scope, session_id).await
    }

    fn subscribe(&self) -> tokio::sync::broadcast::Receiver<super::sessions::LiveEvent> {
        self.inner.subscribe()
    }
}

#[tokio::test]
async fn attach_delivers_an_event_committed_during_replay_exactly_once() {
    let inner = MemorySessionStore::new();
    let store = Arc::new(ReplayHandoffStore {
        inner: inner.clone(),
        inject: std::sync::atomic::AtomicBool::new(false),
    });
    let app = router(
        service(store.clone(), Arc::new(Immediate)),
        access("project"),
    );
    let id = create(app.clone()).await;
    store
        .inject
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let response = request(
        app,
        Method::GET,
        &format!("/api/v1/sessions/{id}/attach?since_seq=1"),
        None,
    )
    .await;
    let mut body = response.into_body();
    let mut buffered = Vec::new();
    let first = next_sse(&mut body, &mut buffered).await;
    let second = next_sse(&mut body, &mut buffered).await;
    assert!(first.contains("id: 1"));
    assert!(first.contains("event: run.session.created"));
    assert!(second.contains("id: 2"));
    assert!(second.contains("event: run.session.test.handoff"));
    let events = inner
        .list_from(&Scope::new("org", "project"), &id.parse().unwrap(), 1, 10)
        .await
        .unwrap();
    assert_eq!(events.len(), 2);
}

#[tokio::test]
async fn disconnecting_turn_stream_does_not_interrupt_the_turn() {
    let release = Arc::new(tokio::sync::Notify::new());
    let store = MemorySessionStore::new();
    let app = router(
        service(store, Arc::new(Gated(release.clone()))),
        access("project"),
    );
    let id = create(app.clone()).await;
    let response = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    drop(response);
    tokio::task::yield_now().await;
    let (status, _, _) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":OTHER_TURN,"input":"again"})),
    ))
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let (_, _, detail) = json(request(
                app.clone(),
                Method::GET,
                &format!("/api/v1/sessions/{id}"),
                None,
            ))
            .await;
            if detail["status"] == "idle" && detail["last_seq"] == 4 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

async fn stored_events(
    store: &MemorySessionStore,
    session: &str,
) -> Vec<super::sessions::SessionEvent> {
    store
        .list_from(
            &Scope::new("org", "project"),
            &session.parse().unwrap(),
            1,
            100,
        )
        .await
        .unwrap()
}

#[path = "sessions/persistence-tests.rs"]
mod persistence_tests;
