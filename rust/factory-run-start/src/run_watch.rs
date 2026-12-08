//! Port of `watchRun` (dispatcher.js:127-256) as used by the kickoff path (no `storedRunEnd`,
//! no `onAgentEnd`): it tracks one run from its events and provides `wait`, `arm`, and `settle`.

use std::sync::LazyLock;

use mastra_contracts::factory_dispatch_errors::FailureCode;
use regex::Regex;
use serde_json::Value;

use crate::StartError;
use crate::session::{AutoApproving, EndReason, RunError, RunHost, WatchEvent};

/// `MAX_PLAN_APPROVALS`.
const MAX_PLAN_APPROVALS: u32 = 3;
/// `RESUME_CLAIM_RETRIES`.
const RESUME_CLAIM_RETRIES: u32 = 5;
/// `RESUME_CLAIM_RETRY_MS`; retry `n` waits `RESUME_CLAIM_RETRY_MS * 2^n`.
const RESUME_CLAIM_RETRY_MS: u64 = 500;
/// `RUN_REGISTRY_HEARTBEAT_MS`.
const RUN_REGISTRY_HEARTBEAT_MS: u64 = 600_000;
const MS_PER_HOUR: f64 = 36e5;
const RESUME_ALREADY_CLAIMED: &str = "AGENT_RESUME_ALREADY_CLAIMED";
const CREDENTIAL_RESOLUTION_FAILURE: &str = "tenant model credential policy could not be resolved";
const NO_AUTHENTICATED_USER: &str = "the request has no authenticated user";

/// The watch's inputs. `auto_approved_tool` is the exit tool the board approves without a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchConfig {
    pub label: String,
    pub timeout_ms: u64,
    pub auto_approved_tool: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parked {
    tool_name: String,
    tool_call_id: String,
}

/// Per-run state `watchRun` keeps between events.
#[derive(Debug)]
pub struct RunWatch {
    config: WatchConfig,
    ended: bool,
    end_reason: Option<EndReason>,
    started: bool,
    run_error: Option<RunError>,
    om_failure: Option<String>,
    parked: Option<Parked>,
    approvals: u32,
    announced: Vec<String>,
}

impl RunWatch {
    pub fn new(config: WatchConfig) -> Self {
        Self {
            config,
            ended: false,
            end_reason: None,
            started: false,
            run_error: None,
            om_failure: None,
            parked: None,
            approvals: 0,
            announced: Vec::new(),
        }
    }

    /// `arm`: wait for the next agent end, clearing what the previous run left. A park survives.
    pub fn arm(&mut self) {
        self.ended = false;
        self.end_reason = None;
        self.started = false;
        self.run_error = None;
        self.om_failure = None;
    }

    pub fn end_reason(&self) -> Option<&EndReason> {
        self.end_reason.as_ref()
    }

    /// The subscriber body (dispatcher.js:150-175): record the event; forward auto-approving changes.
    fn observe(&mut self, host: &mut impl RunHost, event: WatchEvent) {
        match event {
            WatchEvent::AgentStart => self.started = true,
            WatchEvent::AgentEnd(reason) => {
                self.end_reason = Some(reason);
                self.ended = true;
            }
            WatchEvent::Error(error) => self.run_error = error,
            WatchEvent::OmFailure(error) => {
                if let Some(error) = error {
                    self.om_failure = Some(error);
                }
            }
            WatchEvent::ToolSuspended {
                tool_name,
                tool_call_id,
            } => {
                if self.config.auto_approved_tool.as_deref() == Some(tool_name.as_str()) {
                    self.announced.push(tool_call_id.clone());
                    host.auto_approving(AutoApproving::Add(tool_call_id.clone()));
                }
                self.parked = Some(Parked {
                    tool_name,
                    tool_call_id,
                });
            }
            WatchEvent::ToolSuspensionCancelled { tool_call_id } => {
                if self
                    .parked
                    .as_ref()
                    .is_some_and(|parked| parked.tool_call_id == tool_call_id)
                {
                    self.parked = None;
                }
            }
        }
    }

