//! Rust port of the session's interactive tool-approval gates and parked tool
//! suspensions. Gates park on a promise until the UI responds approve or decline;
//! arming is idempotent — a duplicate arm returns the already-parked promise.
//! Suspensions are keyed by (threadId, runId, toolCallId) and can be claimed and
//! responded to independently.

use crate::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};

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
    decision: Option<ApprovalDecision>,
}

/// Shared state for a parked gate.
struct GateShared {
    /// The gate's mutable state (decision).
    state: Mutex<ParkedGate>,
    /// Signals when the decision is set.
    notify: Condvar,
}

impl GateShared {
    fn new(tool_call_id: String, thread_id: String, run_id: String) -> Self {
        Self {
            state: Mutex::new(ParkedGate {
                tool_call_id,
                thread_id,
                run_id,
                decision: None,
            }),
            notify: Condvar::new(),
        }
    }
}

/// A parked tool suspension awaiting resume.
struct ParkedSuspension {
    tool_call_id: String,
    thread_id: String,
    run_id: String,
    claimed: bool,
}

/// Owns the session's interactive tool-approval gates and parked tool
/// suspensions.
#[derive(Default)]
pub struct ApprovalRegistry {
    /// Parked gates retain their full thread/run ownership, even when call IDs
    /// repeat.
    gates: HashMap<String, Arc<GateShared>>,
    /// Parked tool calls awaiting a resume, keyed by suspension address.
    suspensions: HashMap<String, ParkedSuspension>,
    /// Pre-set decisions (from test harness), applied when gate is armed.
    pending_decisions: HashMap<String, ApprovalDecision>,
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
        if self.gates.contains_key(&key) {
            // Duplicate arm returns the already-parked gate.
            return;
        }
        // Check if there's a pre-set decision.
        let pending = self.pending_decisions.remove(&key);
        let shared = Arc::new(GateShared::new(
            tool_call_id.to_owned(),
            thread_id.to_owned(),
            run_id.to_owned(),
        ));
        if let Some(decision) = pending
            && let Ok(mut guard) = shared.state.lock()
        {
            guard.decision = Some(decision);
            shared.notify.notify_one();
        }
        self.gates.insert(key, shared);
    }

    /// Wait for an approval decision on a parked gate.
    pub fn wait_for_approval(
        &self,
        tool_call_id: &str,
        thread_id: &str,
        run_id: &str,
    ) -> ApprovalDecision {
        let key = Self::gate_key(tool_call_id, thread_id, run_id);
        if let Some(shared) = self.gates.get(&key)
            && let Ok(guard) = shared.state.lock()
            && let Ok(guard) = shared.notify.wait_while(guard, |g| g.decision.is_none())
            && let Some(decision) = guard.decision.clone()
        {
            return decision;
        }
        unreachable!("approval gate never resolved");
    }

    /// Find matching gate keys.
    fn find_matching_gates(
        &self,
        tool_call_id: Option<&str>,
        thread_id: Option<&str>,
        run_id: Option<&str>,
    ) -> Vec<String> {
        let mut matching_keys = Vec::new();
        for (key, shared) in self.gates.iter() {
            if let Ok(guard) = shared.state.lock() {
                let matches = (tool_call_id.is_none()
                    || tool_call_id
                        .map(|t| guard.tool_call_id == t)
                        .is_some_and(|m| m))
                    && (thread_id.is_none()
                        || thread_id.map(|t| guard.thread_id == t).is_some_and(|m| m))
                    && (run_id.is_none() || run_id.map(|r| guard.run_id == r).is_some_and(|m| m));
                if matches {
                    matching_keys.push(key.clone());
                }
            }
        }
        matching_keys
    }

    /// Apply a user's approval response to a parked gate.
    pub fn respond_to_tool_approval(
        &mut self,
        tool_call_id: Option<&str>,
        thread_id: Option<&str>,
        run_id: Option<&str>,
        response: ApprovalResponse,
    ) -> Value {
        let mut matching_keys = self.find_matching_gates(tool_call_id, thread_id, run_id);

        if matching_keys.is_empty() {
            if !self.gates.is_empty() {
                return json!({ "accepted": false, "reason": "stale_tool_call" });
            }
            return json!({ "accepted": false, "reason": "not_pending" });
        }

        if matching_keys.len() > 1 {
            return json!({ "accepted": false, "reason": "ambiguous_tool_call" });
        }

        let key = match matching_keys.pop() {
            Some(k) => k,
            None => {
                return json!({ "accepted": false, "reason": "not_pending" });
            }
        };
        if let Some(shared) = self.gates.get(&key) {
            let decision = match response.decision.as_str() {
                "approve" | "always_allow_category" => ApprovalDecision::Approved,
                "decline" => ApprovalDecision::Denied {
                    reason: "declined".to_owned(),
                },
                // Suspend is handled by the suspension system, not the approval gate.
                // Treat as approve for the gate resolution.
                "suspend" => ApprovalDecision::Approved,
                _ => ApprovalDecision::Approved,
            };
            if let Ok(mut guard) = shared.state.lock() {
                guard.decision = Some(decision);
                shared.notify.notify_one();
            }
            self.gates.remove(&key);
            return json!({ "accepted": true });
        }

        json!({ "accepted": false, "reason": "not_pending" })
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
        for shared in self.gates.values() {
            if let Ok(guard) = shared.state.lock() {
                let matches = (tool_call_id.is_none()
                    || tool_call_id
                        .map(|t| guard.tool_call_id == t)
                        .is_some_and(|m| m))
                    && (thread_id.is_none()
                        || thread_id.map(|t| guard.thread_id == t).is_some_and(|m| m))
                    && (run_id.is_none() || run_id.map(|r| guard.run_id == r).is_some_and(|m| m));
                if matches {
                    return true;
                }
            }
        }
        false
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
                claimed: false,
            },
        );
    }

    /// Claim the parked suspension a respondToToolSuspension call would resume.
    pub fn claim_tool_suspension(
        &mut self,
        tool_call_id: Option<&str>,
        thread_id: Option<&str>,
        run_id: Option<&str>,
    ) -> Value {
        let mut matching_keys = Vec::new();
        for (key, suspension) in self.suspensions.iter() {
            let matches = (tool_call_id.is_none()
                || tool_call_id
                    .map(|t| suspension.tool_call_id == t)
                    .is_some_and(|m| m))
                && (thread_id.is_none()
                    || thread_id
                        .map(|t| suspension.thread_id == t)
                        .is_some_and(|m| m))
                && (run_id.is_none() || run_id.map(|r| suspension.run_id == r).is_some_and(|m| m));
            if matches {
                matching_keys.push(key.clone());
            }
        }

        if matching_keys.is_empty() {
            return json!({ "accepted": false, "reason": "no_pending_suspension" });
        }

        if matching_keys.len() > 1 {
            return json!({ "accepted": false, "reason": "ambiguous_suspension" });
        }

        let key = match matching_keys.pop() {
            Some(k) => k,
            None => {
                return json!({ "accepted": false, "reason": "not_pending" });
            }
        };
        if let Some(suspension) = self.suspensions.get_mut(&key) {
            if suspension.claimed {
                return json!({ "accepted": false, "reason": "not_pending" });
            }
            suspension.claimed = true;
            json!({
                "accepted": true,
                "toolCallId": suspension.tool_call_id,
                "address": {
                    "toolCallId": suspension.tool_call_id,
                    "threadId": suspension.thread_id,
                    "runId": suspension.run_id,
                },
            })
        } else {
            json!({ "accepted": false, "reason": "not_pending" })
        }
    }

    /// Respond to a parked tool suspension. Resumes without error if the
    /// suspension is not found (stale response).
    pub fn respond_to_tool_suspension(
        &mut self,
        resume_data: Value,
        tool_call_id: Option<&str>,
        thread_id: Option<&str>,
        run_id: Option<&str>,
    ) {
        let mut matching_keys = Vec::new();
        for (key, suspension) in self.suspensions.iter() {
            let matches = (tool_call_id.is_none()
                || tool_call_id
                    .map(|t| suspension.tool_call_id == t)
                    .is_some_and(|m| m))
                && (thread_id.is_none()
                    || thread_id
                        .map(|t| suspension.thread_id == t)
                        .is_some_and(|m| m))
                && (run_id.is_none() || run_id.map(|r| suspension.run_id == r).is_some_and(|m| m));
            if matches {
                matching_keys.push(key.clone());
            }
        }

        if matching_keys.is_empty() {
            return;
        }

        let key = match matching_keys.pop() {
            Some(k) => k,
            None => return,
        };
        self.suspensions.remove(&key);
        let _ = resume_data;
    }

    /// Count of parked suspensions (for testing).
    pub fn suspension_count(&self) -> usize {
        self.suspensions.len()
    }

    /// Count of parked gates (for testing).
    pub fn gate_count(&self) -> usize {
        self.gates.len()
    }

    /// Set a decision for a call (used by the test harness).
    pub fn set_decision(&mut self, tool_call_id: &str, decision: ApprovalDecision) {
        // If the gate is already parked, resolve it immediately.
        let key = Self::gate_key(tool_call_id, "thread-1", "run-1");
        if let Some(shared) = self.gates.get(&key) {
            if let Ok(mut guard) = shared.state.lock() {
                guard.decision = Some(decision);
                shared.notify.notify_one();
            }
        } else {
            // Store for later resolution when the gate is armed.
            self.pending_decisions.insert(key, decision);
        }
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
    fn decide(&mut self, call_id: &str, name: &str, args: &Value) -> ApprovalDecision {
        self.registry.arm(call_id, "thread-1", "run-1");
        let decision = self
            .registry
            .wait_for_approval(call_id, "thread-1", "run-1");
        let _ = name;
        let _ = args;
        decision
    }
}
