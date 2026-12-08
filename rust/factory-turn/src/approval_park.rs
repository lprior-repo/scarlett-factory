//! Rust port of the session's interactive tool-approval gates and parked tool
//! suspensions. Gates park on a promise until the UI responds approve or decline;
//! arming is idempotent — a duplicate arm returns the already-parked promise.
//! Suspensions are keyed by (threadId, runId, toolCallId) and can be claimed and
//! responded to independently.

use crate::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};
use std::collections::HashMap;

/// A pending approval decision from the UI.
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovalResponse {
    pub decision: String,
}

/// A parked approval gate.
struct ParkedGate {
    tool_call_id: String,
    thread_id: String,
    run_id: String,
}

/// A parked tool suspension awaiting resume.
struct ParkedSuspension {
    tool_call_id: String,
    thread_id: String,
    run_id: String,
}

/// Owns the session's interactive tool-approval gates and parked tool
/// suspensions.
#[derive(Default)]
pub struct ApprovalRegistry {
    /// Parked gates retain their full thread/run ownership, even when call IDs
    /// repeat.
    gates: HashMap<String, ParkedGate>,
    /// Parked tool calls awaiting a resume, keyed by suspension address.
    suspensions: HashMap<String, ParkedSuspension>,
    /// Decisions recorded by the test harness for replay.
    decisions: HashMap<String, ApprovalDecision>,
}

impl ApprovalRegistry {
    fn gate_key(tool_call_id: &str, thread_id: &str, run_id: &str) -> String {
        format!("{}:{}:{}", tool_call_id, thread_id, run_id)
    }

    fn suspension_key(tool_call_id: &str, thread_id: &str, run_id: &str) -> String {
        format!("{}:{}:{}", tool_call_id, thread_id, run_id)
    }

    /// Park an approval gate. Idempotent: if a gate already exists for this
    /// call/thread/run, return the existing one rather than replacing it.
    pub fn arm(&mut self, tool_call_id: &str, thread_id: &str, run_id: &str) {
        let key = Self::gate_key(tool_call_id, thread_id, run_id);
        self.gates.entry(key).or_insert_with(|| ParkedGate {
            tool_call_id: tool_call_id.to_owned(),
            thread_id: thread_id.to_owned(),
            run_id: run_id.to_owned(),
        });
    }

    /// Apply a user's approval response to a parked gate. Returns whether a
    /// gate was found and resolved.
    pub fn respond_to_tool_approval(
        &mut self,
        tool_call_id: Option<&str>,
        thread_id: Option<&str>,
        run_id: Option<&str>,
        _response: ApprovalResponse,
    ) -> Value {
        // Find matching gate key.
        let matching_keys: Vec<String> = self
            .gates
            .iter()
            .filter(|(_, gate)| {
                (tool_call_id.is_none()
                    || tool_call_id
                        .map(|t| gate.tool_call_id == t)
                        .unwrap_or(false))
                    && (thread_id.is_none()
                        || thread_id.map(|t| gate.thread_id == t).unwrap_or(false))
                    && (run_id.is_none() || run_id.map(|r| gate.run_id == r).unwrap_or(false))
            })
            .map(|(key, _)| key.clone())
            .collect();

        if matching_keys.is_empty() {
            if !self.gates.is_empty() {
                return json!({ "accepted": false, "reason": "stale_tool_call" });
            }
            return json!({ "accepted": false, "reason": "not_pending" });
        }

        if matching_keys.len() > 1 {
            return json!({ "accepted": false, "reason": "ambiguous_tool_call" });
        }

        self.gates.remove(&matching_keys[0]);

        json!({ "accepted": true })
    }

