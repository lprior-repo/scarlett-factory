//! Native whole-table legacy work-item split backfill (split-migration.js backfillLegacyCards,
//! recordWorkItemSplitComplete) and its marker table (work-item-schema.js:342-358).
//!
//! The original copies in `(org, project, created_at, id)` order on a full pass, and once a
//! finished pass recorded a watermark, only rows after it in `(updated_at, id)` order
//! (base.js:926-973). Each project's board version is bumped once per written page, and the newest
//! legacy row read before the pass began is recorded at millisecond precision, like the original.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::watch;

use super::factory_board_reads::split_requires_original;
use super::factory_feed_events::bump_board_version;
use super::factory_intake_registry::registry;
use super::factory_metrics_storage::{
    SplitBootState, SplitWindow, Watermark, latest_legacy_watermark, read_split_boot_state,
};
use super::factory_work_item_split_migration::migrate_legacy_row;
use super::factory_work_item_terminal::{Boards, open_pass_terminal};

const PAGE_SIZE: i64 = 200;

const STATE_DDL: &str = "CREATE TABLE IF NOT EXISTS factory_work_item_split_state (\
    id text PRIMARY KEY, \
    legacy_updated_at timestamptz, \
    legacy_id text, \
    completed_at timestamptz NOT NULL)";
/// The legacy rows a pass reads and where its next page starts (base.js:926-973). With no
/// watermark a pass walks every row in `(org, project, created_at, id)` order; with one it walks
/// only rows strictly after it in `(updated_at, id)` order, so rows a finished pass read are never
/// revisited.
enum Walk {
    Full(Option<FullKey>),
    Since(UpdatedKey),
}

struct FullKey {
    org: String,
    project: String,
    created_at: String,
    id: String,
}

struct UpdatedKey {
    updated_at: String,
    id: String,
}

fn page_key(row: &Value, key: &str) -> Result<String, sqlx::Error> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| sqlx::Error::Protocol("legacy work item row without its page keys".into()))
}

impl Walk {
    fn of(watermark: Option<Watermark>) -> Self {
        match watermark {
            None => Self::Full(None),
            Some(watermark) => Self::Since(UpdatedKey {
                updated_at: watermark.updated_at,
                id: watermark.id,
            }),
        }
    }

    /// Reads the page after the current position, or the first page of a full walk.
    async fn page(&self, pool: &PgPool, size: i64) -> Result<Vec<Value>, sqlx::Error> {
        match self {
            Self::Full(None) => {
                sqlx::query_scalar(FIRST_PAGE_SQL)
                    .bind(size)
                    .fetch_all(pool)
                    .await
            }
            Self::Full(Some(key)) => {
                sqlx::query_scalar(NEXT_PAGE_SQL)
                    .bind(&key.org)
                    .bind(&key.project)
                    .bind(&key.created_at)
                    .bind(&key.id)
                    .bind(size)
                    .fetch_all(pool)
                    .await
            }
            Self::Since(key) => {
                sqlx::query_scalar(UPDATED_PAGE_SQL)
                    .bind(&key.updated_at)
                    .bind(&key.id)
                    .bind(size)
                    .fetch_all(pool)
                    .await
            }
        }
    }

    /// Moves the position to the last row of a page.
    fn advance(&mut self, row: &Value) -> Result<(), sqlx::Error> {
        match self {
            Self::Full(key) => {
                *key = Some(FullKey {
                    org: page_key(row, "org_id")?,
                    project: page_key(row, "factory_project_id")?,
                    created_at: page_key(row, "created_at")?,
                    id: page_key(row, "id")?,
                });
            }
            Self::Since(key) => {
                *key = UpdatedKey {
                    updated_at: page_key(row, "updated_at")?,
                    id: page_key(row, "id")?,
                };
            }
        }
        Ok(())
    }
}

