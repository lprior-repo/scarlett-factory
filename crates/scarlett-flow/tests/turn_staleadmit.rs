use scarlett_flow::{
    check,
    engine::*,
    graph::*,
    ids::{FiringId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut first = Node::new("first");
    first.cancel_group = Some("first".to_owned());
    let mut sibling = Node::new("sibling");
    sibling.cancel_group = Some("sibling".to_owned());
    sibling.scope = ScopeId::new(1);
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![first, sibling],
        edges: Vec::new(),
        scopes: vec![
            Scope::default(),
            Scope {
                name: "sibling".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(1)),
    })
    .map_err(|error| format!("checked graph: {error:?}"))
}

fn started() -> Result<(State, Out), String> {
    let graph = checked()?;
    Ok(apply(
        start(graph),
        Event::Started {
            context: Rc::new(json!({"case":"stale-admit"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    ))
}

#[test]
fn late_admit_after_group_kill_is_typed_and_cannot_start_killed_scope() -> Result<(), String> {
    let (state, out) = started()?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(1)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
        ]
    );

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Acquire(ScopeId::new(1)),
            Command::Start {
                firing: FiringId::new(2),
                node: NodeId::new(1),
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(1),
                inputs: vec![Token {
                    edge: EdgeId::new(u32::MAX - 1),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(json!(null)),
                }],
                config: Rc::new(json!({})),
            },
        ]
    );

    let (state, killed) = apply(
        state,
        Event::Kill(Target::Group("first".to_owned())),
        Out::default(),
    );
    assert!(killed.commands.is_empty());
    assert!(!state.finished());
    assert_eq!(state.status(), RunStatus::Failed);

    let (state, late) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        late.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::UnknownDecision)) })
    );
    assert!(
        !late
            .records
            .iter()
            .any(|record| { matches!(record, Record::Host(Event::Acquired(_))) })
    );
    assert!(!late.records.iter().any(|record| {
        matches!(record, Record::Host(Event::StepStarted { firing, .. }) if *firing == FiringId::new(1))
    }));
    assert!(!late.commands.iter().any(|command| {
        matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))
    }));
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!state.finished());
    Ok(())
}

#[test]
fn stale_attempt_epoch_is_rejected_without_side_effects() -> Result<(), String> {
    let (state, _) = started()?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Admit {
                firing: Some(FiringId::new(1)),
                attempt: 1
            },
            Command::Admit {
                firing: Some(FiringId::new(2)),
                attempt: 1
            },
        ]
    );

    let (state, stale) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(
        stale
            .records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::UnknownDecision)) })
    );
    assert!(stale.commands.is_empty());
    assert!(
        !stale
            .records
            .iter()
            .any(|record| { matches!(record, Record::Host(Event::Acquired(_))) })
    );
    assert!(!stale.records.iter().any(|record| {
        matches!(record, Record::Host(Event::StepStarted { firing, .. }) if *firing == FiringId::new(1))
    }));
    assert!(!stale.commands.iter().any(|command| {
        matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))
    }));
    assert!(!state.finished());
    Ok(())
}
