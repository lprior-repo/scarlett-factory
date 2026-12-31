use scarlett_flow::check::check;
use scarlett_flow::engine::{Admission, Command, Event, Out, Outcome, State, Status, apply};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::env;
use std::hint::black_box;
use std::rc::Rc;
use std::time::{Duration, Instant};

const MIN_STEPS: usize = 2;
const MAX_STEPS: usize = scarlett_flow::limits::MAX_GRAPH_NODES;
const MAX_REPETITIONS: usize = 100;
const DEFAULT_STEPS: usize = 10;
const DEFAULT_REPETITIONS: usize = 1;

fn benchmark_graph(steps: usize) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = (0..steps)
        .map(|index| {
            let mut node = Node::new(format!("node_{index}"));
            node.join = Join::Any;
            if index + 1 < steps {
                node.groups = vec![Group::first(vec![EdgeId::new(index as u32)])];
            }
            node
        })
        .collect();
    graph.edges = (0..steps - 1)
        .map(|index| {
            Edge::new(
                EdgeId::new(index as u32),
                NodeId::new(index as u32),
                NodeId::new((index + 1) as u32),
            )
        })
        .collect();
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new((steps - 1) as u32));
    check(graph).map_err(|issues| format!("graph rejected with {} issue(s)", issues.len()))
}

fn turn(state: State, out: Out, event: Event) -> (State, Out) {
    let (state, out) = apply(black_box(state), black_box(event), black_box(out));
    (black_box(state), black_box(out))
}

fn command_firing(commands: &[Command]) -> Result<FiringId, String> {
    let mut found = None;
    for command in commands {
        if let Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } = command
        {
            if found.replace(*firing).is_some() {
                return Err("multiple pending admissions".to_owned());
            }
        }
    }
    found.ok_or_else(|| "missing step admission".to_owned())
}

fn start_command(commands: &[Command]) -> Result<(FiringId, NodeId, u32), String> {
    let mut found = None;
    for command in commands {
        if let Command::Start {
            firing,
            node,
            attempt,
            ..
        } = command
        {
            if found.replace((*firing, *node, *attempt)).is_some() {
                return Err("multiple step starts".to_owned());
            }
        }
    }
    found.ok_or_else(|| "missing step start".to_owned())
}

fn proposed_edge(commands: &[Command], expected: EdgeId) -> Result<(), String> {
    let mut groups = 0;
    for command in commands {
        if let Command::Resolve {
            groups: resolved, ..
        } = command
        {
            groups += resolved.len();
            for group in resolved {
                if group.candidates.len() != 1 || group.candidates[0].edge != expected {
                    return Err("route candidate did not match the chain edge".to_owned());
                }
            }
        }
    }
    if groups != 1 {
        return Err("missing or duplicate route group".to_owned());
    }
    Ok(())
}

fn prelude(mut state: State, mut out: Out) -> Result<(State, Out, FiringId), String> {
    (state, out) = turn(
        state,
        out,
        Event::Started {
            context: Rc::new(json!({"benchmark": true})),
            entry: Some(NodeId::new(0)),
            execution: 1,
            max_executions: 1,
        },
    );
    if out.commands
        != [Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("unexpected run admission command".to_owned());
    }
    (state, out) = turn(
        state,
        out,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    if out.commands.len() != 1 {
        return Err("unexpected entry admission commands".to_owned());
    }
    let firing = command_firing(&out.commands)?;
    if firing != FiringId::new(1) {
        return Err("run admission did not create the first chain firing".to_owned());
    }
    Ok((state, out, firing))
}

fn run(steps: usize) -> Result<Duration, String> {
    let checked = benchmark_graph(steps)?;
    let (mut state, mut out, mut firing) = prelude(scarlett_flow::start(checked), Out::default())?;
    let started = Instant::now();
    for index in 0..steps {
        (state, out) = turn(
            state,
            out,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        let (actual, node, attempt) = start_command(&out.commands)?;
        if actual != firing || node != NodeId::new(index as u32) || attempt != 1 {
            return Err("admission did not start the expected chain node".to_owned());
        }
        (state, out) = turn(state, out, Event::StepStarted { firing, attempt });
        (state, out) = turn(
            state,
            out,
            Event::Finished {
                firing,
                attempt,
                outcome: Outcome::new(Status::Success, json!(null)),
            },
        );
        if index + 1 < steps {
            let edge = EdgeId::new(index as u32);
            proposed_edge(&out.commands, edge)?;
            (state, out) = turn(
                state,
                out,
                Event::Routed {
                    firing,
                    attempt,
                    choices: vec![scarlett_flow::engine::Choice {
                        group: 0,
                        edge: Some(edge),
                        draw: None,
                        reason: None,
                        blocked: false,
                    }],
                },
            );
            firing = command_firing(&out.commands)?;
        } else {
            (state, out) = turn(
                state,
                out,
                Event::Routed {
                    firing,
                    attempt,
                    choices: Vec::new(),
                },
            );
            if !state.finished()
                || out.commands
                    != [
                        Command::Release(scarlett_flow::graph::ScopeId::new(0)),
                        Command::Finish {
                            status: scarlett_flow::engine::RunStatus::Success,
                            restart: None,
                            never_ran: Vec::new(),
                        },
                    ]
            {
                return Err("final route did not release and finish cleanly".to_owned());
            }
        }
    }
    if !state.errors().is_empty() {
        return Err("engine reported errors".to_owned());
    }
    Ok(started.elapsed())
}

fn parse_value(
    args: &mut impl Iterator<Item = String>,
    name: &str,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    let value = args
        .next()
        .ok_or_else(|| format!("missing value for {name}"))?;
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("invalid {name}"))?;
    if parsed < min || parsed > max {
        return Err(format!("{name} must be between {min} and {max}"));
    }
    Ok(parsed)
}

fn main() -> Result<(), String> {
    let mut steps = DEFAULT_STEPS;
    let mut repetitions = DEFAULT_REPETITIONS;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--steps" => steps = parse_value(&mut args, "steps", MIN_STEPS, MAX_STEPS)?,
            "--repetitions" => {
                repetitions = parse_value(&mut args, "repetitions", 1, MAX_REPETITIONS)?
            }
            _ => return Err(format!("unknown argument: {arg}")),
        }
    }
    let mut elapsed = Vec::with_capacity(repetitions);
    for _ in 0..repetitions {
        elapsed.push(run(steps)?);
    }
    let total: u128 = elapsed.iter().map(|duration| duration.as_nanos()).sum();
    println!(
        "steps={steps} repetitions={repetitions} count={}",
        steps * repetitions
    );
    println!(
        "elapsed_ns_total={total} elapsed_ns_per_chain={}",
        total / repetitions as u128
    );
    Ok(())
}
