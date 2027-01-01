use scarlett_flow::{check, engine::*, engine::Record, graph::*, ids::FiringId};
use serde_json::{Value, json};
use std::rc::Rc;

fn restart_graph() -> Graph {
    let mut first = Node::new("first");
    first.join = Join::Any;
    let mut second = Node::new("second");
    second.join = Join::Any;
    second.condition = Some("generation == 0".to_owned());
    let mut restart = Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(0));
    restart.restart = true;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("root"), first, second],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            restart,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph
}

fn state() -> Result<State, String> {
    check(restart_graph())
        .map(start)
        .map_err(|issues| format!("checker rejected restart graph: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn restart_quorum_graph() -> Graph {
    // Node 0: root (entry), Join::Any
    // Node 1: joiner, Join::Quorum(2) with two non-restart incoming edges (0, 2)
    // Node 2: other, Join::Any, one group with a normal arm (edge 2) and a
    // restart arm (edge 3) to the joiner
    let mut root = Node::new("root");
    root.join = Join::Any;
    let mut joiner = Node::new("joiner");
    joiner.join = Join::Quorum(2);
    let mut other = Node::new("other");
    other.join = Join::Any;
    let mut other_edge = Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(1));
    other_edge.when = Some("generation == 0".to_owned());
    let mut restart = Edge::new(EdgeId::new(3), NodeId::new(2), NodeId::new(1));
    restart.restart = true;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![root, joiner, other],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)), // root -> joiner
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)), // root -> other
            other_edge, // other -> joiner
            restart, // other -> joiner (restart)
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    };
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[2].groups = vec![Group::first(vec![EdgeId::new(2), EdgeId::new(3)])];
    graph
}

fn quorum_state() -> Result<State, String> {
    check(restart_quorum_graph())
        .map(start)
        .map_err(|issues| format!("checker rejected restart quorum graph: {issues:?}"))
}

fn quorum_admit(state: State, firing: Option<FiringId>, attempt: u32) -> (State, Out) {
    apply_event(
        state,
        Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        },
    )
}

fn quorum_finish(state: State, firing: FiringId, attempt: u32, outcome: Value) -> (State, Out) {
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt,
            outcome: Outcome::new(Status::Success, outcome),
        },
    )
}

fn quorum_route(state: State, firing: FiringId, attempt: u32, choices: Vec<Choice>) -> (State, Out) {
    apply_event(
        state,
        Event::Routed {
            firing,
            attempt,
            choices,
        },
    )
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

#[test]
fn restart_after_join_quorum_miss_fires() -> Result<(), String> {
    // First execution: root routes to joiner (edge 0) and other (edge 1).
    // The joiner holds one token and waits for its Quorum(2); the other
    // arm (edge 2) never arrives because `other` takes the restart arm
    // (edge 3) instead. That is a join-quorum miss.
    let state = quorum_state()?;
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

    let (state, out) = quorum_admit(state, None, 0);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(0) && token.from == FiringId::new(0) && token.generation == 0
    )));

    let (state, out) = quorum_admit(state, Some(FiringId::new(1)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, .. })
            if *id == FiringId::new(1) && *node == NodeId::new(0) && *generation == 0
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(1), attempt: 1 });
    let (state, out) = quorum_finish(state, FiringId::new(1), 1, json!({"root": true}));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(1))));

    let (state, out) = quorum_route(state, FiringId::new(1), 1, vec![choice(0, EdgeId::new(0)), choice(1, EdgeId::new(1))]);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(1) && token.generation == 0 && token.edge == EdgeId::new(0)
    )));
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(2) && token.generation == 0 && token.edge == EdgeId::new(1)
    )));
    // Quorum(2) is not met: no Admit for the joiner yet (other fires).
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), .. } if *id == FiringId::new(1)
    )));

    // `other` fires, then takes the restart arm only: the joiner never
    // receives its second (edge 2) token.
    let (state, out) = quorum_admit(state, Some(FiringId::new(2)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, .. })
            if *id == FiringId::new(2) && *node == NodeId::new(2) && *generation == 0
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(2), attempt: 1 });
    let (state, out) = quorum_finish(state, FiringId::new(2), 1, json!({"other": true}));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(2))));

    let (_, out) = quorum_route(state, FiringId::new(2), 1, vec![choice(0, EdgeId::new(3))]);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish { restart: Some(node), .. } if *node == NodeId::new(1)
    )));
    // No Admit for the joiner in the first execution (restart emits Finish).
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3)
    )));

    // Re-entry: the host starts a fresh execution at the restart target.
    // The joiner must fire without re-accumulating its Quorum(2) tokens.
    let state = quorum_state()?;
    let (state, out) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(1)),
            execution: 1,
            max_executions: 2,
        },
    );
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);
    let (state, out) = quorum_admit(state, None, 0);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == FiringId::new(0) && token.generation == 0
    )));
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(_), attempt: 1 }
    )));
    let (_, out) = quorum_admit(state, Some(FiringId::new(1)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, inputs, .. })
            if *id == FiringId::new(1) && *node == NodeId::new(1) && *generation == 0
                && inputs.len() == 1
                && inputs[0].from == FiringId::new(0)
                && inputs[0].generation == 0
    ), "restart target must start with generation 0 and a single forced input, got {:?}", out.commands);
    Ok(())
}

