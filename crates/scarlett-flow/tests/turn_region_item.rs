use scarlett_flow::check::check;
use scarlett_flow::engine::{
    apply, start, Admission, Command, Event, Out, Outcome, Record, Status,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Retry, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::{json, Value};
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
fn admit(out: &Out) -> Result<FiringId, String> {
    out.commands
        .iter()
        .find_map(|c| match c {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| format!("missing admission: {:?}", out.commands))
}
fn start_step(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    node: NodeId,
) -> Result<(scarlett_flow::engine::State, Rc<Value>, bool), String> {
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let acquired = out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Acquire(_)));
    let config = out
        .commands
        .into_iter()
        .find_map(|command| match command {
            Command::Start {
                firing: id,
                node: n,
                config,
                ..
            } if id == firing && n == node => Some(config),
            _ => None,
        })
        .ok_or_else(|| "missing start command".to_owned())?;
    let (state, out) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    if !out.commands.is_empty() {
        return Err(format!("unexpected start commands: {:?}", out.commands));
    }
    Ok((state, config, acquired))
}
fn finish_route(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    output: Value,
) -> Result<(scarlett_flow::engine::State, Out, Option<NodeId>), String> {
    let (state, out) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, output),
        },
    );
    let (edge, target) = out
        .commands
        .iter()
        .find_map(|c| match c {
            Command::Resolve { groups, .. } => groups
                .iter()
                .flat_map(|g| g.candidates.iter())
                .next()
                .map(|x| (x.edge, x.target)),
            _ => None,
        })
        .ok_or_else(|| format!("missing resolve: {:?}", out.commands))?;
    let (state, out) = apply_event(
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
    );
    Ok((state, out, Some(target)))
}

