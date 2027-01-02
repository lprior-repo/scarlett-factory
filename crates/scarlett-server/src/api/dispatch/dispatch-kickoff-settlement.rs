use scarlett_core::contracts::factory_dispatch_errors::{
    FailureCode, RUN_STOPPED, is_terminal_failure, retry_at_ms,
};
use scarlett_core::failure::FailureClass;
use scarlett_runtime::events::{EventError, Run, RunCompletion, RunEnd, RunEndWrite, RunOutcome};
use scarlett_runtime::fleet_config::RouteTier;
use scarlett_runtime::pg::factory_dispatch_leases::{
    LeaseIdentity, PendingClaimUpdate, begin_claim_transaction, update_pending_claim,
};
use scarlett_runtime::pg::factory_open_runs::{
    self as runs, FactoryOpenRun, FactoryOpenRunsError, KickoffRun,
};
use scarlett_runtime::run_start::kickoff::kickoff_run_id;
use scarlett_runtime::run_start::pending_start::PendingStart;
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration;

use super::{TurnMeter, telemetry_settlement};

pub(super) struct Attempt<'a> {
    pub(super) record: &'a PendingStart,
    pub(super) owner: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum Error {
    #[error("Kickoff run ownership lost")]
    OwnershipLost,
    #[error("Kickoff attempt is already in progress or has incomplete terminal state")]
    Unsettled,
    #[error(transparent)]
    Runs(#[from] FactoryOpenRunsError),
    #[error(transparent)]
    Audit(#[from] EventError),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Kickoff completion receipt commit outcome is unknown: {0}")]
    ReceiptCommit(#[source] sqlx::Error),
    #[error("Publication remote is unreachable")]
    PublicationUnreachable,
    #[error("Publication target moved to a different commit")]
    PublicationConflict,
    #[error("Sealed publication has no active verifier enrollment")]
    PublicationVerifierInactive,
}

fn observed(
    finding: super::super::publication_receipt::Finding,
) -> Result<(), Error> {
    use super::super::publication_receipt::Finding;
    match finding {
        Finding::Published => Ok(()),
        Finding::Conflict => Err(Error::PublicationConflict),
        Finding::Finish | Finding::Retry => Err(Error::PublicationUnreachable),
    }
}

fn probed_stage(
    finding: super::super::publication_receipt::Finding,
) -> Result<(), Error> {
    use super::super::publication_receipt::Finding;
    match finding {
        Finding::Published | Finding::Finish => Ok(()),
        Finding::Conflict => Err(Error::PublicationConflict),
        Finding::Retry => Err(Error::PublicationUnreachable),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Recovery {
    Start,
    Complete(String),
    OlderComplete,
    Settled,
}

struct ProbedPublication {
    run: KickoffRun,
    receipt: super::super::publication_receipt::Receipt,
    finding: super::super::publication_receipt::Finding,
}

type Tx<'a> = Transaction<'a, Postgres>;

const fn run_failed() -> &'static str {
    FailureCode::RunFailed.metadata().label
}

impl Attempt<'_> {
    pub(super) fn run_id(&self) -> String {
        kickoff_run_id(&self.record.id, self.record.attempts)
    }

    fn lease(&self) -> LeaseIdentity<'_> {
        LeaseIdentity {
            id: &self.record.id,
            org_id: &self.record.org_id,
            factory_project_id: &self.record.factory_project_id,
            owner_id: self.owner,
        }
    }

    pub(super) async fn verify_claim(&self, tx: &mut Tx<'_>) -> Result<(), Error> {
        if !runs::lock_kickoff_lease(
            tx,
            self.lease(),
            &self.record.binding_id,
            self.record.attempts,
        )
        .await?
        {
            return Err(Error::OwnershipLost);
        }
        Ok(())
    }

    async fn begin<'a>(&self, pool: &'a PgPool) -> Result<Tx<'a>, Error> {
        let mut tx = begin_claim_transaction(pool).await?;
        self.verify_claim(&mut tx).await?;
        Ok(tx)
    }

    async fn latest(&self, tx: &mut Tx<'_>) -> Result<Option<KickoffRun>, Error> {
        let sample = self.run_id();
        let (prefix, _) = sample.rsplit_once(':').ok_or(Error::Unsettled)?;
        Ok(runs::lock_kickoff_run(
            tx,
            self.lease(),
            &self.record.binding_id,
            prefix,
            self.record.attempts,
        )
        .await?)
    }

    pub(super) async fn open(
        &self,
        pool: &PgPool,
        run: &FactoryOpenRun,
        now: i64,
        tier: Option<RouteTier>,
    ) -> Result<(), Error> {
        if run.owner_id.as_deref() != Some(self.owner)
            || run.org_id != self.record.org_id
            || run.factory_project_id != self.record.factory_project_id
            || run.binding_id != self.record.binding_id
            || run.kickoff_id != self.run_id()
        {
            return Err(Error::OwnershipLost);
        }
        let mut tx = self.begin(pool).await?;
        let active = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM factory_run_bindings
             WHERE id = $1::uuid AND org_id = $2 AND factory_project_id = $3
               AND work_item_id = $4 AND role = $5 AND session_id = $6 AND thread_id = $7
               AND status = 'active' AND stop_requested_at IS NULL FOR SHARE",
        )
        .bind(&run.binding_id)
        .bind(&run.org_id)
        .bind(&run.factory_project_id)
        .bind(&run.work_item_id)
        .bind(&run.role)
        .bind(&run.session_id)
        .bind(&run.thread_id)
        .fetch_optional(&mut *tx)
        .await?;
        if active.is_none() {
            return Err(Error::OwnershipLost);
        }
        runs::open_kickoff_run(&mut tx, run, now).await?;
        scarlett_runtime::events::audit_run_start(
            &mut tx,
            &event_run(run, self.record.attempts),
            now,
            tier,
        )
        .await?;
        scarlett_runtime::events::record_run_history(&mut tx, run, now, None).await?;
        self.verify_claim(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn stage_completion<'a>(
        &self,
        pool: &'a PgPool,
        run_id: &str,
        at: i64,
        end: &RunEnd<'_>,
    ) -> Result<Tx<'a>, Error> {
        let mut tx = self.begin(pool).await?;
        let run = self.latest(&mut tx).await?.ok_or(Error::OwnershipLost)?;
        if run.attempt != self.record.attempts
            || run.run.kickoff_id != run_id
            || run.run.owner_id.as_deref() != Some(self.owner)
            || !is_open(&run)
        {
            return Err(Error::OwnershipLost);
        }
        scarlett_runtime::events::save_run_completion(&mut tx, run_id, self.owner, at, end).await?;
        Ok(tx)
    }

    pub(super) async fn heartbeat(
        &self,
        pool: &PgPool,
        run_id: &str,
        at: i64,
    ) -> Result<(), Error> {
        let mut tx = self.begin(pool).await?;
        if !runs::heartbeat_kickoff_run(&mut tx, run_id, self.owner, at).await? {
            return Err(Error::OwnershipLost);
        }
        self.verify_claim(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Ends an attempt that never reached a model, so its failure says nothing
    /// about the model or the card's contract.
    pub(super) async fn refuse_before_provider(
        &self,
        pool: &PgPool,
        now: i64,
        code: FailureCode,
        message: &str,
    ) -> Result<(), Error> {
        self.end_before_provider(
            pool,
            now,
            code,
            message,
            failed_end(FailureClass::EnvFailure),
            None,
        )
        .await
    }

    pub(super) async fn stop_before_provider(
        &self,
        pool: &PgPool,
        now: i64,
        card: &str,
    ) -> Result<(), Error> {
        self.end_before_provider(
            pool,
            now,
            FailureCode::RunFailed,
            RUN_STOPPED,
            bare_end(RunOutcome::Interrupted),
            Some(card),
        )
        .await
    }

    async fn end_before_provider(
        &self,
        pool: &PgPool,
        now: i64,
        code: FailureCode,
        message: &str,
        end: RunEnd<'_>,
        stopped_card: Option<&str>,
    ) -> Result<(), Error> {
        let mut tx = self.begin(pool).await?;
        let run = self
            .latest(&mut tx)
            .await?
            .filter(|run| run.attempt == self.record.attempts);
        if run.as_ref().is_some_and(|run| !is_open(run)) {
            return Err(Error::OwnershipLost);
        }
        if let Some(run) = &run {
            if run.run.owner_id.as_deref() != Some(self.owner) {
                return Err(Error::OwnershipLost);
            }
            lock_settling_binding(&mut tx, run).await?;
            record_unmetered_end(&mut tx, run, now, history_reason(end.outcome)).await?;
            apply_end(&mut tx, run, self.record.attempts, now, &end).await?;
        }
        self.acknowledge_failure(&mut tx, self.record.attempts, now, true, code, message)
            .await?;
        if let Some(run) = &run {
            retire_stopped_run(&mut tx, run).await?;
        } else if let Some(card) = stopped_card {
            super::super::work_item_transition_store::retire_stopped_bindings(
                &mut tx,
                &self.record.org_id,
                &self.record.factory_project_id,
                card,
                &[&self.record.binding_id],
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn manual_consent_consumed(&self, tx: &mut Tx<'_>) -> Result<bool, Error> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM factory_manual_run_consents \
             WHERE org_id = $1 AND factory_project_id = $2 \
               AND consumed_pending_start_id = $3::uuid AND consumed_at IS NOT NULL)",
        )
        .bind(&self.record.org_id)
        .bind(&self.record.factory_project_id)
        .bind(&self.record.id)
        .fetch_one(&mut **tx)
        .await?)
    }

    async fn acknowledge_failure(
        &self,
        tx: &mut Tx<'_>,
        run_attempt: i64,
        now: i64,
        terminal: bool,
        code: FailureCode,
        message: &str,
    ) -> Result<Recovery, Error> {
        let terminal = terminal || self.manual_consent_consumed(tx).await?;
        if !update_pending_claim(
            tx,
            self.lease(),
            &self.record.binding_id,
            self.record.attempts,
            PendingClaimUpdate::Fail {
                terminal,
                retry_at_ms: retry_at_ms(now, run_attempt),
                run_attempt,
                failure_code: code.as_str(),
                last_error: message,
            },
        )
        .await?
        {
            return Err(Error::OwnershipLost);
        }
        Ok(Recovery::Settled)
    }

    async fn acknowledge_run_failure(
        &self,
        tx: &mut Tx<'_>,
        run_attempt: i64,
        now: i64,
        terminal: bool,
        message: &str,
    ) -> Result<Recovery, Error> {
        let code = FailureCode::RunFailed;
        self.acknowledge_failure(tx, run_attempt, now, terminal, code, message)
            .await
    }

    pub(super) async fn resume<'a>(
        &self,
        pool: &'a PgPool,
        now: i64,
        observability_enabled: bool,
    ) -> Result<(Tx<'a>, Recovery), Error> {
        self.resume_with(
            pool,
            now,
            observability_enabled,
            super::super::publication_receipt::probe,
            super::super::publication_receipt::finish,
        )
        .await
    }

    async fn resume_with<'a>(
        &self,
        pool: &'a PgPool,
        now: i64,
        observability_enabled: bool,
        probe: super::super::publication_receipt::Probe,
        finish: super::super::publication_receipt::Finish,
    ) -> Result<(Tx<'a>, Recovery), Error> {
        let probed = self.probe_publication(pool, probe).await?;
        if let Some(publication) = probed.as_ref() {
            probed_stage(publication.finding)?;
        }
        let probed = self.finish_publication(pool, finish, probed).await?;
        if let Some(publication) = probed.as_ref() {
            observed(publication.finding)?;
        }
        let mut tx = self.begin(pool).await?;
        let run = self.latest(&mut tx).await?;
        if let Some(probed) = probed.as_ref() {
            let run = run.ok_or(Error::PublicationUnreachable)?;
            let recovery = self
                .settle_probed_publication(&mut tx, &run, probed, now)
                .await?;
            return Ok((tx, recovery));
        }
        let Some(run) = run else {
            return Ok((tx, Recovery::Start));
        };
        if self.publication_receipt(&mut tx, &run).await?.is_some() {
            tx.rollback().await?;
            return Err(Error::PublicationUnreachable);
        }
        let disposition = match scarlett_runtime::events::lock_run_completion(&mut tx, &run.run.kickoff_id)
            .await?
        {
            Some(receipt) => {
                self.settle_receipt(&mut tx, &run, &receipt, now, observability_enabled)
                    .await?
            }
            None => {
                self.settle_without_receipt(&mut tx, &run, now, "aborted", run_failed(), false)
                    .await?
            }
        };
        Ok((tx, disposition))
    }

    async fn finish_publication(
        &self,
        pool: &PgPool,
        finish: super::super::publication_receipt::Finish,
        probed: Option<ProbedPublication>,
    ) -> Result<Option<ProbedPublication>, Error> {
        use super::super::publication_receipt::Finding;
        let Some(mut probed) = probed else {
            return Ok(None);
        };
        if probed.finding != Finding::Finish {
            return Ok(Some(probed));
        }
        let mut tx = self.begin(pool).await?;
        let run = self.latest(&mut tx).await?;
        let run = run.ok_or(Error::PublicationUnreachable)?;
        if run.run.kickoff_id != probed.run.run.kickoff_id || run.attempt != probed.run.attempt {
            return Err(Error::PublicationUnreachable);
        }
        let receipt = self
            .publication_receipt(&mut tx, &run)
            .await?
            .ok_or(Error::PublicationUnreachable)?;
        if receipt != probed.receipt {
            return Err(Error::PublicationUnreachable);
        }
        tx.rollback().await?;
        let authorization = scarlett_runtime::pg::worker_keys::lock_for_delivery(
            pool, &receipt.effect.project_id, receipt.verifier_enrollment,
        )
        .await?
        .ok_or(Error::PublicationVerifierInactive)?;
        probed.finding = tokio::time::timeout(Duration::from_secs(210), finish(&receipt))
            .await
            .map_err(|_| Error::PublicationUnreachable)?;
        authorization.commit().await?;
        Ok(Some(probed))
    }

    async fn probe_publication(
        &self,
        pool: &PgPool,
        probe: super::super::publication_receipt::Probe,
    ) -> Result<Option<ProbedPublication>, Error> {
        let mut tx = self.begin(pool).await?;
        let Some(run) = self.latest(&mut tx).await? else {
            tx.rollback().await?;
            return Ok(None);
        };
        let Some(receipt) = self.publication_receipt(&mut tx, &run).await? else {
            tx.rollback().await?;
            return Ok(None);
        };
        tx.rollback().await?;
        let finding = probe(&receipt).await;
        Ok(Some(ProbedPublication {
            run,
            receipt,
            finding,
        }))
    }

    async fn publication_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
    ) -> Result<Option<super::super::publication_receipt::Receipt>, Error> {
        if !self.owns_native_owner(run) || !is_open(run) {
            return Ok(None);
        }
        let Some(owner) = run.run.owner_id.as_deref() else {
            return Ok(None);
        };
        let Some(generation) = native_generation(&run.run) else {
            return Ok(None);
        };
        super::super::publication_receipt::load(
            tx, &run.run.kickoff_id, &self.record.id, &self.record.binding_id,
            run.attempt, owner, generation,
        ).await.map_err(|error| match error {
            super::super::publication_receipt::Error::Database(error) => Error::Database(error),
        })
    }

    async fn settle_probed_publication(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        probed: &ProbedPublication,
        now: i64,
    ) -> Result<Recovery, Error> {
        if run.run.kickoff_id != probed.run.run.kickoff_id
            || run.attempt != probed.run.attempt
            || !self.owns_native_owner(run)
            || !is_open(run)
        {
            return Err(Error::PublicationUnreachable);
        }
        let receipt = self
            .publication_receipt(tx, run)
            .await?
            .ok_or(Error::PublicationUnreachable)?;
        if receipt != probed.receipt {
            return Err(Error::PublicationUnreachable);
        }
        self.settle_publication(tx, run, &receipt, probed.finding, now)
            .await
    }

    async fn settle_publication(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        receipt: &super::super::publication_receipt::Receipt,
        finding: super::super::publication_receipt::Finding,
        now: i64,
    ) -> Result<Recovery, Error> {
        use super::super::publication_receipt::{Finding, branch};
        match finding {
            Finding::Finish | Finding::Retry => {
                Err(Error::PublicationUnreachable)
            }
            Finding::Conflict => Err(Error::PublicationConflict),
            Finding::Published => {
                self.verify_claim(tx).await?;
                lock_settling_binding(tx, run).await?;
                scarlett_runtime::events::delete_run_completion(tx, &run.run.kickoff_id).await?;
                let kind = if let Some(effect_id) = receipt.protected_effect_id.as_deref() {
                    let Some(generation) = native_generation(&run.run) else {
                        return Err(Error::OwnershipLost);
                    };
                    if !scarlett_runtime::run_start::checkout::acknowledge_protected_effect(
                        &mut **tx,
                        &self.record.id,
                        generation,
                        effect_id,
                        &receipt.effect.revision,
                    )
                    .await?
                    {
                        return Err(Error::OwnershipLost);
                    }
                    "protected_integration"
                } else {
                    "candidate_branch"
                };
                let publish = scarlett_runtime::events::Publish {
                    kind,
                    repository: &receipt.effect.remote,
                    branch: branch(&receipt.effect.target),
                    commit: &receipt.effect.revision,
                    tree: &receipt.tree,
                };
                scarlett_runtime::events::record_publish_on(
                    &mut **tx, &event_run(&run.run, run.attempt), now, &publish,
                ).await?;
                let end = bare_end(RunOutcome::Complete);
                record_unmetered_end(tx, run, now, history_reason(end.outcome)).await?;
                apply_end(tx, run, run.attempt, now, &end).await?;
                self.verify_claim(tx).await?;
                if retire_stopped_run(tx, run).await? {
                    return Ok(Recovery::Settled);
                }
                Ok(Recovery::Complete(run.run.kickoff_id.clone()))
            }
        }
    }

    async fn settle_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        receipt: &RunCompletion,
        now: i64,
        observability_enabled: bool,
    ) -> Result<Recovery, Error> {
        if !self.owns_native_owner(run)
            || run.run.owner_id.as_deref() != Some(receipt.owner_id.as_str())
            || !is_open(run)
        {
            return Err(Error::OwnershipLost);
        }
        lock_settling_binding(tx, run).await?;
        let usage =
            telemetry_settlement::settle(tx, &run.run, run.attempt, receipt, observability_enabled)
                .await?;
        scarlett_runtime::events::record_run_history(
            tx,
            &run.run,
            receipt.at_ms,
            Some((history_reason(receipt.end().outcome), usage)),
        )
        .await?;
        if !scarlett_runtime::events::delete_run_completion(tx, &run.run.kickoff_id).await? {
            return Err(Error::OwnershipLost);
        }
        let end = receipt.end();
        apply_end(tx, run, run.attempt, receipt.at_ms, &end).await?;
        if retire_stopped_run(tx, run).await? {
            return Ok(Recovery::Settled);
        }
        if end.outcome == RunOutcome::Complete {
            return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
        }
        if end.outcome == RunOutcome::Error && published(tx, run).await? {
            return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
        }
        let code = if end.allowance_spent {
            FailureCode::RunAllowanceSpent
        } else {
            FailureCode::RunFailed
        };
        let terminal =
            end.outcome == RunOutcome::Interrupted || is_terminal_failure(run.attempt, code);
        let message = if end.outcome == RunOutcome::Interrupted {
            RUN_STOPPED
        } else {
            code.metadata().label
        };
        self.acknowledge_failure(tx, run.attempt, now, terminal, code, message)
            .await
    }

    pub(super) async fn settle_unconfirmed_provider(
        &self,
        pool: &PgPool,
        now: i64,
        interrupted: bool,
        message: Option<&str>,
    ) -> Result<Recovery, Error> {
        self.settle_unconfirmed_provider_with(
            pool,
            now,
            interrupted,
            message,
            super::super::publication_receipt::probe,
            super::super::publication_receipt::finish,
        )
        .await
    }

    async fn settle_unconfirmed_provider_with(
        &self,
        pool: &PgPool,
        now: i64,
        interrupted: bool,
        message: Option<&str>,
        probe: super::super::publication_receipt::Probe,
        finish: super::super::publication_receipt::Finish,
    ) -> Result<Recovery, Error> {
        let probed = self.probe_publication(pool, probe).await?;
        if let Some(publication) = probed.as_ref() {
            probed_stage(publication.finding)?;
        }
        let probed = self.finish_publication(pool, finish, probed).await?;
        if let Some(publication) = probed.as_ref() {
            observed(publication.finding)?;
        }
        let mut tx = self.begin(pool).await?;
        let run = self.latest(&mut tx).await?;
        if let Some(probed) = probed.as_ref() {
            let run = run.ok_or(Error::PublicationUnreachable)?;
            let recovery = self
                .settle_probed_publication(&mut tx, &run, probed, now)
                .await?;
            self.verify_claim(&mut tx).await?;
            tx.commit().await?;
            return Ok(recovery);
        }
        let run = run.ok_or(Error::OwnershipLost)?;
        if self.publication_receipt(&mut tx, &run).await?.is_some() {
            tx.rollback().await?;
            return Err(Error::PublicationUnreachable);
        }
        if run.attempt != self.record.attempts
            || run.run.owner_id.as_deref() != Some(self.owner)
            || !is_open(&run)
        {
            return Err(Error::OwnershipLost);
        }
        let reason = if interrupted { "aborted" } else { "error" };
        let message = message.unwrap_or(run_failed());
        let recovery = self
            .settle_without_receipt(&mut tx, &run, now, reason, message, interrupted)
            .await?;
        match recovery {
            Recovery::Settled => {}
            Recovery::Complete(_) => self.verify_claim(&mut tx).await?,
            Recovery::Start | Recovery::OlderComplete => return Err(Error::Unsettled),
        }
        tx.commit().await?;
        Ok(recovery)
    }

    async fn settle_without_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        now: i64,
        unknown_reason: &str,
        message: &str,
        interrupted: bool,
    ) -> Result<Recovery, Error> {
        let attempt = run.attempt;
        let native = self.owns_native_owner(run);
        if native {
            // An accepted phase move revokes its binding. A retry after that
            // commit may acknowledge the exact closed run, never run it again.
            if run.closed_at.is_some() && phase_move_committed(tx, &run.run).await? {
                return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
            }
            lock_settling_binding(tx, run).await?;
        }
        let outcome = if native && interrupted && is_open(run) {
            let end = bare_end(RunOutcome::Interrupted);
            record_unmetered_end(tx, run, now, history_reason(end.outcome)).await?;
            apply_end(tx, run, attempt, now, &end).await?;
            Some(end.outcome)
        } else {
            recover_without_receipt(tx, run, now, native).await?
        };
        if native {
            if outcome.is_none() && is_open(run) {
                record_unmetered_end(tx, run, now, unknown_reason).await?;
                runs::detach_unknown_kickoff(tx, run, now).await?;
                scarlett_runtime::events::audit_unknown_run_end(
                    tx,
                    &event_run(&run.run, attempt),
                    now,
                )
                .await?;
            }
            if retire_stopped_run(tx, run).await? {
                return Ok(Recovery::Settled);
            }
        }
        match outcome {
            Some(RunOutcome::Complete) if native => {
                Ok(Recovery::Complete(run.run.kickoff_id.clone()))
            }
            Some(RunOutcome::Complete) => Ok(Recovery::OlderComplete),
            Some(RunOutcome::Error) | None
                if native && !interrupted && published(tx, run).await? =>
            {
                Ok(Recovery::Complete(run.run.kickoff_id.clone()))
            }
            Some(RunOutcome::Interrupted) => {
                self.acknowledge_run_failure(tx, attempt, now, true, RUN_STOPPED)
                    .await
            }
            Some(_)
                if terminal_failure(attempt)
                    || attempt == self.record.attempts
                    || self.manual_consent_consumed(tx).await? =>
            {
                self.acknowledge_run_failure(tx, attempt, now, terminal_failure(attempt), message)
                    .await
            }
            Some(_) => Ok(Recovery::Start),
            None => {
                self.acknowledge_run_failure(tx, attempt, now, true, message)
                    .await
            }
        }
    }
}

