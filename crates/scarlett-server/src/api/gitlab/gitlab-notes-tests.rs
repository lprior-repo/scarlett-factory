use axum::extract::State;
use axum::response::IntoResponse;
use std::sync::{Arc, Mutex};

use super::super::notes::DirectGitLab;
use serde_json::{Value, json};

const MARKER: &str = "scarlett-review-v1";
const PROJECT: &str = "group/repo";
const IID: u64 = 7;

#[derive(Clone, Default)]
struct Server {
    mr_state: Arc<Mutex<Value>>,
    notes_pages: Arc<Mutex<Vec<Value>>>,
    writes: Arc<Mutex<Vec<(String, String, String)>>>, // (method, path, body)
    notes_status: Arc<Mutex<Option<u16>>>,
}

struct TestServer {
    client: DirectGitLab,
    server: Server,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    fn writes(&self) -> Vec<(String, String, String)> {
        self.server.writes.lock().unwrap().clone()
    }
}

fn note(id: u64, author: &str, body: impl AsRef<str>, system: bool) -> Value {
    let body = body.as_ref();
    json!({"id": id, "body": body, "system": system, "author": {"username": author}})
}

async fn serve(server: Server, mr: Value, notes_pages: Vec<Value>) -> TestResult<TestServer> {
    *server.mr_state.lock().unwrap() = mr;
    *server.notes_pages.lock().unwrap() = notes_pages;
    let app = axum::Router::new()
        .route("/api/v4/user", axum::routing::get(user))
        .route(
            "/api/v4/projects/{project}/merge_requests/{iid}",
            axum::routing::get(merge_request),
        )
        .route(
            "/api/v4/projects/{project}/merge_requests/{iid}/notes",
            axum::routing::get(notes).post(create_note),
        )
        .route(
            "/api/v4/projects/{project}/merge_requests/{iid}/notes/{note_id}",
            axum::routing::put(update_note),
        )
        .with_state(server.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = DirectGitLab::new(&format!("http://{address}"), "fixture-token")
        .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    Ok(TestServer {
        client,
        server,
        task,
    })
}

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn user() -> axum::Json<Value> {
    axum::Json(json!({"username": "reviewbot"}))
}

async fn merge_request(State(server): axum::extract::State<Server>) -> axum::Json<Value> {
    axum::Json(server.mr_state.lock().unwrap().clone())
}

async fn notes(
    State(server): axum::extract::State<Server>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    if let Some(status) = *server.notes_status.lock().unwrap() {
        return axum::http::StatusCode::from_u16(status)
            .unwrap()
            .into_response();
    }
    let page: usize = params
        .get("page")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1);
    let pages = server.notes_pages.lock().unwrap();
    let body = pages
        .get(page.saturating_sub(1))
        .cloned()
        .unwrap_or_else(|| json!([]));
    axum::Json(body).into_response()
}

async fn create_note(
    State(server): axum::extract::State<Server>,
    axum::extract::Path((_project, _iid)): axum::extract::Path<(String, u64)>,
    body: String,
) -> axum::Json<Value> {
    server
        .writes
        .lock()
        .unwrap()
        .push(("POST".into(), "/notes".into(), body));
    axum::Json(json!({"id": 99}))
}

async fn update_note(
    State(server): axum::extract::State<Server>,
    axum::extract::Path((_project, _iid, note_id)): axum::extract::Path<(String, u64, u64)>,
    body: String,
) -> axum::Json<Value> {
    server
        .writes
        .lock()
        .unwrap()
        .push(("PUT".into(), format!("/notes/{note_id}"), body));
    axum::Json(json!({"id": note_id}))
}

#[tokio::test]
async fn open_merge_request_head_returns_sha() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha": "a".repeat(40)}),
        vec![],
    )
    .await?;
    assert_eq!(
        server.client.merge_request_head(PROJECT, IID).await?,
        Some("a".repeat(40))
    );
    Ok(())
}

#[tokio::test]
async fn closed_merge_request_head_is_none() -> TestResult {
    for state in ["closed", "merged", "locked"] {
        let server = serve(Server::default(), json!({"state": state}), vec![]).await?;
        assert_eq!(server.client.merge_request_head(PROJECT, IID).await?, None);
    }
    Ok(())
}

