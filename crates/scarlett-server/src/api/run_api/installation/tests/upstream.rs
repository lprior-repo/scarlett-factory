use super::{LLM_KEY, TestResult};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

pub(super) struct ServerGuard(JoinHandle<std::io::Result<()>>);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(super) async fn upstream() -> TestResult<(String, ServerGuard)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .route("/v1/messages", post(anthropic))
        .route("/v1/chat/completions", post(openai))
        .route(
            "/v1beta/models/gemini-2.5-flash:generateContent",
            post(gemini),
        )
        .route("/user", get(github_user))
        .route("/app-manifests/{code}/conversions", post(github_conversion))
        .route("/sandbox", get(daytona_sandboxes))
        .route("/api-keys/current", get(daytona_key))
        .route("/{bucket}", get(s3_bucket))
        .route(
            "/{bucket}/{*key}",
            get(s3_get_object)
                .put(s3_put_object)
                .delete(s3_delete_object),
        )
        .with_state(S3Objects::default());
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((format!("http://{address}"), ServerGuard(server)))
}

async fn anthropic(headers: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(
        headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(LLM_KEY)
    );
    assert_eq!(body["max_tokens"], 8);
    Json(json!({"content": [{"type": "text", "text": "OK"}]}))
}

async fn openai(headers: HeaderMap, Json(body): Json<Value>) -> impl IntoResponse {
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer llm-secret")
    );
    assert_eq!(body["stream"], false);
    Json(json!({"choices": [{"message": {"content": "OK"}}]}))
}

async fn gemini(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(
        headers
            .get("x-goog-api-key")
            .and_then(|value| value.to_str().ok()),
        Some(LLM_KEY)
    );
    Json(json!({"candidates": [{"content": {"parts": [{"text": "OK"}]}}]}))
}

async fn github_user(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer github-secret")
    );
    Json(json!({"login": "octocat"}))
}

async fn github_conversion(Path(code): Path<String>) -> impl IntoResponse {
    assert_eq!(code, "manifest_code-1");
    Json(
        json!({"id": 42, "slug": "scarlett-test", "client_id": "client-id", "client_secret": "client-secret", "webhook_secret": "**redacted**", "pem": "private-key"}),
    )
}

async fn daytona_sandboxes(headers: HeaderMap, Query(query): Query<std::collections::HashMap<String, String>>) -> impl IntoResponse {
    assert_eq!(query.len(), 1);
    assert_eq!(query.get("limit").map(String::as_str), Some("1"));
    assert_eq!(
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer daytona-secret")
    );
    Json(json!({"items": [], "nextCursor": null}))
}

async fn daytona_key(headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok()), Some("Bearer daytona-secret"));
    Json(json!({"permissions": ["write:snapshots", "write:sandboxes"]}))
}

#[derive(Clone, Default)]
struct S3Objects {
    objects: std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
}

fn s3_authorized(bucket: &str, headers: &HeaderMap, payload: &[u8]) -> Result<(), StatusCode> {
    if bucket != "artifacts-test" {
        return Err(StatusCode::NOT_FOUND);
    }
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !authorization.starts_with("AWS4-HMAC-SHA256 Credential=access-key/")
        || !authorization.contains("/us-east-1/s3/aws4_request")
    {
        return Err(StatusCode::FORBIDDEN);
    }
    if !headers.contains_key("x-amz-date") {
        return Err(StatusCode::FORBIDDEN);
    }
    use sha2::Digest;
    let expected = hex::encode(sha2::Sha256::digest(payload));
    let actual = headers
        .get("x-amz-content-sha256")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if actual != expected {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(())
}

async fn s3_bucket(
    Path(bucket): Path<String>,
    State(objects): State<S3Objects>,
    headers: HeaderMap,
) -> Result<String, StatusCode> {
    s3_authorized(&bucket, &headers, &[])?;
    let objects = objects
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let mut body = String::from("<?xml version=\"1.0\"?><ListBucketResult>");
    for (key, bytes) in objects.iter() {
        body.push_str(&format!(
            "<Contents><Key>{key}</Key><Size>{}</Size></Contents>",
            bytes.len()
        ));
    }
    body.push_str("</ListBucketResult>");
    Ok(body)
}

async fn s3_put_object(
    Path((bucket, key)): Path<(String, String)>,
    State(objects): State<S3Objects>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<StatusCode, StatusCode> {
    s3_authorized(&bucket, &headers, &body)?;
    objects
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .insert(key, body.to_vec());
    Ok(StatusCode::OK)
}

async fn s3_get_object(
    Path((bucket, key)): Path<(String, String)>,
    State(objects): State<S3Objects>,
    headers: HeaderMap,
) -> Result<Vec<u8>, StatusCode> {
    s3_authorized(&bucket, &headers, &[])?;
    objects
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .get(&key)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)
}

async fn s3_delete_object(
    Path((bucket, key)): Path<(String, String)>,
    State(objects): State<S3Objects>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    s3_authorized(&bucket, &headers, &[])?;
    objects
        .objects
        .lock()
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .remove(&key);
    Ok(StatusCode::NO_CONTENT)
}
