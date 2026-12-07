//! Native whole-table legacy work-item split backfill (split-migration.js backfillLegacyCards,
//! recordWorkItemSplitComplete) and its marker table (work-item-schema.js:342-358).
//!
//! The original copies in `(org, project, created_at, id)` order, bumps each project's board
//! version once per written page, and records the newest legacy row read before the pass began.
//! The native pass rescans from the start: already-split rows are no-ops in `copy_legacy_row`, so
//! the result matches a resumed pass without the `since` cursor.

use std::collections::BTreeSet;

use serde_json::Value;
use sqlx::PgPool;

use super::factory_feed_events::bump_board_version;
use super::factory_metrics_storage::legacy_split_pending;
use super::factory_work_item_split_migration::copy_legacy_row;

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

/// Copies every legacy card still pending, then records the watermark read before the pass.
/// A no-op once the marker names the newest legacy row.
pub(crate) async fn backfill_legacy_cards(pool: &PgPool) -> Result<usize, sqlx::Error> {
    sqlx::query(STATE_DDL).execute(pool).await?;
    let mut connection = pool.acquire().await?;
    if !legacy_split_pending(&mut connection).await? {
        return Ok(0);
    }
    let Some((watermark_at, watermark_id)): Option<(String, String)> =
        sqlx::query_as(LATEST_LEGACY_SQL)
            .fetch_optional(&mut *connection)
            .await?
    else {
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
            if copy_legacy_row(pool, org, row).await? {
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
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::super::factory_work_item_split_migration::plan_card;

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
}