async fn phase_move_committed(tx: &mut Tx<'_>, run: &FactoryOpenRun) -> Result<bool, sqlx::Error> {
    let ingress = format!("phase-outcome:{}:{}", run.binding_id, run.kickoff_id);
    let receipt = super::super::work_item_transition_store::replay(
        tx,
        &run.org_id,
        &run.factory_project_id,
        &ingress,
    )
    .await?;
    Ok(receipt.is_some_and(|r| r["status"] == "accepted" && r["itemId"] == run.work_item_id))
}

async fn published(tx: &mut Tx<'_>, run: &KickoffRun) -> Result<bool, sqlx::Error> {
    let run = &run.run;
    let published = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_items
             WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3
               AND metadata->>'pullRequestRunId'=$4 AND metadata->'phaseOutcome'->>'runId'=$4)",
    )
    .bind(&run.org_id)
    .bind(&run.factory_project_id)
    .bind(&run.work_item_id)
    .bind(&run.kickoff_id)
    .fetch_one(&mut **tx)
    .await?;
    if published {
        tracing::warn!(kickoff = %run.kickoff_id, "run failed after publishing; its card moves on");
    }
    Ok(published)
}

/// Ends the run of an attempt retired in this transaction. Its worker no longer
/// holds the start, so nobody else can: left open, the run would fail the
/// successor as a call of unknown outcome, or hold its card for good. Attempts
/// are retired only because the branch they were built on moved.
pub(in crate::units) async fn end_retired_run(
    tx: &mut Tx<'_>,
    attempt: &crate::units::run_outcome::AttemptIdentity,
    at: i64,
) -> Result<(), Error> {
    let (prefix, _) = attempt.run_id.rsplit_once(':').ok_or(Error::Unsettled)?;
    let lease = LeaseIdentity {
        id: &attempt.pending_start_id,
        org_id: &attempt.org_id,
        factory_project_id: &attempt.factory_project_id,
        owner_id: &attempt.lease_owner,
    };
    let run = runs::lock_kickoff_run(
        tx,
        lease,
        &attempt.binding_id,
        prefix,
        attempt.attempt_ordinal,
    )
    .await?
    .filter(|run| run.run.kickoff_id == attempt.run_id)
    .ok_or(Error::OwnershipLost)?;
    let end = failed_end(FailureClass::MergeConflict);
    apply_end(tx, &run, run.attempt, at, &end).await
}

