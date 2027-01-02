use super::*;
use axum::{
    Router,
    body::Body,
    http::{Method, Request},
};
use std::{error::Error, time::Duration};
use tokio::time::timeout;
use tower::ServiceExt as _;

const TEST_TIMEOUT: Duration = Duration::from_secs(5);

struct Fixture {
    pool: PgPool,
    router: Router,
    _fixture: crate::units::observability_traces::delta_tests::Fixture,
}

async fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let pg_fixture = crate::units::observability_traces::delta_tests::fixture().await?;
    let pool = pg_fixture.pool.clone();
    let router = crate::units::observability_traces::delta_tests::router_for(&pg_fixture).await?;
    Ok(Fixture {
        pool,
        router,
        _fixture: pg_fixture,
    })
}

async fn request(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header("host", "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = timeout(TEST_TIMEOUT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn post(
    router: &Router,
    path: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    request(router, Method::POST, path, body).await
}

async fn seed_signal(
    pool: &PgPool,
    kind: &str,
    id: &str,
    payload: Value,
    timestamp: &str,
    project: Option<uuid::Uuid>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO scarlett_observability_events(kind,id,payload,timestamp,project_id) VALUES($1,$2,$3,$4::timestamptz,$5)")
        .bind(kind).bind(id).bind(payload).bind(timestamp).bind(project).execute(pool).await?;
    Ok(())
}

async fn marker_count(pool: &PgPool, kind: &str, id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT count(*) FROM scarlett_signal_changes WHERE kind=$1 AND id=$2")
        .bind(kind)
        .bind(id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn score_create_is_atomic_scoped_and_timestamp_idempotent() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let body = json!({"score":{"scoreId":"score-one","traceId":"t-score","timestamp":"2026-01-01T00:00:00.000Z","scorerId":"quality","score":0.75,"organizationId":"other","userId":"other"}});
    let (status, response) = post(&fx.router, "/api/observability/scores", body.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["data"]["scoreId"], json!("score-one"));
    assert_eq!(
        response["data"]["timestamp"],
        json!("2026-01-01T00:00:00.000Z")
    );
    let persisted: Value = sqlx::query_scalar(
        "SELECT payload FROM scarlett_observability_events WHERE kind='score' AND id='score-one'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted["organizationId"], json!("local"));
    assert_eq!(persisted["userId"], json!("local"));
    assert_eq!(marker_count(&fx.pool, "score", "score-one").await?, 1);
    seed_signal(&fx.pool, "score", "score-foreign", json!({"scoreId":"score-foreign","traceId":"foreign","timestamp":"2026-01-01T00:00:00Z","scorerId":"quality","score":1,"organizationId":"other"}), "2026-01-01T00:00:00Z", None).await?;
    let (status, denied) = post(&fx.router, "/api/observability/scores", json!({"score":{"scoreId":"score-foreign","traceId":"foreign","timestamp":"2026-01-01T00:00:00.000Z","scorerId":"quality","score":1}})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(denied, json!({"error":"Score not found"}));
    Ok(())
}

#[tokio::test]
async fn foreign_trace_is_rejected_without_writing_a_signal() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    seed_signal(&fx.pool, "score", "score-owned-foreign-trace", json!({"scoreId":"score-owned-foreign-trace","traceId":"owned-foreign-trace","timestamp":"2026-01-01T00:00:00Z","scorerId":"quality","score":1,"organizationId":"local"}), "2026-01-01T00:00:00Z", Some(crate::units::observability_store::FIXTURE_PROJECT)).await?;
    sqlx::query("UPDATE scarlett_observability_events SET project_id=$1 WHERE kind='score' AND id='score-owned-foreign-trace'")
        .bind(uuid::Uuid::from_u128(2))
        .execute(&fx.pool)
        .await?;
    let unknown = post(&fx.router, "/api/observability/scores", json!({"score":{"scoreId":"score-unknown-trace","traceId":"unknown-trace","timestamp":"2026-01-01T00:00:00.000Z","scorerId":"quality","score":1}})).await?;
    let foreign = post(&fx.router, "/api/observability/feedback", json!({"feedback":{"feedbackId":"feedback-foreign-trace","traceId":"owned-foreign-trace","timestamp":"2026-01-01T00:00:00.000Z","feedbackType":"rating","value":3}})).await?;
    assert_eq!(unknown.0, StatusCode::OK, "{:?}", unknown.1);
    assert_eq!(foreign.0, StatusCode::NOT_FOUND);
    assert_eq!(foreign.1, json!({"error":"Feedback not found"}));
    let rows: Vec<(String, Option<uuid::Uuid>)> = sqlx::query_as(
        "SELECT id, project_id FROM scarlett_observability_events WHERE id = ANY($1) ORDER BY id",
    )
    .bind(vec![
        "feedback-foreign-trace",
        "score-owned-foreign-trace",
        "score-unknown-trace",
    ])
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, "score-owned-foreign-trace");
    assert_eq!(rows[0].1, Some(uuid::Uuid::from_u128(2)));
    assert_eq!(rows[1].0, "score-unknown-trace");
    assert_eq!(
        rows[1].1,
        Some(crate::units::observability_store::FIXTURE_PROJECT)
    );
    Ok(())
}

#[tokio::test]
async fn feedback_retry_uses_accepted_identity_and_replacement_preserves_it()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let original = json!({"feedback":{"feedbackId":"fb-one","traceId":"t-one","timestamp":"2026-01-01T00:00:00.000Z","feedbackType":"rating","value":3,"spanId":"s-one","comment":"accepted"}});
    let (status, created) =
        post(&fx.router, "/api/observability/feedback", original.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(created["data"]["spanId"], json!("s-one"));
    assert_eq!(marker_count(&fx.pool, "feedback", "fb-one").await?, 1);
    let retry = json!({"feedback":{"feedbackId":"fb-one","traceId":"t-one","timestamp":"2026-02-01T00:00:00.000Z","feedbackType":"retry","value":"discarded","spanId":"s-two"}});
    let (status, accepted) = post(&fx.router, "/api/observability/feedback", retry).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        accepted["data"]["timestamp"],
        json!("2026-01-01T00:00:00.000Z")
    );
    assert_eq!(accepted["data"]["spanId"], json!("s-one"));
    assert_eq!(marker_count(&fx.pool, "feedback", "fb-one").await?, 1);
    let replacement = json!({"feedback":{"feedbackId":"fb-one","traceId":"t-one","timestamp":"2026-01-01T00:00:00.000Z","feedbackType":"rating","value":5,"comment":"replaced"}});
    let (status, replaced) = request(
        &fx.router,
        Method::PUT,
        "/api/observability/feedback/fb-one",
        replacement,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replaced["data"]["feedbackId"], json!("fb-one"));
    assert_eq!(marker_count(&fx.pool, "feedback", "fb-one").await?, 2);
    let stored: Value = sqlx::query_scalar(
        "SELECT payload FROM scarlett_observability_events WHERE kind='feedback' AND id='fb-one'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored["comment"], json!("replaced"));
    assert_eq!(stored["timestamp"], json!("2026-01-01T00:00:00.000Z"));
    let scope = ObservabilityScope::new(
        &super::super::contract::ProjectScope::new(
            "local",
            crate::units::observability_store::FIXTURE_PROJECT,
        ),
        "local",
    );
    let (status, delta) = super::super::observability_signal_delta::read_delta_scoped(
        &fx.pool,
        &scope,
        "/api/observability/feedback",
        "mode=delta&after=0:0",
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(delta["feedback"].as_array().map(Vec::len), Some(1));
    assert_eq!(delta["feedback"][0]["comment"], json!("replaced"));
    Ok(())
}

#[tokio::test]
async fn feedback_replacement_hides_foreign_scope_and_rejects_identity_change()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    seed_signal(&fx.pool, "feedback", "fb-foreign", json!({"feedbackId":"fb-foreign","traceId":"t","timestamp":"2026-01-01T00:00:00Z","feedbackType":"rating","value":1,"organizationId":"other","userId":"other"}), "2026-01-01T00:00:00Z", Some(crate::units::observability_store::FIXTURE_PROJECT)).await?;
    let body = json!({"feedback":{"feedbackId":"fb-foreign","traceId":"t","timestamp":"2026-01-01T00:00:00Z","feedbackType":"rating","value":2}});
    let (status, response) = request(
        &fx.router,
        Method::PUT,
        "/api/observability/feedback/fb-foreign",
        body.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(response, json!({"error":"Feedback not found"}));
    assert_eq!(marker_count(&fx.pool, "feedback", "fb-foreign").await?, 1);
    let mut mismatched = body;
    mismatched["feedback"]["feedbackId"] = json!("another");
    let (status, _) = request(
        &fx.router,
        Method::PUT,
        "/api/observability/feedback/fb-foreign",
        mismatched,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn resolve_context_uses_scoped_persisted_span() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    sqlx::query(r#"INSERT INTO scarlett_ai_spans("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt","parentSpanId",tags,metadata,project_id) VALUES('t-resolve','root','root','agent_run',false,'2026-01-01','2026-01-01',NULL,'["root-tag"]','{"span":1}','00000000-0000-4000-8000-000000000001'),('t-resolve','child','child','agent_run',false,'2026-01-01','2026-01-01','root','["child-tag"]','{"target":2}','00000000-0000-4000-8000-000000000001')"#)
        .execute(&fx.pool).await?;
    let body = json!({"contextMode":"resolve","feedback":{"feedbackId":"fb-resolve","traceId":"t-resolve","spanId":"child","feedbackType":"rating","value":1,"metadata":{"caller":3}}});
    let (status, _) = post(&fx.router, "/api/observability/feedback", body).await?;
    assert_eq!(status, StatusCode::OK);
    let stored: Value = sqlx::query_scalar("SELECT payload FROM scarlett_observability_events WHERE kind='feedback' AND id='fb-resolve'").fetch_one(&fx.pool).await?;
    assert_eq!(stored["tags"], json!(["root-tag"]));
    assert_eq!(stored["metadata"], json!({"target":2,"caller":3}));
    assert_eq!(stored["spanId"], json!("child"));
    Ok(())
}
