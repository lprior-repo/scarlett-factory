use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, ErrorKind, Event, Out, Record, RunStatus, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope};
use scarlett_flow::ids::{FiringId, ScopeId};
use serde_json::json;
use std::rc::Rc;

fn restart_graph() -> Graph {
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("entry"), Node::new("work")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(0)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    graph.edges[1].restart = true;
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(1)])];
    graph
}

fn step(state: scarlett_flow::engine::State, event: Event) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn max_execution_boundary_blocks_restart_without_next_execution() -> Result<(), String> {
    let checked = check(restart_graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let state = start(checked);
    let (state, out) = step(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"boundary"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Started {
            context: Rc::new(json!({"request":"boundary"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );
    let (state, out) = step(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(matches!(
        out.records.first(),
        Some(Record::Host(Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit
        }))
    ));
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(1))));

    let (state, out) = step(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, attempt: 1, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))));

    let (state, out) = step(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    assert_eq!(
        out.records.first(),
        Some(&Record::Host(Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1
        }))
    );

    let (state, out) = step(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!({"done":true})),
        },
    );
    assert_eq!(
        out.records.first(),
        Some(&Record::Host(Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!({"done":true})),
        }))
    );

    let (state, out) = step(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert_eq!(
        out.records.first(),
        Some(&Record::Host(Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(2))));
    let (state, _) = step(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = step(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, out) = step(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(Status::Success, json!({"done":true})),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: actual, attempt: 1, .. } if *actual == FiringId::new(2))));
    let (state, out) = step(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(1)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::RestartLimit)))
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Start { .. }))
    );
    let finish = out.commands.iter().position(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Failed,
                restart: None,
                ..
            }
        )
    });
    let release = out.commands.iter().position(
        |command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0)),
    );
    assert!(matches!((release, finish), (Some(release), Some(finish)) if release < finish));
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}
