//! Port of the session's tool-approval gates and tool suspensions from the
//! installed `AgentController` (`approval` and `suspensions` stores).
//!
//! The JS gate parks a promise that a UI response resolves. This port keeps the
//! same state transitions without blocking: a gate is parked by `arm`, a UI
//! response moves it to a resolved decision, and the turn reads that decision
//! through `ParkingApprovalGate::decide`. A turn whose decision has not been
//! delivered fails with a pending error and runs no tool; resuming a parked turn
//! is not ported (see rust/MAP.md).
//!
//! Decision mapping matches the JS `respond`: only the string `"decline"`
//! declines; `approve`, `always_allow_category`, an unknown string, and an
//! absent decision all approve.

use crate::FactoryError;
use crate::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};

/// The thread and run that own a gate or suspension, plus its tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Owner {
    call: String,
    thread: String,
    run: String,
}

impl Owner {
    /// Whether this owner matches the filter. A missing filter field matches
    /// anything, as the JS `#matching` does for an absent key.
    fn matches(&self, call: Option<&str>, thread: Option<&str>, run: Option<&str>) -> bool {
        call.is_none_or(|c| c == self.call)
            && thread.is_none_or(|t| t == self.thread)
            && run.is_none_or(|r| r == self.run)
    }
}

/// A parked approval gate and the tool call it guards.
struct Gate {
    owner: Owner,
    tool: String,
    args: Value,
}

/// A parked tool suspension awaiting a resume.
struct Suspension {
    owner: Owner,
    claimed: bool,
}

/// A resume the real JS path would send to the suspended run.
#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    pub call: String,
    pub run: String,
    pub data: Value,
}

/// The approval and suspension state of one session.
#[derive(Default)]
pub struct ApprovalRegistry {
    gates: Vec<Gate>,
    resolved: Vec<(Owner, ApprovalDecision)>,
    always_allow: Vec<(String, String)>,
    suspensions: Vec<Suspension>,
    resumes: Vec<Resume>,
}

impl ApprovalRegistry {
    /// Parks a gate. A second arm of the same call, thread and run keeps the
    /// first gate and its tool name and args.
    pub fn arm(&mut self, call: &str, tool: &str, thread: &str, run: &str, args: &Value) {
        let owner = owner(call, thread, run);
        if self.gates.iter().any(|g| g.owner == owner) {
            return;
        }
        self.gates.push(Gate {
            owner,
            tool: tool.to_owned(),
            args: args.clone(),
        });
    }

    /// Whether a gate matching every supplied filter is parked.
    pub fn is_armed(&self, call: Option<&str>, thread: Option<&str>, run: Option<&str>) -> bool {
        self.gates
            .iter()
            .any(|g| g.owner.matches(call, thread, run))
    }

    /// The parked gates as (call, tool, thread, run, args).
    pub fn parked(&self) -> Vec<(String, String, String, String, Value)> {
        self.gates
            .iter()
            .map(|g| {
                (
                    g.owner.call.clone(),
                    g.tool.clone(),
                    g.owner.thread.clone(),
                    g.owner.run.clone(),
                    g.args.clone(),
                )
            })
            .collect()
    }

