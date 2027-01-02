use super::{Decision, Delivery, Durable, Fault, Observation};
use crate::flow::store::decision_model::{CompletionEffect, CompletionObservation, completion_effect};
use crate::flow::store::effect_receipt::Effect;
use crate::run_start::checkout::lookup::{Recovery, simulate_observation};
use scarlett_core::{fleet::*, guards, verification};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct World {
    clock_ms: u64,
    storage: BTreeMap<u16, Durable>,
}

struct Worker {
    claim: u64,
    expires_ms: u64,
    online: bool,
    evidence: &'static str,
}

impl Worker {
    fn start(now: u64, fault: Fault) -> Self {
        let evidence = if fault == Fault::VerifierOutage { "" } else {
            "running 1 test\ntest required ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;"
        };
        Self { claim: now + 1, expires_ms: now + 500, online: fault != Fault::LostMachine, evidence }
    }

    fn permit(&self, now: u64, active: u64) -> Result<(), Decision> {
        let observation = CompletionObservation { running: self.online,
            same_claim: guards::current(active, self.claim), lease_live: self.expires_ms > now,
            signalled: false, timer_due: false, inbox_available: true };
        if completion_effect(observation) == CompletionEffect::Rejected {
            return Err(if self.online { Decision::StaleClaim } else { Decision::LostWorker });
        }
        let verified = verification::complete_harness_runs(self.evidence).is_some();
        if !guards::publish(active, self.claim, verified, true) { return Err(Decision::Unverified); }
        Ok(())
    }
}

fn admit(input: Delivery, now: u64) -> Result<(), Decision> {
    let mut snapshot = FleetSnapshot::new();
    let job = input.job.to_string();
    let work = WorkItem::new(WorkId::new(job.as_str()), OwnerId::new("worker"),
        RepoId::new("twin"), Role::new("coding"), Timestamp::from_millis(now),
        ResourceCharge { builds: 1, ..ResourceCharge::ZERO }, ModelTier::Auto);
    if input.fault == Fault::Duplicate { snapshot.backlog.push(work.clone()); }
    snapshot.backlog.push(work);
    let policy = FleetPolicy::new(1, 20, ResourceBudget::UNLIMITED).map_err(|_| Decision::UnexpectedPlan)?;
    let plan = FleetPlan::build(&snapshot, &policy).map_err(|_| Decision::UnexpectedPlan)?;
    if plan.selected.is_empty() && plan.decisions.len() == 2 && plan.decisions.iter().all(|d|
        d.result == DecisionResult::Blocked(BlockReason::DuplicateWork)) {
        return Err(Decision::DuplicateBlocked);
    }
    if !matches!(plan.selected.as_slice(), [only] if only.work_id.as_str() == job) {
        return Err(Decision::UnexpectedPlan);
    }
    Ok(())
}

fn provider(price: u32, fault: Fault) -> Result<u64, Decision> {
    let balance = if fault == Fault::SpentBudget { 0 } else { price };
    match guards::charge_budget(balance, price) {
        guards::BudgetTransition::Remaining(left) => Ok(u64::from(balance - left)),
        guards::BudgetTransition::Terminal(_) => Err(Decision::BudgetBlocked),
    }
}

fn publish(state: &mut Durable, input: Delivery, price: u32, now: u64) -> Result<Decision, Decision> {
    if state.result.is_some() { return Ok(Decision::AlreadyComplete); }
    let parent = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let effect = Effect { org_id: "twin".into(), project_id: "simulation".into(), repository_id: None,
        remote: "memory".into(), target: "refs/heads/main".into(), revision: format!("{:040x}", input.job) };
    let previous = state.remote.map(|job| format!("{job:040x}"));
    let head = match previous.as_deref() {
        Some(oid) => oid,
        None if input.fault == Fault::StaleParent => "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        None => parent,
    };
    match simulate_observation(Some(head), &effect, parent, true) {
        Recovery::Published if state.sealed => {
            state.result = state.remote;
            return Ok(Decision::Reconciled);
        }
        Recovery::Conflict => return Err(Decision::StaleParent),
        Recovery::Finish => {}
        _ => return Err(Decision::UnexpectedPlan),
    }
    admit(input, now)?;
    let worker = Worker::start(now, input.fault);
    let elapsed = if input.fault == Fault::ExpiredLease { 500 } else { 1 };
    worker.permit(now + elapsed, now + 1)?;
    let amount = provider(price, input.fault)?;
    let mut staged = *state;
    staged.sealed = true;
    staged.charges_microusd += amount;
    if input.fault == Fault::InterruptedWrite { return Err(Decision::NotCommitted); }
    *state = staged;
    state.pushes += 1;
    state.remote = Some(input.job);
    if input.fault == Fault::LostAcknowledgement { return Ok(Decision::AwaitingReceipt); }
    state.result = state.remote;
    Ok(Decision::Published)
}

impl World {
    pub(super) fn deliver(&mut self, input: Delivery, price: u32) -> Observation {
        self.clock_ms += u64::from(input.advance_ms);
        let state = self.storage.entry(input.job).or_default();
        let decision = match publish(state, input, price, self.clock_ms) {
            Ok(result) | Err(result) => result,
        };
        Observation { decision, state: *state }
    }
}
