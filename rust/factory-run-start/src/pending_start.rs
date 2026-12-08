//! Port of `#dispatchPendingStart` (dispatcher.js:2566-2656): the lease-guarded run-start leg for one
//! pending start. The store owns the `pending_start` lease and the binding rows; the effects own the
//! audit writes; the session source and run host own the live harness session. Retry scheduling and
//! the failure classification come from `mastra-contracts`.

use mastra_contracts::factory_dispatch_errors::{
    FailureCode, is_terminal_failure, retry_at_ms, sanitize_dispatch_error,
};
use serde_json::Value;

use crate::StartError;
use crate::kickoff::{KickoffRecord, run_kickoff};
use crate::request_context::{ContextInput, factory_request_context};
use crate::run_watch::{self, RunWatch, WatchConfig};
use crate::session::{EndReason, Owner, RunBinding, RunHost, SessionSource};

/// The `label` `#dispatchPendingStart` gives its watch.
const WATCH_LABEL: &str = "Factory kickoff run";

/// The `pending_start` row the leg claims. `message: None` is a start with nothing to kick off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingStart {
    pub id: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub binding_id: String,
    pub message: Option<String>,
    pub kickoff_key: String,
    pub attempts: i64,
}

/// An active `run_binding` joined to its work item (`listRunBindings` + `storage.get`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveBinding {
    pub run: RunBinding,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub role: String,
    /// `item.title`, recorded as the run's work-item name.
    pub title: Option<String>,
    /// `item.sessions[role].startedBy`.
    pub started_by: Option<String>,
}

/// The retry the dispatcher schedules (`failPendingStart`). The store stamps `now` and the lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFailure {
    pub available_at_ms: i64,
    pub last_error: String,
    pub failure_code: FailureCode,
    pub terminal: bool,
}

/// `reportRunEnd` for a run that failed terminally (`outcome: {status: "failed", ...}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEndFailure {
    pub binding: ActiveBinding,
    pub started_by: String,
    pub since_ms: i64,
    pub failure_code: FailureCode,
    pub reason: String,
}

/// `recordRunStart`'s inputs: the kickoff's run id, who approved it, and the run's end as observed.
#[derive(Debug)]
pub struct RunStart<'a> {
    pub binding: &'a ActiveBinding,
    pub kickoff_id: String,
    pub started_by: &'a str,
    pub observed_end: Option<EndReason>,
}

/// The `pending_start` storage the leg reads and settles. `take_renewal_failure` is the error the
/// lease renewal recorded while the effect ran (`withLease`'s `renewalFailure`), taken once.
pub trait PendingStartStore: Send {
    /// `listRunBindings(...)` for the record's project, active rows only, joined to the work item.
    /// `None` when the binding is unavailable or revoked.
    fn active_binding(
        &mut self,
        record: &PendingStart,
    ) -> impl Future<Output = Result<Option<ActiveBinding>, StartError>> + Send;

    /// `#autoApprovedExitTool`: the exit tool the board approves without a person, if any.
    fn auto_approved_tool(
        &mut self,
        binding: &ActiveBinding,
    ) -> impl Future<Output = Result<Option<String>, StartError>> + Send;

    fn take_renewal_failure(&mut self) -> Option<String>;

    /// `completePendingStart`: `false` when this dispatcher no longer holds the lease.
    fn complete(
        &mut self,
        record: &PendingStart,
    ) -> impl Future<Output = Result<bool, StartError>> + Send;

    /// `failPendingStart`.
    fn fail(
        &mut self,
        record: &PendingStart,
        failure: PendingFailure,
    ) -> impl Future<Output = Result<(), StartError>> + Send;
}

/// The audit writes the run leg makes. Both are no-ops when the dispatcher has no audit store.
pub trait RunEffects: Send {
    /// `#recordRunStart`.
    fn record_run_start<H: RunHost>(
        &mut self,
        host: &mut H,
        start: &RunStart<'_>,
    ) -> impl Future<Output = Result<(), StartError>> + Send;

    /// `reportRunEnd(...)`, fire-and-forget: the dispatcher never waits on it, and the host logs
    /// its own failure.
    fn report_run_end(&mut self, failure: RunEndFailure);
}

/// `#dispatchPendingStart(record, now)`: run the lease-guarded leg, then complete the start or fail
/// it with the retry the dispatcher schedules. `now_ms` is the dispatcher's clock for `retryAt`;
/// `timeout_ms` is the run's observation timeout.
pub async fn dispatch_pending_start<S, E, R>(
    store: &mut S,
    effects: &mut E,
    sessions: &mut R,
    record: &PendingStart,
    now_ms: i64,
    timeout_ms: u64,
) -> Result<(), StartError>
where
    S: PendingStartStore,
    E: RunEffects,
    R: SessionSource,
{
    match lease_guarded(store, effects, sessions, record, timeout_ms).await {
        Ok(()) => Ok(()),
        // `FactoryRunStopped` settles the start without a retry and without a failure record.
        Err(StartError::Stopped) => {
            store.complete(record).await?;
            Ok(())
        }
        Err(error) => {
            let failure_code = failure_code(&error);
            let last_error = sanitized_message(&error)?;
            store
                .fail(
                    record,
                    PendingFailure {
                        available_at_ms: retry_at_ms(now_ms, record.attempts),
                        last_error,
                        failure_code,
                        terminal: is_terminal_failure(record.attempts, failure_code),
                    },
                )
                .await
        }
    }
}

