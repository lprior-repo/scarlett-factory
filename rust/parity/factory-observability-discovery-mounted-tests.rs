//! Mounted parity tests for the observability dimension discovery endpoints.
//!
//! Each test drives the real axum router from
//! `observability_traces::delta_tests::{fixture, router_for}` against a real
//! PostgreSQL schema, seeds `mastra_ai_spans` through a dedicated pool bound to
//! the same disposable database, and asserts the exact response key plus the
//! fully sorted distinct value set. Tenant scope mixes explicit `local` and
//! `NULL` tenants and excludes foreign-org-only and foreign-user-only rows. The
//! `entityType=agent` filter is checked against a contrasting local `tool` span
//! for both names and tags.

use std::error::Error;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(60);
const ENTITY_TYPES: &str = "/api/observability/discovery/entity-types";
const ENTITY_NAMES: &str = "/api/observability/discovery/entity-names";
const SERVICE_NAMES: &str = "/api/observability/discovery/service-names";
const ENVIRONMENTS: &str = "/api/observability/discovery/environments";
const TAGS: &str = "/api/observability/discovery/tags";

async fn mounted() -> Result<Router, Box<dyn Error>> {
    let fixture = super::super::observability_traces::delta_tests::fixture().await?;
    seed_dataset(&fixture.pool).await?;
    super::super::observability_traces::delta_tests::router_for(&fixture).await
}

async fn get(router: &Router, path: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    let response = timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    Ok((status, serde_json::from_slice(&bytes)?))
}

fn assert_single_key(payload: &Value, key: &str) {
    let object = payload
        .as_object()
        .unwrap_or_else(|| panic!("discovery payload is not an object: {payload}"));
    assert_eq!(object.len(), 1, "expected exactly one key, got {object:?}");
    assert!(object.contains_key(key), "expected key {key:?} in {object:?}");
}

fn assert_sorted_values(payload: &Value, key: &str, expected: &[&str]) {
    let values = payload[key]
        .as_array()
        .unwrap_or_else(|| panic!("payload key {key:?} is not an array: {payload}"));
    let actual: Vec<&str> = values
        .iter()
        .map(|value| value.as_str().unwrap_or_else(|| panic!("non-string value {value}")))
        .collect();
    assert_eq!(actual, expected, "sorted distinct values for {key:?}");
}

#[allow(clippy::too_many_arguments)]
async fn seed(
    pool: &sqlx::PgPool,
    trace_id: &str,
    span_id: &str,
    entity_type: Option<&str>,
    entity_name: &str,
    service_name: &str,
    environment: &str,
    tags: Value,
    organization_id: Option<&str>,
    user_id: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt",
              "entityType","entityName","serviceName","environment","tags",
              "organizationId","userId")
           VALUES ($1,$2,'Discovery fixture','agent_run',false,
              '2026-01-01 00:00:00'::timestamp,'2026-01-01 00:00:00'::timestamp,
              $3,$4,$5,$6,$7,$8,$9)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(entity_type)
    .bind(entity_name)
    .bind(service_name)
    .bind(environment)
    .bind(tags)
    .bind(organization_id)
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|error| format!("seed {trace_id}/{span_id}: {error}"))?;
    Ok(())
}

