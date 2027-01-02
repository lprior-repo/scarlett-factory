mod admit;
mod choose;
mod env;
mod fan;
mod guards;
mod invariants;
mod owed;
#[cfg(kani)]
mod proofs;
mod quota;
mod region;
mod restart;
mod retry;
mod rules;
mod routing;
mod settle;
mod snapshot;
mod splice;
mod state;
mod stop;
mod template;
mod tokens;
mod work;

pub use owed::owed;
pub use protocol::*;
pub use rules::{Rules, RulesVersion};
pub(crate) use quota::replay_input;
pub use snapshot::SnapshotError;
pub use state::State;
pub use state::{FiringSnapshot, StageSnapshot};

mod protocol;

use crate::CheckedGraph;
use crate::graph::*;
use crate::ids::{FiringId, NodeId};
use serde_json::Value;
use state::{Band, Firing, Phase, Stage};
use std::rc::Rc;

#[inline]
pub fn apply(mut state: State, event: Event, mut out: Out) -> (State, Out) {
    let firing = invariants::event_firing(&event);
    let prior_firings = state.firings.len();
    advance(&mut state, event, &mut out);
    invariants::assert_state(&state);
    invariants::assert_changed_firings(&state, firing, prior_firings);
    (state, out)
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("Engine error: {message}")]
pub struct EngineError {
    message: String,
}

impl EngineError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

pub fn audit(state: &State) -> Result<(), EngineError> {
    invariants::check(state).map_err(EngineError::new)
}

fn advance(state: &mut State, event: Event, out: &mut Out) {
    state.replay_pending.clear();
    out.records.clear();
    out.commands.clear();
    if matches!(&event, Event::RejectedPayload) {
        return reject_payload(state, out);
    }
    let allowed = quota::admit(state, &event);
    if allowed.is_none() {
        quota::discard(event);
        return reject_payload(state, out);
    }
    if consume_late_timer(state, &event) {
        out.records.push(Record::Host(event));
        return quota::account(state, out, allowed);
    }
    if state.finished() {
        let kind = match &event {
            Event::Routed { firing, .. } => match state.firing(*firing) {
                Some(item) if item.killed => ErrorKind::UnknownDecision,
                _ => ErrorKind::AfterFinish,
            },
            Event::Admitted { firing: None, .. } => {
                if state.firings.is_empty() {
                    ErrorKind::AfterFinish
                } else {
                    ErrorKind::AlreadyFinished
                }
            }
            Event::Admitted { .. } => ErrorKind::AfterFinish,
            _ => ErrorKind::AfterFinish,
        };
        out.records.push(Record::Host(event));
        state.error(kind, out);
        return quota::account(state, out, allowed);
    }
    dispatch_event(state, &event, out);
    out.records.insert(0, Record::Host(event));
    drain(state, out);
    settle::finish(state, out);
    quota::account(state, out, allowed);
}

fn reject_payload(state: &mut State, out: &mut Out) {
    out.records.push(Record::Host(Event::RejectedPayload));
    state.error(ErrorKind::Limit, out);
    settle::finish(state, out);
    quota::account(state, out, None);
}

fn drain(state: &mut State, out: &mut Out) {
    loop {
        while let Some(record) = state.queue.pop_front() {
            dispatch(state, record, out);
        }
        if !splice::release(state) && !fan::promote(state, out) {
            break;
        }
    }
}

fn dispatch(state: &mut State, record: Record, out: &mut Out) {
    match record {
        Record::Host(_) => {}
        Record::Emitted { to, token } => {
            out.records.push(Record::Emitted {
                to,
                token: Token {
                    edge: token.edge,
                    from: token.from,
                    generation: token.generation,
                    payload: Rc::clone(&token.payload),
                },
            });
            tokens::arrive(state, to, token, out);
        }
        Record::Applied {
            firing,
            group,
            edge,
        } => {
            out.records.push(Record::Applied {
                firing,
                group,
                edge,
            });
            routing::emit(state, firing, group, edge, out);
        }
        Record::Expanded {
            node,
            generation,
            copies,
            items,
        } => {
            out.records.push(Record::Expanded {
                node,
                generation,
                copies,
                items,
            });
        }
        Record::FailFast(node) => {
            out.records.push(Record::FailFast(node));
            stop::scope(state, Target::Fan(node), false, out);
        }
        Record::Error(kind) => state.error(kind, out),
    }
}

