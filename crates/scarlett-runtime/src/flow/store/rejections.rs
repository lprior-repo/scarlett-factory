use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

pub const MAX_PER_RUN: i64 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    UnknownKey,
    Malformed,
    Stale,
}

impl Reason {
    fn label(self) -> &'static str {
        match self {
            Self::UnknownKey => "unknown_key",
            Self::Malformed => "malformed",
            Self::Stale => "stale",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejection {
    pub key: String,
    pub reason: Reason,
}

pub(crate) struct Listed {
    pub rows: Vec<(String, String)>,
    pub dropped: i64,
}

pub(crate) async fn record_in(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    execution: i32,
    rejected: &[Rejection],
) -> Result<(), sqlx::Error> {
    if rejected.is_empty() {
        return Ok(());
    }
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.rejection WHERE run_id = $1")
        .bind(run)
        .fetch_one(&mut **tx)
        .await?;
    let room = usize::try_from((MAX_PER_RUN - held).max(0))
        .map_err(|_| sqlx::Error::Protocol("rejection room overflow".into()))?;
    let (kept, dropped) = rejected.split_at(room.min(rejected.len()));
    if !kept.is_empty() {
        let keys: Vec<&str> = kept.iter().map(|item| item.key.as_str()).collect();
        let reasons: Vec<&str> = kept.iter().map(|item| item.reason.label()).collect();
        sqlx::query(
            "INSERT INTO flow.rejection (run_id, execution, dedupe_key, reason)
             SELECT $1, $2, k, r FROM unnest($3::text[], $4::text[]) AS v(k, r)
             ON CONFLICT DO NOTHING",
        )
        .bind(run)
        .bind(execution)
        .bind(&keys)
        .bind(&reasons)
        .execute(&mut **tx)
        .await?;
    }
    if !dropped.is_empty() {
        let count = i64::try_from(dropped.len())
            .map_err(|_| sqlx::Error::Protocol("rejection overflow".into()))?;
        sqlx::query(
            "INSERT INTO flow.rejection_overflow (run_id, dropped) VALUES ($1, $2)
             ON CONFLICT (run_id) DO UPDATE SET dropped = flow.rejection_overflow.dropped + $2",
        )
        .bind(run)
        .bind(count)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

pub(crate) async fn list(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
) -> Result<Listed, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT dedupe_key, reason FROM flow.rejection
         WHERE run_id = $1 ORDER BY created_at, dedupe_key LIMIT $2",
    )
    .bind(run)
    .bind(MAX_PER_RUN)
    .fetch_all(&mut **tx)
    .await?;
    let dropped: i64 = sqlx::query_scalar(
        "SELECT COALESCE((SELECT dropped FROM flow.rejection_overflow WHERE run_id = $1), 0)",
    )
    .bind(run)
    .fetch_one(&mut **tx)
    .await?;
    let rows = rows
        .iter()
        .map(|row| Ok((row.try_get("dedupe_key")?, row.try_get("reason")?)))
        .collect::<Result<_, sqlx::Error>>()?;
    Ok(Listed { rows, dropped })
}
