use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn turn(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn checked_graph(finish: bool) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let terminal = Node::new("terminal");
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, terminal],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: finish.then_some(NodeId::new(1)),
    })
    .map_err(|error| format!("graph must be checked: {error:?}"))
}

fn begin(finish: bool) -> Result<State, String> {
    let graph = checked_graph(finish)?;
    let (state, _) = turn(
        start(graph),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = turn(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, _) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    Ok(state)
}

fn failure(state: State) -> State {
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"failed": true})),
        },
    );
    state
}

#[test]
fn designated_terminal_controls_status_on_each_live_turn() -> Result<(), String> {
    let state = begin(true)?;
    assert_eq!(state.status(), RunStatus::Failed);

    let state = failure(state);
    assert_eq!(state.status(), RunStatus::Failed);

    let (state, _) = turn(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert_eq!(state.status(), RunStatus::Failed);

    let (state, _) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert_eq!(state.status(), RunStatus::Failed);
    let (state, _) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    assert_eq!(state.status(), RunStatus::Failed);

    let (state, _) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"terminal": true})),
        },
    );
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}

#[test]
fn default_finish_rule_fails_before_routing() -> Result<(), String> {
    let state = begin(false)?;
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    let state = failure(state);
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!state.finished());
    Ok(())
}

#[test]
fn observed_status_reflects_most_recent_completion_only() -> Result<(), String> {
    let state = begin(false)?;
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"first": true})),
        },
    );
    assert_eq!(state.status(), RunStatus::Success);

    let (state, _) = turn(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let (state, _) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"second": true})),
        },
    );
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}
