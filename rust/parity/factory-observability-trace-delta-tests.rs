//! Mounted delta-polling parity tests for the native observability trace routes.
//!
//! Every test drives the real axum router against a real PostgreSQL schema
//! installed by `units::observability_store::trace_changes::install`. The local
//! storage gate is forced by the test-only `LocalObservabilityForTest` marker
//! extension, never by process environment. Cursor durability is proven across
//! freshly built routers and independent connection pools; ordering is asserted
//! against known outbox fixtures instead of wall-clock sleeps.

use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Extension;
use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use axum::response::Response;
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::{Notify, watch};
use tokio::time::timeout;
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(5);
const TRACES: &str = "/api/observability/traces";
const TRACES_LIGHT: &str = "/api/observability/traces/light";
const DELTA_UNSUPPORTED: &str = "Delta polling is not supported by the local store";
const INVALID_CURSOR: &str = "Invalid observability delta cursor";

async fn request(router: &Router, method: Method, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .body(Body::empty())?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn response_json(response: Response, expected: StatusCode) -> Result<Value, Box<dyn Error>> {
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

async fn get_delta(router: &Router, query: &str) -> Result<Value, Box<dyn Error>> {
    let response = request(router, Method::GET, &format!("{TRACES}?{query}")).await?;
    response_json(response, StatusCode::OK).await
}

async fn get_json(router: &Router, path: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let response = request(router, Method::GET, path).await?;
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    Ok((status, serde_json::from_slice(&bytes)?))
}

struct Fixture {
    pool: PgPool,
    url: String,
    _db: ReplayDb,
}

async fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::observability_store::install(&pool).await?;
    Ok(Fixture { _db: db, pool, url })
}

async fn router_for(fx: &Fixture) -> Result<Router, Box<dyn Error>> {
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&fx.url);
    let pool = storage.pool.clone();
    let (_shutdown, shutdown_rx) = watch::channel(false);
    Ok(crate::units::router(
        storage,
        Arc::default(),
        Arc::new(Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(pool, shutdown_rx),
    )
    .layer(Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    )))
}

