use std::error::Error;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};
use tower::ServiceExt as _;

const LIMIT: Duration = Duration::from_secs(5);
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn mounted_delete(
    router: &Router,
    path: &str,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::DELETE)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(LIMIT, to_bytes(response.into_body(), 65_536)).await??;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn seed(
    pool: &sqlx::PgPool,
    kind: &str,
    id: &str,
    organization: Option<&str>,
    user: Option<&str>,
    resource: Option<&str>,
) -> Result<(), sqlx::Error> {
    let mut payload = json!({"id":id});
    if let Some(organization) = organization {
        payload["organizationId"] = json!(organization);
    }
    if let Some(user) = user {
        payload["userId"] = json!(user);
    }
    if let Some(resource) = resource {
        payload["resourceId"] = json!(resource);
    }
    sqlx::query(
        "INSERT INTO public.scarlett_observability_events (kind,id,payload,project_id) VALUES ($1,$2,$3,$4)",
    )
    .bind(kind)
    .bind(id)
    .bind(payload)
    .bind(crate::units::observability_store::FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn exists(pool: &sqlx::PgPool, kind: &str, id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.scarlett_observability_events WHERE kind=$1 AND id=$2)",
    )
    .bind(kind)
    .bind(id)
    .fetch_one(pool)
    .await
}
async fn outbox_count(pool: &sqlx::PgPool, kind: &str, id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_signal_changes WHERE kind=$1 AND id=$2",
    )
    .bind(kind)
    .bind(id)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn deletes_only_requested_signal_ids_with_matching_local_owner_and_scope() -> TestResult<()> {
    let fixture = crate::units::observability_traces::delta_tests::fixture().await?;
    let router = crate::units::observability_traces::delta_tests::router_for(&fixture).await?;
    seed(
        &fixture.pool,
        "score",
        "same-id",
        Some("local"),
        Some("local"),
        Some("resource-a"),
    )
    .await?;
    seed(&fixture.pool, "score", "legacy-local", None, None, None).await?;
    seed(&fixture.pool, "feedback", "same-id", None, None, None).await?;
    seed(
        &fixture.pool,
        "score",
        "resource-other",
        Some("local"),
        Some("local"),
        Some("resource-b"),
    )
    .await?;
    seed(
        &fixture.pool,
        "score",
        "foreign-org",
        Some("another-org"),
        Some("local"),
        Some("resource-a"),
    )
    .await?;
    seed(
        &fixture.pool,
        "score",
        "foreign-user",
        Some("local"),
        Some("another-user"),
        Some("resource-a"),
    )
    .await?;

    let markers_before = outbox_count(&fixture.pool, "score", "same-id").await?;
    let (status, body) = mounted_delete(
        &router,
        "/api/observability/scores",
        json!({
            "scoreIds":["same-id","missing-id","same-id","resource-other","foreign-org","foreign-user"],
            "organizationId":"local",
            "resourceId":"resource-a"
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true}));
    assert!(!exists(&fixture.pool, "score", "same-id").await?);
    assert_eq!(
        outbox_count(&fixture.pool, "score", "same-id").await?,
        markers_before + 1
    );
    assert!(exists(&fixture.pool, "feedback", "same-id").await?);
    assert!(exists(&fixture.pool, "score", "resource-other").await?);
    assert!(exists(&fixture.pool, "score", "foreign-org").await?);
    assert!(exists(&fixture.pool, "score", "foreign-user").await?);
    let (status, body) = mounted_delete(
        &router,
        "/api/observability/scores",
        json!({"scoreIds":["foreign-org"],"organizationId":"another-org"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true}));
    assert!(exists(&fixture.pool, "score", "foreign-org").await?);
    let (status, body) = mounted_delete(
        &router,
        "/api/observability/scores",
        json!({"scoreIds":["legacy-local"]}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true}));
    assert!(!exists(&fixture.pool, "score", "legacy-local").await?);
    Ok(())
}

#[tokio::test]
async fn feedback_delete_uses_its_kind_and_resource_predicates() -> TestResult<()> {
    let fixture = crate::units::observability_traces::delta_tests::fixture().await?;
    let router = crate::units::observability_traces::delta_tests::router_for(&fixture).await?;
    seed(
        &fixture.pool,
        "feedback",
        "feedback-a",
        Some("local"),
        Some("local"),
        Some("resource-a"),
    )
    .await?;
    seed(
        &fixture.pool,
        "feedback",
        "feedback-b",
        Some("local"),
        Some("local"),
        Some("resource-b"),
    )
    .await?;
    seed(
        &fixture.pool,
        "score",
        "feedback-a",
        Some("local"),
        Some("local"),
        Some("resource-a"),
    )
    .await?;

    let (status, body) = mounted_delete(
        &router,
        "/api/observability/feedback",
        json!({"feedbackIds":["feedback-a","feedback-b"],"resourceId":"resource-a"}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true}));
    assert!(!exists(&fixture.pool, "feedback", "feedback-a").await?);
    assert!(exists(&fixture.pool, "feedback", "feedback-b").await?);
    assert!(exists(&fixture.pool, "score", "feedback-a").await?);
    Ok(())
}

#[tokio::test]
async fn delete_validation_enforces_maximum_and_field_types_before_writing() -> TestResult<()> {
    let fixture = crate::units::observability_traces::delta_tests::fixture().await?;
    let router = crate::units::observability_traces::delta_tests::router_for(&fixture).await?;
    seed(
        &fixture.pool,
        "score",
        "protected",
        Some("local"),
        Some("local"),
        Some("r"),
    )
    .await?;

    let (status, body) = mounted_delete(
        &router,
        "/api/observability/scores",
        json!({"scoreIds":["protected",7],"organizationId":false}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], json!("Invalid request body"));
    assert_eq!(body["issues"].as_array().map(Vec::len), Some(2));
    let (status, body) = mounted_delete(&router, "/api/observability/scores", json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], json!("scoreIds"));
    assert!(exists(&fixture.pool, "score", "protected").await?);

    let oversized = vec![json!("id"); 1_001];
    let (status, body) = mounted_delete(
        &router,
        "/api/observability/feedback",
        json!({"feedbackIds":oversized}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["issues"][0]["field"], json!("feedbackIds"));
    assert!(exists(&fixture.pool, "score", "protected").await?);
    Ok(())
}

#[tokio::test]
async fn duplicate_ids_and_missing_ids_are_idempotent_and_one_thousand_ids_are_accepted()
-> TestResult<()> {
    let fixture = crate::units::observability_traces::delta_tests::fixture().await?;
    let router = crate::units::observability_traces::delta_tests::router_for(&fixture).await?;
    seed(
        &fixture.pool,
        "score",
        "limit-ok",
        Some("local"),
        Some("local"),
        None,
    )
    .await?;
    let mut ids = vec![json!("limit-ok"), json!("limit-ok"), json!("missing")];
    ids.resize(1_000, json!("missing"));
    let (status, body) = mounted_delete(
        &router,
        "/api/observability/scores",
        json!({"scoreIds":ids}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true}));
    assert!(!exists(&fixture.pool, "score", "limit-ok").await?);

    let (status, body) = mounted_delete(
        &router,
        "/api/observability/feedback",
        json!({"feedbackIds":[]}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"success":true}));
    Ok(())
}