#[tokio::test]
async fn creates_note_when_none_exists() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![json!([note(1, "someone", "unrelated", false)])],
    )
    .await?;
    server
        .client
        .upsert_note(PROJECT, IID, MARKER, "verdict body", "head")
        .await?;
    let writes = server.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "POST");
    assert_eq!(
        serde_json::from_str::<Value>(&writes[0].2)?,
        json!({"body": "verdict body"})
    );
    Ok(())
}

#[tokio::test]
async fn updates_own_note_when_body_differs() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![json!([note(
            42,
            "reviewbot",
            format!("prefix {MARKER} old"),
            false
        )])],
    )
    .await?;
    server
        .client
        .upsert_note(PROJECT, IID, MARKER, "new body", "head")
        .await?;
    let writes = server.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "PUT");
    assert_eq!(writes[0].1, "/notes/42");
    assert_eq!(
        serde_json::from_str::<Value>(&writes[0].2)?,
        json!({"body": "new body"})
    );
    Ok(())
}

#[tokio::test]
async fn equal_body_sends_no_write() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![json!([note(
            42,
            "reviewbot",
            format!("{MARKER}\napprove"),
            false
        )])],
    )
    .await?;
    server
        .client
        .upsert_note(PROJECT, IID, MARKER, &format!("{MARKER}\napprove"), "head")
        .await?;
    assert!(server.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn strangers_note_with_marker_is_not_edited() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![json!([
            note(5, "someoneelse", format!("{MARKER} takeover"), false),
            note(6, "other", format!("{MARKER} again"), false)
        ])],
    )
    .await?;
    server
        .client
        .upsert_note(PROJECT, IID, MARKER, "ours", "head")
        .await?;
    let writes = server.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "POST");
    Ok(())
}

#[tokio::test]
async fn system_note_with_marker_is_ignored() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![json!([note(
            5,
            "reviewbot",
            format!("{MARKER} system"),
            true
        )])],
    )
    .await?;
    server
        .client
        .upsert_note(PROJECT, IID, MARKER, "ours", "head")
        .await?;
    let writes = server.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "POST");
    Ok(())
}

#[tokio::test]
async fn note_on_second_page_is_updated() -> TestResult {
    let page_one: Vec<Value> = (1..=100)
        .map(|id| note(id, "someone", "unrelated", false))
        .collect();
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![
            Value::Array(page_one),
            json!([note(200, "reviewbot", format!("{MARKER} old"), false)]),
            json!([]),
        ],
    )
    .await?;
    server
        .client
        .upsert_note(PROJECT, IID, MARKER, "updated", "head")
        .await?;
    let writes = server.writes();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].0, "PUT");
    assert_eq!(writes[0].1, "/notes/200");
    Ok(())
}

#[tokio::test]
async fn full_pages_without_our_note_refuse_to_post() -> TestResult {
    let page: Value = Value::Array(
        (1..=100)
            .map(|id| note(id, "someone", "unrelated", false))
            .collect(),
    );
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![page; 20],
    )
    .await?;
    let result = server
        .client
        .upsert_note(PROJECT, IID, MARKER, "body", "head")
        .await;
    assert!(result.is_err());
    assert!(server.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn notes_listing_failure_sends_no_write() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![],
    )
    .await?;
    *server.server.notes_status.lock().unwrap() = Some(500);
    let result = server
        .client
        .upsert_note(PROJECT, IID, MARKER, "body", "head")
        .await
        .map(|_| ())
        .map_err(|error| error.clone());
    assert!(result.is_err());
    assert!(server.writes().is_empty());
    Ok(())
}

#[tokio::test]
async fn username_lookup_failure_sends_no_write() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = axum::Router::new().route(
        "/api/v4/user",
        axum::routing::get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
    );
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = DirectGitLab::new(&format!("http://{address}"), "fixture-token")
        .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
    let result = client
        .upsert_note(PROJECT, IID, MARKER, "body", "head")
        .await;
    task.abort();
    assert!(result.is_err());
    Ok(())
}

#[tokio::test]
async fn error_messages_never_contain_the_token() -> TestResult {
    let server = serve(
        Server::default(),
        json!({"state": "opened", "sha":"head"}),
        vec![],
    )
    .await?;
    *server.server.notes_status.lock().unwrap() = Some(401);
    let error = server
        .client
        .upsert_note(PROJECT, IID, MARKER, "body", "head")
        .await
        .expect_err("401 listing must fail");
    assert!(!error.contains("fixture-token"));
    Ok(())
}