#[test]
fn copied_region_preserves_item_index_pairing_and_waits_for_both_exits() -> Result<(), String> {
    let mut fan = Node::new("fan");
    fan.config = Rc::new(json!({"item": "${{ item }}", "index": "${{ index }}"}));
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(2)),
        max_parallel: 2,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut work = Node::new("work");
    work.config = Rc::new(json!({"item": "${{ item }}", "index": "${{ index }}"}));
    work.scope = scarlett_flow::ids::ScopeId::new(1);
    work.condition = Some("${{ item.name == 'red' || item.name == 'blue' }}".to_owned());
    work.timeout_ms = Some(2500);
    work.retry = Retry {
        attempts: 3,
        initial_ms: 40,
        factor: 3,
        max_ms: 500,
        classes: vec!["transient".to_owned()],
        accept_partial: true,
        on_failure: true,
        on_timeout: false,
        jitter: false,
    };
    work.cancel_group = Some("fan-workers".to_owned());
    work.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut exit = Node::new("exit");
    exit.config = Rc::new(json!({}));
    exit.scope = scarlett_flow::ids::ScopeId::new(1);
    exit.cancel_group = Some("fan-workers".to_owned());
    exit.join = Join::All;
    exit.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut collector = Node::new("collector");
    collector.fresh_workspace = true;
    collector.join = Join::All;
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![fan, work, exit, collector],
        edges: vec![edge(0, 0, 1), edge(1, 1, 2), edge(2, 2, 3)],
        scopes: vec![
            Scope::default(),
            Scope {
                name: "fan-item".to_owned(),
                parent: Some(scarlett_flow::ids::ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(3)),
    };
    let checked = check(graph).map_err(|e| format!("graph rejected: {e:?}"))?;
    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({"params":{"items":[{"name":"red"},{"name":"blue"}]}})),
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
    let copies = expanded
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, .. } => Some(copies),
            _ => None,
        })
        .ok_or_else(|| "missing expansion record".to_owned())?;
    let roots: Vec<_> = expanded
        .commands
        .iter()
        .filter_map(|c| match c {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect();
    if roots.len() != 2 || copies.len() != 2 || copies.iter().any(|copy| copy.len() != 2) {
        return Err(format!(
            "Error: expected two region copies: [Admit {{ firing: Some(FiringId(1)), attempt: 1 }}, Admit {{ firing: Some(FiringId(2)), attempt: 1 }}] (commands: {:?})",
            expanded.commands
        ));
    }
    let copy_roots: Vec<_> = copies.iter().map(|copy| copy[0]).collect();

    let copy_exits: Vec<_> = copies.iter().map(|_| NodeId::new(2)).collect();
    for copy in copies.iter() {
        let source = state
            .live()
            .graph()
            .nodes
            .get(1)
            .ok_or_else(|| "missing source".to_owned())?;
        let copied = state
            .live()
            .graph()
            .nodes
            .get(copy[1].as_usize())
            .ok_or_else(|| "missing copy".to_owned())?;
        if copied.scope != source.scope
            || copied.condition != source.condition
            || copied.timeout_ms != source.timeout_ms
            || copied.retry != source.retry
            || copied.cancel_group != source.cancel_group
        {
            return Err(format!("copy policy mismatch: {copy:?}"));
        }
    }
    let expected = |index| match index {
        0 => json!({"item":{"name":"red"},"index":0}),
        1 => json!({"item":{"name":"blue"},"index":1}),
        _ => json!({}),
    };
    let mut works = Vec::new();
    for (i, root) in roots.iter().copied().enumerate() {
        let (next, cfg, acquired) = start_step(state, root, copy_roots[i])?;
        if (i == 0) != acquired {
            return Err(format!(
                "unexpected scope acquisition for copy {i}: {acquired}"
            ));
        }
        if &*cfg != &expected(i) {
            return Err(format!("root config mismatch: {cfg:?}"));
        }
        let (next, out, _) = finish_route(next, root, expected(i))?;
        state = next;
        works.push(admit(&out)?);
    }
    for (i, work) in works.iter().copied().enumerate() {
        let (started, cfg, acquired) = start_step(state, work, copies[i][1])?;
        if acquired != (i == 0) {
            return Err(format!(
                "work scope acquisition mismatch for copy {i}: {acquired}"
            ));
        }
        if &*cfg != &expected(i) {
            return Err(format!("work config mismatch: {cfg:?}"));
        }
        let (state_after, out, routed_exit) = finish_route(started, work, expected(i))?;
        state = state_after;
        if routed_exit != Some(copy_exits[i]) {
            return Err(format!(
                "copy exit routing was not remapped: {:?}",
                out.commands
            ));
        }
        let shared_exit_emissions = out
            .records
            .iter()
            .filter(|record| matches!(record, Record::Emitted { to, .. } if *to == NodeId::new(2)))
            .count();
        if i == 0 {
            if out.commands.iter().any(|command| {
                matches!(
                    command,
                    Command::Admit {
                        firing: Some(_),
                        ..
                    }
                )
            }) {
                return Err(format!("shared exit admitted early: {:?}", out.commands));
            }
        } else {
            if shared_exit_emissions != 1 {
                return Err(format!(
                    "expected one shared exit emission to node 2: {:?}",
                    out.records
                ));
            }
            let exit_firing = admit(&out)?;
            let (next, cfg, acquired) = start_step(state, exit_firing, copy_exits[i])?;
            if acquired {
                return Err(format!("exit reacquired scope for copy {i}"));
            }
            if &*cfg != &json!({}) {
                return Err(format!("exit config mismatch for copy {i}: {cfg:?}"));
            }
            let (next, out, _) = finish_route(next, exit_firing, expected(i))?;
            state = next;
            if i == 0 {
                if out.commands.iter().any(|command| {
                    matches!(
                        command,
                        Command::Admit {
                            firing: Some(_),
                            ..
                        }
                    )
                }) {
                    return Err(format!(
                        "collector admitted before both exits: {:?}",
                        out.commands
                    ));
                }
            } else {
                let collector = admit(&out)?;
                let (next, cfg, acquired) = start_step(state, collector, NodeId::new(3))?;
                if acquired {
                    return Err("collector reacquired root scope".to_owned());
                }
                if &*cfg != &json!({}) {
                    return Err(format!("collector config mismatch: {cfg:?}"));
                }
                let (next, _) = apply_event(
                    next,
                    Event::Finished {
                        firing: collector,
                        attempt: 1,
                        outcome: Outcome::new(
                            Status::Success,
                            json!({"items": [expected(0), expected(1)]}),
                        ),
                    },
                );
                let (final_state, out) = apply_event(
                    next,
                    Event::Routed {
                        firing: collector,
                        attempt: 1,
                        choices: Vec::new(),
                    },
                );
                if !out.commands.iter().any(|command| {
                    matches!(command, Command::Release(scope) if *scope == scarlett_flow::ids::ScopeId::new(0))
                }) {
                    return Err(format!("root scope was not released: {:?}", out.commands));
                }
                if final_state
                    .held()
                    .any(|scope| scope == scarlett_flow::ids::ScopeId::new(1))
                {
                    return Err("item scope was not released".to_owned());
                }
                if final_state.status() != scarlett_flow::engine::RunStatus::Success {
                    return Err(format!(
                        "unexpected terminal status: {:?}",
                        final_state.status()
                    ));
                }
                state = final_state;
            }
        }
    }
    Ok(())
}
