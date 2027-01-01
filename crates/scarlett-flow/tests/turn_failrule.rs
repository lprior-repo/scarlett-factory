use std::rc::Rc;

use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Value, json};

fn graph(
    tolerated: bool,
    linked_terminal: bool,
    explicit_finish: bool,
) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut source = Node::new("source");
    source.tolerates_failure = tolerated;
    if linked_terminal {
        source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    }
    let terminal_node = Node::new("terminal");
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, terminal_node],
        edges: if linked_terminal {
            vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))]
        } else {
            Vec::new()
        },
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: explicit_finish.then_some(NodeId::new(1)),
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn turn(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn start_source(
    tolerated: bool,
    linked_terminal: bool,
    explicit_finish: bool,
) -> Result<(State, Out), String> {
    let state = start(graph(tolerated, linked_terminal, explicit_finish)?);
    let (state, out) = turn(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"fail-rule"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    if out.commands
        != vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    {
        return Err("run admission command".to_owned());
    }
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    if out.commands
        != vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    {
        return Err("source admission command".to_owned());
    }
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(|command| {
        matches!(command, Command::Start { firing, node, attempt: 1, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))
    }) {
        return Err("source start command".to_owned());
    }
    let (state, out) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    if !out.commands.is_empty() {
        return Err("step started commands".to_owned());
    }
    Ok((state, out))
}

fn finish_source(
    state: State,
    status: Status,
    payload: Value,
    linked_terminal: bool,
) -> Result<(State, Out), String> {
    let payload = Rc::new(payload);
    let mut outcome = Outcome::new(status, json!(null));
    outcome.output = Rc::clone(&payload);
    let (state, out) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome,
        },
    );
    if !out.commands.iter().any(|command| {
        matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == FiringId::new(1))
    }) {
        return Err("source resolve command".to_owned());
    }
    let (state, out) = turn(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: if linked_terminal {
                vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                }]
            } else {
                Vec::new()
            },
        },
    );
    let emitted = out.records.iter().find_map(|record| match record {
        Record::Emitted { to, token } if *to == NodeId::new(1) => Some(token),
        _ => None,
    });
    if linked_terminal {
        match emitted {
            Some(token)
                if token.from == FiringId::new(1)
                    && &*token.payload == &*payload => {}
            _ => return Err("source payload emission".to_owned()),
        }
    } else if emitted.is_some() {
        return Err("unexpected source emission".to_owned());
    }
    if linked_terminal
        && !out.commands.iter().any(|command| {
            matches!(command, Command::Admit { firing: Some(firing), attempt: 1 } if *firing == FiringId::new(2))
        })
    {
        return Err("terminal admission command".to_owned());
    }
    Ok((state, out))
}

fn finish_terminal(state: State, payload: Value) -> Result<(State, Out), String> {
    let payload = Rc::new(payload);
    let (state, out) = turn(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(|command| {
        matches!(command, Command::Start { firing, node, attempt: 1, inputs, .. } if *firing == FiringId::new(2) && *node == NodeId::new(1) && inputs.iter().any(|token| &*token.payload == &*payload))
    }) {
        return Err("terminal start command".to_owned());
    }
    let (state, _) = turn(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let mut outcome = Outcome::new(Status::Success, json!(null));
    outcome.output = Rc::new(json!({"terminal":true}));
    let (state, _) = turn(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome,
        },
    );
    let (state, out) = turn(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    Ok((state, out))
}

fn finish_status(out: &Out) -> Option<RunStatus> {
    out.commands.iter().find_map(|command| match command {
        Command::Finish { status, .. } => Some(*status),
        _ => None,
    })
}

#[test]
fn terminal_success_finishes_success() -> Result<(), String> {
    let (state, _) = start_source(false, true, true)?;
    let (state, _) = finish_source(state, Status::Success, json!({"source":true}), true)?;
    let (state, out) = finish_terminal(state, json!({"source":true}))?;
    if state.status() != RunStatus::Success || finish_status(&out) != Some(RunStatus::Success) {
        return Err("terminal success status".to_owned());
    }
    Ok(())
}

#[test]
fn explicit_terminal_success_overrides_earlier_failure() -> Result<(), String> {
    let (state, _) = start_source(false, true, true)?;
    let (state, _) = finish_source(state, Status::Failure, json!({"source":false}), true)?;
    let (state, out) = finish_terminal(state, json!({"source":false}))?;
    if state.status() != RunStatus::Success || finish_status(&out) != Some(RunStatus::Success) {
        return Err("explicit terminal status".to_owned());
    }
    Ok(())
}

#[test]
fn empty_payload_terminal_success() -> Result<(), String> {
    let (state, _) = start_source(false, true, true)?;
    let (state, _) = finish_source(state, Status::Success, json!({}), true)?;
    let (state, out) = finish_terminal(state, json!({}))?;
    if state.status() != RunStatus::Success || finish_status(&out) != Some(RunStatus::Success) {
        return Err("empty payload terminal status".to_owned());
    }
    Ok(())
}

#[test]
fn tolerated_failure_allows_successful_terminal() -> Result<(), String> {
    let (state, _) = start_source(true, true, true)?;
    let (state, _) = finish_source(state, Status::Failure, json!({"source":false}), true)?;
    let (state, out) = finish_terminal(state, json!({"source":false}))?;
    if state.status() != RunStatus::Success || finish_status(&out) != Some(RunStatus::Success) {
        return Err("tolerated failure status".to_owned());
    }
    Ok(())
}

#[test]
fn missing_terminal_still_fails_on_earlier_failure() -> Result<(), String> {
    let (state, _) = start_source(false, false, false)?;
    let (state, out) = finish_source(state, Status::Failure, json!({"source":false}), false)?;
    if state.status() != RunStatus::Failed || finish_status(&out) != Some(RunStatus::Failed) {
        return Err("missing terminal status".to_owned());
    }
    Ok(())
}

#[test]
fn no_finish_fails_on_earlier_failure() -> Result<(), String> {
    let (state, _) = start_source(false, true, false)?;
    let (state, _) = finish_source(state, Status::Failure, json!({"source":false}), true)?;
    let (state, out) = finish_terminal(state, json!({"source":false}))?;
    if state.status() != RunStatus::Failed || finish_status(&out) != Some(RunStatus::Failed) {
        return Err("earlier failure status".to_owned());
    }
    Ok(())
}
