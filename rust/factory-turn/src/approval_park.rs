//! Port of the session's tool-approval gates and tool suspensions from the
//! installed `AgentController` (`approval` and `suspensions` stores).
//!
//! The JS gate parks a promise that a UI response resolves, and the turn awaits
//! it. `ParkingApprovalGate::decide` keeps that wait: it parks the gate in the
//! shared `ApprovalHub` and blocks on the hub's condvar until
//! `ApprovalHub::respond_to_approval` delivers a decision for the gate. A parked
//! suspension is resumed the same way through `respond_to_suspension`, and
//! `await_resume` blocks until that resume arrives. The turn's own waits have no
//! timeout, as the JS promise has none. Closing the hub releases a parked gate
//! with an error, and the test waits are bounded through `ParkWait`.
//!
//! Decision mapping matches the JS `respond`: only the string `"decline"`
//! declines; `approve`, `always_allow_category`, an unknown string, and an
//! absent decision all approve. A decline's reason is the decline context's
//! `reason` when it is not blank, else the JS default.
//!
//! Gate filters follow the JS `#matching`: a field the filter names constrains
//! the gate, and a gate that never recorded the field (an untagged gate) matches
//! any filter on it. See [`Field`].

use crate::FactoryError;
use crate::controller_turn::{ApprovalDecision, ApprovalGate};
use serde_json::{Value, json};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The reason a decline carries when the response names none (JS
/// `DEFAULT_TOOL_DECLINE_REASON`).
pub const DEFAULT_DECLINE_REASON: &str = "Tool call was not approved by the user";

/// A parked gate as (call, tool, thread, run, args); thread and run are `None` when untagged.
pub type ParkedGate = (String, String, Option<String>, Option<String>, Value);

fn poisoned() -> FactoryError {
    FactoryError::new("approval state lock poisoned")
}

/// How a filter constrains one owner tag (thread or run).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Field<'a> {
    /// The filter does not name the tag: every owner matches.
    #[default]
    Any,
    /// The filter names this tag. An untagged gate matches, since it cannot be
    /// attributed to a different owner.
    Is(&'a str),
    /// The filter names the tag with no value (JS `{ threadId: undefined }`):
    /// only untagged gates match.
    Untagged,
}

impl Field<'_> {
    fn admits(self, tag: Option<&str>) -> bool {
        match (self, tag) {
            (Field::Any, _) | (_, None) => true,
            (Field::Is(wanted), Some(owner)) => wanted == owner,
            (Field::Untagged, Some(_)) => false,
        }
    }
}

/// A filter that names a tag only when the caller supplies a value.
fn named(value: Option<&str>) -> Field<'_> {
    value.map_or(Field::Any, Field::Is)
}

/// A filter over parked gates. A `call` of `None` names no call id.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateScope<'a> {
    pub call: Option<&'a str>,
    pub thread: Field<'a>,
    pub run: Field<'a>,
}

/// The thread and run that own a gate or suspension, plus its tool call. A
/// thread or run of `None` is an untagged owner.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Owner {
    call: String,
    thread: Option<String>,
    run: Option<String>,
}

impl Owner {
    fn matches(&self, scope: &GateScope<'_>) -> bool {
        scope.call.is_none_or(|c| c == self.call)
            && scope.thread.admits(self.thread.as_deref())
            && scope.run.admits(self.run.as_deref())
    }
}

fn owner(call: &str, thread: Option<&str>, run: Option<&str>) -> Owner {
    Owner {
        call: call.to_owned(),
        thread: thread.map(str::to_owned),
        run: run.map(str::to_owned),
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
    tool_name: String,
    claimed: bool,
}

/// A resume the real JS path would send to the suspended run.
#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    pub call: String,
    pub run: String,
    pub data: Value,
}

/// A UI approval response, as the JS `respond` takes it. A missing `call`
/// imposes no constraint on the gate's tool call id.
#[derive(Clone, Copy, Debug, Default)]
pub struct Response<'a> {
    pub decision: Option<&'a str>,
    pub call: Option<&'a str>,
    pub thread: Option<&'a str>,
    pub run: Option<&'a str>,
    /// The decline context's `reason`.
    pub decline_reason: Option<&'a str>,
}

impl Response<'_> {
    fn scope(&self) -> GateScope<'_> {
        GateScope {
            call: self.call,
            thread: named(self.thread),
            run: named(self.run),
        }
    }
}

/// The approval and suspension state of one session.
#[derive(Default)]
pub struct ApprovalRegistry {
    gates: Vec<Gate>,
    resolved: Vec<(Owner, ApprovalDecision)>,
    always_allow: Vec<(String, Option<String>)>,
    suspensions: Vec<Suspension>,
    resumes: Vec<Resume>,
    closed: bool,
}