async fn insert_root(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    started: &str,
    ended: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ($1,$2,'Delta fixture','agent_run',false,$3::text::timestamp,$4::text::timestamp,$3::text::timestamp,$5)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(started)
    .bind(ended)
    .bind(None::<&str>)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_root_rich(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    started: &str,
    output_secret: &str,
    meta_key: i64,
    tag: &str,
    error_msg: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","input","output","metadata","tags","error")
           VALUES ($1,$2,'Delta fixture','agent_run',false,$3::text::timestamp,$3::text::timestamp,$3::text::timestamp,
              NULL,$4,$5,$6,$7,$8)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(started)
    .bind(json!({"secret":"full-payload"}))
    .bind(json!({"secret":output_secret}))
    .bind(json!({"k":meta_key}))
    .bind(json!([tag]))
    .bind(json!({"message":error_msg}))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_child(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    parent_id: &str,
    started: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ($1,$2,'Delta child','tool_call',false,$3::text::timestamp,$3::text::timestamp,$3::text::timestamp,$4)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(started)
    .bind(parent_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn outbox_cursor(pool: &PgPool, trace_id: &str) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT xact_id::text, cursor_id::text FROM scarlett_span_changes
         WHERE trace_id=$1 ORDER BY xact_id DESC, cursor_id DESC LIMIT 1",
    )
    .bind(trace_id)
    .fetch_one(pool)
    .await
}

fn cursor_xact(cursor: &str) -> u64 {
    let (xact, _) = cursor
        .split_once(':')
        .unwrap_or_else(|| panic!("cursor {cursor} malformed"));
    xact.parse()
        .unwrap_or_else(|_| panic!("cursor xact {xact} not numeric"))
}

#[tokio::test]
async fn delta_bootstrap_returns_empty_page_zero_cursor_and_default_limit()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let body = get_delta(&router, "mode=delta").await?;
    assert_eq!(body["spans"], json!([]));
    assert_eq!(body["delta"]["hasMore"], json!(false));
    assert_eq!(
        body["delta"]["limit"],
        json!(10),
        "core normalizes missing limit to 10"
    );
    let cursor = body["deltaCursor"].as_str().ok_or("deltaCursor missing")?;
    let (xact, cursor_id) = cursor.split_once(':').ok_or("cursor malformed")?;
    assert!(
        xact.bytes().all(|b| b.is_ascii_digit()),
        "xact not digits: {xact}"
    );
    assert_eq!(cursor_id, "0", "bootstrap cursor id must be 0");
    Ok(())
}

#[tokio::test]
async fn delta_limit_one_pages_by_cursor_id_durable_across_fresh_router()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    // Two roots in one transaction: distinct cursor_id, same xact_id.
    let mut tx = fx.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES
             ('T1','s1','Delta fixture','agent_run',false,'2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,'2026-01-01 10:00:00'::timestamp,NULL),
             ('T2','s2','Delta fixture','agent_run',false,'2026-01-01 11:00:00'::timestamp,'2026-01-01 11:00:05'::timestamp,'2026-01-01 11:00:00'::timestamp,NULL)"#,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let page1 = get_delta(&router, &format!("mode=delta&limit=1&after={baseline}")).await?;
    assert_eq!(page1["delta"]["limit"], json!(1));
    assert_eq!(
        page1["delta"]["hasMore"],
        json!(true),
        "limit+1 lookahead must set hasMore"
    );
    assert_eq!(
        page1["spans"].as_array().map(Vec::len),
        Some(1),
        "limit=1 delivers exactly one span"
    );
    assert_eq!(
        page1["spans"][0]["traceId"],
        json!("T1"),
        "earliest cursor_id wins"
    );

    let cursor1 = page1["deltaCursor"].as_str().ok_or("cursor1 missing")?;
    let (t1_xact, t1_cursor) = outbox_cursor(&fx.pool, "T1").await?;
    assert_eq!(
        cursor1,
        &format!("{t1_xact}:{t1_cursor}"),
        "cursor points at delivered row"
    );

    // Fresh router + fresh pool: cursor durability is not same-process state.
    let router2 = router_for(&fx).await?;
    let page2 = get_delta(&router2, &format!("mode=delta&limit=1&after={cursor1}")).await?;
    assert_eq!(page2["delta"]["hasMore"], json!(false));
    assert_eq!(
        page2["spans"][0]["traceId"],
        json!("T2"),
        "next cursor_id continues the page"
    );
    let cursor2 = page2["deltaCursor"].as_str().ok_or("cursor2 missing")?;
    let (t2_xact, t2_cursor) = outbox_cursor(&fx.pool, "T2").await?;
    assert_eq!(cursor2, &format!("{t2_xact}:{t2_cursor}"));
    assert!(cursor_xact(cursor2) >= cursor_xact(&baseline));
    Ok(())
}

#[tokio::test]
async fn delta_holds_committed_change_until_open_transaction_commits() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Connection A opens a transaction and inserts RA but does not commit.
    let conn_a = PgPool::connect_lazy(&fx.url)?;
    let mut tx_a = conn_a.begin().await?;
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ('TA','sa','Delta fixture','agent_run',false,'2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,'2026-01-01 10:00:00'::timestamp,NULL)"#,
    )
    .execute(&mut *tx_a)
    .await?;

    // Connection B commits RB independently.
    let conn_b = PgPool::connect_lazy(&fx.url)?;
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ('TB','sb','Delta fixture','agent_run',false,'2026-01-01 12:00:00'::timestamp,'2026-01-01 12:00:05'::timestamp,'2026-01-01 12:00:00'::timestamp,NULL)"#,
    )
    .execute(&conn_b)
    .await?;

    // Bootstrap while A is open: horizon xmin = A's xact, so RB is gated out.
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    let held = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        held["spans"],
        json!([]),
        "committed RB must be gated by the open horizon"
    );
    assert_eq!(held["delta"]["hasMore"], json!(false));

    // Commit A; both roots are now visible and ordered by xact.
    tx_a.commit().await?;
    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 2, "RA and RB both visible after A commits");
    assert_eq!(
        spans[0]["traceId"],
        json!("TA"),
        "earlier xact delivered first"
    );
    assert_eq!(spans[1]["traceId"], json!("TB"));

    let (b_xact, b_cursor) = outbox_cursor(&fx.pool, "TB").await?;
    assert_eq!(
        resumed["deltaCursor"].as_str(),
        Some(format!("{b_xact}:{b_cursor}").as_str()),
        "cursor points at last delivered change (RB)"
    );
    Ok(())
}

