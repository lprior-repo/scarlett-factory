use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Result<CheckedGraph, Vec<scarlett_flow::check::Issue>> {
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, Node::new("left"), Node::new("right")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
}

fn apply(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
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

fn routed(choices: Vec<Choice>) -> Result<(State, Out), Vec<scarlett_flow::check::Issue>> {
    let (state, _) = apply(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(7)),
        },
    );
    Ok(apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices,
        },
    ))
}

#[test]
fn equal_group_count_wrong_order_is_invalid_without_partial_effects()
-> Result<(), Vec<scarlett_flow::check::Issue>> {
    let (state, out) = routed(vec![choice(1, 1), choice(0, 0)])?;
    assert!(
        out.records
            .iter()
            .any(|r| matches!(r, Record::Error(ErrorKind::InvalidRouting)))
    );
    assert!(
        !out.records
            .iter()
            .any(|r| matches!(r, Record::Applied { .. } | Record::Emitted { .. }))
    );
    assert!(!out.commands.iter().any(|c| matches!(
        c,
        Command::Admit {
            firing: Some(_),
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}

#[test]
fn choices_in_group_order_are_accepted_and_admit_targets()
-> Result<(), Vec<scarlett_flow::check::Issue>> {
    let choices = vec![choice(0, 0), choice(1, 1)];
    let (_, out) = routed(vec![choice(0, 0), choice(1, 1)])?;
    assert!(
        !out.records
            .iter()
            .any(|r| matches!(r, Record::Error(ErrorKind::InvalidRouting)))
    );
    assert_eq!(out.records.len(), 5);
    assert!(matches!(
        out.records.first(),
        Some(Record::Host(Event::Routed { firing, attempt, choices: got }))
            if *firing == FiringId::new(1) && *attempt == 1 && got == &choices
    ));
    assert!(matches!(
        out.records.get(1),
        Some(Record::Applied { firing, group: 0, edge: Some(edge), .. })
            if *firing == FiringId::new(1) && *edge == EdgeId::new(0)
    ));
    assert!(matches!(
        out.records.get(2),
        Some(Record::Applied { firing, group: 1, edge: Some(edge), .. })
            if *firing == FiringId::new(1) && *edge == EdgeId::new(1)
    ));
    assert!(matches!(
        out.records.get(3),
        Some(Record::Emitted { to, token })
            if *to == NodeId::new(1) && token.from == FiringId::new(1)
    ));
    assert!(matches!(
        out.records.get(4),
        Some(Record::Emitted { to, token })
            if *to == NodeId::new(2) && token.from == FiringId::new(1)
    ));
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(3)),
                attempt: 1
            },
        ]
    );
    Ok(())
}
