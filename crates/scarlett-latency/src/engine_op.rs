use std::hint::black_box;
use std::rc::Rc;

use scarlett_flow::engine::{Admission, Command, Event, Out, Outcome, State, Status, apply, start};
use scarlett_flow::ids::FiringId;
use scarlett_flow::{CheckedGraph, yaml};
use serde_json::json;

use crate::clock::{Stopwatch, nanos};
use crate::error::{BenchError, Result};
use crate::sampler::Operation;

const ONE_STEP: &str = "nodes: {only: {step: noop}}\n";
const MAX_DRIVE_TURNS: usize = 16;

pub struct Engine;

fn engine(message: &str) -> BenchError {
    BenchError::Engine(String::from(message))
}

fn finish_one_step(salt: u64) -> Result<(u64, State)> {
    let graph = checked_graph()?;
    let started = Event::Started {
        context: Rc::new(json!({"salt": salt})),
        entry: None,
        execution: 0,
        max_executions: 32,
    };
    let watch = Stopwatch::start();
    let (mut state, mut out) = apply(start(black_box(graph)), black_box(started), Out::default());
    let mut step = None;
    for _ in 0..MAX_DRIVE_TURNS {
        let commands = std::mem::take(&mut out.commands);
        if let Some((firing, attempt)) = started_step(&commands) {
            step = Some((firing, attempt));
            let event = Event::StepStarted { firing, attempt };
            (state, out) = apply(state, black_box(event), out);
            break;
        }
        let event = admission(&commands).ok_or_else(|| engine("no admission or start command"))?;
        (state, out) = apply(state, black_box(event), out);
    }
    let (firing, attempt) = step.ok_or_else(|| engine("step never started"))?;
    let outcome = Outcome::new(Status::Success, json!(null));
    let event = Event::Finished {
        firing,
        attempt,
        outcome,
    };
    let (state, out) = apply(state, black_box(event), out);
    let elapsed = watch.elapsed();
    black_box(out);
    Ok((nanos(elapsed)?, state))
}

fn checked_graph() -> Result<CheckedGraph> {
    yaml::load(ONE_STEP).map_err(|error| BenchError::Workflow(error.message))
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

impl Operation for Engine {
    async fn once(&mut self, _index: usize, salt: u64) -> Result<u64> {
        finish_one_step(salt).map(|(elapsed, state)| {
            black_box(state);
            elapsed
        })
    }
}

#[cfg(test)]
mod tests {
    use super::finish_one_step;
    use scarlett_flow::engine::RunStatus;

    #[test]
    fn one_engine_step_runs_from_start_through_finish() {
        let (_, state) = finish_one_step(7).unwrap();
        assert!(state.finished());
        assert_eq!(state.status(), RunStatus::Success);
    }
}
