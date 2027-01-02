use scarlett_flow::check::check;
use scarlett_flow::engine::{
    apply, start, Admission, Command, Event, Out, Outcome, Record, Status,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn event(state: scarlett_flow::engine::State, input: Event) -> (scarlett_flow::engine::State, Out) {
    apply(state, input, Out::default())
}

fn admit(
    state: scarlett_flow::engine::State,
    firing: Option<FiringId>,
    attempt: u32,
) -> (scarlett_flow::engine::State, Out) {
    event(
        state,
        Event::Admitted {
            firing,
            attempt,
            decision: Admission::Admit,
        },
    )
}

fn started(state: scarlett_flow::engine::State, firing: FiringId) -> scarlett_flow::engine::State {
    event(state, Event::StepStarted { firing, attempt: 1 }).0
}

fn finished(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    output: serde_json::Value,
) -> (scarlett_flow::engine::State, Out) {
    event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, output),
        },
    )
}

fn route(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    edge: EdgeId,
) -> (scarlett_flow::engine::State, Out) {
    event(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(edge),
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

fn candidate_edge(out: &Out) -> Result<EdgeId, String> {
    out.commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { groups, .. } => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .next()
                .map(|candidate| candidate.edge),
            _ => None,
        })
        .ok_or_else(|| "resolve candidate".to_owned())
}

#[test]
fn region_fanout_map_on_exit_preserves_each_mapped_payload() -> Result<(), String> {
    let mut fan = Node::new("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 2,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut work = Node::new("work");
    work.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut exit = Node::new("exit");
    exit.join = Join::All;
    exit.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut downstream = Node::new("downstream");
    downstream.join = Join::All;
    let mut mapped_exit = edge(2, 2, 3);
    mapped_exit.map = Some("${{ output.branch }}".to_owned());
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![fan, work, exit, downstream],
        edges: vec![edge(0, 0, 1), edge(1, 1, 2), mapped_exit],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(3)),
    };
    let checked = check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["red", "blue"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (state, expanded) = admit(state, None, 0);
    let copies = expanded
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded {
                node,
                copies,
                items,
                ..
            } if *node == NodeId::new(0) && **items == json!(["red", "blue"]) => {
                Some(copies)
            }
            _ => None,
        })
        .ok_or_else(|| format!("missing expansion: {:?}", expanded.records))?;
    let expected_copies = vec![
        [4_u32, 5].map(NodeId::new).to_vec(),
        [6_u32, 7].map(NodeId::new).to_vec(),
    ];
    if *copies != expected_copies {
        return Err(format!("unexpected copies: {copies:?}"));
    }
    let copy_ids = admitted_ids(&expanded);
    if copy_ids.len() != 2 {
        return Err(format!(
            "unexpected copy admissions: {:?}",
            expanded.commands
        ));
    }
    let mut state = state;
    let mut exits = Vec::new();
    for (index, firing) in copy_ids.iter().enumerate() {
        let (next, out) = admit(state, Some(*firing), 1);
        state = next;
        let root = copies[index][0];
        if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: actual, node, .. } if *actual == *firing && *node == root)) {
            return Err(format!("missing copied fan start: {:?}", out.commands));
        }
        state = started(state, *firing);
        let (next, out) = finished(
            state,
            *firing,
            json!({"items": [if index == 0 { "red" } else { "blue" }]}),
        );
        state = next;
        let (next, out) = route(state, *firing, candidate_edge(&out)?);
        state = next;
        let work_firing = admitted_ids(&out)
            .into_iter()
            .next()
            .ok_or_else(|| format!("missing work admission: {:?}", out.commands))?;
        let (next, out) = admit(state, Some(work_firing), 1);
        state = next;
        let work_node = copies[index][1];
        if !out
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { node, .. } if *node == work_node))
        {
            return Err(format!("missing work start: {:?}", out.commands));
        }
        state = started(state, work_firing);
        let (next, out) = finished(
            state,
            work_firing,
            json!({"branch": if index == 0 { "red" } else { "blue" }}),
        );
        state = next;
        let (next, out) = route(state, work_firing, candidate_edge(&out)?);
        state = next;
        exits.extend(admitted_ids(&out));
    }
    if exits.is_empty() {
        return Err("missing exit admission after all fan copies settled".to_owned());
    }
    let exit_firing = *exits
        .last()
        .ok_or_else(|| "missing exit admission".to_owned())?;
    let (next, out) = admit(state, Some(exit_firing), 1);
    state = next;
    let exit_inputs = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start { node, inputs, .. } if *node == NodeId::new(2) => Some(inputs),
            _ => None,
        })
        .ok_or_else(|| format!("missing exit start: {:?}", out.commands))?;
    let payloads = exit_inputs
        .iter()
        .map(|token| &*token.payload)
        .collect::<Vec<_>>();
    let expected_payloads = [
        json!({"index": 0, "value": {"branch": "red"}}),
        json!({"index": 1, "value": {"branch": "blue"}}),
    ];
    if payloads != expected_payloads.iter().collect::<Vec<_>>() {
        return Err(format!("unexpected exit payloads: {payloads:?}"));
    }
    state = started(state, exit_firing);
    let (next, out) = finished(state, exit_firing, json!({"branch": "joined"}));
    state = next;
    let (next, out) = route(state, exit_firing, candidate_edge(&out)?);
    state = next;
    let downstream_firing = admitted_ids(&out)
        .into_iter()
        .next()
        .ok_or_else(|| format!("missing downstream admission: {:?}", out.commands))?;
    let (next, out) = admit(state, Some(downstream_firing), 1);
    if !out.commands.iter().any(|command| matches!(command, Command::Start { node, inputs, .. } if *node == NodeId::new(3) && inputs.len() == 1 && *inputs[0].payload == json!("joined"))) {
        return Err(format!("unexpected downstream start: {:?}", out.commands));
    }
    state = next;
    Ok(())
}

#[test]
fn region_fanout_map_on_exit_with_empty_input_expands_no_copies() -> Result<(), String> {
    let mut fan = Node::new("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 2,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut work = Node::new("work");
    work.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut exit = Node::new("exit");
    exit.join = Join::All;
    exit.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut downstream = Node::new("downstream");
    downstream.join = Join::All;
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![fan, work, exit, downstream],
        edges: vec![edge(0, 0, 1), edge(1, 1, 2), edge(2, 2, 3)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(3)),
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
    let (_, expanded) = admit(state, None, 0);
    let copies = expanded
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded {
                node,
                copies,
                items,
                ..
            } if *node == NodeId::new(0) && **items == json!([]) => Some(copies),
            _ => None,
        })
        .ok_or_else(|| format!("missing expansion: {:?}", expanded.records))?;
    if !copies.is_empty() || admitted_ids(&expanded) != vec![FiringId::new(1)] {
        return Err(format!("unexpected empty fanout expansion: {expanded:?}"));
    }
    Ok(())
}
