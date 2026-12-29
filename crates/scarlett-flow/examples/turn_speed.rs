use scarlett_flow::check::check;
use scarlett_flow::engine::{Admission, Command, Event, Out, State, Status, apply};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::env;
use std::hint::black_box;
use std::rc::Rc;
use std::time::{Duration, Instant};

const MAX_STEPS: usize = 10_000;
const MAX_REPETITIONS: usize = 100;
const DEFAULT_STEPS: usize = 10_000;
const DEFAULT_REPETITIONS: usize = 1;

fn benchmark_graph(steps: usize) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut entry = Node::new("entry");
    let mut loop_node = Node::new("loop");
    let mut finish = Node::new("finish");
    entry.join = Join::Any;
    loop_node.join = Join::Any;
    finish.join = Join::Any;
    entry.max_firings = 1;
    loop_node.max_firings = u32::try_from(steps + 1).map_err(|_| "steps overflow")?;
    finish.max_firings = 1;
    entry.groups = vec![Group::first(vec![EdgeId::new(0)])];
    loop_node.groups = vec![Group::first(vec![EdgeId::new(1), EdgeId::new(2)])];
    let mut back = Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(1));
    back.back = true;
    back.when = Some(format!("generation + 1 <= {steps}"));
    let mut exit = Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(2));
    exit.when = Some(format!("generation + 1 > {steps}"));
    let graph = Graph {
        nodes: vec![entry, loop_node, finish],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            back,
            exit,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    check(graph).map_err(|issues| format!("graph rejected with {} issue(s)", issues.len()))
}

fn turn(state: State, out: Out, event: Event) -> (State, Out) {
    let (state, out) = apply(black_box(state), black_box(event), black_box(out));
    (black_box(state), black_box(out))
}

struct RunTimings {
    end_to_end: Vec<Duration>,
    apply_only: Vec<Duration>,
}

fn timed_apply(state: State, out: Out, event: Event) -> (State, Out, Duration) {
    let started = Instant::now();
    let (state, out) = apply(black_box(state), black_box(event), black_box(out));
    let elapsed = started.elapsed();
    (black_box(state), black_box(out), elapsed)
}

fn push_apply_timing(timings: &mut Vec<Duration>, elapsed: Duration) {
    timings.push(elapsed);
}

fn median_ordinal(repetitions: &[Vec<Duration>], ordinal: usize) -> Option<Duration> {
    let index = ordinal.checked_sub(1)?;
    let mut samples: Vec<Duration> = repetitions
        .iter()
        .filter_map(|timings| timings.get(index).copied())
        .collect();
    if samples.is_empty() {
        return None;
    }
    samples.sort_unstable();
    samples.get(samples.len() / 2).copied()
}

fn apply_step_samples(apply_timings: &[Duration]) -> Result<Vec<Duration>, String> {
    let chunks = apply_timings.chunks_exact(4);
    if !chunks.remainder().is_empty() {
        return Err("apply timing cardinality is not divisible by four".to_owned());
    }
    chunks
        .map(|chunk| {
            chunk[0]
                .checked_add(chunk[1])
                .and_then(|sum| sum.checked_add(chunk[2]))
                .and_then(|sum| sum.checked_add(chunk[3]))
                .ok_or_else(|| "apply timing overflow".to_owned())
        })
        .collect()
}

