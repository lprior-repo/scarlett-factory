use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, ScopeId};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn graph(max_firings: u32) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut nodes = vec![Node::new("entry"), Node::new("round"), Node::new("finish")];
    nodes[0].join = Join::Any;
    nodes[1].join = Join::Any;
    nodes[0].max_firings = max_firings;
    nodes[1].max_firings = max_firings;
    nodes[2].join = Join::Any;
    let edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        {
            let mut edge = Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(0));
            edge.back = true;
            edge.when = Some("generation == 0".to_owned());
            edge
        },
        Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(2)),
    ];
    nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    nodes[1].groups = vec![Group::first(vec![EdgeId::new(1), EdgeId::new(2)])];
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|issues| format!("invalid test graph: {issues:?}"))
}

fn started() -> Event {
    Event::Started {
        context: Rc::new(json!({"request":"turn"})),
        entry: Some(NodeId::new(0)),
        execution: 1,
        max_executions: 4,
    }
}

fn outcome(value: serde_json::Value) -> Outcome {
    Outcome::new(Status::Success, value)
}

fn choice(edge: u32) -> Choice {
    Choice {
        group: 0,
        edge: Some(EdgeId::new(edge)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn apply_event(state: State, event: Event, out: Out) -> (State, Out) {
    apply(state, event, out)
}

fn admitted_firing(out: &Out) -> Result<FiringId, String> {
    match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => Ok(*firing),
        commands => Err(format!("expected one attempt admission, got {commands:?}")),
    }
}

fn started_firing(out: &Out, node: NodeId, generation: u32) -> Result<FiringId, String> {
    match out.commands.as_slice() {
        [
            Command::Start {
                firing,
                node: actual_node,
                attempt,
                generation: actual_generation,
                scope,
                ..
            },
        ] => {
            if *scope != ScopeId::new(0)
                || *actual_node != node
                || *attempt != 1
                || *actual_generation != generation
            {
                return Err(format!("unexpected start command: {out:?}"));
            }
            Ok(*firing)
        }
        commands => Err(format!("expected start only, got {commands:?}")),
    }
}

fn acquired_firing(out: &Out, node: NodeId, generation: u32) -> Result<FiringId, String> {
    match out.commands.as_slice() {
        [
            Command::Acquire(scope),
            Command::Start {
                firing,
                node: actual_node,
                attempt,
                generation: actual_generation,
                scope: start_scope,
                ..
            },
        ] => {
            if *scope != ScopeId::new(0)
                || *start_scope != ScopeId::new(0)
                || *actual_node != node
                || *attempt != 1
                || *actual_generation != generation
            {
                return Err(format!("unexpected acquire/start command: {out:?}"));
            }
            Ok(*firing)
        }
        commands => Err(format!("expected acquire and start, got {commands:?}")),
    }
}

fn assert_result_unchanged(
    actual: Option<&NodeResult>,
    expected: Option<&(Status, Rc<serde_json::Value>, u32, u32)>,
) {
    match (actual, expected) {
        (None, None) => {}
        (Some(result), Some((status, output, generation, attempts))) => {
            assert_eq!(result.status, *status);
            assert_eq!(&*result.output, &**output);
            assert_eq!(result.generation, *generation);
            assert_eq!(result.attempts, *attempts);
        }
        _ => panic!("node result presence changed"),
    }
}

#[test]
fn back_edge_increments_generation_on_next_start() -> Result<(), String> {
    let (mut state, out) = apply_event(start(graph(3)?), started(), Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(0) && token.edge == EdgeId::new(u32::MAX) && token.generation == 0 && *token.payload == json!(null))));
    let first = admitted_firing(&out)?;

    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(first),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let first = acquired_firing(&out, NodeId::new(0), 0)?;
    let (next, out) = apply_event(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
        out,
    );
    state = next;
    assert!(out.commands.is_empty());
    let (next, _) = apply_event(
        state,
        Event::Finished {
            firing: first,
            attempt: 1,
            outcome: outcome(json!({"entry":1})),
        },
        Out::default(),
    );
    state = next;
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: first,
            attempt: 1,
            choices: vec![choice(0)],
        },
        Out::default(),
    );
    state = next;
    let second = admitted_firing(&out)?;

    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(second),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let second_start = started_firing(&out, NodeId::new(1), 0)?;
    let (next, _) = apply_event(
        state,
        Event::StepStarted {
            firing: second_start,
            attempt: 1,
        },
        out,
    );
    state = next;
    let (next, _) = apply_event(
        state,
        Event::Finished {
            firing: second_start,
            attempt: 1,
            outcome: outcome(json!({"round":1})),
        },
        Out::default(),
    );
    state = next;
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: second_start,
            attempt: 1,
            choices: vec![choice(1)],
        },
        Out::default(),
    );
    state = next;
    let third = admitted_firing(&out)?;
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(third),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let generation_one = started_firing(&out, NodeId::new(0), 1)?;
    assert_eq!(generation_one, FiringId::new(3));
    let (next, out) = apply_event(
        state,
        Event::StepStarted {
            firing: generation_one,
            attempt: 1,
        },
        out,
    );
    state = next;
    assert!(out.commands.is_empty());
    let (next, _) = apply_event(
        state,
        Event::Finished {
            firing: generation_one,
            attempt: 1,
            outcome: outcome(json!({"entry":2})),
        },
        Out::default(),
    );
    state = next;
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: generation_one,
            attempt: 1,
            choices: vec![choice(0)],
        },
        Out::default(),
    );
    state = next;
    let fourth = admitted_firing(&out)?;
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(fourth),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let fourth_start = started_firing(&out, NodeId::new(1), 1)?;
    let (next, out) = apply_event(
        state,
        Event::StepStarted {
            firing: fourth_start,
            attempt: 1,
        },
        out,
    );
    state = next;
    assert!(out.commands.is_empty());
    let (next, _) = apply_event(
        state,
        Event::Finished {
            firing: fourth_start,
            attempt: 1,
            outcome: outcome(json!({"round":2})),
        },
        Out::default(),
    );
    state = next;
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: fourth_start,
            attempt: 1,
            choices: vec![choice(2)],
        },
        Out::default(),
    );
    let fifth = admitted_firing(&out)?;
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(fifth),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let finish_start = started_firing(&out, NodeId::new(2), 1)?;
    let (state, out) = apply_event(
        state,
        Event::StepStarted {
            firing: finish_start,
            attempt: 1,
        },
        out,
    );
    assert!(out.commands.is_empty());
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: finish_start,
            attempt: 1,
            outcome: outcome(json!("finish")),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing: finish_start,
            attempt: 1,
            groups: Vec::new(),
            restart_allowed: true,
        }]
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: finish_start,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Success,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    Ok(())
}

