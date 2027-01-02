use std::hint::black_box;
use std::rc::Rc;

use scarlett_flow::engine::{
    Admission, Command, Control, Event, Out, RunStatus, State, Target, apply, start,
};
use scarlett_flow::ids::FiringId;
use scarlett_flow::{CheckedGraph, yaml};
use serde_json::json;

use crate::clock::{Stopwatch, nanos};
use crate::error::{BenchError, Result};
use crate::sampler::Operation;

const ONE_STEP: &str = "nodes: {only: {step: noop}}\n";
const MAX_DRIVE_TURNS: usize = 16;

pub struct EngineStart;
pub struct EngineCheckpoint;
pub struct EngineCancel;

fn engine(message: &str) -> BenchError {
    BenchError::Engine(String::from(message))
}

fn checked_graph() -> Result<CheckedGraph> {
    yaml::load(ONE_STEP).map_err(|error| BenchError::Workflow(error.message))
}

fn started_event(salt: u64) -> Event {
    Event::Started {
        context: Rc::new(json!({"salt": salt})),
        entry: None,
        execution: 0,
        max_executions: 32,
    }
}

fn started_step(commands: &[Command]) -> Option<(FiringId, u32)> {
    commands.iter().find_map(|command| match command {
        Command::Start {
            firing, attempt, ..
        } => Some((*firing, *attempt)),
        _ => None,
    })
}

fn admission(commands: &[Command]) -> Option<Event> {
    commands.iter().find_map(|command| match command {
        Command::Admit { firing, attempt } => Some(Event::Admitted {
            firing: *firing,
            attempt: *attempt,
            decision: Admission::Admit,
        }),
        _ => None,
    })
}

fn start_engine(salt: u64) -> Result<(u64, State, Out)> {
    let graph = checked_graph()?;
    let event = started_event(salt);
    let watch = Stopwatch::start();
    let (state, out) = apply(start(black_box(graph)), black_box(event), Out::default());
    let elapsed = watch.elapsed();
    if state.finished() {
        return Err(engine("started engine finished immediately"));
    }
    if out.commands.is_empty() {
        return Err(engine("started engine emitted no commands"));
    }
    Ok((nanos(elapsed)?, state, out))
}

fn mid_run_state(salt: u64) -> Result<(CheckedGraph, State)> {
    let graph = checked_graph()?;
    let (mut state, mut out) = apply(start(graph.clone()), started_event(salt), Out::default());
    for _ in 0..MAX_DRIVE_TURNS {
        let commands = std::mem::take(&mut out.commands);
        if let Some((firing, attempt)) = started_step(&commands) {
            let event = Event::StepStarted { firing, attempt };
            (state, out) = apply(state, event, out);
            return Ok((graph, state));
        }
        let event = admission(&commands).ok_or_else(|| engine("no admission or start command"))?;
        (state, out) = apply(state, event, out);
    }
    Err(engine("step never started"))
}

fn checkpoint(salt: u64) -> Result<(u64, State)> {
    let (graph, state) = mid_run_state(salt)?;
    let original_status = state.status();
    let watch = Stopwatch::start();
    let bytes = state
        .snapshot()
        .map_err(|error| BenchError::Engine(error.to_string()))?;
    let restored = State::restore(graph, black_box(&bytes))
        .map_err(|error| BenchError::Engine(error.to_string()))?;
    let elapsed = watch.elapsed();
    if restored.live().graph().nodes.len() != 1 {
        return Err(engine("restored graph has the wrong node count"));
    }
    if restored.status() != original_status {
        return Err(engine("restored status differs from the original"));
    }
    Ok((nanos(elapsed)?, restored))
}

fn running_state() -> Result<(State, Out, FiringId)> {
    let graph = checked_graph()?;
    let firing = FiringId::new(1);
    let (mut state, mut out) = apply(start(graph), Event::default(), Out::default());
    let admitted = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    (state, out) = apply(state, admitted, out);
    let admitted = Event::Admitted {
        firing: Some(firing),
        attempt: 1,
        decision: Admission::Admit,
    };
    (state, out) = apply(state, admitted, out);
    let started = out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Start {
                firing: id,
                attempt: 1,
                ..
            } if *id == firing
        )
    });
    if !started {
        return Err(engine("cancel setup did not start the expected firing"));
    }
    let event = Event::StepStarted { firing, attempt: 1 };
    (state, out) = apply(state, event, out);
    if state.finished() || !state.errors().is_empty() {
        return Err(engine("cancel setup did not reach a running step"));
    }
    Ok((state, out, firing))
}

fn cancel() -> Result<(u64, State)> {
    let (state, out, firing) = running_state()?;
    let event = Event::Cancel(Target::Root);
    let watch = Stopwatch::start();
    let (state, out) = apply(state, black_box(event), out);
    let elapsed = watch.elapsed();
    let cancelled = out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Control {
                firing: id,
                control: Control::Cancel,
            } if *id == firing
        )
    });
    if !cancelled {
        return Err(engine("cancel did not emit Control::Cancel for the running step"));
    }
    if state.status() != RunStatus::Cancelled {
        return Err(engine("cancelled engine has the wrong status"));
    }
    black_box(out);
    Ok((nanos(elapsed)?, state))
}

impl Operation for EngineStart {
    async fn once(&mut self, _index: usize, salt: u64) -> Result<u64> {
        start_engine(salt).map(|(elapsed, state, out)| {
            black_box((state, out));
            elapsed
        })
    }
}

impl Operation for EngineCheckpoint {
    async fn once(&mut self, _index: usize, salt: u64) -> Result<u64> {
        checkpoint(salt).map(|(elapsed, state)| {
            black_box(state);
            elapsed
        })
    }
}

impl Operation for EngineCancel {
    async fn once(&mut self, _index: usize, _salt: u64) -> Result<u64> {
        cancel().map(|(elapsed, state)| {
            black_box(state);
            elapsed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{cancel, checkpoint, running_state, start_engine};
    use scarlett_flow::engine::{Command, Control, Event, RunStatus, Target, apply};

    #[test]
    fn start_leaves_a_live_engine_with_commands() {
        let (_, state, out) = start_engine(7).unwrap();
        assert!(!state.finished());
        assert!(!out.commands.is_empty());
    }

    #[test]
    fn checkpoint_restores_the_graph_and_status() {
        let (_, state) = checkpoint(7).unwrap();
        assert_eq!(state.live().graph().nodes.len(), 1);
        assert_eq!(state.status(), RunStatus::Success);
    }

    #[test]
    fn cancel_marks_the_running_root_cancelled() {
        let (state, out, firing) = running_state().unwrap();
        let (state, out) = apply(state, Event::Cancel(Target::Root), out);
        assert!(!state.finished());
        assert_eq!(state.status(), RunStatus::Cancelled);
        assert!(out.commands.iter().any(|command| {
            matches!(
                command,
                Command::Control {
                    firing: id,
                    control: Control::Cancel,
                } if *id == firing
            )
        }));
        let (_, state) = cancel().unwrap();
        assert!(!state.finished());
        assert_eq!(state.status(), RunStatus::Cancelled);
    }
}
