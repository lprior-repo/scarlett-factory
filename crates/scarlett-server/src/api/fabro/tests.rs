use std::collections::{HashMap, HashSet};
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
    AccessControl, AccessKind, ApiError, MemorySessionStore, Scope, SessionService, SessionStore,
    StaticRuns, TurnEngine, TurnEventSink, TurnFailure, TurnOutcome, TurnRequest, TurnRunFuture,
    Ulid,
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
        request: &axum::extract::Request,
        kind: AccessKind,
    ) -> Result<Scope, ApiError> {
        self.kinds.lock().unwrap().push(kind);
        let Some(project) = request
            .headers()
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

struct Racing(Arc<tokio::sync::Notify>);

impl TurnEngine for Racing {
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

async fn next_sse(body: &mut Body, buffered: &mut Vec<u8>) -> String {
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
        Some(json!({"title":"Ask Fabro"})),
    ))
    .await;
    assert_eq!(status, StatusCode::CREATED, "{value}");
    value["id"].as_str().unwrap().to_owned()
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
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        value,
        json!({"run_id":RUN,"current_pair":null,"targets":[]})
    );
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
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        assert_eq!(value["errors"][0]["code"], "pair_unsupported");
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
    assert_eq!(response.headers().get("x-fabro-turn-id").unwrap(), TURN);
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
    assert_eq!(headers.get("x-fabro-active-turn-id").unwrap(), TURN);
    assert_eq!(value["errors"][0]["code"], "session_active_turn");
    let (status, _, interrupted) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(interrupted["event"], "run.session.turn.interrupted");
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
    let events = store
        .list_from(&Scope::new("org", "project"), &id.parse().unwrap(), 1, 100)
        .await
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event == "run.session.turn.interrupted")
            .count(),
        1
    );
    let _ = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
}

#[tokio::test]
async fn panicking_engine_releases_the_active_turn() {
    let store = MemorySessionStore::new();
    let app = router(
        service(store.clone(), Arc::new(Panicking)),
        access("project"),
    );
    let id = create(app.clone()).await;
    let first = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":TURN,"input":"hello"})),
    )
    .await;
    assert_eq!(first.status(), StatusCode::OK);
    drop(first);
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let second = request(
                app.clone(),
                Method::POST,
                &format!("/api/v1/sessions/{id}/turns"),
                Some(json!({"turn_id":OTHER_TURN,"input":"again"})),
            )
            .await;
            if second.status() != StatusCode::CONFLICT {
                assert_eq!(second.status(), StatusCode::OK);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let events = stored_events(&store, &id).await;
    let terminals: Vec<_> = events.iter().filter(|event| event.ends_turn()).collect();
    assert_eq!(terminals.len(), 1, "{events:?}");
    assert_eq!(terminals[0].event, "run.session.turn.failed");
    assert_eq!(
        terminals[0].properties["error"],
        json!("Turn engine panicked.")
    );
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

    async fn list_for_run(
        &self,
        scope: &Scope,
        run_id: &Ulid,
    ) -> Result<Vec<super::sessions::SessionEvent>, super::sessions::StoreError> {
        self.inner.list_for_run(scope, run_id).await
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

#[tokio::test]
#[ignore = "requires an opted-in disposable loopback PostgreSQL database"]
async fn postgres_store_allocates_dense_sequences_and_isolates_projects() {
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("SCARLETT_PG_TEST_URL")
        .expect("SCARLETT_PG_TEST_URL is required for the PostgreSQL session store test");
    let options = url.parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    assert!(matches!(
        options.get_host(),
        "127.0.0.1" | "localhost" | "::1"
    ));
    let schema = format!("fb10_{}", uuid::Uuid::new_v4().simple());
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.options([("search_path", schema.as_str())]))
        .await
        .unwrap();
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&pool)
        .await
        .unwrap();
    for migration in [
        "/../../migrations/0150-api-sessions.sql",
        "/../../migrations/0461-session-turn-leases.sql",
    ] {
        let path = format!("{}{migration}", env!("CARGO_MANIFEST_DIR"));
        let migration = std::fs::read_to_string(path)
            .unwrap()
            .replace("public.", &format!("{schema}."));
        sqlx::raw_sql(&migration).execute(&pool).await.unwrap();
    }
    let store = super::sessions::PgSessionStore::new(pool.clone());
    let scope = Scope::new("org", "project");
    let foreign = Scope::new("org", "foreign");
    let run = RUN.parse::<Ulid>().unwrap();
    let session = Ulid::new();
    let mut tasks = Vec::new();
    for index in 0..12 {
        let store = store.clone();
        let scope = scope.clone();
        let session = session.clone();
        let run = run.clone();
        tasks.push(tokio::spawn(async move {
            store
                .append(
                    &scope,
                    &run,
                    &session,
                    "run.session.agent.message",
                    json!({"index":index}),
                    jiff::Timestamp::now(),
                )
                .await
                .unwrap()
        }));
    }
    let mut appended = Vec::new();
    for task in tasks {
        appended.push(task.await.unwrap());
    }
    let mut sequences = appended.iter().map(|event| event.seq).collect::<Vec<_>>();
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=12).collect::<Vec<_>>());
    assert_eq!(store.last_seq(&scope, &session).await.unwrap(), Some(12));
    assert_eq!(store.last_seq(&foreign, &session).await.unwrap(), None);
    assert_eq!(
        store.owner(&scope, &session).await.unwrap(),
        Some(run.clone())
    );
    assert_eq!(store.owner(&foreign, &session).await.unwrap(), None);
    let events = store.list_from(&scope, &session, 1, 20).await.unwrap();
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (1..=12).collect::<Vec<_>>()
    );
    assert!(
        store
            .list_from(&foreign, &session, 1, 20)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.list_for_run(&scope, &run).await.unwrap().len(), 12);
    assert!(store.list_for_run(&foreign, &run).await.unwrap().is_empty());
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&pool)
        .await
        .unwrap();
}