impl ApprovalRegistry {
    /// Parks a gate owned by a thread and run. A second arm of the same call,
    /// thread and run keeps the first gate and its tool name and args.
    pub fn arm(&mut self, call: &str, tool: &str, thread: &str, run: &str, args: &Value) {
        self.arm_tagged(call, tool, Some(thread), Some(run), args);
    }

    /// Parks a gate whose thread and run may be untagged (`None`), as the JS
    /// producer does for a caller with no thread binding.
    pub fn arm_tagged(
        &mut self,
        call: &str,
        tool: &str,
        thread: Option<&str>,
        run: Option<&str>,
        args: &Value,
    ) {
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

    /// The number of parked gates.
    pub fn gate_count(&self) -> usize {
        self.gates.len()
    }

    /// Whether a gate matching every supplied filter is parked. A `None` filter
    /// names no tag.
    pub fn is_armed(&self, call: Option<&str>, thread: Option<&str>, run: Option<&str>) -> bool {
        self.is_armed_in(&GateScope {
            call,
            thread: named(thread),
            run: named(run),
        })
    }

    /// Whether a gate matching the scope is parked.
    pub fn is_armed_in(&self, scope: &GateScope<'_>) -> bool {
        self.gates.iter().any(|g| g.owner.matches(scope))
    }

    /// The decision delivered to an exact gate and not yet taken by its turn.
    pub fn decision_for(&self, call: &str, thread: &str, run: &str) -> Option<&ApprovalDecision> {
        self.decision_for_gate(call, Some(thread), Some(run))
    }

    /// The decision delivered to an exact gate, where either tag may be untagged.
    pub fn decision_for_gate(
        &self,
        call: &str,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<&ApprovalDecision> {
        let key = owner(call, thread, run);
        self.resolved
            .iter()
            .find(|(o, _)| *o == key)
            .map(|(_, d)| d)
    }

    /// The parked gates as (call, tool, thread, run, args).
    pub fn parked(&self) -> Vec<ParkedGate> {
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
    pub fn respond(&mut self, response: Response<'_>) -> Value {
        if self.closed {
            return json!({ "accepted": false, "reason": "not_pending" });
        }
        let scope = response.scope();
        let matched: Vec<usize> = self
            .gates
            .iter()
            .enumerate()
            .filter(|(_, g)| g.owner.matches(&scope))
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
        if response.decision == Some("always_allow_category") {
            self.always_allow
                .push((gate.tool.clone(), gate.owner.thread.clone()));
        }
        let resolved = if response.decision == Some("decline") {
            ApprovalDecision::Denied {
                reason: decline_reason(response.decline_reason),
            }
        } else {
            ApprovalDecision::Approved
        };
        self.resolved.push((gate.owner, resolved));
        json!({ "accepted": true })
    }

    /// Releases every parked gate matching the scope as a decline, so each
    /// waiter rejects its tool call. Returns the released call ids in order.
    pub fn cancel(&mut self, scope: &GateScope<'_>) -> Vec<String> {
        self.release(scope, || ApprovalDecision::Denied {
            reason: decline_reason(None),
        })
    }

    /// Releases every parked gate matching the scope without a decision, so
    /// each waiter sees `Detached`: its call is neither run nor declined.
    pub fn detach(&mut self, scope: &GateScope<'_>) -> Vec<String> {
        self.release(scope, || ApprovalDecision::Detached)
    }

    /// Removes the gates matching the scope and resolves each with `decision`.
    fn release(
        &mut self,
        scope: &GateScope<'_>,
        decision: impl Fn() -> ApprovalDecision,
    ) -> Vec<String> {
        let (released, kept): (Vec<Gate>, Vec<Gate>) = std::mem::take(&mut self.gates)
            .into_iter()
            .partition(|g| g.owner.matches(scope));
        self.gates = kept;
        released
            .into_iter()
            .map(|gate| {
                let id = gate.owner.call.clone();
                self.resolved.push((gate.owner, decision()));
                id
            })
            .collect()
    }

    /// The decision delivered to an exact gate, if one was delivered. Taking it
    /// consumes it.
    fn take_decision(
        &mut self,
        call: &str,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<ApprovalDecision> {
        let key = owner(call, thread, run);
        let index = self.resolved.iter().position(|(o, _)| *o == key)?;
        Some(self.resolved.remove(index).1)
    }

    /// The (tool, thread) pairs a response asked to always allow. A thread of
    /// `None` is an untagged gate's.
    pub fn always_allowed(&self) -> &[(String, Option<String>)] {
        &self.always_allow
    }

    /// Parks a tool suspension.
    pub fn register_suspension(&mut self, call: &str, thread: &str, run: &str) {
        self.register_suspension_named(call, thread, run, "");
    }

    pub fn register_suspension_named(
        &mut self,
        call: &str,
        thread: &str,
        run: &str,
        tool_name: &str,
    ) {
        let owner = owner(call, Some(thread), Some(run));
        if self.suspensions.iter().any(|s| s.owner == owner) {
            return;
        }
        self.suspensions.push(Suspension {
            owner,
            tool_name: tool_name.to_owned(),
            claimed: false,
        });
    }

    /// Whether the exact suspension is parked.
    pub fn has_suspension(&self, call: &str, thread: &str, run: &str) -> bool {
        let key = owner(call, Some(thread), Some(run));
        self.suspensions.iter().any(|s| s.owner == key)
    }

    /// The single suspension the call and run name, or none when the filter
    /// matches zero or several parked suspensions (JS `resolveAddress`).
    fn resolve_suspension(&self, call: Option<&str>, run: Option<&str>) -> Option<usize> {
        let scope = GateScope {
            call,
            thread: Field::Any,
            run: named(run),
        };
        let mut found = self
            .suspensions
            .iter()
            .enumerate()
            .filter(|(_, s)| s.owner.matches(&scope))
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
        if self.closed {
            return None;
        }
        let index = self.resolve_suspension(call, run)?;
        let suspension = self.suspensions.remove(index);
        let resume = Resume {
            call: suspension.owner.call,
            run: suspension.owner.run.unwrap_or_default(),
            data,
        };
        self.resumes.push(resume.clone());
        Some(resume)
    }

    pub fn has_pending_suspension(&self, call: Option<&str>, run: Option<&str>) -> bool {
        self.resolve_suspension(call, run).is_some()
    }

    pub fn suspension_tool_name(&self, call: Option<&str>, run: Option<&str>) -> Option<String> {
        let index = self.resolve_suspension(call, run)?;
        Some(self.suspensions[index].tool_name.clone())
    }
    /// The parked suspensions as (call, tool name), in the order they parked.
    pub fn pending_suspensions(&self) -> Vec<(String, String)> {
        self.suspensions
            .iter()
            .map(|s| (s.owner.call.clone(), s.tool_name.clone()))
            .collect()
    }

    pub fn release_suspension_claim(&mut self, call: Option<&str>, run: Option<&str>) {
        if let Some(index) = self.resolve_suspension(call, run) {
            self.suspensions[index].claimed = false;
        }
    }

    /// Every resume delivered so far, in order.
    pub fn resumes(&self) -> &[Resume] {
        &self.resumes
    }

    /// Removes and returns the delivered resume for the exact suspension.
    fn take_resume(&mut self, call: &str, run: &str) -> Option<Resume> {
        let index = self
            .resumes
            .iter()
            .position(|r| r.call == call && r.run == run)?;
        Some(self.resumes.remove(index))
    }
}

/// The reason a decline carries: the response's reason when it is not blank,
/// else the JS default.
fn decline_reason(reason: Option<&str>) -> String {
    match reason {
        Some(r) if !r.trim().is_empty() => r.to_owned(),
        _ => DEFAULT_DECLINE_REASON.to_owned(),
    }
}

/// What a bounded wait for parked gates found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkWait {
    /// The requested number of gates is parked.
    Parked,
    /// The hub was closed with fewer gates parked.
    Closed,
    /// The bound elapsed with fewer gates parked.
    TimedOut,
}

/// The shared approval state, with a condvar that wakes every waiter whenever
/// a gate parks, a response lands, or a resume is delivered.
#[derive(Default)]
pub struct ApprovalHub {
    state: Mutex<ApprovalRegistry>,
    changed: Condvar,
}

impl ApprovalHub {
    fn lock(&self) -> Result<MutexGuard<'_, ApprovalRegistry>, FactoryError> {
        self.state.lock().map_err(|_| poisoned())
    }

    /// Blocks on the condvar until the state changes, then returns the guard.
    fn wait<'a>(
        &self,
        guard: MutexGuard<'a, ApprovalRegistry>,
    ) -> Result<MutexGuard<'a, ApprovalRegistry>, FactoryError> {
        self.changed.wait(guard).map_err(|_| poisoned())
    }

