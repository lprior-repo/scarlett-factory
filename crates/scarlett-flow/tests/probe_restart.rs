use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn restart_quorum_graph() -> Graph {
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
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(1)),
            Edge::new(EdgeId::new(3), NodeId::new(1), NodeId::new(3)),
            Edge::new(EdgeId::new(4), NodeId::new(3), NodeId::new(1)),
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

#[test]
fn probe_restart_quorum_reentry() -> Result<(), String> {
    let state = fresh_state()?;
    let (state, out) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(0)),
            execution: 0,
            max_executions: 2,
        },
    );
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);

    let (state, out) = admit(state, None, 0);
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(0) && token.generation == 0 && token.from == FiringId::new(0))));

    let (state, out) = admit(state, Some(FiringId::new(1)), 1);
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(_), Command::Start { firing: id, node, generation, .. }]
            if *id == FiringId::new(1) && *node == NodeId::new(0) && *generation == 0
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(1), attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(1))));

    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                Choice { group: 0, edge: Some(EdgeId::new(0)), draw: None, reason: None, blocked: false },
                Choice { group: 1, edge: Some(EdgeId::new(1)), draw: None, reason: None, blocked: false },
            ],
        },
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.generation == 0)));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(2) && token.generation == 0)));
    println!("After root routing, commands: {:?}", out.commands);

    let (state, out) = admit(state, Some(FiringId::new(2)), 1);
    println!("Admit other out: {:?}", out.commands);
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(2), attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"other": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(2))));

    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice { group: 0, edge: Some(EdgeId::new(2)), draw: None, reason: None, blocked: false }],
        },
    );
    println!("After other routing, commands: {:?}", out.commands);
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.generation == 0)));

    let (state, out) = admit(state, Some(FiringId::new(3)), 1);
    println!("Admit joiner out: {:?}", out.commands);
    assert!(matches!(
        out.commands.iter().find(|c| matches!(c, Command::Start { .. })),
        Some(Command::Start { firing: id, node, generation, .. })
            if *id == FiringId::new(3) && *node == NodeId::new(1) && *generation == 0
    ));

    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(3), attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"joiner": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(3))));

    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: vec![Choice { group: 0, edge: Some(EdgeId::new(3)), draw: None, reason: None, blocked: false }],
        },
    );
    println!("After joiner routing, commands: {:?}", out.commands);

    let (state, out) = admit(state, Some(FiringId::new(4)), 1);
    println!("Admit restarter out: {:?}", out.commands);
    assert!(matches!(
        out.commands.iter().find(|c| matches!(c, Command::Start { .. })),
        Some(Command::Start { firing: id, node, generation, .. })
            if *id == FiringId::new(4) && *node == NodeId::new(3) && *generation == 0
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(4), attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(4),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"restarter": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(4))));

    let (_state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(4),
            attempt: 1,
            choices: vec![Choice { group: 0, edge: Some(EdgeId::new(4)), draw: None, reason: None, blocked: false }],
        },
    );
    println!("After restart routing, commands: {:?}", out.commands);
    println!("After restart routing, records: {:?}", out.records);

    let fresh = fresh_state()?;
    let (state, out) = apply_event(
        fresh,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(1)),
            execution: 1,
            max_executions: 2,
        },
    );
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);

    let (state, out) = admit(state, None, 0);
    println!("Re-entry admit run out: {:?}", out.records);
    println!("Re-entry admit run commands: {:?}", out.commands);
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.generation == 0 && token.from == FiringId::new(0))), "re-entry should emit generation 0 token for joiner");
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(_), attempt: 1 })), "re-entry should admit joiner without waiting for quorum");

    let (state, out) = admit(state, Some(FiringId::new(1)), 1);
    println!("Re-entry admit joiner out: {:?}", out.commands);
    assert!(matches!(
        out.commands.iter().find(|c| matches!(c, Command::Start { .. })),
        Some(Command::Start { firing: id, node, generation, inputs, .. })
            if *id == FiringId::new(1) && *node == NodeId::new(1) && *generation == 0 && inputs.len() == 1
    ), "re-entry joiner should start with generation 0 and single forced input, got {:?}", out.commands);

    Ok(())
}
