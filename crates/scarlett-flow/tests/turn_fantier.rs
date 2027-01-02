use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Candidate, Command, Event, Out, Outcome, Proposal, Record, Status, apply, start,
};
use scarlett_flow::graph::{
    Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Rule, Scope, Tier,
};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut fan = Node::new("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: None,
        max_parallel: 2,
        fail_fast: false,
    });
    fan.groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::First,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: false,
    }];
    let mut exit = Node::new("exit");
    exit.join = Join::Any;
    let mut false_guard = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    false_guard.when = Some("false".to_owned());
    let default = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![fan, exit],
        edges: vec![false_guard, default],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn admit_root(
    state: scarlett_flow::engine::State,
) -> Result<(scarlett_flow::engine::State, FiringId, FiringId), String> {
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firings: Vec<FiringId> = out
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
    let [root, sibling] = firings.as_slice() else {
        return Err(format!("root expansion missing copies: {:?}", out.commands));
    };
    let (root, sibling) = (*root, *sibling);
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(root),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: actual, node, .. } if *actual == root && *node != NodeId::new(0))) {
        return Err(format!("root start missing: {:?}", out.commands));
    }
    Ok((state, root, sibling))
}

fn finish_root(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> Result<(scarlett_flow::engine::State, Out), String> {
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"items": ["a", "b"]})),
        },
    );
    if !out.commands.iter().any(
        |command| matches!(command, Command::Resolve { firing: actual, .. } if *actual == firing),
    ) {
        return Err(format!("root resolve missing: {:?}", out.commands));
    }
    Ok((state, out))
}

fn clone_proposal(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    expected_edge: EdgeId,
) -> Result<scarlett_flow::engine::State, String> {
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: actual, node, .. } if *actual == firing && *node != NodeId::new(0))) {
        return Err(format!("clone start missing: {:?}", out.commands));
    }
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"copy": true})),
        },
    );
    let expected = vec![Proposal {
        group: 0,
        tier: Some(0),
        rule: Rule::First,
        candidates: vec![Candidate {
            edge: expected_edge,
            weight: 0,
            target: NodeId::new(1),
            rank: None,
            restart: false,
        }],
    }];
    if !out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: actual, groups, .. } if *actual == firing && *groups == expected)) {
        return Err(format!("clone resolve mismatch: {:?}", out.commands));
    }
    Ok(state)
}

#[test]
fn empty_fanout_emits_no_copy_admissions() -> Result<(), String> {
    let (state, started) = apply_event(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"params": {"items": []}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    if !started.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: None,
                attempt: 0
            }
        )
    }) {
        return Err(format!("run admission missing: {:?}", started.commands));
    }
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let admitted: Vec<scarlett_flow::ids::FiringId> = out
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
    if admitted != vec![scarlett_flow::ids::FiringId::new(1)] {
        return Err(format!("expected exactly the exit admission: {:?}", out.commands));
    }
    let (_, exit_out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(scarlett_flow::ids::FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let exit_node = exit_out.commands.iter().find_map(|command| match command {
        Command::Start { node, .. } => Some(*node),
        _ => None,
    });
    if exit_node != Some(NodeId::new(1)) {
        return Err(format!("admitted node is not the exit: {:?}", exit_out.commands));
    }
    Ok(())
}

#[test]
fn fan_clone_keeps_guarded_tier_group_and_maps_edges() -> Result<(), String> {
    let (state, started) = apply_event(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["a", "b"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    if !started.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: None,
                attempt: 0
            }
        )
    }) {
        return Err(format!("run admission missing: {:?}", started.commands));
    }
    let (state, root, sibling) = admit_root(state)?;
    let (state, _) = finish_root(state, root)?;
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: root,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(3)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    if !out.records.iter().any(|record| matches!(record, Record::Applied { firing, group: 0, edge: Some(edge) } if *firing == root && *edge == EdgeId::new(3))) {
        return Err(format!("root route missing: {:?}", out.records));
    }
    let successor_admissions: Vec<FiringId> = out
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
    if successor_admissions != vec![FiringId::new(3)] {
        return Err(format!(
            "fan expansion replayed after run admission: {:?}",
            out.commands
        ));
    }
    let state = clone_proposal(state, sibling, EdgeId::new(5))?;
    let _ = state;
    Ok(())
}
