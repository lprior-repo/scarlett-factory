use std::collections::BTreeSet;

use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::factory_feed_events::bump_board_version;
use super::factory_metrics_storage::SplitWindow;
use super::factory_work_item_split_migration::{Error, LEGACY_TABLE_SQL, reconcile_legacy_card};

const PAGE_SIZE: i64 = 200;
const LATEST_ID_SQL: &str = "SELECT id::text FROM work_items ORDER BY id DESC LIMIT 1";
const STATE_DDL: &str = "CREATE TABLE IF NOT EXISTS factory_work_item_split_state (
    id text PRIMARY KEY, legacy_updated_at timestamptz, legacy_id text,
    completed_at timestamptz NOT NULL)";
const RECORD_SQL: &str = "INSERT INTO factory_work_item_split_state
    (id, legacy_updated_at, legacy_id, completed_at)
    SELECT version.id, l.updated_at, l.id::text, now()
    FROM (VALUES ('work_item_split_v2'), ('work_item_split')) AS version(id)
    LEFT JOIN LATERAL (SELECT id, updated_at FROM work_items
        ORDER BY updated_at DESC, id DESC LIMIT 1) l ON true
    ON CONFLICT (id) DO UPDATE SET legacy_updated_at = excluded.legacy_updated_at,
        legacy_id = excluded.legacy_id, completed_at = excluded.completed_at
    WHERE (factory_work_item_split_state.legacy_updated_at, factory_work_item_split_state.legacy_id)
        IS DISTINCT FROM (excluded.legacy_updated_at, excluded.legacy_id)";
const PAGE_SQL: &str = "SELECT l.id::text, l.org_id, l.factory_project_id FROM work_items l
    LEFT JOIN factory_board_items b ON b.id = l.id
    LEFT JOIN factory_board_item_tombstones t ON t.id = l.id
    LEFT JOIN factory_work_items w ON w.id = CASE
        WHEN b.work_item_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
        THEN b.work_item_id::uuid END
    WHERE ($1::text IS NULL OR l.id > $1::text::uuid)
      AND ($2::text IS NULL OR l.id <= $2::text::uuid)
      AND NOT (
        (t.id IS NOT NULL AND b.id IS NULL AND t.org_id = l.org_id
            AND t.factory_project_id = l.factory_project_id)
        OR (t.id IS NULL AND b.id IS NOT NULL AND w.id IS NOT NULL
            AND jsonb_typeof(b.stages) = 'array'
            AND b.org_id = l.org_id AND b.factory_project_id = l.factory_project_id
            AND w.org_id = l.org_id AND w.factory_project_id = l.factory_project_id))
    ORDER BY l.id LIMIT $3";

type Candidate = (String, String, String);

pub(crate) async fn complete_legacy_split(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<usize, Error> {
    let Some(through) = begin_split_window(pool, window).await? else {
        return Ok(0);
    };
    let mut copied = 0;
    let mut after = None;
    while let Some(batch) = split_batch(pool, after.as_deref(), &through).await? {
        copied += batch.written;
        after = Some(batch.last_id);
    }
    window.set(false);
    Ok(copied)
}

async fn begin_split_window(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<Option<String>, sqlx::Error> {
    let mut tx = split_transaction(pool).await?;
    let exists: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        tx.commit().await?;
        window.set(false);
        return Ok(None);
    }
    lock_legacy(&mut tx).await?;
    sqlx::query(STATE_DDL).execute(&mut *tx).await?;
    let through = if candidates(&mut tx, None, None, 1).await?.is_empty() {
        sqlx::query(RECORD_SQL).execute(&mut *tx).await?;
        None
    } else {
        sqlx::query("DELETE FROM factory_work_item_split_state WHERE id IN ('work_item_split_v2', 'work_item_split')")
            .execute(&mut *tx)
            .await?;
        Some(
            sqlx::query_scalar(LATEST_ID_SQL)
                .fetch_one(&mut *tx)
                .await?,
        )
    };
    tx.commit().await?;
    window.set(through.is_some());
    Ok(through)
}

async fn split_transaction(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '60s'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn lock_legacy(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("LOCK TABLE work_items IN EXCLUSIVE MODE")
        .execute(conn)
        .await?;
    Ok(())
}

async fn candidates(
    conn: &mut PgConnection,
    after: Option<&str>,
    through: Option<&str>,
    limit: i64,
) -> Result<Vec<Candidate>, sqlx::Error> {
    sqlx::query_as(PAGE_SQL)
        .bind(after)
        .bind(through)
        .bind(limit)
        .fetch_all(conn)
        .await
}

struct Batch {
    last_id: String,
    written: usize,
}

async fn split_batch(
    pool: &PgPool,
    after: Option<&str>,
    through: &str,
) -> Result<Option<Batch>, Error> {
    let mut tx = split_transaction(pool).await?;
    lock_legacy(&mut tx).await?;
    let page = candidates(&mut tx, after, Some(through), PAGE_SIZE).await?;
    let Some((last_id, _, _)) = page.last() else {
        if !candidates(&mut tx, None, None, 1).await?.is_empty() {
            return Err(Error::LegacyChanged);
        }
        sqlx::query(RECORD_SQL).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(None);
    };
    let last_id = last_id.clone();
    let mut projects = BTreeSet::new();
    let mut written = 0;
    for (id, org, project) in page {
        if reconcile_legacy_card(&mut tx, &id, &org, &project).await? {
            written += 1;
            projects.insert((org, project));
        }
    }
    for (org, project) in projects {
        bump_board_version(&mut *tx, &org, &project).await?;
    }
    tx.commit().await?;
    Ok(Some(Batch { last_id, written }))
}

#[cfg(test)]
#[path = "factory-work-item-split-tests.rs"]
mod tests;
