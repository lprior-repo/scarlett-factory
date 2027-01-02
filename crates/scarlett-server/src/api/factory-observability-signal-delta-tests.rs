//! Mounted delta-polling equivalence tests for the native signal-change feed.
//!
//! Every test drives the real axum router against a real PostgreSQL schema
//! installed by `units::observability_store::install` (events table plus the
//! `scarlett_signal_changes_audit` trigger on `public.scarlett_signal_changes`).
//! The local storage gate is forced by the test-only `LocalObservabilityForTest`
//! marker extension, never by process environment. Signals are written only
//! through synthetic SQL against the real events table (plus direct outbox rows
//! for the foreign-key case), so the production trigger fires exactly as in
//! production. Cursor durability is proven across freshly built routers and
//! independent connection pools; ordering is asserted against known outbox
//! tuples instead of wall-clock sleeps.
//!
//! Pinned response contract for `GET /api/observability/{logs|metrics|scores|
//! feedback}?mode=delta`: exactly three top-level keys — the resource response
//! key carrying the delivered payloads verbatim, `delta` ({limit, hasMore}),
//! and `deltaCursor` ("{xact}:{cursor}"). The kind comes from the resource
//! segment, never a query parameter.
//! Numbered page responses pin the continuation contract too: their
//! `deltaCursor` carries the list snapshot's own horizon as "{xmin}:0", so a
//! delta continued from that cursor delivers only writes committed after the
//! snapshot.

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

const REQUEST_LIMIT: Duration = Duration::from_secs(30);
const INVALID_CURSOR: &str = "Invalid observability delta cursor";
const LIMIT_NO_MODE: &str = "`limit` is only allowed when `mode=delta`";

async fn request(router: &Router, method: Method, path: &str) -> Result<Response, Box<dyn Error>> {
    let request = Request::builder()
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

async fn raw_json(
    router: &Router,
    method: Method,
    path: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let response = request(router, method, path).await?;
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    Ok((status, serde_json::from_slice(&bytes)?))
}

async fn get_delta(router: &Router, resource: &str, query: &str) -> Result<Value, Box<dyn Error>> {
    let path = format!("/api/observability/{resource}?{query}");
    let response = request(router, Method::GET, &path).await?;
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
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::observability_store::install_for_test(&pool).await?;
    Ok(Fixture { _db: db, pool, url })
}

async fn router_for(fx: &Fixture) -> Result<Router, Box<dyn Error>> {
    Ok(router_with_pool(fx, fx.pool.clone()))
}

fn router_with_pool(fx: &Fixture, pool: PgPool) -> Router {
    let mut storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
    storage.pool = pool.clone();
    crate::units::test_app(storage).layer(Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    ))
}

/// Synthetic write through the real events table: the production trigger
/// emits the change row. Fixed timestamps keep ordering deterministic.
async fn insert_signal(
    pool: &PgPool,
    kind: &str,
    id: &str,
    payload: &Value,
    timestamp: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_observability_events (kind,id,payload,\"timestamp\",project_id)
         VALUES ($1,$2,$3,$4::timestamptz,$5)",
    )
    .bind(kind)
    .bind(id)
    .bind(payload)
    .bind(
        timestamp
            .parse::<chrono::DateTime<chrono::Utc>>()
            .map_err(|error| sqlx::Error::Encode(Box::new(error)))?,
    )
    .bind(crate::units::observability_store::FIXTURE_PROJECT)
    .execute(pool)
    .await?;
    Ok(())
}

async fn update_signal_payload(
    pool: &PgPool,
    kind: &str,
    id: &str,
    payload: &Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE public.scarlett_observability_events SET payload=$3 WHERE kind=$1 AND id=$2",
    )
    .bind(kind)
    .bind(id)
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

async fn update_signal_id(
    pool: &PgPool,
    kind: &str,
    from_id: &str,
    to_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE public.scarlett_observability_events SET id=$3 WHERE kind=$1 AND id=$2")
        .bind(kind)
        .bind(from_id)
        .bind(to_id)
        .execute(pool)
        .await?;
    Ok(())
}