async fn seed_dataset(pool: &sqlx::PgPool) -> Result<(), Box<dyn Error>> {
    seed(
        pool,
        "disc-1",
        "disc-1-a",
        Some("agent"),
        "alpha-agent",
        "svc-zeta",
        "production",
        json!(["tag-alpha", "tag-zeta"]),
        Some("local"),
        Some("local"),
    )
    .await?;
    seed(
        pool,
        "disc-2",
        "disc-2-a",
        Some("agent"),
        "alpha-agent",
        "svc-alpha",
        "staging",
        json!(["tag-alpha", "tag-beta"]),
        None,
        None,
    )
    .await?;
    seed(
        pool,
        "disc-3",
        "disc-3-a",
        Some("agent"),
        "zeta-agent",
        "svc-beta",
        "production",
        json!(["tag-zeta", "tag-gamma"]),
        Some("local"),
        None,
    )
    .await?;
    seed(
        pool,
        "disc-4",
        "disc-4-a",
        Some("agent"),
        "beta-agent",
        "svc-alpha",
        "development",
        json!(["tag-beta"]),
        None,
        Some("local"),
    )
    .await?;
    seed(
        pool,
        "disc-5",
        "disc-5-a",
        Some("tool"),
        "search-tool",
        "svc-tool",
        "staging",
        json!(["tag-tool-only"]),
        None,
        None,
    )
    .await?;
    seed(
        pool,
        "disc-6",
        "disc-6-a",
        Some("scorer"),
        "grade-scorer",
        "svc-scorer",
        "production",
        json!(["tag-beta", "tag-delta"]),
        Some("local"),
        Some("local"),
    )
    .await?;
    seed(
        pool,
        "disc-7",
        "disc-7-a",
        None,
        "null-type-entity",
        "svc-null-type",
        "env-null-type",
        json!(["tag-null-type"]),
        Some("local"),
        Some("local"),
    )
    .await?;
    seed(
        pool,
        "disc-8",
        "disc-8-a",
        Some(""),
        "empty-type-entity",
        "svc-empty-type",
        "env-empty-type",
        json!(["tag-empty-type"]),
        Some("local"),
        Some("local"),
    )
    .await?;
    seed(
        pool,
        "disc-9",
        "disc-9-a",
        Some("workflow_run"),
        "foreign-org-entity",
        "svc-foreign-org",
        "env-foreign-org",
        json!(["tag-foreign-org"]),
        Some("foreign-org"),
        None,
    )
    .await?;
    seed(
        pool,
        "disc-10",
        "disc-10-a",
        Some("agent"),
        "foreign-user-entity",
        "svc-foreign-user",
        "env-foreign-user",
        json!(["tag-foreign-user"]),
        None,
        Some("foreign-user"),
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_entity_types_returns_sorted_local_types_without_foreign_tenants()
-> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, ENTITY_TYPES).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "entityTypes");
    assert_sorted_values(&payload, "entityTypes", &["agent", "scorer", "tool"]);
    Ok(())
}

#[tokio::test]
async fn mounted_entity_names_unfiltered_returns_sorted_local_names_without_foreign()
-> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, ENTITY_NAMES).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "names");
    assert_sorted_values(
        &payload,
        "names",
        &[
            "alpha-agent",
            "beta-agent",
            "empty-type-entity",
            "grade-scorer",
            "null-type-entity",
            "search-tool",
            "zeta-agent",
        ],
    );
    Ok(())
}

#[tokio::test]
async fn mounted_entity_names_agent_filter_excludes_contrasting_tool_span()
-> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, &format!("{ENTITY_NAMES}?entityType=agent")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "names");
    assert_sorted_values(&payload, "names", &["alpha-agent", "beta-agent", "zeta-agent"]);
    Ok(())
}

#[tokio::test]
async fn mounted_service_names_returns_sorted_local_names_without_foreign()
-> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, SERVICE_NAMES).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "serviceNames");
    assert_sorted_values(
        &payload,
        "serviceNames",
        &[
            "svc-alpha",
            "svc-beta",
            "svc-empty-type",
            "svc-null-type",
            "svc-scorer",
            "svc-tool",
            "svc-zeta",
        ],
    );
    Ok(())
}

#[tokio::test]
async fn mounted_environments_returns_sorted_local_environments_without_foreign()
-> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, ENVIRONMENTS).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "environments");
    assert_sorted_values(
        &payload,
        "environments",
        &[
            "development",
            "env-empty-type",
            "env-null-type",
            "production",
            "staging",
        ],
    );
    Ok(())
}

#[tokio::test]
async fn mounted_tags_unfiltered_returns_sorted_local_tags_without_foreign()
-> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, TAGS).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "tags");
    assert_sorted_values(
        &payload,
        "tags",
        &[
            "tag-alpha",
            "tag-beta",
            "tag-delta",
            "tag-empty-type",
            "tag-gamma",
            "tag-null-type",
            "tag-tool-only",
            "tag-zeta",
        ],
    );
    Ok(())
}

#[tokio::test]
async fn mounted_tags_agent_filter_excludes_contrasting_tool_span() -> Result<(), Box<dyn Error>> {
    let router = mounted().await?;
    let (status, payload) = get(&router, &format!("{TAGS}?entityType=agent")).await?;
    assert_eq!(status, StatusCode::OK);
    assert_single_key(&payload, "tags");
    assert_sorted_values(&payload, "tags", &["tag-alpha", "tag-beta", "tag-gamma", "tag-zeta"]);
    Ok(())
}