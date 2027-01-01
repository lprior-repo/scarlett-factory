use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Choice, Command, Event, Out, Outcome, RunStatus, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut entry = Node::new("entry");
    entry.join = Join::Any;
    entry.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut round = Node::new("round");
    round.join = Join::Any;
    round.max_firings = 140;
    round.groups = vec![Group::first(vec![EdgeId::new(1), EdgeId::new(2)])];
    let mut finish = Node::new("finish");
    finish.join = Join::Any;
    let edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        {
            let mut edge = Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(1));
            edge.when = Some("generation < 129".to_owned());
            edge.back = true;
            edge
        },
        Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(2)),
    ];
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![entry, round, finish],
        edges,
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

fn one_admission(out: &Out) -> Result<FiringId, String> {
    let ids: Vec<_> = out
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
    let [id] = ids.as_slice() else {
        return Err(format!("expected one admission: {:?}", out.commands));
    };
    Ok(*id)
}

fn start_node(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    node: NodeId,
) -> Result<(scarlett_flow::engine::State, u32), String> {
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let generation = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start {
                firing: id,
                node: actual,
                generation,
                ..
            } if *id == firing && *actual == node => Some(*generation),
            _ => None,
        })
        .ok_or_else(|| format!("missing start: {:?}", out.commands))?;
    Ok((state, generation))
}

fn finish_node(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    payload: serde_json::Value,
) -> scarlett_flow::engine::State {
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, payload),
        },
    )
    .0
}

#[test]
fn any_join_fires_once_per_generation_across_word_boundaries() -> Result<(), String> {
    let (mut state, out) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request":"generation-words"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    ));
    let (next, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    let root = one_admission(&out)?;
    let (next, generation) = start_node(state, root, NodeId::new(0))?;
    assert_eq!(generation, 0);
    state = finish_node(next, root, json!({"entry":true}));
    let (next, out) = apply_event(
        state,
        Event::Routed {
            firing: root,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    state = next;
    let mut round = one_admission(&out)?;
    let mut generations = Vec::with_capacity(130);
    for expected in 0_u32..130 {
        let (next, actual) = start_node(state, round, NodeId::new(1))?;
        assert_eq!(actual, expected);
        generations.push(actual);
        state = finish_node(next, round, json!({"generation":expected}));
        let last = expected == 129;
        let (next, out) = apply_event(
            state,
            Event::Routed {
                firing: round,
                attempt: 1,
                choices: vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(if last { 2 } else { 1 })),
                    draw: None,
                    reason: None,
                    blocked: false,
                }],
            },
        );
        state = next;
        round = one_admission(&out)?;
        if last {
            let (next, finish_generation) = start_node(state, round, NodeId::new(2))?;
            assert_eq!(finish_generation, 129);
            state = finish_node(next, round, json!({"done":true}));
            let (next, out) = apply_event(
                state,
                Event::Routed {
                    firing: round,
                    attempt: 1,
                    choices: Vec::new(),
                },
            );
            state = next;
            assert!(out.commands.iter().any(|command| matches!(
                command,
                Command::Finish {
                    status: RunStatus::Success,
                    ..
                }
            )));
            assert!(
                !out.commands
                    .iter()
                    .any(|command| matches!(command, Command::Admit { .. }))
            );
        }
    }
    assert_eq!(generations.len(), 130);
    for boundary in [63, 64, 127, 128] {
        assert_eq!(
            generations
                .iter()
                .filter(|generation| **generation == boundary)
                .count(),
            1
        );
    }
    assert_eq!(state.status(), RunStatus::Success);
    assert!(state.finished());
    Ok(())
}

#[test]
fn started_with_empty_context_requests_root_admission() -> Result<(), String> {
    let (_, out) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    ));
    Ok(())
}