const FIRST_PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    ORDER BY w.org_id, w.factory_project_id, w.created_at, w.id::text LIMIT $1";
const NEXT_PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE (w.org_id, w.factory_project_id, w.created_at, w.id::text) \
    > ($1::text, $2::text, $3::timestamptz, $4::text) \
    ORDER BY w.org_id, w.factory_project_id, w.created_at, w.id::text LIMIT $5";
const UPDATED_PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE (w.updated_at, w.id::text) > ($1::timestamptz, $2::text) \
    ORDER BY w.updated_at, w.id::text LIMIT $3";
const RECORD_SQL: &str = "INSERT INTO factory_work_item_split_state \
    (id, legacy_updated_at, legacy_id, completed_at) \
    VALUES ('work_item_split', date_trunc('milliseconds', $1::timestamptz), $2, now()) \
    ON CONFLICT (id) DO UPDATE SET legacy_updated_at = excluded.legacy_updated_at, \
    legacy_id = excluded.legacy_id, completed_at = excluded.completed_at \
    RETURNING legacy_updated_at::text";

/// Decides the split window once at boot from the original's init rule (base.js:905-955).
pub(crate) async fn begin_split_window(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    window.set(read_split_boot_state(&mut connection, split_requires_original()).await?);
    Ok(())
}

/// Copies every legacy card still pending, then records the watermark read before the pass.
/// A no-op once the marker names the newest legacy row.
pub(crate) async fn backfill_legacy_cards(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<usize, sqlx::Error> {
    sqlx::query(STATE_DDL).execute(pool).await?;
    if !window.pending() {
        return Ok(0);
    }
    let mut connection = pool.acquire().await?;
    let newest = latest_legacy_watermark(&mut connection).await?;
    drop(connection);
    let Some(watermark) = newest else {
        window.set(SplitBootState::default());
        return Ok(0);
    };
    let mut copied = 0;
    let mut walk = Walk::of(window.since());
    loop {
        let page = walk.page(pool, PAGE_SIZE).await?;
        let Some(last) = page.last() else {
            break;
        };
        walk.advance(last)?;
        let full_page = page.len() as i64 == PAGE_SIZE;
        let mut written = BTreeSet::new();
        for row in &page {
            let (Some(org), Some(project)) = (
                row.get("org_id").and_then(Value::as_str),
                row.get("factory_project_id").and_then(Value::as_str),
            ) else {
                continue;
            };
            if migrate_legacy_row(pool, window, row).await? {
                copied += 1;
                written.insert((org.to_owned(), project.to_owned()));
            }
        }
        for (org, project) in &written {
            bump_board_version(pool, org, project).await?;
        }
        if !full_page {
            break;
        }
    }
    let updated_at: String = sqlx::query_scalar(RECORD_SQL)
        .bind(&watermark.updated_at)
        .bind(&watermark.id)
        .fetch_one(pool)
        .await?;
    window.set(SplitBootState {
        pending: false,
        since: Some(Watermark {
            id: watermark.id,
            updated_at,
            epoch_ms: watermark.epoch_ms,
        }),
    });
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
    sqlx::query(STATE_DDL).execute(pool).await?;
    if !window.pending() {
        return Ok(0);
    }
    let mut projects: BTreeMap<(String, String), Option<Boards>> = BTreeMap::new();
    let mut copied = 0;
    let mut walk = Walk::of(window.since());
    loop {
        let page = walk.page(pool, OPEN_PAGE_SIZE).await?;
        let Some(last) = page.last() else {
            break;
        };
        walk.advance(last)?;
        let full_page = page.len() as i64 == OPEN_PAGE_SIZE;
        let mut written = BTreeSet::new();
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
            if migrate_legacy_row(pool, window, row).await? {
                copied += 1;
                written.insert(key);
            }
        }
        for (org, project) in &written {
            bump_board_version(pool, org, project).await?;
        }
        if !full_page {
            break;
        }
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
    use super::super::factory_metrics_storage::{SplitBootState, SplitWindow};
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
        window.set(SplitBootState {
            pending: true,
            since: None,
        });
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
