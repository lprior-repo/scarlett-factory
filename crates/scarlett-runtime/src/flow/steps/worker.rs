use std::num::NonZeroU8;
use std::time::Duration;

use futures::{TryStreamExt, stream};

use scarlett_flow::engine::Outcome;
use sqlx::PgPool;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use super::model::Model;
use super::publish::Publish;
use super::sandbox::{Judge, Process};
use super::{Job, Noop, Repeat, Signals, StepInput, StepKind, failure, queue, repeat, results};
use crate::flow::owner::ENGINE_VERSION;
use crate::flow::store::{steps, types::StepClaim};

const CLAIM_MS: i64 = 30_000;
const RENEW: Duration = Duration::from_millis(CLAIM_MS as u64 / 3);

pub struct Worker {
    pub pool: PgPool,
    pub machine: String,
    pub owner: String,
    pub model: Option<Model>,
    pub judge: Option<Judge>,
    pub publish: Option<Publish>,
}

impl Worker {
    pub async fn run(&self, jobs: NonZeroU8) -> Result<(), sqlx::Error> {
        let queues = ["local_lease", "sandbox", "judge", "model"];
        let claims = stream::try_unfold(0, |mut next| async move {
            loop {
                for _ in queues {
                    let queue = queues[next];
                    next = (next + 1) % queues.len();
                    if let Some(claim) = self.claim(queue).await? {
                        return Ok(Some(((queue, claim), next)));
                    }
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
        claims
            .try_for_each_concurrent(usize::from(jobs.get()), |(queue, claim)| async move {
                self.process(claim, queue).await.map(|_| ())
            })
            .await
    }

    pub async fn tick(&self, requested_queue: &str) -> Result<bool, sqlx::Error> {
        let Some(claim) = self.claim(requested_queue).await? else {
            return Ok(false);
        };
        self.process(claim, requested_queue).await
    }

    async fn claim(&self, requested_queue: &str) -> Result<Option<StepClaim>, sqlx::Error> {
        match requested_queue {
            "model" if self.model.is_some() => {}
            "judge" if self.judge.is_some() => {}
            "publish" if self.publish.is_some() => {}
            "sandbox" | "local_lease" => {}
            _ => return Ok(None),
        }
        steps::claim_for(
            &self.pool,
            requested_queue,
            &self.machine,
            &self.owner,
            CLAIM_MS,
            Some(ENGINE_VERSION),
        )
        .await
    }

    async fn process(&self, claim: StepClaim, requested_queue: &str) -> Result<bool, sqlx::Error> {
        let signals = Signals::default();
        let work = self.execute(&claim, requested_queue, signals.clone());
        tokio::pin!(work);
        let outcome = tokio::select! {
            biased;
            result = self.maintain(&claim, &signals) => {
                signals.kill.cancel();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut work).await;
                return result;
            }
            outcome = &mut work => outcome,
        };
        if signals.kill.is_cancelled() {
            return steps::acknowledge_kill(&self.pool, &claim).await;
        }
        if signals.cancel.is_cancelled() {
            if steps::acknowledge_cancel(&self.pool, &claim).await? {
                return Ok(true);
            }
        } else {
            let body = results::finish(claim.key, outcome)?;
            if steps::complete(&self.pool, &claim, &body).await? {
                return Ok(true);
            }
        }
        match steps::renew(&self.pool, &claim, CLAIM_MS).await?.as_deref() {
            Some("cancel") => steps::acknowledge_cancel(&self.pool, &claim).await,
            Some("kill") => steps::acknowledge_kill(&self.pool, &claim).await,
            _ => Ok(false),
        }
    }

    async fn maintain(&self, claim: &StepClaim, signals: &Signals) -> Result<bool, sqlx::Error> {
        let mut renewals = interval_at(Instant::now() + RENEW, RENEW);
        renewals.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            renewals.tick().await;
            let Ok(result) = tokio::time::timeout(
                Duration::from_secs(9),
                steps::renew(&self.pool, claim, CLAIM_MS),
            )
            .await
            else {
                return Ok(false);
            };
            match result?.as_deref() {
                Some("") => {}
                Some("cancel") => signals.cancel.cancel(),
                Some("kill") => signals.kill.cancel(),
                _ => return Ok(false),
            }
        }
    }

    async fn execute(&self, claim: &StepClaim, requested_queue: &str, signals: Signals) -> Outcome {
        let Ok(job) = serde_json::from_str::<Job>(&claim.body) else {
            return failure("invalid_job");
        };
        if queue(&job.kind) != requested_queue || repeat(&job.kind).ok() != Some(claim.repeat) {
            return failure("invalid_job");
        }
        if claim.claim_no > 1 && claim.repeat == Repeat::Never {
            return failure("uncertain");
        }
        let input = StepInput {
            key: claim.key,
            job,
            claim_no: claim.claim_no,
        };
        match input.job.kind.as_str() {
            Noop::NAME => Noop.run(input, signals).await,
            Process::NAME => Process.run(input, signals).await,
            Judge::NAME => match &self.judge {
                Some(step) => step.run(input, signals).await,
                None => failure("missing_capability"),
            },
            Model::NAME => match &self.model {
                Some(step) => step.run(input, signals).await,
                None => failure("missing_capability"),
            },
            Publish::NAME => match &self.publish {
                Some(step) => step.run(input, signals).await,
                None => failure("missing_capability"),
            },
            _ => failure("unknown_step"),
        }
    }
}
