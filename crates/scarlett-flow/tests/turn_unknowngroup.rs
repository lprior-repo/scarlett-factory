use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Value, json};
use std::rc::Rc;

fn graph(nodes: Vec<Node>, edges: Vec<Edge>, entries: Vec<NodeId>) -> Result<CheckedGraph, String> {
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges,
        scopes: vec![Scope::default()],
        entries,
        finish: None,
    })
    .map_err(|_| "graph check failed".to_owned())
}

fn started(state: State, max: u32) -> (State, Out) {
    apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"turn"})),
            entry: None,
            execution: 0,
            max_executions: max,
        },
        Out::default(),
    )
}

fn admit_run(state: State) -> (State, Out) {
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

fn start_firing(state: State, id: FiringId) -> (State, Out) {
    apply(
        state,
        Event::Admitted {
            firing: Some(id),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
}

fn step_started(state: State, id: FiringId) -> (State, Out) {
    apply(
        state,
        Event::StepStarted {
            firing: id,
            attempt: 1,
        },
        Out::default(),
    )
}

fn entry_graph(names: &[&str]) -> Result<CheckedGraph, String> {
    graph(
        names.iter().map(|name| Node::new(*name)).collect(),
        Vec::new(),
        (0..names.len()).map(|id| NodeId::new(id as u32)).collect(),
    )
}

#[test]
fn unknown_cancel_group_leaves_running_siblings_untouched() -> Result<(), String> {
    let (state, _) = started(start(entry_graph(&["left", "right"])?), 4);
    let (state, _) = admit_run(state);
    let (state, left) = start_firing(state, FiringId::new(1));
    let (state, right) = start_firing(state, FiringId::new(2));
    let (state, _) = step_started(state, FiringId::new(1));
    let (state, _) = step_started(state, FiringId::new(2));
    assert_eq!(
        left.commands,
        vec![
            Command::Acquire(ScopeId::new(0)),
            Command::Start {
                firing: FiringId::new(1),
                node: NodeId::new(0),
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(0),
                inputs: vec![Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(Value::Null),
                }],
                config: Rc::new(Value::Object(serde_json::Map::new())),
            }
        ]
    );
    assert_eq!(right.commands.len(), 1);
    let (_, cancelled) = apply(
        state,
        Event::Cancel(Target::Group("missing".to_owned())),
        Out::default(),
    );
    assert!(cancelled.commands.is_empty());
    assert!(
        cancelled
            .records
            .contains(&Record::Host(Event::Cancel(Target::Group(
                "missing".to_owned()
            ))))
    );
    Ok(())
}

#[test]
fn unknown_kill_group_leaves_running_siblings_untouched() -> Result<(), String> {
    let (state, _) = started(start(entry_graph(&["left", "right"])?), 4);
    let (state, _) = admit_run(state);
    let (state, _) = start_firing(state, FiringId::new(1));
    let (state, _) = start_firing(state, FiringId::new(2));
    let (state, _) = step_started(state, FiringId::new(1));
    let (state, _) = step_started(state, FiringId::new(2));
    let (state, killed) = apply(
        state,
        Event::Kill(Target::Group("missing".to_owned())),
        Out::default(),
    );
    assert!(killed.commands.is_empty());
    assert!(
        killed
            .records
            .contains(&Record::Host(Event::Kill(Target::Group(
                "missing".to_owned(),
            ))))
    );
    let (state, left_finished) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"side":"left"})),
        },
        Out::default(),
    );
    assert!(left_finished.commands.iter().any(|command| {
        matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(1))
    }));
    let (state, left_routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(left_routed.commands.is_empty());
    let (state, right_finished) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"side":"right"})),
        },
        Out::default(),
    );
    assert!(right_finished.commands.iter().any(|command| {
        matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(2))
    }));
    let (_, right_routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(right_routed.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Success,
                ..
            }
        )
    }));
    Ok(())
}

#[test]
fn known_group_cancels_member_and_cleanup_can_run() -> Result<(), String> {
    let mut worker = Node::new("worker");
    worker.cancel_group = Some("workers".to_owned());
    let mut sibling = Node::new("sibling");
    sibling.cancel_group = Some("other".to_owned());
    let mut cleanup = Node::new("cleanup");
    cleanup.run_on_cancel = true;
    cleanup.cancel_group = Some("cleanup".to_owned());
    let edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2));
    worker.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let checked = graph(
        vec![worker, sibling, cleanup],
        vec![edge],
        vec![NodeId::new(0), NodeId::new(1)],
    )?;
    let (state, _) = started(start(checked), 4);
    let (state, _) = admit_run(state);
    let (state, _) = start_firing(state, FiringId::new(1));
    let (state, _) = start_firing(state, FiringId::new(2));
    let (state, _) = step_started(state, FiringId::new(1));
    let (state, _) = step_started(state, FiringId::new(2));
    let (state, cancelled) = apply(
        state,
        Event::Cancel(Target::Group("workers".to_owned())),
        Out::default(),
    );
    assert_eq!(
        cancelled.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Cancel
        }]
    );
    let (state, cleanup_out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, Value::Null),
        },
        Out::default(),
    );
    assert!(cleanup_out.commands.iter().any(|command| {
        matches!(command, Command::Resolve { firing, .. } if *firing == FiringId::new(1))
    }));
    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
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
    assert!(routed.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(firing), .. } if *firing == FiringId::new(3))
    }));
    assert!(routed.records.iter().any(|record| {
        matches!(record, Record::Emitted { to, token } if *to == NodeId::new(2) && *token.payload == Value::Null)
    }));
    let _ = state;
    Ok(())
}
