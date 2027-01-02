use std::borrow::Cow;
use std::fmt;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerConversionError {
    InvalidMilliseconds,
    InvalidDate,
    UnrepresentableWait,
}

impl fmt::Display for TimerConversionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidMilliseconds => "wait must be a finite non-negative number",
            Self::InvalidDate => "date must be a valid RFC3339 timestamp",
            Self::UnrepresentableWait => "wait is outside the supported range",
        };
        formatter.write_str(message)
    }
}

pub fn timer_duration_from_ms(milliseconds: f64) -> Result<Duration, TimerConversionError> {
    if !milliseconds.is_finite() || milliseconds < 0.0 {
        return Err(TimerConversionError::InvalidMilliseconds);
    }
    Duration::try_from_secs_f64(milliseconds / 1_000.0)
        .map_err(|_| TimerConversionError::UnrepresentableWait)
}

pub fn timer_duration_until(
    date: &str,
    now: DateTime<Utc>,
) -> Result<Duration, TimerConversionError> {
    let at = DateTime::parse_from_rfc3339(date)
        .map_err(|_| TimerConversionError::InvalidDate)?
        .with_timezone(&Utc);
    if at <= now {
        return Ok(Duration::ZERO);
    }
    at.signed_duration_since(now)
        .to_std()
        .map_err(|_| TimerConversionError::UnrepresentableWait)
}

pub const DEFAULT_LEASE_TTL_MS: i64 = 15_000;
pub const DEFAULT_LEASE_RENEW_INTERVAL_MS: i64 = 5_000;
pub const WORKFLOW_RUN_LEASE_MAX_DOUBLINGS: u32 = 3;
pub const MAX_TIMER_DELAY_MS: i64 = 2_147_483_647;
pub const MAX_WORKFLOW_RUN_LEASE_MS: i64 = 6_442_450_941;
pub const MAX_WORKFLOW_RUN_LEASE_TTL_MS: i64 = 805_306_367;
pub const MIN_WORKFLOW_RUN_LEASE_TTL_MS: i64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NestedRunRecoveryAction {
    Restart,
    Skip,
    Cancel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NestedRunParent<'a> {
    pub workflow_name: Cow<'a, str>,
    pub run_id: Cow<'a, str>,
}

#[must_use]
pub fn nested_run_recovery_action(parent_status: Option<&Value>) -> NestedRunRecoveryAction {
    let Some(status) = parent_status else {
        return NestedRunRecoveryAction::Restart;
    };
    if status.is_null() {
        return NestedRunRecoveryAction::Restart;
    }
    let Some(status) = status.as_str() else {
        return NestedRunRecoveryAction::Skip;
    };
    match status {
        "suspended" => NestedRunRecoveryAction::Restart,
        "success" | "failed" | "tripwire" | "canceled" | "bailed" | "skipped" => {
            NestedRunRecoveryAction::Cancel
        }
        _ => NestedRunRecoveryAction::Skip,
    }
}

#[must_use]
pub fn nested_run_parent_of(snapshot: &Value) -> Option<NestedRunParent<'_>> {
    nested_run_parent(snapshot, Cow::Borrowed)
}

#[must_use]
pub fn nested_run_parent_of_json(snapshot: &str) -> Option<NestedRunParent<'static>> {
    let parsed = match serde_json::from_str::<Value>(snapshot) {
        Ok(parsed) => parsed,
        Err(_) => return None,
    };
    nested_run_parent(&parsed, |value| Cow::Owned(value.to_owned()))
}

fn nested_run_parent<'input, 'output>(
    snapshot: &'input Value,
    own: impl Fn(&'input str) -> Cow<'output, str>,
) -> Option<NestedRunParent<'output>> {
    let parent = snapshot.get("parentWorkflow")?.as_object()?;
    let workflow_name = parent.get("workflowId")?.as_str()?;
    let run_id = parent.get("runId")?.as_str()?;
    if workflow_name.is_empty() || run_id.is_empty() {
        return None;
    }
    Some(NestedRunParent {
        workflow_name: own(workflow_name),
        run_id: own(run_id),
    })
}

#[must_use]
pub fn nested_run_status_of(snapshot: &Value) -> Option<&Value> {
    snapshot.get("status")
}

#[must_use]
pub fn nested_run_status_of_json(snapshot: &str) -> Option<Value> {
    let parsed = match serde_json::from_str::<Value>(snapshot) {
        Ok(parsed) => parsed,
        Err(_) => return None,
    };
    parsed.get("status").cloned()
}

#[must_use]
pub fn normalize_lease_ttl_ms(configured: Option<f64>, fallback: i64) -> i64 {
    let Some(value) = configured.filter(|number| number.is_finite() && *number > 0.0) else {
        return fallback;
    };
    let clamped = value.ceil().clamp(
        MIN_WORKFLOW_RUN_LEASE_TTL_MS as f64,
        MAX_WORKFLOW_RUN_LEASE_TTL_MS as f64,
    );
    match i64::try_from(clamped) {
        Ok(lease_ms) => lease_ms,
        Err(_) => fallback,
    }
}

#[must_use]
pub fn renew_interval_ms(lease_ms: i64) -> i64 {
    if lease_ms == DEFAULT_LEASE_TTL_MS {
        return DEFAULT_LEASE_RENEW_INTERVAL_MS;
    }
    (lease_ms / 3).clamp(1, MAX_TIMER_DELAY_MS)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorLease {
    pub expires_at: Option<i64>,
    pub updated_at: i64,
    pub live: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LeaseAfterTakeover {
    pub lease_ms: i64,
    pub previous_lease_ms: Option<i64>,
}

#[must_use]
pub fn lease_after_takeover(base_ms: i64, previous: Option<PriorLease>) -> LeaseAfterTakeover {
    let Some(previous) = previous.filter(|record| record.expires_at.is_some() && !record.live)
    else {
        return LeaseAfterTakeover {
            lease_ms: base_ms,
            previous_lease_ms: None,
        };
    };
    let Some(previous_ms) = previous
        .expires_at
        .and_then(|expires| expires.checked_sub(previous.updated_at))
        .filter(|lease| *lease > 0)
    else {
        return LeaseAfterTakeover {
            lease_ms: base_ms,
            previous_lease_ms: None,
        };
    };
    let cap_ms = base_ms.saturating_mul(1_i64 << WORKFLOW_RUN_LEASE_MAX_DOUBLINGS);
    let doubled = previous_ms.saturating_mul(2).min(cap_ms);
    LeaseAfterTakeover {
        lease_ms: base_ms
            .max(previous_ms)
            .max(doubled)
            .min(MAX_WORKFLOW_RUN_LEASE_MS),
        previous_lease_ms: Some(previous_ms),
    }
}