async fn delete_signal(pool: &PgPool, kind: &str, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM public.scarlett_observability_events WHERE kind=$1 AND id=$2")
        .bind(kind)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Foreign change row: an outbox entry with no live events-table row, exactly
/// what a stale cursor or a rekey orphan looks like downstream.
async fn insert_foreign_change(pool: &PgPool, kind: &str, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.scarlett_signal_changes (kind,id) VALUES ($1,$2)")
        .bind(kind)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Latest visible change tuple for one signal key, as the response cursor
/// must reference it.
async fn signal_cursor(
    pool: &PgPool,
    kind: &str,
    id: &str,
) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT xact_id::text, cursor_id::text FROM public.scarlett_signal_changes
         WHERE kind=$1 AND id=$2 ORDER BY cursor_id DESC LIMIT 1",
    )
    .bind(kind)
    .bind(id)
    .fetch_one(pool)
    .await
}

fn assert_exact_keys(body: &Value, expected: &[&str]) {
    let object = body.as_object().expect("response body must be an object");
    let mut sorted: Vec<String> = object.keys().cloned().collect();
    sorted.sort();
    let mut want: Vec<String> = expected.iter().map(|key| (*key).to_owned()).collect();
    want.sort();
    assert_eq!(sorted, want, "response key set mismatch");
}

fn cursor_xact(cursor: &str) -> i64 {
    let (xact, _) = cursor
        .split_once(':')
        .unwrap_or_else(|| panic!("cursor {cursor} malformed"));
    xact.parse()
        .unwrap_or_else(|_| panic!("cursor xact {xact} not numeric"))
}

async fn bootstrap_cursor(router: &Router, resource: &str) -> Result<String, Box<dyn Error>> {
    let body = get_delta(router, resource, "mode=delta").await?;
    body["deltaCursor"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| format!("baseline deltaCursor missing for {resource}").into())
}

#[tokio::test]
async fn signal_delta_bootstrap_covers_all_four_resources_with_empty_page_zero_cursor_and_default_limit()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let resources: [(&str, &str); 4] = [
        ("logs", "logs"),
        ("metrics", "metrics"),
        ("scores", "scores"),
        ("feedback", "feedback"),
    ];
    for (resource, response_key) in resources {
        let body = get_delta(&router, resource, "mode=delta").await?;
        assert_exact_keys(&body, &[response_key, "delta", "deltaCursor"]);
        assert_eq!(
            body[response_key],
            json!([]),
            "{resource} bootstrap must be empty"
        );
        assert_eq!(
            body["delta"]["limit"],
            json!(10),
            "{resource}: missing limit normalizes to 10"
        );
        assert_eq!(body["delta"]["hasMore"], json!(false), "{resource}");
        let cursor = body["deltaCursor"]
            .as_str()
            .ok_or_else(|| format!("{resource}: deltaCursor missing"))?;
        let (xact, cursor_id) = cursor
            .split_once(':')
            .ok_or_else(|| format!("{resource}: cursor malformed: {cursor}"))?;
        assert!(
            xact.bytes().all(|b| b.is_ascii_digit()),
            "{resource}: xact not digits: {xact}"
        );
        assert_eq!(cursor_id, "0", "{resource}: bootstrap cursor id must be 0");
    }
    Ok(())
}

#[tokio::test]
async fn signal_delta_delivers_verification_metrics_from_the_native_writer()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "metrics").await?;
    let started = chrono::Utc::now() - chrono::TimeDelta::seconds(1);
    crate::units::observability_store::record_review_for(
        &fx.pool,
        crate::units::observability_store::FIXTURE_PROJECT,
        "local",
        "local",
        started,
        &json!({"approved": false, "findings": ["fixture-private-finding"]}),
    )
    .await?;

    let response = get_delta(&router, "metrics", &format!("mode=delta&after={baseline}")).await?;
    let rows = response["metrics"].as_array().ok_or("metrics missing")?;
    let [metric] = rows.as_slice() else {
        return Err(format!("expected one verification metric, got {}", rows.len()).into());
    };
    assert_eq!(metric["name"], "verification.duration_ms");
    assert_eq!(metric["labels"], json!({"verdict": "rejected"}));
    assert_eq!(metric["entityId"], "verified-factory");
    assert!(metric["value"].as_i64().is_some_and(|value| value >= 0));
    assert!(metric.get("findings").is_none());
    let cursor = response["deltaCursor"].as_str().ok_or("cursor missing")?;
    assert_ne!(cursor, baseline);
    let replay = get_delta(&router, "metrics", &format!("mode=delta&after={cursor}")).await?;
    assert_eq!(replay["metrics"], json!([]));
    Ok(())
}

