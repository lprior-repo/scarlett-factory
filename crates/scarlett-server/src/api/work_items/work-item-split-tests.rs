use std::sync::Arc;
use std::time::Duration;

use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tower::ServiceExt;

use super::*;
use crate::units::{self, agent_controller::test_support::storage_at};

const PROJECT: &str = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
const CONFLICT: &str = "35000000-0000-4000-8000-000000000203";
const LAST: &str = "35000000-0000-4000-8000-000000000204";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn fixture() -> TestResult<(ReplayDb, units::ProjectReads)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    db.apply(include_str!("work-item-split-fixture.sql"))
        .await?;
    Ok((db, storage))
}

async fn complete(storage: &units::ProjectReads) -> TestResult<Result<usize, Error>> {
    Ok(tokio::time::timeout(
        Duration::from_secs(20),
        complete_older_split(&storage.pool, &storage.split_window),
    )
    .await?)
}

#[derive(Debug, PartialEq, sqlx::FromRow)]
struct State {
    ids: Vec<String>,
    work_items: i64,
    sources: i64,
    markers: Vec<String>,
    version: Option<String>,
}

async fn state(pool: &PgPool) -> Result<State, sqlx::Error> {
    sqlx::query_as("SELECT ARRAY(SELECT id::text FROM factory_board_items ORDER BY id) AS ids,
        (SELECT count(*) FROM factory_work_items) AS work_items,
        (SELECT count(*) FROM factory_work_item_sources) AS sources,
        ARRAY(SELECT id FROM factory_work_item_split_state ORDER BY id) AS markers,
        (SELECT version FROM factory_board_versions WHERE org_id = 'local' AND factory_project_id = $1) AS version")
        .bind(PROJECT).fetch_one(pool).await
}

#[tokio::test]
async fn terminal_split_resumes_after_a_later_batch_conflict_before_mounted_queue() -> TestResult {
    let (db, storage) = fixture().await?;
    let result = complete(&storage).await?;
    assert!(matches!(result, Err(Error::SourceConflict { id, .. }) if id == CONFLICT));
    assert!(storage.split_window.pending());
    let partial = state(&storage.pool).await?;
    let first_page: Vec<_> = std::iter::once(1)
        .chain(3..=202)
        .map(|n| format!("35000000-0000-4000-8000-{n:012}"))
        .collect();
    assert_eq!(partial.ids, first_page);
    assert_eq!(partial.work_items, 201);
    assert_eq!(partial.sources, 1);
    assert!(partial.markers.is_empty());
    assert!(partial.version.is_some());

    let resumed = storage_at(&db.url());
    db.apply(
        "UPDATE work_items SET external_source = NULL
        WHERE id = '35000000-0000-4000-8000-000000000203'",
    )
    .await?;
    let units::run_queue::Read::Found(unmigrated) =
        units::run_queue::read(&resumed.pool, "local", PROJECT, None).await?
    else {
        return Err("expected the queue before the split completes".into());
    };
    assert_queue(&unmigrated);
    assert_eq!(complete(&resumed).await??, 2);
    assert!(!resumed.split_window.pending());
    let finished = state(&resumed.pool).await?;
    assert_eq!(
        finished.ids,
        [first_page, vec![CONFLICT.into(), LAST.into()]].concat()
    );
    assert_eq!(finished.work_items, 203);
    assert_eq!(finished.sources, 2);
    assert_eq!(finished.markers, ["work_item_split", "work_item_split_v2"]);
    assert_ne!(finished.version, partial.version);
    assert_eq!(complete(&resumed).await??, 0);

    let (_stop, stop_rx) = watch::channel(false);
    let mut mounted = resumed.clone();
    mounted.dispatch_enabled = false;
    let dispatch = units::DispatchRuntime::new(mounted.pool.clone(), stop_rx);
    let router = units::router(
        mounted,
        Arc::default(),
        Arc::new(Notify::new()),
        units::Original::Disabled,
        dispatch,
    );
    for _ in 0..2 {
        let response = router
            .clone()
            .oneshot(
                Request::builder()
                    .extension(crate::connection_metadata::loopback())
                    .uri(format!("/web/factory/projects/{PROJECT}/run-queue"))
                    .header("origin", "http://localhost")
                    .header("host", "localhost")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(response.status(), StatusCode::OK);
        let payload: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
        assert_queue(&payload);
    }
    assert_eq!(state(&resumed.pool).await?, finished);
    drop(router);
    drop(resumed);
    drop(storage);
    db.stop().await?;
    Ok(())
}

fn assert_queue(payload: &Value) {
    assert_eq!(payload["queuedCount"], 4);
    assert_eq!(
        payload["queuedByLane"],
        json!({"automated":4,"interactive":0})
    );
    let queued = payload["queued"].as_array().expect("queued decisions");
    let output: Vec<_> = queued
        .iter()
        .map(|row| (&row["decisionId"], &row["workItem"]))
        .collect();
    assert_eq!(
        output,
        [
            (
                &json!("37000000-0000-4000-8000-000000000001"),
                &json!({"id":"35000000-0000-4000-8000-000000000001","board":"work","phase":"planning","key":"#91","title":"Current title"})
            ),
            (&json!("37000000-0000-4000-8000-000000000002"), &Value::Null),
            (
                &json!("37000000-0000-4000-8000-000000000203"),
                &json!({"id":CONFLICT,"board":"work","phase":"done","key":null,"title":"Legacy 203"})
            ),
            (
                &json!("37000000-0000-4000-8000-000000000204"),
                &json!({"id":LAST,"board":"work","phase":"done","key":"example/repo#42","title":"Legacy 204"})
            ),
        ]
    );
}

#[tokio::test]
async fn final_reconciliation_rejects_new_rows_behind_the_cursor() -> TestResult {
    let (db, storage) = fixture().await?;
    db.apply("UPDATE work_items SET external_source = NULL WHERE id = '35000000-0000-4000-8000-000000000203'").await?;
    let pool = &storage.pool;
    let through = begin_split_window(pool, &storage.split_window)
        .await?
        .ok_or("expected a pending split")?;
    let first = split_batch(pool, None, &through)
        .await?
        .ok_or("first batch")?;
    assert_eq!(first.written, 200);
    assert!(state(pool).await?.markers.is_empty());
    let rest = split_batch(pool, Some(&first.last_id), &through)
        .await?
        .ok_or("remaining batch")?;
    assert_eq!(rest.written, 2);
    assert!(state(pool).await?.markers.is_empty());

    db.apply(
        "INSERT INTO work_items SELECT '35000000-0000-4000-8000-000000000000'::uuid,
            org_id, factory_project_id, board, 'Inserted behind cursor', NULL, stages,
            stage_history, sessions, created_by, revision, created_at, updated_at
        FROM work_items WHERE id = '35000000-0000-4000-8000-000000000204'",
    )
    .await?;
    assert!(matches!(
        split_batch(pool, Some(&rest.last_id), &through).await,
        Err(Error::OlderChanged)
    ));
    assert!(state(pool).await?.markers.is_empty());
    assert_eq!(complete(&storage).await??, 1);
    assert_eq!(state(pool).await?.work_items, 204);
    drop(storage);
    db.stop().await?;
    Ok(())
}
#[tokio::test]
async fn malformed_source_and_broken_normalized_link_do_not_certify() -> TestResult {
    let (db, storage) = fixture().await?;
    db.apply("UPDATE factory_work_items SET org_id = 'foreign'")
        .await?;
    let result = complete(&storage).await?;
    assert!(
        matches!(result, Err(Error::InvalidDisposition { id, .. }) if id == "35000000-0000-4000-8000-000000000001")
    );
    assert!(state(&storage.pool).await?.markers.is_empty());

    db.apply(
        "UPDATE factory_work_items SET org_id = 'local';
        UPDATE work_items SET external_source = '{\"type\":\"issue\",\"integrationId\":\"github\"}'
        WHERE id = '35000000-0000-4000-8000-000000000003'",
    )
    .await?;
    let result = complete(&storage).await?;
    assert!(
        matches!(result, Err(Error::MalformedSource { id, .. }) if id == "35000000-0000-4000-8000-000000000003")
    );
    let rejected = state(&storage.pool).await?;
    assert_eq!(rejected.ids, ["35000000-0000-4000-8000-000000000001"]);
    assert_eq!(rejected.sources, 1);
    assert!(rejected.markers.is_empty());
    drop(storage);
    db.stop().await?;
    Ok(())
}