/// `withLease(renew, effect)` then `completePendingStart`. An effect error wins over a renewal
/// failure, and a renewal failure is only raised once the effect has returned.
async fn lease_guarded<S, E, R>(
    store: &mut S,
    effects: &mut E,
    sessions: &mut R,
    record: &PendingStart,
    timeout_ms: u64,
) -> Result<(), StartError>
where
    S: PendingStartStore,
    E: RunEffects,
    R: SessionSource,
{
    run_effect(store, effects, sessions, record, timeout_ms).await?;
    if let Some(message) = store.take_renewal_failure() {
        return Err(StartError::unknown(message));
    }
    if store.complete(record).await? {
        Ok(())
    } else {
        Err(StartError::unknown(
            "Factory kickoff lease was lost before completion.",
        ))
    }
}

/// The body under the lease: resolve the binding and its owner, open the live session, kick it off,
/// record the start, then settle the run.
async fn run_effect<S, E, R>(
    store: &mut S,
    effects: &mut E,
    sessions: &mut R,
    record: &PendingStart,
    timeout_ms: u64,
) -> Result<(), StartError>
where
    S: PendingStartStore,
    E: RunEffects,
    R: SessionSource,
{
    let Some(message) = &record.message else {
        return Ok(());
    };
    let Some(binding) = store.active_binding(record).await? else {
        return Err(StartError::failed(
            FailureCode::SessionUnavailable,
            "Prepared Factory binding is unavailable or revoked.",
        ));
    };
    let Some(started_by) = binding.started_by.as_deref() else {
        return Err(StartError::unknown(format!(
            "Factory binding {} has no authenticated session owner.",
            binding.run.id
        )));
    };
    let owner = Owner {
        user_id: started_by.to_owned(),
        org_id: record.org_id.clone(),
    };
    sessions.prime_credentials(&owner).await?;
    let mut session = sessions.require_session(&binding.run, &owner).await?;
    let context = session.session_context();
    let request_context = factory_request_context(&ContextInput {
        user_id: started_by,
        org_id: &record.org_id,
        session_id: &binding.run.session_id,
        thread_id: &binding.run.thread_id,
        resource_id: &binding.run.resource_id,
        state: context.state,
        identity_id: &context.identity_id,
        owner_id: &context.owner_id,
        model_id: context.model_id.as_deref(),
        workspace: context.workspace,
    });
    let since_ms = session.now_ms();
    let auto_approved_tool = store.auto_approved_tool(&binding).await?;
    let mut watch = RunWatch::new(WatchConfig {
        label: WATCH_LABEL.to_owned(),
        timeout_ms,
        auto_approved_tool,
    });
    let live = LiveRun {
        binding: &binding,
        started_by,
        kickoff: KickoffRecord {
            id: record.id.clone(),
            message: message.clone(),
            kickoff_key: record.kickoff_key.clone(),
            attempts: record.attempts,
        },
        request_context,
        since_ms,
    };
    let verdict = kickoff_and_settle(effects, &mut session, &mut watch, &live).await;
    run_watch::close(&mut session, &mut watch);
    verdict
}

/// The values the run needs once its live session is open.
struct LiveRun<'a> {
    binding: &'a ActiveBinding,
    started_by: &'a str,
    kickoff: KickoffRecord,
    request_context: Value,
    since_ms: i64,
}

/// The kickoff, the run-start record, then the run's verdict. A failed verdict is reported when it
/// will not be retried; a stop and a run that already ended in error are not.
async fn kickoff_and_settle<E: RunEffects, H: RunHost>(
    effects: &mut E,
    host: &mut H,
    watch: &mut RunWatch,
    live: &LiveRun<'_>,
) -> Result<(), StartError> {
    let verdict = run_kickoff(
        host,
        watch,
        &live.kickoff,
        &live.request_context,
        async |host: &mut H, watch: &RunWatch, kickoff_id: &str| {
            effects
                .record_run_start(
                    host,
                    &RunStart {
                        binding: live.binding,
                        kickoff_id: kickoff_id.to_owned(),
                        started_by: live.started_by,
                        observed_end: watch.end_reason().cloned(),
                    },
                )
                .await
        },
    )
    .await?;
    if let Err(error) = &verdict
        && is_reportable(error, live.kickoff.attempts)
    {
        effects.report_run_end(RunEndFailure {
            binding: live.binding.clone(),
            started_by: live.started_by.to_owned(),
            since_ms: live.since_ms,
            failure_code: failure_code(error),
            reason: sanitized_message(error)?,
        });
    }
    verdict
}

/// `#reportingRunEnd`'s guard: skip `RunEndedInError` and `FactoryDecisionSuperseded` (a stop),
/// then report only a failure that will not be retried.
fn is_reportable(error: &StartError, attempts: i64) -> bool {
    match error {
        StartError::Failed {
            ended_in_error: true,
            ..
        }
        | StartError::Stopped => false,
        StartError::Failed { code, .. } => is_terminal_failure(attempts, *code),
        StartError::Unknown(_) => is_terminal_failure(attempts, FailureCode::Unknown),
    }
}

/// `factoryDispatchFailureCode`: a dispatch error's code, or `unknown` for anything else.
fn failure_code(error: &StartError) -> FailureCode {
    match error {
        StartError::Failed { code, .. } => *code,
        StartError::Unknown(_) | StartError::Stopped => FailureCode::Unknown,
    }
}

fn error_message(error: &StartError) -> &str {
    match error {
        StartError::Failed { message, .. } | StartError::Unknown(message) => message.as_str(),
        StartError::Stopped => "",
    }
}

/// `sanitizeDispatchError(error)`.
fn sanitized_message(error: &StartError) -> Result<String, StartError> {
    sanitize_dispatch_error(error_message(error))
        .map_err(|error| StartError::unknown(error.to_string()))
}
