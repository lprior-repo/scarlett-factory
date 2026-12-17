use factory_run_start::kickoff::kickoff_run_id;
use factory_run_start::pending_start::PendingStart;
use mastra_pg::factory_dispatch_leases::LeaseIdentity;
use mastra_pg::factory_open_runs::{self as runs, FactoryOpenRun, FactoryOpenRunsError, KickoffRun};
use scarlett_events_rs::{EventError, Run, RunCompletion, RunEnd, RunEndWrite, RunOutcome};
use sqlx::{PgPool, Postgres, Transaction};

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
    Failed,
}

type Tx<'a> = Transaction<'a, Postgres>;

pub(super) struct PendingSettlement {
    pub(super) run: FactoryOpenRun,
    pub(super) attempt: i64,
    pub(super) completion: Option<RunCompletion>,
    outcome: Option<RunOutcome>,
}

impl PendingSettlement {
    pub(super) fn next(self, current_attempt: i64) -> Recovery {
        let Self {
            run,
            attempt,
            completion,
            outcome,
        } = self;
        let outcome = completion.map_or(outcome, |receipt| Some(receipt.end().outcome));
        match outcome {
            Some(RunOutcome::Complete) => Recovery::Complete(run.kickoff_id),
            Some(_) if attempt == current_attempt => Recovery::Failed,
            _ => Recovery::Start,
        }
    }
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

    async fn begin<'a>(&self, pool: &'a PgPool) -> Result<Tx<'a>, Error> {
        let mut tx = pool.begin().await?;
        if !runs::lock_kickoff_lease(
            &mut tx,
            self.lease(),
            &self.record.binding_id,
            self.record.attempts,
        )
        .await?
        {
            return Err(Error::OwnershipLost);
        }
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

    pub(super) async fn resume<'a>(
        &self,
        pool: &'a PgPool,
        now: i64,
    ) -> Result<(Tx<'a>, Option<PendingSettlement>), Error> {
        let mut tx = self.begin(pool).await?;
        let Some(run) = self.latest(&mut tx).await? else {
            return Ok((tx, None));
        };
        let attempt = run.attempt;
        if let Some(completion) =
            scarlett_events_rs::take_run_completion(&mut tx, &run.run.kickoff_id).await?
        {
            if run.run.owner_id.as_deref() != Some(completion.owner_id.as_str()) || !is_open(&run) {
                return Err(Error::OwnershipLost);
            }
            apply_end(&mut tx, &run, attempt, completion.at_ms, &completion.end()).await?;
            return Ok((
                tx,
                Some(PendingSettlement {
                    run: run.run,
                    attempt,
                    completion: Some(completion),
                    outcome: None,
                }),
            ));
        }
        let current = attempt == self.record.attempts;
        let outcome = recover_without_receipt(&mut tx, &run, attempt, current, now).await?;
        if current && outcome.is_none() {
            return Err(Error::Unsettled);
        }
        Ok((
            tx,
            Some(PendingSettlement {
                run: run.run,
                attempt,
                completion: None,
                outcome,
            }),
        ))
    }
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
    attempt: i64,
    current: bool,
    now: i64,
) -> Result<Option<RunOutcome>, Error> {
    if let (Some(at), Some(outcome)) = (
        run.ended_at,
        run.end_reason.as_deref().and_then(RunOutcome::from_reason),
    ) {
        let end = bare_end(outcome);
        if run.closed_at.is_none() && !runs::close_kickoff_run(tx, run, now).await? {
            return Err(Error::OwnershipLost);
        }
        scarlett_events_rs::audit_run_end(
            tx,
            &event_run(&run.run, attempt),
            at,
            &end,
            RunEndWrite::PreserveExisting,
        )
        .await?;
        return Ok(Some(outcome));
    }
    let audited_owner = run
        .run
        .owner_id
        .as_deref()
        .is_some_and(|id| id.starts_with("factory:"));
    if !current && is_open(run) && audited_owner {
        let end = bare_end(RunOutcome::Interrupted);
        apply_end(tx, run, attempt, now, &end).await?;
        return Ok(Some(end.outcome));
    }
    Ok(None)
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
