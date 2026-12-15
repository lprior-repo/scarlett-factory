use crate::FailureClass;
use chrono::{DateTime, Utc};
use sqlx::PgPool;

#[derive(Debug, thiserror::Error)]
pub enum EventError {
    #[error("time {0} ms is outside the range a timestamp can hold")]
    InvalidTime(i64),
    #[error("a failure class can only be recorded on a run that ended in error")]
    FailureWithoutError,
    #[error("usage must not be negative")]
    NegativeUsage,
    #[error("event store write failed: {0}")]
    Store(#[from] sqlx::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run<'a> {
    pub run_id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub role: &'a str,
    pub attempt: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Complete,
    Error,
    Interrupted,
}

impl RunOutcome {
    pub fn code(self) -> &'static str {
        match self {
            RunOutcome::Complete => "complete",
            RunOutcome::Error => "error",
            RunOutcome::Interrupted => "interrupted",
        }
    }

    pub fn from_reason(reason: &str) -> Option<RunOutcome> {
        match reason {
            "complete" => Some(RunOutcome::Complete),
            "error" => Some(RunOutcome::Error),
            "interrupted" => Some(RunOutcome::Interrupted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Usage {
    pub tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RunEnd<'a> {
    pub outcome: RunOutcome,
    pub failure: Option<FailureClass>,
    pub model: Option<&'a str>,
    pub usage: Option<Usage>,
}

impl RunEnd<'_> {
    pub fn check(&self) -> Result<(), EventError> {
        if self.failure.is_some() && self.outcome != RunOutcome::Error {
            return Err(EventError::FailureWithoutError);
        }
        match self.usage {
            Some(usage)
                if usage.tokens.is_some_and(|tokens| tokens < 0)
                    || usage
                        .cost_usd
                        .is_some_and(|cost| cost.is_nan() || cost < 0.0) =>
            {
                Err(EventError::NegativeUsage)
            }
            _ => Ok(()),
        }
    }
}

pub fn start_key(run_id: &str) -> String {
    format!("run:{run_id}:start")
}

pub fn end_key(run_id: &str) -> String {
    format!("run:{run_id}:end")
}

fn timestamp(at_ms: i64) -> Result<DateTime<Utc>, EventError> {
    DateTime::from_timestamp_millis(at_ms).ok_or(EventError::InvalidTime(at_ms))
}

const INSERT_SQL: &str = "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, \
work_item_id, run_id, role, attempt, outcome, failure_class, model, tokens, cost_usd) \
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14::float8::numeric) \
ON CONFLICT (idem_key) DO NOTHING";

pub async fn record_run_start(
    pool: &PgPool,
    run: &Run<'_>,
    at_ms: i64,
    model: Option<&str>,
) -> Result<bool, EventError> {
    let at = timestamp(at_ms)?;
    let done = sqlx::query(INSERT_SQL)
        .bind(start_key(run.run_id))
        .bind("run_start")
        .bind(at)
        .bind(run.org_id)
        .bind(run.factory_project_id)
        .bind(run.work_item_id)
        .bind(run.run_id)
        .bind(run.role)
        .bind(run.attempt)
        .bind(None::<&str>)
        .bind(None::<&str>)
        .bind(model)
        .bind(None::<i64>)
        .bind(None::<f64>)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}

pub async fn record_run_end(
    pool: &PgPool,
    run: &Run<'_>,
    at_ms: i64,
    end: &RunEnd<'_>,
) -> Result<bool, EventError> {
    end.check()?;
    let at = timestamp(at_ms)?;
    let failure: Option<&'static str> = end.failure.map(FailureClass::code);
    let done = sqlx::query(INSERT_SQL)
        .bind(end_key(run.run_id))
        .bind("run_end")
        .bind(at)
        .bind(run.org_id)
        .bind(run.factory_project_id)
        .bind(run.work_item_id)
        .bind(run.run_id)
        .bind(run.role)
        .bind(run.attempt)
        .bind(Some(end.outcome.code()))
        .bind(failure)
        .bind(end.model)
        .bind(end.usage.and_then(|usage| usage.tokens))
        .bind(end.usage.and_then(|usage| usage.cost_usd))
        .execute(pool)
        .await?;
    Ok(done.rows_affected() == 1)
}