    /// Blocks on the condvar until the state changes or `timeout` elapses.
    fn wait_within<'a>(
        &self,
        guard: MutexGuard<'a, ApprovalRegistry>,
        timeout: Duration,
    ) -> Result<MutexGuard<'a, ApprovalRegistry>, FactoryError> {
        let (guard, _) = self
            .changed
            .wait_timeout(guard, timeout)
            .map_err(|_| poisoned())?;
        Ok(guard)
    }

    /// Runs `f` on the locked state and wakes every waiter, since `f` may
    /// change the state.
    pub fn with_state<T>(
        &self,
        f: impl FnOnce(&mut ApprovalRegistry) -> T,
    ) -> Result<T, FactoryError> {
        let out = f(&mut *self.lock()?);
        self.changed.notify_all();
        Ok(out)
    }

    /// Applies a UI approval response and wakes the parked gates.
    pub fn respond_to_approval(&self, response: Response<'_>) -> Result<Value, FactoryError> {
        self.with_state(|state| state.respond(response))
    }

    /// Declines every parked gate matching the scope and wakes the waiters.
    pub fn cancel(&self, scope: &GateScope<'_>) -> Result<Vec<String>, FactoryError> {
        self.with_state(|state| state.cancel(scope))
    }

    /// Detaches every parked gate matching the scope and wakes the waiters.
    pub fn detach(&self, scope: &GateScope<'_>) -> Result<Vec<String>, FactoryError> {
        self.with_state(|state| state.detach(scope))
    }

    /// Marks the hub closed and wakes every waiter, so a gate that will never
    /// get a response is released with an error rather than blocked forever.
    pub fn close(&self) -> Result<(), FactoryError> {
        self.lock()?.closed = true;
        self.changed.notify_all();
        Ok(())
    }

    /// Blocks until at least `count` gates are parked, the hub is closed, or
    /// `timeout` elapses, whichever comes first.
    pub fn wait_for_parked_within(
        &self,
        count: usize,
        timeout: Duration,
    ) -> Result<ParkWait, FactoryError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock()?;
        loop {
            if state.gate_count() >= count {
                return Ok(ParkWait::Parked);
            }
            if state.closed {
                return Ok(ParkWait::Closed);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(ParkWait::TimedOut);
            };
            state = self.wait_within(state, left)?;
        }
    }

    /// Blocks until the exact suspension is parked (`true`) or `timeout`
    /// elapses (`false`).
    pub fn wait_for_suspension_within(
        &self,
        call: &str,
        thread: &str,
        run: &str,
        timeout: Duration,
    ) -> Result<bool, FactoryError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock()?;
        loop {
            if state.has_suspension(call, thread, run) {
                return Ok(true);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(false);
            };
            state = self.wait_within(state, left)?;
        }
    }

    /// Resumes the suspension the call and run name, waking its waiter. Returns
    /// the delivered resume, or `None` when no unique suspension matches.
    pub fn respond_to_suspension(
        &self,
        data: Value,
        call: Option<&str>,
        run: Option<&str>,
    ) -> Result<Option<Resume>, FactoryError> {
        self.with_state(|state| state.respond_to_suspension(data, call, run))
    }

    /// Parks the exact suspension and blocks until a resume is delivered to it,
    /// then returns that resume. A hub closed before the resume arrives fails
    /// the wait.
    pub fn await_resume(
        &self,
        call: &str,
        thread: &str,
        run: &str,
    ) -> Result<Resume, FactoryError> {
        let mut state = self.lock()?;
        if state.closed {
            return Err(FactoryError::new(
                "approval hub closed before a resume arrived",
            ));
        }
        state.register_suspension(call, thread, run);
        self.changed.notify_all();
        loop {
            if state.closed {
                return Err(FactoryError::new(
                    "approval hub closed before a resume arrived",
                ));
            }
            if let Some(resume) = state.take_resume(call, run) {
                return Ok(resume);
            }
            state = self.wait(state)?;
        }
    }
}

