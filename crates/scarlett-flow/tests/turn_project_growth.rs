use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Choice, Command, Event, Out, Outcome, Record, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::{Value, json};
use std::rc::Rc;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

fn admitted(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> (scarlett_flow::engine::State, Out) {
    apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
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

fn copy_firings(out: &Out) -> Vec<FiringId> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .collect()
}

fn graph() -> Graph {
    let mut build = Node::new("build");
    build.config = Rc::new(json!({"item": "${{ item }}", "index": "${{ index }}"}));
    build.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: None,
        max_parallel: 2,
        fail_fast: false,
    });
    build.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut collect = Node::new("collect");
    collect.join = Join::All;
    collect.config = Rc::new(json!({
        "first": "${{ nodes[\"build#0\"].output.value }}",
        "second": "${{ nodes[\"build#1\"].output.value }}",
        "missing": "${{ nodes[\"build#9\"].output.value }}"
    }));
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![build, collect],
        edges: vec![edge(0, 0, 1)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

#[test]
fn fanout_collector_uses_live_copy_names_after_reverse_completion() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["a", "b"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (mut state, expanded) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let firings = copy_firings(&expanded);
    if firings.len() != 2 {
        return Err(format!(
            "unexpected copy admissions: {:?}",
            expanded.commands
        ));
    }
    let mut routes = Vec::new();
    for (firing, value) in [(firings[1], "second"), (firings[0], "first")] {
        let (next, out) = admitted(state, firing);
        state = next;
        if !out.commands.iter().any(
            |command| matches!(command, Command::Start { firing: actual, .. } if *actual == firing),
        ) {
            return Err(format!("missing start for {firing:?}: {:?}", out.commands));
        }
        state = apply_event(state, Event::StepStarted { firing, attempt: 1 }).0;
        let (next, out) = finish(state, firing, json!({"value": value}));
        state = next;
        let edge = out
            .commands
            .iter()
            .find_map(|command| match command {
                Command::Resolve {
                    firing: actual,
                    groups,
                    ..
                } if *actual == firing => groups
                    .first()
                    .and_then(|group| group.candidates.first())
                    .map(|candidate| candidate.edge),
                _ => None,
            })
            .ok_or_else(|| format!("missing route for {firing:?}"))?;
        routes.push((firing, edge));
    }
    for (firing, edge) in routes {
        let (next, out) = apply_event(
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
        );
        state = next;
        if firing == firings[1]
            && out.commands.iter().any(|command| {
                matches!(
                    command,
                    Command::Admit {
                        firing: Some(_),
                        ..
                    }
                )
            })
        {
            return Err("collector fired before both reverse completions were routed".to_owned());
        }
        if firing == firings[0] {
            let collector = out
                .commands
                .iter()
                .find_map(|command| match command {
                    Command::Admit {
                        firing: Some(firing),
                        ..
                    } => Some(*firing),
                    _ => None,
                })
                .ok_or_else(|| format!("missing collector admission: {:?}", out.commands))?;
            let (state_after_admit, out) = admitted(state, collector);
            state = state_after_admit;
            let config = out
                .commands
                .iter()
                .find_map(|command| match command {
                    Command::Start {
                        firing: actual,
                        node,
                        config,
                        ..
                    } if *actual == collector && *node == NodeId::new(1) => Some(Rc::clone(config)),
                    _ => None,
                })
                .ok_or_else(|| format!("missing collector start: {:?}", out.commands))?;
            if &*config != &json!({"first": "first", "second": "second", "missing": null}) {
                return Err(format!("collector projection mismatch: {config}"));
            }
        }
    }
    Ok(())
}

#[test]
fn missing_live_name_falls_back_to_null() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["only"]}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    let (_, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    if out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_)))
    {
        return Err(format!(
            "missing-name fallback emitted an error: {:?}",
            out.records
        ));
    }
    Ok(())
}

#[test]
fn empty_fanout_items_admit_only_the_collector() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("graph rejected: {issues:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params": {"items": []}})),
            entry: None,
            execution: 0,
            max_executions: 1,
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
    let copies = out
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, .. } => Some(copies.len()),
            _ => None,
        })
        .ok_or_else(|| format!("missing expansion: {:?}", out.records))?;
    if copies != 0 {
        return Err(format!("empty fanout created copies: {:?}", out.records));
    }
    if copy_firings(&out) != vec![FiringId::new(1)] {
        return Err(format!("expected only the collector admission: {:?}", out.commands));
    }
    let (_, started) = admitted(state, FiringId::new(1));
    let node = started.commands.iter().find_map(|command| match command {
        Command::Start { firing, node, .. } if *firing == FiringId::new(1) => Some(*node),
        _ => None,
    });
    if node != Some(NodeId::new(1)) {
        return Err(format!("admitted node is not collect: {:?}", started.commands));
    }
    Ok(())
}
