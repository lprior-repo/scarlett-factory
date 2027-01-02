use std::num::NonZeroU8;
use std::sync::Arc;
use std::time::Duration;

use futures::{StreamExt, stream};

use scarlett_flow::engine::Outcome;
use sqlx::PgPool;
use tokio::time::{Instant, MissedTickBehavior, interval_at};

use super::model::{Model, session};
use super::publish::Publish;
use super::remote::RemoteLauncher;
use super::sandbox::{Judge, Process};
use super::{Job, Noop, Repeat, Signals, StepInput, StepKind, failure, queue, repeat, results};
use crate::api_runs::run_settings::{RunSettingsError, resolve};
use crate::api_runs::stage_checkpoints::Capture;
use super::sandbox::stage_finish::RunWorkspace;
use crate::flow::owner::{self, ENGINE_VERSION, SignalMode};
use crate::flow::store::{
    steps,
    types::{StepClaim, StepKey},
};

mod activity;
pub(super) mod command_secrets;

pub(super) use activity::output;

const CLAIM_MS: i64 = 30_000;
const RENEW_MS: u64 = 10_000;
const RENEW: Duration = Duration::from_millis(RENEW_MS);

async fn expire(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

pub struct Worker {
    pub pool: PgPool,
    pub machine: String,
    pub owner: String,
    pub model: Option<Model>,
    pub judge: Option<Judge>,
    pub publish: Option<Publish>,
    pub remote: Option<Arc<dyn RemoteLauncher>>,
}

impl Worker {
    pub async fn run(&self, jobs: NonZeroU8) -> Result<(), sqlx::Error> {
        assert!(jobs.get() >= 1);
        let queues = ["local_lease", "sandbox", "judge", "model", "publish"];
        assert!(queues.len() == 5);
        assert!(queues.len() > 0);
        let claims = stream::unfold(0, |mut next| async move {
            loop {
                for _ in 0..queues.len() {
                    let Some(&queue) = queues.get(next) else {
                        break;
                    };
                    next = match next.checked_add(1) {
                        Some(value) => match value.checked_rem(queues.len()) {
                            Some(wrapped) => wrapped,
                            None => 0,
                        },
                        None => 0,
                    };
                    match self.claim(queue).await {
                        Ok(Some((claim, deadline))) => {
                            return Some(((queue, claim, deadline), next));
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(%error, queue, "step claim failed");
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
        claims
            .for_each_concurrent(
                usize::from(jobs.get()),
                |(queue, claim, deadline)| async move {
                    if let Err(error) = self.process(claim, deadline, queue).await {
                        tracing::warn!(%error, queue, "step processing failed");
                    }
                },
            )
            .await;
        Ok(())
    }

    pub async fn report_activity(&self, claim: &StepClaim) -> Result<bool, sqlx::Error> {
        if claim.owner != self.owner {
            return Ok(false);
        }
        activity::refresh(&self.pool, claim).await
    }

    pub async fn tick(&self, requested_queue: &str) -> Result<bool, sqlx::Error> {
        assert!(CLAIM_MS > 0);
        assert!(CLAIM_MS < i64::MAX);
        let Some((claim, deadline)) = self.claim(requested_queue).await? else {
            return Ok(false);
        };
        self.process(claim, deadline, requested_queue).await
    }

    async fn claim(
        &self,
        requested_queue: &str,
    ) -> Result<Option<(StepClaim, Option<Instant>)>, sqlx::Error> {
        match requested_queue {
            "model" if self.model.is_some() => {}
            "judge" if self.judge.is_some() => {}
            "publish" if self.publish.is_some() => {}
            "sandbox" | "local_lease" => {}
            _ => return Ok(None),
        }
        assert!(matches!(
            requested_queue,
            "model" | "judge" | "publish" | "sandbox" | "local_lease"
        ));
        assert!(CLAIM_MS > 0);
        let sent = Instant::now();
        let claimed = steps::claim_for(
            &self.pool,
            requested_queue,
            &self.machine,
            &self.owner,
            CLAIM_MS,
            Some(ENGINE_VERSION),
        )
        .await?;
        Ok(claimed.map(|(claim, left)| (claim, left.and_then(|left| sent.checked_add(left)))))
    }

    async fn process(
        &self,
        claim: StepClaim,
        deadline: Option<Instant>,
        requested_queue: &str,
    ) -> Result<bool, sqlx::Error> {
        assert!(CLAIM_MS > 0);
        assert!(Duration::from_secs(2) > Duration::ZERO);
        let signals = Signals::default();
        let output = Arc::new(tokio::sync::Notify::new());
        let work = activity::OUTPUT.scope(output.clone(), async {
            let mut capture = None;
            let outcome = self.execute(&claim, requested_queue, signals.clone(), &mut capture).await?;
            Ok::<_, sqlx::Error>((outcome, capture))
        });
        tokio::pin!(work);
        let stopped = tokio::select! {
            biased;
            result = self.maintain(&claim, &signals) => Err(result),
            result = activity::watch(&self.pool, &claim, &output) => Err(result),
            outcome = &mut work => Ok(outcome),
            () = expire(deadline) => Err(Ok(false)),
        };
        let (outcome, capture) = match stopped {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(error)) => {
                signals.kill.cancel();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut work).await;
                return Err(error);
            }
            Err(result) => {
                signals.kill.cancel();
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut work).await;
                return result;
            }
        };
        let body = results::finish(claim.key, outcome)?;
        let finished = match steps::complete_with_capture(&self.pool, &claim, &body, capture.as_ref()).await {
            Err(_) if capture.is_some() => {
                let body = results::finish(claim.key, failure("uncertain"))?;
                steps::complete(&self.pool, &claim, &body).await?
            }
            result => result?,
        };
        if finished {
            self.ack_finished(claim.key).await?;
            return Ok(true);
        }
        match steps::renew(&self.pool, &claim, CLAIM_MS).await?.as_deref() {
            Some("cancel") => {
                let acked = steps::acknowledge_cancel(&self.pool, &claim).await?;
                if acked {
                    self.ack_finished(claim.key).await?;
                }
                Ok(acked)
            }
            Some("kill") => {
                let acked = steps::acknowledge_kill(&self.pool, &claim).await?;
                if acked {
                    self.ack_finished(claim.key).await?;
                }
                Ok(acked)
            }
            _ => Ok(false),
        }
    }

    /// Once an attempt is terminal, every signal still pending for it can never
    /// be delivered. Resolve both kinds so the producer's accepted command has a
    /// durable terminal outcome instead of dangling forever.
    async fn ack_finished(&self, key: StepKey) -> Result<(), sqlx::Error> {
        owner::ack_finished_interrupts(&self.pool, key).await?;
        steps::ack_finished_steer(&self.pool, key).await
    }

    async fn maintain(&self, claim: &StepClaim, signals: &Signals) -> Result<bool, sqlx::Error> {
        assert!(RENEW > Duration::ZERO);
        assert!(CLAIM_MS > 0);
        assert!(Duration::from_secs(9) > Duration::ZERO);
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
            match result {
                Ok(Some(value)) => match value.as_str() {
                    "" => {}
                    "cancel" => signals.cancel.cancel(),
                    "kill" => signals.kill.cancel(),
                    _ => return Ok(false),
                },
                // Claim lost: stop renewing and stop delivering. A stale
                // claimant must never apply or acknowledge another attempt's
                // steer commands.
                Ok(None) => return Ok(false),
                Err(error) => {
                    tracing::warn!(%error, "step claim renewal failed");
                }
            }
            if signals.cancel.is_cancelled() || signals.kill.is_cancelled() {
                continue;
            }
            if let Err(error) = self.deliver_interrupt(claim, signals).await {
                tracing::warn!(%error, "interrupt delivery failed");
            }
            if signals.cancel.is_cancelled() || signals.kill.is_cancelled() {
                continue;
            }
            if let Err(error) = self.deliver_steer(claim).await {
                tracing::warn!(%error, "steer delivery failed");
            }
        }
    }

    /// Drains durable interrupt rows addressed at this exact claim.
    ///
    /// Applying one writes the existing exact-attempt `flow.step.signal` column
    /// and acknowledges the row in one transaction. The token cancellation then
    /// stops the in-flight model request; the normal cancel/kill path closes the
    /// session turn and acknowledges the step. A stale claim applies nothing.
    async fn deliver_interrupt(
        &self,
        claim: &StepClaim,
        signals: &Signals,
    ) -> Result<(), sqlx::Error> {
        let pending =
            owner::pending_interrupts(&self.pool, claim, owner::MAX_PENDING_INTERRUPTS).await?;
        for command in &pending {
            if owner::apply_interrupt(&self.pool, claim, command).await? {
                match command.mode {
                    SignalMode::Cancel => signals.cancel.cancel(),
                    SignalMode::Kill => signals.kill.cancel(),
                }
                tracing::debug!(
                    command_id = %command.command_id,
                    mode = command.mode.as_str(),
                    "model interrupt delivered"
                );
            }
        }
        Ok(())
    }

    /// Drains steer commands addressed at this exact `(key, claim_no)`.
    ///
    /// Steer is deliberately separate from `renew`: it carries a payload and
    /// must be applied through the model session, never through the cancel/kill
    /// `signal` column. Each command is delivered and acknowledged in one
    /// transaction, so a crash either replays the command or never applied it.
    /// A crash before this drain does not lose the command: `claim_for`
    /// re-addresses the unresolved row to the next claim generation, and the
    /// session's turn fences make a replay a no-op rather than a second effect.
    async fn deliver_steer(&self, claim: &StepClaim) -> Result<(), sqlx::Error> {
        // `maintain` runs for every queue, but only a model step can carry a
        // steer: the producer refuses any other target. Skip the drain instead
        // of turning another queue's body shape into a repeated protocol error.
        let Ok(job) = serde_json::from_str::<Job>(&claim.body) else {
            return Ok(());
        };
        if job.kind != Model::NAME {
            return Ok(());
        }
        let pending = steps::pending_steer(&self.pool, claim, steps::MAX_PENDING_STEER).await?;
        for command in &pending {
            self.deliver_one(claim, &job.node, command).await?;
        }
        Ok(())
    }

    async fn deliver_one(
        &self,
        claim: &StepClaim,
        node: &str,
        pending: &steps::PendingSteer,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        if pending.node != node || !steps::lock_pending_steer(&mut tx, claim, pending).await? {
            tx.rollback().await?;
            return Ok(());
        }
        let command = session::SteerCommand {
            command_id: pending.command_id,
            key: claim.key,
            claim_no: claim.claim_no,
            node: node.to_owned(),
            dedupe_key: pending.dedupe_key.clone(),
            text: pending.text.clone(),
        };
        let delivery = session::apply_steer(&mut tx, &command).await?;
        if !steps::ack_steer(&mut tx, claim, pending.command_id).await? {
            tx.rollback().await?;
            return Ok(());
        }
        tx.commit().await?;
        tracing::debug!(
            command_id = %pending.command_id,
            delivery = delivery.as_str(),
            "model steer delivered"
        );
        Ok(())
    }

    async fn execute(
        &self,
        claim: &StepClaim,
        requested_queue: &str,
        signals: Signals,
        capture: &mut Option<Capture>,
    ) -> Result<Outcome, sqlx::Error> {
        let job = match serde_json::from_str::<Job>(&claim.body) {
            Ok(job) => job,
            Err(_) => return Ok(failure("invalid_job")),
        };
        if queue(&job.kind) != requested_queue || repeat(&job.kind).ok() != Some(claim.repeat) {
            return Ok(failure("invalid_job"));
        }
        if claim.claim_no > 1 && claim.repeat == Repeat::Never {
            if let Some(path) = job.workspace.as_deref() {
                if let Some(body) = crate::api_runs::stage_checkpoints::recover(&self.pool, claim.key, claim.claim_no, std::path::Path::new(path)).await? {
                    if let Ok(scarlett_flow::Event::Finished { outcome, .. }) = serde_json::from_str(&body) {
                        return Ok(outcome);
                    }
                }
            }
            return Ok(failure("uncertain"));
        }
        let input = StepInput {
            key: claim.key,
            job,
            claim_no: claim.claim_no,
        };
        assert!(input.claim_no == claim.claim_no);
        assert!(input.key == claim.key);
        assert!(CLAIM_MS > 0);
        assert!(RENEW > Duration::ZERO);
        let outcome = match input.job.kind.as_str() {
            Noop::NAME => Noop.run(input, signals).await,
            Process::NAME => match resolve(&self.pool, claim.key.run_id).await {
                Ok(settings) => match settings.environment_variables() {
                    Ok(environment) => {
                        let secrets = command_secrets::for_run(&self.pool, claim.key.run_id, &input.job.config).await;
                        match secrets {
                            Ok(secrets) => {
                                let process = Process::new(self.remote.clone());
                                match RunWorkspace::load(&self.pool, claim.key.run_id).await? {
                                    Some(run) => process.run_stage(input, signals, &environment, run, capture, secrets.as_ref(), &self.pool).await,
                                    None => process.run_with_secrets(input, signals, &environment, settings.dry_run, secrets.as_ref()).await,
                                }
                            }
                            Err(outcome) => outcome,
                        }
                    }
                    Err(_) => failure("run_configuration_missing"),
                },
                Err(RunSettingsError::Database(error)) => return Err(error),
                Err(_) => failure("run_configuration_missing"),
            },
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
        };
        Ok(outcome)
    }
}
