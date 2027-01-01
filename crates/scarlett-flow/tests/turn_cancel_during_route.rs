use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use std::rc::Rc;
use serde_json::json;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut root = Node::new("root");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut retry = Node::new("retry");
    retry.cancel_group = Some("retry".to_owned());
    retry.retry = Retry {
        attempts: 2,
        initial_ms: 25,
        factor: 2,
        max_ms: 100,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    let mut sibling = Node::new("sibling");
    sibling.cancel_group = Some("sibling".to_owned());
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, retry, sibling],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("sibling retry graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn running_siblings() -> Result<(State, FiringId, FiringId), String> {
    let (state, _) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request":"cancel-during-route"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let root = FiringId::new(1);
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(root),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: root,
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: root,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root":true})),
        },
    );
    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing: root,
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
    );
    let mut ids = routed.commands.iter().filter_map(|command| match command {
        Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } => Some(*firing),
        _ => None,
    });
    let retry = ids
        .next()
        .ok_or_else(|| "retry admission missing".to_owned())?;
    let sibling = ids
        .next()
        .ok_or_else(|| "sibling admission missing".to_owned())?;
    let (state, retry_start) = apply_event(
        state,
        Event::Admitted {
            firing: Some(retry),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !retry_start
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing, .. } if *firing == retry))
    {
        return Err("retry sibling did not start".to_owned());
    }
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: retry,
            attempt: 1,
        },
    );
    let (state, sibling_start) = apply_event(
        state,
        Event::Admitted {
            firing: Some(sibling),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !sibling_start
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing, .. } if *firing == sibling))
    {
        return Err("normal sibling did not start".to_owned());
    }
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: sibling,
            attempt: 1,
        },
    );
    Ok((state, retry, sibling))
}

#[test]
fn cancelled_retry_route_consumes_one_timer_and_sibling_finishes() -> Result<(), String> {
    let (state, retry, sibling) = running_siblings()?;
    let (state, retrying) = apply_event(
        state,
        Event::Finished {
            firing: retry,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"temporary":true})),
        },
    );
    assert_eq!(
        retrying.commands,
        vec![Command::Retry {
            firing: retry,
            attempt: 1,
            delay_ms: 25,
        }]
    );

    let (state, cancelled) = apply_event(state, Event::Cancel(Target::Group("retry".to_owned())));
    assert_eq!(
        cancelled.records,
        vec![Record::Host(Event::Cancel(Target::Group(
            "retry".to_owned()
        )))]
    );
    assert!(cancelled.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, attempt: 1, groups, .. }
            if *firing == retry && groups.is_empty()
    )));
    assert_ne!(state.status(), RunStatus::Cancelled);

    let (state, elapsed) = apply_event(
        state,
        Event::Elapsed {
            firing: retry,
            attempt: 1,
        },
    );
    assert_eq!(
        elapsed.records,
        vec![Record::Host(Event::Elapsed {
            firing: retry,
            attempt: 1
        })]
    );
    assert!(elapsed.commands.is_empty());

    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing: retry,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(routed.records.iter().any(|record| matches!(
        record,
        Record::Host(Event::Routed { firing, attempt: 1, choices })
            if *firing == retry && choices.is_empty()
    )));
    assert!(
        !routed
            .records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
    );
    assert_ne!(state.status(), RunStatus::Cancelled);

    let (state, duplicate) = apply_event(
        state,
        Event::Elapsed {
            firing: retry,
            attempt: 1,
        },
    );
    assert_eq!(
        duplicate.records,
        vec![
            Record::Host(Event::Elapsed {
                firing: retry,
                attempt: 1
            }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(duplicate.commands.is_empty());

    let (state, sibling_finished) = apply_event(
        state,
        Event::Finished {
            firing: sibling,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sibling":true})),
        },
    );
    assert!(sibling_finished.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, attempt: 1, groups, .. }
            if *firing == sibling && groups.is_empty()
    )));
    let (state, sibling_routed) = apply_event(
        state,
        Event::Routed {
            firing: sibling,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.finished());
    assert!(sibling_routed.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    Ok(())
}

#[test]
fn duplicate_finished_submission_is_rejected_after_retry_finishes() -> Result<(), String> {
    let (state, retry, _) = running_siblings()?;
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing: retry,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"retry":true})),
        },
    );
    assert!(finished.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, attempt: 1, groups, .. }
            if *firing == retry && groups.is_empty()
    )));

    let (_, duplicate) = apply_event(
        state,
        Event::Finished {
            firing: retry,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"retry":true})),
        },
    );
    assert_eq!(
        duplicate.records,
        vec![
            Record::Host(Event::Finished {
                firing: retry,
                attempt: 1,
                outcome: Outcome::new(Status::Success, json!({"retry":true})),
            }),
            Record::Error(ErrorKind::AfterFinish),
        ]
    );
    assert!(duplicate.commands.is_empty());
    Ok(())
}