#[test]
fn exhausted_budget_preserves_result_without_extra_admission() -> Result<(), String> {
    let (mut state, out) = apply_event(start(graph(1)?), started(), Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let first_admission = admitted_firing(&out)?;
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(first_admission),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let first = acquired_firing(&out, NodeId::new(0), 0)?;
    let (next, _) = apply_event(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
        out,
    );
    state = next;
    let (next, _) = apply_event(
        state,
        Event::Finished {
            firing: first,
            attempt: 1,
            outcome: outcome(json!("entry")),
        },
        Out::default(),
    );
    state = next;
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: first,
            attempt: 1,
            choices: vec![choice(0)],
        },
        Out::default(),
    );
    state = next;
    let second_admission = admitted_firing(&out)?;
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(second_admission),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    state = next;
    let second = started_firing(&out, NodeId::new(1), 0)?;
    let (next, out) = apply_event(
        state,
        Event::StepStarted {
            firing: second,
            attempt: 1,
        },
        out,
    );
    state = next;
    assert!(out.commands.is_empty());
    let (next, _) = apply_event(
        state,
        Event::Finished {
            firing: second,
            attempt: 1,
            outcome: outcome(json!("round")),
        },
        Out::default(),
    );
    state = next;
    let previous_entry = state
        .result(NodeId::new(0))
        .map(|result| (result.status, Rc::clone(&result.output), result.generation, result.attempts));
    let previous_round = state
        .result(NodeId::new(1))
        .map(|result| (result.status, Rc::clone(&result.output), result.generation, result.attempts));
    let completions_before = state.completions().count();
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: second,
            attempt: 1,
            choices: vec![choice(1)],
        },
        Out::default(),
    );
    assert_result_unchanged(state.result(NodeId::new(0)), previous_entry.as_ref());
    assert_result_unchanged(state.result(NodeId::new(1)), previous_round.as_ref());
    assert_eq!(state.completions().count(), completions_before);
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Error(ErrorKind::Budget)))
            .count(),
        1
    );
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Host(Event::Admitted { .. })))
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Failed,
                restart: None,
                never_ran: vec![NodeId::new(2)]
            }
        ]
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(state.errors(), &[ErrorKind::Budget]);
    Ok(())
}


#[test]
fn forced_generation_zero_restart_accepts_prior_actual_firings_at_boundary_minus_one() -> Result<(), String> {
    let prior = std::collections::BTreeMap::from([
        (NodeId::new(0), 2),
        (NodeId::new(1), 1),
    ]);
    let (state, out) = apply_event(
        start(graph(3)?),
        Event::StartedWithCounts {
            context: Rc::new(json!({"request": "forced-restart"})),
            entry: Some(NodeId::new(0)),
            execution: 2,
            max_executions: 4,
            prior_firings: prior,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let forced = admitted_firing(&out)?;
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(forced),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let started = acquired_firing(&out, NodeId::new(0), 0)?;
    assert_eq!(started, forced);
    assert!(!state.finished());
    Ok(())
}

#[test]
fn forced_generation_zero_restart_exhausts_budget_at_prior_actual_firing_boundary() -> Result<(), String> {
    let prior = std::collections::BTreeMap::from([(NodeId::new(0), 3)]);
    let (state, out) = apply_event(
        start(graph(3)?),
        Event::StartedWithCounts {
            context: Rc::new(json!({"request": "forced-restart-budget"})),
            entry: Some(NodeId::new(0)),
            execution: 3,
            max_executions: 4,
            prior_firings: prior,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Error(ErrorKind::Budget))));
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Start { .. })));
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}
