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

struct Pending {
    state: State,
    out: Out,
    firing: FiringId,
    attempt: u32,
}

fn engine(message: &str) -> BenchError {
    BenchError::Engine(String::from(message))
}

impl Engine {
    fn finish_one_step(&self, salt: u64) -> Result<u64> {
        let Pending {
            state,
            out,
            firing,
            attempt,
        } = until_step_started(salt)?;
        let outcome = Outcome::new(Status::Success, json!(null));
        let event = Event::Finished {
            firing,
            attempt,
            outcome,
        };
        let (state, out) = (black_box(state), black_box(out));
        let watch = Stopwatch::start();
        let (state, out) = apply(state, black_box(event), out);
        let elapsed = watch.elapsed();
        black_box((state, out));
        nanos(elapsed)
    }
}

fn until_step_started(salt: u64) -> Result<Pending> {
    let started = Event::Started {
        context: Rc::new(json!({"salt": salt})),
        entry: None,
        execution: 0,
        max_executions: 32,
    };
    let (mut state, mut out) = apply(start(checked_graph()?), started, Out::default());
    for _ in 0..MAX_DRIVE_TURNS {
        let commands = std::mem::take(&mut out.commands);
        if let Some((firing, attempt)) = started_step(&commands) {
            let event = Event::StepStarted { firing, attempt };
            (state, out) = apply(state, event, out);
            return Ok(Pending {
                state,
                out,
                firing,
                attempt,
            });
        }
        let event = admission(&commands).ok_or_else(|| engine("no admission or start command"))?;
        (state, out) = apply(state, event, out);
    }
    Err(engine("step never started"))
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
        self.finish_one_step(salt)
    }
}
