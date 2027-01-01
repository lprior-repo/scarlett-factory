use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut node = Node::new("work");
    node.retry.attempts = 1;
    node.retry.accept_partial = true;
    node.retry.on_failure = false;
    node.retry.on_timeout = false;
    node.retry.classes = vec!["transient".to_owned()];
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

fn admitted() -> Result<(State, Out), String> {
    let checked = check(graph()).map_err(|issues| format!("{issues:?}"))?;
    let state = start(checked);
    let (state, out) = apply(state, Event::default(), Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    Ok(apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    ))
}

fn running() -> Result<(State, Out), String> {
    let (state, out) = admitted()?;
    assert_eq!(out.records.len(), 2);
    assert_eq!(
        out.records[1],
        Record::Emitted {
            to: NodeId::new(0),
            token: Token {
                edge: EdgeId::new(u32::MAX),
                from: FiringId::new(0),
                generation: 0,
                payload: Rc::new(json!(null)),
            },
        }
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1
        }]
    );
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
                    payload: Rc::new(json!(null)),
                }],
                config: Rc::new(json!({})),
            },
        ]
    );
    Ok(apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    ))
}

fn finish(outcome: Outcome) -> Result<State, String> {
    let expected_run_status = if outcome.class.as_deref() == Some("transient") {
        RunStatus::Success
    } else {
        RunStatus::Failed
    };
    let (state, out) = running()?;
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome,
        },
        out,
    );
    assert_eq!(out.commands.len(), 1);
    assert!(
        matches!(out.commands[0], Command::Resolve { firing, attempt: 1, .. } if firing == FiringId::new(1))
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    assert_eq!(out.records.len(), 1);
    assert!(
        matches!(&out.records[0], Record::Host(Event::Routed { firing, attempt: 1, choices }) if *firing == FiringId::new(1) && choices.is_empty())
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: expected_run_status,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    Ok(state)
}

#[test]
fn one_attempt_matching_failure_is_partial_success_with_original_payload() -> Result<(), String> {
    let mut outcome = Outcome::new(Status::Failure, json!({"attempt": 1}));
    outcome.class = Some("transient".to_owned());
    let state = finish(outcome)?;
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "missing result".to_owned())?;
    assert_eq!(result.status, Status::PartialSuccess);
    assert_eq!(&*result.output, &json!({"attempt": 1}));
    assert_eq!(result.attempts, 1);
    let stored = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing result outcome".to_owned())?;
    assert_eq!(stored.status, Status::PartialSuccess);
    assert_eq!(&*stored.output, &json!({"attempt": 1}));
    assert_eq!(stored.class, Some("transient".to_owned()));
    let original = stored
        .original
        .as_deref()
        .ok_or_else(|| "missing original failure".to_owned())?;
    assert_eq!(original.status, Status::Failure);
    assert_eq!(&*original.output, &json!({"attempt": 1}));
    assert_eq!(original.class, Some("transient".to_owned()));
    Ok(())
}

#[test]
fn one_attempt_matching_timeout_is_partial_success_with_original_payload() -> Result<(), String> {
    let mut outcome = Outcome::new(Status::TimedOut, json!({"deadline": 50}));
    outcome.class = Some("transient".to_owned());
    let state = finish(outcome)?;
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "missing result".to_owned())?;
    assert_eq!(result.status, Status::PartialSuccess);
    assert_eq!(&*result.output, &json!({"deadline": 50}));
    let stored = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing result outcome".to_owned())?;
    assert_eq!(stored.status, Status::PartialSuccess);
    assert_eq!(&*stored.output, &json!({"deadline": 50}));
    assert_eq!(stored.class, Some("transient".to_owned()));
    let original = stored
        .original
        .as_deref()
        .ok_or_else(|| "missing original failure".to_owned())?;
    assert_eq!(original.status, Status::TimedOut);
    assert_eq!(&*original.output, &json!({"deadline": 50}));
    assert_eq!(original.class, Some("transient".to_owned()));
    Ok(())
}

#[test]
fn empty_output_is_preserved_for_matching_partial_failure() -> Result<(), String> {
    let mut outcome = Outcome::new(Status::Failure, json!(null));
    outcome.class = Some("transient".to_owned());
    let state = finish(outcome)?;
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "missing result".to_owned())?;
    assert_eq!(result.status, Status::PartialSuccess);
    assert_eq!(&*result.output, &json!(null));
    let stored = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing result outcome".to_owned())?;
    assert_eq!(stored.status, Status::PartialSuccess);
    assert_eq!(&*stored.output, &json!(null));
    let original = stored
        .original
        .as_deref()
        .ok_or_else(|| "missing original failure".to_owned())?;
    assert_eq!(original.status, Status::Failure);
    assert_eq!(&*original.output, &json!(null));
    assert_eq!(original.class, Some("transient".to_owned()));
    Ok(())
}

#[test]
fn nonmatching_failure_class_remains_failure_after_attempt_exhaustion() -> Result<(), String> {
    let mut outcome = Outcome::new(Status::Failure, json!({"error": "permanent"}));
    outcome.class = Some("permanent".to_owned());
    let state = finish(outcome)?;
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "missing result".to_owned())?;
    assert_eq!(result.status, Status::Failure);
    assert_eq!(&*result.output, &json!({"error": "permanent"}));
    assert_eq!(result.attempts, 1);
    let stored = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing result outcome".to_owned())?;
    assert_eq!(stored.status, Status::Failure);
    assert_eq!(&*stored.output, &json!({"error": "permanent"}));
    assert_eq!(stored.class, Some("permanent".to_owned()));
    assert!(stored.original.is_none());
    Ok(())
}