pub(super) async fn persist_kickoff_completion(
    attempt: &Attempt<'_>,
    pool: &PgPool,
    run: &FactoryOpenRun,
    at: i64,
    end: &RunEnd<'_>,
    meter: &TurnMeter,
) -> Result<(), Error> {
    let telemetry = telemetry_settlement::capture(meter);
    let persist = async || {
        let mut tx = attempt
            .stage_completion(pool, &run.kickoff_id, at, end)
            .await?;
        if let Some(telemetry) = &telemetry {
            telemetry
                .stage(&mut tx, run, attempt.record.attempts, at)
                .await?;
        }
        attempt.verify_claim(&mut tx).await?;
        tx.commit().await.map_err(|error| match error {
            error @ (sqlx::Error::Io(_) | sqlx::Error::Protocol(_)) => Error::ReceiptCommit(error),
            error => Error::Database(error),
        })
    };
    let mut result = persist().await;
    for backoff in [250, 500] {
        if !result.as_ref().is_err_and(retryable_receipt_write) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(backoff)).await;
        result = persist().await;
    }
    match result {
        Err(uncertain @ Error::ReceiptCommit(_)) => match persist().await {
            result @ (Ok(()) | Err(Error::OwnershipLost)) => result,
            _ => Err(uncertain),
        },
        result => result,
    }
}

