use scarlett_flow::check::check;
use scarlett_flow::engine::{apply, start, Command, Event, Out, Record};
use scarlett_flow::graph::{Edge, Fanout, Graph, Group, Join, Node, NodeId};
use scarlett_flow::ids::{EdgeId, FiringId};
use serde_json::json;
use std::rc::Rc;

fn fan_graph(limit: u32) -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    let mut fan = Node::new("fan");
    fan.join = Join::Any;
    fan.fanout = Some(Fanout {
        items: "${{ params.items }}".to_owned(),
        until: None,
        max_parallel: limit,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut body = Node::new("body");
    body.join = Join::Any;
    body.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut finish = Node::new("finish");
    finish.join = Join::Any;
    graph.nodes = vec![fan, body, finish];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
    ];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(2));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn start_run(
    limit: u32,
    items: serde_json::Value,
) -> Result<(scarlett_flow::engine::State, Out), String> {
    let state = start(fan_graph(limit)?);
    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"items": items}})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    Ok((state, out))
}

fn admit_run(
    state: scarlett_flow::engine::State,
) -> Result<(scarlett_flow::engine::State, Out), String> {
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    if !out.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: Some(_),
                attempt: 1
            }
        )
    }) {
        return Err(format!(
            "run admission did not request fan admission: {:?}",
            out.commands
        ));
    }
    Ok((state, out))
}

fn admitted(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> Result<scarlett_flow::engine::State, String> {
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: id, node, .. } if *id == firing && *node == NodeId::new(3))) {
        return Err(format!("fan start missing: {:?}", out.commands));
    }
    Ok(state)
}

fn finish_fan(
    state: scarlett_flow::engine::State,
    firing: FiringId,
) -> Result<(scarlett_flow::engine::State, Out), String> {
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, resolved) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"items": ["a", "b", "c"]}),
            ),
        },
        Out::default(),
    );
    let (edge, target) = resolved
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve {
                firing: id, groups, ..
            } if *id == firing => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .find_map(|candidate| {
                    (candidate.edge != EdgeId::new(0)).then_some((candidate.edge, candidate.target))
                }),
            _ => None,
        })
        .ok_or_else(|| format!("copied resolve proposal missing: {:?}", resolved.commands))?;
    if edge == EdgeId::new(0) || target == NodeId::new(1) {
        return Err(format!(
            "copied route used original target or edge: {target:?} {edge:?}"
        ));
    }
    let (state, out) = apply(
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
        Out::default(),
    );
    if !out.records.iter().any(|record| matches!(record, Record::Applied { firing: id, edge: Some(actual), .. } if *id == firing && *actual == edge)) {
        return Err(format!("fan route missing: {:?}", out.records));
    }
    if !out
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { to, .. } if *to == target))
    {
        return Err(format!(
            "downstream copy was not emitted to {target:?}: {:?}",
            out.records
        ));
    }
    Ok((state, out))
}
#[test]
fn fan_window_one_starts_only_one_copy() -> Result<(), String> {
    let (state, _) = start_run(1, json!(["a", "b", "c"]))?;
    let (state, admitted_run) = admit_run(state)?;
    let initial = admitted_run
        .commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                Command::Admit {
                    firing: Some(_),
                    attempt: 1
                }
            )
        })
        .count();
    if initial != 1 {
        return Err(format!(
            "parallel window admitted {initial} copies, expected one"
        ));
    }
    let initial_ids = admitted_run
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    if initial_ids != vec![FiringId::new(1)] {
        return Err(format!(
            "copies were admitted out of order: {initial_ids:?}"
        ));
    }
    let expanded = admitted_run
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, .. } => Some(copies),
            _ => None,
        })
        .ok_or_else(|| format!("fan expansion record missing: {:?}", admitted_run.records))?;
    if expanded.len() != 3 {
        return Err(format!(
            "initial active copy count was {}, expected 3",
            expanded.len()
        ));
    }
    let firing = FiringId::new(1);
    let state = admitted(state, firing)?;
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"items": ["a", "b", "c"]}),
            ),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let _ = (state, out);

    Ok(())
}

