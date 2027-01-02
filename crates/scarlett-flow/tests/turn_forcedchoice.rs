use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph(fallthrough_error: bool) -> Result<CheckedGraph, String> {
    let mut root = Node::new("choose");
    let mut done = Node::new("done");
    done.join = Join::Any;
    let mut group = Group::first(vec![EdgeId::new(0), EdgeId::new(1), EdgeId::new(2)]);
    group.fallthrough_error = fallthrough_error;
    root.groups = vec![group];
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.when = Some("params.pick == 1".to_owned());
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    second.when = Some("params.pick == 2".to_owned());
    let fallback = Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(1));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, done],
        edges: vec![first, second, fallback],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    };
    check::check(graph).map_err(|issues| format!("invalid test graph: {issues:?}"))
}

fn guarded_graph_without_fallback(fallthrough_error: bool) -> Result<CheckedGraph, String> {
    let mut root = Node::new("choose");
    let mut done = Node::new("done");
    done.join = Join::Any;
    let mut group = Group::first(vec![EdgeId::new(0), EdgeId::new(1)]);
    group.fallthrough_error = fallthrough_error;
    root.groups = vec![group];
    let mut first = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    first.when = Some("params.pick == 1".to_owned());
    let mut second = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    second.when = Some("params.pick == 2".to_owned());
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, done],
        edges: vec![first, second],
        entries: vec![NodeId::new(0)],
        finish: None,
        ..Graph::default()
    };
    check::check(graph).map_err(|issues| format!("invalid test graph: {issues:?}"))
}

#[test]
fn malformed_missing_group_response_fails_without_retry() -> Result<(), String> {
    let (state, _, firing) = started_root(start(graph(false)?), 0)?;
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"chosen": null})),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::InvalidRouting)))
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.finished());
    Ok(())
}

fn started_root(state: State, pick: i64) -> Result<(State, Out, FiringId), String> {
    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"pick": pick}})),
            entry: None,
            execution: 0,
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
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = child_firing(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing: id, .. } if *id == firing))
    {
        return Err(format!("root was not started: {:?}", out.commands));
    }
    Ok((state, out, firing))
}

fn child_firing(out: &Out) -> Result<FiringId, String> {
    out.commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| {
            format!(
                "child admission missing: records={:?} commands={:?}",
                out.records, out.commands
            )
        })
}

fn start_child(state: State, firing: FiringId) -> Result<(State, Out), String> {
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing: id, .. } if *id == firing))
    {
        return Err(format!(
            "child start missing: records={:?} commands={:?}",
            out.records, out.commands
        ));
    }
    Ok((state, out))
}

#[test]
fn guarded_choice_fallback_arm_finishes_successfully() -> Result<(), String> {
    let (state, _, firing) = started_root(start(graph(false)?), 0)?;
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
            outcome: Outcome::new(Status::Success, json!({"chosen": null})),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == firing))
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Applied { firing: id, group: 0, edge: Some(edge) } if *id == firing && *edge == EdgeId::new(2))));
    let child = child_firing(&out)?;
    let (state, _) = start_child(state, child)?;
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: child,
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: child,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: child,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Release(_)))
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert!(state.held().next().is_none());
    Ok(())
}

#[test]
fn guarded_choice_without_match_finishes_successfully() -> Result<(), String> {
    let (state, _, firing) = started_root(start(guarded_graph_without_fallback(false)?), 0)?;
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
            outcome: Outcome::new(Status::Success, json!({"chosen": null})),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == firing))
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: None,
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(_),
            ..
        }
    )));
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert!(state.held().next().is_none());
    Ok(())
}

#[test]
fn guarded_choice_without_match_fails_when_fallthrough_is_error() -> Result<(), String> {
    let (state, _, firing) = started_root(start(guarded_graph_without_fallback(true)?), 0)?;
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"chosen": null})),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: None,
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(_),
            ..
        }
    )));
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::Fallthrough)))
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Failed,
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(state.finished());
    Ok(())
}

#[test]
fn guarded_choice_matching_arm_launches_child_and_finishes_successfully() -> Result<(), String> {
    let (state, _, firing) = started_root(start(graph(false)?), 1)?;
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
            outcome: Outcome::new(Status::Success, json!({"chosen": 1})),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == firing))
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let child = child_firing(&out)?;
    assert_eq!(child, FiringId::new(2));
    let (state, _) = start_child(state, child)?;
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: child,
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: child,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: child,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert!(state.held().next().is_none());
    Ok(())
}


#[test]
fn guarded_choice_second_matching_arm_launches_child_and_finishes_successfully() -> Result<(), String> {
    let (state, _, firing) = started_root(start(graph(false)?), 2)?;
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
            outcome: Outcome::new(Status::Success, json!({"chosen": 2})),
        },
        Out::default(),
    );
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == firing))
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let child = child_firing(&out)?;
    assert_eq!(child, FiringId::new(2));
    let (state, _) = start_child(state, child)?;
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: child,
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: child,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: child,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    assert!(state.held().next().is_none());
    Ok(())
}
