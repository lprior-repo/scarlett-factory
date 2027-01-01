use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, Event, Out, Outcome, Record, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::{Value, json};
use std::rc::Rc;

fn node(name: &str) -> Node {
    Node::new(name)
}

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

fn checked(graph: Graph) -> Result<scarlett_flow::CheckedGraph, String> {
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn start_step(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    _input: Value,
) -> scarlett_flow::engine::State {
    let (state, started) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    assert!(started.commands.is_empty());
    assert!(
        started
            .records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    state
}

fn finish(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    output: Value,
) -> (scarlett_flow::engine::State, Out) {
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, output),
        },
    )
}

#[test]
fn fanout_copies_each_item_and_join_waits_for_all_three() -> Result<(), String> {
    let mut source = node("source");
    source.config = Rc::new(json!({"item": "${{ item }}", "index": "${{ index }}"}));
    source.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: None,
        max_parallel: 3,
        fail_fast: false,
    });
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut join = node("join");
    join.join = Join::All;
    join.config = Rc::new(json!({"seen": "${{ inputs }}"}));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, join],
        edges: vec![edge(0, 0, 1)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    let checked = checked(graph)?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["red", "green", "blue"]}})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    ));
    let (mut state, expanded) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(expanded.records.iter().any(|record| matches!(record, Record::Expanded { node, items, .. } if *node == NodeId::new(0) && **items == json!(["red", "green", "blue"]))));
    let firings: Vec<FiringId> = expanded
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .collect();
    assert_eq!(firings.len(), 3);
    for (position, item) in ["red", "green", "blue"].into_iter().enumerate() {
        let firing = firings[position];
        let (admitted, out) = apply_event(
            state,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        let expected = json!({"item": item, "index": position});
        let has_start = out.commands.iter().any(|command| matches!(command, Command::Start { firing: actual, inputs, config, .. } if *actual == firing && inputs.iter().any(|token| token.payload.is_null()) && **config == expected));
        assert!(has_start);
        if position == 0 {
            assert!(matches!(
                out.commands.as_slice(),
                [Command::Acquire(_), Command::Start { .. }]
            ));
        } else {
            assert!(matches!(out.commands.as_slice(), [Command::Start { .. }]));
        }
        let running = start_step(admitted, firing, expected.to_owned());
        let (resolved, finished_out) = finish(running, firing, expected);
        assert!(
            finished_out
                .records
                .iter()
                .all(|record| !matches!(record, Record::Emitted { .. }))
        );
        let exit = finished_out
            .commands
            .iter()
            .find_map(|command| match command {
                Command::Resolve {
                    firing: actual,
                    groups,
                    ..
                } if *actual == firing => groups
                    .iter()
                    .flat_map(|group| group.candidates.iter())
                    .next()
                    .map(|candidate| candidate.edge),
                _ => None,
            })
            .ok_or_else(|| format!("missing resolve candidate for {firing:?}"))?;
        let (next_state, routed_out) = apply_event(
            resolved,
            Event::Routed {
                firing,
                attempt: 1,
                choices: vec![scarlett_flow::engine::Choice {
                    group: 0,
                    edge: Some(exit),
                    draw: None,
                    reason: None,
                    blocked: false,
                }],
            },
        );
        assert_eq!(
            routed_out
                .records
                .iter()
                .filter(
                    |record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(1))
                )
                .count(),
            1
        );
        let join_admits = routed_out.commands.iter().filter(|command| {
            matches!(
                command,
                Command::Admit {
                    firing: Some(_),
                    ..
                }
            )
        });
        assert_eq!(join_admits.count(), usize::from(position == 2));
        state = next_state;
    }
    Ok(())
}


#[test]
fn fanout_accepts_a_single_item_at_the_lower_boundary() -> Result<(), String> {
    let mut source = node("source");
    source.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: None,
        max_parallel: 1,
        fail_fast: false,
    });
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let join = node("join");
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, join],
        edges: vec![edge(0, 0, 1)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    let checked = checked(graph)?;
    let (state, out) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["only"]}})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
    );
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Admit {
            firing: None,
            attempt: 0
        }]
    ));
    let (_, expanded) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(expanded.records.iter().any(|record| matches!(record, Record::Expanded { node, items, .. } if *node == NodeId::new(0) && **items == json!(["only"]))));
    assert!(matches!(
        expanded.commands.as_slice(),
        [Command::Admit {
            firing: Some(_),
            attempt: 1
        }]
    ));
    Ok(())
}
