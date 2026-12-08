//! Native whole-table legacy work-item split backfill (split-migration.js backfillLegacyCards,
//! recordWorkItemSplitComplete) and its marker table (work-item-schema.js:342-358).
//!
//! The original copies in `(org, project, created_at, id)` order, bumps each project's board
//! version once per written page, and records the newest legacy row read before the pass began.
//! The native pass rescans from the start: already-split rows are no-ops in `copy_legacy_row`, so
//! the result matches a resumed pass without the `since` cursor.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::watch;

use super::factory_feed_events::bump_board_version;
use super::factory_intake_registry::registry;
use super::factory_metrics_storage::{LEGACY_TABLE_SQL, SplitWindow, legacy_split_pending};
use super::factory_work_item_split_migration::copy_legacy_row;
use super::factory_work_item_terminal::{Boards, open_pass_terminal};

const PAGE_SIZE: i64 = 200;

const STATE_DDL: &str = "CREATE TABLE IF NOT EXISTS factory_work_item_split_state (\
    id text PRIMARY KEY, \
    legacy_updated_at timestamptz, \
    legacy_id text, \
    completed_at timestamptz NOT NULL)";
const LATEST_LEGACY_SQL: &str = "SELECT updated_at::text, id::text FROM work_items \
    ORDER BY updated_at DESC, id DESC LIMIT 1";
const PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    ORDER BY w.org_id, w.factory_project_id, w.created_at, w.id::text LIMIT $1 OFFSET $2";
const RECORD_SQL: &str = "INSERT INTO factory_work_item_split_state \
    (id, legacy_updated_at, legacy_id, completed_at) \
    VALUES ('work_item_split', $1::timestamptz, $2, now()) \
    ON CONFLICT (id) DO UPDATE SET legacy_updated_at = excluded.legacy_updated_at, \
    legacy_id = excluded.legacy_id, completed_at = excluded.completed_at";

/// Decides the split window once at boot from the original's init rule (base.js:905-955). The
/// marker table exists only alongside the legacy collection (legacy-collections.js:8-13).
pub(crate) async fn begin_split_window(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    let legacy_exists: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if legacy_exists {
        sqlx::query(STATE_DDL).execute(&mut *connection).await?;
    }
    window.set(legacy_split_pending(&mut connection).await?);
    Ok(())
}

/// Copies every legacy card still pending, then records the watermark read before the pass.
/// A no-op once the marker names the newest legacy row.
pub(crate) async fn backfill_legacy_cards(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<usize, sqlx::Error> {
    if !window.pending() {
        return Ok(0);
    }
    let mut connection = pool.acquire().await?;
    let Some((watermark_at, watermark_id)): Option<(String, String)> =
        sqlx::query_as(LATEST_LEGACY_SQL)
            .fetch_optional(&mut *connection)
            .await?
    else {
        window.set(false);
        return Ok(0);
    };
    drop(connection);
    let mut copied = 0;
    let mut written = BTreeSet::new();
    let mut offset = 0;
    loop {
        let page: Vec<Value> = sqlx::query_scalar(PAGE_SQL)
            .bind(PAGE_SIZE)
            .bind(offset)
            .fetch_all(pool)
            .await?;
        for row in &page {
            let (Some(org), Some(project)) = (
                row.get("org_id").and_then(Value::as_str),
                row.get("factory_project_id").and_then(Value::as_str),
            ) else {
                continue;
            };
            if copy_legacy_row(pool, window, row).await? {
                copied += 1;
                written.insert((org.to_owned(), project.to_owned()));
            }
        }
        if (page.len() as i64) < PAGE_SIZE {
            break;
        }
        offset += PAGE_SIZE;
    }
    for (org, project) in &written {
        bump_board_version(pool, org, project).await?;
    }
    sqlx::query(RECORD_SQL)
        .bind(watermark_at)
        .bind(watermark_id)
        .execute(pool)
        .await?;
    window.set(false);
    Ok(copied)
}

/// split-backfill.js `backfillUntilDone`: runs the full backfill until a pass completes, waiting
/// after each failure (5s, doubling, capped at 300s). Runs after the server listens, like factory.js:760-764.
/// Returns as soon as `stop` is set, dropping any pass in flight, like the original's abort signal.
pub(crate) async fn run_split_backfill(
    pool: &PgPool,
    window: &SplitWindow,
    mut stop: watch::Receiver<bool>,
) {
    let mut delay = std::time::Duration::from_secs(5);
    loop {
        let attempt = tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return,
            result = backfill_legacy_cards(pool, window) => result,
        };
        match attempt {
            Ok(copied) => {
                eprintln!("work item split backfill copied {copied} legacy card(s)");
                return;
            }
            Err(error) => {
                eprintln!(
                    "[factory] work item split backfill failed: {error}; retrying in {}s",
                    delay.as_secs()
                );
                tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    () = tokio::time::sleep(delay) => {}
                }
                delay = (delay * 2).min(std::time::Duration::from_secs(300));
            }
        }
    }
}

