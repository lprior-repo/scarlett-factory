use factory_run_start::kickoff::kickoff_run_id;
use factory_run_start::pending_start::PendingStart;
use mastra_contracts::factory_dispatch_errors::{FailureCode, is_terminal_failure, retry_at_ms};
use mastra_pg::factory_dispatch_leases::{
    LeaseIdentity, PendingClaimUpdate, begin_claim_transaction, update_pending_claim,
};
use mastra_pg::factory_open_runs::{self as runs, FactoryOpenRun, FactoryOpenRunsError, KickoffRun};
use scarlett_events_rs::{EventError, Run, RunCompletion, RunEnd, RunEndWrite, RunOutcome};
use sqlx::{PgPool, Postgres, Transaction};
use std::time::Duration;

use super::{TurnMeter, telemetry_settlement};

pub(super) struct Attempt<'a> {
    pub(super) record: &'a PendingStart,
    pub(super) owner: &'a str,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum Error {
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
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Recovery {
    Start,
    Complete(String),
    LegacyComplete,
    Settled,
}

type Tx<'a> = Transaction<'a, Postgres>;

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
        runs::open_kickoff_run(&mut tx, run, now).await?;
        scarlett_events_rs::audit_run_start(&mut tx, &event_run(run, self.record.attempts), now).await?;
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
        scarlett_events_rs::save_run_completion(&mut tx, run_id, self.owner, at, end).await?;
        Ok(tx)
    }

    pub(super) async fn heartbeat(&self, pool: &PgPool, run_id: &str, at: i64) -> Result<(), Error> {
        let mut tx = self.begin(pool).await?;
        if !runs::heartbeat_kickoff_run(&mut tx, run_id, self.owner, at).await? {
            return Err(Error::OwnershipLost);
        }
        self.verify_claim(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn acknowledge_failure(
        &self,
        tx: &mut Tx<'_>,
        run_attempt: i64,
        now: i64,
        terminal: bool,
    ) -> Result<Recovery, Error> {
        if !update_pending_claim(
            tx,
            self.lease(),
            &self.record.binding_id,
            self.record.attempts,
            PendingClaimUpdate::Fail {
                terminal,
                retry_at_ms: retry_at_ms(now, run_attempt),
                run_attempt,
            },
        )
        .await?
        {
            return Err(Error::OwnershipLost);
        }
        Ok(Recovery::Settled)
    }

    pub(super) async fn resume<'a>(
        &self,
        pool: &'a PgPool,
        now: i64,
        observability_enabled: bool,
    ) -> Result<(Tx<'a>, Recovery), Error> {
        let mut tx = self.begin(pool).await?;
        let Some(run) = self.latest(&mut tx).await? else {
            return Ok((tx, Recovery::Start));
        };
        let disposition = match scarlett_events_rs::lock_run_completion(&mut tx, &run.run.kickoff_id).await? {
            Some(receipt) => self.settle_receipt(&mut tx, &run, &receipt, now, observability_enabled).await?,
            None => self.settle_without_receipt(&mut tx, &run, now).await?,
        };
        Ok((tx, disposition))
    }

    async fn settle_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        receipt: &RunCompletion,
        now: i64,
        observability_enabled: bool,
    ) -> Result<Recovery, Error> {
        if !native_owner(&run.run)
            || run.run.owner_id.as_deref() != Some(receipt.owner_id.as_str())
            || !is_open(run)
        {
            return Err(Error::OwnershipLost);
        }
        telemetry_settlement::settle(tx, &run.run, run.attempt, receipt, observability_enabled).await?;
        if !scarlett_events_rs::delete_run_completion(tx, &run.run.kickoff_id).await? {
            return Err(Error::OwnershipLost);
        }
        let end = receipt.end();
        apply_end(tx, run, run.attempt, receipt.at_ms, &end).await?;
        if end.outcome == RunOutcome::Complete {
            return Ok(Recovery::Complete(run.run.kickoff_id.clone()));
        }
        let terminal = end.outcome == RunOutcome::Interrupted || terminal_failure(run.attempt);
        self.acknowledge_failure(tx, run.attempt, now, terminal).await
    }

    async fn settle_without_receipt(
        &self,
        tx: &mut Tx<'_>,
        run: &KickoffRun,
        now: i64,
    ) -> Result<Recovery, Error> {
        let attempt = run.attempt;
        let outcome = recover_without_receipt(tx, run, now).await?;
        match outcome {
            Some(RunOutcome::Complete) if native_owner(&run.run) => {
                Ok(Recovery::Complete(run.run.kickoff_id.clone()))
            }
            Some(RunOutcome::Complete) => Ok(Recovery::LegacyComplete),
            Some(RunOutcome::Interrupted) => self.acknowledge_failure(tx, attempt, now, true).await,
            Some(_) if terminal_failure(attempt) || attempt == self.record.attempts => {
                self.acknowledge_failure(tx, attempt, now, terminal_failure(attempt)).await
            }
            Some(_) => Ok(Recovery::Start),
            None => {
                if is_open(run) && native_owner(&run.run) {
                    runs::detach_unknown_kickoff(tx, run, now).await?;
                }
                self.acknowledge_failure(tx, attempt, now, true).await
            }
        }
    }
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
        let mut tx = attempt.stage_completion(pool, &run.kickoff_id, at, end).await?;
        if let Some(telemetry) = &telemetry {
            telemetry.stage(&mut tx, run, attempt.record.attempts, at).await?;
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
        Err(uncertain @ Error::ReceiptCommit(_)) => {
            match persist().await {
                result @ (Ok(()) | Err(Error::OwnershipLost)) => result,
                _ => Err(uncertain),
            }
        }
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
            matches!(db.code().as_deref(), Some("40001" | "40P01" | "55P03" | "57014"))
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
    scarlett_events_rs::audit_run_end(
        tx,
        &event_run(&run.run, attempt),
        at,
        end,
        RunEndWrite::Fresh,
    )
    .await?;
    Ok(())
}

async fn recover_without_receipt(
    tx: &mut Tx<'_>,
    run: &KickoffRun,
    now: i64,
) -> Result<Option<RunOutcome>, Error> {
    let (Some(at), Some(outcome)) = (
        run.ended_at,
        run.end_reason.as_deref().and_then(RunOutcome::from_reason),
    ) else {
        return Ok(None);
    };
    if native_owner(&run.run) {
        if run.closed_at.is_none() && !runs::close_kickoff_run(tx, run, now).await? {
            return Err(Error::OwnershipLost);
        }
        scarlett_events_rs::audit_run_end(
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

fn native_owner(run: &FactoryOpenRun) -> bool {
    run.owner_id.as_deref().and_then(|owner| owner.strip_prefix("factory:")).is_some_and(|owner| {
        match owner.split_once(':') {
            Some((worker, claim)) => uuid::Uuid::try_parse(worker).is_ok() && uuid::Uuid::try_parse(claim).is_ok(),
            None => uuid::Uuid::try_parse(owner).is_ok(),
        }
    })
}

fn bare_end(outcome: RunOutcome) -> RunEnd<'static> {
    RunEnd {
        outcome,
        failure: None,
        model: None,
        usage: None,
    }
}

#[cfg(test)]
#[path = "factory-dispatch-kickoff-settlement-tests.rs"]
mod tests;
