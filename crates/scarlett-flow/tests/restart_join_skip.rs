use scarlett_flow::{check, engine::*, graph::*, ids::{EdgeId, FiringId, NodeId}};
use serde_json::{json, Value};
use std::rc::Rc;

fn restart_quorum_graph() -> Graph {
    // Node 0: root (entry), Join::Any
    // Node 1: joiner, Join::Quorum(2) with 2 non-restart incoming (edges 0, 2)
    // Node 2: other, Join::Any
    // Node 3: restarter, Join::Any, restart edge back to joiner
    let mut root = Node::new("root");
    root.join = Join::Any;
    let mut joiner = Node::new("joiner");
    joiner.join = Join::Quorum(2);
    let mut other = Node::new("other");
    other.join = Join::Any;
    let mut restarter = Node::new("restarter");
    restarter.join = Join::Any;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, joiner, other, restarter],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)), // root -> joiner
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)), // root -> other
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(1)), // other -> joiner
            Edge::new(EdgeId::new(3), NodeId::new(1), NodeId::new(3)), // joiner -> restarter
            Edge::new(EdgeId::new(4), NodeId::new(3), NodeId::new(1)), // restarter -> joiner (restart)
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    graph.edges[4].restart = true;
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(3)])];
    graph.nodes[3].groups = vec![Group::first(vec![EdgeId::new(4)])];
    graph
}

fn fresh_state() -> Result<State, String> {
    check(restart_quorum_graph())
        .map(start)
        .map_err(|issues| format!("checker rejected restart quorum graph: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn start_entry(state: State, entry: NodeId, execution: u32) -> (State, Out) {
    apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(entry),
            execution,
            max_executions: 2,
        },
    )
}

fn admit(state: State, firing: Option<FiringId>, attempt: u32) -> (State, Out) {
    apply_event(
        state,
        Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        },
    )
}

fn run(state: State, firing: FiringId, attempt: u32, outcome: Value) -> (State, Out) {
    let (state, _) = apply_event(
        state,
        Event::StepStarted { firing, attempt },
    );
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt,
            outcome: Outcome::new(Status::Success, outcome),
        },
    )
}

fn route(state: State, firing: FiringId, attempt: u32, choices: Vec<Choice>) -> (State, Out) {
    apply_event(state, Event::Routed { firing, attempt, choices })
}

fn choice(group: u32, edge: EdgeId) -> Choice {
    Choice {
        group,
        edge: Some(edge),
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn start_command<'a>(out: &'a Out) -> Option<&'a Command> {
    out.commands.iter().find(|command| matches!(command, Command::Start { .. }))
}

fn assert_start(out: &Out, firing: FiringId, node: NodeId, generation: u32, inputs: usize) {
    let start = start_command(out).unwrap_or_else(|| {
        panic!("expected Start for firing {firing:?} node {node:?}, got {:?}", out.commands)
    });
    match start {
        Command::Start { firing: id, node: n, generation: g, inputs: ins, .. } => {
            assert_eq!(*id, firing);
            assert_eq!(*n, node);
            assert_eq!(*g, generation);
            assert_eq!(ins.len(), inputs);
        }
        _ => unreachable!(),
    }
}

/// Drive the first execution until the joiner fires once (generation 0,
/// two Quorum inputs) and the restarter routes via the restart edge.
/// Returns the state and the `Out` of the restart routing.
fn first_execution_to_restart() -> Result<(State, Out), String> {
    let state = fresh_state()?;
    let (state, out) = start_entry(state, NodeId::new(0), 0);
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);
    let (state, _) = admit(state, None, 0);
    let (state, out) = admit(state, Some(FiringId::new(1)), 1);
    assert_start(&out, FiringId::new(1), NodeId::new(0), 0, 1);
    let (state, _) = run(state, FiringId::new(1), 1, json!({"root": true}));
    let (state, out) = route(state, FiringId::new(1), 1, vec![choice(0, EdgeId::new(0)), choice(1, EdgeId::new(1))]);
    // Joiner has one token only: no Admit for the joiner yet.
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))));
    let (state, out) = admit(state, Some(FiringId::new(2)), 1);
    assert_start(&out, FiringId::new(2), NodeId::new(2), 0, 1);
    let (state, _) = run(state, FiringId::new(2), 1, json!({"other": true}));
    let (state, out) = route(state, FiringId::new(2), 1, vec![choice(0, EdgeId::new(2))]);
    // Second token arrives: joiner Admit appears.
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt } if *id == FiringId::new(3) && *attempt == 1)));
    let (state, out) = admit(state, Some(FiringId::new(3)), 1);
    assert_start(&out, FiringId::new(3), NodeId::new(1), 0, 2);
    let (state, _) = run(state, FiringId::new(3), 1, json!({"joiner": true}));
    let (state, _) = route(state, FiringId::new(3), 1, vec![choice(0, EdgeId::new(3))]);
    let (state, out) = admit(state, Some(FiringId::new(4)), 1);
    assert_start(&out, FiringId::new(4), NodeId::new(3), 0, 1);
    let (state, _) = run(state, FiringId::new(4), 1, json!({"restarter": true}));
    let (state, out) = route(state, FiringId::new(4), 1, vec![choice(0, EdgeId::new(4))]);
    Ok((state, out))
}

