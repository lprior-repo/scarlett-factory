use super::Event;
use super::state::{Stage, State};
use crate::ids::FiringId;
use crate::limits::{MAX_LOG_BYTES, MAX_LOG_RECORDS};

pub(super) fn check(s: &State) -> Result<(), String> {
    let graph = s.live.graph();
    if s.running > s.open {
        return Err("running exceeds open".to_owned());
    }
    if s.firings
        .iter()
        .any(|firing| graph.nodes.get(firing.node.as_usize()).is_none())
    {
        return Err("firing references an unknown node".to_owned());
    }
    if s.held.len() != graph.scopes.len() {
        return Err("held does not match scopes".to_owned());
    }
    if s.finished()
        && (s.running != 0
            || s.open != 0
            || s.pending_routes != 0
            || !s.parked.is_empty()
            || !s.queue.is_empty())
    {
        return Err("finished state has remaining work".to_owned());
    }
    if s.slots.len() != graph.nodes.len() {
        return Err("slots do not match nodes".to_owned());
    }
    let running = s
        .firings
        .iter()
        .filter(|firing| firing.stage == Stage::Running)
        .count();
    if s.running != running {
        return Err("running does not match running firings".to_owned());
    }
    if s.log_count > MAX_LOG_RECORDS || s.log_bytes > MAX_LOG_BYTES {
        return Err("log exceeds the maximum".to_owned());
    }
    Ok(())
}

pub(super) fn event_firing(event: &Event) -> Option<FiringId> {
    match event {
        Event::Admitted { firing, .. } => *firing,
        Event::StepStarted { firing, .. }
        | Event::Progress { firing, .. }
        | Event::Finished { firing, .. }
        | Event::Routed { firing, .. }
        | Event::Elapsed { firing, .. }
        | Event::Deliver { firing, .. } => Some(*firing),
        Event::Started { .. }
        | Event::StartedUnder { .. }
        | Event::StartedWithCounts { .. }
        | Event::Cancel(_)
        | Event::Kill(_)
        | Event::Acquired(_)
        | Event::ScopeFailed(_)
        | Event::RejectedPayload => None,
    }
}

pub(super) fn assert_changed_firings(s: &State, firing: Option<FiringId>, prior: usize) {
    let graph = s.live.graph();
    if let Some(item) = firing.and_then(|id| s.firing(id)) {
        assert!(graph.nodes.get(item.node.as_usize()).is_some());
        if item.stage == Stage::Running {
            assert!(s.running != 0);
        }
    }
    assert!(prior <= s.firings.len());
    if let Some(added) = s.firings.get(prior..) {
        assert!(added.iter().all(|item| {
            if graph.nodes.get(item.node.as_usize()).is_none() {
                return false;
            }
            match item.stage {
                Stage::Running => s.running != 0,
                _ => true,
            }
        }));
    }
}

fn assert_finished_quiescent(s: &State) {
    if !s.finished() {
        return;
    }
    assert_eq!(s.running, 0, "finished state has running firings");
    assert_eq!(s.open, 0, "finished state has open firings");
    assert_eq!(s.pending_routes, 0, "finished state has pending routes");
    assert!(s.parked.is_empty(), "finished state has parked nodes");
    assert!(s.queue.is_empty(), "finished state has queued records");
}

pub(super) fn assert_state(s: &State) {
    let graph = s.live.graph();
    assert!(s.running <= s.open, "running exceeds open");
    assert_eq!(
        s.held.len(),
        graph.scopes.len(),
        "held does not match scopes"
    );
    assert_eq!(s.slots.len(), graph.nodes.len(), "slots do not match nodes");
    assert!(
        s.log_count <= MAX_LOG_RECORDS,
        "log record count exceeds the maximum"
    );
    assert!(s.log_bytes <= MAX_LOG_BYTES, "log bytes exceed the maximum");
    assert_finished_quiescent(s);
}
