use super::*;
use axum::extract::State;
use axum::response::IntoResponse;
use std::collections::VecDeque;
use tokio::sync::Mutex;

const SHA: &str = "1234567890123456789012345678901234567890";
const API: &str = "/self-managed/api/v4/projects/9901/merge_requests";

struct Expected {
    method: Method,
    target: String,
    key: Option<uuid::Uuid>,
    request: Value,
    response: Value,
    next: Option<&'static str>,
}

type Queue = Arc<Mutex<VecDeque<Expected>>>;

async fn verify(State(queue): State<Queue>, request: axum::extract::Request) -> axum::response::Response {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, 72 * 1024).await else {
        return StatusCode::PAYLOAD_TOO_LARGE.into_response();
    };
    let payload = if bytes.is_empty() { Value::Null } else {
        match serde_json::from_slice(&bytes) {
            Ok(payload) => payload,
            Err(_) => return StatusCode::BAD_REQUEST.into_response(),
        }
    };
    let key = parts.headers.get("idempotency-key").and_then(|key| key.to_str().ok());
    let mut queue = queue.lock().await;
    let Some(expected) = queue.front() else { return StatusCode::TEAPOT.into_response() };
    if parts.method != expected.method || parts.uri.path_and_query().map(|value| value.as_str()) != Some(expected.target.as_str())
        || key != expected.key.map(|key| key.to_string()).as_deref() || payload != expected.request
        || parts.headers.get("private-token").is_none_or(|token| token != "synthetic-gitlab-token")
    {
        return StatusCode::TEAPOT.into_response();
    }
    let Some(expected) = queue.pop_front() else { return StatusCode::TEAPOT.into_response() };
    let mut response = axum::Json(expected.response).into_response();
    if let Some(next) = expected.next {
        response.headers_mut().insert("x-next-page", header::HeaderValue::from_static(next));
    }
    response
}

async fn mock(expected: Vec<Expected>) -> TestResult<(GitLabServer, Queue)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let queue = Arc::new(Mutex::new(expected.into()));
    let app = axum::Router::new().fallback(verify).with_state(Arc::clone(&queue));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.expect("local GitLab fixture failed");
    });
    Ok((GitLabServer { base_url: format!("http://{address}/self-managed"), task }, queue))
}

async fn action(router: &Router, method: Method, suffix: &str, key: Option<uuid::Uuid>, body: Value) -> TestResult<(StatusCode, Value)> {
    let separator = if suffix.contains('?') { '&' } else { '?' };
    let path = format!("/web/gitlab/projects/{PROJECT_REPOSITORY}/{suffix}{separator}factoryProjectId={PROJECT}");
    let mut request = Request::builder().method(method).uri(path)
        .extension(crate::connection_metadata::loopback())
        .header(header::HOST, "localhost").header(header::ORIGIN, "http://localhost");
    if let Some(key) = key { request = request.header("idempotency-key", key.to_string()); }
    let body = if body.is_null() { Body::empty() } else {
        request = request.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&body)?)
    };
    let response = router.clone().oneshot(request.body(body)?).await?;
    let (parts, body) = response.into_parts();
    Ok((parts.status, serde_json::from_slice(&to_bytes(body, 64 * 1024).await?)?))
}

fn expected(method: Method, suffix: &str, key: Option<uuid::Uuid>, request: Value, response: Value, next: Option<&'static str>) -> Expected {
    Expected { method, target: format!("{API}{suffix}"), key, request, response, next }
}

