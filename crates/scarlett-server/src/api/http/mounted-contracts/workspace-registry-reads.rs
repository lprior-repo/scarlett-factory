use super::*;
use axum::{Json, extract::Request as AxumRequest, routing::any};
use crate::units::workspaces::SkillsRegistry;
use std::sync::atomic::{AtomicUsize, Ordering};

async fn registry_fake(request: AxumRequest, count: Arc<AtomicUsize>) -> (StatusCode, Json<Value>) {
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, 1024).await {
        Ok(bytes) => bytes,
        Err(_) => return (StatusCode::BAD_REQUEST, Json(json!({}))),
    };
    if parts.method != Method::GET || parts.headers.contains_key("authorization") || !bytes.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({})));
    }
    let response = match parts.uri.to_string().as_str() {
        "/api/search?q=review&limit=3" => json!({"count":1,"skills":[{"skillId":"audit","name":"audit","source":"demo/tools","installs":42}]}),
        "/api/download/demo/tools/audit" => json!({"files":[{"path":"SKILL.md","contents":"---\nname: audit\n---\n\nReview changes carefully.\n"}]}),
        _ => return (StatusCode::NOT_FOUND, Json(json!({}))),
    };
    count.fetch_add(1, Ordering::SeqCst);
    (StatusCode::OK, Json(response))
}

#[tokio::test]
async fn workspace_registry_reads_require_scoped_checkout_and_forward_exact_requests() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let service = Router::new().fallback(any(move |request: AxumRequest| {
        registry_fake(request, requests.clone())
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = fixture.router.clone().layer(axum::Extension(SkillsRegistry(format!("http://{address}"))));
    let search = format!("{PREFIX}/{KEY}/skills-sh/search?q=review&limit=3");
    let preview = format!("{PREFIX}/{KEY}/skills-sh/preview?owner=demo&repo=tools&path=audit");
    for path in [&search, &preview] {
        let (status, _) = request_project(&router, Method::GET, path, None, OTHER_PROJECT).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let (status, result) = request(&router, Method::GET, &search, None).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["skills"][0]["id"], "audit");
    assert_eq!(result["skills"][0]["installs"], 42);
    let (status, result) = request(&router, Method::GET, &preview, None).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["content"], "Review changes carefully.");
    assert_eq!(count.load(Ordering::SeqCst), 2);
    for suffix in ["search", "search?q=review&limit=NaN", "preview"] {
        let (status, _) = request(&router, Method::GET, &format!("{PREFIX}/{KEY}/skills-sh/{suffix}"), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(count.load(Ordering::SeqCst), 2);
    sqlx::query("UPDATE source_control_sessions SET org_id = 'revoked' WHERE id = $1::uuid")
        .bind(ROW).execute(&fixture.pool).await?;
    for path in [&search, &preview] {
        let (status, _) = request(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert_eq!(count.load(Ordering::SeqCst), 2);
    server.abort();
    Ok(())
}
