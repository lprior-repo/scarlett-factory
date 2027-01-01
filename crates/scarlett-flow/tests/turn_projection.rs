use scarlett_flow::check;
use scarlett_flow::engine::{self, Admission, Choice, Command, Event, Outcome, Record, Status};
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId};
use scarlett_flow::ids::{EdgeId, FiringId};
use serde_json::{Value, json};
use std::rc::Rc;

fn fixture() -> Graph {
    let mut nodes = vec![Node::new("source")];
    nodes.extend(["a", "b", "c", "d", "e"].into_iter().map(Node::new));
    let mut join = Node::new("join");
    join.config = Rc::new(json!({"a_status": "${{ nodes.a.status }}", "b_status": "${{ nodes.b.status }}", "c_status": "${{ nodes.c.status }}", "d_status": "${{ nodes.d.status }}", "e_status": "${{ nodes.e.status }}", "a_value": "${{ kv.a }}", "b_value": "${{ kv.b }}", "c_value": "${{ kv.c }}", "d_value": "${{ kv.d }}", "e_value": "${{ kv.e }}", "missing": "${{ nodes.missing.status }}"}));
    nodes.push(join);
    let mut edges = Vec::new();
    for index in 0..5 {
        edges.push(Edge::new(
            EdgeId::new(index as u32),
            NodeId::new(0),
            NodeId::new(index + 1),
        ));
    }
    for index in 0..5 {
        edges.push(Edge::new(
            EdgeId::new((index + 5) as u32),
            NodeId::new(index + 1),
            NodeId::new(6),
        ));
    }
    nodes[0].groups = (0..5)
        .map(|index| Group::first(vec![EdgeId::new(index as u32)]))
        .collect();
    for index in 0..5 {
        nodes[index + 1].groups = vec![Group::first(vec![EdgeId::new((index + 5) as u32)])];
    }
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(6)),
    }
}
fn apply(state: engine::State, event: Event) -> (engine::State, engine::Out) {
    engine::apply(state, event, engine::Out::default())
}
fn admit(state: engine::State, firing: FiringId) -> (engine::State, engine::Out) {
    apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
}
fn choice(group: u32, edge: u32) -> Choice {
    Choice {
        group,
        edge: Some(EdgeId::new(edge)),
        draw: None,
        reason: None,
        blocked: false,
    }
}
fn complete(
    mut state: engine::State,
    firing: FiringId,
    edge: u32,
    name: &str,
) -> Result<(engine::State, Option<FiringId>), String> {
    state = admit(state, firing).0;
    state = apply(state, Event::StepStarted { firing, attempt: 1 }).0;
    let mut outcome = Outcome::new(Status::Success, Value::String("x".repeat(220 * 1024)));
    outcome
        .kv
        .insert(name.to_owned(), Value::String(name.to_owned()));
    let (next, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    if out.records.iter().any(|r| matches!(r, Record::Error(_))) {
        let errors = out
            .records
            .iter()
            .filter_map(|record| match record {
                Record::Error(kind) => Some(format!("{kind:?}")),
                _ => None,
            })
            .collect::<Vec<_>>();
        return Err(format!("{name} finish failed: {}", errors.join(", ")));
    }
    let (next, out) = apply(
        next,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![choice(0, edge)],
        },
    );
    if out.records.iter().any(|r| matches!(r, Record::Error(_))) {
        return Err(format!("{name} route failed"));
    }
    let downstream = out.commands.iter().find_map(|command| match command {
        Command::Admit {
            firing: Some(id),
            attempt: 1,
        } => Some(*id),
        _ => None,
    });
    Ok((next, downstream))
}
#[test]
fn projection_reads_small_fields_after_five_large_sibling_outputs() -> Result<(), String> {
    let checked = check(fixture()).map_err(|e| format!("fixture rejected: {e:?}"))?;
    let mut state = engine::start(checked);
    state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    )
    .0;
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    let source = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "source admission missing".to_owned())?;
    let (next, out) = admit(state, source);
    state = next;
    let source = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { firing, node, .. } if *node == NodeId::new(0) => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "source start missing".to_owned())?;
    state = apply(
        state,
        Event::StepStarted {
            firing: source,
            attempt: 1,
        },
    )
    .0;
    let (next, _) = apply(
        state,
        Event::Finished {
            firing: source,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"source": true})),
        },
    );
    state = next;
    let (next, out) = apply(
        state,
        Event::Routed {
            firing: source,
            attempt: 1,
            choices: (0..5).map(|group| choice(group, group)).collect(),
        },
    );
    state = next;
    let branches = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(branches.len(), 5);
    let mut join = None;
    for ((edge, name), firing) in (5..10).zip(["a", "b", "c", "d", "e"]).zip(branches) {
        let (next, admitted) = complete(state, firing, edge, name)?;
        state = next;
        if let Some(admitted) = admitted {
            join = Some(admitted);
        }
    }
    let join = join.ok_or_else(|| "join admission missing".to_owned())?;
    let (state, out) = admit(state, join);
    let config = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { node, config, .. } if *node == NodeId::new(6) => Some(config),
            _ => None,
        })
        .ok_or_else(|| "downstream not admitted".to_owned())?;
    for name in ["a_status", "b_status", "c_status", "d_status", "e_status"] {
        assert_eq!(config[name], json!("success"));
    }
    assert_eq!(config["a_value"], json!("a"));
    assert_eq!(config["b_value"], json!("b"));
    assert_eq!(config["c_value"], json!("c"));
    assert_eq!(config["d_value"], json!("d"));
    assert_eq!(config["e_value"], json!("e"));
    assert_eq!(config["missing"], Value::Null);
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert!(state.result(NodeId::new(6)).is_none());
    Ok(())
}

#[test]
fn projection_missing_path_yields_null_sentinel() -> Result<(), String> {
    let checked = check(fixture()).map_err(|e| format!("fixture rejected: {e:?}"))?;
    let mut state = engine::start(checked);
    state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    )
    .0;
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    let source = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "source admission missing".to_owned())?;
    let (next, out) = admit(state, source);
    state = next;
    let source = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { firing, node, .. } if *node == NodeId::new(0) => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "source start missing".to_owned())?;
    state = apply(
        state,
        Event::StepStarted {
            firing: source,
            attempt: 1,
        },
    )
    .0;
    let (next, _) = apply(
        state,
        Event::Finished {
            firing: source,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"source": true})),
        },
    );
    state = next;
    let (next, out) = apply(
        state,
        Event::Routed {
            firing: source,
            attempt: 1,
            choices: (0..5).map(|group| choice(group, group)).collect(),
        },
    );
    state = next;
    let branches = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(branches.len(), 5);
    let mut join = None;
    for ((edge, name), firing) in (5..10).zip(["a", "b", "c", "d", "e"]).zip(branches) {
        let (next, admitted) = complete(state, firing, edge, name)?;
        state = next;
        if let Some(admitted) = admitted {
            join = Some(admitted);
        }
    }
    let join = join.ok_or_else(|| "join admission missing".to_owned())?;
    let (_, out) = admit(state, join);
    let config = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { node, config, .. } if *node == NodeId::new(6) => Some(config),
            _ => None,
        })
        .ok_or_else(|| "downstream not admitted".to_owned())?;
    assert_eq!(config["missing"], Value::Null);
    Ok(())
}
