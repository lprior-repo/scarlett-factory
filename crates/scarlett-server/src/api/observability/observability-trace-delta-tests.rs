//! Mounted delta-polling equivalence tests for the native observability trace routes.
//!
//! Every test drives the real axum router against a real PostgreSQL schema
//! installed by `units::observability_store::trace_changes::install`. The local
//! storage gate is forced by the test-only `LocalObservabilityForTest` marker
//! extension, never by process environment. Cursor durability is proven across
//! freshly built routers and independent connection pools; ordering is asserted
//! against known outbox fixtures instead of wall-clock sleeps.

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
const TRACES: &str = "/api/observability/traces";
const DELTA_UNSUPPORTED: &str = "Delta polling is not supported by the local store";
const INVALID_CURSOR: &str = "Invalid observability delta cursor";
const TRACES_LIGHT: &str = "/api/observability/traces/light";

#[path = "observability-trace-delta-tests-delete.rs"]
mod delete;
#[path = "observability-trace-delta-tests-detail.rs"]
mod detail;
#[path = "observability-discovery-mounted-tests.rs"]
mod discovery;
#[path = "observability-trace-grouped-tests.rs"]
mod grouped;
#[path = "observability-trace-delta-tests-query.rs"]
mod query;
#[path = "observability-trace-delta-tests-removal.rs"]
mod removal;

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

pub(in crate::units) struct Fixture {
    pub(in crate::units) pool: PgPool,
    pub(in crate::units) url: String,
    _db: ReplayDb,
}

pub(in crate::units) async fn fixture() -> Result<Fixture, Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ('00000000-0000-4000-8000-000000000001','local','local','Fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    crate::units::observability_store::install(&pool).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ('11111111-1111-1111-1111-111111111111'::uuid, 'local', 'local', '11111111-1111-1111-1111-111111111111') ON CONFLICT (id) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    Ok(Fixture { _db: db, pool, url })
}

pub(in crate::units) async fn router_for(fx: &Fixture) -> Result<Router, Box<dyn Error>> {
    Ok(router_without_local_store(fx).layer(Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    )))
}

pub(in crate::units) fn router_without_local_store(fx: &Fixture) -> Router {
    let storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    crate::units::test_app(storage)
}