fn retryable_receipt_write(error: &Error) -> bool {
    let database = match error {
        Error::Database(db)
        | Error::Runs(FactoryOpenRunsError::Database(db))
        | Error::Audit(EventError::Store(db)) => db,
        _ => return false,
    };
    match database {
        sqlx::Error::Io(_) | sqlx::Error::PoolTimedOut => true,
        sqlx::Error::Database(db) => {
            matches!(
                db.code().as_deref(),
                Some("40001" | "40P01" | "55P03" | "57014")
            )
        }
        _ => false,
    }
}

fn terminal_failure(attempt: i64) -> bool {
    is_terminal_failure(attempt, FailureCode::RunFailed)
}

fn is_open(run: &KickoffRun) -> bool {
    run.end_reason.is_none() && run.ended_at.is_none() && run.closed_at.is_none()
}

pub(super) fn event_run(run: &FactoryOpenRun, attempt: i64) -> Run<'_> {
    Run {
        run_id: &run.kickoff_id,
        org_id: &run.org_id,
        factory_project_id: &run.factory_project_id,
        work_item_id: &run.work_item_id,
        role: &run.role,
        attempt,
    }
}

async fn lock_settling_binding(tx: &mut Tx<'_>, run: &KickoffRun) -> Result<(), Error> {
    let result = sqlx::query(
        "SELECT id FROM factory_run_bindings WHERE id::text=$1 AND org_id=$2
           AND factory_project_id=$3 AND work_item_id=$4 AND status='active' FOR UPDATE",
    )
    .bind(&run.run.binding_id)
    .bind(&run.run.org_id)
    .bind(&run.run.factory_project_id)
    .bind(&run.run.work_item_id)
    .execute(&mut **tx)
    .await
    .map_err(Error::Database)?;
    if result.rows_affected() == 0 {
        return Err(Error::OwnershipLost);
    }
    Ok(())
}