#[tokio::test]
async fn delta_rollback_hides_open_transaction_root_and_keeps_committed_one()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let conn_c = PgPool::connect_lazy(&fx.url)?;
    let mut tx_c = conn_c.begin().await?;
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ('TC','sc','Delta fixture','agent_run',false,'2026-01-01 09:00:00'::timestamp,'2026-01-01 09:00:05'::timestamp,'2026-01-01 09:00:00'::timestamp,NULL)"#,
    )
    .execute(&mut *tx_c)
    .await?;

    let conn_d = PgPool::connect_lazy(&fx.url)?;
    sqlx::query(
        r#"INSERT INTO mastra_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId")
           VALUES ('TD','sd','Delta fixture','agent_run',false,'2026-01-01 13:00:00'::timestamp,'2026-01-01 13:00:05'::timestamp,'2026-01-01 13:00:00'::timestamp,NULL)"#,
    )
    .execute(&conn_d)
    .await?;

    // Bootstrap while C is open: horizon = C's xact.
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    tx_c.rollback().await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(
        spans.len(),
        1,
        "only the committed RD survives the rollback"
    );
    assert_eq!(spans[0]["traceId"], json!("TD"));

    let (d_xact, d_cursor) = outbox_cursor(&fx.pool, "TD").await?;
    assert_eq!(
        resumed["deltaCursor"].as_str(),
        Some(format!("{d_xact}:{d_cursor}").as_str())
    );
    assert!(cursor_xact(&baseline) < cursor_xact(&format!("{d_xact}:{d_cursor}")));
    Ok(())
}

#[tokio::test]
async fn delta_latest_root_change_wins_over_older_root_of_same_trace() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(
        &fx.pool,
        "TF",
        "old",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:30:00"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    // A newer root for the same trace commits after the baseline.
    insert_root(
        &fx.pool,
        "TF",
        "new",
        "2026-01-01 12:00:00",
        Some("2026-01-01 12:30:00"),
    )
    .await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "one live root per trace after collapse");
    assert_eq!(
        spans[0]["spanId"],
        json!("new"),
        "latest root wins, no fallback to old root"
    );
    assert_eq!(spans[0]["traceId"], json!("TF"));
    Ok(())
}

#[tokio::test]
async fn delta_includes_zero_duration_root_and_latest_root_update() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Root with zero duration (startedAt == endedAt).
    insert_root(
        &fx.pool,
        "TZ",
        "tz1",
        "2026-01-01 09:00:00",
        Some("2026-01-01 09:00:00"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    // Latest root update for TZ plus a separate zero-duration trace.
    insert_root(
        &fx.pool,
        "TZ",
        "tz2",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "TZz",
        "tzz",
        "2026-01-01 08:00:00",
        Some("2026-01-01 08:00:00"),
    )
    .await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0]["spanId"], json!("tz2"), "latest TZ root delivered");
    assert_eq!(spans[0]["status"], json!("success"));
    assert_eq!(spans[1]["spanId"], json!("tzz"));
    assert_eq!(
        spans[1]["startedAt"], spans[1]["endedAt"],
        "zero-duration root preserves equal timestamps"
    );
    Ok(())
}

#[tokio::test]
async fn delta_omits_child_only_writes() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(
        &fx.pool,
        "TCx",
        "root",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    // Child-only insert emits no root change.
    insert_child(&fx.pool, "TCx", "child", "root", "2026-01-01 10:00:02").await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        resumed["spans"],
        json!([]),
        "child-only write must not appear in delta"
    );
    assert_eq!(resumed["delta"]["hasMore"], json!(false));

    // Prove the child really exists in the live table.
    let (status, trace) = get_json(&router, &format!("/api/observability/traces/TCx")).await?;
    assert_eq!(status, StatusCode::OK);
    let spans = trace["spans"].as_array().ok_or("trace spans missing")?;
    assert!(
        spans.iter().any(|s| s["spanId"] == json!("child")),
        "child must be present in the live trace"
    );
    Ok(())
}

#[tokio::test]
async fn delta_hides_deleted_root() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(
        &fx.pool,
        "TDy",
        "del",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    sqlx::query("DELETE FROM mastra_ai_spans WHERE \"traceId\"='TDy' AND \"spanId\"='del'")
        .execute(&fx.pool)
        .await?;
    insert_root(
        &fx.pool,
        "TRz",
        "ro",
        "2026-01-01 11:00:00",
        Some("2026-01-01 11:00:05"),
    )
    .await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "deleted root hidden, replacement visible");
    assert_eq!(spans[0]["traceId"], json!("TRz"));
    assert!(!spans.iter().any(|s| s["traceId"] == json!("TDy")));
    Ok(())
}