#[tokio::test]
async fn review_verdict_matches_the_scoped_span_score_and_rolls_back_on_failure()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let review = json!({"approved":true,"findings":["private-finding"]});
    crate::units::observability_store::record_review_for(
        &fx.pool,
        crate::units::observability_store::FIXTURE_PROJECT,
        "local",
        "local",
        chrono::Utc::now(),
        &review,
    )
    .await?;
    let (status, signals) = get_json(&router, "/api/observability/scores").await?;
    assert_eq!(status, StatusCode::OK, "{signals}");
    let event = &signals["scores"][0];
    let trace = event["traceId"].as_str().ok_or("missing trace")?;
    let span = event["spanId"].as_str().ok_or("missing span")?;
    let path = format!("/api/observability/traces/{trace}/{span}/scores");
    let (status, page) = get_json(&router, &path).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["pagination"]["total"], 1);
    let score = &page["scores"][0];
    assert_eq!(
        score["id"].as_str().ok_or("missing score")?,
        event["scoreId"]
    );
    assert_eq!(score["scorerId"], "verified-factory");
    assert_eq!(score["score"].as_f64(), Some(1.0));
    assert_eq!(score["output"], json!({"approved": true}));
    assert!(!page.to_string().contains("private-finding"));

    sqlx::query(
        "ALTER TABLE scarlett_scorers ADD CONSTRAINT reject_new_scores CHECK (false) NOT VALID",
    )
    .execute(&fx.pool)
    .await?;
    let failure = crate::units::observability_store::record_review_for(
        &fx.pool,
        crate::units::observability_store::FIXTURE_PROJECT,
        "local",
        "local",
        chrono::Utc::now(),
        &review,
    )
    .await;
    assert_eq!(
        failure
            .unwrap_err()
            .as_database_error()
            .and_then(|e| e.constraint()),
        Some("reject_new_scores")
    );
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM scarlett_ai_spans), (SELECT count(*) FROM scarlett_scorers),
         (SELECT count(*) FROM scarlett_observability_events)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(counts, (1, 1, 3));
    Ok(())
}