    /// The park the auto-approved exit tool holds, taken for one approval round.
    fn take_auto_approval(&mut self) -> Option<String> {
        let auto = self.config.auto_approved_tool.as_deref()?;
        if self.parked.as_ref()?.tool_name != auto {
            return None;
        }
        self.parked.take().map(|parked| parked.tool_call_id)
    }
}

/// Feed every event the host has buffered without waiting.
async fn drain(host: &mut impl RunHost, watch: &mut RunWatch) {
    while let Some(event) = host.next_event(0).await {
        watch.observe(host, event);
    }
}

/// `waitForAgentEndOrTimeout`: `true` once the agent ends, `false` when `ms` elapse first.
async fn wait_for_end(host: &mut impl RunHost, watch: &mut RunWatch, ms: u64) -> bool {
    let until = host
        .now_ms()
        .saturating_add(i64::try_from(ms).unwrap_or(i64::MAX));
    loop {
        if watch.ended {
            return true;
        }
        let left = until - host.now_ms();
        if left <= 0 {
            return false;
        }
        match host.next_event(u64::try_from(left).unwrap_or(0)).await {
            Some(event) => watch.observe(host, event),
            None => return watch.ended,
        }
    }
}

/// `wait()`: `Ok(true)` when the agent ended; `Ok(false)` when the run stopped being active without
/// ending (the stored-run branch is not on the kickoff path); `run_overdue` past the timeout.
pub async fn wait(host: &mut impl RunHost, watch: &mut RunWatch) -> Result<bool, StartError> {
    let timeout_ms = i64::try_from(watch.config.timeout_ms).unwrap_or(i64::MAX);
    let deadline = host.now_ms().saturating_add(timeout_ms);
    while host.now_ms() < deadline {
        let remaining = u64::try_from(deadline - host.now_ms()).unwrap_or(0);
        let heartbeat = RUN_REGISTRY_HEARTBEAT_MS.min(remaining);
        if wait_for_end(host, watch, heartbeat).await {
            return Ok(true);
        }
        if !host.run_still_active() {
            return Ok(false);
        }
    }
    Err(StartError::failed(
        FailureCode::RunOverdue,
        format!(
            "{} is still in flight after {} hours and needs a person.",
            watch.config.label,
            (watch.config.timeout_ms as f64 / MS_PER_HOUR).round()
        ),
    ))
}

/// `close()`: remove every auto-approving id this watch announced.
pub fn close(host: &mut impl RunHost, watch: &mut RunWatch) {
    for tool_call_id in std::mem::take(&mut watch.announced) {
        host.auto_approving(AutoApproving::Remove(tool_call_id));
    }
}

/// `settle()`: answer the auto-approved exit tool while the run parks on it (at most
/// `MAX_PLAN_APPROVALS`), then turn the run's end into its verdict.
pub async fn settle(
    host: &mut impl RunHost,
    watch: &mut RunWatch,
    request_context: &Value,
) -> Result<(), StartError> {
    let mut observed = wait(host, watch).await?;
    while let Some(tool_call_id) = watch.take_auto_approval() {
        if watch.approvals >= MAX_PLAN_APPROVALS {
            host.abort();
            return Err(StartError::failed(
                FailureCode::PlanApprovalLimit,
                format!(
                    "{} resubmitted its plan more than {MAX_PLAN_APPROVALS} times and was stopped.",
                    watch.config.label
                ),
            ));
        }
        watch.approvals += 1;
        let resumed = resume(host, watch, &tool_call_id, request_context).await;
        host.auto_approving(AutoApproving::Remove(tool_call_id));
        resumed?;
        observed = wait(host, watch).await?;
    }
    if !observed {
        return Err(StartError::failed(
            FailureCode::RunTerminalEventMissing,
            format!(
                "{} terminal event was not observed before timeout.",
                watch.config.label
            ),
        ));
    }
    match watch.end_reason.clone() {
        Some(EndReason::Error) => Err(run_error_failure(
            &watch.config.label,
            watch.run_error.as_ref(),
        )),
        Some(EndReason::Aborted) => {
            if host.stop_requested().await {
                return Err(StartError::Stopped);
            }
            Err(aborted_failure(
                &watch.config.label,
                watch.om_failure.as_deref(),
            ))
        }
        Some(EndReason::Other(_)) | None => Ok(()),
    }
}

