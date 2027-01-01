use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut root = Node::new("root");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0), EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2), EdgeId::new(3)]),
    ];
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![
            root,
            Node::new("a"),
            Node::new("b"),
            Node::new("c"),
            Node::new("d"),
        ],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(4)),
            Edge::new(EdgeId::new(3), NodeId::new(0), NodeId::new(3)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    for edge in &mut graph.edges {
        edge.when = Some("true".to_owned());
    }
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn choice(group: u32, edge: u32) -> Choice {
    Choice {
        group,
        edge: Some(EdgeId::new(edge)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn awaiting_route() -> Result<State, String> {
    let (state, _) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request":"batch-validation"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
        Out::default(),
    );
    Ok(state)
}

fn routed(state: State, choices: Vec<Choice>) -> (State, Out) {
    apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices,
        },
        Out::default(),
    )
}

fn assert_rejected(state: &State, out: &Out, choices: Vec<Choice>) {
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Routed {
                firing: FiringId::new(1),
                attempt: 1,
                choices,
            }),
            Record::Error(ErrorKind::InvalidRouting),
        ]
    );
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Applied { .. }))
    );
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Emitted { .. }))
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
}

#[test]
fn fresh_independent_states_validate_batches_and_apply_groups_before_tokens() -> Result<(), String>
{
    let state = awaiting_route()?;
    let (state, out) = routed(state, vec![choice(0, 0), choice(0, 0)]);
    assert_rejected(&state, &out, vec![choice(0, 0), choice(0, 0)]);

    let state = awaiting_route()?;
    let valid = vec![choice(0, 0), choice(1, 2)];
    let (state, out) = routed(state, valid);
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(out.records.len(), 5);
    assert!(matches!(
        out.records[1],
        Record::Applied {
            group: 0,
            edge: Some(edge),
            ..
        } if edge == EdgeId::new(0)
    ));
    assert!(matches!(
        out.records[2],
        Record::Applied {
            group: 1,
            edge: Some(edge),
            ..
        } if edge == EdgeId::new(2)
    ));
    assert!(matches!(out.records[3], Record::Emitted { to, .. } if to == NodeId::new(2)));
    assert!(matches!(out.records[4], Record::Emitted { to, .. } if to == NodeId::new(4)));
    Ok(())
}

#[test]
fn wrong_group_order_is_rejected_without_partial_route() -> Result<(), String> {
    let state = awaiting_route()?;
    let (state, out) = routed(state, vec![choice(1, 2), choice(0, 0)]);
    assert_rejected(&state, &out, vec![choice(1, 2), choice(0, 0)]);
    Ok(())
}

#[test]
fn duplicate_group_is_rejected_without_partial_route() -> Result<(), String> {
    let state = awaiting_route()?;
    let (state, out) = routed(state, vec![choice(0, 0), choice(0, 1)]);
    assert_rejected(&state, &out, vec![choice(0, 0), choice(0, 1)]);
    Ok(())
}

#[test]
fn one_invalid_entry_rejects_the_whole_batch() -> Result<(), String> {
    let state = awaiting_route()?;
    let (state, out) = routed(state, vec![choice(0, 0), choice(1, 99)]);
    assert_rejected(&state, &out, vec![choice(0, 0), choice(1, 99)]);
    Ok(())
}
