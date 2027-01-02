use scarlett_flow::{Event, engine::{Outcome, Status}, ids::FiringId, question::QuestionSpec};
use sqlx::{Postgres, Transaction};

use super::super::types::{Lease, Save, StepKey};

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<bool, sqlx::Error> {
    for (lease, save) in batch {
        for step in save.steps.iter().filter(|step| step.queue == "wait") {
            let job: crate::flow::steps::Job = serde_json::from_str(&step.body)
                .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            if job.kind != "ask" || job.config.get("auto_answer") != Some(&serde_json::Value::Bool(true)) {
                continue;
            }
            let settings = job.config.as_object().ok_or_else(|| sqlx::Error::Protocol("invalid question settings".into()))?;
            let spec = QuestionSpec::from_settings(settings).map_err(sqlx::Error::Protocol)?;
            let value = spec.default.ok_or_else(|| sqlx::Error::Protocol("automatic answer requires a default".into()))?;
            if !crate::flow::steps::results::safe(&value) {
                return Err(sqlx::Error::Protocol("invalid automatic answer".into()));
            }
            let firing = u32::try_from(step.firing).map_err(|_| sqlx::Error::Protocol("invalid question firing".into()))?;
            let attempt = u32::try_from(step.attempt).map_err(|_| sqlx::Error::Protocol("invalid question attempt".into()))?;
            let body = serde_json::to_string(&Event::Finished {
                firing: FiringId::new(firing), attempt,
                outcome: Outcome::new(Status::Success, value),
            }).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
            let project: String = sqlx::query_scalar("SELECT project_id FROM flow.run WHERE run_id=$1 AND execution=$2")
                .bind(lease.run_id).bind(lease.execution).fetch_one(&mut **tx).await?;
            let key = StepKey { run_id: lease.run_id, execution: lease.execution, firing: step.firing, attempt: step.attempt };
            if !super::super::waits::answer_locked(tx, &project, key, &body).await? {
                return Ok(false);
            }
            let step_id = format!("{}:{}:{}", key.execution, key.firing, key.attempt);
            crate::flow::owner::record_intervention(
                tx, &project, key.run_id, Some(&step_id), "answer",
                &crate::api_runs::control::Actor::System("automatic".into()),
            ).await?;
        }
    }
    Ok(true)
}
