use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

fn retry_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut node = Node::new("work");
    node.retry.attempts = 3;
    node.retry.initial_ms = 10;
    node.retry.factor = 2;
    node.retry.max_ms = 20;
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
    })
    .map_err(|issues| format!("retry graph rejected: {issues:?}"))
}

#[test]
fn kill_admitted_retry_before_ack_preserves_failure_and_finishes_cancelled() -> Result<(), String> {
    let firing = FiringId::new(1);
    let (state, out) = apply_event(
        start(retry_graph()?),
        Event::Started {
            context: Rc::new(json!({"request":"kill-epoch"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 1, .. } if *id == firing)
    ));
    let (state, out) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(out.commands.is_empty());

    let first_failure = Outcome::new(Status::Failure, json!({"attempt":1,"phase":"first"}));
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: first_failure,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10,
        }]
    );

    let (state, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2,
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 2, .. } if *id == firing)
    ));

    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert_eq!(
        killed.commands,
        vec![Command::Control {
            firing,
            control: Control::Kill,
        }]
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(!state.finished());

    let (state, acknowledged) = apply_event(state, Event::StepStarted { firing, attempt: 2 });
    assert!(acknowledged.commands.is_empty());

    let final_output = json!({"attempt":2,"value":"preserved"});
    let final_outcome = Outcome::new(Status::Failure, final_output);
    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: final_outcome,
        },
    );
    assert_eq!(
        state.result(NodeId::new(0)),
        Some(&NodeResult {
            status: Status::Failure,
            output: Rc::new(json!({"attempt":2,"value":"preserved"})),
            generation: 0,
            attempts: 2,
        })
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert_eq!(
        finished.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Cancelled,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    Ok(())
}


#[test]
fn kill_advances_epoch_so_older_admissions_are_stale() -> Result<(), String> {
    let firing = FiringId::new(1);
    let (state, out) = apply_event(
        start(retry_graph()?),
        Event::Started {
            context: Rc::new(json!({"request":"kill-epoch-stale-admission"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }]
    );

    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    assert!(matches!(killed.commands.as_slice(), [Command::Finish {
        status: RunStatus::Cancelled, restart: None, ..
    }]));
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());

    let (state, stale) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(stale.commands.is_empty());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    assert!(scarlett_flow::owed(&state).is_empty());
    Ok(())
}
