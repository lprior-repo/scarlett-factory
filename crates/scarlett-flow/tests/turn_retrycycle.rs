use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc};

fn entry_token() -> Token {
    Token {
        edge: EdgeId::new(u32::MAX),
        from: FiringId::new(0),
        generation: 0,
        payload: Rc::new(Value::Null),
    }
}

fn start_at(firing: FiringId, attempt: u32) -> Command {
    Command::Start {
        firing,
        node: NodeId::new(0),
        attempt,
        generation: 0,
        scope: ScopeId::new(0),
        inputs: vec![entry_token()],
        config: Rc::new(json!({})),
    }
}

fn admission_commands(out: &Out, firing: FiringId, attempt: u32) -> Result<(), String> {
    let expected = start_at(firing, attempt);
    let actual = if attempt == 1 {
        vec![Command::Acquire(ScopeId::new(0)), expected]
    } else {
        vec![expected]
    };
    if out.commands == actual {
        Ok(())
    } else {
        Err(format!("attempt {attempt} admission commands differed"))
    }
}

fn failure(attempt: u32) -> Outcome {
    let mut outcome = Outcome::new(Status::Failure, json!({"attempt": attempt}));
    outcome
        .kv
        .insert(format!("seen_attempt_{attempt}"), json!(attempt));
    outcome
}

fn success(attempt: u32) -> Outcome {
    let mut outcome = Outcome::new(Status::Success, json!({"attempt": attempt, "value": "done"}));
    outcome.kv.insert("final".to_owned(), json!("yes"));
    outcome
}

fn step(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn exhausted_retry_cycle_terminates_with_terminal_failure() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("step")];
    graph.nodes[0].retry.attempts = 2;
    graph.nodes[0].retry.initial_ms = 10;
    graph.nodes[0].retry.factor = 2;
    graph.nodes[0].retry.max_ms = 20;
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    let checked = check(graph).map_err(|issues| format!("retry graph rejected: {issues:?}"))?;
    let firing = FiringId::new(1);
    let node = NodeId::new(0);

    let started_context = Rc::new(json!({"request": "r1"}));
    let started = Event::Started {
        context: Rc::clone(&started_context),
        entry: None,
        execution: 1,
        max_executions: 1,
    };
    let (state, out) = step(start(checked), started);
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);

    let (state, out) = step(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert_eq!(out.commands, vec![Command::Admit { firing: Some(firing), attempt: 1 }]);

    let (state, out) = step(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    admission_commands(&out, firing, 1)?;
    let (state, _) = step(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = step(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failure(1),
        },
    );
    assert_eq!(out.commands, vec![Command::Retry { firing, attempt: 1, delay_ms: 10 }]);

    let (state, out) = step(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(out.commands, vec![Command::Admit { firing: Some(firing), attempt: 2 }]);
    let (state, out) = step(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    admission_commands(&out, firing, 2)?;
    let (state, _) = step(state, Event::StepStarted { firing, attempt: 2 });
    let terminal = failure(2);
    let (state, out) = step(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: terminal,
        },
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
    assert_eq!(
        state.result(node),
        Some(&NodeResult {
            status: Status::Failure,
            output: Rc::new(json!({"attempt": 2})),
            generation: 0,
            attempts: 2,
        })
    );
    assert_eq!(state.kv(), &BTreeMap::from([("seen_attempt_2".to_owned(), json!(2))]));

    let (state, out) = step(
        state,
        Event::Routed {
            firing,
            attempt: 2,
            choices: Vec::new(),
        },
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
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}

#[test]
fn two_failures_then_success_waits_readmits_and_hides_intermediate_kv() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("step")];
    graph.nodes[0].retry.attempts = 3;
    graph.nodes[0].retry.initial_ms = 10;
    graph.nodes[0].retry.factor = 2;
    graph.nodes[0].retry.max_ms = 20;
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    let checked = check(graph).map_err(|issues| format!("retry graph rejected: {issues:?}"))?;
    let firing = FiringId::new(1);
    let node = NodeId::new(0);

    let started_context = Rc::new(json!({"request": "r1"}));
    let (state, out) = step(start(checked), Event::Started {
        context: Rc::clone(&started_context),
        entry: None,
        execution: 1,
        max_executions: 1,
    });
    assert_eq!(out.records, vec![Record::Host(Event::Started {
        context: Rc::clone(&started_context),
        entry: None,
        execution: 1,
        max_executions: 1,
    })]);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );
    assert!(state.kv().is_empty());
    assert!(state.result(node).is_none());

    let (state, out) = step(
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
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            }),
            Record::Emitted {
                to: node,
                token: entry_token(),
            },
        ]
    );
    assert!(state.kv().is_empty());

    let (state, out) = step(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    admission_commands(&out, firing, 1)?;
    assert!(state.kv().is_empty());
    assert!(state.result(node).is_none());

    let (state, _) = step(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = step(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: failure(1),
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 1,
            outcome: failure(1),
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 1,
            delay_ms: 10,
        }]
    );
    assert!(state.kv().is_empty());
    assert!(state.result(node).is_none());

    let (state, out) = step(state, Event::Elapsed { firing, attempt: 1 });
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 2,
        }]
    );
    assert!(state.kv().is_empty());

    let (state, out) = step(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 2,
            decision: Admission::Admit,
        },
    );
    admission_commands(&out, firing, 2)?;
    assert!(state.kv().is_empty());
    assert!(state.result(node).is_none());

    let (state, _) = step(state, Event::StepStarted { firing, attempt: 2 });
    let (state, out) = step(
        state,
        Event::Finished {
            firing,
            attempt: 2,
            outcome: failure(2),
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 2,
            outcome: failure(2),
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Retry {
            firing,
            attempt: 2,
            delay_ms: 20,
        }]
    );
    assert!(state.kv().is_empty());
    assert!(state.result(node).is_none());

    let (state, out) = step(state, Event::Elapsed { firing, attempt: 2 });
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(firing),
            attempt: 3,
        }]
    );
    assert!(state.kv().is_empty());

    let (state, out) = step(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 3,
            decision: Admission::Admit,
        },
    );
    admission_commands(&out, firing, 3)?;
    assert!(state.kv().is_empty());

    let (state, _) = step(state, Event::StepStarted { firing, attempt: 3 });
    let (state, out) = step(
        state,
        Event::Finished {
            firing,
            attempt: 3,
            outcome: success(3),
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Finished {
            firing,
            attempt: 3,
            outcome: success(3),
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Resolve {
            firing,
            attempt: 3,
            groups: Vec::new(),
            restart_allowed: false,
        }]
    );
    assert_eq!(
        state.result(node),
        Some(&NodeResult {
            status: Status::Success,
            output: Rc::new(json!({"attempt": 3, "value": "done"})),
            generation: 0,
            attempts: 3,
        })
    );
    assert_eq!(
        state.kv(),
        &BTreeMap::from([("final".to_owned(), json!("yes"))])
    );
    assert!(!state.finished());

    let (state, out) = step(
        state,
        Event::Routed {
            firing,
            attempt: 3,
            choices: Vec::new(),
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Routed {
            firing,
            attempt: 3,
            choices: Vec::new(),
        })]
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Release(ScopeId::new(0)),
            Command::Finish {
                status: RunStatus::Success,
                restart: None,
                never_ran: Vec::new(),
            },
        ]
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.errors().is_empty());
    Ok(())
}
