use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

#[path = "factory_experiment_oscillation.rs"]
mod oscillation;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialStation { Gate, Merge, Outcome }

impl TrialStation {
    fn key(self) -> &'static str {
        use crate::pg::station_external::Kind;
        match self { Self::Gate => Kind::Gate, Self::Merge => Kind::Merge, Self::Outcome => Kind::Outcome }.key()
    }
}

#[derive(Deserialize)]
#[serde(tag = "experiment", rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
pub enum FactoryExperiment {
    Start { lane: String, station: TrialStation, capacity: i16, objective_id: String, key_result_id: String },
    Inspect { experiment_id: Uuid },
    Keep { experiment_id: Uuid },
    RollBack { experiment_id: Uuid },
}

#[derive(Debug, thiserror::Error)]
pub enum ExperimentError {
    #[error("Invalid capacity trial lane or capacity")]
    Invalid,
    #[error("Another factory experiment is active")]
    Active,
    #[error("Active factory experiment not found")]
    NotActive,
    #[error("Capacity changed outside the experiment")]
    Changed,
    #[error("Control limits require twenty recent baseline samples")]
    InsufficientEvidence,
    #[error("Latest observation is within its control limits")]
    WithinLimits,
    #[error("Latest observation already triggered an experiment")]
    SignalUsed,
    #[error("Capacity adjustments are blocked pending oscillation triage")]
    Oscillating,
    #[error("Factory experiment store failed")]
    Store(#[from] sqlx::Error),
}

#[derive(Debug, serde::Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentRecord {
    pub experiment_id: Uuid,
    pub signal_produced_at: Option<chrono::DateTime<chrono::Utc>>,
    pub acted_at: chrono::DateTime<chrono::Utc>,
    pub feedback_delay_ms: Option<i64>,
}

pub async fn apply(pool: &PgPool, org: &str, project: &str, owner: &str, action: FactoryExperiment) -> Result<ExperimentRecord, ExperimentError> {
    let mut tx = pool.begin().await?;
    crate::pg::station_external::lock(&mut tx, org, project).await?;
    let id = match action {
        FactoryExperiment::Inspect { experiment_id } => experiment_id,
        FactoryExperiment::Start { lane, station, capacity, objective_id, key_result_id } => {
            let sample = trigger(&mut tx, org, project, &objective_id, &key_result_id).await?;
            start(&mut tx, org, project, owner, &lane, station.key(), capacity, sample).await?
        }
        FactoryExperiment::Keep { experiment_id } => finish(&mut tx, org, project, owner, experiment_id, false).await?,
        FactoryExperiment::RollBack { experiment_id } => finish(&mut tx, org, project, owner, experiment_id, true).await?,
    };
    let record = sqlx::query_as("SELECT id AS experiment_id,signal_produced_at,started_at AS acted_at,
        floor(extract(epoch FROM started_at-signal_produced_at)*1000)::bigint AS feedback_delay_ms
        FROM public.factory_experiments WHERE org_id=$1 AND project_id=$2 AND id=$3")
        .bind(org).bind(project).bind(id).fetch_optional(&mut *tx).await?.ok_or(ExperimentError::NotActive)?;
    tx.commit().await?;
    Ok(record)
}

async fn trigger(conn: &mut PgConnection, org: &str, project: &str, objective: &str, key: &str) -> Result<super::factory_control_limits::Signal, ExperimentError> {
    let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.factory_experiments WHERE org_id=$1 AND project_id=$2 AND resolution IS NULL)")
        .bind(org).bind(project).fetch_one(&mut *conn).await?;
    if active { return Err(ExperimentError::Active); }
    if objective.is_empty() || objective.len() > 256 || key.is_empty() || key.len() > 256 { return Err(ExperimentError::Invalid); }
    let signal = super::factory_control_limits::latest(conn, org, project, objective, key).await?
        .ok_or(ExperimentError::InsufficientEvidence)?;
    match signal.outside_limits() {
        None => return Err(ExperimentError::InsufficientEvidence),
        Some(false) => return Err(ExperimentError::WithinLimits),
        Some(true) => (),
    }
    let used: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.factory_experiments WHERE org_id=$1 AND project_id=$2 AND trigger_sample_id=$3)")
        .bind(org).bind(project).bind(signal.id).fetch_one(&mut *conn).await?;
    if used { return Err(ExperimentError::SignalUsed); }
    Ok(signal)
}