/// Drive a fresh re-entry at the joiner (node 1), execution 1.
fn reentry_at_joiner() -> Result<(State, Out), String> {
    let state = fresh_state()?;
    let (state, out) = start_entry(state, NodeId::new(1), 1);
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);
    let (state, _) = admit(state, None, 0);
    let (state, out) = admit(state, Some(FiringId::new(1)), 1);
    Ok((state, out))
}

#[test]
fn restart_after_joiner_fired_skips_join() -> Result<(), String> {
    let (_state, out) = first_execution_to_restart()?;
    // The restart routing finishes the run with a restart at the joiner.
    assert!(out.commands.iter().any(|command| matches!(command, Command::Finish { restart: Some(node), .. } if *node == NodeId::new(1))));

    // Re-entry: the joiner fires with a single forced entry input,
    // skipping its Quorum(2) join (no second token).
    let (_state, out) = reentry_at_joiner()?;
    let start = start_command(&out).expect("joiner Start missing on re-entry");
    match start {
        Command::Start { firing, node, generation, inputs, .. } => {
            assert_eq!(*firing, FiringId::new(1));
            assert_eq!(*node, NodeId::new(1));
            assert_eq!(*generation, 0);
            assert_eq!(inputs.len(), 1, "joiner must fire with one forced input, not two Quorum inputs");
            assert_eq!(inputs[0].from, FiringId::new(0), "joiner input must be the forced entry seed");
            assert_eq!(inputs[0].generation, 0);
        }
        _ => panic!("expected Start, got {:?}", start),
    }
    Ok(())
}

#[test]
fn generation_resets_to_zero_on_restart() -> Result<(), String> {
    // First execution: joiner fires at generation 0.
    let (_state, out) = first_execution_to_restart()?;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Finish { restart: Some(node), .. } if *node == NodeId::new(1))));

    // Re-entry: generation resets to 0 (not 1).
    let (_state, out) = reentry_at_joiner()?;
    let start = start_command(&out).expect("joiner Start missing on re-entry");
    match start {
        Command::Start { firing, node, generation, inputs, .. } => {
            assert_eq!(*firing, FiringId::new(1));
            assert_eq!(*node, NodeId::new(1));
            assert_eq!(*generation, 0, "generation must reset to 0 on restart, not increment");
            assert_ne!(*generation, 1);
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].generation, 0);
        }
        _ => panic!("expected Start, got {:?}", start),
    }
    Ok(())
}

#[test]
fn joiner_waits_for_quorum_without_restart() -> Result<(), String> {
    // Control: without a restart, the joiner does NOT fire on one token.
    let state = fresh_state()?;
    let (state, _) = start_entry(state, NodeId::new(0), 0);
    let (state, _) = admit(state, None, 0);
    let (state, _) = admit(state, Some(FiringId::new(1)), 1);
    let (state, _) = run(state, FiringId::new(1), 1, json!({"root": true}));
    let (state, out) = route(state, FiringId::new(1), 1, vec![choice(0, EdgeId::new(0)), choice(1, EdgeId::new(1))]);
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))));
    let (state, _) = admit(state, Some(FiringId::new(2)), 1);
    let (state, _) = run(state, FiringId::new(2), 1, json!({"other": true}));
    let (state, out) = route(state, FiringId::new(2), 1, vec![choice(0, EdgeId::new(2))]);
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt } if *id == FiringId::new(3) && *attempt == 1)));
    let (_state, out) = admit(state, Some(FiringId::new(3)), 1);
    assert_start(&out, FiringId::new(3), NodeId::new(1), 0, 2);
    Ok(())
}
