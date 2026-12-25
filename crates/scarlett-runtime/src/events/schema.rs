use sqlx::PgPool;

const SCHEMA_SQL: &str = concat!(
    include_str!("schema.sql"),
    include_str!("../pg/workflow_store.sql")
);
const SCHEMA_LOCK: i64 = 7_214_013_211;

const BACKFILL_SQL: &str = "SELECT COALESCE(sum(scarlett.stage_moves(id::text, org_id, factory_project_id, \
work_item_id, board, stage_history)), 0)::bigint FROM public.factory_board_items";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Installed {
    Created { backfilled: i64 },
    AlreadyPresent,
}

pub async fn ensure_schema(pool: &PgPool) -> Result<Installed, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK)
        .execute(&mut *tx)
        .await?;
    let present: bool = sqlx::query_scalar("SELECT to_regclass('scarlett.event') IS NOT NULL")
        .fetch_one(&mut *tx)
        .await?;
    sqlx::raw_sql(SCHEMA_SQL).execute(&mut *tx).await?;
    let installed = if present {
        Installed::AlreadyPresent
    } else {
        let backfilled: i64 = sqlx::query_scalar(BACKFILL_SQL).fetch_one(&mut *tx).await?;
        Installed::Created { backfilled }
    };
    tx.commit().await?;
    Ok(installed)
}

pub async fn backfill_stage_moves(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(BACKFILL_SQL).fetch_one(pool).await
}