async fn start(conn: &mut PgConnection, org: &str, project: &str, owner: &str,
    lane: &str, station: &str, capacity: i16, sample: super::factory_control_limits::Signal) -> Result<Uuid, ExperimentError> {
    if !(1..=100).contains(&capacity) || lane.is_empty() || lane.len() > 128 || lane.chars().any(char::is_control) {
        return Err(ExperimentError::Invalid);
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM board_phases WHERE org_id=$1 AND factory_project_id=$2 AND board_key=$3)")
        .bind(org).bind(project).bind(lane).fetch_one(&mut *conn).await?;
    if !exists { return Err(ExperimentError::Invalid); }
    if oscillation::blocked(conn, org, project, lane, station).await? { return Err(ExperimentError::Oscillating); }
    let previous = current(conn, org, project, lane, station).await?;
    if previous == Some(capacity) || (previous.is_none() && capacity == 1) { return Err(ExperimentError::Invalid); }
    let id = sqlx::query_scalar("INSERT INTO public.factory_experiments
        (org_id,project_id,started_by,lane,station,previous_capacity,trial_capacity,trigger_sample_id,signal_produced_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
        ON CONFLICT (org_id,project_id) WHERE resolution IS NULL DO NOTHING RETURNING id")
        .bind(org).bind(project).bind(owner).bind(lane).bind(station).bind(previous).bind(capacity).bind(sample.id).bind(sample.sampled_at)
        .fetch_optional(&mut *conn).await?.ok_or(ExperimentError::Active)?;
    set_capacity(conn, org, project, lane, station, Some(capacity)).await?;
    Ok(id)
}

async fn finish(conn: &mut PgConnection, org: &str, project: &str, owner: &str,
    id: Uuid, rollback: bool) -> Result<Uuid, ExperimentError> {
    let (lane, station, previous, trial): (String, String, Option<i16>, i16) = sqlx::query_as(
        "SELECT lane,station,previous_capacity,trial_capacity FROM public.factory_experiments
         WHERE org_id=$1 AND project_id=$2 AND id=$3 AND resolution IS NULL FOR UPDATE")
        .bind(org).bind(project).bind(id).fetch_optional(&mut *conn).await?.ok_or(ExperimentError::NotActive)?;
    if current(conn, org, project, &lane, &station).await? != Some(trial) { return Err(ExperimentError::Changed); }
    if rollback { set_capacity(conn, org, project, &lane, &station, previous).await?; }
    sqlx::query("UPDATE public.factory_experiments SET finished_by=$4,finished_at=clock_timestamp(),resolution=$5
                 WHERE org_id=$1 AND project_id=$2 AND id=$3 AND resolution IS NULL")
        .bind(org).bind(project).bind(id).bind(owner).bind(if rollback { "rolled_back" } else { "kept" })
        .execute(&mut *conn).await?;
    if rollback && trial > previous.unwrap_or(1) { oscillation::after_rollback(conn, org, project, &lane, &station).await?; }
    Ok(id)
}

async fn current(conn: &mut PgConnection, org: &str, project: &str, lane: &str, station: &str) -> sqlx::Result<Option<i16>> {
    sqlx::query_scalar("SELECT capacity FROM public.factory_station_limits
                       WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND station=$4 FOR UPDATE")
        .bind(org).bind(project).bind(lane).bind(station).fetch_optional(conn).await
}

async fn set_capacity(conn: &mut PgConnection, org: &str, project: &str, lane: &str, station: &str,
    capacity: Option<i16>) -> sqlx::Result<()> {
    if let Some(value) = capacity {
        sqlx::query("INSERT INTO public.factory_station_limits (org_id,factory_project_id,lane,station,capacity) VALUES ($1,$2,$3,$4,$5)
            ON CONFLICT (org_id,factory_project_id,lane,station) DO UPDATE SET capacity=excluded.capacity")
            .bind(org).bind(project).bind(lane).bind(station).bind(value).execute(conn).await?;
    } else {
        sqlx::query("DELETE FROM public.factory_station_limits WHERE org_id=$1 AND factory_project_id=$2 AND lane=$3 AND station=$4")
            .bind(org).bind(project).bind(lane).bind(station).execute(conn).await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "factory_experiment_tests.rs"]
mod tests;
