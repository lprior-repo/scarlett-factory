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
    status: StatusCode,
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
    let Some(expected) = queue.front() else { return StatusCode::IM_A_TEAPOT.into_response() };
    if parts.method != expected.method || parts.uri.path_and_query().map(|value| value.as_str()) != Some(expected.target.as_str())
        || key != expected.key.map(|key| key.to_string()).as_deref() || payload != expected.request
        || parts.headers.get("private-token").is_none_or(|token| token != "synthetic-gitlab-token")
    {
        return StatusCode::IM_A_TEAPOT.into_response();
    }
    let Some(expected) = queue.pop_front() else { return StatusCode::IM_A_TEAPOT.into_response() };
    let mut response = (expected.status, axum::Json(expected.response)).into_response();
    if expected.status == StatusCode::TOO_MANY_REQUESTS {
        response.headers_mut().insert(header::RETRY_AFTER, header::HeaderValue::from_static("120"));
    }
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
        .header("x-scarlett-project", PROJECT)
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
    Expected { method, target: format!("{API}{suffix}"), key, request, response, status: StatusCode::OK, next }
}

#[tokio::test]
async fn gitlab_merge_request_writes_are_scoped_and_replayed_from_postgres() -> TestResult {
    let fx = fixture().await?;
    let create = uuid::Uuid::new_v4();
    let update = uuid::Uuid::new_v4();
    let merge = uuid::Uuid::new_v4();
    let title = "Promote the build";
    let (upstream, queue) = mock(vec![
        expected(Method::POST, "", Some(create), json!({"source_branch":"feature/review","target_branch":"trunk","title":title,"description":format!("\n\n<!-- scarlett-operation:{create} -->")}), json!({"iid":8,"title":title}), None),
        expected(Method::PUT, "/8", Some(update), json!({"title":"Ready"}), json!({"iid":8,"title":"Ready"}), None),
        expected(Method::PUT, "/8/merge", Some(merge), json!({"sha":SHA}), json!({"iid":8,"state":"merged","sha":SHA}), None),
    ]).await?;
    crate::units::gitlab::ensure_action_schema(&fx.pool).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    let create_input = json!({"branch":"feature/review","base":"trunk","title":title});
    let mut unbound = create_input.clone();
    unbound["bindingId"] = json!(uuid::Uuid::new_v4());
    let refused = action(&router, Method::POST, "pr", Some(create), unbound).await?;
    assert_eq!(refused.0, StatusCode::NOT_FOUND);
    assert_eq!(refused.1["error"], "gitlab_board_binding_failed");
    let got = action(&router, Method::POST, "pr", Some(create), create_input.clone()).await?;
    assert_eq!(got, (StatusCode::CREATED, json!({"iid":8,"title":title})));
    let restarted = gitlab_router(&fx, &upstream.base_url).await?;
    assert_eq!(action(&restarted, Method::POST, "pr", Some(create), create_input).await?, got);
    let conflict = action(&router, Method::PATCH, "prs/8", Some(create), json!({"title":"wrong"})).await?;
    assert_eq!(conflict, (StatusCode::CONFLICT, json!({"error":"gitlab_idempotency_key_reused"})));
    assert_eq!(action(&router, Method::PATCH, "prs/8", Some(update), json!({"title":"Ready"})).await?, (StatusCode::OK, json!({"iid":8,"title":"Ready"})));
    assert_eq!(action(&router, Method::POST, "prs/8/merge", Some(merge), json!({"sha":SHA})).await?, (StatusCode::OK, json!({"iid":8,"state":"merged","sha":SHA})));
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
        expected(Method::POST, "/8/discussions", Some(discussion), json!({"body":format!("Test the boundary\n\n<!-- scarlett-operation:{discussion} -->")}), json!({"id":"d3"}), None),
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
async fn gitlab_rejected_write_retries_but_uncertain_write_is_not_duplicated() -> TestResult {
    let fx = fixture().await?;
    let key = uuid::Uuid::new_v4();
    let body = json!({"body":"Keep one review thread"});
    let marked = json!({"body":format!("Keep one review thread\n\n<!-- scarlett-operation:{key} -->")});
    let mut rejected = expected(Method::POST, "/8/discussions", Some(key), marked.clone(), Value::Null, None);
    rejected.status = StatusCode::CONFLICT;
    let mut unknown = expected(Method::POST, "/8/discussions", Some(key), marked.clone(), Value::Null, None);
    unknown.status = StatusCode::BAD_GATEWAY;
    let result = json!({"id":"recovered", "notes":[marked]});
    let (upstream, queue) = mock(vec![rejected, unknown,
        expected(Method::GET, "/8/discussions?page=1&per_page=100", None, Value::Null, json!([result.clone()]), Some("")),
    ]).await?;
    crate::units::gitlab::ensure_action_schema(&fx.pool).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    for (status, code) in [
        (StatusCode::CONFLICT, "gitlab_action_rejected"),
        (StatusCode::BAD_GATEWAY, "gitlab_fetch_failed"),
    ] {
        let result = action(&router, Method::POST, "prs/8/discussions", Some(key), body.clone()).await?;
        assert_eq!(result.0, status, "{}", result.1);
        assert_eq!(result.1["error"], code);
    }
    let restarted = gitlab_router(&fx, &upstream.base_url).await?;
    for _ in 0..2 {
        let recovered = action(&restarted, Method::POST, "prs/8/discussions", Some(key), body.clone()).await?;
        assert_eq!(recovered, (StatusCode::CREATED, result.clone()));
    }
    assert!(queue.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn gitlab_rate_limited_write_sets_shared_cooldown_without_stranding_key() -> TestResult {
    let fx = fixture().await?;
    let key = uuid::Uuid::new_v4();
    let mut limited = expected(Method::POST, "/8/pipelines", Some(key), Value::Null, Value::Null, None);
    limited.status = StatusCode::TOO_MANY_REQUESTS;
    let (upstream, queue) = mock(vec![limited]).await?;
    crate::units::gitlab::ensure_action_schema(&fx.pool).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    let first = action(&router, Method::POST, "prs/8/pipelines", Some(key), Value::Null).await?;
    assert_eq!(first, (StatusCode::TOO_MANY_REQUESTS, json!({"error":"gitlab_action_rejected"})));
    let restarted = gitlab_router(&fx, &upstream.base_url).await?;
    let retry = action(&restarted, Method::POST, "prs/8/pipelines", Some(key), Value::Null).await?;
    assert_eq!(retry, (StatusCode::TOO_MANY_REQUESTS, json!({"error":"gitlab_rate_limited"})));
    let leftover: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM scarlett_gitlab_action_receipts WHERE request_key=$1)")
        .bind(key).fetch_one(&fx.pool).await?;
    assert!(!leftover);
    assert!(queue.lock().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn gitlab_pipeline_jobs_are_project_scoped_and_paginated() -> TestResult {
    let fx = fixture().await?;
    let page = |number: u32, job: Value, next: Option<&'static str>| Expected {
        method: Method::GET,
        target: format!("/self-managed/api/v4/projects/9901/pipelines/18/jobs?page={number}&per_page=100"),
        key: None, request: Value::Null, status: StatusCode::OK, next,
        response: json!([job]),
    };
    let build = json!({"id":1,"name":"build","status":"success"});
    let deploy = json!({"id":2,"name":"deploy","status":"manual"});
    let (upstream, queue) = mock(vec![page(1, build.clone(), Some("2")), page(2, deploy.clone(), Some(""))]).await?;
    let router = gitlab_router(&fx, &upstream.base_url).await?;
    link_merge_request_repository(&fx, &upstream.host()?).await?;
    assert_eq!(action(&router, Method::GET, "pipelines/18/jobs?page=101", None, Value::Null).await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(action(&router, Method::GET, "pipelines/18/jobs", None, Value::Null).await?,
        (StatusCode::OK, json!({"items":[build],"nextPage":2})));
    assert_eq!(action(&router, Method::GET, "pipelines/18/jobs?page=2", None, Value::Null).await?,
        (StatusCode::OK, json!({"items":[deploy],"nextPage":null})));
    assert!(queue.lock().await.is_empty());
    Ok(())
}

async fn deliver_pipeline(router: &Router, host: &str, token: &str, delivery: &str, status: &str) -> TestResult<(StatusCode, Value)> {
    let body = json!({"object_kind":"pipeline", "project":{"id":9901,"web_url":format!("http://{host}/self-managed/group/zeta")},
        "object_attributes":{"id":18,"ref":"feature","sha":SHA,"status":status}});
    let request = Request::builder().method(Method::POST).uri("/web/gitlab/webhook")
        .extension(crate::connection_metadata::loopback()).header(header::HOST,"localhost")
        .header(header::CONTENT_TYPE,"application/json").header("x-gitlab-event","Pipeline Hook")
        .header("x-gitlab-token",token).header("idempotency-key",delivery).body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let (parts, body) = response.into_parts();
    Ok((parts.status, serde_json::from_slice(&to_bytes(body, 8192).await?)?))
}

#[tokio::test]
async fn gitlab_pipeline_hook_updates_only_the_linked_repository_once() -> TestResult {
    let fx = fixture().await?;
    let (upstream, queue) = mock(vec![expected(Method::GET,"/8/pipelines?page=1&per_page=100", None, Value::Null,
        json!([{"id":18,"sha":SHA,"status":"pending"}]), Some(""))]).await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.gitlab_webhook_secret = "fixture-hook-token".into();
    storage.gitlab = Some(Arc::new(crate::units::gitlab::DirectGitLab::new(&upstream.base_url,"synthetic-gitlab-token")?));
    let router = crate::units::test_app(storage);
    let host = upstream.host()?;
    crate::units::gitlab::ensure_action_schema(&fx.pool).await?;
    link_merge_request_repository(&fx, &host).await?;
    assert_eq!(deliver_pipeline(&router,&host,"incorrect","delivery-1","pending").await?.0, StatusCode::UNAUTHORIZED);
    assert_eq!(deliver_pipeline(&router,"different.invalid","fixture-hook-token","foreign","failed").await?.1["ignored"],true);
    assert_eq!(deliver_pipeline(&router,&host,"fixture-hook-token","delivery-1","pending").await?.1["ignored"],false);
    assert_eq!(deliver_pipeline(&router,&host,"fixture-hook-token","delivery-2","success").await?.1["ignored"],false);
    assert_eq!(deliver_pipeline(&router,&host,"fixture-hook-token","delivery-2","failed").await?.1["ignored"],true);
    let answer = action(&router, Method::GET, "prs/8/pipelines", None, Value::Null).await?;
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    assert_eq!(answer.1["items"][0]["lastWebhookUpdate"]["status"], "success");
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
    assert_eq!((status, body), (StatusCode::SERVICE_UNAVAILABLE, json!({"error":"gitlab_not_configured"})));
    assert!(queue.lock().await.is_empty());
    Ok(())
}