#[test]
fn restart_reentry_resets_generation_to_zero() -> Result<(), String> {
    // The joiner fires normally in the first execution (both tokens
    // arrive), then a restart edge points back at it. On re-entry the
    // generation must reset to 0 rather than increment.
    let state = quorum_state()?;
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
    let (state, out) = quorum_admit(state, None, 0);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(0) && token.from == FiringId::new(0) && token.generation == 0
    )));
    let (state, out) = quorum_admit(state, Some(FiringId::new(1)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, .. })
            if *id == FiringId::new(1) && *node == NodeId::new(0) && *generation == 0
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(1), attempt: 1 });
    let (state, out) = quorum_finish(state, FiringId::new(1), 1, json!({"root": true}));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(1))));
    let (state, out) = quorum_route(state, FiringId::new(1), 1, vec![choice(0, EdgeId::new(0)), choice(1, EdgeId::new(1))]);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(1) && token.generation == 0
    )));
    // Admit `other`, then route it normally (edge 2) so the joiner
    // receives its second token and fires.
    let (state, out) = quorum_admit(state, Some(FiringId::new(2)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, .. })
            if *id == FiringId::new(2) && *node == NodeId::new(2) && *generation == 0
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(2), attempt: 1 });
    let (state, out) = quorum_finish(state, FiringId::new(2), 1, json!({"other": true}));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(2))));
    let (state, out) = quorum_route(state, FiringId::new(2), 1, vec![choice(0, EdgeId::new(2))]);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(3)
    )));
    let (state, out) = quorum_admit(state, Some(FiringId::new(3)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, inputs, .. })
            if *id == FiringId::new(3) && *node == NodeId::new(1) && *generation == 0 && inputs.len() == 2
    ));
    let (state, _) = apply_event(state, Event::StepStarted { firing: FiringId::new(3), attempt: 1 });
    let (state, out) = quorum_finish(state, FiringId::new(3), 1, json!({"joiner": true}));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, .. } if *id == FiringId::new(3))));
    // The joiner has no outgoing group, so the run finishes without a
    // restart. A fresh re-entry at the joiner must still reset the
    // generation to 0 (not 1).
    let (_, out) = quorum_admit(state, Some(FiringId::new(3)), 1);
    let _ = out;
    let state = quorum_state()?;
    let (state, out) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(1)),
            execution: 1,
            max_executions: 2,
        },
    );
    assert_eq!(out.commands, vec![Command::Admit { firing: None, attempt: 0 }]);
    let (state, out) = quorum_admit(state, None, 0);
    assert!(out.records.iter().any(|record| matches!(
        record,
        Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == FiringId::new(0) && token.generation == 0
    )));
    let (_, out) = quorum_admit(state, Some(FiringId::new(1)), 1);
    assert!(matches!(
        start_command(&out),
        Some(Command::Start { firing: id, node, generation, inputs, .. })
            if *id == FiringId::new(1) && *node == NodeId::new(1) && *generation == 0
                && inputs.len() == 1
                && inputs[0].generation == 0
    ), "re-entry generation must reset to 0, got {:?}", out.commands);
    Ok(())
}


