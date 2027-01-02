use std::sync::LazyLock;

use regex::Regex;
use scarlett_core::contracts::factory_dispatch_errors::FailureCode;
use serde_json::Value;

use crate::run_start::StartError;
use crate::run_start::session::{AutoApproving, EndReason, RunError, RunHost, WatchEvent};

const MAX_PLAN_APPROVALS: u32 = 3;
const RESUME_CLAIM_RETRIES: u32 = 5;
const RESUME_CLAIM_RETRY_MS: u64 = 500;
const RUN_REGISTRY_HEARTBEAT_MS: u64 = 600_000;
const MS_PER_HOUR: f64 = 36e5;
const RESUME_ALREADY_CLAIMED: &str = "AGENT_RESUME_ALREADY_CLAIMED";
const CREDENTIAL_RESOLUTION_FAILURE: &str = "tenant model credential policy could not be resolved";
const NO_AUTHENTICATED_USER: &str = "the request has no authenticated user";

fn is_stale_end(reason: &EndReason) -> bool {
    matches!(reason, EndReason::Other(reason) if matches!(reason.as_str(), "unknown" | "cancelled"))
}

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

#[derive(Debug)]
pub struct RunWatch {
    config: WatchConfig,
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
            end_reason: None,
            started: false,
            run_error: None,
            om_failure: None,
            parked: None,
            approvals: 0,
            announced: Vec::new(),
        }
    }

    pub fn arm(&mut self) {
        self.end_reason = None;
        self.started = false;
        self.run_error = None;
        self.om_failure = None;
    }

    pub fn end_reason(&self) -> Option<&EndReason> {
        self.end_reason.as_ref()
    }

    fn observe(&mut self, host: &mut impl RunHost, event: WatchEvent) {
        if self.end_reason.is_some() {
            return;
        }
        match event {
            WatchEvent::AgentStart => self.started = true,
            WatchEvent::AgentEnd(reason) if !is_stale_end(&reason) => {
                self.end_reason = Some(reason);
            }
            WatchEvent::AgentEnd(_) => {}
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

    fn take_auto_approval(&mut self) -> Option<String> {
        let auto = self.config.auto_approved_tool.as_deref()?;
        if self.parked.as_ref()?.tool_name != auto {
            return None;
        }
        self.parked.take().map(|parked| parked.tool_call_id)
    }
}

async fn drain(host: &mut impl RunHost, watch: &mut RunWatch) {
    while let Some(event) = host.next_event(0).await {
        watch.observe(host, event);
    }
}

fn u64_to_i64_saturating(value: u64) -> i64 {
    match i64::try_from(value) {
        Ok(value) => value,
        Err(_) => i64::MAX,
    }
}

fn u64_to_i64_zero(value: i64) -> u64 {
    match u64::try_from(value) {
        Ok(value) => value,
        Err(_) => 0,
    }
}

fn u64_to_f64(value: u64) -> f64 {
    let high = match u32::try_from(value >> 32) {
        Ok(high) => high,
        Err(_) => return f64::INFINITY,
    };
    let low = match u32::try_from(value & 0xffff_ffff) {
        Ok(low) => low,
        Err(_) => return f64::INFINITY,
    };
    f64::from(high) * 4_294_967_296.0 + f64::from(low)
}

async fn wait_for_end(host: &mut impl RunHost, watch: &mut RunWatch, ms: u64) -> bool {
    let until = host.now_ms().saturating_add(u64_to_i64_saturating(ms));
    while watch.end_reason.is_none() {
        let left = until.saturating_sub(host.now_ms());
        if left <= 0 {
            return false;
        }
        match host.next_event(u64_to_i64_zero(left)).await {
            Some(event) => watch.observe(host, event),
            None => return watch.end_reason.is_some(),
        }
    }
    true
}

pub async fn wait(host: &mut impl RunHost, watch: &mut RunWatch) -> Result<bool, StartError> {
    let timeout_ms = u64_to_i64_saturating(watch.config.timeout_ms);
    let deadline = host.now_ms().saturating_add(timeout_ms);
    while host.now_ms() < deadline {
        let remaining = u64_to_i64_zero(deadline.saturating_sub(host.now_ms()));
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
            (u64_to_f64(watch.config.timeout_ms) / MS_PER_HOUR).round()
        ),
    ))
}

pub fn close(host: &mut impl RunHost, watch: &mut RunWatch) {
    for tool_call_id in std::mem::take(&mut watch.announced) {
        host.auto_approving(AutoApproving::Remove(tool_call_id));
    }
}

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
    match watch.end_reason.as_ref() {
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

async fn resume(
    host: &mut impl RunHost,
    watch: &mut RunWatch,
    tool_call_id: &str,
    request_context: &Value,
) -> Result<(), StartError> {
    for attempt in 0..=RESUME_CLAIM_RETRIES {
        watch.arm();
        host.respond_approved(tool_call_id, request_context).await?;
        drain(host, watch).await;
        let Some(error) = watch.run_error.as_ref() else {
            return Ok(());
        };
        if watch.started || watch.end_reason.is_some() {
            return Ok(());
        }
        if error.id.as_deref() != Some(RESUME_ALREADY_CLAIMED) || attempt >= RESUME_CLAIM_RETRIES {
            return Err(run_error_failure(&watch.config.label, Some(error)));
        }
        host.sleep_ms(RESUME_CLAIM_RETRY_MS << attempt).await;
    }
    Err(run_error_failure(
        &watch.config.label,
        watch.run_error.as_ref(),
    ))
}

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

pub fn is_permanent_provider_rejection(error: &str) -> bool {
    static STATUS_400: LazyLock<Result<Regex, regex::Error>> = LazyLock::new(|| {
        Regex::new(
            r"\bhttp(?:/\d(?:\.\d)?)?\s*400\b|\bstatus(?:\s*code)?\s*[:=]?\s*400\b|\b400\s*(?:bad request|status)\b",
        )
    });
    let lower = error.to_lowercase();
    let status_400 = match &*STATUS_400 {
        Ok(pattern) => pattern.is_match(&lower),
        Err(_) => false,
    };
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