#[tokio::test]
async fn signal_delta_delivers_payload_verbatim_and_isolates_kinds_by_resource()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;
    let payload = json!({"score":5,"traceId":"t-verbatim"});
    insert_signal(
        &fx.pool,
        "score",
        "sig-verb",
        &payload,
        "2026-01-01T10:00:00Z",
    )
    .await?;

    let scores = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    assert_exact_keys(&scores, &["scores", "delta", "deltaCursor"]);
    let items = scores["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(items.len(), 1, "exactly the one score signal delivers");
    assert_eq!(
        items[0], payload,
        "payload rides through verbatim, no injected keys"
    );

    let (xact, cursor) = signal_cursor(&fx.pool, "score", "sig-verb").await?;
    assert_eq!(
        scores["deltaCursor"].as_str(),
        Some(format!("{xact}:{cursor}").as_str()),
        "cursor points at the delivered change tuple"
    );

    // The same mutation must not leak across resources.
    let logs = get_delta(&router, "logs", &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        logs["logs"],
        json!([]),
        "score signal must not appear under logs"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_limit_one_pages_in_exact_change_order_across_fresh_routers()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;

    // Two signals in one transaction: distinct cursor_id, same xact_id.
    let mut tx = fx.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp",project_id) VALUES
            ('score','sig-a','{"score":1,"tag":"a"}','2026-01-01T10:00:00Z','00000000-0000-4000-8000-000000000001'),
            ('score','sig-b','{"score":2,"tag":"b"}','2026-01-01T11:00:00Z','00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    let page1 = get_delta(
        &router,
        "scores",
        &format!("mode=delta&after={baseline}&limit=1"),
    )
    .await?;
    assert_eq!(page1["delta"]["limit"], json!(1));
    assert_eq!(
        page1["delta"]["hasMore"],
        json!(true),
        "limit+1 lookahead must set hasMore"
    );
    let items = page1["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(items.len(), 1, "limit=1 delivers exactly one signal");
    assert_eq!(
        items[0],
        json!({"score":1,"tag":"a"}),
        "earliest cursor_id wins"
    );

    let cursor1 = page1["deltaCursor"]
        .as_str()
        .ok_or("cursor1 missing")?
        .to_owned();
    let (a_xact, a_cursor) = signal_cursor(&fx.pool, "score", "sig-a").await?;
    assert_eq!(
        cursor1,
        format!("{a_xact}:{a_cursor}"),
        "cursor points at delivered change"
    );

    // Fresh router + fresh pool: cursor durability is not same-process state.
    let router2 = router_for(&fx).await?;
    let page2 = get_delta(
        &router2,
        "scores",
        &format!("mode=delta&after={cursor1}&limit=1"),
    )
    .await?;
    assert_eq!(
        page2["delta"]["hasMore"],
        json!(false),
        "last page has no lookahead overflow"
    );
    let items2 = page2["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items2,
        &[json!({"score":2,"tag":"b"})],
        "next cursor_id continues the page"
    );
    let (b_xact, b_cursor) = signal_cursor(&fx.pool, "score", "sig-b").await?;
    assert_eq!(
        page2["deltaCursor"].as_str(),
        Some(format!("{b_xact}:{b_cursor}").as_str())
    );
    assert!(
        cursor_xact(&cursor1) <= cursor_xact(&format!("{b_xact}:{b_cursor}")),
        "xact must not regress across pages"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_same_id_updates_collapse_to_latest_change_only() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_signal(
        &fx.pool,
        "log",
        "sig-up",
        &json!({"level":"INFO","rev":1}),
        "2026-01-01T09:00:00Z",
    )
    .await?;
    let baseline = bootstrap_cursor(&router, "logs").await?;

    update_signal_payload(&fx.pool, "log", "sig-up", &json!({"level":"WARN","rev":2})).await?;
    update_signal_payload(&fx.pool, "log", "sig-up", &json!({"level":"ERROR","rev":3})).await?;

    let body = get_delta(&router, "logs", &format!("mode=delta&after={baseline}")).await?;
    let items = body["logs"].as_array().ok_or("logs missing")?;
    assert_eq!(
        items.len(),
        1,
        "one delivered change per signal key after collapse"
    );
    assert_eq!(
        items[0],
        json!({"level":"ERROR","rev":3}),
        "latest payload wins"
    );

    let (xact, cursor) = signal_cursor(&fx.pool, "log", "sig-up").await?;
    assert_eq!(
        body["deltaCursor"].as_str(),
        Some(format!("{xact}:{cursor}").as_str()),
        "cursor references the latest change tuple"
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_signal_changes WHERE kind='log' AND id='sig-up'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        count, 3,
        "trigger emitted the pre-baseline insert and both updates"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_rekey_update_delivers_new_key_and_drops_orphan_old_key()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let payload = json!({"name":"m1","score":3});
    insert_signal(
        &fx.pool,
        "metric",
        "sig-old",
        &payload,
        "2026-01-01T08:00:00Z",
    )
    .await?;
    let baseline = bootstrap_cursor(&router, "metrics").await?;

    update_signal_id(&fx.pool, "metric", "sig-old", "sig-new").await?;

    let body = get_delta(&router, "metrics", &format!("mode=delta&after={baseline}")).await?;
    let items = body["metrics"].as_array().ok_or("metrics missing")?;
    assert_eq!(
        items.len(),
        1,
        "orphaned OLD key has no live row and consumes no slot"
    );
    assert_eq!(items[0], payload, "payload follows the rekeyed row");

    // The rekey transaction emitted NEW before OLD in cursor order.
    let rekey_xact: String = sqlx::query_scalar(
        "SELECT xact_id::text FROM public.scarlett_signal_changes
         WHERE kind='metric' AND id='sig-new' ORDER BY cursor_id DESC LIMIT 1",
    )
    .fetch_one(&fx.pool)
    .await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM public.scarlett_signal_changes
         WHERE kind='metric' AND xact_id=$1::xid8 ORDER BY cursor_id",
    )
    .bind(&rekey_xact)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(
        ids,
        vec!["sig-new".to_owned(), "sig-old".to_owned()],
        "NEW emitted before OLD within the rekey transaction"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_deleted_foreign_wrong_kind_and_foreign_scope_consume_no_slots()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    // Pre-baseline signal that will be deleted after the baseline.
    insert_signal(
        &fx.pool,
        "score",
        "sig-del",
        &json!({"score":0,"tag":"del"}),
        "2026-01-01T10:00:00Z",
    )
    .await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;

    // Above baseline, in cursor order: delete change, foreign outbox row,
    // wrong-kind log row, the in-scope score row, a foreign-org score row.
    delete_signal(&fx.pool, "score", "sig-del").await?;
    insert_foreign_change(&fx.pool, "score", "sig-foreign").await?;
    insert_signal(
        &fx.pool,
        "log",
        "sig-log-noise",
        &json!({"level":"INFO","tag":"noise"}),
        "2026-01-01T11:00:00Z",
    )
    .await?;
    let real_payload = json!({"score":5,"tag":"real"});
    insert_signal(
        &fx.pool,
        "score",
        "sig-real",
        &real_payload,
        "2026-01-01T12:00:00Z",
    )
    .await?;
    insert_signal(
        &fx.pool,
        "score",
        "sig-foreign-org",
        &json!({"score":9,"tag":"foreign-org","organizationId":"other-org"}),
        "2026-01-01T13:00:00Z",
    )
    .await?;

    let limited = get_delta(
        &router,
        "scores",
        &format!("mode=delta&after={baseline}&limit=1"),
    )
    .await?;
    let items = limited["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items,
        &[real_payload.clone()],
        "dropped rows must not consume limit slots"
    );
    assert_eq!(
        limited["delta"]["hasMore"],
        json!(false),
        "no overflow beyond the survivor"
    );

    let unfiltered = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    let all = unfiltered["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        all,
        &[real_payload],
        "dead rows, foreign outbox rows and foreign scope are dropped"
    );
    let (real_xact, real_cursor) = signal_cursor(&fx.pool, "score", "sig-real").await?;
    assert_eq!(
        unfiltered["deltaCursor"].as_str(),
        Some(format!("{real_xact}:{real_cursor}").as_str()),
        "cursor points at last delivered change"
    );

    // The wrong-kind log signal surfaces under its own resource only.
    let logs = get_delta(&router, "logs", &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(logs["logs"], json!([{"level":"INFO","tag":"noise"}]));
    Ok(())
}

#[tokio::test]
async fn signal_delta_holds_uncommitted_change_until_transaction_commits()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    // Open transaction inserts sig-ta but does not commit; the baseline cursor
    // is taken while it is still open.
    let conn_a = PgPool::connect_lazy(&fx.url)?;
    let mut tx_a = conn_a.begin().await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp",project_id)
           VALUES ('score','sig-ta','{"score":1,"tag":"ta"}','2026-01-01T10:00:00Z','00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&mut *tx_a)
    .await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;

    // The events row is uncommitted: the visibility join hides it even though
    // its change tuple already passes the horizon and cursor gates.
    let held = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        held["scores"],
        json!([]),
        "uncommitted sig-ta must not leak"
    );
    assert_eq!(held["delta"]["hasMore"], json!(false));

    // Commit: the same cursor now delivers sig-ta, pinned to its exact tuple.
    tx_a.commit().await?;
    let resumed = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    let items = resumed["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items,
        &[json!({"score":1,"tag":"ta"})],
        "sig-ta visible exactly once after commit"
    );

    let (a_xact, a_cursor) = signal_cursor(&fx.pool, "score", "sig-ta").await?;
    assert_eq!(
        resumed["deltaCursor"].as_str(),
        Some(format!("{a_xact}:{a_cursor}").as_str()),
        "cursor points at sig-ta's change tuple"
    );
    assert!(
        cursor_xact(&baseline) <= cursor_xact(&format!("{a_xact}:{a_cursor}")),
        "delivered change must not sit below the baseline tuple"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_rollback_erases_signal_row_and_its_change_row() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let conn_c = PgPool::connect_lazy(&fx.url)?;
    let mut tx_c = conn_c.begin().await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp",project_id)
          VALUES ('score','sig-tc','{"score":1,"tag":"tc"}','2026-01-01T09:00:00Z','00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&mut *tx_c)
    .await?;
    // The trigger row exists inside the open transaction; count it on the
    // transaction connection so the uncommitted row is visible.
    let open_outbox: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.scarlett_signal_changes WHERE id='sig-tc'")
            .fetch_one(&mut *tx_c)
            .await?;
    assert_eq!(open_outbox, 1, "trigger fired inside the open transaction");

    let baseline = bootstrap_cursor(&router, "scores").await?;
    let held = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        held["scores"],
        json!([]),
        "uncommitted sig-tc must not leak"
    );

    tx_c.rollback().await?;

    // Rollback erases both the events row and its change row.
    let after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.scarlett_signal_changes WHERE id='sig-tc'")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(after, 0, "rolled-back change row must be gone");
    let rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.scarlett_observability_events WHERE id='sig-tc'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rows, 0);

    let resumed = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        resumed["scores"],
        json!([]),
        "rollback keeps the page empty"
    );
    assert_eq!(resumed["delta"]["hasMore"], json!(false));
    Ok(())
}

#[tokio::test]
async fn signal_delta_cursor_survives_fresh_router_and_pool_without_gaps()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;

    let mut tx1 = fx.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp",project_id)
           VALUES ('score','sig-f1','{"score":1,"tag":"f1"}','2026-01-01T10:00:00Z','00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&mut *tx1)
    .await?;
    tx1.commit().await?;
    let mut tx2 = fx.pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_observability_events (kind,id,payload,"timestamp",project_id)
           VALUES ('score','sig-f2','{"score":2,"tag":"f2"}','2026-01-01T11:00:00Z','00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(&mut *tx2)
    .await?;
    tx2.commit().await?;

    let page1 = get_delta(
        &router,
        "scores",
        &format!("mode=delta&after={baseline}&limit=1"),
    )
    .await?;
    assert_eq!(page1["scores"], json!([{"score":1,"tag":"f1"}]));
    assert_eq!(page1["delta"]["hasMore"], json!(true));
    let cursor1 = page1["deltaCursor"]
        .as_str()
        .ok_or("cursor1 missing")?
        .to_owned();

    let router2 = router_for(&fx).await?;
    let page2 = get_delta(
        &router2,
        "scores",
        &format!("mode=delta&after={cursor1}&limit=1"),
    )
    .await?;
    assert_eq!(
        page2["scores"],
        json!([{"score":2,"tag":"f2"}]),
        "second transaction continues the stream"
    );
    assert_eq!(page2["delta"]["hasMore"], json!(false));
    let cursor2 = page2["deltaCursor"].as_str().ok_or("cursor2 missing")?;
    assert!(
        cursor_xact(cursor2) > cursor_xact(&cursor1),
        "xact must advance across transactions"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_payload_matches_page_list_and_exposes_no_table_internals()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;
    let payload = json!({"score":7,"traceId":"t-page-compat","secret":"payload-secret-1"});
    insert_signal(
        &fx.pool,
        "score",
        "sig-page",
        &payload,
        "2026-01-01T14:00:00Z",
    )
    .await?;

    let body = get_delta(&router, "scores", &format!("mode=delta&after={baseline}")).await?;
    assert_exact_keys(&body, &["scores", "delta", "deltaCursor"]);
    let items = body["scores"].as_array().ok_or("scores missing")?;
    assert_eq!(
        items,
        &[payload.clone()],
        "delta item is the stored payload verbatim"
    );
    for internal in ["xact_id", "cursor_id", "xact", "cursor"] {
        assert!(
            items[0].get(internal).is_none(),
            "change-table internals leaked: {internal}"
        );
    }

    // Page compatibility: the scores page list carries the identical payload.
    let (status, page) = get_json(&router, "/api/observability/scores?perPage=100").await?;
    assert_eq!(status, StatusCode::OK);
    assert_exact_keys(&page, &["scores", "pagination", "deltaCursor"]);
    let page_cursor = page["deltaCursor"]
        .as_str()
        .ok_or("page deltaCursor missing")?;
    assert!(
        page_cursor.ends_with(":0"),
        "page cursor must pin the snapshot horizon: {page_cursor}"
    );
    let scores = page["scores"].as_array().ok_or("scores missing")?;
    assert!(
        scores.contains(&payload),
        "page list must carry the same payload object as the delta item"
    );
    Ok(())
}

#[tokio::test]
async fn signal_delta_rejects_pagination_conflicts_bad_limits_malformed_cursors_and_bad_resources()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let rejections: [(&str, &str, &str); 4] = [
        ("page=1", "page", "`page` is not allowed when `mode=delta`"),
        (
            "perPage=5",
            "perPage",
            "`perPage` is not allowed when `mode=delta`",
        ),
        (
            "field=startedAt",
            "field",
            "`field` is not allowed when `mode=delta`",
        ),
        (
            "direction=DESC",
            "direction",
            "`direction` is not allowed when `mode=delta`",
        ),
    ];
    for (query, field, message) in rejections {
        let response = request(
            &router,
            Method::GET,
            &format!("/api/observability/scores?mode=delta&{query}"),
        )
        .await?;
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

    let limit_cases = [
        ("limit=1.5", "Invalid input: expected int, received number"),
        ("limit=0", "Too small: expected number to be >=1"),
        ("limit=101", "Too big: expected number to be <=100"),
        ("limit=abc", "Invalid input: expected number, received NaN"),
    ];
    for (query, message) in limit_cases {
        let response = request(
            &router,
            Method::GET,
            &format!("/api/observability/scores?mode=delta&{query}"),
        )
        .await?;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{query}: {}",
            String::from_utf8_lossy(&bytes)
        );
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["issues"][0]["field"], json!("limit"), "{query}");
        assert_eq!(body["issues"][0]["message"], json!(message), "{query}");
    }

    let malformed = ["abc", "1:2:3", ":5", "1:", "9223372036854775808:0"];
    for cursor in malformed {
        let response = request(
            &router,
            Method::GET,
            &format!("/api/observability/scores?mode=delta&after={cursor}"),
        )
        .await?;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        assert_eq!(status, StatusCode::BAD_REQUEST, "after={cursor}");
        let body: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(body["error"], json!(INVALID_CURSOR), "after={cursor}");
    }

    let response = request(&router, Method::GET, "/api/observability/bogus?mode=delta").await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // limit without mode=delta is rejected before the delta path runs.
    let response = request(&router, Method::GET, "/api/observability/scores?limit=5").await?;
    let status = response.status();
    let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["error"], json!("Invalid query parameters"));
    assert_eq!(body["issues"][0]["field"], json!("limit"));
    assert_eq!(body["issues"][0]["message"], json!(LIMIT_NO_MODE));

    // Success boundaries: bigint ceiling cursor yields an empty page;
    // mode=page falls through to the normal list body.
    let boundary = get_delta(&router, "scores", "mode=delta&after=9223372036854775807:0").await?;
    assert_eq!(boundary["scores"], json!([]));
    assert_eq!(boundary["delta"]["hasMore"], json!(false));
    let page_mode = get_delta(&router, "scores", "mode=page").await?;
    assert_exact_keys(&page_mode, &["scores", "pagination", "deltaCursor"]);
    let (status, by_span) = get_json(&router, "/api/observability/traces/t/s/scores").await?;
    assert_eq!(status, StatusCode::OK);
    assert_exact_keys(&by_span, &["scores", "pagination"]);
    Ok(())
}

#[tokio::test]
async fn signal_delta_is_get_head_only_with_pg_delta_polling_advertised()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "scores").await?;
    insert_signal(
        &fx.pool,
        "score",
        "sig-method",
        &json!({"score":3,"tag":"method"}),
        "2026-01-01T15:00:00Z",
    )
    .await?;
    let query = "mode=delta&after=";
    let path = format!("/api/observability/scores?{query}{baseline}");

    let (status, body) = raw_json(&router, Method::POST, &path).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Invalid request body");
    assert_eq!(body["issues"][0]["field"], "root");

    let get_response = request(&router, Method::GET, &path).await?;
    let head_response = request(&router, Method::HEAD, &path).await?;
    assert_eq!(head_response.status(), get_response.status());
    assert_eq!(
        head_response.headers()[header::CONTENT_TYPE],
        get_response.headers()[header::CONTENT_TYPE]
    );
    let get_body = response_json(get_response, StatusCode::OK).await?;
    assert_eq!(get_body["scores"], json!([{"score":3,"tag":"method"}]));
    let head_bytes = timeout(
        REQUEST_LIMIT,
        to_bytes(head_response.into_body(), 64 * 1024),
    )
    .await??;
    assert!(head_bytes.is_empty());

    let (status, caps) = get_json(&router, "/api/observability/capabilities").await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        caps["capabilities"]["deltaPolling"],
        json!(true),
        "the local PostgreSQL store supports trace query delta"
    );
    Ok(())
}