/// Store that fails only the interrupt append, to exercise the op-7 error
/// path without a database.
struct FailOnInterrupt {
    inner: Arc<MemorySessionStore>,
}

#[async_trait::async_trait]
impl SessionStore for FailOnInterrupt {
    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: Value,
        ts: jiff::Timestamp,
    ) -> Result<super::sessions::SessionEvent, super::sessions::StoreError> {
        if event == "run.session.turn.interrupted" {
            return Err(super::sessions::StoreError::Persistence(
                "injected interrupt failure".to_owned(),
            ));
        }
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
        self.inner
            .list_from(scope, session_id, since_seq, limit)
            .await
    }

    async fn list_for_run(
        &self,
        scope: &Scope,
        run_id: &Ulid,
    ) -> Result<Vec<super::sessions::SessionEvent>, super::sessions::StoreError> {
        self.inner.list_for_run(scope, run_id).await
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
async fn removed_session_routes_answer_bare_not_found() {
    let app = router(
        service(MemorySessionStore::new(), Arc::new(Immediate)),
        access("project"),
    );
    let id = create(app.clone()).await;
    for (method, uri) in [
        (Method::PATCH, format!("/api/v1/sessions/{id}")),
        (Method::DELETE, format!("/api/v1/sessions/{id}")),
        (Method::GET, format!("/api/v1/sessions/{id}/turns")),
        (Method::GET, format!("/api/v1/sessions/{id}/turns/{TURN}")),
        (Method::POST, format!("/api/v1/sessions/{id}/turns/{TURN}")),
    ] {
        let response = request(app.clone(), method.clone(), &uri, Some(json!({}))).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        let body = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        assert!(body.is_empty(), "{method} {uri} returned a body");
    }
}

#[tokio::test]
async fn session_list_pagination_reports_has_more_only_when_another_row_exists() {
    let app = router(
        service(MemorySessionStore::new(), Arc::new(Immediate)),
        access("project"),
    );
    for title in ["one", "two", "three"] {
        let (status, _, value) = json(request(
            app.clone(),
            Method::POST,
            &format!("/api/v1/runs/{RUN}/sessions"),
            Some(json!({"title": title})),
        ))
        .await;
        assert_eq!(status, StatusCode::CREATED, "{value}");
    }
    for (query, expected_len, expected_more) in [
        ("page[limit]=2&page[offset]=0", 2, true),
        ("page[limit]=3&page[offset]=0", 3, false),
        ("page[limit]=2&page[offset]=1", 2, false),
        ("page[limit]=1&page[offset]=1", 1, true),
        ("page[limit]=2&page[offset]=2", 1, false),
        ("page[limit]=2&page[offset]=3", 0, false),
        ("page[limit]=1&page[offset]=5", 0, false),
    ] {
        let (status, _, value) = json(request(
            app.clone(),
            Method::GET,
            &format!("/api/v1/runs/{RUN}/sessions?{query}"),
            None,
        ))
        .await;
        assert_eq!(status, StatusCode::OK, "{query}: {value}");
        assert_eq!(
            value["data"].as_array().unwrap().len(),
            expected_len,
            "{query}: {value}"
        );
        assert_eq!(value["meta"]["has_more"], expected_more, "{query}: {value}");
    }
}

#[tokio::test]
async fn interrupt_store_error_returns_500_and_releases_the_lease() {
    let store = Arc::new(FailOnInterrupt {
        inner: MemorySessionStore::new(),
    });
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
    let (status, _, value) = json(request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt"),
        None,
    ))
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{value}");
    // The failed interrupt must not leave the session locked forever.
    let second = request(
        app.clone(),
        Method::POST,
        &format!("/api/v1/sessions/{id}/turns"),
        Some(json!({"turn_id":OTHER_TURN,"input":"again"})),
    )
    .await;
    assert_eq!(second.status(), StatusCode::OK);
    drop(response);
    drop(second);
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

#[tokio::test]
async fn terminal_event_racing_an_interrupt_is_persisted_exactly_once() {
    for _ in 0..4 {
        let release = Arc::new(tokio::sync::Notify::new());
        let store = MemorySessionStore::new();
        let app = router(
            service(store.clone(), Arc::new(Racing(release.clone()))),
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
        let uri = format!("/api/v1/sessions/{id}/turns/{TURN}/interrupt");
        let interrupt = tokio::spawn(request(app.clone(), Method::POST, &uri, None));
        release.notify_one();
        let status = interrupt.await.unwrap().status();
        assert!(
            matches!(status, StatusCode::ACCEPTED | StatusCode::CONFLICT),
            "{status}"
        );
        let _ = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if stored_events(&store, &id)
                    .await
                    .iter()
                    .any(|event| event.ends_turn())
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let events = stored_events(&store, &id).await;
        let terminals: Vec<_> = events.iter().filter(|event| event.ends_turn()).collect();
        assert_eq!(terminals.len(), 1, "{events:?}");
        assert_eq!(terminals[0].turn_id(), Some(TURN.parse().unwrap()));
        assert_eq!(events.last().map(|event| event.ends_turn()), Some(true));
        let (_, _, detail) = json(request(
            app,
            Method::GET,
            &format!("/api/v1/sessions/{id}"),
            None,
        ))
        .await;
        assert!(detail["active_turn"].is_null());
    }
}

#[tokio::test]
async fn expired_lease_is_recovered_and_a_live_lease_is_left_alone() {
    let store = MemorySessionStore::new();
    let scope = Scope::new("org", "project");
    let run = RUN.parse::<Ulid>().unwrap();
    let session = Ulid::new();
    let turn = TURN.parse::<Ulid>().unwrap();
    for event in [
        ("run.session.created", json!({"title":"Ask Fabro"})),
        (
            "run.session.turn.started",
            json!({"turn_id":turn,"input":"hello"}),
        ),
    ] {
        store
            .append(
                &scope,
                &run,
                &session,
                event.0,
                event.1,
                jiff::Timestamp::now(),
            )
            .await
            .unwrap();
    }
    assert!(
        store
            .claim_lease(&scope, &session, &turn, "old-server")
            .await
            .unwrap()
    );
    store.expire_leases_for_test();
    assert_eq!(store.recover_unfinished().await.unwrap(), 1);
    let events = stored_events(&store, &session.to_string()).await;
    let interrupted: Vec<_> = events
        .iter()
        .filter(|event| event.event == "run.session.turn.interrupted")
        .collect();
    assert_eq!(interrupted.len(), 1, "{events:?}");
    assert_eq!(interrupted[0].properties["recovered"], json!(true));
    assert_eq!(interrupted[0].properties["error"], json!("Interrupted."));
    assert_eq!(interrupted[0].turn_id(), Some(turn.clone()));
    assert_eq!(store.recover_unfinished().await.unwrap(), 0);
    assert!(
        store
            .claim_lease(&scope, &session, &turn, "new-server")
            .await
            .unwrap(),
        "an expired lease must not block the replacement server"
    );

    let live_session = Ulid::new();
    let live_turn = OTHER_TURN.parse::<Ulid>().unwrap();
    for event in [
        ("run.session.created", json!({"title":"Live"})),
        (
            "run.session.turn.started",
            json!({"turn_id":live_turn,"input":"hello"}),
        ),
    ] {
        store
            .append(
                &scope,
                &run,
                &live_session,
                event.0,
                event.1,
                jiff::Timestamp::now(),
            )
            .await
            .unwrap();
    }
    assert!(
        store
            .claim_lease(&scope, &live_session, &live_turn, "live-server")
            .await
            .unwrap()
    );
    assert_eq!(
        store.recover_unfinished().await.unwrap(),
        0,
        "a server with a live lease still owns its turn"
    );
    assert!(
        stored_events(&store, &live_session.to_string())
            .await
            .iter()
            .all(|event| !event.ends_turn())
    );
    assert!(
        !store
            .claim_lease(&scope, &live_session, &live_turn, "other-server")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn run_from_another_project_is_not_reachable() {
    let store = MemorySessionStore::new();
    let foreign_app = router(service(store.clone(), Arc::new(Immediate)), access("other"));
    let (status, _, created) = json(request_as(
        foreign_app,
        Method::POST,
        &format!("/api/v1/runs/{RUN}/sessions"),
        Some(json!({"title":"Foreign"})),
        Some("other"),
    ))
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = created["id"].as_str().unwrap().to_owned();
    let app = router(
        service(store.clone(), Arc::new(Immediate)),
        access("project"),
    );
    for (method, suffix) in [
        (Method::GET, String::new()),
        (Method::POST, "/turns".to_owned()),
        (Method::GET, "/events?since_seq=1".to_owned()),
        (Method::GET, "/attach?since_seq=1".to_owned()),
    ] {
        let body = (method == Method::POST).then(|| json!({"turn_id":TURN,"input":"hello"}));
        let (status, _, value) = json(request_as(
            app.clone(),
            method.clone(),
            &format!("/api/v1/sessions/{id}{suffix}"),
            body,
            Some("project"),
        ))
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {suffix}: {value}");
        assert_eq!(value["errors"][0]["detail"], "Session not found.");
    }
    assert!(
        store
            .list_from(&Scope::new("org", "project"), &id.parse().unwrap(), 1, 100)
            .await
            .unwrap()
            .is_empty(),
        "no event may be written under the foreign project scope"
    );
    assert_eq!(
        store
            .list_from(&Scope::new("org", "other"), &id.parse().unwrap(), 1, 100)
            .await
            .unwrap()
            .len(),
        1
    );
}