async fn insert_root(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    started: &str,
    ended: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ($1,$2,'Delta fixture','agent_run',false,$3::text::timestamp,$4::text::timestamp,$3::text::timestamp,$5,'00000000-0000-4000-8000-000000000001'::uuid)"#,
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

async fn insert_root_with_stored_tags(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    resource_id: &str,
    tags: Value,
    metadata: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","resourceId","tags","metadata",project_id)
           VALUES ($1,$2,'Tags fixture','agent_run',false,
              '2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,
              '2026-01-01 10:00:00'::timestamp,NULL,$3,$4,$5,'00000000-0000-4000-8000-000000000001'::uuid)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(resource_id)
    .bind(tags)
    .bind(metadata)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn mounted_trace_pages_and_delta_preserve_canonical_stored_tags() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    let array_tags = json!([
        "  retained ",
        7,
        "duplicate",
        "retained",
        null,
        "duplicate",
        "",
        " trimmed  ",
        "\u{feff}bom-tag\u{feff}",
        "\u{0085}nel-tag\u{0085}"
    ]);
    let older_tags = json!({"legacy":"shape"});
    insert_root_with_stored_tags(
        &fx.pool,
        "svg1n03-trace-a",
        "svg1n03-span-a",
        "svg1n03-resource",
        older_tags.clone(),
        json!({"fixture":"legacy-known-data"}),
    )
    .await?;
    insert_root_with_stored_tags(
        &fx.pool,
        "svg1n03-trace-array",
        "svg1n03-span-array",
        "svg1n03-resource",
        array_tags.clone(),
        json!({"fixture":"array-known-data"}),
    )
    .await?;

    let expected = [
        (
            "svg1n03-trace-a",
            "svg1n03-span-a",
            json!([]),
            json!({"fixture":"legacy-known-data"}),
        ),
        (
            "svg1n03-trace-array",
            "svg1n03-span-array",
            json!([
                "retained",
                "duplicate",
                "trimmed",
                "bom-tag",
                "\u{0085}nel-tag\u{0085}"
            ]),
            json!({"fixture":"array-known-data"}),
        ),
    ];
    for &(trace_id, span_id, ref expected_tags, ref expected_metadata) in &expected {
        let (status, page) = get_json(
            &router,
            &format!("{TRACES}?resourceId=svg1n03-resource&traceId={trace_id}&perPage=20"),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        let spans = page["spans"].as_array().ok_or("page spans missing")?;
        assert_eq!(spans.len(), 1, "page must retain only the selected trace");
        assert_eq!(page["pagination"]["total"], json!(1));
        assert_eq!(spans[0]["traceId"], json!(trace_id));
        assert_eq!(spans[0]["spanId"], json!(span_id));
        assert_eq!(spans[0]["resourceId"], json!("svg1n03-resource"));
        assert_eq!(&spans[0]["metadata"], expected_metadata);
        assert_eq!(&spans[0]["tags"], expected_tags);
    }

    let delta = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = delta["spans"].as_array().ok_or("delta spans missing")?;
    assert_eq!(spans.len(), expected.len());
    for &(trace_id, span_id, ref tags, ref metadata) in &expected {
        let span = spans
            .iter()
            .find(|span| span["spanId"] == json!(span_id))
            .ok_or("expected delta span missing")?;
        assert_eq!(span["traceId"], json!(trace_id));
        assert_eq!(&span["tags"], tags);
        assert_eq!(&span["metadata"], metadata);
        assert_eq!(span["resourceId"], json!("svg1n03-resource"));
    }

    let stored_tags: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "spanId", "tags" FROM scarlett_ai_spans
           WHERE "traceId" IN ('svg1n03-trace-a','svg1n03-trace-array')
           ORDER BY "spanId""#,
    )
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(
        stored_tags,
        vec![
            ("svg1n03-span-a".to_owned(), older_tags),
            ("svg1n03-span-array".to_owned(), array_tags),
        ],
        "GET projections canonicalize tags without rewriting stored JSON"
    );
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
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","input","output","metadata","tags","error",project_id)
           VALUES ($1,$2,'Delta fixture','agent_run',false,$3::text::timestamp,$3::text::timestamp,$3::text::timestamp,
              NULL,$4,$5,$6,$7,$8,'00000000-0000-4000-8000-000000000001'::uuid)"#,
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

/// Same rich root projection as `insert_root_rich`, bound to an open
/// transaction so the change stays below the poll horizon until commit.
async fn insert_root_rich_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    trace_id: &str,
    span_id: &str,
    started: &str,
    output_secret: &str,
    meta_key: i64,
    tag: &str,
    error_msg: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt",
              "parentSpanId","input","output","metadata","tags","error",project_id)
           VALUES ($1,$2,'Delta fixture','agent_run',false,$3::text::timestamp,$3::text::timestamp,$3::text::timestamp,
              NULL,$4,$5,$6,$7,$8,'00000000-0000-4000-8000-000000000001'::uuid)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(started)
    .bind(json!({"secret":"full-payload"}))
    .bind(json!({"secret":output_secret}))
    .bind(json!({"k":meta_key}))
    .bind(json!([tag]))
    .bind(json!({"message":error_msg}))
    .execute(&mut **tx)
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
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ($1,$2,'Delta child','tool_call',false,$3::text::timestamp,$3::text::timestamp,$3::text::timestamp,$4,'00000000-0000-4000-8000-000000000001'::uuid)"#,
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
async fn mounted_branch_depth_rejects_invalid_values_before_anchor_lookup()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (depth, messages) in [
        ("abc", &["Invalid input: expected number, received NaN"][..]),
        ("1.5", &["Invalid input: expected int, received number"][..]),
        ("-1", &["Too small: expected number to be >=0"][..]),
        (
            "Infinity",
            &["Invalid input: expected number, received Infinity"][..],
        ),
        (
            "-Infinity",
            &["Invalid input: expected number, received -Infinity"][..],
        ),
        (
            "9007199254740992",
            &["Too big: expected int to be <=9007199254740991"][..],
        ),
        (
            "-9007199254740992",
            &[
                "Too small: expected int to be >=-9007199254740991",
                "Too small: expected number to be >=0",
            ][..],
        ),
    ] {
        let (status, body) = get_json(
            &router,
            &format!("{TRACES}/missing/branches/absent?depth={depth}"),
        )
        .await?;
        let issues: Vec<_> = messages
            .iter()
            .map(|message| json!({"field": "depth", "message": message}))
            .collect();
        assert_eq!(status, StatusCode::BAD_REQUEST, "depth={depth}: {body}");
        assert_eq!(
            body,
            json!({"error": "Invalid query parameters", "issues": issues})
        );
    }
    let (status, body) = get_json(
        &router,
        &format!("{TRACES}/missing/branches/absent?depth=1"),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error": "Branch not found for span 'absent' in trace 'missing'"})
    );
    Ok(())
}

