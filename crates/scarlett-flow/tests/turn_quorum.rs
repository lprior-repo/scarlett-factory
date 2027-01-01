use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn quorum_graph() -> Graph {
    let mut a = Node::new("a");
    a.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut b = Node::new("b");
    b.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut c = Node::new("c");
    c.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut join = Node::new("quorum");
    join.join = Join::Quorum(2);
    join.groups = vec![Group::first(vec![EdgeId::new(3)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![a, b, c, join, Node::new("finish")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(3)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(4)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0), NodeId::new(1), NodeId::new(2)],
        finish: Some(NodeId::new(4)),
    }
}

fn start_run() -> Result<(State, Out), String> {
    let checked =
        check(quorum_graph()).map_err(|issues| format!("quorum graph rejected: {issues:?}"))?;
    Ok(apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"run":"q"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    ))
}

fn admit_root(state: State) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
}

fn finish_branch(state: State, id: u32, edge: u32, output: serde_json::Value) -> (State, Out) {
    let firing = FiringId::new(id);
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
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
            outcome: Outcome::new(Status::Success, output),
        },
        Out::default(),
    );
    apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(edge)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    )
}

fn admit_join(state: State) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(4)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
}

#[test]
fn three_branch_quorum_of_two_fires_after_two_distinct_edges() -> Result<(), String> {
    let (state, _) = start_run()?;
    let (state, _) = admit_root(state);
    let (state, _) = finish_branch(state, 1, 0, json!("left"));
    let (state, out) = finish_branch(state, 2, 1, json!("right"));
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(4))));
    let (_, out) = admit_join(state);
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(4))
    ));
    Ok(())
}

#[test]
fn quorum_requires_distinct_edges() -> Result<(), String> {
    let (state, _) = start_run()?;
    let (state, _) = admit_root(state);
    let (state, _) = finish_branch(state, 1, 0, json!("left"));
    let (_, out) = finish_branch(state, 2, 0, json!("duplicate"));
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::InvalidRouting)))
    );
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4))));
    Ok(())
}

#[test]
fn third_late_token_does_not_refire_quorum() -> Result<(), String> {
    let (state, _) = start_run()?;
    let (state, _) = admit_root(state);
    let (state, _) = finish_branch(state, 1, 0, json!("one"));
    let (state, _) = finish_branch(state, 2, 1, json!("two"));
    let (state, _) = admit_join(state);
    let (state, _) = finish_branch(state, 4, 3, json!("joined"));
    let (state, out) = finish_branch(state, 3, 2, json!("three"));
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(5))));
    assert_eq!(
        state
            .result(NodeId::new(3))
            .map(|result| &*result.output),
        Some(&json!("joined"))
    );
    Ok(())
}

#[test]
fn duplicate_edge_does_not_consume_quorum_slot() -> Result<(), String> {
    let (state, _) = start_run()?;
    let (state, _) = admit_root(state);
    let (state, _) = finish_branch(state, 1, 0, json!("left"));
    let (state, out) = finish_branch(state, 2, 0, json!("duplicate"));
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::InvalidRouting)))
    );
    let (_state, out) = finish_branch(state, 3, 2, json!("right"));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(4))));
    Ok(())
}

#[test]
fn quorum_start_preserves_input_output_identity_and_order() -> Result<(), String> {
    let (state, _) = start_run()?;
    let (state, _) = admit_root(state);
    let (state, _) = finish_branch(state, 1, 0, json!({"branch":1}));
    let (state, _) = finish_branch(state, 2, 1, json!({"branch":2}));
    let (state, out) = admit_join(state);
    let inputs = out.commands.iter().find_map(|command| match command {
        Command::Start { firing, inputs, .. } if *firing == FiringId::new(4) => Some(inputs),
        _ => None,
    });
    assert_eq!(
        inputs.map(|tokens| tokens
            .iter()
            .map(|token| &*token.payload)
            .collect::<Vec<_>>()),
        Some(vec![&json!({"branch":1}), &json!({"branch":2})])
    );
    let (state, _) = finish_branch(state, 4, 3, json!({"joined":true}));
    assert_eq!(
        state
            .result(NodeId::new(3))
            .map(|result| &*result.output),
        Some(&json!({"joined":true}))
    );
    Ok(())
}