async fn retire_stopped_run(tx: &mut Tx<'_>, run: &KickoffRun) -> Result<bool, sqlx::Error> {
    let run = &run.run;
    super::super::work_item_transition_store::retire_stopped_bindings(
        tx,
        &run.org_id,
        &run.factory_project_id,
        &run.work_item_id,
        &[&run.binding_id],
    )
    .await
}

async fn apply_end(
    tx: &mut Tx<'_>,
    run: &KickoffRun,
    attempt: i64,
    at: i64,
    end: &RunEnd<'_>,
) -> Result<(), Error> {
    if !runs::settle_kickoff_run(tx, run, end.outcome.code(), at).await? {
        return Err(Error::OwnershipLost);
    }
    scarlett_runtime::events::audit_run_end(
        tx,
        &event_run(&run.run, attempt),
        at,
        end,
        RunEndWrite::Fresh,
    )
    .await?;
    Ok(())
}

fn history_reason(outcome: RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::Complete => "completed",
        RunOutcome::Error => "error",
        RunOutcome::Interrupted => "aborted",
    }
}

async fn record_unmetered_end(
    tx: &mut Tx<'_>,
    run: &KickoffRun,
    at: i64,
    reason: &str,
) -> Result<(), Error> {
    scarlett_runtime::events::record_run_history(
        tx,
        &run.run,
        at,
        Some((reason, serde_json::json!({"status": "unreported"}))),
    )
    .await?;
    Ok(())
}