#[tokio::test]
async fn delta_full_and_light_projections_differ_by_payload_privacy() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root_rich(
        &fx.pool,
        "TP",
        "p1",
        "2026-01-01 10:00:00",
        "full-output-1",
        1,
        "verification-1",
        "boom-1",
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    insert_root_rich(
        &fx.pool,
        "TP2",
        "p2",
        "2026-01-01 11:00:00",
        "full-output-2",
        2,
        "verification-2",
        "boom-2",
    )
    .await?;
    let query = format!("mode=delta&after={baseline}");

    let full_response = request(&router, Method::GET, &format!("{TRACES}?{query}")).await?;
    let full = response_json(full_response, StatusCode::OK).await?;
    let full_span = &full["spans"][0];
    assert_eq!(full_span["traceId"], json!("TP2"));
    assert_eq!(full_span["output"]["secret"], json!("full-output-2"));
    assert_eq!(full_span["metadata"]["k"], json!(2));
    assert_eq!(full_span["tags"], json!(["verification-2"]));
    assert_eq!(full_span["error"]["message"], json!("boom-2"));
    assert_eq!(full_span["status"], json!("error"));

    let light_response = request(&router, Method::GET, &format!("{TRACES_LIGHT}?{query}")).await?;
    let light = response_json(light_response, StatusCode::OK).await?;
    let light_span = &light["spans"][0];
    assert_eq!(light_span["traceId"], json!("TP2"));
    for key in [
        "input",
        "output",
        "attributes",
        "metadata",
        "tags",
        "links",
        "error",
        "requestContext",
    ] {
        assert!(
            light_span.get(key).is_none(),
            "light projection must drop {key}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn review_writer_root_appears_in_delta_poll() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    crate::units::observability_store::record_review(
        &fx.pool,
        chrono::Utc::now(),
        &json!({"approved": true}),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    crate::units::observability_store::record_review(
        &fx.pool,
        chrono::Utc::now(),
        &json!({"approved": true}),
    )
    .await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "only the post-baseline review is visible");
    let span = &spans[0];
    assert_eq!(span["name"], json!("Verification review"));
    assert_eq!(span["output"]["approved"], json!(true));
    assert_eq!(span["status"], json!("success"));

    let trace_id = span["traceId"].as_str().ok_or("traceId missing")?;
    let events: Vec<(String, Value)> = sqlx::query_as(
        "SELECT kind, payload FROM scarlett_observability_events WHERE payload->>'traceId'=$1",
    )
    .bind(trace_id)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(events.len(), 3, "review writer emits metric, log and score");
    let score = events
        .iter()
        .find(|(kind, _)| kind == "score")
        .map(|(_, payload)| payload)
        .ok_or("score event missing")?;
    assert_eq!(score["score"], json!(1), "approved review scores 1");
    assert_eq!(score["traceId"], json!(trace_id));
    Ok(())
}

#[tokio::test]
async fn unrelated_signal_delta_stays_501_and_capabilities_flag_false() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for path in ["/api/observability/logs", "/api/observability/metrics"] {
        let response = request(&router, Method::GET, &format!("{path}?mode=delta")).await?;
        let body = response_json(response, StatusCode::NOT_IMPLEMENTED).await?;
        assert_eq!(
            body["error"],
            json!(DELTA_UNSUPPORTED),
            "{path} delta must be 501"
        );
    }

    let (status, caps) = get_json(&router, "/api/observability/capabilities").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(caps["capabilities"]["deltaPolling"], json!(false));
    assert_eq!(
        caps["observabilityStorageType"],
        json!("pg"),
        "marker forces local pg store"
    );
    Ok(())
}

#[tokio::test]
async fn delta_rejects_pagination_order_and_limit_conflicts() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let cases: [(&str, &str, &str); 7] = [
        (
            "mode=delta&page=1",
            "page",
            "`page` is not allowed when `mode=delta`",
        ),
        (
            "mode=delta&perPage=5",
            "perPage",
            "`perPage` is not allowed when `mode=delta`",
        ),
        (
            "mode=delta&field=startedAt",
            "field",
            "`field` is not allowed when `mode=delta`",
        ),
        (
            "mode=delta&direction=DESC",
            "direction",
            "`direction` is not allowed when `mode=delta`",
        ),
        (
            "mode=delta&limit=0",
            "limit",
            "Too small: expected number to be >=1",
        ),
        (
            "mode=delta&limit=101",
            "limit",
            "Too big: expected number to be <=100",
        ),
        (
            "mode=delta&limit=abc",
            "limit",
            "Invalid input: expected number, received NaN",
        ),
    ];
    for (query, field, message) in cases {
        let response = request(&router, Method::GET, &format!("{TRACES}?{query}")).await?;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{query}: {}",
            String::from_utf8_lossy(&bytes)
        );
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["error"], json!("Invalid query parameters"), "{query}");
        let issues = body["issues"].as_array().ok_or("issues missing")?;
        assert_eq!(issues.len(), 1, "{query}");
        assert_eq!(issues[0]["field"], json!(field), "{query}");
        assert_eq!(issues[0]["message"], json!(message), "{query}");
    }

    // limit without delta mode is rejected by the dispatcher.
    let response = request(&router, Method::GET, &format!("{TRACES}?limit=5")).await?;
    let body = response_json(response, StatusCode::BAD_REQUEST).await?;
    assert_eq!(
        body["issues"][0]["message"],
        json!("`limit` is only allowed when `mode=delta`")
    );
    Ok(())
}