#[test]
fn waiting_copy_is_promoted_after_current_copy_settles() -> Result<(), String> {
    let (state, _) = start_run(1, json!(["a", "b"]))?;
    let (state, _) = admit_run(state)?;
    let state = admitted(state, FiringId::new(1))?;
    let (state, pending) = finish_fan(state, FiringId::new(1))?;
    if !pending.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(2))) {
        return Err(format!("second copy admission was not emitted: {:?}", pending.commands));
    }
    let (state, first) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    if !first.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(2)),
    ) {
        return Err(format!(
            "second copy was not promoted after first settled: {:?}",
            first.commands
        ));
    }
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"items": ["a", "b"]}),
            ),
        },
        Out::default(),
    );
    let (_, routed) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    if routed
        .records
        .iter()
        .any(|record| matches!(record, Record::Expanded { copies, .. } if !copies.is_empty()))
    {
        return Err("expansion unexpectedly replayed after the fan firing settled".to_owned());
    }
    Ok(())
}

#[test]
fn concurrently_active_copies_keep_the_same_generation() -> Result<(), String> {
    let (state, _) = start_run(2, json!(["a", "b"]))?;
    let (state, admitted_run) = admit_run(state)?;
    let initial = admitted_run
        .commands
        .iter()
        .filter(|command| {
            matches!(
                command,
                Command::Admit {
                    firing: Some(_),
                    attempt: 1
                }
            )
        })
        .count();
    if initial != 2 {
        return Err(format!("window 2 admitted {initial} copies, expected 2"));
    }
    let initial_ids = admitted_run
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    if initial_ids != vec![FiringId::new(1), FiringId::new(2)] {
        return Err(format!(
            "copies were admitted out of order: {initial_ids:?}"
        ));
    }
    let (state, first_start) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    if !first_start.commands.iter().any(|command| matches!(command, Command::Start { firing, generation: 0, .. } if *firing == FiringId::new(1))) { return Err(format!("first copy did not start: {:?}", first_start.commands)); }
    let (state, second_start) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: scarlett_flow::engine::Admission::Admit,
        },
        Out::default(),
    );
    if !second_start.commands.iter().any(|command| matches!(command, Command::Start { firing, generation: 0, .. } if *firing == FiringId::new(2))) { return Err(format!("second copy did not start: {:?}", second_start.commands)); }
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, finished) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: scarlett_flow::engine::Outcome::new(
                scarlett_flow::engine::Status::Success,
                json!({"items": ["a", "b"]}),
            ),
        },
        Out::default(),
    );
    let edge = finished
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve {
                firing: id, groups, ..
            } if *id == FiringId::new(1) => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .map(|candidate| candidate.edge)
                .next(),
            _ => None,
        })
        .ok_or_else(|| format!("copy resolve proposal missing: {:?}", finished.commands))?;
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    let admitted_ids = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id), ..
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    if admitted_ids.len() != 1 {
        return Err(format!(
            "window 2 promoted {} copies, expected 1",
            admitted_ids.len()
        ));
    }
    if admitted_ids != vec![FiringId::new(3)] {
        return Err(format!(
            "next copy was scheduled out of order: {admitted_ids:?}"
        ));
    }
    let _ = admitted_ids;
    Ok(())
}

#[test]
fn fan_window_does_not_admit_children_outside_active_window() -> Result<(), String> {
    let (state, _) = start_run(1, json!(["a", "b", "c"]))?;
    let (state, admitted_run) = admit_run(state)?;
    let initial_ids = admitted_run
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    if initial_ids != vec![FiringId::new(1)] {
        return Err(format!(
            "children outside the active window were admitted: {initial_ids:?}"
        ));
    }
    let state = admitted(state, FiringId::new(1))?;
    let (state, settled) = finish_fan(state, FiringId::new(1))?;
    let promoted_ids = settled
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    if promoted_ids != vec![FiringId::new(2)] {
        return Err(format!(
            "children outside the active window were promoted: {promoted_ids:?}"
        ));
    }
    let _ = state;
    Ok(())
}