const OPEN_PAGE_SIZE: i64 = 500;
const PROJECT_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_projects \
    WHERE org_id = $1 AND id::text = $2)";

/// factory.js:656-675 `migrateOpenLegacyCards`, run before the server listens: copies every
/// legacy card its project board does not mark terminal (base.js:952-963). Terminal cards wait
/// for the full backfill. Writes no marker, so the full backfill still runs after it.
pub(crate) async fn migrate_open_legacy_cards(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<usize, sqlx::Error> {
    if !window.pending() {
        return Ok(0);
    }
    let mut projects: BTreeMap<(String, String), Option<Boards>> = BTreeMap::new();
    let mut copied = 0;
    let mut written = BTreeSet::new();
    let mut offset = 0;
    loop {
        let page: Vec<Value> = sqlx::query_scalar(PAGE_SQL)
            .bind(OPEN_PAGE_SIZE)
            .bind(offset)
            .fetch_all(pool)
            .await?;
        for row in &page {
            let (Some(org), Some(project)) = (
                row.get("org_id").and_then(Value::as_str),
                row.get("factory_project_id").and_then(Value::as_str),
            ) else {
                continue;
            };
            let key = (org.to_owned(), project.to_owned());
            if !projects.contains_key(&key) {
                let boards = load_project_boards(pool, org, project).await?;
                projects.insert(key.clone(), boards);
            }
            let board = row.get("board").and_then(Value::as_str);
            let stages: Vec<String> = row
                .get("stages")
                .and_then(|stages| serde_json::from_value(stages.clone()).ok())
                .unwrap_or_default();
            let terminal =
                open_pass_terminal(projects.get(&key).and_then(Option::as_ref), board, &stages);
            if terminal {
                continue;
            }
            if copy_legacy_row(pool, window, row).await? {
                copied += 1;
                written.insert(key);
            }
        }
        if (page.len() as i64) < OPEN_PAGE_SIZE {
            break;
        }
        offset += OPEN_PAGE_SIZE;
    }
    for (org, project) in &written {
        bump_board_version(pool, org, project).await?;
    }
    Ok(copied)
}

/// factory.js:656-662: a project the store does not list has no boards, and so does one whose
/// registry fails to load, which the original's `isTerminal` catches and treats as not terminal.
async fn load_project_boards(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Option<Boards>, sqlx::Error> {
    let listed: bool = sqlx::query_scalar(PROJECT_EXISTS_SQL)
        .bind(org)
        .bind(project)
        .fetch_one(pool)
        .await?;
    if !listed {
        return Ok(None);
    }
    Ok(registry(pool, org, project).await.ok().map(|boards| {
        boards
            .into_iter()
            .map(|board| (board.arrival.id, board.arrival.phase_kinds))
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::super::factory_metrics_storage::SplitWindow;
    use super::super::factory_work_item_split_migration::plan_card;
    use super::{run_split_backfill, watch};

    #[test]
    fn already_split_card_is_not_copied_again() {
        assert_eq!(plan_card(true, Some(1), false), None);
    }

    #[test]
    fn source_owned_by_another_card_is_skipped() {
        assert_eq!(plan_card(false, Some(1), true), None);
    }

    #[test]
    fn malformed_legacy_row_is_skipped() {
        assert_eq!(plan_card::<u8>(false, None, false), None);
    }

    #[test]
    fn pending_card_is_planned_for_insert() {
        assert_eq!(plan_card(false, Some(7), false), Some(7));
    }

    #[tokio::test]
    async fn stopped_backfill_returns_while_a_pass_is_in_flight() -> Result<(), sqlx::Error> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://scarlett@127.0.0.1:1/none")?;
        let window = SplitWindow::default();
        window.set(true);
        let (stop, stop_rx) = watch::channel(false);
        let backfill =
            tokio::spawn(async move { run_split_backfill(&pool, &window, stop_rx).await });
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        stop.send_replace(true);
        let finished = tokio::time::timeout(std::time::Duration::from_secs(2), backfill).await;
        assert!(finished.is_ok_and(|joined| joined.is_ok()));
        Ok(())
    }
}
