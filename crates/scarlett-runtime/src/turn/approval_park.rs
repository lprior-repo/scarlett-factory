use crate::turn::FactoryError;
use crate::turn::controller_turn::{ApprovalDecision, AsyncApprovalGate};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

use crate::turn::controller_chat::{CancelFlag, TurnFuture};

pub const DEFAULT_DECLINE_REASON: &str = "Tool call was not approved by the user";

pub type ParkedGate = (String, String, Option<String>, Option<String>, Value);

fn poisoned() -> FactoryError {
    FactoryError::new("approval state lock poisoned")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Field<'a> {
    #[default]
    Any,
    Is(&'a str),
    Untagged,
}

impl Field<'_> {
    fn admits(self, tag: Option<&str>) -> bool {
        match (self, tag) {
            (Field::Any, _) => true,
            (Field::Is(wanted), Some(owner)) => wanted == owner,
            (Field::Is(_), None) | (Field::Untagged, Some(_)) => false,
            (Field::Untagged, None) => true,
        }
    }
}

fn named(value: Option<&str>) -> Field<'_> {
    value.map_or(Field::Any, Field::Is)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateScope<'a> {
    pub call: Option<&'a str>,
    pub thread: Field<'a>,
    pub run: Field<'a>,
}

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

struct Gate {
    owner: Owner,
    tool: String,
    args: Value,
}