fn dispatch_event(state: &mut State, event: &Event, out: &mut Out) {
    match event {
        Event::Started {
            context,
            entry,
            execution,
            max_executions,
        }
        | Event::StartedUnder {
            context,
            entry,
            execution,
            max_executions,
            ..
        } => admit::begin(
            state,
            Rc::clone(context),
            *entry,
            *execution,
            *max_executions,
            rules::of(event),
            None,
            out,
        ),
        Event::StartedWithCounts {
            context,
            entry,
            execution,
            max_executions,
            prior_firings,
        } => admit::begin(
            state,
            Rc::clone(context),
            *entry,
            *execution,
            *max_executions,
            rules::of(event),
            Some(prior_firings),
            out,
        ),
        Event::Admitted {
            firing,
            attempt,
            decision,
        } => admit::decide(state, *firing, *attempt, decision.to_owned(), out),
        Event::StepStarted { firing, attempt } => work::started(state, *firing, *attempt, out),
        Event::Progress { .. } | Event::Acquired(_) | Event::ScopeFailed(_) => {}
        Event::Finished {
            firing,
            attempt,
            outcome,
        } => work::finished(state, *firing, *attempt, outcome.to_owned(), out),
        Event::Routed {
            firing,
            attempt,
            choices,
        } => routing::resolve(state, *firing, *attempt, choices, out),
        Event::Elapsed { firing, attempt } => work::elapsed(state, *firing, *attempt, out),
        Event::Cancel(target) => stop::scope(state, target.to_owned(), false, out),
        Event::Kill(target) => stop::scope(state, target.to_owned(), true, out),
        Event::Deliver { firing, value } => stop::deliver(state, *firing, value.to_owned(), out),
        Event::RejectedPayload => {}
    }
}
pub fn start(graph: CheckedGraph) -> State {
    state::start(graph)
}

fn consume_late_timer(state: &mut State, event: &Event) -> bool {
    let Event::Elapsed { firing, attempt } = event else {
        return false;
    };
    let Some(item) = state.firing_mut(*firing) else {
        return false;
    };
    if item.late_timer != Some(*attempt) {
        return false;
    }
    if !item.cancelled && !item.killed {
        return false;
    }
    if item.stage == Stage::Waiting {
        return false;
    }
    item.late_timer = None;
    true
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    fn admitted_state() -> Result<State, String> {
        let graph = Graph {
            nodes: vec![Node::new("entry")],
            entries: vec![NodeId::new(0)],
            ..Graph::default()
        };
        let checked = crate::check(graph).map_err(|issues| format!("{issues:?}"))?;
        let (state, out) = apply(start(checked), Event::default(), Out::default());
        Ok(apply(
            state,
            Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            },
            out,
        )
        .0)
    }

    #[test]
    fn engine_error_displays_message() {
        assert_eq!(EngineError::new("no outgoing edge").to_string(), "Engine error: no outgoing edge");
        assert_eq!(EngineError::new("invalid route").to_string(), "Engine error: invalid route");
    }

    #[test]
    fn audit_displays_engine_error() -> Result<(), String> {
        let mut state = admitted_state()?;
        state.running = 1;
        let error = audit(&state).err().ok_or("expected audit failure")?;
        assert_eq!(error.to_string(), "Engine error: running does not match running firings");
        Ok(())
    }

    #[test]
    fn audit_detects_historical_firing_corruption() -> Result<(), String> {
        let mut state = admitted_state()?;
        audit(&state).map_err(|error| error.to_string())?;
        let item = state.firings.first_mut().ok_or("missing entry firing")?;
        item.node = NodeId::new(u32::MAX);
        assert_eq!(
            audit(&state),
            Err(EngineError::new("firing references an unknown node"))
        );
        Ok(())
    }

    #[test]
    fn audit_detects_running_counter_drift() -> Result<(), String> {
        let mut state = admitted_state()?;
        audit(&state).map_err(|error| error.to_string())?;
        assert_eq!(state.open, 1);
        assert_eq!(state.running, 0);
        state.running = 1;
        assert_eq!(
            audit(&state),
            Err(EngineError::new("running does not match running firings"))
        );
        Ok(())
    }
}
