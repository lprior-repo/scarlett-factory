use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn retry_graph() -> Graph {
    let mut node = Node::new("work");
    node.retry = Retry {
        attempts: 2,
        initial_ms: 10,
        factor: 2,
        max_ms: 20,
        classes: Vec::new(),
        accept_partial: false,
        ..Retry::default()
    };
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![node],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn duplicate_elapsed_and_stale_finish_cannot_advance_or_publish_old_attempt() -> Result<(), String>
{
    let checked =
        check(retry_graph()).map_err(|issues| format!("retry graph rejected: {issues:?}"))?;
    let node = NodeId::new(0);
    let firing = FiringId::new(1);
    let (mut state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request": "duplicate-retry"})),
            entry: Some(node),
            execution: 1,
            max_executions: 1,
        },
    );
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
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );

    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(_), Command::Start { firing: id, attempt: 1, .. }] if *id == firing)
    );
    let (next, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    state = next;

    let mut failed = Outcome::new(Status::Failure, json!({"attempt": 1}));
    failed.kv.insert("old".into(), json!("first"));
    let (next, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failed,
        },
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10
        }]
    );
    assert!(state.kv().is_empty());

    let (next, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );

    let (next, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    state = next;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 1 }),
            Record::Error(ErrorKind::UnexpectedRetry),
        ]
    );
    assert!(out.commands.is_empty());
    assert!(state.kv().is_empty());

    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: 2, .. } if *id == firing)
    ));
    let (next, _) = apply_event(state, Event::StepStarted { firing, attempt: 2 });
    state = next;

    let (next, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    state = next;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Elapsed { firing, attempt: 1 }),
            Record::Error(ErrorKind::UnexpectedRetry),
        ]
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Start { .. }))
    );
    assert!(
        out.commands
            .iter()
            .all(|command| !matches!(command, Command::Resolve { .. }))
    );
    assert!(state.kv().is_empty());

    let mut stale = Outcome::new(Status::Failure, json!({"attempt": 1, "stale": true}));
    stale.kv.insert("old".into(), json!("stale"));
    let mut expected_stale = Outcome::new(Status::Failure, json!({"attempt": 1, "stale": true}));
    expected_stale.kv.insert("old".into(), json!("stale"));
    let (next, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: stale,
        },
    );
    state = next;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Finished {
                firing,
                attempt: 1,
                outcome: expected_stale,
            }),
            Record::Error(ErrorKind::WrongAttempt),
        ]
    );
    assert!(out.commands.is_empty());
    assert!(state.kv().is_empty());

    let mut success = Outcome::new(Status::Success, json!({"attempt": 2}));
    success.kv.insert("new".into(), json!("second"));
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: success,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, attempt: 2, .. } if *id == firing)));
    assert_eq!(state.kv().get("old"), None);
    assert_eq!(state.kv().get("new"), Some(&json!("second")));
    let result = state
        .result(node)
        .ok_or_else(|| "final node result missing".to_owned())?;
    assert_eq!(result.status, Status::Success);
    assert_eq!(result.attempts, 2);
    assert_eq!(&*result.output, &json!({"attempt": 2}));

    let (state, out) = apply_event(state, Event::Elapsed { firing, attempt: 1 });
    assert!(out.commands.is_empty());
    let result = state
        .result(node)
        .ok_or_else(|| "final node result replaced".to_owned())?;
    assert_eq!(result.status, Status::Success);
    assert_eq!(result.attempts, 2);
    assert_eq!(&*result.output, &json!({"attempt": 2}));
    Ok(())
}

#[test]
fn duplicate_retry_submissions_are_deduplicated() -> Result<(), String> {
    let checked =
        check(retry_graph()).map_err(|issues| format!("retry graph rejected: {issues:?}"))?;
    let node = NodeId::new(0);
    let firing = FiringId::new(1);
    let (mut state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request": "duplicate-retry-submission"})),
            entry: Some(node),
            execution: 1,
            max_executions: 1,
        },
    );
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
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1
        }]
    );
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(
        matches!(out.commands.as_slice(), [Command::Acquire(_), Command::Start { firing: id, attempt: 1, .. }] if *id == firing)
    );
    let (next, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    state = next;

    let first_failure = Outcome::new(Status::Failure, json!({"attempt": 1}));
    let (next, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: first_failure,
        },
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10
        }]
    );

    let duplicate_failure = Outcome::new(Status::Failure, json!({"attempt": 1}));
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: duplicate_failure,
        },
    );
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Finished {
                firing,
                attempt: 1,
                outcome: Outcome::new(Status::Failure, json!({"attempt": 1})),
            }),
            Record::Error(ErrorKind::UnexpectedRetry),
        ]
    );
    assert!(out.commands.is_empty());
    assert!(state.kv().is_empty());
    Ok(())
}