struct Suspension {
    owner: Owner,
    tool_name: String,
    resume_schema: Option<Value>,
    claimed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Resume {
    pub call: String,
    pub run: String,
    pub data: Value,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Response<'a> {
    pub decision: Option<&'a str>,
    pub call: Option<&'a str>,
    pub thread: Option<&'a str>,
    pub run: Option<&'a str>,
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

#[derive(Default)]
pub struct ApprovalRegistry {
    gates: Vec<Gate>,
    resolved: Vec<(Gate, ApprovalDecision)>,
    always_allow: Vec<(String, Option<String>)>,
    suspensions: Vec<Suspension>,
    resumes: Vec<Resume>,
    closed: bool,
}

impl ApprovalRegistry {
    pub fn arm(&mut self, call: &str, tool: &str, thread: &str, run: &str, args: &Value) {
        self.arm_tagged(call, tool, Some(thread), Some(run), args);
    }

    pub fn arm_tagged(
        &mut self,
        call: &str,
        tool: &str,
        thread: Option<&str>,
        run: Option<&str>,
        args: &Value,
    ) {
        let owner = owner(call, thread, run);
        // A response carries only a call ID. Never retarget an outstanding
        // prompt: a delayed approval would authorize the replacement.
        if self.gates.iter().any(|gate| gate.owner == owner) {
            return;
        }
        self.resolved
            .retain(|(gate, _)| gate.owner != owner || (gate.tool == tool && gate.args == *args));
        if !self.resolved.iter().any(|(gate, _)| gate.owner == owner) {
            self.gates.push(Gate {
                owner,
                tool: tool.to_owned(),
                args: args.clone(),
            });
        }
    }

    pub fn pending_tool_for(&self, thread: &str, run: &str) -> Option<String> {
        let matches = |owner: &Owner| {
            owner.thread.as_deref() == Some(thread) && owner.run.as_deref() == Some(run)
        };
        self.suspensions
            .iter()
            .find(|pending| matches(&pending.owner))
            .map(|pending| pending.tool_name.clone())
            .or_else(|| {
                self.gates
                    .iter()
                    .find(|gate| matches(&gate.owner))
                    .map(|gate| gate.tool.clone())
            })
    }

    pub fn has_suspensions(&self) -> bool {
        !self.suspensions.is_empty()
    }

    pub fn gate_count(&self) -> usize {
        self.gates.len()
    }

    pub fn approval_tool_name(
        &self,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<&str> {
        let scope = GateScope {
            call,
            thread: named(thread),
            run: named(run),
        };
        self.gates
            .iter()
            .find(|gate| gate.owner.matches(&scope))
            .map(|gate| gate.tool.as_str())
    }

    pub fn is_armed(&self, call: Option<&str>, thread: Option<&str>, run: Option<&str>) -> bool {
        self.is_armed_in(&GateScope {
            call,
            thread: named(thread),
            run: named(run),
        })
    }

    pub fn is_armed_in(&self, scope: &GateScope<'_>) -> bool {
        self.gates.iter().any(|g| g.owner.matches(scope))
    }

    pub fn decision_for(&self, call: &str, thread: &str, run: &str) -> Option<&ApprovalDecision> {
        self.decision_for_gate(call, Some(thread), Some(run))
    }

    pub fn decision_for_gate(
        &self,
        call: &str,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<&ApprovalDecision> {
        let key = owner(call, thread, run);
        self.resolved
            .iter()
            .find(|(gate, _)| gate.owner == key)
            .map(|(_, decision)| decision)
    }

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

    pub fn respond(&mut self, response: Response<'_>) -> Value {
        if self.closed {
            return json!({ "accepted": false, "reason": "not_pending" });
        }
        if !matches!(
            response.decision,
            Some("approve" | "decline" | "always_allow_category")
        ) {
            return json!({ "accepted": false, "reason": "invalid_decision" });
        }
        let scope = response.scope();
        let matched: Vec<usize> = self
            .gates
            .iter()
            .enumerate()
            .filter(|(_, g)| g.owner.matches(&scope))
            .map(|(i, _)| i)
            .collect();
        let [index] = matched.as_slice() else {
            let reason = if self.gates.is_empty() {
                "not_pending"
            } else {
                "stale_tool_call"
            };
            return json!({ "accepted": false, "reason": reason });
        };
        let gate = self.gates.remove(*index);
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
        self.resolved.push((gate, resolved));
        json!({ "accepted": true })
    }

    pub fn cancel(&mut self, scope: &GateScope<'_>) -> Vec<String> {
        self.suspensions
            .retain(|pending| !pending.owner.matches(scope));
        self.release(scope, || ApprovalDecision::Denied {
            reason: decline_reason(None),
        })
    }

    pub fn detach(&mut self, scope: &GateScope<'_>) -> Vec<String> {
        self.release(scope, || ApprovalDecision::Detached)
    }

    fn discard(&mut self, scope: &GateScope<'_>) {
        self.gates.retain(|gate| !gate.owner.matches(scope));
        self.resolved.retain(|(gate, _)| !gate.owner.matches(scope));
    }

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
                self.resolved.push((gate, decision()));
                id
            })
            .collect()
    }

    fn take_decision(
        &mut self,
        owner: &Owner,
        tool: &str,
        args: &Value,
    ) -> Option<ApprovalDecision> {
        let index = self.resolved.iter().position(|(gate, _)| {
            gate.owner == *owner && gate.tool == tool && gate.args == *args
        })?;
        Some(self.resolved.remove(index).1)
    }

    pub fn grant_category(&mut self, tool: &str, thread: &str) {
        if !self
            .always_allow
            .iter()
            .any(|(name, scoped)| name == tool && scoped.as_deref() == Some(thread))
        {
            self.always_allow
                .push((tool.to_owned(), Some(thread.to_owned())));
        }
    }

    pub fn always_allowed(&self) -> &[(String, Option<String>)] {
        &self.always_allow
    }

    pub fn remove_grant(&mut self, tool: &str, thread: &str) -> bool {
        let before = self.always_allow.len();
        self.always_allow
            .retain(|(name, scope)| name != tool || scope.as_deref() != Some(thread));
        before != self.always_allow.len()
    }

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
            resume_schema: None,
            claimed: false,
        });
    }

    pub fn has_suspension(&self, call: &str, thread: &str, run: &str) -> bool {
        let key = owner(call, Some(thread), Some(run));
        self.suspensions.iter().any(|s| s.owner == key)
    }

    fn resolve_suspension(
        &self,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<usize> {
        let thread = thread?;
        let scope = GateScope {
            call,
            thread: Field::Is(thread),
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

    pub fn claim_suspension(
        &mut self,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Value {
        let Some(index) = self.resolve_suspension(call, thread, run) else {
            return json!({ "accepted": false, "reason": "no_pending_suspension" });
        };
        let Some(suspension) = self.suspensions.get_mut(index) else {
            return json!({ "accepted": false, "reason": "not_pending" });
        };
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

    pub fn respond_to_suspension(
        &mut self,
        data: Value,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<Resume> {
        if self.closed {
            return None;
        }
        let index = self.resolve_suspension(call, thread, run)?;
        let suspension = self.suspensions.remove(index);
        let run = match suspension.owner.run {
            Some(run) => run,
            None => String::new(),
        };
        let resume = Resume {
            call: suspension.owner.call,
            run,
            data,
        };
        self.resumes.push(resume.clone());
        Some(resume)
    }

    pub fn has_pending_suspension(
        &self,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> bool {
        self.resolve_suspension(call, thread, run).is_some()
    }

    pub fn suspension_tool_name(
        &self,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Option<String> {
        let index = self.resolve_suspension(call, thread, run)?;
        Some(self.suspensions.get(index)?.tool_name.clone())
    }

    pub fn suspension_resume_schema(&self, call: Option<&str>, thread: Option<&str>, run: Option<&str>) -> Option<&Value> {
        let index = self.resolve_suspension(call, thread, run)?;
        self.suspensions.get(index)?.resume_schema.as_ref()
    }

    pub fn resumes(&self) -> &[Resume] {
        &self.resumes
    }

    fn take_resume(&mut self, call: &str, run: &str) -> Option<Resume> {
        let index = self
            .resumes
            .iter()
            .position(|r| r.call == call && r.run == run)?;
        Some(self.resumes.remove(index))
    }
}

fn decline_reason(reason: Option<&str>) -> String {
    match reason {
        Some(r) if !r.trim().is_empty() => r.to_owned(),
        _ => DEFAULT_DECLINE_REASON.to_owned(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkWait {
    Parked,
    Closed,
    TimedOut,
}

#[derive(Default)]
pub struct ApprovalHub {
    state: Mutex<ApprovalRegistry>,
    changed: Condvar,
    async_changed: Notify,
}

impl ApprovalHub {
    fn lock(&self) -> Result<MutexGuard<'_, ApprovalRegistry>, FactoryError> {
        self.state.lock().map_err(|_| poisoned())
    }

    fn wait<'a>(
        &self,
        guard: MutexGuard<'a, ApprovalRegistry>,
    ) -> Result<MutexGuard<'a, ApprovalRegistry>, FactoryError> {
        self.changed.wait(guard).map_err(|_| poisoned())
    }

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

    pub fn with_state<T>(
        &self,
        f: impl FnOnce(&mut ApprovalRegistry) -> T,
    ) -> Result<T, FactoryError> {
        let out = f(&mut *self.lock()?);
        self.changed.notify_all();
        self.async_changed.notify_waiters();
        Ok(out)
    }

    pub fn respond_to_approval(&self, response: Response<'_>) -> Result<Value, FactoryError> {
        self.with_state(|state| state.respond(response))
    }

    pub fn cancel(&self, scope: &GateScope<'_>) -> Result<Vec<String>, FactoryError> {
        self.with_state(|state| state.cancel(scope))
    }

    pub fn detach(&self, scope: &GateScope<'_>) -> Result<Vec<String>, FactoryError> {
        self.with_state(|state| state.detach(scope))
    }

    fn discard(&self, scope: &GateScope<'_>) -> Result<(), FactoryError> {
        self.with_state(|state| state.discard(scope))
    }

    pub fn close(&self) -> Result<(), FactoryError> {
        self.lock()?.closed = true;
        self.changed.notify_all();
        self.async_changed.notify_waiters();
        Ok(())
    }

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
            if state.closed {
                return Ok(false);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return Ok(false);
            };
            state = self.wait_within(state, left)?;
        }
    }

    pub fn respond_to_suspension(
        &self,
        data: Value,
        call: Option<&str>,
        thread: Option<&str>,
        run: Option<&str>,
    ) -> Result<Option<Resume>, FactoryError> {
        self.with_state(|state| state.respond_to_suspension(data, call, thread, run))
    }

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

pub struct ParkingApprovalGate {
    hub: Arc<ApprovalHub>,
    thread: String,
    run: String,
    cancel: CancelFlag,
    interactive: Option<String>,
}

impl ParkingApprovalGate {
    pub fn new(hub: Arc<ApprovalHub>, thread: &str, run: &str) -> Self {
        Self::with_cancel(
            hub,
            thread,
            run,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
    }

    pub fn with_cancel(hub: Arc<ApprovalHub>, thread: &str, run: &str, cancel: CancelFlag) -> Self {
        Self {
            hub,
            thread: thread.to_owned(),
            run: run.to_owned(),
            cancel,
            interactive: None,
        }
    }
}

impl ParkingApprovalGate {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn register_gate(&self, call_id: &str, name: &str, args: &Value) -> Result<(), FactoryError> {
        let mut state = self.hub.lock()?;
        if state.closed {
            return Err(FactoryError::new(
                "approval hub closed before a decision arrived",
            ));
        }
        let key = owner(call_id, Some(&self.thread), Some(&self.run));
        if state
            .gates
            .iter()
            .any(|gate| gate.owner == key && (gate.tool != name || gate.args != *args))
        {
            return Err(FactoryError::new(
                "pending tool call changed before approval",
            ));
        }
        state.arm(call_id, name, &self.thread, &self.run, args);
        self.hub.changed.notify_all();
        self.hub.async_changed.notify_waiters();
        Ok(())
    }
}

impl Drop for ParkingApprovalGate {
    fn drop(&mut self) {
        if let Some(call) = self.interactive.take() {
            let _ = self.hub.with_state(|state| {
                let key = owner(&call, Some(&self.thread), Some(&self.run));
                state.suspensions.retain(|pending| pending.owner != key);
                state.take_resume(&call, &self.run);
            });
        }
    }
}

#[cfg(test)]
#[tokio::test]
async fn interactive_answer_is_single_use_and_cancelled_waiter_refuses_answers() {
    let hub = Arc::new(ApprovalHub::default());
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut gate =
        ParkingApprovalGate::with_cancel(Arc::clone(&hub), "thread", "run", Arc::clone(&cancel));
    gate.arm_interactive("call", "ask_user").unwrap();
    assert!(
        hub.respond_to_suspension(json!("wrong"), Some("call"), Some("other"), Some("run"))
            .unwrap()
            .is_none()
    );
    assert!(
        hub.respond_to_suspension(json!("yes"), Some("call"), Some("thread"), Some("run"))
            .unwrap()
            .is_some()
    );
    assert!(
        hub.respond_to_suspension(
            json!("duplicate"),
            Some("call"),
            Some("thread"),
            Some("run")
        )
        .unwrap()
        .is_none()
    );
    assert_eq!(
        gate.await_interactive("call").await.unwrap(),
        Some(json!("yes"))
    );
    gate.arm_interactive("next", "submit_plan").unwrap();
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(gate.await_interactive("next").await.unwrap(), None);
    assert!(
        hub.respond_to_suspension(json!("yes"), Some("next"), Some("thread"), Some("run"))
            .unwrap()
            .is_none()
    );
}

impl AsyncApprovalGate for ParkingApprovalGate {
    fn arm_interactive_schema(&mut self, call: &str, name: &str, schema: Option<&Value>) -> Result<String, FactoryError> {
        self.hub.with_state(|state| {
            if !state.closed && !self.cancel.load(Ordering::Relaxed) {
                state.register_suspension_named(call, &self.thread, &self.run, name);
                if let Some(index) = state.resolve_suspension(Some(call), Some(&self.thread), Some(&self.run)) {
                    if let Some(suspension) = state.suspensions.get_mut(index) {
                        suspension.resume_schema = schema.cloned();
                    }
                }
            }
        })?;
        self.interactive = Some(call.to_owned());
        Ok(self.run.clone())
    }

    fn arm_interactive(&mut self, call: &str, name: &str) -> Result<String, FactoryError> {
        self.hub.with_state(|state| {
            if !state.closed && !self.cancel.load(Ordering::Relaxed) {
                state.register_suspension_named(call, &self.thread, &self.run, name);
            }
        })?;
        self.interactive = Some(call.to_owned());
        Ok(self.run.clone())
    }

    fn await_interactive<'a>(
        &'a mut self,
        call: &'a str,
    ) -> TurnFuture<'a, Result<Option<Value>, FactoryError>> {
        Box::pin(async move {
            loop {
                let notified = self.hub.async_changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let mut state = self.hub.lock()?;
                    if self.cancel.load(Ordering::Relaxed) {
                        let key = owner(call, Some(&self.thread), Some(&self.run));
                        state.suspensions.retain(|pending| pending.owner != key);
                        state.take_resume(call, &self.run);
                        self.interactive = None;
                        return Ok(None);
                    }
                    if state.closed {
                        return Err(FactoryError::new("interactive gate closed"));
                    }
                    if let Some(answer) = state.take_resume(call, &self.run) {
                        self.interactive = None;
                        return Ok(Some(answer.data));
                    }
                    let key = owner(call, Some(&self.thread), Some(&self.run));
                    if !state.suspensions.iter().any(|pending| pending.owner == key) {
                        return Err(FactoryError::new("interactive gate was closed"));
                    }
                }
                tokio::select! {
                    _ = notified => {},
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {},
                }
            }
        })
    }

    fn arm<'a>(
        &'a mut self,
        call_id: &'a str,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<(), FactoryError>> {
        Box::pin(async move { self.register_gate(call_id, name, args) })
    }

    fn decide<'a>(
        &'a mut self,
        call_id: &'a str,
        name: &'a str,
        args: &'a Value,
    ) -> TurnFuture<'a, Result<ApprovalDecision, FactoryError>> {
        Box::pin(async move {
            self.register_gate(call_id, name, args)?;
            let key = owner(call_id, Some(&self.thread), Some(&self.run));
            let scope = GateScope {
                call: Some(call_id),
                thread: Field::Is(&self.thread),
                run: Field::Is(&self.run),
            };
            let mut cleanup =
                CancelGateOnDrop::new(Arc::clone(&self.hub), call_id, &self.thread, &self.run);
            loop {
                let notified = self.hub.async_changed.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();

                let (closed, cancelled, decision) = {
                    let mut state = self.hub.lock()?;
                    if state.closed {
                        (true, false, None)
                    } else if self.cancel.load(Ordering::Relaxed) {
                        state.discard(&scope);
                        (false, true, None)
                    } else {
                        (false, false, state.take_decision(&key, name, args))
                    }
                };
                if closed {
                    return Err(FactoryError::new(
                        "approval hub closed before a decision arrived",
                    ));
                }
                if cancelled {
                    self.hub.changed.notify_all();
                    self.hub.async_changed.notify_waiters();
                    cleanup.disarm();
                    return Err(FactoryError::new("controller turn cancelled"));
                }
                if let Some(decision) = decision {
                    cleanup.disarm();
                    return Ok(decision);
                }
                tokio::select! {
                    _ = notified => {},
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {},
                }
            }
        })
    }
}

struct CancelGateOnDrop {
    hub: Arc<ApprovalHub>,
    call: String,
    thread: String,
    run: String,
    armed: bool,
}

impl CancelGateOnDrop {
    fn new(hub: Arc<ApprovalHub>, call: &str, thread: &str, run: &str) -> Self {
        Self {
            hub,
            call: call.to_owned(),
            thread: thread.to_owned(),
            run: run.to_owned(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelGateOnDrop {
    fn drop(&mut self) {
        if self.armed {
            let scope = GateScope {
                call: Some(&self.call),
                thread: Field::Is(&self.thread),
                run: Field::Is(&self.run),
            };
            let _ = self.hub.discard(&scope);
        }
    }
}

#[cfg(test)]
#[path = "approval_park_model_tests.rs"]
mod model_tests;
