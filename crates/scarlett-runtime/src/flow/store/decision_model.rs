use super::types::StepKey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate<'a> {
    pub key: StepKey,
    pub queue: &'a str,
    pub machine: &'a str,
    pub queued: bool,
    pub run_active: bool,
    pub held: bool,
    pub timer_due: bool,
    pub local_lease: bool,
    pub version_matches: bool,
    pub created_order: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionEffect {
    Rejected,
    FinishAndEnqueue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionObservation {
    pub running: bool,
    pub same_claim: bool,
    pub lease_live: bool,
    pub signalled: bool,
    pub timer_due: bool,
    pub inbox_available: bool,
}

pub fn choose_claim(candidates: &[Candidate<'_>], queue: &str, machine: &str) -> Option<StepKey> {
    candidates.iter().filter(|candidate| {
        candidate.queue == queue
            && queue != "wait"
            && candidate.queued
            && candidate.run_active
            && !candidate.held
            && !candidate.timer_due
            && !(queue == "local_lease" && candidate.local_lease)
            && candidate.version_matches
            && (candidate.machine == machine || candidate.machine.is_empty())
    }).min_by_key(|candidate| (
        candidate.machine != machine,
        candidate.created_order,
        candidate.key.run_id,
        candidate.key.execution,
        candidate.key.firing,
        candidate.key.attempt,
    )).map(|candidate| candidate.key)
}

pub fn completion_effect(observation: CompletionObservation) -> CompletionEffect {
    if observation.running && observation.same_claim && observation.lease_live
        && !observation.signalled && !observation.timer_due && observation.inbox_available
    {
        CompletionEffect::FinishAndEnqueue
    } else {
        CompletionEffect::Rejected
    }
}
