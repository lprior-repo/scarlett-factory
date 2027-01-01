use std::error::Error;
use std::time::Duration;

use axum::Extension;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);

async fn request(router: &Router, method: Method, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn get_json(router: &Router, path: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let response = request(router, Method::GET, path).await?;
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    Ok((status, serde_json::from_slice(&bytes)?))
}

pub struct Fixture {
    pub pool: PgPool,
    pub url: String,
    _db: ReplayDb,
}

pub async fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::observability_store::install(&pool).await?;
    Ok(Fixture { _db: db, pool, url })
}

pub fn router_for(fx: &Fixture) -> Result<Router, Box<dyn Error>> {
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    Ok(crate::units::test_app(storage).layer(Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    )))
}

async fn insert_root(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    started: &str,
    ended: Option<&str>,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ($1,$2,'MA09 fixture','agent_run',false,$3::text::timestamp,$4::text::timestamp,$3::text::timestamp,NULL)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(started)
    .bind(ended)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_score(
    pool: &PgPool,
    id: &str,
    trace_id: &str,
    span_id: Option<&str>,
    org: &str,
    user: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_scorers
             (id,"userId","organizationId","scorerId","entityId","runId","traceId","spanId",scorer,score,input,output,source,"createdAt","updatedAt")
           VALUES ($1,$2,$3,'scorer-1','entity-1','run-1',$4,$5,'{}'::jsonb,1.0,'{}'::jsonb,'{}'::jsonb,'local','2026-01-01 10:00:00','2026-01-01 10:00:00')"#,
    )
    .bind(id)
    .bind(user)
    .bind(org)
    .bind(trace_id)
    .bind(span_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ma09_traces_orderby_both_fields_both_directions_stable() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx)?;
    insert_root(
        &fx.pool,
        "ma09-t1",
        "ma09-s1",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "ma09-t2",
        "ma09-s2",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:09"),
    )
    .await?;
    insert_root(&fx.pool, "ma09-t3", "ma09-s3", "2026-01-01 10:00:00", None).await?;
    let (status, body) = get_json(
        &router,
        "/api/observability/traces?field=startedAt&direction=ASC&perPage=10",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let spans = body["spans"].as_array().ok_or("spans")?;
    assert_eq!(spans.len(), 3);
    let ids: Vec<String> = spans
        .iter()
        .map(|s| s["traceId"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(ids, vec!["ma09-t1", "ma09-t2", "ma09-t3"]);
    let (status, body) = get_json(
        &router,
        "/api/observability/traces?field=endedAt&direction=DESC&perPage=10",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let spans = body["spans"].as_array().ok_or("spans")?;
    assert_eq!(spans.len(), 3);
    assert_eq!(spans[0]["traceId"], json!("ma09-t2"));
    let (status, body) = get_json(
        &router,
        "/api/observability/traces?field=endedAt&direction=ASC&perPage=2",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let page1: Vec<String> = body["spans"]
        .as_array()
        .ok_or("spans")?
        .iter()
        .map(|s| s["traceId"].as_str().unwrap_or("").to_owned())
        .collect();
    let (status, body) = get_json(
        &router,
        "/api/observability/traces?field=endedAt&direction=ASC&perPage=2&page=1",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let page2: Vec<String> = body["spans"]
        .as_array()
        .ok_or("spans")?
        .iter()
        .map(|s| s["traceId"].as_str().unwrap_or("").to_owned())
        .collect();
    assert_eq!(page1.len() + page2.len(), 3);
    assert!(
        page1
            .iter()
            .chain(page2.iter())
            .collect::<std::collections::HashSet<_>>()
            .len()
            == 3
    );
    Ok(())
}

#[tokio::test]
async fn ma09_traces_empty_result_and_validation() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx)?;
    let (status, body) = get_json(&router, "/api/observability/traces?perPage=10").await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["spans"].as_array().ok_or("spans")?.len(), 0);
    assert_eq!(body["pagination"]["total"], json!(0));
    let (status, body) = get_json(&router, "/api/observability/traces?field=traceId").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", body);
    let (status, body) = get_json(&router, "/api/observability/traces?mode=delta&page=1").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", body);
    let (status, body) = get_json(&router, "/api/observability/traces?after=1:1").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", body);
    Ok(())
}

async fn insert_span_of_type(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    span_type: &str,
) -> Result<(), Box<dyn Error>> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ($1,$2,'MA09 branch fixture',$3,false,
              '2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,
              '2026-01-01 10:00:00'::timestamp,NULL)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(span_type)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ma09_branches_delta_bootstrap_poll_and_filter() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx)?;
    let (status, bootstrap) = get_json(&router, "/api/observability/branches?mode=delta").await?;
    assert_eq!(status, StatusCode::OK, "{}", bootstrap);
    assert_eq!(bootstrap["branches"], json!([]));
    assert_eq!(bootstrap["delta"]["hasMore"], json!(false));
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("deltaCursor")?
        .to_owned();

    insert_span_of_type(&fx.pool, "ma09-b1", "ma09-bs1", "tool_call").await?;
    insert_span_of_type(&fx.pool, "ma09-b2", "ma09-bs2", "llm_generation").await?;

    let (status, polled) = get_json(
        &router,
        &format!("/api/observability/branches?mode=delta&after={baseline}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", polled);
    let branches = polled["branches"].as_array().ok_or("branches")?;
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0]["traceId"], json!("ma09-b1"));
    assert_eq!(branches[0]["spanId"], json!("ma09-bs1"));
    assert_eq!(branches[0]["spanType"], json!("tool_call"));
    assert_eq!(polled["delta"]["hasMore"], json!(false));
    let cursor = polled["deltaCursor"].as_str().ok_or("deltaCursor")?;
    assert_ne!(cursor, baseline);

    let (status, drained) = get_json(
        &router,
        &format!("/api/observability/branches?mode=delta&after={cursor}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", drained);
    assert_eq!(drained["branches"], json!([]));

    let (status, filtered) = get_json(
        &router,
        &format!("/api/observability/branches?mode=delta&after={baseline}&traceId=ma09-b2"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", filtered);
    assert_eq!(filtered["branches"], json!([]));

    let (status, matched) = get_json(&router, &format!("/api/observability/branches?mode=delta&after={baseline}&traceId=ma09-b1&spanType=tool_call")).await?;
    assert_eq!(status, StatusCode::OK, "{}", matched);
    assert_eq!(matched["branches"].as_array().ok_or("branches")?.len(), 1);

    sqlx::query(r#"DELETE FROM scarlett_ai_spans WHERE "traceId"='ma09-b1'"#)
        .execute(&fx.pool)
        .await?;
    let (status, after_delete) = get_json(
        &router,
        &format!("/api/observability/branches?mode=delta&after={baseline}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", after_delete);
    assert_eq!(after_delete["branches"], json!([]));
    Ok(())
}

#[tokio::test]
async fn ma09_capabilities_advertise_served_query_flags() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx)?;
    let (status, caps) = get_json(&router, "/api/observability/capabilities").await?;
    assert_eq!(status, StatusCode::OK, "{}", caps);
    assert_eq!(caps["observabilityStorageType"], json!("pg"));
    let flags = &caps["capabilities"];
    for flag in [
        "traceQuery",
        "spanQuery",
        "spanQueryContextFields",
        "spanQueryDurationSort",
        "spanQueryModelFields",
        "spanQueryModelProviderSort",
        "spanQueryOutcomeFields",
        "spanAggregateModelDimensions",
        "traceQueryDiscovery",
        "deltaPolling",
    ] {
        assert_eq!(flags[flag], json!(true), "capability {flag}");
    }
    for flag in [
        "traceQueryRootDuration",
        "traceQueryRootSpanFields",
        "traceQueryRootEntityId",
        "traceQueryTenantScope",
        "traceQueryTokenSearch",
        "traceQueryTimeToFirstChunk",
        "traceQueryTimeToFirstToken",
        "traceQueryOutcomeFields",
        "spanQueryTokenSearch",
        "spanAggregateTokenSearch",
        "traceAggregateTokenSearch",
    ] {
        assert_eq!(flags[flag], json!(false), "capability {flag}");
    }
    Ok(())
}

#[tokio::test]
async fn ma09_scores_by_trace_and_by_id_tenant_isolation() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx)?;
    insert_score(
        &fx.pool,
        "ma09-score-1",
        "ma09-trace-1",
        Some("ma09-span-1"),
        "local",
        "local",
    )
    .await?;
    insert_score(
        &fx.pool,
        "ma09-score-2",
        "ma09-trace-1",
        Some("ma09-span-2"),
        "tenant-b",
        "tenant-b",
    )
    .await?;
    let (status, body) = get_json(&router, "/api/observability/traces/ma09-trace-1/scores").await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["scores"].as_array().ok_or("scores")?.len(), 1);
    let (status, body) = get_json(
        &router,
        "/api/observability/traces/ma09-trace-1/scores/ma09-score-1",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["score"]["id"], json!("ma09-score-1"));
    let (status, body) = get_json(
        &router,
        "/api/observability/traces/ma09-trace-1/scores/ma09-score-2",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["score"], json!(null));
    let (status, body) = get_json(&router, "/api/observability/traces/unknown/scores").await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["pagination"]["total"], json!(0));
    Ok(())
}