/// One approval round: answer the parked call, retrying while core reports the resume as claimed.
async fn resume(
    host: &mut impl RunHost,
    watch: &mut RunWatch,
    tool_call_id: &str,
    request_context: &Value,
) -> Result<(), StartError> {
    let mut attempt: u32 = 0;
    loop {
        watch.arm();
        host.respond_approved(tool_call_id, request_context).await?;
        drain(host, watch).await;
        let Some(error) = watch.run_error.clone() else {
            return Ok(());
        };
        if watch.started || watch.end_reason.is_some() {
            return Ok(());
        }
        if error.id.as_deref() != Some(RESUME_ALREADY_CLAIMED) || attempt >= RESUME_CLAIM_RETRIES {
            return Err(run_error_failure(&watch.config.label, Some(&error)));
        }
        host.sleep_ms(RESUME_CLAIM_RETRY_MS << attempt).await;
        attempt += 1;
    }
}

/// `runErrorFailure`.
pub fn run_error_failure(label: &str, error: Option<&RunError>) -> StartError {
    let cause = error.map_or("", |error| error.message.trim());
    if cause.is_empty() {
        return StartError::Failed {
            code: FailureCode::RunFailed,
            message: format!("{label} ended in error."),
            ended_in_error: true,
        };
    }
    StartError::Failed {
        code: run_error_code(error, cause),
        message: format!("{label} ended in error: {cause}"),
        ended_in_error: true,
    }
}

/// `runErrorCode`.
fn run_error_code(error: Option<&RunError>, cause: &str) -> FailureCode {
    let lower = cause.to_lowercase();
    if lower.contains(CREDENTIAL_RESOLUTION_FAILURE) {
        return if lower.contains(NO_AUTHENTICATED_USER) {
            FailureCode::RunUserUnauthenticated
        } else {
            FailureCode::RunCredentialsUnavailable
        };
    }
    let auth = error
        .is_some_and(|error| matches!(error.http_status, Some(401 | 403)) || error.provider_auth);
    if auth {
        FailureCode::RunCredentialsUnavailable
    } else {
        FailureCode::RunFailed
    }
}

/// The `aborted` branch after the stop check: an observational-memory failure a retry cannot fix
/// is `run_configuration_invalid`; any other is a plain error.
fn aborted_failure(label: &str, om_failure: Option<&str>) -> StartError {
    match om_failure {
        Some(om) if is_permanent_provider_rejection(om) => StartError::failed(
            FailureCode::RunConfigurationInvalid,
            format!(
                "{label} was aborted by an observational-memory failure that will not succeed on retry: {om}"
            ),
        ),
        Some(om) => StartError::unknown(format!(
            "{label} was aborted after an observational-memory failure: {om}"
        )),
        None => StartError::unknown(format!("{label} was aborted before it finished.")),
    }
}

/// `isPermanentProviderRejection`: a provider refusing the request outright (HTTP 400, unsupported
/// model, authentication). Ambiguous failures stay retryable.
pub fn is_permanent_provider_rejection(error: &str) -> bool {
    static STATUS_400: LazyLock<Regex> = LazyLock::new(|| {
        compile(
            r"\bhttp(?:/\d(?:\.\d)?)?\s*400\b|\bstatus(?:\s*code)?\s*[:=]?\s*400\b|\b400\s*(?:bad request|status)\b",
        )
    });
    let lower = error.to_lowercase();
    let status_400 = STATUS_400.is_match(&lower);
    status_400
        || [
            "model not supported",
            "model is not supported",
            "unsupported model",
            "not supported with",
            "unauthorized",
            "authentication",
        ]
        .iter()
        .any(|phrase| lower.contains(phrase))
        || (lower.contains("invalid") && lower.contains("model"))
}

/// The constant patterns above compile; the replay tests exercise each one.
#[expect(
    clippy::expect_used,
    reason = "constant pattern, exercised by the replay tests"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("constant pattern compiles")
}