#[tokio::test]
async fn local_observability_lists_records_and_advertises_feedback_and_query_support()
-> Result<(), Box<dyn Error>> {
    // Given a local PostgreSQL store with records in both signal families.
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let metric = json!({"name":"duration","value":12});
    let feedback = json!({"feedbackType":"rating","value":4});
    for (kind, payload) in [("metric", &metric), ("feedback", &feedback)] {
        insert_signal(
            &fx.pool,
            kind,
            "analytics-fixture",
            payload,
            "2026-01-01T15:00:00Z",
        )
        .await?;
    }

    // When clients discover capabilities and read each signal collection.
    let (status, caps) = get_json(&router, "/api/observability/capabilities").await?;
    let (metric_status, metrics) = get_json(&router, "/api/observability/metrics").await?;
    let (feedback_status, reviews) = get_json(&router, "/api/observability/feedback").await?;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(caps["observabilityStorageType"], "pg");
    assert_eq!(caps["capabilities"]["logs"], true);
    assert_eq!(caps["capabilities"]["metrics"], true);
    for flag in [
        "feedback",
        "feedbackReplacement",
        "threadQuery",
        "threadQueryRows",
        "spanAggregate",
    ] {
        assert_eq!(caps["capabilities"][flag], true, "{flag}");
    }
    assert_eq!(metric_status, StatusCode::OK);
    assert_eq!(metrics["metrics"], json!([metric]));
    assert_eq!(feedback_status, StatusCode::OK);
    assert_eq!(
        reviews["feedback"],
        json!([{
            "feedbackType":"rating",
            "value":4,
            "timestamp":"2026-01-01T15:00:00.000Z",
            "reviewStatus":"needs-review"
        }])
    );
    Ok(())
}