/// The approval gate a turn uses for one thread and run. Parking blocks the
/// turn until a response for this call arrives through the shared hub.
pub struct ParkingApprovalGate {
    hub: Arc<ApprovalHub>,
    thread: String,
    run: String,
}

impl ParkingApprovalGate {
    pub fn new(hub: Arc<ApprovalHub>, thread: &str, run: &str) -> Self {
        Self {
            hub,
            thread: thread.to_owned(),
            run: run.to_owned(),
        }
    }
}

impl ApprovalGate for ParkingApprovalGate {
    /// Parks the gate, then blocks until a decision is delivered for this call.
    /// A hub closed before the decision arrives fails the gate.
    fn decide(
        &mut self,
        call_id: &str,
        name: &str,
        args: &Value,
    ) -> Result<ApprovalDecision, FactoryError> {
        let mut state = self.hub.lock()?;
        if state.closed {
            return Err(FactoryError::new(
                "approval hub closed before a decision arrived",
            ));
        }
        state.arm(call_id, name, &self.thread, &self.run, args);
        self.hub.changed.notify_all();
        loop {
            if state.closed {
                return Err(FactoryError::new(
                    "approval hub closed before a decision arrived",
                ));
            }
            if let Some(decision) =
                state.take_decision(call_id, Some(&self.thread), Some(&self.run))
            {
                return Ok(decision);
            }
            state = self.hub.wait(state)?;
        }
    }
}