async fn recover_without_receipt(
    tx: &mut Tx<'_>,
    run: &KickoffRun,
    now: i64,
    native: bool,
) -> Result<Option<RunOutcome>, Error> {
    let (Some(at), Some(outcome)) = (
        run.ended_at,
        run.end_reason.as_deref().and_then(RunOutcome::from_reason),
    ) else {
        return Ok(None);
    };
    if native {
        record_unmetered_end(tx, run, at, history_reason(outcome)).await?;
        if run.closed_at.is_none() && !runs::close_kickoff_run(tx, run, now).await? {
            return Err(Error::OwnershipLost);
        }
        scarlett_runtime::events::audit_run_end(
            tx,
            &event_run(&run.run, run.attempt),
            at,
            &bare_end(outcome),
            RunEndWrite::PreserveExisting,
        )
        .await?;
    }
    Ok(Some(outcome))
}

fn native_owner(run: &FactoryOpenRun, attempt: i64, claim_generation: i64) -> bool {
    let Some(owner) = run
        .owner_id
        .as_deref()
        .and_then(|owner| owner.strip_prefix("factory:"))
    else {
        return false;
    };
    let mut parts = owner.split(':');
    let Some(worker) = parts.next() else {
        return false;
    };
    if !is_uuid(worker) {
        return false;
    }
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        // Durable owners written before pending-start claims carried only the worker UUID,
        // or a second UUID as their claim token.
        (None, None, None, None) => true,
        (Some(claim), None, None, None) => is_uuid(claim),
        // A current owner is valid only for the kickoff attempt it started and a
        // generation that was actually issued for this pending start.
        (Some(owner_attempt), Some(generation), Some(claim), None) => {
            parse_positive_counter(owner_attempt) == Some(attempt)
                && parse_positive_counter(generation)
                    .is_some_and(|generation| generation <= claim_generation)
                && is_uuid(claim)
        }
        _ => false,
    }
}