fn median_apply_ordinal(
    repetitions: &[Vec<Duration>],
    ordinal: usize,
) -> Result<Option<Duration>, String> {
    let mut samples = Vec::with_capacity(repetitions.len());
    for timings in repetitions {
        let steps = apply_step_samples(timings)?;
        if let Some(sample) = ordinal.checked_sub(1).and_then(|index| steps.get(index)) {
            samples.push(*sample);
        }
    }
    if samples.is_empty() {
        return Ok(None);
    }
    samples.sort_unstable();
    Ok(samples.get(samples.len() / 2).copied())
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

fn proposed_edge(commands: &[Command]) -> Result<EdgeId, String> {
    let mut edge = None;
    for command in commands {
        if let Command::Resolve { groups, .. } = command {
            for group in groups {
                for candidate in &group.candidates {
                    if edge.replace(candidate.edge).is_some() {
                        return Err("multiple eligible route candidates".to_owned());
                    }
                }
            }
        }
    }
    edge.ok_or_else(|| "missing eligible route candidate".to_owned())
}
fn prelude(mut state: State, mut out: Out) -> Result<(State, Out, FiringId), String> {
    let started = Event::Started {
        context: Rc::new(json!({"benchmark": true})),
        entry: Some(NodeId::new(0)),
        execution: 1,
        max_executions: 1,
    };
    (state, out) = turn(state, out, started);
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
        return Err("unexpected entry commands".to_owned());
    }
    (state, out) = turn(
        state,
        out,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (firing, node, attempt) = start_command(&out.commands)?;
    if node != NodeId::new(0) {
        return Err("entry started at wrong node".to_owned());
    }
    (state, out) = turn(state, out, Event::StepStarted { firing, attempt });
    (state, out) = turn(
        state,
        out,
        Event::Finished {
            firing,
            attempt,
            outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!(null)),
        },
    );
    (state, out) = turn(
        state,
        out,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let next = command_firing(&out.commands)?;
    Ok((state, out, next))
}

fn run(steps: usize) -> Result<RunTimings, String> {
    let checked = benchmark_graph(steps)?;
    let (mut state, mut out, mut firing) = prelude(scarlett_flow::start(checked), Out::default())?;
    let mut timings = Vec::with_capacity(steps);
    let mut apply_only = Vec::with_capacity(steps.saturating_mul(4));
    for step in 0..steps {
        let started = Instant::now();
        let (next_state, next_out, elapsed_apply) = timed_apply(
            state,
            out,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        state = next_state;
        out = next_out;
        push_apply_timing(&mut apply_only, elapsed_apply);

        if out
            .commands
            .iter()
            .any(|command| matches!(command, Command::Acquire(_)))
        {
            return Err("loop unexpectedly reacquired scope".to_owned());
        }
        let (actual, node, attempt) = start_command(&out.commands)?;
        if actual != firing || node != NodeId::new(1) || attempt != 1 {
            return Err("admission did not start the loop firing".to_owned());
        }
        let (next_state, next_out, elapsed_apply) =
            timed_apply(state, out, Event::StepStarted { firing, attempt });
        state = next_state;
        out = next_out;
        push_apply_timing(&mut apply_only, elapsed_apply);

        let (next_state, next_out, elapsed_apply) = timed_apply(
            state,
            out,
            Event::Finished {
                firing,
                attempt,
                outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!(null)),
            },
        );
        state = next_state;
        out = next_out;
        push_apply_timing(&mut apply_only, elapsed_apply);

        let edge = proposed_edge(&out.commands)?;
        let (next_state, next_out, elapsed_apply) = timed_apply(
            state,
            out,
            Event::Routed {
                firing,
                attempt: 1,
                choices: vec![scarlett_flow::engine::Choice {
                    group: 0,
                    edge: Some(edge),
                    draw: None,
                    reason: None,
                    blocked: false,
                }],
            },
        );
        state = next_state;
        out = next_out;
        push_apply_timing(&mut apply_only, elapsed_apply);

        let elapsed = started.elapsed();
        if elapsed.is_zero() {
            return Err("invalid zero duration".to_owned());
        }
        timings.push(elapsed);
        firing = command_firing(&out.commands)?;
        if step + 1 == steps {
            let exit = firing;
            (state, out) = turn(
                state,
                out,
                Event::Admitted {
                    firing: Some(exit),
                    attempt: 1,
                    decision: Admission::Admit,
                },
            );
            let (actual, node, attempt) = start_command(&out.commands)?;
            if actual != exit || node != NodeId::new(1) || attempt != 1 {
                return Err("exit admission did not start the loop firing".to_owned());
            }
            (state, out) = turn(
                state,
                out,
                Event::StepStarted {
                    firing: exit,
                    attempt,
                },
            );
            (state, out) = turn(
                state,
                out,
                Event::Finished {
                    firing: exit,
                    attempt,
                    outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!(null)),
                },
            );
            let edge = proposed_edge(&out.commands)?;
            if edge != EdgeId::new(2) {
                return Err("untimed exit iteration did not take the exit edge".to_owned());
            }
            (state, out) = turn(
                state,
                out,
                Event::Routed {
                    firing: exit,
                    attempt: 1,
                    choices: vec![scarlett_flow::engine::Choice {
                        group: 0,
                        edge: Some(edge),
                        draw: None,
                        reason: None,
                        blocked: false,
                    }],
                },
            );
            let finish = command_firing(&out.commands)?;
            (state, out) = turn(
                state,
                out,
                Event::Admitted {
                    firing: Some(finish),
                    attempt: 1,
                    decision: Admission::Admit,
                },
            );
            let (actual, node, attempt) = start_command(&out.commands)?;
            if actual != finish || node != NodeId::new(2) || attempt != 1 {
                return Err("finish admission did not start the finish node".to_owned());
            }
            (state, out) = turn(
                state,
                out,
                Event::StepStarted {
                    firing: finish,
                    attempt,
                },
            );
            (state, out) = turn(
                state,
                out,
                Event::Finished {
                    firing: finish,
                    attempt,
                    outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!("done")),
                },
            );
            (state, out) = turn(
                state,
                out,
                Event::Routed {
                    firing: finish,
                    attempt: 1,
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
                return Err(format!(
                    "final route did not finish cleanly: errors={:?} commands={:?}",
                    state.errors(),
                    out.commands
                ));
            }
        }
    }
    if timings.len() != steps
        || apply_only.len() != steps.saturating_mul(4)
        || !state.errors().is_empty()
    {
        return Err("step count or engine errors invalid".to_owned());
    }
    Ok(RunTimings {
        end_to_end: timings,
        apply_only,
    })
}

