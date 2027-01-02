use super::{ENGINE_VERSION, PgPool, Postgres, Transaction, Uuid};
use crate::flow::steps::Job;
use scarlett_flow::question::QuestionSpec;
use crate::flow::store::codec;
use crate::flow::store::types::StepKey;
use sqlx::Row;

use super::hold::HoldReason;

#[derive(Clone, Debug)]
pub struct ControlQuestion {
    pub key: StepKey,
    pub node: String,
    pub text: String,
    pub spec: QuestionSpec,
    pub timeout_seconds: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct ControlSnapshot {
    pub status: String,
    pub execution: i64,
    pub next_seq: i64,
    pub result: Option<Vec<u8>>,
    pub holds: Vec<HoldReason>,
    pub questions: Vec<ControlQuestion>,
    pub cancel_pending: bool,
    pub control_pending: Option<String>,
}

pub async fn control_snapshot(
    pool: &PgPool,
    project: &str,
    run: Uuid,
) -> Result<Option<ControlSnapshot>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let snapshot = control_snapshot_in(&mut tx, project, run).await?;
    tx.commit().await?;
    Ok(snapshot)
}

pub async fn control_snapshot_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Option<ControlSnapshot>, sqlx::Error> {
    let row = sqlx::query_as::<_, (String, i64, i64, Option<Vec<u8>>)>(
        "SELECT status, execution::bigint, next_seq, result FROM flow.run
         WHERE project_id = $1 AND run_id = $2 AND engine_version = $3 FOR NO KEY UPDATE",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((status, execution, next_seq, result)) = row else {
        return Ok(None);
    };
    let holds = sqlx::query_scalar::<_, String>(
        "SELECT reason FROM flow.hold h JOIN flow.run r USING (run_id)
         WHERE r.project_id = $1 AND r.run_id = $2 AND h.reason <> 'ancestor' ORDER BY h.reason",
    )
    .bind(project)
    .bind(run)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .filter_map(|reason| HoldReason::parse(&reason))
    .collect::<Vec<_>>();
    let questions = pending_questions(tx, project, run, execution).await?;
    let cancel_pending = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM flow.inbox
         WHERE run_id = $1 AND applied_at IS NULL
           AND dedupe_key = concat('external:cancel:', $2))",
    )
    .bind(run)
    .bind(execution)
    .fetch_one(&mut **tx)
    .await?;
    let control_pending = sqlx::query_scalar::<_, String>(
        "SELECT command FROM flow.run_control
         WHERE run_id = $1 AND acknowledged_at IS NULL",
    )
    .bind(run)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(Some(ControlSnapshot {
        status,
        execution,
        next_seq,
        result,
        holds,
        questions,
        cancel_pending,
        control_pending,
    }))
}

pub async fn request_control_in(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    command: &str,
) -> Result<bool, sqlx::Error> {
    if !matches!(command, "pause" | "unpause") {
        return Err(super::invalid("unknown run control"));
    }
    let locked = sqlx::query_scalar::<_, String>(
        "SELECT status FROM flow.run
         WHERE project_id = $1 AND run_id = $2 AND engine_version = $3 FOR NO KEY UPDATE",
    )
    .bind(project)
    .bind(run)
    .bind(ENGINE_VERSION)
    .fetch_optional(&mut **tx)
    .await?;
    if !matches!(locked.as_deref(), Some("running") | Some("waiting-budget")) {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO flow.run_control (run_id, command, requested_at, acknowledged_at)
         VALUES ($1, $2, clock_timestamp(), NULL)
         ON CONFLICT (run_id) DO UPDATE
         SET command = EXCLUDED.command,
             requested_at = clock_timestamp(),
             acknowledged_at = NULL",
    )
    .bind(run)
    .bind(command)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}

async fn pending_questions(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i64,
) -> Result<Vec<ControlQuestion>, sqlx::Error> {
    let execution =
        i32::try_from(execution).map_err(|_| super::invalid("invalid execution width"))?;
    let rows = sqlx::query(
        "SELECT s.firing, s.attempt, s.body,
                (SELECT GREATEST(0, CEIL(EXTRACT(EPOCH FROM (t.due_at - statement_timestamp()))))::bigint
                 FROM flow.timer t WHERE t.run_id = s.run_id AND t.execution = s.execution
                   AND t.firing = s.firing AND t.attempt = s.attempt AND t.kind = 'timeout'
                   AND isfinite(t.due_at)) AS timeout_seconds
         FROM flow.step s
         JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution AND r.shard = s.shard
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.execution = $3
           AND r.engine_version = $4 AND r.status IN ('running','waiting-budget')
           AND s.queue = 'wait' AND s.state = 'queued' AND s.signal IS NULL
           AND s.claimed_by IS NULL AND s.claim_until IS NULL AND s.local_lease IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM flow.timer t WHERE t.run_id = s.run_id AND t.execution = s.execution
                 AND t.firing = s.firing AND t.attempt = s.attempt
                 AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp()
           )
           AND NOT EXISTS (
               SELECT 1 FROM flow.inbox m WHERE m.run_id = s.run_id AND (
                   m.dedupe_key = concat('control:', s.execution, ':', s.firing, ':', s.attempt)
                   OR (m.applied_at IS NULL AND m.dedupe_key = concat('external:cancel:', s.execution))
               )
           )
         ORDER BY s.firing, s.attempt",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .bind(ENGINE_VERSION)
    .fetch_all(&mut **tx)
    .await?;
    let mut questions = Vec::new();
    for row in rows {
        let bytes: Vec<u8> = row.try_get("body")?;
        let job: Job = serde_json::from_str(&codec::unpack(&bytes)?)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        if job.kind != "ask" {
            continue;
        }
        let Some(text) = job.config.get("question").and_then(|value| value.as_str()) else {
            continue;
        };
        let settings = job
            .config
            .as_object()
            .ok_or_else(|| sqlx::Error::Protocol("question config is not an object".to_owned()))?;
        let spec = QuestionSpec::from_settings(settings)
            .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
        let timeout_seconds: Option<i64> = row.try_get("timeout_seconds")?;
        questions.push(ControlQuestion {
            spec,
            timeout_seconds: timeout_seconds.and_then(|seconds| u64::try_from(seconds).ok()),
            key: StepKey {
                run_id: run,
                execution,
                firing: row.try_get("firing")?,
                attempt: row.try_get("attempt")?,
            },
            node: job.node,
            text: text.to_owned(),
        });
    }
    Ok(questions)
}
