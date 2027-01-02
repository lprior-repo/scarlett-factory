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
const CHILD_LIMIT: Duration = Duration::from_secs(60);
const STARTUP_CHILD: &str = "SCARLETT_MA09_STARTUP_CHILD";
const DISABLED_CHILD: &str = "SCARLETT_MA09_DISABLED_CHILD";

async fn request(router: &Router, method: Method, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", "00000000-0000-4000-8000-000000000001")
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
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::observability_store::install_for_test(&pool).await?;
    Ok(Fixture { _db: db, pool, url })
}

pub fn router_for(fx: &Fixture) -> Result<Router, Box<dyn Error>> {
    let storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    Ok(crate::units::test_app(storage).layer(Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    )))
}

fn trace_ids(body: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    Ok(body["spans"]
        .as_array()
        .ok_or("spans")?
        .iter()
        .map(|span| span["traceId"].as_str().unwrap_or("").to_owned())
        .collect())
}

fn child_test_name(test: &str) -> Result<String, Box<dyn Error>> {
    Ok(format!(
        "{}::{test}",
        module_path!().split_once("::").ok_or("module path")?.1
    ))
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
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ($1,$2,'MA09 fixture','agent_run',false,$3::text::timestamp,$4::text::timestamp,$3::text::timestamp,NULL,$5)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(started)
    .bind(ended)
    .bind(crate::units::observability_store::FIXTURE_PROJECT)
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
             (id,"userId","organizationId","scorerId","entityId","runId","traceId","spanId",scorer,score,input,output,source,"createdAt","updatedAt","projectId")
           VALUES ($1,$2,$3,'scorer-1','entity-1','run-1',$4,$5,'{}'::jsonb,1.0,'{}'::jsonb,'{}'::jsonb,'local','2026-01-01 10:00:00','2026-01-01 10:00:00',$6)"#,
    )
    .bind(id)
    .bind(user)
    .bind(org)
    .bind(trace_id)
    .bind(span_id)
    .bind(crate::units::observability_store::FIXTURE_PROJECT.to_string())
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn ma09_traces_orderby_both_fields_both_directions_stable() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx)?;
    for (trace, span, ended) in [
        ("traces-t1", "traces-s1", Some("2026-01-01 10:00:05")),
        ("traces-t2", "traces-s2", Some("2026-01-01 10:00:09")),
        ("traces-t3", "traces-s3", None),
        ("traces-t4", "traces-s4", Some("2026-01-01 10:00:05")),
    ] {
        insert_root(&fx.pool, trace, span, "2026-01-01 10:00:00", ended).await?;
    }
    let (status, body) = get_json(
        &router,
        "/api/observability/traces?field=startedAt&direction=ASC&perPage=10",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(
        trace_ids(&body)?,
        vec!["traces-t1", "traces-t2", "traces-t3", "traces-t4"]
    );
    for (direction, first, second) in [
        (
            "ASC",
            vec!["traces-t1", "traces-t4", "traces-t2"],
            vec!["traces-t3"],
        ),
        (
            "DESC",
            vec!["traces-t3", "traces-t2", "traces-t1"],
            vec!["traces-t4"],
        ),
    ] {
        let (status, body) = get_json(
            &router,
            &format!("/api/observability/traces?field=endedAt&direction={direction}&perPage=3"),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{}", body);
        assert_eq!(trace_ids(&body)?, first);
        assert_eq!(body["pagination"]["hasMore"], json!(true));
        let (status, body) = get_json(
            &router,
            &format!(
                "/api/observability/traces?field=endedAt&direction={direction}&perPage=3&page=1"
            ),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{}", body);
        assert_eq!(trace_ids(&body)?, second);
        assert_eq!(body["pagination"]["hasMore"], json!(false));
    }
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
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ($1,$2,'MA09 branch fixture',$3,false,
              '2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,
              '2026-01-01 10:00:00'::timestamp,NULL,$4)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(span_type)
    .bind(crate::units::observability_store::FIXTURE_PROJECT)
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

    insert_span_of_type(&fx.pool, "traces-b1", "traces-bs1", "tool_call").await?;
    insert_span_of_type(&fx.pool, "traces-b2", "traces-bs2", "llm_generation").await?;

    let (status, polled) = get_json(
        &router,
        &format!("/api/observability/branches?mode=delta&after={baseline}"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", polled);
    let branches = polled["branches"].as_array().ok_or("branches")?;
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0]["traceId"], json!("traces-b1"));
    assert_eq!(branches[0]["spanId"], json!("traces-bs1"));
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
        &format!("/api/observability/branches?mode=delta&after={baseline}&traceId=traces-b2"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", filtered);
    assert_eq!(filtered["branches"], json!([]));

    let (status, matched) = get_json(&router, &format!("/api/observability/branches?mode=delta&after={baseline}&traceId=traces-b1&spanType=tool_call")).await?;
    assert_eq!(status, StatusCode::OK, "{}", matched);
    assert_eq!(matched["branches"].as_array().ok_or("branches")?.len(), 1);

    sqlx::query(r#"DELETE FROM scarlett_ai_spans WHERE "traceId"='traces-b1'"#)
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
        "traceQueryAggregatedRoots",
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
        "traces-score-1",
        "traces-trace-1",
        Some("traces-span-1"),
        "local",
        "local",
    )
    .await?;
    insert_score(
        &fx.pool,
        "traces-score-2",
        "traces-trace-1",
        Some("traces-span-2"),
        "tenant-b",
        "tenant-b",
    )
    .await?;
    let (status, body) =
        get_json(&router, "/api/observability/traces/traces-trace-1/scores").await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    let scores = body["scores"].as_array().ok_or("scores")?;
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["traceId"], json!("traces-trace-1"));
    assert_eq!(scores[0]["spanId"], json!("traces-span-1"));
    let (status, body) = get_json(
        &router,
        "/api/observability/traces/traces-trace-1/scores/traces-score-1",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["score"]["id"], json!("traces-score-1"));
    assert_eq!(body["score"]["traceId"], json!("traces-trace-1"));
    assert_eq!(body["score"]["spanId"], json!("traces-span-1"));
    let (status, body) = get_json(
        &router,
        "/api/observability/traces/traces-trace-1/scores/traces-score-2",
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["score"], json!(null));
    let (status, body) = get_json(&router, "/api/observability/traces/unknown/scores").await?;
    assert_eq!(status, StatusCode::OK, "{}", body);
    assert_eq!(body["pagination"]["total"], json!(0));
    Ok(())
}

#[tokio::test]
async fn ma09_trace_score_routes_require_enabled_observability() -> Result<(), Box<dyn Error>> {
    if std::env::var(DISABLED_CHILD).as_deref() == Ok("yes") {
        let url = std::env::var("SCARLETT_MA09_DISABLED_DB")?;
        let storage = crate::units::agent_controller::test_support::storage_at(&url);
        let router = crate::units::test_app(storage);
        for path in [
            "/api/observability/traces/traces-trace-1/scores",
            "/api/observability/traces/traces-trace-1/scores/traces-score-1",
        ] {
            let (status, body) = get_json(&router, path).await?;
            assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{}", body);
            assert_eq!(
                body,
                json!({"error":"Observability storage domain is not available"})
            );
        }
        return Ok(());
    }
    let fx = fixture().await?;
    insert_score(
        &fx.pool,
        "traces-score-1",
        "traces-trace-1",
        Some("traces-span-1"),
        "local",
        "local",
    )
    .await?;
    let output = timeout(
        CHILD_LIMIT,
        tokio::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg(child_test_name(
                "ma09_trace_score_routes_require_enabled_observability",
            )?)
            .arg("--nocapture")
            .env_clear()
            .env(DISABLED_CHILD, "yes")
            .env("SCARLETT_MA09_DISABLED_DB", &fx.url)
            .env("SCARLETT_LOCAL_OBSERVABILITY", "0")
            .output(),
    )
    .await??;
    assert!(
        output.status.success(),
        "child stdout: {}\nchild stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[tokio::test]
async fn ma09_branch_migration_is_installed_only_by_enabled_observability_startup()
-> Result<(), Box<dyn Error>> {
    if let Ok(mode) = std::env::var(STARTUP_CHILD) {
        let url = std::env::var("SCARLETT_MA09_STARTUP_DB")?;
        let pool = PgPool::connect(&url).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        if mode == "disabled" {
            let objects: (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
                "SELECT to_regclass('public.scarlett_branch_changes')::text, to_regclass('public.scarlett_branch_changes_schema')::text, to_regprocedure('public.scarlett_branch_changes_audit()')::text",
            )
            .fetch_one(&pool)
            .await?;
            assert_eq!(objects, (None, None, None));
        } else {
            sqlx::raw_sql(
                r#"CREATE FUNCTION public.scarlett_branch_changes_audit() RETURNS trigger
                   LANGUAGE plpgsql AS $$ BEGIN RETURN NEW; END; $$;
                   CREATE TRIGGER scarlett_branch_changes_audit
                   AFTER INSERT OR UPDATE OR DELETE ON public.scarlett_ai_spans
                   FOR EACH ROW EXECUTE FUNCTION public.scarlett_branch_changes_audit();"#,
            )
            .execute(&pool)
            .await?;
            let error = crate::units::observability_store::ensure_schema(&pool)
                .await
                .expect_err("malformed branch objects must fail enabled startup");
            assert!(error.to_string().contains("branch"), "{error}");
            let body: String = sqlx::query_scalar(
                "SELECT prosrc FROM pg_proc WHERE oid = 'public.scarlett_branch_changes_audit()'::regprocedure",
            )
            .fetch_one(&pool)
            .await?;
            assert!(!body.contains("TG_OP"));
            let outbox: Option<String> =
                sqlx::query_scalar("SELECT to_regclass('public.scarlett_branch_changes')::text")
                    .fetch_one(&pool)
                    .await?;
            assert_eq!(outbox, None);
        }
        pool.close().await;
        return Ok(());
    }
    for (mode, enabled) in [("disabled", "0"), ("malformed", "1")] {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let output = timeout(
            CHILD_LIMIT,
            tokio::process::Command::new(std::env::current_exe()?)
                .arg("--exact")
                .arg(child_test_name(
                    "ma09_branch_migration_is_installed_only_by_enabled_observability_startup",
                )?)
                .arg("--nocapture")
                .env_clear()
                .env(STARTUP_CHILD, mode)
                .env("SCARLETT_MA09_STARTUP_DB", db.url())
                .env("SCARLETT_LOCAL_OBSERVABILITY", enabled)
                .output(),
        )
        .await??;
        assert!(
            output.status.success(),
            "{mode} child stdout: {}\nchild stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
