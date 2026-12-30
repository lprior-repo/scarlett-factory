mod admit;
mod choose;
mod env;
mod fan;
mod guards;
mod owed;
#[cfg(kani)]
mod proofs;
mod quota;
mod region;
mod retry;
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
pub(crate) use quota::replay_input;
pub use snapshot::SnapshotError;
pub use state::State;

mod protocol;

use crate::graph::*;
use crate::ids::{FiringId, NodeId};
use crate::CheckedGraph;
use serde_json::Value;
use std::rc::Rc;
use state::{Band, Firing, Phase, Stage};
pub fn apply(mut state: State, event: Event, mut out: Out) -> (State, Out) {
    state.replay_pending.clear();
    out.records.clear();
    out.commands.clear();
    if matches!(&event, Event::RejectedPayload) {
        reject_payload(&mut state, &mut out);
        return (state, out);
    }
    let allowed = quota::admit(&state, &event);
    if allowed.is_none() {
        quota::discard(event);
        reject_payload(&mut state, &mut out);
        return (state, out);
    }
    if consume_late_timer(&mut state, &event) {
        out.records.push(Record::Host(event));
        quota::account(&mut state, &mut out, allowed);
        return (state, out);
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
        state.error(kind, &mut out);
        quota::account(&mut state, &mut out, allowed);
        return (state, out);
    }
    dispatch_event(&mut state, &event, &mut out);
    out.records.insert(0, Record::Host(event));
    drain(&mut state, &mut out);
    settle::finish(&mut state, &mut out);
    quota::account(&mut state, &mut out, allowed);
    (state, out)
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
        } => admit::begin(
            state,
            Rc::clone(context),
            *entry,
            *execution,
            *max_executions,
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
    if item.late_timer != Some(*attempt)
        || (!item.cancelled && !item.killed)
        || item.stage == Stage::Waiting
    {
        return false;
    }
    item.late_timer = None;
    true
}