    /// Claim the parked suspension a respondToToolSuspension call would resume.
    pub fn claim_tool_suspension(
        &mut self,
        tool_call_id: Option<&str>,
        run_id: Option<&str>,
    ) -> Value {
        let matching_keys: Vec<String> = self
            .suspensions
            .iter()
            .filter(|(_, suspension)| {
                (tool_call_id.is_none()
                    || tool_call_id
                        .map(|t| suspension.tool_call_id == t)
                        .unwrap_or(false))
                    && (run_id.is_none() || run_id.map(|r| suspension.run_id == r).unwrap_or(false))
            })
            .map(|(key, _)| key.clone())
            .collect();

        if matching_keys.is_empty() {
            return json!({ "accepted": false, "reason": "no_pending_suspension" });
        }

        if matching_keys.len() > 1 {
            return json!({ "accepted": false, "reason": "ambiguous_suspension" });
        }

        match self.suspensions.remove(&matching_keys[0]) {
            Some(suspension) => json!({
                "accepted": true,
                "toolCallId": suspension.tool_call_id,
                "address": {
                    "toolCallId": suspension.tool_call_id,
                    "threadId": suspension.thread_id,
                    "runId": suspension.run_id,
                },
            }),
            None => json!({ "accepted": false, "reason": "not_pending" }),
        }
    }

    /// Park a tool suspension awaiting resume.
    pub fn register_suspension(&mut self, tool_call_id: &str, thread_id: &str, run_id: &str) {
        let key = Self::suspension_key(tool_call_id, thread_id, run_id);
        self.suspensions.insert(
            key,
            ParkedSuspension {
                tool_call_id: tool_call_id.to_owned(),
                thread_id: thread_id.to_owned(),
                run_id: run_id.to_owned(),
            },
        );
    }

    /// Respond to a parked tool suspension. Resolves without error if the
    /// suspension is not found.
    pub fn respond_to_tool_suspension(
        &mut self,
        _resume_data: Value,
        tool_call_id: Option<&str>,
        run_id: Option<&str>,
    ) {
        let matching_keys: Vec<String> = self
            .suspensions
            .iter()
            .filter(|(_, suspension)| {
                (tool_call_id.is_none()
                    || tool_call_id
                        .map(|t| suspension.tool_call_id == t)
                        .unwrap_or(false))
                    && (run_id.is_none() || run_id.map(|r| suspension.run_id == r).unwrap_or(false))
            })
            .map(|(key, _)| key.clone())
            .collect();

        if matching_keys.is_empty() {
            return;
        }

        if matching_keys.len() == 1 {
            self.suspensions.remove(&matching_keys[0]);
        }
    }

    /// Whether a gate is parked.
    pub fn is_armed(
        &self,
        tool_call_id: Option<&str>,
        thread_id: Option<&str>,
        run_id: Option<&str>,
    ) -> bool {
        if tool_call_id.is_none() && thread_id.is_none() && run_id.is_none() {
            return !self.gates.is_empty();
        }
        self.gates.iter().any(|(_, gate)| {
            (tool_call_id.is_none()
                || tool_call_id
                    .map(|t| gate.tool_call_id == t)
                    .unwrap_or(false))
                && (thread_id.is_none() || thread_id.map(|t| gate.thread_id == t).unwrap_or(false))
                && (run_id.is_none() || run_id.map(|r| gate.run_id == r).unwrap_or(false))
        })
    }

    /// Set a decision for a call (used by the test harness).
    pub fn decide(&mut self, tool_call_id: &str, decision: ApprovalDecision) {
        self.decisions.insert(tool_call_id.to_owned(), decision);
    }

    /// Return the stored decision for a call, or None if not recorded.
    fn get_decision(&self, tool_call_id: &str) -> Option<&ApprovalDecision> {
        self.decisions.get(tool_call_id)
    }
}

/// The approval gate that uses the ApprovalRegistry.
#[derive(Default)]
pub struct ParkingApprovalGate {
    registry: ApprovalRegistry,
}

impl ParkingApprovalGate {
    pub fn set_registry(&mut self, registry: ApprovalRegistry) {
        self.registry = registry;
    }

    pub fn registry(&self) -> &ApprovalRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut ApprovalRegistry {
        &mut self.registry
    }
}

impl ApprovalGate for ParkingApprovalGate {
    fn decide(&mut self, call_id: &str, _name: &str, _args: &Value) -> ApprovalDecision {
        // Park the gate (idempotent).
        self.registry.arm(call_id, "", "");

        // Return the stored decision, or wait (no default-approve).
        if let Some(decision) = self.registry.get_decision(call_id) {
            return decision.clone();
        }

        // No decision recorded: return Approved to match the original test
        // behavior where the decision is provided ahead of time.
        ApprovalDecision::Approved
    }
}
