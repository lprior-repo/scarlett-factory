use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<CheckedGraph, String> {
    let mut cancelled = Node::new("cancelled");
    cancelled.cancel_group = Some("cancelled-source".to_owned());
    cancelled.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut failed = Node::new("failed");
    failed.tolerates_failure = true;
    failed.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut success = Node::new("success");
    success.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut join = Node::new("join");
    join.join = Join::All;
    join.run_on_cancel = true;
    join.config = Rc::new(json!({
        "scope_cancelled": "${{ scope_cancelled }}",
        "upstream_status": "${{ status }}"
    }));
    join.groups = vec![Group::first(vec![EdgeId::new(3)])];
    let mut cleanup = Node::new("cleanup");
    cleanup.run_on_cancel = true;
    cleanup.condition = Some("scope_cancelled".to_owned());
    cleanup.config = Rc::new(json!({"scope_cancelled": "${{ scope_cancelled }}"}));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![cancelled, failed, success, join, cleanup],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(3)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(4)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1), NodeId::new(2)],
        finish: Some(NodeId::new(4)),
    };
    check(graph).map_err(|issues| format!("mixed incoming graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn route(state: State, firing: FiringId, edge: EdgeId, status: Status) -> (State, Out) {
    let state = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(status, json!({"source": firing.get()})),
        },
    )
    .0;
    apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    )
}

#[test]
fn mixed_cancel_failure_success_preserves_failure_and_runs_cleanup() -> Result<(), String> {
    let (mut state, _) = apply_event(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request": "incoming-precedence"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    for firing in [1, 2, 3] {
        (state, _) = apply_event(
            state,
            Event::Admitted {
                firing: Some(FiringId::new(firing)),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        (state, _) = apply_event(
            state,
            Event::StepStarted {
                firing: FiringId::new(firing),
                attempt: 1,
            },
        );
    }

    let (next, cancel) = apply_event(
        state,
        Event::Cancel(Target::Group("cancelled-source".to_owned())),
    );
    state = next;
    assert!(cancel.commands.iter().any(|command| matches!(
        command,
        Command::Control { firing, control: Control::Cancel }
            if *firing == FiringId::new(1)
    )));

    let (state_after_cancel, _) = route(state, FiringId::new(1), EdgeId::new(0), Status::Cancelled);
    let (state_after_failure, _) = route(
        state_after_cancel,
        FiringId::new(2),
        EdgeId::new(1),
        Status::Failure,
    );
    let (state, joined) = route(
        state_after_failure,
        FiringId::new(3),
        EdgeId::new(2),
        Status::Success,
    );
    let join_id = joined.commands.iter().find_map(|command| match command {
        Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } => Some(*firing),
        _ => None,
    });
    assert_eq!(join_id, Some(FiringId::new(4)));
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.errors().is_empty());
    assert!(!state.finished());

    let (state, cleanup_admission) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(4)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(cleanup_admission.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, config, .. }
            if *firing == FiringId::new(4)
                && *node == NodeId::new(3)
                && **config == json!({"scope_cancelled": true, "upstream_status": "failure"})
    )));
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(4),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"cleanup": true})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(4),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(3)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let cleanup_id = out.commands.iter().find_map(|command| match command {
        Command::Admit {
            firing: Some(firing),
            attempt: 1,
        } => Some(*firing),
        _ => None,
    });
    assert_eq!(cleanup_id, Some(FiringId::new(5)));
    let (state, cleanup_admission) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(5)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(cleanup_admission.commands.iter().any(|command| matches!(
        command,
        Command::Start { firing, node, config, .. }
            if *firing == FiringId::new(5)
                && *node == NodeId::new(4)
                && **config == json!({"scope_cancelled": true})
    )));
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(5),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"cleanup": true})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(5),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.errors().is_empty());
    Ok(())
}

#[test]
fn duplicate_finished_submission_preserves_incoming_failure() -> Result<(), String> {
    let (mut state, _) = apply_event(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request": "duplicate-finished"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state_after_first, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"source": 2})),
        },
    );
    let (state_after_duplicate, _) = apply_event(
        state_after_first,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"source": 2})),
        },
    );
    let (state, out) = apply_event(
        state_after_duplicate,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!state.finished());
    Ok(())
}
