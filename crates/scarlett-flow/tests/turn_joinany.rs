use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node};
use scarlett_flow::ids::{EdgeId, FiringId, NodeId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut left = Node::new("left");
    left.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut right = Node::new("right");
    right.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut any = Node::new("any");
    any.join = Join::Any;
    any.groups = vec![Group::first(vec![EdgeId::new(2)])];
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![left, right, any, Node::new("sink")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(3)),
    }
}

fn run(state: State, firing: FiringId, payload: serde_json::Value, edge: u32) -> (State, Out) {
    let state = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    )
    .0;
    let state = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, payload),
        },
        Out::default(),
    )
    .0;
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

fn admit(state: State, firing: FiringId) -> State {
    apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0
}

#[test]
fn any_join_fires_on_first_edge_drops_late_edge_and_routes_outcome() -> Result<(), String> {
    let checked = check(graph()).map_err(|_| "any graph rejected by checker".to_owned())?;
    let state = scarlett_flow::engine::start(checked);
    let state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run":"join-any"})),
            entry: None,
            execution: 1,
            max_executions: 32,
        },
        Out::default(),
    )
    .0;
    let mut state = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;

    state = admit(state, FiringId::new(1));
    let (state_after_left, left_out) = run(state, FiringId::new(1), json!({"branch":"left"}), 0);
    assert!(left_out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(2)
            && token.edge == EdgeId::new(0)
            && token.from == FiringId::new(1)
            && *token.payload == json!({"branch":"left"})
    )));
    assert!(left_out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(3)
    )));

    state = admit(state_after_left, FiringId::new(2));
    let (state_after_right, right_out) = run(state, FiringId::new(2), json!({"branch":"right"}), 1);
    assert!(right_out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(2)
            && token.edge == EdgeId::new(1)
            && token.from == FiringId::new(2)
            && *token.payload == json!({"branch":"right"})
    )));
    assert!(!right_out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4)
    )));

    state = admit(state_after_right, FiringId::new(3));
    let (state, joined_out) = run(state, FiringId::new(3), json!({"joined":true}), 2);
    assert!(joined_out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(3)
            && token.edge == EdgeId::new(2)
            && token.from == FiringId::new(3)
            && *token.payload == json!({"joined":true})
    )));
    assert!(joined_out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(4)
    )));
    assert!(!state.finished());
    Ok(())
}

#[test]
fn any_join_fires_when_right_branch_completes_first_and_drops_late_left_edge() -> Result<(), String> {
    let checked = check(graph()).map_err(|_| "any graph rejected by checker".to_owned())?;
    let state = scarlett_flow::engine::start(checked);
    let state = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"run":"join-any"})),
            entry: None,
            execution: 1,
            max_executions: 32,
        },
        Out::default(),
    )
    .0;
    let mut state = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0;

    state = admit(state, FiringId::new(2));
    let (state_after_right, right_out) = run(state, FiringId::new(2), json!({"branch":"right"}), 1);
    assert!(right_out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(2)
            && token.edge == EdgeId::new(1)
            && token.from == FiringId::new(2)
            && *token.payload == json!({"branch":"right"})
    )));
    assert!(right_out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(3)
    )));

    state = admit(state_after_right, FiringId::new(1));
    let (state_after_left, left_out) = run(state, FiringId::new(1), json!({"branch":"left"}), 0);
    assert!(left_out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(2)
            && token.edge == EdgeId::new(0)
            && token.from == FiringId::new(1)
            && *token.payload == json!({"branch":"left"})
    )));
    assert!(!left_out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4)
    )));

    state = admit(state_after_left, FiringId::new(3));
    let (state, joined_out) = run(state, FiringId::new(3), json!({"joined":true}), 2);
    assert!(joined_out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(3)
            && token.edge == EdgeId::new(2)
            && token.from == FiringId::new(3)
            && *token.payload == json!({"joined":true})
    )));
    assert!(joined_out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(4)
    )));
    assert!(!state.finished());
    Ok(())
}
