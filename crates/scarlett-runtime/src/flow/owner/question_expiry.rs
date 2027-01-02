use scarlett_flow::engine::{Outcome, Status};
use scarlett_flow::ids::FiringId;
use scarlett_flow::question::QuestionSpec;
use scarlett_flow::Event;
use sqlx::PgPool;

use super::{Active, Ready};
use crate::flow::steps::Job;
use crate::flow::store::{codec, types::StepKey};

pub(super) async fn apply(
    pool: &PgPool,
    active: &Active,
    key: StepKey,
    ready: &mut Ready,
) -> Result<bool, sqlx::Error> {
    let bytes = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT s.body FROM flow.step s JOIN flow.run r ON r.run_id = s.run_id
         WHERE r.project_id = $1 AND s.run_id = $2 AND s.execution = $3
           AND s.firing = $4 AND s.attempt = $5 AND s.queue = 'wait' AND s.state = 'queued'",
    )
    .bind(&active.project).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
    .fetch_optional(pool).await?;
    let Some(bytes) = bytes else { return Ok(false); };
    let job: Job = serde_json::from_str(&codec::unpack(&bytes)?)
        .map_err(|_| sqlx::Error::Protocol("invalid wait step".into()))?;
    if job.kind != "ask" { return Ok(false); }
    let settings = job.config.as_object().ok_or_else(|| sqlx::Error::Protocol("invalid question settings".into()))?;
    let spec = QuestionSpec::from_settings(settings)
        .map_err(|_| sqlx::Error::Protocol("invalid question settings".into()))?;
    let Some(value) = spec.default else { return Ok(false); };
    let firing = u32::try_from(key.firing).map_err(|_| sqlx::Error::Protocol("invalid firing".into()))?;
    let attempt = u32::try_from(key.attempt).map_err(|_| sqlx::Error::Protocol("invalid attempt".into()))?;
    ready.events.push(Event::Finished { firing: FiringId::new(firing), attempt, outcome: Outcome::new(Status::Success, value) });
    ready.fired.push((key.firing, key.attempt, "timeout".into()));
    Ok(true)
}