fn parse_value(
    args: &mut impl Iterator<Item = String>,
    name: &str,
    cap: usize,
) -> Result<usize, String> {
    let value = args
        .next()
        .ok_or_else(|| format!("missing value for {name}"))?;
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("invalid {name}"))?;
    if parsed == 0 || parsed > cap {
        return Err(format!("{name} must be between 1 and {cap}"));
    }
    Ok(parsed)
}

fn main() -> Result<(), String> {
    let mut steps = DEFAULT_STEPS;
    let mut repetitions = DEFAULT_REPETITIONS;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let result = match arg.as_str() {
            "--steps" => parse_value(&mut args, "steps", MAX_STEPS).map(|value| steps = value),
            "--repetitions" => parse_value(&mut args, "repetitions", MAX_REPETITIONS)
                .map(|value| repetitions = value),
            "--smoke" => {
                steps = 10;
                repetitions = 1;
                Ok(())
            }
            _ => Err(format!("unknown argument: {arg}")),
        };
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(2);
        }
    }
    let mut all = Vec::with_capacity(steps.saturating_mul(repetitions));
    let mut per_repetition = Vec::with_capacity(repetitions);
    let mut apply_repetitions = Vec::with_capacity(repetitions);
    let mut apply_all = Vec::with_capacity(steps.saturating_mul(repetitions).saturating_mul(4));
    let overall = Instant::now();
    for _ in 0..repetitions {
        match run(steps) {
            Ok(RunTimings {
                end_to_end,
                mut apply_only,
            }) => {
                all.extend(end_to_end.iter().copied());
                per_repetition.push(end_to_end);
                match apply_step_samples(&apply_only) {
                    Ok(samples) => apply_repetitions.push(samples),
                    Err(error) => {
                        eprintln!("benchmark failed: {error}");
                        std::process::exit(1);
                    }
                }
                apply_all.append(&mut apply_only);
            }
            Err(error) => {
                eprintln!("benchmark failed: {error}");
                std::process::exit(1);
            }
        }
    }
    if all.len() != steps * repetitions || apply_all.len() != steps * repetitions * 4 {
        eprintln!("benchmark delivered the wrong counter");
        std::process::exit(1);
    }
    let ns = |duration: Duration| duration.as_nanos();
    let total = overall.elapsed();
    let sum: u128 = all.iter().copied().map(ns).sum();
    let apply_sum: u128 = apply_all.iter().copied().map(ns).sum();
    all.sort_unstable();
    apply_all.sort_unstable();
    println!(
        "steps={} repetitions={} delivered={} apply_calls={}",
        steps,
        repetitions,
        all.len(),
        apply_all.len()
    );
    println!(
        "measured_step_ns_median={} measured_apply_ns_median={}",
        ns(all[all.len() / 2]),
        ns(apply_all[apply_all.len() / 2])
    );
    if let Some(median) = median_ordinal(&per_repetition, 10) {
        println!("measured_step_10_ns_median={}", ns(median));
    }
    if let Some(median) = median_ordinal(&per_repetition, 10_000) {
        println!("measured_step_10000_ns_median={}", ns(median));
    }
    if let Ok(Some(median)) = median_apply_ordinal(&apply_repetitions, 10) {
        println!("measured_apply_step_10_ns_median={}", ns(median));
    }
    if let Ok(Some(median)) = median_apply_ordinal(&apply_repetitions, 10_000) {
        println!("measured_apply_step_10000_ns_median={}", ns(median));
    }
    println!(
        "overall_ns={} per_step_ns={} apply_only_total_ns={} apply_only_per_call_ns={}",
        ns(total),
        sum / u128::from(all.len() as u64),
        apply_sum,
        apply_sum / u128::from(apply_all.len() as u64)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{median_apply_ordinal, median_ordinal};
    use std::time::Duration;

    #[test]
    fn ordinal_median_uses_unsorted_repetition_samples() {
        let repetitions = vec![
            vec![Duration::from_nanos(30), Duration::from_nanos(300)],
            vec![Duration::from_nanos(10), Duration::from_nanos(100)],
            vec![Duration::from_nanos(20), Duration::from_nanos(200)],
        ];
        assert_eq!(
            median_ordinal(&repetitions, 1),
            Some(Duration::from_nanos(20))
        );
        assert_eq!(
            median_ordinal(&repetitions, 2),
            Some(Duration::from_nanos(200))
        );
        assert_eq!(median_ordinal(&repetitions, 3), None);
    }
    #[test]
    fn apply_ordinal_median_sums_unsorted_calls() {
        let repetitions = vec![
            vec![
                Duration::from_nanos(30),
                Duration::from_nanos(3),
                Duration::from_nanos(2),
                Duration::from_nanos(1),
            ],
            vec![
                Duration::from_nanos(10),
                Duration::from_nanos(1),
                Duration::from_nanos(4),
                Duration::from_nanos(5),
            ],
            vec![
                Duration::from_nanos(20),
                Duration::from_nanos(2),
                Duration::from_nanos(3),
                Duration::from_nanos(4),
            ],
        ];
        assert_eq!(
            median_apply_ordinal(&repetitions, 1),
            Ok(Some(Duration::from_nanos(29)))
        );
    }
}
