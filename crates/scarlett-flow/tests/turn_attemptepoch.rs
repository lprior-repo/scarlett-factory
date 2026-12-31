use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

struct Driver {
    state: Option<State>,
}

impl Driver {
    fn new() -> Result<Self, String> {
        let mut graph = Graph::default();
        graph.nodes = vec![Node::new("step")];
        graph.nodes[0].retry.attempts = 2;
        graph.nodes[0].retry.initial_ms = 1;
        graph.scopes = vec![Scope::default()];
        graph.entries = vec![NodeId::new(0)];
        graph.finish = Some(NodeId::new(0));
        let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
        Ok(Self {
            state: Some(start(checked)),
        })
    }

    fn turn(&mut self, event: Event) -> Result<Out, String> {
        let state = self
            .state
            .take()
            .ok_or_else(|| "driver state unavailable".to_owned())?;
        let (state, out) = apply(state, event, Out::default());
        self.state = Some(state);
        Ok(out)
    }
}

#[test]
fn stale_attempt_decision_cannot_poison_waiting_retry() -> Result<(), String> {
    let mut driver = Driver::new()?;
    let firing = FiringId::new(1);

    let out = driver.turn(Event::Started {
        context: Rc::new(json!({"request": "attempt-epoch"})),
        entry: None,
        execution: 1,
        max_executions: 1,
    })?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let out = driver.turn(Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    })?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }]
    );

    let out = driver.turn(Event::Admitted {
        firing: Some(firing),
        attempt: 1,
        decision: Admission::Admit,
    })?;
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(_), Command::Start { firing: id, attempt: 1, .. }] if *id == firing
    ));

    let out = driver.turn(Event::StepStarted { firing, attempt: 1 })?;
    assert!(out.commands.is_empty());

    let out = driver.turn(Event::Finished {
        firing,
        attempt: 1,
        outcome: Outcome::new(Status::Failure, json!({"attempt": 1})),
    })?;
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 1,
        }]
    );

    let out = driver.turn(Event::Elapsed { firing, attempt: 1 })?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2,
        }]
    );

    let out = driver.turn(Event::StepStarted { firing, attempt: 1 })?;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::StepStarted { firing, attempt: 1 }),
            Record::Error(ErrorKind::WrongAttempt),
        ]
    );
    assert!(out.commands.is_empty());

    let out = driver.turn(Event::Admitted {
        firing: Some(firing),
        attempt: 1,
        decision: Admission::Block("old attempt".to_owned()),
    })?;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Block("old attempt".to_owned()),
            }),
            Record::Error(ErrorKind::UnknownDecision),
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(
        driver
            .state
            .as_ref()
            .ok_or_else(|| "driver state unavailable".to_owned())?
            .errors(),
        &[ErrorKind::WrongAttempt, ErrorKind::UnknownDecision]
    );

    let out = driver.turn(Event::Admitted {
        firing: Some(firing),
        attempt: 3,
        decision: Admission::Admit,
    })?;
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: Some(firing),
                attempt: 3,
                decision: Admission::Admit,
            }),
            Record::Error(ErrorKind::UnknownDecision),
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(
        driver
            .state
            .as_ref()
            .ok_or_else(|| "driver state unavailable".to_owned())?
            .errors(),
        &[
            ErrorKind::WrongAttempt,
            ErrorKind::UnknownDecision,
            ErrorKind::UnknownDecision
        ]
    );

    let out = driver.turn(Event::Admitted {
        firing: Some(firing),
        attempt: 2,
        decision: Admission::Admit,
    })?;
    assert_eq!(
        out.commands
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    Command::Start {
                        firing: id,
                        attempt: 2,
                        ..
                    } if *id == firing
                )
            })
            .count(),
        1
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| { matches!(command, Command::Acquire(_) | Command::Admit { .. }) })
    );
    assert_eq!(
        driver
            .state
            .as_ref()
            .ok_or_else(|| "driver state unavailable".to_owned())?
            .errors(),
        &[
            ErrorKind::WrongAttempt,
            ErrorKind::UnknownDecision,
            ErrorKind::UnknownDecision
        ]
    );
    Ok(())
}

#[test]
fn empty_started_context_still_admits_execution() -> Result<(), String> {
    let mut driver = Driver::new()?;

    let out = driver.turn(Event::Started {
        context: Rc::new(json!({})),
        entry: None,
        execution: 1,
        max_executions: 1,
    })?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );
    Ok(())
}
