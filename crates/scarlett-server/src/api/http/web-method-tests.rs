use std::error::Error;

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
    response::Response,
};
use tower::ServiceExt as _;

const PROJECT: &str = "a1000000-0000-4000-8000-000000000001";
const DECISION: &str = "d7000000-0000-4000-8000-000000000001";
const CARD: &str = "e8000000-0000-4000-8000-000000000001";

fn router() -> Router {
    let storage = crate::units::agent_controller::test_support::storage_at(
        "postgres://unused@127.0.0.1:1/unneeded",
    );
    crate::units::test_app(storage)
}

async fn send(app: &Router, method: Method, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .body(Body::from("{}"))?;
    Ok(app.clone().oneshot(request).await?)
}

async fn assert_method_rejected(
    app: &Router,
    method: Method,
    path: &str,
) -> Result<(), Box<dyn Error>> {
    let response = send(app, method, path).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
    let body = axum::body::to_bytes(response.into_body(), 65_536).await?;
    assert!(
        !body.is_empty(),
        "{path}: method rejection has no response body"
    );
    Ok(())
}

#[tokio::test]
async fn extracted_vector_routes_serve_without_a_configured_store() -> Result<(), Box<dyn Error>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    sqlx::query("INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Vector fixture',now(),now())")
        .bind(PROJECT)
        .execute(&storage.pool)
        .await?;
    let app = crate::units::test_app(storage);
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/api/vectors")
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT)
        .body(Body::empty())?;
    let response = app.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 65_536).await?;
    let value: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(value, serde_json::json!({"vectors": []}));
    Ok(())
}

#[tokio::test]
async fn web_mutations_reject_wrong_methods_before_any_effect() -> Result<(), Box<dyn Error>> {
    let app = router();
    for action in ["archive", "read", "restore"] {
        let path = format!(
            "/web/factory/projects/{PROJECT}/attention/automation-failed/{DECISION}/1/{action}"
        );
        assert_method_rejected(&app, Method::GET, &path).await?;
        assert_method_rejected(&app, Method::PUT, &path).await?;
        assert_method_rejected(&app, Method::DELETE, &path).await?;
        assert_method_rejected(&app, Method::PATCH, &path).await?;
    }
    for action in ["approve", "dismiss", "retry"] {
        let path = format!("/web/factory/projects/{PROJECT}/decisions/{DECISION}/{action}");
        assert_method_rejected(&app, Method::GET, &path).await?;
        assert_method_rejected(&app, Method::PUT, &path).await?;
        assert_method_rejected(&app, Method::DELETE, &path).await?;
        assert_method_rejected(&app, Method::PATCH, &path).await?;
    }
    let automation = format!("/web/factory/projects/{PROJECT}/work-items/{CARD}/automation-runs");
    assert_method_rejected(&app, Method::GET, &automation).await?;
    assert_method_rejected(&app, Method::PUT, &automation).await?;
    assert_method_rejected(&app, Method::DELETE, &automation).await?;
    assert_method_rejected(&app, Method::PATCH, &automation).await?;

    let working_pr =
        format!("/web/factory/projects/{PROJECT}/work-items/{CARD}/working-pull-request");
    assert_method_rejected(&app, Method::GET, &working_pr).await?;
    assert_method_rejected(&app, Method::POST, &working_pr).await?;
    assert_method_rejected(&app, Method::DELETE, &working_pr).await?;
    assert_method_rejected(&app, Method::PATCH, &working_pr).await?;
    Ok(())
}