#[tokio::test]
async fn delta_rejects_malformed_cursors_with_bad_request() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let malformed = ["-3:0", "9223372036854775808:0", "abc", "1:2:3", ":5", "1:"];
    for cursor in malformed {
        let response = request(
            &router,
            Method::GET,
            &format!("{TRACES}?mode=delta&after={cursor}"),
        )
        .await?;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        assert_eq!(status, StatusCode::BAD_REQUEST, "after={cursor}");
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["error"], json!(INVALID_CURSOR), "after={cursor}");
    }

    // Bigint ceiling is valid and yields an empty page.
    let boundary = get_delta(&router, "mode=delta&after=9223372036854775807:0").await?;
    assert_eq!(boundary["spans"], json!([]));
    assert_eq!(boundary["delta"]["hasMore"], json!(false));
    Ok(())
}

#[tokio::test]
async fn delta_hides_a_trace_when_its_latest_root_is_outside_either_owner_scope()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = get_delta(&router, "mode=delta").await?;
    let after = baseline["deltaCursor"].as_str().ok_or("cursor missing")?;
    for trace_id in ["wrong-org", "wrong-user", "local"] {
        insert_root(&fx.pool, trace_id, "old", "2026-01-01 10:00:10", None).await?;
    }
    sqlx::query(r#"INSERT INTO public.mastra_ai_spans
        ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt", "organizationId", "userId")
        VALUES ('wrong-org','new','Other org','agent_run',false,now(),now(),'peer','local'),
               ('wrong-user','new','Other user','agent_run',false,now(),now(),'local','peer')"#)
        .execute(&fx.pool).await?;
    let result = get_delta(&router, &format!("mode=delta&after={after}&limit=1")).await?;
    let spans = result["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0]["traceId"], "local");
    assert_eq!(result["delta"]["hasMore"], false);
    Ok(())
}

#[tokio::test]
async fn backfill_is_ordered_and_idempotent_on_an_existing_schema() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    insert_root(pool, "later", "root", "2026-01-02 00:00:00", None).await?;
    insert_root(pool, "earlier", "root", "2026-01-01 00:00:00", None).await?;
    insert_child(pool, "earlier", "child", "root", "2026-01-01 00:00:01").await?;
    crate::units::observability_store::install(pool).await?;
    let markers = "SELECT trace_id FROM public.scarlett_span_changes ORDER BY cursor_id";
    let before = sqlx::query_scalar::<_, String>(markers)
        .fetch_all(pool)
        .await?;
    assert_eq!(before, ["earlier", "later"]);
    crate::units::observability_store::install(pool).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(markers)
            .fetch_all(pool)
            .await?,
        before
    );
    insert_root(pool, "after-install", "root", "2026-01-03 00:00:00", None).await?;
    assert_eq!(
        sqlx::query_scalar::<_, String>(markers)
            .fetch_all(pool)
            .await?,
        ["earlier", "later", "after-install"]
    );
    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn head_delta_matches_get_status_and_headers_without_a_body() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(
        &fx.pool,
        "TH",
        "h1",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();
    let query = format!("mode=delta&after={baseline}");

    let get_response = request(&router, Method::GET, &format!("{TRACES}?{query}")).await?;
    let head_response = request(&router, Method::HEAD, &format!("{TRACES}?{query}")).await?;
    assert_eq!(head_response.status(), get_response.status());
    assert_eq!(
        head_response.headers()[header::CONTENT_TYPE],
        get_response.headers()[header::CONTENT_TYPE]
    );
    let get_body = response_json(get_response, StatusCode::OK).await?;
    assert_eq!(get_body["spans"], json!([]));
    let head_bytes = timeout(
        REQUEST_LIMIT,
        to_bytes(head_response.into_body(), 64 * 1024),
    )
    .await??;
    assert!(head_bytes.is_empty());
    Ok(())
}
