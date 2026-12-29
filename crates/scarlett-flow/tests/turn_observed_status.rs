use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn turn(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn checked_graph(finish: bool) -> scarlett_flow::CheckedGraph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let terminal = Node::new("terminal");
    check(Graph {
        nodes: vec![source, terminal],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: finish.then_some(NodeId::new(1)),
    })
    .expect("graph must be checked")
}

fn begin(finish: bool) -> State {
    let (state, _) = turn(
        start(checked_graph(finish)),
        Event::Started {
            context: json!({}),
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
    state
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
fn designated_terminal_controls_status_on_each_live_turn() {
    let state = begin(true);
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
}

#[test]
fn default_finish_rule_fails_before_routing() {
    let state = begin(false);
    assert_eq!(state.status(), RunStatus::Success);
    assert!(!state.finished());
    let state = failure(state);
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!state.finished());
}

#[test]
fn observed_status_reflects_most_recent_completion_only() {
    let state = begin(false);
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
}
