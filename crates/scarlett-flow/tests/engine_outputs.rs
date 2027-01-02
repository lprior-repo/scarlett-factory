use scarlett_flow::engine::{
    Admission, Choice, Command, ErrorKind, Event, Out, Outcome, Proposal, Record, Status, apply,
    start,
};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Rule};
use scarlett_flow::ids::FiringId;
use scarlett_flow::{check, replay};
use serde_json::{Value, json};
use std::rc::Rc;

type TestResult<T> = Result<T, String>;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn chain(first: Node, mut second: Node) -> scarlett_flow::CheckedGraph {
    let mut first = first;
    first.groups = vec![Group::first(vec![EdgeId::new(0)])];
    second.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let graph = Graph {
        nodes: vec![first, second, Node::new("finish")],
        edges: vec![edge(0, 0, 1), edge(1, 1, 2)],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
        ..Graph::default()
    };
    check(graph).unwrap_or_else(|issues| panic!("graph rejected: {issues:?}"))
}

struct Driven {
    state: scarlett_flow::State,
    log: Vec<Record>,
    commands: Vec<Command>,
}

fn config_for(commands: &[Command], firing: FiringId) -> TestResult<Value> {
    let command = commands
        .iter()
        .find(|command| matches!(command, Command::Start { firing: id, .. } if *id == firing))
        .ok_or_else(|| "start command missing".to_owned())?;
    match command {
        Command::Start { config, .. } => Ok(config.as_ref().clone()),
        _ => Err("unexpected command".to_owned()),
    }
}

fn resolve_choice(proposal: &Proposal) -> Choice {
    let edge = match proposal.rule {
        Rule::First | Rule::HighestWeight | Rule::LowestRank => {
            proposal.candidates.first().map(|candidate| candidate.edge)
        }
        Rule::WeightedRandom => None,
    };
    Choice {
        group: proposal.group,
        edge,
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn drive(checked: scarlett_flow::CheckedGraph, events: &[Event]) -> Driven {
    let mut state = start(checked);
    let mut log = Vec::new();
    let mut commands = Vec::new();
    let mut out = Out::default();
    for event in events {
        (state, out) = apply(state, event.clone(), out);
        log.append(&mut out.records);
        let pending = std::mem::take(&mut out.commands);
        for command in pending {
            if let Command::Resolve {
                firing,
                attempt,
                groups,
                ..
            } = &command
            {
                let choices = groups.iter().map(resolve_choice).collect();
                (state, out) = apply(
                    state,
                    Event::Routed {
                        firing: *firing,
                        attempt: *attempt,
                        choices,
                    },
                    out,
                );
                log.append(&mut out.records);
            }
            commands.push(command);
        }
    }
    Driven {
        state,
        log,
        commands,
    }
}

fn assert_replay(
    checked: &scarlett_flow::CheckedGraph,
    live: &scarlett_flow::State,
    log: &[Record],
) -> TestResult<scarlett_flow::State> {
    let replayed =
        replay(checked.clone(), log).map_err(|error| format!("replay failed: {error:?}"))?;
    let live_bytes = live
        .snapshot()
        .map_err(|error| format!("snapshot: {error:?}"))?;
    let replay_bytes = replayed
        .snapshot()
        .map_err(|error| format!("snapshot: {error:?}"))?;
    assert_eq!(live_bytes, replay_bytes);
    Ok(replayed)
}

fn nested_arrays(levels: usize) -> Value {
    let mut value = Value::Null;
    for _ in 0..levels {
        value = Value::Array(vec![value]);
    }
    value
}

fn start_events(context: Value) -> Vec<Event> {
    vec![
        Event::Started {
            context: Rc::new(context),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    ]
}

fn admit_start(events: &mut Vec<Event>, firing: FiringId, attempt: u32) {
    events.push(Event::Admitted {
        firing: Some(firing),
        attempt,
        decision: Admission::Admit,
    });
    events.push(Event::StepStarted { firing, attempt });
}

fn finish(events: &mut Vec<Event>, firing: FiringId, attempt: u32, outcome: Outcome) {
    events.push(Event::Finished {
        firing,
        attempt,
        outcome,
    });
}

fn first_node(name: &str, config: Value) -> Node {
    let mut node = Node::new(name);
    node.config = Rc::new(config);
    node
}

fn deep_case(
    expression: &str,
    levels: usize,
    admit_next: bool,
) -> (scarlett_flow::CheckedGraph, Driven) {
    let checked = chain(
        first_node("a", json!({})),
        first_node("b", json!({"v": expression})),
    );
    let mut events = start_events(json!({"request": "run"}));
    admit_start(&mut events, FiringId::new(1), 1);
    finish(
        &mut events,
        FiringId::new(1),
        1,
        Outcome::new(Status::Success, nested_arrays(levels)),
    );
    if admit_next {
        admit_start(&mut events, FiringId::new(2), 1);
    }
    let driven = drive(checked.clone(), &events);
    (checked, driven)
}

#[test]
fn step_output_past_the_json_depth_limit_is_a_recorded_error_not_a_panic() -> TestResult<()> {
    for (expression, levels) in [("${{ nodes.a }}", 64), ("${{ nodes.a.output }}", 64)] {
        let (checked, driven) = deep_case(expression, levels, false);
        assert_eq!(driven.state.errors(), &[ErrorKind::Evaluation]);
        assert!(
            driven
                .log
                .iter()
                .any(|record| matches!(record, Record::Error(ErrorKind::Evaluation)))
        );
        let replayed = assert_replay(&checked, &driven.state, &driven.log)?;
        assert_eq!(replayed.errors(), &[ErrorKind::Evaluation]);
    }
    Ok(())
}

#[test]
fn historical_replay_accepts_recorded_decisions_and_rejects_invalid_alternatives() -> TestResult<()> {
    let (checked, driven) = deep_case("${{ nodes.a.output }}", 1, true);
    let replayed = scarlett_flow::replay::replay_alternative(checked.clone(), &driven.log, |_| None)
        .map_err(|error| error.to_string())?;
    assert_eq!(replayed.state.snapshot().map_err(|error| format!("{error:?}"))?, driven.state.snapshot().map_err(|error| format!("{error:?}"))?);
    assert!(replayed.commands.iter().any(|command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(2))));
    let rejected = scarlett_flow::replay::replay_alternative(checked, &driven.log, |_| Some(vec![Choice { group: 0, edge: Some(EdgeId::new(999)), draw: None, reason: None, blocked: false }]));
    assert!(matches!(rejected, Err(scarlett_flow::replay::AlternativeReplayError::Diverged { .. })));
    Ok(())
}

#[test]
fn step_output_one_below_the_json_depth_limit_renders_in_full() -> TestResult<()> {
    for (expression, levels) in [("${{ nodes.a }}", 62), ("${{ nodes.a.output }}", 63)] {
        let (checked, driven) = deep_case(expression, levels, true);
        assert_eq!(driven.state.errors(), &[]);
        let config = config_for(&driven.commands, FiringId::new(2))?;
        let rendered = config.get("v").ok_or_else(|| "v missing".to_owned())?;
        if expression == "${{ nodes.a }}" {
            assert_eq!(rendered.get("output"), Some(&nested_arrays(levels)));
        } else {
            assert_eq!(rendered, &nested_arrays(levels));
        }
        let replayed = assert_replay(&checked, &driven.state, &driven.log)?;
        assert_eq!(replayed.errors(), &[]);
    }
    Ok(())
}
