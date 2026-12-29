use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("step")];
    graph.nodes[0].retry.attempts = 2;
    graph.nodes[0].retry.initial_ms = 1;
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|_| "graph rejected".to_owned())
}

fn boot() -> Result<(State, Out), String> {
    let (state, out) = apply(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request": "wrong-attempt"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    Ok((state, out))
}

fn admit_root(state: State, out: Out) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    )
}

#[test]
fn unknown_firing_does_not_consume_pending_current_work() -> Result<(), String> {
    let (state, out) = boot()?;
    let (state, out) = admit_root(state, out);
    let unknown = Event::StepStarted {
        firing: FiringId::new(99),
        attempt: 1,
    };
    let (state, out) = apply(state, unknown, out);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::StepStarted {
                firing: FiringId::new(99),
                attempt: 1,
            }),
            Record::Error(ErrorKind::UnknownFiring)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::UnknownFiring]);

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Acquire(ScopeId::new(0)),
            Command::Start {
                firing: FiringId::new(1),
                node: NodeId::new(0),
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(0),
                inputs: vec![Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(serde_json::Value::Null),
                }],
                config: Rc::new(json!({})),
            }
        ]
    );
    assert_eq!(state.errors(), &[ErrorKind::UnknownFiring]);
    Ok(())
}

#[test]
fn stale_attempt_does_not_consume_retry_attempt() -> Result<(), String> {
    let (state, out) = boot()?;
    let (state, out) = admit_root(state, out);
    let firing = FiringId::new(1);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(state, Event::StepStarted { firing, attempt: 1 }, out);
    assert!(out.commands.is_empty());
    let failed = Outcome::new(Status::Failure, json!({"attempt": 1}));
    let expected_failed = Outcome::new(Status::Failure, json!({"attempt": 1}));
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failed,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 1,
        }]
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 1,
            outcome: expected_failed
        })]
    );

    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, out);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let stale = Event::StepStarted { firing, attempt: 1 };
    let (state, out) = apply(state, stale, out);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::StepStarted { firing, attempt: 1 }), Record::Error(ErrorKind::WrongAttempt)]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::WrongAttempt]);

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start {
            firing: actual,
            attempt: 2,
            ..
        }] if *actual == firing
    ));
    assert_eq!(state.errors(), &[ErrorKind::WrongAttempt]);
    Ok(())
}

#[test]
fn stale_finished_attempt_does_not_consume_pending_retry() -> Result<(), String> {
    let (state, out) = boot()?;
    let (state, out) = admit_root(state, out);
    let firing = FiringId::new(1);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(state, Event::StepStarted { firing, attempt: 1 }, out);
    assert!(out.commands.is_empty());
    let failed = Outcome::new(Status::Failure, json!({"attempt": 1}));
    let expected_failed = Outcome::new(Status::Failure, json!({"attempt": 1}));
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failed,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 1,
        }]
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 1,
            outcome: expected_failed
        })]
    );

    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, out);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2
        }]
    );
    let stale_outcome = Outcome::new(Status::Success, json!({"stale": true}));
    let stale = Event::Finished {
        firing,
        attempt: 1,
        outcome: stale_outcome,
    };
    let (state, out) = apply(state, stale, out);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"stale": true})),
        }), Record::Error(ErrorKind::WrongAttempt)]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::WrongAttempt]);

    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start {
            firing: actual,
            attempt: 2,
            ..
        }] if *actual == firing
    ));
    assert_eq!(state.errors(), &[ErrorKind::WrongAttempt]);
    Ok(())
}

#[test]
fn wrong_attempt_completion_does_not_settle_turn() -> Result<(), String> {
    let (state, out) = boot()?;
    let (state, out) = admit_root(state, out);
    let firing = FiringId::new(1);
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    let (state, out) = apply(state, Event::StepStarted { firing, attempt: 1 }, out);
    assert!(out.commands.is_empty());

    let wrong = Event::Finished {
        firing,
        attempt: 2,
        outcome: Outcome::new(Status::Success, json!({"attempt": 2})),
    };
    let (state, out) = apply(state, wrong, out);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Finished {
                firing,
                attempt: 2,
                outcome: Outcome::new(Status::Success, json!({"attempt": 2})),
            }),
            Record::Error(ErrorKind::WrongAttempt)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::WrongAttempt]);

    let correct = Event::Finished {
        firing,
        attempt: 1,
        outcome: Outcome::new(Status::Success, json!({"attempt": 1})),
    };
    let (state, out) = apply(state, correct, out);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"attempt": 1})),
        })]
    );
    assert_eq!(state.errors(), &[ErrorKind::WrongAttempt]);
    Ok(())
}