impl Attempt<'_> {
    fn owns_native_owner(&self, run: &KickoffRun) -> bool {
        let Some(claim_generation) = current_claim_generation(self.owner, self.record.attempts)
        else {
            return false;
        };
        native_owner(&run.run, run.attempt, claim_generation)
            && native_generation(&run.run).is_none_or(|generation| {
                generation < claim_generation || run.run.owner_id.as_deref() == Some(self.owner)
            })
    }
}

fn current_claim_generation(owner: &str, attempt: i64) -> Option<i64> {
    let token = owner.strip_prefix("factory:")?;
    let mut parts = token.split(':');
    let worker = parts.next()?;
    let owner_attempt = parse_positive_counter(parts.next()?)?;
    let generation = parse_positive_counter(parts.next()?)?;
    let nonce = parts.next()?;
    (parts.next().is_none()
        && is_uuid(worker)
        && owner_attempt > 0
        && owner_attempt == attempt
        && generation > 0
        && is_uuid(nonce))
    .then_some(generation)
}

fn is_uuid(value: &str) -> bool {
    uuid::Uuid::try_parse(value).is_ok()
}
fn native_generation(run: &FactoryOpenRun) -> Option<i64> {
    let owner = run.owner_id.as_deref()?.strip_prefix("factory:")?;
    let mut parts = owner.split(':');
    parts.next()?;
    parts.next()?;
    let generation = parse_positive_counter(parts.next()?)?;
    let claim = parts.next()?;
    (parts.next().is_none() && is_uuid(claim)).then_some(generation)
}

fn parse_positive_counter(value: &str) -> Option<i64> {
    if value.is_empty()
        || !value.bytes().all(|byte| byte.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return None;
    }
    value.parse::<i64>().ok().filter(|number| *number > 0)
}

fn failed_end(class: FailureClass) -> RunEnd<'static> {
    RunEnd {
        failure: Some(class),
        ..bare_end(RunOutcome::Error)
    }
}

fn bare_end(outcome: RunOutcome) -> RunEnd<'static> {
    RunEnd {
        outcome,
        failure: None,
        model: None,
        usage: None,
        allowance_spent: false,
    }
}

#[cfg(test)]
#[path = "dispatch-kickoff-settlement-tests.rs"]
mod tests;
