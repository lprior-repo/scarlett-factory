use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::graph::Join;
use scarlett_flow::{Command, Event, Out, apply, replay, start, yaml};
use std::collections::VecDeque;

type TestResult = Result<(), Box<dyn std::error::Error>>;
const SOURCE: &str = include_str!("../examples/structured.yaml");

#[test]
fn together_preserves_split_branches_and_implicit_join() -> TestResult {
    let checked = yaml::load(SOURCE)?;
    let graph = checked.graph();
    let names: Vec<_> = graph.nodes.iter().map(|node| node.name.as_str()).collect();
    assert_eq!(
        names,
        ["seed", "split", "double", "delta", "combine", "done"]
    );
    assert!(
        graph
            .nodes
            .iter()
            .all(|node| node.kind == "noop" && node.join == Join::All)
    );
    let edges: Vec<_> = graph
        .edges
        .iter()
        .map(|edge| (edge.id.get(), edge.from.get(), edge.to.get()))
        .collect();
    assert_eq!(
        edges,
        [
            (0, 0, 1),
            (1, 1, 2),
            (2, 1, 3),
            (3, 2, 4),
            (4, 3, 4),
            (5, 4, 5)
        ]
    );
    assert!(
        graph
            .edges
            .iter()
            .all(|edge| edge.when.is_none() && edge.map.is_none() && !edge.back && !edge.restart)
    );
    let entries: Vec<_> = graph.entries.iter().map(|id| id.get()).collect();
    assert_eq!(entries, [0]);
    assert_eq!(graph.finish.map(|id| id.get()), Some(5));
    Ok(())
}

fn complete(
    command: Command,
    queue: &mut VecDeque<Event>,
    started: &mut Vec<u32>,
    finished: &mut usize,
) -> TestResult {
    match command {
        Command::Admit { firing, attempt } => queue.push_back(Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        }),
        Command::Acquire(scope) => queue.push_back(Event::Acquired(scope)),
        Command::Release(_) => (),
        Command::Start {
            firing,
            attempt,
            node,
            config,
            ..
        } => {
            started.push(node.get());
            queue.push_back(Event::StepStarted { firing, attempt });
            let mut outcome = Outcome::new(Status::Success, serde_json::Value::Null);
            outcome.output = config;
            queue.push_back(Event::Finished {
                firing,
                attempt,
                outcome,
            });
        }
        Command::Resolve {
            firing,
            attempt,
            groups,
            ..
        } => {
            let choices = groups
                .into_iter()
                .map(|group| Choice {
                    group: group.group,
                    edge: group.candidates.first().map(|candidate| candidate.edge),
                    blocked: false,
                    draw: None,
                    reason: None,
                })
                .collect();
            queue.push_back(Event::Routed {
                firing,
                attempt,
                choices,
            });
        }
        Command::Finish {
            status, never_ran, ..
        } => {
            assert_eq!(status, RunStatus::Success);
            assert!(never_ran.is_empty());
            *finished += 1;
        }
        other => return Err(format!("unexpected {other:?}").into()),
    }
    Ok(())
}

#[test]
fn together_executes_all_nodes_and_replays_answer() -> TestResult {
    let checked = yaml::load(SOURCE)?;
    let finish = checked.graph().finish.ok_or("missing finish")?;
    let mut state = start(checked.clone());
    let mut queue = VecDeque::from([Event::default()]);
    let mut log = Vec::new();
    let mut started = Vec::new();
    let mut finished = 0;
    let mut out = Out::default();
    for _ in 0..128 {
        let Some(event) = queue.pop_front() else {
            break;
        };
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty(), "{:?}", state.errors());
        log.append(&mut out.records);
        for command in out.commands.drain(..) {
            complete(command, &mut queue, &mut started, &mut finished)?;
        }
    }
    assert!(state.finished() && queue.is_empty());
    assert_eq!(finished, 1);
    assert_eq!(started, [0, 1, 2, 3, 4, 5]);
    assert_eq!(
        state
            .result(finish)
            .ok_or("missing result")?
            .output
            .as_i64(),
        Some(42)
    );
    let restored = replay(checked, &log)?;
    assert!(state.snapshot()? == restored.snapshot()?);
    assert_eq!(
        restored
            .result(finish)
            .ok_or("missing replay result")?
            .output
            .as_i64(),
        Some(42)
    );
    Ok(())
}

#[test]
fn rejects_missing_or_empty_branch_steps() {
    for branches in [
        "{}",
        "[]",
        "null",
        "[{}]",
        "[{label: multiply, steps: []}]",
        "[{label: multiply, steps: {}}]",
    ] {
        let source = format!(
            "version: scarlett/v1\nsteps:\n  - id: split\n    together:\n      branches: {branches}\n"
        );
        let Err(error) = yaml::load(&source) else {
            panic!("admitted malformed branches {branches}")
        };
        assert!((3..=5).contains(&error.line), "{error}");
        assert!(error.column > 0, "{error}");
    }
}

#[test]
fn rejects_malformed_together_branches() {
    let cases = [
        ("label: multiply", "label: increment"),
        ("label: multiply", "label: ''"),
        ("label: multiply", "unknown: multiply"),
        ("id: delta", "id: double"),
        ("value: '$base * 2'", "value: '$offset * 2'"),
    ];
    for (before, after) in cases {
        let bad = SOURCE.replacen(before, after, 1);
        assert_ne!(bad, SOURCE);
        let Err(error) = yaml::load(&bad) else {
            panic!("admitted malformed branch {after}")
        };
        assert!((10..=bad.lines().count()).contains(&error.line), "{error}");
        assert!(error.column > 0, "{error}");
    }
}
