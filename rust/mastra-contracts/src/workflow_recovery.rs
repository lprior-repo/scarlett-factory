//! Pure workflow recovery decisions replayed from Mastra Core's workflow helpers.

use std::borrow::Cow;

use serde_json::Value;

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

/// Selects the same parent-driven recovery action as Core's nested-run sweep.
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

/// Reads parent identifiers from an already-decoded stored snapshot.
#[must_use]
pub fn nested_run_parent_of(snapshot: &Value) -> Option<NestedRunParent<'_>> {
    nested_run_parent(snapshot, Cow::Borrowed)
}

/// Reads parent identifiers from JSON text, returning owned names only when decoding was needed.
#[must_use]
pub fn nested_run_parent_of_json(snapshot: &str) -> Option<NestedRunParent<'static>> {
    let parsed = serde_json::from_str::<Value>(snapshot).ok()?;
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

/// Returns a snapshot's listed status without validating or copying its JSON value.
#[must_use]
pub fn nested_run_status_of(snapshot: &Value) -> Option<&Value> {
    snapshot.get("status")
}

/// Reads the listed status from JSON text; the value is owned because it was decoded here.
#[must_use]
pub fn nested_run_status_of_json(snapshot: &str) -> Option<Value> {
    serde_json::from_str::<Value>(snapshot)
        .ok()?
        .get("status")
        .cloned()
}

/// Normalizes a positive finite numeric TTL with JS `Math.ceil` semantics; nonnumbers use fallback.
#[must_use]
pub fn normalize_lease_ttl_ms(configured: Option<f64>, fallback: i64) -> i64 {
    let Some(value) = configured.filter(|number| number.is_finite() && *number > 0.0) else {
        return fallback;
    };
    value.ceil().clamp(
        MIN_WORKFLOW_RUN_LEASE_TTL_MS as f64,
        MAX_WORKFLOW_RUN_LEASE_TTL_MS as f64,
    ) as i64
}

/// Uses the configured default interval for the default lease, otherwise floor(lease/3).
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

/// Chooses the takeover lease without performing ownership I/O.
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
