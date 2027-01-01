use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn sibling_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut root = Node::new("root");
    root.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut one = Node::new("one");
    one.cancel_group = Some("one".to_owned());
    let mut two = Node::new("two");
    two.cancel_group = Some("two".to_owned());
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, one, two],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    check(graph).map_err(|issues| format!("sibling graph rejected: {issues:?}"))
}

fn running_with_pending() -> Result<(State, FiringId, FiringId), String> {
    let (state, _) = apply_event(
        start(sibling_graph()?),
        Event::Started {
            context: Rc::new(json!({"case": "cancel-race"})),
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
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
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
    let mut admits = routed.commands.iter().filter_map(|command| match command {
        Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } => Some(*firing),
        _ => None,
    });
    let first = admits
        .next()
        .ok_or_else(|| "first sibling admission missing".to_owned())?;
    let second = admits
        .next()
        .ok_or_else(|| "second sibling admission missing".to_owned())?;
    let (state, started) = apply_event(
        state,
        Event::Admitted {
            firing: Some(first),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !started
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing, .. } if *firing == first))
    {
        return Err("running sibling did not start".to_owned());
    }
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
    );
    Ok((state, first, second))
}

#[test]
fn root_cancel_with_pending_admission_withdraws_stale_start_and_cleans_sibling()
-> Result<(), String> {
    let (state, running, pending) = running_with_pending()?;
    let (cancelled_state, cancelled) = apply_event(state, Event::Cancel(Target::Root));
    assert!(
        cancelled
            .records
            .iter()
            .any(|record| matches!(record, Record::Host(Event::Cancel(Target::Root))))
    );
    assert_eq!(
        cancelled
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == running))
            .count(),
        1
    );
    assert!(!cancelled.commands.iter().any(|command| matches!(
        command,
        Command::Control { firing, .. } if *firing == pending
    )));

    let (stale_state, stale) = apply_event(
        cancelled_state,
        Event::Admitted {
            firing: Some(pending),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(
        stale
            .records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::UnknownDecision)))
    );
    assert!(!stale.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, .. } if *firing == pending
    )));
    assert!(
        !stale
            .commands
            .iter()
            .any(|command| matches!(command, Command::Acquire(_)))
    );
    assert!(!stale.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing: id, .. } if *id == pending
    )));
    assert_eq!(
        stale_state
            .result(NodeId::new(2))
            .map(|result| result.status),
        Some(Status::Cancelled)
    );

    let pending_groups = cancelled
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Resolve {
                firing,
                attempt: 1,
                groups,
                ..
            } => Some((*firing, groups)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(pending_groups.len(), 1);
    let (resolved_pending, pending_groups) = pending_groups
        .into_iter()
        .next()
        .ok_or_else(|| "pending cancellation resolution missing".to_owned())?;
    assert_eq!(resolved_pending, pending);

    let pending_event_choices = pending_groups
        .iter()
        .map(|proposal| Choice {
            group: proposal.group,
            edge: proposal.candidates.first().map(|candidate| candidate.edge),
            draw: None,
            reason: None,
            blocked: false,
        })
        .collect::<Vec<_>>();
    let expected_pending_choices = pending_groups
        .iter()
        .map(|proposal| Choice {
            group: proposal.group,
            edge: proposal.candidates.first().map(|candidate| candidate.edge),
            draw: None,
            reason: None,
            blocked: false,
        })
        .collect::<Vec<_>>();
    let (withdrawn_state, pending_routed) = apply_event(
        stale_state,
        Event::Routed {
            firing: pending,
            attempt: 1,
            choices: pending_event_choices,
        },
    );
    assert!(pending_routed.records.iter().any(|record| matches!(record, Record::Host(Event::Routed { firing, attempt: 1, choices }) if *firing == pending && choices == &expected_pending_choices)));
    assert!(
        !pending_routed
            .commands
            .iter()
            .any(|command| matches!(command, Command::Finish { .. }))
    );

    let (finished_state, finished) = apply_event(
        withdrawn_state,
        Event::Finished {
            firing: running,
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
    );
    assert!(!finished.commands.iter().any(|command| matches!(
        command,
        Command::Control { firing, .. } if *firing == running
    )));

    let (resolved_state, resolved) = apply_event(
        finished_state,
        Event::Routed {
            firing: running,
            attempt: 1,
            choices: vec![],
        },
    );
    assert!(
        !resolved
            .commands
            .iter()
            .any(|command| matches!(command, Command::Acquire(_) | Command::Start { .. }))
    );
    assert!(resolved_state.finished());
    assert_eq!(resolved_state.status(), RunStatus::Cancelled);
    assert!(resolved_state.held().next().is_none());
    Ok(())
}

#[test]
fn cancel_racing_completion_settles_running_firing_once() -> Result<(), String> {
    let (state, running, _pending) = running_with_pending()?;
    let (cancelled_state, cancelled) = apply_event(state, Event::Cancel(Target::Root));
    assert_eq!(
        cancelled
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == running))
            .count(),
        1
    );
    let (completed_state, completed) = apply_event(
        cancelled_state,
        Event::Finished {
            firing: running,
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
    );
    assert_eq!(
        completed
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == running))
            .count(),
        1
    );
    assert!(!completed.commands.iter().any(|command| matches!(
        command,
        Command::Control { firing, .. } if *firing == running
    )));
    assert_eq!(
        completed_state
            .result(NodeId::new(1))
            .map(|result| result.status),
        Some(Status::Cancelled)
    );
    let (duplicate_state, duplicate) = apply_event(
        completed_state,
        Event::Finished {
            firing: running,
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
    );
    assert_eq!(
        duplicate
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == running))
            .count(),
        0
    );
    assert!(!duplicate.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, .. }
            | Command::Control { firing, .. }
            | Command::Start { firing, .. }
            if *firing == running
    )));
    assert!(!duplicate
        .commands
        .iter()
        .any(|command| matches!(command, Command::Acquire(_))));
    assert_eq!(
        duplicate_state
            .result(NodeId::new(1))
            .map(|result| result.status),
        Some(Status::Cancelled)
    );
    Ok(())
}
