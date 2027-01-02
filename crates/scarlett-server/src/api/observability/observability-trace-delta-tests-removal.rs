//! Removal-relevance and horizon-fixtures for the mounted delta poll: stale
//! deletions of older roots, relevant removals exposing survivors, and the
//! XID-inversion pair held by an intermediate transaction. Fixtures and the
//! route harness live in the parent module; this child only pins removal
//! semantics that the stale-removal survivor fence must preserve.

use std::error::Error;

use axum::http::{Method, StatusCode};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::*;
use crate::units::observability_store::FIXTURE_PROJECT;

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
    sqlx::query(
        r#"UPDATE scarlett_ai_spans
           SET "input"=$1, "output"=$2, "error"=$3,
               "inputPreview"=NULL, "outputPreview"=NULL, "errorPreview"=NULL
           WHERE "traceId"='TP' AND "spanId"='p1'"#,
    )
    .bind(json!("legacy input"))
    .bind(json!("legacy output"))
    .bind(json!({"message":"legacy error"}))
    .execute(&fx.pool)
    .await?;

    sqlx::query(
        r#"UPDATE scarlett_ai_spans
           SET "inputPreview"=$1, "outputPreview"=$2, "errorPreview"=$3
           WHERE "traceId"='TP2' AND "spanId"='p2'"#,
    )
    .bind("  retained input  ")
    .bind("retained output")
    .bind("retained error")
    .execute(&fx.pool)
    .await?;
    let query = format!("mode=delta&after={baseline}");

    let full_response = request(&router, Method::GET, &format!("{TRACES}?{query}")).await?;
    let full = response_json(full_response, StatusCode::OK).await?;
    let full_spans = full["spans"].as_array().ok_or("full spans missing")?;
    assert_eq!(full_spans.len(), 2);
    let full_span = full_spans
        .iter()
        .find(|span| span["traceId"] == json!("TP2"))
        .ok_or("TP2 full delta span missing")?;
    assert_eq!(full_span["output"]["secret"], json!("full-output-2"));
    assert_eq!(full_span["metadata"]["k"], json!(2));
    assert_eq!(full_span["tags"], json!(["verification-2"]));
    assert_eq!(full_span["error"]["message"], json!("boom-2"));
    assert_eq!(full_span["status"], json!("error"));

    let light_response = request(&router, Method::GET, &format!("{TRACES_LIGHT}?{query}")).await?;
    let light = response_json(light_response, StatusCode::OK).await?;
    let light_spans = light["spans"].as_array().ok_or("light spans missing")?;
    assert_eq!(light_spans.len(), 2);
    let light_span = light_spans
        .iter()
        .find(|span| span["traceId"] == json!("TP2"))
        .ok_or("TP2 light delta span missing")?;
    assert_eq!(light_span["metadata"]["k"], json!(2));
    assert_eq!(light_span["error"]["message"], json!("boom-2"));
    assert_eq!(light_span["status"], json!("error"));
    assert_eq!(light_span["inputPreview"], json!("retained input"));
    assert_eq!(light_span["outputPreview"], json!("retained output"));
    let older_light_span = light_spans
        .iter()
        .find(|span| span["traceId"] == json!("TP"))
        .ok_or("TP legacy light delta span missing")?;
    assert_eq!(older_light_span["inputPreview"], json!("legacy input"));
    assert_eq!(older_light_span["outputPreview"], json!("legacy output"));
    assert_eq!(older_light_span["errorPreview"], json!("legacy error"));
    for key in [
        "input",
        "output",
        "attributes",
        "tags",
        "links",
        "requestContext",
    ] {
        assert!(
            older_light_span.get(key).is_none(),
            "light projection must drop {key}"
        );
    }
    assert_eq!(light_span["errorPreview"], json!("retained error"));
    for key in [
        "input",
        "output",
        "attributes",
        "tags",
        "links",
        "requestContext",
    ] {
        assert!(
            light_span.get(key).is_none(),
            "light projection must drop {key}"
        );
    }

    let (full_page_status, full_page) = get_json(&router, &format!("{TRACES}?perPage=10")).await?;
    assert_eq!(full_page_status, StatusCode::OK);
    let full_page_span = full_page["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|span| span["traceId"] == json!("TP2")))
        .ok_or("TP2 full page span missing")?;
    assert_eq!(full_page_span["metadata"]["k"], json!(2));
    assert_eq!(full_page_span["error"]["message"], json!("boom-2"));
    assert_eq!(full_page_span["status"], json!("error"));

    let (light_page_status, light_page) =
        get_json(&router, &format!("{TRACES_LIGHT}?perPage=10")).await?;
    assert_eq!(light_page_status, StatusCode::OK);
    let light_page_span = light_page["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|span| span["traceId"] == json!("TP2")))
        .ok_or("TP2 light page span missing")?;
    assert_eq!(light_page_span["metadata"]["k"], json!(2));
    assert_eq!(light_page_span["error"]["message"], json!("boom-2"));
    assert_eq!(light_page_span["status"], json!("error"));
    assert_eq!(light_page_span["inputPreview"], json!("retained input"));
    assert_eq!(light_page_span["outputPreview"], json!("retained output"));
    assert_eq!(light_page_span["errorPreview"], json!("retained error"));

    let older_light_span = light_page["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|span| span["traceId"] == json!("TP")))
        .ok_or("TP legacy light page span missing")?;
    assert_eq!(older_light_span["inputPreview"], json!("legacy input"));
    assert_eq!(older_light_span["outputPreview"], json!("legacy output"));
    assert_eq!(older_light_span["errorPreview"], json!("legacy error"));
    for key in [
        "input",
        "output",
        "attributes",
        "tags",
        "links",
        "requestContext",
    ] {
        assert!(
            light_page_span.get(key).is_none(),
            "light page projection must drop {key}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn review_writer_root_appears_in_delta_poll() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    crate::units::observability_store::record_review_for(
        &fx.pool,
        FIXTURE_PROJECT,
        "local",
        "local",
        chrono::Utc::now(),
        &json!({"approved": true}),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    crate::units::observability_store::record_review_for(
        &fx.pool,
        FIXTURE_PROJECT,
        "local",
        "local",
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
async fn delta_selects_roots_within_the_organization_before_user_scope()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let baseline = get_delta(&router, "mode=delta").await?;
    let after = baseline["deltaCursor"].as_str().ok_or("cursor missing")?;
    for trace_id in ["wrong-org", "wrong-user", "local"] {
        insert_root(&fx.pool, trace_id, "old", "2026-01-01 10:00:10", None).await?;
    }
    sqlx::query(r#"INSERT INTO public.scarlett_ai_spans
        ("traceId", "spanId", name, "spanType", "isEvent", "startedAt", "createdAt", "organizationId", "userId", project_id)
        VALUES ('wrong-org','new','Other org','agent_run',false,now(),now(),'peer','local',$1),
               ('wrong-user','new','Other user','agent_run',false,now(),now(),'local','peer',$1)"#)
        .bind(FIXTURE_PROJECT)
        .execute(&fx.pool).await?;
    let result = get_delta(&router, &format!("mode=delta&after={after}&limit=10")).await?;
    let spans = result["spans"].as_array().ok_or("spans missing")?;
    let mut traces: Vec<_> = spans.iter().filter_map(|span| span["traceId"].as_str()).collect();
    traces.sort_unstable();
    assert_eq!(traces, ["local", "wrong-org"]);
    assert_eq!(result["delta"]["hasMore"], false);
    Ok(())
}

#[tokio::test]
async fn backfill_is_ordered_and_idempotent_on_an_existing_schema() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = &storage.pool;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    for (trace, started) in [
        ("later", "2026-01-02 00:00:00"),
        ("earlier", "2026-01-01 00:00:00"),
    ] {
        sqlx::query(
            r#"INSERT INTO scarlett_ai_spans
               ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
             VALUES ($1,'root','Delta fixture','agent_run',false,$2::text::timestamp,$2::text::timestamp,$2::text::timestamp,NULL,$3)"#,
        )
        .bind(trace)
        .bind(started)
        .bind(FIXTURE_PROJECT)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ('earlier','child','Delta child','tool_call',false,
              '2026-01-01 00:00:01'::timestamp,'2026-01-01 00:00:01'::timestamp,
              '2026-01-01 00:00:01'::timestamp,'root','00000000-0000-4000-8000-000000000001')"#,
    )
    .execute(pool)
    .await?;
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

/// Numbered roots page through both projections; only the post-page write may
/// cross into delta, and the continuation past it must yield an empty list.
#[tokio::test]
async fn numbered_full_and_light_pages_hand_off_to_delta_with_empty_tail()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_root(
        &fx.pool,
        "P01",
        "p1",
        "2026-01-01 09:00:00",
        Some("2026-01-01 09:00:05"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "P02",
        "p2",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "P03",
        "p3",
        "2026-01-01 11:00:00",
        Some("2026-01-01 11:00:05"),
    )
    .await?;

    let (full_status, full_body) = get_json(&router, &format!("{TRACES}?perPage=2")).await?;
    assert_eq!(full_status, StatusCode::OK);
    assert_eq!(full_body["pagination"]["total"], json!(3));
    assert_eq!(full_body["spans"].as_array().map(Vec::len), Some(2));
    assert_eq!(full_body["pagination"]["hasMore"], json!(true));
    let page_cursor = full_body["deltaCursor"]
        .as_str()
        .ok_or("page cursor missing")?;
    assert!(
        page_cursor.ends_with(":0"),
        "page pins the snapshot horizon as cursor: {page_cursor}"
    );

    let (_light_status, light_body) =
        get_json(&router, &format!("{TRACES_LIGHT}?perPage=2")).await?;
    let light_cursor = light_body["deltaCursor"]
        .as_str()
        .ok_or("light cursor missing")?;

    insert_root_rich(
        &fx.pool,
        "P04",
        "p4",
        "2026-01-01 12:00:00",
        "page-handoff",
        4,
        "handoff",
        "page-boom",
    )
    .await?;

    let full_delta = get_delta(&router, &format!("mode=delta&after={page_cursor}")).await?;
    let spans = full_delta["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(
        spans.len(),
        1,
        "only the post-page write crosses the handoff"
    );
    assert_eq!(spans[0]["traceId"], json!("P04"));
    assert_eq!(spans[0]["output"]["secret"], json!("page-handoff"));
    assert_eq!(full_delta["delta"]["hasMore"], json!(false));
    let (p4_xact, p4_cursor) = outbox_cursor(&fx.pool, "P04").await?;
    assert_eq!(
        full_delta["deltaCursor"].as_str(),
        Some(format!("{p4_xact}:{p4_cursor}").as_str())
    );

    let tail = get_delta(&router, &format!("mode=delta&after={p4_xact}:{p4_cursor}")).await?;
    assert_eq!(tail["spans"], json!([]), "empty tail after the last write");
    assert_eq!(tail["delta"]["hasMore"], json!(false));

    let light_delta = response_json(
        request(
            &router,
            Method::GET,
            &format!("{TRACES}/light?mode=delta&after={light_cursor}"),
        )
        .await?,
        StatusCode::OK,
    )
    .await?;
    let light_spans = light_delta["spans"]
        .as_array()
        .ok_or("light spans missing")?;
    assert_eq!(
        light_spans.len(),
        1,
        "light route hands off from its own cursor"
    );
    assert_eq!(light_spans[0]["traceId"], json!("P04"));
    assert!(
        light_spans[0].get("output").is_none(),
        "light drops payload"
    );
    Ok(())
}

/// A opens first and reserves the bootstrap horizon; B commits an older root
/// with a later xid; M opens last and stays open as the poll horizon. The
/// pair lands with full payload while M is held, then M alone follows.
#[tokio::test]
async fn low_xact_horizon_delivers_pair_with_payload_while_intermediate_tx_held()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let conn_a = PgPool::connect_lazy(&fx.url)?;
    let mut tx_a = conn_a.begin().await?;
    let a_xact: String = sqlx::query_scalar("SELECT txid_current()::text")
        .fetch_one(&mut *tx_a)
        .await?;

    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?;
    assert_eq!(
        baseline,
        &format!("{a_xact}:0"),
        "A's low xact is reserved as the bootstrap horizon"
    );

    // M reserves an intermediate XID and remains the horizon after A commits.
    let conn_m = PgPool::connect_lazy(&fx.url)?;
    let mut tx_m = conn_m.begin().await?;
    sqlx::query(
        r#"INSERT INTO scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId",project_id)
           VALUES ('TX-M','m-held','Delta fixture','agent_run',false,'2026-01-01 10:00:00'::timestamp,'2026-01-01 10:00:05'::timestamp,'2026-01-01 10:00:00'::timestamp,NULL,$1)"#,
    )
    .bind(FIXTURE_PROJECT)
    .execute(&mut *tx_m)
    .await?;

    // B has a later XID than M, but writes the first root of A's trace.
    insert_root_rich(
        &fx.pool,
        "TX-A",
        "b-old",
        "2026-01-01 09:00:00",
        "pair-older",
        20,
        "tag-old",
        "boom-old",
    )
    .await?;
    let (b_xact, _) = outbox_cursor(&fx.pool, "TX-A").await?;
    let b_xact = b_xact.parse::<u64>()?;
    assert!(cursor_xact(baseline) < b_xact);

    // A writes the canonical root with its earlier XID and a later cursor id.
    insert_root_rich_tx(
        &mut tx_a,
        "TX-A",
        "a-new",
        "2026-01-02 12:00:00",
        "pair-newest",
        10,
        "tag-new",
        "boom-new",
    )
    .await?;
    tx_a.commit().await?;

    let resumed = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = resumed["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(
        spans.len(),
        1,
        "only A's canonical root is delivered while M is held"
    );
    assert_eq!(spans[0]["traceId"], json!("TX-A"));
    assert_eq!(spans[0]["spanId"], json!("a-new"));
    assert_eq!(spans[0]["output"]["secret"], json!("pair-newest"));
    let (delivered_xact, delivered_id): (String, String) = sqlx::query_as(
        "SELECT xact_id::text, cursor_id::text FROM scarlett_span_changes WHERE trace_id='TX-A' AND span_id='a-new'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(delivered_xact, a_xact);
    assert_eq!(
        resumed["deltaCursor"],
        json!(format!("{delivered_xact}:{delivered_id}"))
    );

    tx_m.commit().await?;
    let after_pair = get_delta(
        &router,
        &format!(
            "mode=delta&after={}",
            resumed["deltaCursor"].as_str().ok_or("cursor missing")?
        ),
    )
    .await?;
    let tail = after_pair["spans"].as_array().ok_or("tail spans missing")?;
    assert_eq!(tail.len(), 1, "M lands exactly once after closing");
    assert_eq!(tail[0]["traceId"], json!("TX-M"));
    let tail_cursor = after_pair["deltaCursor"]
        .as_str()
        .ok_or("tail cursor missing")?;
    assert!(
        cursor_xact(tail_cursor) < b_xact,
        "B's older root never replays despite still being ahead of the cursor"
    );
    Ok(())
}

/// Deleting the newest root exposes the surviving older root deterministically;
/// deleting the last root yields no item at all. The outbox keeps the removal
/// markers, the response never carries tombstones.
#[tokio::test]
async fn root_deletion_exposes_survivor_and_last_root_yields_no_item() -> Result<(), Box<dyn Error>>
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    insert_root(
        &fx.pool,
        "TDEL",
        "del-old",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:00:05"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    insert_root(
        &fx.pool,
        "TDEL",
        "del-new",
        "2026-01-01 11:00:00",
        Some("2026-01-01 11:00:05"),
    )
    .await?;
    let replaced = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = replaced["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "latest root wins before deletion");
    assert_eq!(spans[0]["spanId"], json!("del-new"));
    let replaced_cursor = replaced["deltaCursor"]
        .as_str()
        .ok_or("cursor missing")?
        .to_owned();

    sqlx::query(r#"DELETE FROM scarlett_ai_spans WHERE "traceId"='TDEL' AND "spanId"='del-new'"#)
        .execute(&fx.pool)
        .await?;
    let survivor = get_delta(&router, &format!("mode=delta&after={replaced_cursor}")).await?;
    let survivor_spans = survivor["spans"]
        .as_array()
        .ok_or("survivor spans missing")?;
    assert_eq!(
        survivor_spans.len(),
        1,
        "surviving older root is exposed by the replacement deletion"
    );
    assert_eq!(survivor_spans[0]["spanId"], json!("del-old"));
    assert_eq!(survivor_spans[0]["traceId"], json!("TDEL"));
    let survivor_cursor = survivor["deltaCursor"]
        .as_str()
        .ok_or("cursor missing")?
        .to_owned();
    let after_survivor = get_delta(&router, &format!("mode=delta&after={survivor_cursor}")).await?;
    assert_eq!(after_survivor["spans"], json!([]));
    assert_eq!(after_survivor["delta"]["hasMore"], json!(false));

    sqlx::query(r#"DELETE FROM scarlett_ai_spans WHERE "traceId"='TDEL'"#)
        .execute(&fx.pool)
        .await?;
    let gone = get_delta(&router, &format!("mode=delta&after={survivor_cursor}")).await?;
    assert_eq!(
        gone["spans"],
        json!([]),
        "last root deletion yields no item"
    );
    assert_eq!(gone["delta"]["hasMore"], json!(false));

    let markers = sqlx::query_scalar::<_, bool>(
        "SELECT removed FROM scarlett_span_changes WHERE trace_id='TDEL' ORDER BY cursor_id",
    )
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(
        markers,
        vec![false, false, true, true],
        "outbox keeps removal markers"
    );
    Ok(())
}

/// An out-of-scope row sitting between two in-scope rows must never consume a
/// delivery slot nor fabricate hasMore: scope runs after the winner ranking
/// and before the bounded LIMIT+1 page is cut.
#[tokio::test]
async fn stale_cross_scope_root_never_consumes_a_delta_slot() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?;

    insert_root(&fx.pool, "TSC-1", "s1", "2026-01-01 10:00:00", None).await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
             ("traceId","spanId",name,"spanType","isEvent","startedAt","endedAt","createdAt","parentSpanId","organizationId",project_id)
           VALUES ('XSCOPE','x1','Foreign org','agent_run',false,'2026-01-01 10:30:00'::timestamp,'2026-01-01 10:30:05'::timestamp,'2026-01-01 10:30:00'::timestamp,NULL,'peer',$1)"#,
    )
    .bind(FIXTURE_PROJECT)
    .execute(&fx.pool)
    .await?;
    insert_root(&fx.pool, "TSC-2", "s2", "2026-01-01 11:00:00", None).await?;

    let first = get_delta(&router, &format!("mode=delta&after={baseline}&limit=1")).await?;
    let spans = first["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "in-scope row takes the slot");
    assert_eq!(spans[0]["traceId"], json!("TSC-1"));
    assert_eq!(
        first["delta"]["hasMore"],
        json!(true),
        "post-filter lookahead still exists"
    );
    let cursor1 = first["deltaCursor"].as_str().ok_or("cursor missing")?;

    let second = get_delta(&router, &format!("mode=delta&after={cursor1}&limit=1")).await?;
    let spans2 = second["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans2.len(), 1);
    assert_eq!(spans2[0]["traceId"], json!("TSC-2"));
    assert_eq!(second["delta"]["hasMore"], json!(false));
    assert!(
        !spans
            .iter()
            .chain(spans2.iter())
            .any(|s| s["traceId"] == json!("XSCOPE")),
        "stale cross-scope row never surfaces"
    );
    Ok(())
}

/// Sol P1 regression: a stale deletion of an older root must neither leak the
/// newer root's above-horizon payload under the deletion cursor nor suppress
/// it forever once the horizon advances. The winner lands at its own write
/// tuple, exactly once.
#[tokio::test]
async fn stale_irrelevant_removal_never_replays_or_suppresses_the_newer_root()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(
        &fx.pool,
        "TSOL",
        "sol-old",
        "2026-01-01 09:00:00",
        Some("2026-01-01 09:30:00"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "TSOL",
        "sol-new",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:30:00"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    // A reserves the lowest open XID; M holds an intermediate horizon.
    let conn_a = PgPool::connect_lazy(&fx.url)?;
    let mut tx_a = conn_a.begin().await?;
    let _: String = sqlx::query_scalar("SELECT txid_current()::text")
        .fetch_one(&mut *tx_a)
        .await?;
    let conn_m = PgPool::connect_lazy(&fx.url)?;
    let mut tx_m = conn_m.begin().await?;
    let _: String = sqlx::query_scalar("SELECT txid_current()::text")
        .fetch_one(&mut *tx_m)
        .await?;

    // B updates the winning root above the held horizon; A then deletes the
    // older root below the horizon with the greatest cursor_id.
    sqlx::query(
        r#"UPDATE scarlett_ai_spans SET "endedAt" = '2026-01-01 11:00:00'::timestamp
            WHERE "traceId" = 'TSOL' AND "spanId" = 'sol-new'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"DELETE FROM scarlett_ai_spans WHERE "traceId" = 'TSOL' AND "spanId" = 'sol-old'"#,
    )
    .execute(&mut *tx_a)
    .await?;
    tx_a.commit().await?;

    let held = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        held["spans"],
        json!([]),
        "B's above-horizon update must not leak under A's deletion cursor"
    );
    assert_eq!(held["delta"]["hasMore"], json!(false));

    tx_m.commit().await?;
    let delivered = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = delivered["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(
        spans.len(),
        1,
        "the irrelevant removal must not consume the winner"
    );
    assert_eq!(spans[0]["spanId"], json!("sol-new"));
    assert_eq!(spans[0]["traceId"], json!("TSOL"));
    let (b_xact, b_cursor) = outbox_cursor(&fx.pool, "TSOL").await?;
    assert_eq!(
        delivered["deltaCursor"].as_str(),
        Some(format!("{b_xact}:{b_cursor}").as_str()),
        "cursor pins B's own write tuple, not A's deletion tuple"
    );

    let tail = get_delta(
        &router,
        &format!(
            "mode=delta&after={}",
            delivered["deltaCursor"].as_str().ok_or("cursor missing")?
        ),
    )
    .await?;
    assert_eq!(tail["spans"], json!([]), "no replay after the winner lands");
    Ok(())
}

/// A relevant removal (the removed key carried the newest marker) exposes the
/// surviving root only once both its own write and the removal sit below the
/// horizon, and the effective tuple is the larger of the two markers.
#[tokio::test]
async fn relevant_removal_exposes_survivor_only_after_both_markers_clear_the_horizon()
-> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(
        &fx.pool,
        "TREL",
        "rel-old",
        "2026-01-01 09:00:00",
        Some("2026-01-01 09:30:00"),
    )
    .await?;
    insert_root(
        &fx.pool,
        "TREL",
        "rel-new",
        "2026-01-01 10:00:00",
        Some("2026-01-01 10:30:00"),
    )
    .await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    let conn_m = PgPool::connect_lazy(&fx.url)?;
    let mut tx_m = conn_m.begin().await?;
    let _: String = sqlx::query_scalar("SELECT txid_current()::text")
        .fetch_one(&mut *tx_m)
        .await?;

    // The older root becomes the winner by taking the newest marker, then is
    // deleted; both markers sit above the held horizon.
    sqlx::query(
        r#"UPDATE scarlett_ai_spans SET "endedAt" = '2026-01-01 11:00:00'::timestamp
            WHERE "traceId" = 'TREL' AND "spanId" = 'rel-old'"#,
    )
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"DELETE FROM scarlett_ai_spans WHERE "traceId" = 'TREL' AND "spanId" = 'rel-old'"#,
    )
    .execute(&fx.pool)
    .await?;

    let held = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    assert_eq!(
        held["spans"],
        json!([]),
        "survivor stays hidden while the removal tuple is above the horizon"
    );

    tx_m.commit().await?;
    let delivered = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = delivered["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "the relevant removal exposes the survivor");
    assert_eq!(spans[0]["spanId"], json!("rel-new"));
    assert_eq!(spans[0]["traceId"], json!("TREL"));
    let (del_xact, del_cursor) = outbox_cursor(&fx.pool, "TREL").await?;
    assert_eq!(
        delivered["deltaCursor"].as_str(),
        Some(format!("{del_xact}:{del_cursor}").as_str()),
        "effective cursor is the removal tuple, the larger of the two markers"
    );

    let tail = get_delta(
        &router,
        &format!(
            "mode=delta&after={}",
            delivered["deltaCursor"].as_str().ok_or("cursor missing")?
        ),
    )
    .await?;
    assert_eq!(
        tail["spans"],
        json!([]),
        "the survivor is delivered exactly once"
    );
    Ok(())
}

/// Consecutive irrelevant removals of older roots must never replay the
/// winner: its own marker tuple stays pinned and the page cursor never
/// regresses.
#[tokio::test]
async fn consecutive_irrelevant_removals_never_replay_the_winner() -> Result<(), Box<dyn Error>> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    insert_root(&fx.pool, "TSEQ", "seq-old-1", "2026-01-01 08:00:00", None).await?;
    insert_root(&fx.pool, "TSEQ", "seq-old-2", "2026-01-01 08:30:00", None).await?;
    let bootstrap = get_delta(&router, "mode=delta").await?;
    let baseline = bootstrap["deltaCursor"]
        .as_str()
        .ok_or("baseline missing")?
        .to_owned();

    insert_root(&fx.pool, "TSEQ", "seq-new", "2026-01-01 09:00:00", None).await?;
    let first = get_delta(&router, &format!("mode=delta&after={baseline}")).await?;
    let spans = first["spans"].as_array().ok_or("spans missing")?;
    assert_eq!(spans.len(), 1, "only the winning root lands");
    assert_eq!(spans[0]["spanId"], json!("seq-new"));
    let cursor1 = first["deltaCursor"]
        .as_str()
        .ok_or("cursor1 missing")?
        .to_owned();

    sqlx::query(
        r#"DELETE FROM scarlett_ai_spans WHERE "traceId" = 'TSEQ' AND "spanId" = 'seq-old-1'"#,
    )
    .execute(&fx.pool)
    .await?;
    let after_first_del = get_delta(&router, &format!("mode=delta&after={cursor1}")).await?;
    assert_eq!(
        after_first_del["spans"],
        json!([]),
        "an irrelevant deletion cannot replay the winner"
    );

    sqlx::query(
        r#"DELETE FROM scarlett_ai_spans WHERE "traceId" = 'TSEQ' AND "spanId" = 'seq-old-2'"#,
    )
    .execute(&fx.pool)
    .await?;
    let after_second_del = get_delta(&router, &format!("mode=delta&after={cursor1}")).await?;
    assert_eq!(
        after_second_del["spans"],
        json!([]),
        "consecutive irrelevant deletions stay silent"
    );
    Ok(())
}
