use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

const MAX_LISTED: i64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    UnknownKey,
    Malformed,
}

impl Reason {
    fn label(self) -> &'static str {
        match self {
            Self::UnknownKey => "unknown_key",
            Self::Malformed => "malformed",
        }
    }
}

pub async fn record(
    pool: &PgPool,
    run: Uuid,
    execution: i32,
    key: &str,
    reason: Reason,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO flow.rejection (run_id, execution, dedupe_key, reason)
         VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
    )
    .bind(run)
    .bind(execution)
    .bind(key)
    .bind(reason.label())
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT dedupe_key, reason FROM flow.rejection
         WHERE run_id = $1 ORDER BY created_at, dedupe_key LIMIT $2",
    )
    .bind(run)
    .bind(MAX_LISTED)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter()
        .map(|row| Ok((row.try_get("dedupe_key")?, row.try_get("reason")?)))
        .collect()
}
