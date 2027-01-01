use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn restart_graph() -> Graph {
    let mut root = Node::new("root");
    root.join = Join::Any;
    let terminal = Node::new("terminal");
    let mut normal = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    normal.when = Some("true".to_owned());
    let mut restart = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(0));
    restart.when = Some("true".to_owned());
    restart.restart = true;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, terminal],
        edges: vec![normal, restart],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0), EdgeId::new(1)])];
    graph
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn resolve_root(execution: u32) -> Result<(State, FiringId, Out), String> {
    let state = check(restart_graph())
        .map(start)
        .map_err(|issues| format!("checker rejected restart graph: {issues:?}"))?;
    let (state, started) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"execution": execution})),
            entry: None,
            execution,
            max_executions: u32::MAX,
        },
    );
    if !started
        .commands
        .iter()
        .any(|command| matches!(command, Command::Admit { firing: None, .. }))
    {
        return Err(format!("execution {execution} was not admitted: {started:?}"));
    }
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firing = FiringId::new(1);
    if out.commands
        != vec![Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }]
    {
        return Err(format!(
            "root admission did not request attempt: {:?}",
            out.commands
        ));
    }
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing: id, attempt: 1, .. }]
            if *scope == ScopeId::new(0) && *id == firing
    ) {
        return Err(format!(
            "attempt admission did not start firing: {:?}",
            out.commands
        ));
    }
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    Ok((state, firing, out))
}

#[test]
fn execution_index_31_disables_restart_even_with_unbounded_request() -> Result<(), String> {
    let (state, firing, out) = resolve_root(31)?;
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve {
                firing: id,
                restart_allowed: false,
                ..
            } if *id == firing
        )
    }));

    let (_, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: Some(String::from("operator selected restart")),
                blocked: false,
            }],
        },
    );
    assert!(!out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                restart: Some(_),
                ..
            }
        )
    }));
    assert!(
        out.records
            .iter()
            .any(|record| { matches!(record, Record::Error(ErrorKind::RestartLimit)) })
    );
    Ok(())
}

#[test]
fn execution_index_30_allows_restart_with_unbounded_request() -> Result<(), String> {
    let (state, firing, out) = resolve_root(30)?;
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve {
                firing: id,
                restart_allowed: true,
                ..
            } if *id == firing
        )
    }));

    let (_, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: Some(String::from("operator selected restart")),
                blocked: false,
            }],
        },
    );
    assert!(out.commands.iter().any(|command| {
        matches!(command, Command::Finish { restart: Some(node), .. } if *node == NodeId::new(0))
    }));
    Ok(())
}

#[test]
fn probe_beyondcap() -> Result<(), String> {
    let (state, firing, out) = resolve_root(32)?;
    assert!(out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve {
                firing: id,
                restart_allowed: false,
                ..
            } if *id == firing
        )
    }));

    let (_, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: Some(String::from("operator selected restart")),
                blocked: false,
            }],
        },
    );
    assert!(!out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                restart: Some(_),
                ..
            } | Command::Admit { .. }
                | Command::Acquire(_)
                | Command::Start { .. }
        )
    }));
    assert!(out.records.iter().any(|record| {
        matches!(record, Record::Error(ErrorKind::RestartLimit))
    }));
    Ok(())
}
