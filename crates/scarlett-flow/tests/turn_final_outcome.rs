use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Map, json};
use std::rc::Rc;

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("step")];
    graph.nodes[0].retry.attempts = 2;
    graph.nodes[0].retry.classes = vec!["transient".to_owned()];
    graph.nodes[0].retry.on_failure = false;
    graph.nodes[0].retry.on_timeout = false;
    graph.nodes[0].retry.jitter = true;
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn start_event() -> Event {
    Event::Started {
        context: Rc::new(json!({"request": "final-outcome"})),
        entry: None,
        execution: 1,
        max_executions: 1,
    }
}

fn admit(state: State, firing: FiringId, attempt: u32) -> Result<(State, Out), String> {
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Start { firing: id, attempt: actual, .. } if *id == firing && *actual == attempt),
    ) {
        return Err(format!("attempt {attempt} admission did not start"));
    }
    Ok((state, out))
}

fn transient_outcome() -> Outcome {
    let mut outcome = Outcome::new(Status::Failure, json!({"attempt": 1}));
    outcome.class = Some("transient".to_owned());
    outcome
}

fn final_outcome() -> Outcome {
    let mut metrics = Map::new();
    metrics.insert("latency_ms".to_owned(), json!(42));
    metrics.insert("retries".to_owned(), json!(1));
    let mut partial = Outcome::new(Status::PartialSuccess, json!({"partial": true}));
    partial.class = Some("transient".to_owned());
    partial.message = Some("partial work".to_owned());
    partial.metrics.insert("partial_items".to_owned(), json!(3));
    partial
        .kv
        .insert("partial_key".to_owned(), json!("partial-value"));
    let mut outcome = Outcome::new(Status::Failure, json!({"error": "permanent"}));
    outcome.class = Some("permanent".to_owned());
    outcome.message = Some("final failure".to_owned());
    outcome.metrics = metrics;
    outcome
        .kv
        .insert("final_key".to_owned(), json!("final-value"));
    outcome.original = Some(Box::new(partial));
    outcome
}

#[test]
fn duplicate_final_submission_keeps_published_outcome() -> Result<(), String> {
    let (state, _out) = apply(start(checked_graph()?), start_event(), Out::default());
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = match out.commands.as_slice() {
        [Command::Admit { firing: Some(firing), attempt: 1 }] => *firing,
        _ => return Err("entry admission did not request attempt 1".to_owned()),
    };
    let (state, _) = admit(state, firing, 1)?;
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let expected = final_outcome();
    let submitted = final_outcome();
    let duplicate = final_outcome();
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: submitted,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing,
            attempt: 1,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    let (state, _) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: duplicate,
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.result_outcome(NodeId::new(0)), Some(&expected));
    Ok(())
}

#[test]
fn final_result_outcome_is_published_only_after_final_attempt_and_routing() -> Result<(), String> {
    let (state, out) = apply(start(checked_graph()?), start_event(), Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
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
    let firing = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        _ => return Err("entry admission did not request attempt 1".to_owned()),
    };
    let (state, _) = admit(state, firing, 1)?;
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: transient_outcome(),
        },
        Out::default(),
    );
    assert!(
        matches!(out.commands.as_slice(), [Command::Retry { firing: id, attempt: 1, .. }] if *id == firing)
    );
    assert_eq!(state.result_outcome(NodeId::new(0)), None);

    let (state, out) = apply(state, Event::Elapsed { firing, attempt: 1 }, Out::default());
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2,
        }]
    );
    let (state, _) = admit(state, firing, 2)?;
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 2 },
        Out::default(),
    );
    let expected = final_outcome();
    let submitted = final_outcome();
    let (state, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: submitted,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing,
            attempt: 2,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    assert_eq!(state.result_outcome(NodeId::new(0)), Some(&expected));

    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 2,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Failed,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    assert!(state.finished());
    assert_eq!(state.result_outcome(NodeId::new(0)), Some(&expected));
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "missing final result".to_owned())?;
    assert_eq!(result.status, Status::Failure);
    assert_eq!(result.attempts, 2);
    assert_eq!(&*result.output, &json!({"error": "permanent"}));
    assert_eq!(state.kv().get("final_key"), Some(&json!("final-value")));
    Ok(())
}
