use scarlett_flow::check::check;
use scarlett_flow::engine::{
    apply, start, Admission, Command, Event, Out, Outcome, Record, Status,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn nested_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut outer = Node::new("outer");
    outer.join = Join::Any;
    outer.fanout = Some(Fanout {
        items: "${{ params.outer }}".to_owned(),
        until: Some(NodeId::new(4)),
        max_parallel: 1,
        fail_fast: false,
    });
    outer.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut inner = Node::new("inner");
    inner.join = Join::Any;
    inner.fanout = Some(Fanout {
        items: "${{ params.inner }}".to_owned(),
        until: Some(NodeId::new(3)),
        max_parallel: 1,
        fail_fast: false,
    });
    inner.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let mut body = Node::new("body");
    body.join = Join::Any;
    body.groups = vec![Group::first(vec![EdgeId::new(2)])];

    let mut inner_exit = Node::new("inner_exit");
    inner_exit.join = Join::Any;
    inner_exit.groups = vec![Group::first(vec![EdgeId::new(3)])];

    let mut outer_exit = Node::new("outer_exit");
    outer_exit.join = Join::Any;
    outer_exit.groups = vec![Group::first(vec![EdgeId::new(4)])];

    let finish = Node::new("finish");
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![outer, inner, body, inner_exit, outer_exit, finish],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
            Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
            Edge::new(EdgeId::new(3), NodeId::new(3), NodeId::new(4)),
            Edge::new(EdgeId::new(4), NodeId::new(4), NodeId::new(5)),
        ],
        scopes: vec![Default::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(5)),
    };
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn route(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    edge: u32,
) -> (scarlett_flow::engine::State, Out) {
    apply(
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
        Out::default(),
    )
}

fn admit(
    state: scarlett_flow::engine::State,
    firing: Option<FiringId>,
) -> (scarlett_flow::engine::State, Out) {
    apply(
        state,
        Event::Admitted {
            firing,
            attempt: if firing.is_some() { 1 } else { 0 },
            decision: Admission::Admit,
        },
        Out::default(),
    )
}
fn finish(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    output: serde_json::Value,
) -> (scarlett_flow::engine::State, Out) {
    let state = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    )
    .0;
    apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, output),
        },
        Out::default(),
    )
}

fn proposed_edge(out: &Out) -> Result<EdgeId, String> {
    out.commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { groups, .. } => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .map(|candidate| candidate.edge)
                .next(),
            _ => None,
        })
        .ok_or_else(|| "resolve command must propose an edge".to_owned())
}

#[test]
fn empty_outer_input_expands_to_no_copies() -> Result<(), String> {
    let state = start(nested_graph()?);
    let (state, started) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"outer": [], "inner": ["inner-a"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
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
        return Err(format!("startup admission missing: {:?}", started.commands));
    }
    let (_, out) = admit(state, None);
    let expanded = out
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { node, copies, .. } if *node == NodeId::new(0) => Some(copies),
            _ => None,
        })
        .ok_or_else(|| format!("outer fan did not expand: {:?}", out.records))?;
    if !expanded.is_empty() {
        return Err(format!("empty outer fan expanded {:?}", expanded));
    }
    Ok(())
}

#[test]
fn nested_fans_keep_outer_window_while_inner_copy_runs() -> Result<(), String> {
    let state = start(nested_graph()?);
    let (state, started) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"outer": ["outer-a", "outer-b"], "inner": ["inner-a", "inner-b"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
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
        return Err(format!("startup admission missing: {:?}", started.commands));
    }
    let (state, mut out) = admit(state, None);
    let outer = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("outer fan was not admitted: {:?}", out.commands))?;
    let expanded = out
        .records
        .iter_mut()
        .find_map(|record| match record {
            Record::Expanded { node, copies, .. } if *node == NodeId::new(0) => {
                Some(std::mem::take(copies))
            }
            _ => None,
        })
        .ok_or_else(|| format!("outer fan did not expand: {:?}", out.records))?;
    if expanded.len() != 2 {
        return Err(format!("outer fan expanded {:?}", expanded));
    }
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(outer),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let outer_root = expanded[0][0];
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == outer && *node == outer_root)) {
        return Err(format!("outer fan did not start copy root: {:?}", out.commands));
    }
    let (state, finished) = finish(state, outer, json!({"items": ["outer-a", "outer-b"]}));
    let (state, mut out) = route(state, outer, proposed_edge(&finished)?.get());
    let inner = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("inner fan was not admitted: {:?}", out.commands))?;
    let inner_expanded = out
        .records
        .iter_mut()
        .find_map(|record| match record {
            Record::Expanded { node, copies, .. } if *node == expanded[0][1] => {
                Some(std::mem::take(copies))
            }
            _ => None,
        })
        .ok_or_else(|| format!("inner fan did not expand: {:?}", out.records))?;
    if inner_expanded.len() != 2 {
        return Err(format!("inner fan expanded {:?}", inner_expanded));
    }
    let (state, admitted_inner) = admit(state, Some(inner));
    if !admitted_inner
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing, .. } if *firing == inner))
    {
        return Err(format!(
            "inner fan did not start: {:?}",
            admitted_inner.commands
        ));
    }
    let (state, finished) = finish(state, inner, json!({"items": ["inner-a", "inner-b"]}));
    let (state, out) = route(state, inner, proposed_edge(&finished)?.get());
    let body = inner_expanded[0][1];
    let body_firing = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                ..
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| format!("inner body was not admitted: {:?}", out.commands))?;
    let (state, body_out) = admit(state, Some(body_firing));
    if !body_out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == body_firing && *node == body)) { return Err(format!("inner body did not start: {:?}", body_out.commands)); }
    let (state, finished_body) = finish(state, body_firing, json!({"inner": true}));
    let (_, out) = route(state, body_firing, proposed_edge(&finished_body)?.get());
    if out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { node, .. } if *node == expanded[1][0]))
    {
        return Err(format!(
            "outer window advanced while inner copy was active: {:?}",
            out.commands
        ));
    }

    Ok(())
}