#[tokio::test]
async fn gitlab_merge_request_writes_are_scoped_and_replayed_from_postgres() -> TestResult {
    let fx = fixture().await?;
    let create = uuid::Uuid::new_v4();
    let update = uuid::Uuid::new_v4();
    let merge = uuid::Uuid::new_v4();
    let title = "Promote the build";
    let (upstream, queue) = mock(vec![
        expected(Method::POST, "", Some(create), json!({"source_branch":"feature/review","target_branch":"trunk","title":title}), json!({"iid":8,"title":title}), None),
        expected(Method::PUT, "/8", Some(update), json!({"title":"Ready"}), json!({"iid":8,"title":"Ready"}), None),
        expected(Method::PUT, "/8/merge", Some(merge), json!({"sha":SHA}), json!({"iid":8,"state":"merged"}), None),
    ]).await?;
    crate::units::gitlab::ensure_action_schema(&fx.pool).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    let create_input = json!({"branch":"feature/review","base":"trunk","title":title});
    let got = action(&router, Method::POST, "pr", Some(create), create_input.clone()).await?;
    assert_eq!(got, (StatusCode::CREATED, json!({"iid":8,"title":title})));
    let restarted = gitlab_router(&fx, &upstream.base_url).await?;
    assert_eq!(action(&restarted, Method::POST, "pr", Some(create), create_input).await?, got);
    let conflict = action(&router, Method::PATCH, "prs/8", Some(create), json!({"title":"wrong"})).await?;
    assert_eq!(conflict, (StatusCode::CONFLICT, json!({"error":"gitlab_idempotency_key_reused"})));
    assert_eq!(action(&router, Method::PATCH, "prs/8", Some(update), json!({"title":"Ready"})).await?, (StatusCode::OK, json!({"iid":8,"title":"Ready"})));
    assert_eq!(action(&router, Method::POST, "prs/8/merge", Some(merge), json!({"sha":SHA})).await?, (StatusCode::OK, json!({"iid":8,"state":"merged"})));
    assert!(queue.lock().await.is_empty());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_gitlab_action_receipts WHERE request_key=ANY($1) AND outcome IS NOT NULL")
        .bind(vec![create, update, merge]).fetch_one(&fx.pool).await?;
    assert_eq!(count, 3);
    Ok(())
}

#[tokio::test]
async fn gitlab_discussions_and_pipelines_use_provider_pagination_and_receipts() -> TestResult {
    let fx = fixture().await?;
    let discussion = uuid::Uuid::new_v4();
    let pipeline = uuid::Uuid::new_v4();
    let (upstream, queue) = mock(vec![
        expected(Method::GET, "/8/discussions?page=1&per_page=100", None, Value::Null, json!([{"id":"d1"}]), Some("2")),
        expected(Method::GET, "/8/discussions?page=2&per_page=100", None, Value::Null, json!([{"id":"d2"}]), Some("")),
        expected(Method::POST, "/8/discussions", Some(discussion), json!({"body":"Test the boundary"}), json!({"id":"d3"}), None),
        expected(Method::POST, "/8/pipelines", Some(pipeline), Value::Null, json!({"id":18,"status":"pending"}), None),
        expected(Method::GET, "/8/pipelines?page=1&per_page=100", None, Value::Null, json!([{"id":18,"status":"success"}]), Some("")),
    ]).await?;
    crate::units::gitlab::ensure_action_schema(&fx.pool).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    assert_eq!(action(&router, Method::GET, "prs/8/discussions", None, Value::Null).await?, (StatusCode::OK,json!({"items":[{"id":"d1"}],"nextPage":2})));
    assert_eq!(action(&router, Method::GET, "prs/8/discussions?page=2", None, Value::Null).await?, (StatusCode::OK,json!({"items":[{"id":"d2"}],"nextPage":null})));
    assert_eq!(action(&router, Method::POST, "prs/8/discussions", Some(discussion), json!({"body":"Test the boundary"})).await?, (StatusCode::CREATED,json!({"id":"d3"})));
    let pending = (StatusCode::CREATED,json!({"id":18,"status":"pending"}));
    for _ in 0..2 {
        assert_eq!(action(&router, Method::POST, "prs/8/pipelines", Some(pipeline), Value::Null).await?, pending);
    }
    assert_eq!(action(&router, Method::GET, "prs/8/pipelines", None, Value::Null).await?, (StatusCode::OK,json!({"items":[{"id":18,"status":"success"}],"nextPage":null})));
    assert!(queue.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn gitlab_linked_host_mismatch_stops_provider_writes() -> TestResult {
    let fx = fixture().await?;
    let (upstream, queue) = mock(vec![]).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, "other-instance.invalid").await?;
    let (status, body) = action(&router, Method::POST, "prs/8/pipelines", Some(uuid::Uuid::new_v4()), Value::Null).await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(body["message"].as_str().is_some_and(|message| message.contains("other-instance.invalid")));
    assert!(queue.lock().await.is_empty());
    Ok(())
}