#[tokio::test]
async fn feedback_delta_normalizes_review_status_and_timestamp_without_changing_other_payload_fields()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = bootstrap_cursor(&router, "feedback").await?;
    let records = [
        (
            "fb-legacy",
            json!({"feedbackType":"rating","reviewStatus":"archived","value":7,"timestamp":"1999-01-01T00:00:00Z"}),
            json!({"feedbackType":"rating","reviewStatus":"needs-review","value":7}),
        ),
        (
            "fb-null",
            json!({"feedbackType":"comment","reviewStatus":null,"comment":"retain"}),
            json!({"feedbackType":"comment","reviewStatus":"needs-review","comment":"retain"}),
        ),
        (
            "fb-missing",
            json!({"feedbackType":"rating","value":8,"extra":"preserve"}),
            json!({"feedbackType":"rating","reviewStatus":"needs-review","value":8,"extra":"preserve"}),
        ),
        (
            "fb-reviewed",
            json!({"feedbackType":"rating","reviewStatus":"reviewed","value":9}),
            json!({"feedbackType":"rating","reviewStatus":"reviewed","value":9}),
        ),
    ];
    for (id, payload, _) in &records {
        insert_signal(
            &fx.pool,
            "feedback",
            id,
            payload,
            "2026-01-01T15:00:00.123456Z",
        )
        .await?;
    }

    let delta = get_delta(&router, "feedback", &format!("mode=delta&after={baseline}")).await?;
    let expected: Vec<Value> = records
        .iter()
        .map(|(_, _, payload)| {
            let mut expected = payload.clone();
            expected["timestamp"] = json!("2026-01-01T15:00:00.123Z");
            expected
        })
        .collect();
    assert_eq!(delta["feedback"], json!(expected));
    Ok(())
}

#[path = "factory-observability-signal-delta-tests-aggregate.rs"]
mod aggregate;
#[path = "factory-observability-signal-delta-tests-aggregate-validation.rs"]
mod aggregate_validation;
#[path = "factory-observability-signal-delta-tests-detail.rs"]
mod detail;
#[path = "factory-observability-signal-delta-tests-discovery.rs"]
mod discovery;
#[path = "factory-observability-signal-delta-tests-handoff.rs"]
mod handoff;
#[path = "factory-observability-signal-delta-tests-log-levels.rs"]
mod log_levels;
