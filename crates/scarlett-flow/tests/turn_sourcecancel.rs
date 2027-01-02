use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::{EdgeId, FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut a = Node::new("a");
    a.cancel_group = Some("a-group".to_owned());
    a.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut b = Node::new("b");
    b.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut joined = Node::new("joined");
    joined.join = Join::All;
    joined.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut sink = Node::new("sink");
    sink.run_on_cancel = true;
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![a, b, joined, sink],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(3)),
    }
}

fn begin() -> Result<State, String> {
    let checked = check(graph())
        .map_err(|issues| format!("source cancellation graph rejected: {issues:?}"))?;
    let (state, out) = apply(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"request": "source-cancel"})),
            entry: None,
            execution: 1,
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
    let entries: Vec<FiringId> = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(entries, vec![FiringId::new(1), FiringId::new(2)]);
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    Ok(state)
}

fn complete_and_route(
    state: State,
    firing: FiringId,
    edge: EdgeId,
    output: serde_json::Value,
) -> (State, Out) {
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
            outcome: Outcome::new(Status::Success, output),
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
                edge: Some(edge),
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
fn cancelled_source_marks_all_join_cancelled_routes_without_admission() -> Result<(), String> {
    let state = begin()?;
    let (state, _) =
        complete_and_route(state, FiringId::new(1), EdgeId::new(0), json!({"a": true}));
    let (state, cancelled) = apply(
        state,
        Event::Cancel(Target::Group("a-group".to_owned())),
        Out::default(),
    );
    assert!(cancelled.records.iter().any(|record| matches!(record, Record::Host(Event::Cancel(Target::Group(name))) if name == "a-group")));
    let (state, out) =
        complete_and_route(state, FiringId::new(2), EdgeId::new(1), json!({"b": true}));
    let joined = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { firing, .. } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "cancelled join did not resolve".to_owned())?;
    assert!(!out.commands.iter().any(
        |command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == joined)
    ));
    let result = state
        .result(NodeId::new(2))
        .ok_or_else(|| "cancelled join result missing".to_owned())?;
    assert_eq!(result.status, Status::Cancelled);
    assert_eq!(&*result.output, &json!(null));
    let (state, routed) = apply(
        state,
        Event::Routed {
            firing: joined,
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
    assert!(routed.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(3) && token.from == joined)));
    let sink = routed
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id), ..
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "cancelled join did not route to sink".to_owned())?;
    let state = admit(state, sink);
    let state = apply(
        state,
        Event::StepStarted {
            firing: sink,
            attempt: 1,
        },
        Out::default(),
    )
    .0;
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: sink,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sink": true})),
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, groups, .. } if *firing == sink && groups.is_empty())));
    let (state, _) = apply(
        state,
        Event::Routed {
            firing: sink,
            attempt: 1,
            choices: Vec::new(),
        },
        Out::default(),
    );
    assert!(state.finished());
    Ok(())
}

#[test]
fn uncancelled_all_join_reaches_admission() -> Result<(), String> {
    let state = begin()?;
    let (state, _) =
        complete_and_route(state, FiringId::new(1), EdgeId::new(0), json!({"a": true}));
    let (state, out) =
        complete_and_route(state, FiringId::new(2), EdgeId::new(1), json!({"b": true}));
    let joined = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id), ..
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "uncancelled join did not reach admission".to_owned())?;
    assert_eq!(joined, FiringId::new(3));
    let state = admit(state, joined);
    let (state, out) = complete_and_route(state, joined, EdgeId::new(2), json!({"joined": true}));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(4))));
    assert!(!state.finished());
    Ok(())
}