#[tokio::test]
async fn mounted_branch_depth_coerces_query_numbers_before_limiting_descendants()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_root(
        &fx.pool,
        "depth-trace",
        "anchor",
        "2026-01-01T00:00:00",
        None,
    )
    .await?;
    insert_child(
        &fx.pool,
        "depth-trace",
        "child",
        "anchor",
        "2026-01-01T00:00:01",
    )
    .await?;
    insert_child(
        &fx.pool,
        "depth-trace",
        "grandchild",
        "child",
        "2026-01-01T00:00:02",
    )
    .await?;

    for (suffix, expected) in [
        ("?depth=", &["anchor"][..]),
        ("?depth=%201.0%20", &["anchor", "child"][..]),
        ("?depth=0x2", &["anchor", "child", "grandchild"][..]),
        ("", &["anchor", "child", "grandchild"][..]),
    ] {
        let (status, body) = get_json(
            &router,
            &format!("{TRACES}/depth-trace/branches/anchor{suffix}"),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{suffix}: {body}");
        assert_eq!(body["traceId"], "depth-trace");
        let spans = body["spans"].as_array().ok_or("missing branch spans")?;
        let ids: Vec<_> = spans
            .iter()
            .filter_map(|span| span["spanId"].as_str())
            .collect();
        assert_eq!(ids.len(), spans.len(), "{body}");
        assert_eq!(ids, expected, "{suffix}");
    }
    Ok(())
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
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES
             ('T1','s1','Delta fixture','agent_run',false,'2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,'2026-01-01 10:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid),
             ('T2','s2','Delta fixture','agent_run',false,'2026-01-01 11:00:00'::timestamp,'2026-01-01 11:00:05'::timestamp,'2026-01-01 11:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid)"#,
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
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ('TA','sa','Delta fixture','agent_run',false,'2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,'2026-01-01 10:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid)"#,
    )
    .execute(&mut *tx_a)
    .await?;

    // Connection B commits RB independently.
    let conn_b = PgPool::connect_lazy(&fx.url)?;
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ('TB','sb','Delta fixture','agent_run',false,'2026-01-01 12:00:00'::timestamp,'2026-01-01 12:00:05'::timestamp,'2026-01-01 12:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid)"#,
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
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ('TC','sc','Delta fixture','agent_run',false,'2026-01-01 09:00:00'::timestamp,'2026-01-01 09:00:05'::timestamp,'2026-01-01 09:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid)"#,
    )
    .execute(&mut *tx_c)
    .await?;

    let conn_d = PgPool::connect_lazy(&fx.url)?;
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ('TD','sd','Delta fixture','agent_run',false,'2026-01-01 13:00:00'::timestamp,'2026-01-01 13:00:05'::timestamp,'2026-01-01 13:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid)"#,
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
async fn trace_list_status_treats_json_null_error_as_absent() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = get_delta(&router, "mode=delta").await?["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    insert_root(
        &fx.pool,
        "json-null-error",
        "root",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "object-error",
        "root",
        "2026-01-01 11:00:00",
        Some("2026-01-01 11:00:05"),
    )
    .await?;
    sqlx::query(
        r#"UPDATE scarlett_ai_spans SET error = 'null'::jsonb WHERE "traceId" = 'json-null-error'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(r#"UPDATE scarlett_ai_spans SET error = '{"message":"failed"}'::jsonb WHERE "traceId" = 'object-error'"#)
        .execute(&fx.pool)
        .await?;

    let (status, success) = get_json(&router, "/api/observability/traces?status=success").await?;
    assert_eq!(status, StatusCode::OK);
    let success_spans = success["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(success_spans.len(), 1);
    assert_eq!(success_spans[0]["traceId"], json!("json-null-error"));
    assert_eq!(success_spans[0]["status"], json!("success"));

    let (status, errors) = get_json(&router, "/api/observability/traces?status=error").await?;
    assert_eq!(status, StatusCode::OK);
    let error_spans = errors["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(error_spans.len(), 1);
    assert_eq!(error_spans[0]["traceId"], json!("object-error"));
    assert_eq!(error_spans[0]["status"], json!("error"));
    let success_delta = get_delta(&router, &format!("mode=delta&after={baseline}&status=success")).await?;
    assert_eq!(success_delta["spans"].as_array().map(Vec::len), Some(1));
    assert_eq!(success_delta["spans"][0]["traceId"], json!("json-null-error"));
    let error_delta = get_delta(&router, &format!("mode=delta&after={baseline}&status=error")).await?;
    assert_eq!(error_delta["spans"].as_array().map(Vec::len), Some(1));
    assert_eq!(error_delta["spans"][0]["traceId"], json!("object-error"));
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

    sqlx::query("DELETE FROM scarlett_ai_spans WHERE \"traceId\"='TDy' AND \"spanId\"='del'")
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

async fn get_branches_delta(router: &Router, query: &str) -> Result<Value, Box<dyn Error>> {
    let response = request(
        router,
        Method::GET,
        &format!("/api/observability/branches?{query}"),
    )
    .await?;
    response_json(response, StatusCode::OK).await
}

async fn insert_span_of_type(
    pool: &PgPool,
    trace_id: &str,
    span_id: &str,
    span_type: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ($1,$2,'Branch fixture',$3,false,
              '2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,
              '2026-01-01 10:00:00'::timestamp,NULL,'00000000-0000-4000-8000-000000000001'::uuid)"#,
    )
    .bind(trace_id)
    .bind(span_id)
    .bind(span_type)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn branches_delta_bootstraps_then_polls_branch_changes() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let bootstrap = get_branches_delta(&router, "mode=delta").await?;
    assert_eq!(bootstrap["branches"], json!([]));
    assert_eq!(bootstrap["delta"]["hasMore"], json!(false));
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    insert_span_of_type(&fx.pool, "BRt-branch", "BRs-branch", "tool_call").await?;
    insert_span_of_type(&fx.pool, "BRt-event", "BRs-event", "llm_generation").await?;

    let polled = get_branches_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let branches = polled["branches"].as_array().ok_or("branches missing")?;
    assert_eq!(branches.len(), 1, "only branch span types are delivered");
    assert_eq!(branches[0]["traceId"], json!("BRt-branch"));
    assert_eq!(branches[0]["spanId"], json!("BRs-branch"));
    assert_eq!(branches[0]["spanType"], json!("tool_call"));
    assert_eq!(polled["delta"]["hasMore"], json!(false));
    let cursor = polled["deltaCursor"].as_str().ok_or("cursor missing")?;
    assert_ne!(
        cursor, baseline,
        "cursor advances past the delivered marker"
    );

    let drained = get_branches_delta(&router, &format!("mode=delta&after={cursor}")).await?;
    assert_eq!(drained["branches"], json!([]));

    let filtered = get_branches_delta(
        &router,
        &format!("mode=delta&after={baseline}&traceId=BRt-event"),
    )
    .await?;
    assert_eq!(
        filtered["branches"],
        json!([]),
        "non-branch span stays excluded even when the filter matches it"
    );

    sqlx::query(r#"DELETE FROM scarlett_ai_spans WHERE "traceId"='BRt-branch'"#)
        .execute(&fx.pool)
        .await?;
    let after_delete = get_branches_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        after_delete["branches"],
        json!([]),
        "a deleted branch span has no live row to deliver"
    );

    let (status, caps) = get_json(&router, "/api/observability/capabilities").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(caps["capabilities"]["deltaPolling"], json!(true));
    assert_eq!(caps["capabilities"]["traceAggregate"], json!(true));
    assert_eq!(
        caps["capabilities"]["aggregateTimeToFirstMeasures"],
        json!(true)
    );
    assert_eq!(
        caps["observabilityStorageType"],
        json!("pg"),
        "marker forces local pg store"
    );
    Ok(())
}

#[tokio::test]
async fn branches_delta_rejects_invalid_cursor_and_pagination() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let response = request(
        &router,
        Method::GET,
        "/api/observability/branches?mode=delta&after=not-a-cursor",
    )
    .await?;
    let body = response_json(response, StatusCode::BAD_REQUEST).await?;
    assert_eq!(body["error"], json!(INVALID_CURSOR));

    let response = request(
        &router,
        Method::GET,
        "/api/observability/branches?mode=delta&page=1",
    )
    .await?;
    let body = response_json(response, StatusCode::BAD_REQUEST).await?;
    assert_eq!(body["issues"][0]["field"], json!("page"));

    let response = request(
        &router,
        Method::GET,
        "/api/observability/branches?mode=delta&limit=0",
    )
    .await?;
    response_json(response, StatusCode::BAD_REQUEST).await?;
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
