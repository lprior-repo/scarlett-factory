use scarlett_core::contracts::factory_dispatch_errors::{
    FailureCode, is_terminal_failure, retry_at_ms, sanitize_dispatch_error,
};
use serde_json::Value;

use crate::run_start::StartError;
use crate::run_start::kickoff::{KickoffRecord, run_kickoff};
use crate::run_start::run_watch::{self, RunWatch, WatchConfig};
use crate::run_start::session::{EndReason, Owner, RunBinding, RunHost, SessionSource};
use scarlett_core::request_context::{ContextInput, factory_request_context};

const WATCH_LABEL: &str = "Factory kickoff run";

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveBinding {
    pub run: RunBinding,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    pub role: String,
    pub title: Option<String>,
    pub started_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingFailure {
    pub available_at_ms: i64,
    pub last_error: String,
    pub failure_code: FailureCode,
    pub terminal: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunEndFailure {
    pub binding: ActiveBinding,
    pub started_by: String,
    pub since_ms: i64,
    pub failure_code: FailureCode,
    pub reason: String,
}

#[derive(Debug)]
pub struct RunStart<'a> {
    pub binding: &'a ActiveBinding,
    pub kickoff_id: String,
    pub started_by: &'a str,
    pub observed_end: Option<EndReason>,
}

pub trait PendingStartStore: Send {
    fn active_binding(
        &mut self,
        record: &PendingStart,
    ) -> impl Future<Output = Result<Option<ActiveBinding>, StartError>> + Send;

    fn auto_approved_tool(
        &mut self,
        binding: &ActiveBinding,
    ) -> impl Future<Output = Result<Option<String>, StartError>> + Send;

    fn take_renewal_failure(&mut self) -> Option<String>;

    fn complete(
        &mut self,
        record: &PendingStart,
    ) -> impl Future<Output = Result<bool, StartError>> + Send;

    fn fail(
        &mut self,
        record: &PendingStart,
        failure: PendingFailure,
    ) -> impl Future<Output = Result<(), StartError>> + Send;
}

pub trait RunEffects: Send {
    fn record_run_start<H: RunHost>(
        &mut self,
        host: &mut H,
        start: &RunStart<'_>,
    ) -> impl Future<Output = Result<(), StartError>> + Send;

    fn report_run_end(&mut self, failure: RunEndFailure);
}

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

struct LiveRun<'a> {
    binding: &'a ActiveBinding,
    started_by: &'a str,
    kickoff: KickoffRecord,
    request_context: Value,
    since_ms: i64,
}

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

fn sanitized_message(error: &StartError) -> Result<String, StartError> {
    sanitize_dispatch_error(error_message(error))
        .map_err(|error| StartError::unknown(error.to_string()))
}
