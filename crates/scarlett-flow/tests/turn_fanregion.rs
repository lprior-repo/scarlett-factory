use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, Event, Out, Outcome, Record, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::{FiringId, ScopeId};
use serde_json::json;
use std::rc::Rc;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn node(name: &str) -> Node {
    Node::new(name)
}

fn owned(nodes: &mut [Node], node: u32, edge: u32) {
    nodes[node as usize].groups = vec![Group::first(vec![EdgeId::new(edge)])];
}

fn event(state: scarlett_flow::engine::State, input: Event) -> (scarlett_flow::engine::State, Out) {
    apply(state, input, Out::default())
}

fn admitted(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> (scarlett_flow::engine::State, Out) {
    event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
}

fn started(state: scarlett_flow::engine::State, firing: FiringId) -> scarlett_flow::engine::State {
    event(state, Event::StepStarted { firing, attempt: 1 }).0
}

fn finish(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    output: serde_json::Value,
) -> scarlett_flow::engine::State {
    let (state, out) = event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, output),
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing: actual, attempt: 1, .. } if *actual == firing)));
    state
}

fn route(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    edge: u32,
) -> (scarlett_flow::engine::State, Out) {
    event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(edge)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    )
}

fn admitted_ids(out: &Out) -> Vec<FiringId> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .collect()
}

fn emitted_edge(out: &Out, to: NodeId) -> Option<u32> {
    out.records.iter().find_map(|record| match record {
        Record::Emitted { to: actual, token } if *actual == to => Some(token.edge.get()),
        _ => None,
    })
}