    /// Applies a UI response. The response must match exactly one parked gate;
    /// a missing or ambiguous match is rejected and changes nothing.
    pub fn respond(
        &mut self,
        decision: Option<&str>,
        call: &str,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Value {
        let matched: Vec<usize> = self
            .gates
            .iter()
            .enumerate()
            .filter(|(_, g)| g.owner.matches(Some(call), thread, run))
            .map(|(i, _)| i)
            .collect();
        let [index] = matched[..] else {
            let reason = if self.gates.is_empty() {
                "not_pending"
            } else {
                "stale_tool_call"
            };
            return json!({ "accepted": false, "reason": reason });
        };
        let gate = self.gates.remove(index);
        if decision == Some("always_allow_category") {
            self.always_allow
                .push((gate.tool.clone(), gate.owner.thread.clone()));
        }
        let resolved = if decision == Some("decline") {
            ApprovalDecision::Denied {
                reason: "Tool call was not approved by the user".to_owned(),
            }
        } else {
            ApprovalDecision::Approved
        };
        self.resolved.push((gate.owner, resolved));
        json!({ "accepted": true })
    }

    /// The decision delivered to an exact gate, if one was delivered.
    pub fn take_decision(
        &mut self,
        call: &str,
        thread: &str,
        run: &str,
    ) -> Option<ApprovalDecision> {
        let key = owner(call, thread, run);
        let index = self.resolved.iter().position(|(o, _)| *o == key)?;
        Some(self.resolved.remove(index).1)
    }

    /// The decision delivered to an exact gate, without consuming it.
    pub fn decision_for(&self, call: &str, thread: &str, run: &str) -> Option<&ApprovalDecision> {
        let key = owner(call, thread, run);
        self.resolved
            .iter()
            .find(|(o, _)| *o == key)
            .map(|(_, d)| d)
    }

    /// The (tool, thread) pairs a response asked to always allow.
    pub fn always_allowed(&self) -> &[(String, String)] {
        &self.always_allow
    }

    /// Parks a tool suspension.
    pub fn register_suspension(&mut self, call: &str, thread: &str, run: &str) {
        let owner = owner(call, thread, run);
        if self.suspensions.iter().any(|s| s.owner == owner) {
            return;
        }
        self.suspensions.push(Suspension {
            owner,
            claimed: false,
        });
    }

    /// Whether the exact suspension is parked.
    pub fn has_suspension(&self, call: &str, thread: &str, run: &str) -> bool {
        let key = owner(call, thread, run);
        self.suspensions.iter().any(|s| s.owner == key)
    }

    /// The single suspension the call and run name, or none when the filter
    /// matches zero or several parked suspensions (JS `resolveAddress`).
    fn resolve_suspension(&self, call: Option<&str>, run: Option<&str>) -> Option<usize> {
        let mut found = self
            .suspensions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.owner.matches(call, None, run))
            .map(|(i, _)| i);
        let index = found.next()?;
        found.next().is_none().then_some(index)
    }

    /// Claims the suspension a resume would target. A suspension can be
    /// claimed once; a second claim is rejected.
    pub fn claim_suspension(&mut self, call: Option<&str>, run: Option<&str>) -> Value {
        let Some(index) = self.resolve_suspension(call, run) else {
            return json!({ "accepted": false, "reason": "no_pending_suspension" });
        };
        let suspension = &mut self.suspensions[index];
        if suspension.claimed {
            return json!({ "accepted": false, "reason": "not_pending" });
        }
        suspension.claimed = true;
        json!({
            "accepted": true,
            "toolCallId": suspension.owner.call,
            "runId": suspension.owner.run,
        })
    }

    /// Resumes the suspension the call and run name. Resuming removes the
    /// suspension and records the delivery; with no unique target nothing happens.
    pub fn respond_to_suspension(
        &mut self,
        data: Value,
        call: Option<&str>,
        run: Option<&str>,
    ) -> Option<Resume> {
        let index = self.resolve_suspension(call, run)?;
        let suspension = self.suspensions.remove(index);
        let resume = Resume {
            call: suspension.owner.call,
            run: suspension.owner.run,
            data,
        };
        self.resumes.push(resume.clone());
        Some(resume)
    }

    /// Every resume delivered so far, in order.
    pub fn resumes(&self) -> &[Resume] {
        &self.resumes
    }
}

fn owner(call: &str, thread: &str, run: &str) -> Owner {
    Owner {
        call: call.to_owned(),
        thread: thread.to_owned(),
        run: run.to_owned(),
    }
}

/// The approval gate a turn uses for one thread and run.
pub struct ParkingApprovalGate {
    registry: ApprovalRegistry,
    thread: String,
    run: String,
}

impl ParkingApprovalGate {
    pub fn new(registry: ApprovalRegistry, thread: &str, run: &str) -> Self {
        Self {
            registry,
            thread: thread.to_owned(),
            run: run.to_owned(),
        }
    }

    pub fn registry(&self) -> &ApprovalRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut ApprovalRegistry {
        &mut self.registry
    }
}

impl ApprovalGate for ParkingApprovalGate {
    /// Returns the delivered decision for this call. If none was delivered the
    /// gate is parked and the call fails pending; no decision is assumed.
    fn decide(
        &mut self,
        call_id: &str,
        name: &str,
        args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        if let Some(decision) = self
            .registry
            .take_decision(call_id, &self.thread, &self.run)
        {
            return Ok(decision);
        }
        self.registry
            .arm(call_id, name, &self.thread, &self.run, args);
        Err(FactoryError::new(format!(
            "approval for tool call {call_id} is pending"
        )))
    }
}