fn restart_cancel_scenario() -> Result<State, String> {
    let state = state()?;
    let (state, out) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"run": 7})),
            entry: None,
            execution: 0,
            max_executions: 2,
        },
    );
    assert!(matches!(
        out.records.first(),
        Some(Record::Host(Event::Started { .. }))
    ));
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.records.first(),
        Some(Record::Host(Event::Admitted { firing: None, .. }))
    ));
    assert_eq!(out.commands.len(), 1);
    assert!(matches!(
        out.commands.first(),
        Some(Command::Admit { firing: Some(id), attempt: 1 }) if id.get() == 1
    ));
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(0) && token.from == FiringId::new(0) && token.generation == 0 && token.edge == EdgeId::new(u32::MAX) && *token.payload == json!(null))));

    let firing = FiringId::new(1);
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Acquire(scope), Command::Start { firing: id, node, .. }]
            if *scope == ScopeId::new(0) && *id == firing && *node == NodeId::new(0)
    ));

    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: id, groups, restart_allowed: true, .. } if *id == firing && groups.len() == 2)));

    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && *token.payload == json!({"root": true}))));
    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(2))));

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert_eq!(out.commands.len(), 1);
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Start { firing, node, generation, inputs, .. }]
            if *firing == FiringId::new(2) &&
            *node == NodeId::new(1) && *generation == 0 && inputs[0].edge == EdgeId::new(0)
    ));
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(3)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(3) && *node == NodeId::new(2))));
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(3),
            attempt: 1,
        },
    );

    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == FiringId::new(3))));
    assert!(!out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Finish { .. })));
    Ok(state)
}

#[test]
fn restart_at_allowed_edge_cancels_running_sibling_in_order() -> Result<(), String> {
    let state = restart_cancel_scenario()?;
    let (_, finished) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!({"why": "restart"})),
        },
    );
    assert!(finished.records.iter().any(|record| matches!(record, Record::Host(Event::Finished { firing, .. }) if *firing == FiringId::new(3))));
    assert!(finished.commands.iter().any(|command| matches!(command, Command::Finish { restart: Some(node), .. } if *node == NodeId::new(0))));
    let state = restart_cancel_scenario()?;
    let (_, late) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"late": true})),
        },
    );
    assert!(!late.commands.iter().any(
        |command| matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(3))
    ));
    assert!(!late.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(3))
    ));
    assert!(late.commands.iter().any(|command| matches!(command, Command::Finish { restart: Some(node), .. } if *node == NodeId::new(0))));
    Ok(())
}

#[test]
fn cancellation_then_forced_entry_starts_generation_zero() -> Result<(), String> {
    let state = state()?;
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(1)),
            execution: 1,
            max_executions: 2,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(out.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && token.from == FiringId::new(0) && token.generation == 0)));
    let firing = FiringId::new(1);
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(
        matches!(out.commands.first(), Some(Command::Acquire(scope)) if *scope == ScopeId::new(0))
    );
    assert!(matches!(
        out.commands.get(1),
        Some(Command::Start { firing: id, node, generation, inputs, .. })
            if *id == firing && *node == NodeId::new(1) && *generation == 0 && inputs[0].from == FiringId::new(0) && inputs[0].edge == EdgeId::new(u32::MAX - 1)
    ));
    let (state, out) = apply_event(state, Event::Cancel(Target::Root));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Control { firing: id, control: Control::Cancel } if *id == firing)));
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!({"why": "root"})),
        },
    );
    assert!(!out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Finish { .. })));
    let (state, out) = apply_event(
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
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Cancelled,
            restart: None,
            ..
        }
    )));
    assert!(out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Release(_))));
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Start { .. } | Command::Resolve { .. } | Command::Admit { .. }
    )));
    Ok(())
}