#[test]
fn until_region_copies_two_nodes_and_joins_downstream() -> Result<(), String> {
    let mut fan = node("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(3)),
        max_parallel: 2,
        fail_fast: false,
    });
    let mut first = node("first");
    first.config = Rc::new(json!({"item": "${{ item }}"}));
    let mut second = node("second");
    second.config = Rc::new(json!({"item": "${{ item }}"}));
    let mut exit = node("exit");
    exit.join = Join::All;
    let mut downstream = node("downstream");
    downstream.join = Join::Any;
    let mut nodes = vec![fan, first, second, exit, downstream];
    for (node, edge) in [(0, 0), (1, 1), (2, 2), (3, 3)] {
        owned(&mut nodes, node, edge);
    }
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges: vec![edge(0, 0, 1), edge(1, 1, 2), edge(2, 2, 3), edge(3, 3, 4)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(4)),
    };
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, out) = event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["red", "blue"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    if !matches!(
        out.commands.as_slice(),
        [Command::Admit { firing: None, .. }]
    ) {
        return Err(format!("unexpected start commands: {:?}", out.commands));
    }
    let (mut state, mut out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let expansion = match out
        .records
        .iter()
        .position(|record| matches!(record, Record::Expanded { .. }))
    {
        Some(index) => match out.records.swap_remove(index) {
            Record::Expanded {
                node,
                copies,
                items,
                ..
            } => (node, copies, items),
            _ => return Err(format!("missing entry expansion: {:?}", out.records)),
        },
        None => return Err(format!("missing entry expansion: {:?}", out.records)),
    };
    if expansion.0 != NodeId::new(0)
        || expansion.1.len() != 2
        || &*expansion.2 != &json!(["red", "blue"])
    {
        return Err(format!("unexpected expansion: {expansion:?}"));
    }
    if expansion
        .1
        .iter()
        .any(|copy| copy.iter().any(|node| *node == NodeId::new(0)))
    {
        return Err(format!(
            "expansion retained parent nodes: {:?}",
            expansion.1
        ));
    }
    let copies = expansion.1;
    let roots = copies.iter().map(|copy| copy[0]).collect::<Vec<_>>();
    let first_nodes = copies.iter().map(|copy| copy[1]).collect::<Vec<_>>();
    let second_nodes = copies.iter().map(|copy| copy[2]).collect::<Vec<_>>();
    let copy_ids = admitted_ids(&out);
    if copy_ids.len() != 2 {
        return Err(format!("unexpected copy admissions: {:?}", out.commands));
    }
    let physical = |copy: usize, step: u32| 4 + (copy as u32 * 3) + step;
    for (index, (firing, item)) in copy_ids.iter().zip(["red", "blue"]).enumerate() {
        let (next, out) = admitted(state, *firing);
        state = next;
        let valid_start = out.commands.iter().any(|command| matches!(command, Command::Start { firing: actual, node, inputs, config, .. } if *actual == *firing && *node == roots[index] && inputs.len() == 1 && inputs[0].payload.is_null() && **config == json!({})));
        let acquired = out
            .commands
            .iter()
            .any(|command| matches!(command, Command::Acquire(scope) if *scope == ScopeId::new(0)));
        if !valid_start || (index == 0 && !acquired) || (index > 0 && acquired) {
            return Err(format!("unexpected copied fan start: {:?}", out.commands));
        }
        state = started(state, *firing);
        state = finish(state, *firing, json!({"items": [item]}));
        let (next, out) = route(state, *firing, physical(index, 0));
        state = next;
        let first_id = admitted_ids(&out)
            .first()
            .copied()
            .ok_or_else(|| format!("missing first admission: {:?}", out.commands))?;
        let (next, out) = admitted(state, first_id);
        state = next;
        if !matches!(out.commands.as_slice(), [Command::Start { node, .. }] if *node == first_nodes[index])
        {
            return Err(format!("unexpected first start: {:?}", out.commands));
        }
        state = started(state, first_id);
        state = finish(state, first_id, json!({"item": item}));
        let (next, out) = route(state, first_id, physical(index, 1));
        state = next;
        let second_id = admitted_ids(&out)
            .first()
            .copied()
            .ok_or_else(|| format!("missing second admission: {:?}", out.commands))?;
        let (next, out) = admitted(state, second_id);
        state = next;
        if !matches!(out.commands.as_slice(), [Command::Start { node, .. }] if *node == second_nodes[index])
        {
            return Err(format!("unexpected second start: {:?}", out.commands));
        }
        state = started(state, second_id);
        state = finish(state, second_id, json!({"item": item}));
        let (next, out) = route(state, second_id, physical(index, 2));
        state = next;
        if index == 0 && !admitted_ids(&out).is_empty() {
            return Err(format!("join fired before both copies: {:?}", out.commands));
        }
        if index == 1 {
            let exit_id = admitted_ids(&out)
                .first()
                .copied()
                .ok_or_else(|| format!("missing join admission: {:?}", out.commands))?;
            let (next, out) = admitted(state, exit_id);
            state = next;
            if !matches!(out.commands.as_slice(), [Command::Start { node, inputs, .. }] if *node == NodeId::new(3) && inputs.len() == 2)
            {
                return Err(format!("unexpected join start: {:?}", out.commands));
            }
            state = started(state, exit_id);
            state = finish(state, exit_id, json!({"joined": ["red", "blue"]}));
            let (next, out) = route(state, exit_id, 3);
            state = next;
            let downstream_id = admitted_ids(&out)
                .first()
                .copied()
                .ok_or_else(|| format!("missing downstream admission: {:?}", out.commands))?;
            let (next, out) = admitted(state, downstream_id);
            state = next;
            if !matches!(out.commands.as_slice(), [Command::Start { node, .. }] if *node == NodeId::new(4))
            {
                return Err(format!("unexpected downstream start: {:?}", out.commands));
            }
            state = started(state, downstream_id);
            state = finish(state, downstream_id, json!({"done": true}));
            let (next, out) = event(
                state,
                Event::Routed {
                    firing: downstream_id,
                    attempt: 1,
                    choices: Vec::new(),
                },
            );
            state = next;
            if !out.commands.iter().any(|command| {
                matches!(
                    command,
                    Command::Finish {
                        status: scarlett_flow::engine::RunStatus::Success,
                        ..
                    }
                )
            }) {
                return Err(format!(
                    "run did not finish successfully: {:?}",
                    out.commands
                ));
            }
        }
    }
    Ok(())
}


#[test]
fn empty_until_region_expands_and_admits_only_the_exit() -> Result<(), String> {
    let mut fan = node("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(1)),
        max_parallel: 2,
        fail_fast: false,
    });
    let mut exit = node("exit");
    exit.join = Join::All;
    let mut nodes = vec![fan, exit];
    owned(&mut nodes, 0, 0);
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges: vec![edge(0, 0, 1)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": []}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (_, mut out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let expansion = match out
        .records
        .iter()
        .position(|record| matches!(record, Record::Expanded { .. }))
    {
        Some(index) => match out.records.swap_remove(index) {
            Record::Expanded { node, copies, items, .. } => Some((node, copies.len(), items)),
            _ => None,
        },
        None => None,
    };
    if expansion.as_ref().is_none_or(|(node, count, items)| {
        *node != NodeId::new(0) || *count != 0 || **items != json!([])
    }) {
        return Err(format!("unexpected empty expansion: {expansion:?}"));
    }
    if admitted_ids(&out) != vec![FiringId::new(1)] {
        return Err(format!("expected only the exit admission: {:?}", out.commands));
    }
    Ok(())
}
