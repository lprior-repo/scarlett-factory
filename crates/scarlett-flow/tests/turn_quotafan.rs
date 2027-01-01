use scarlett_flow::check::check;
use scarlett_flow::engine::{
    apply, start, Admission, Command, ErrorKind, Event, Out, Outcome, Record, Status,
};
use scarlett_flow::graph::{
    Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId, Scope, ScopeId,
};
use scarlett_flow::ids::FiringId;
use scarlett_flow::limits::MAX_GRAPH_NODES;
use serde_json::json;
use std::rc::Rc;

fn graph() -> Graph {
    let mut trigger = Node::new("trigger");
    trigger.join = Join::Any;
    trigger.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut fan = Node::new("fan");
    fan.join = Join::Any;
    fan.fanout = Some(Fanout {
        items: "input.items".to_owned(),
        until: None,
        max_parallel: 1,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let mut finish = Node::new("finish");
    finish.join = Join::Any;

    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![trigger, fan, finish],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    }
}

fn event(state: scarlett_flow::engine::State, event: Event) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn fanout_growth_limit_is_atomic_and_does_not_admit_copies() -> Result<(), String> {
    let checked = check(graph()).map_err(|issues| format!("fixture graph rejected: {issues:?}"))?;
    let mut state = start(checked);
    let (next, out) = event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    state = next;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0
        }]
    );

    let (next, out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(1))));

    let (next, out) = event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))));
    let (state, _) = event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(
                Status::Success,
                json!({
                    "items": (0..MAX_GRAPH_NODES)
                        .map(|value| json!(value))
                        .collect::<Vec<_>>(),
                }),
            ),
        },
    );
    let before = state.live().counters();
    let before_nodes = state.live().graph().nodes.len();

    let (state, out) = event(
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

    assert!(out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::Limit))));
    assert_eq!(state.errors().last(), Some(&ErrorKind::Limit));
    assert_eq!(state.live().counters(), before);
    assert_eq!(state.live().graph().nodes.len(), before_nodes);
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Expanded { .. })));
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(_),
            ..
        } | Command::Start { .. }
    )));
    let trigger = state
        .result(NodeId::new(0))
        .ok_or_else(|| "trigger result missing".to_owned())?;
    assert_eq!(trigger.status, Status::Success);
    assert_eq!(
        trigger.output.as_ref(),
        &json!({
            "items": (0..MAX_GRAPH_NODES)
                .map(|value| json!(value))
                .collect::<Vec<_>>(),
        })
    );
    assert_eq!(state.status(), scarlett_flow::engine::RunStatus::Failed);
    Ok(())
}

fn sibling_route(firing: FiringId) -> Event {
    Event::Routed {
        firing,
        attempt: 1,
        choices: [0, 2, 3]
            .into_iter()
            .enumerate()
            .map(|(group, edge)| scarlett_flow::engine::Choice {
                group: group as u32,
                edge: Some(EdgeId::new(edge)),
                draw: None,
                reason: None,
                blocked: false,
            })
            .collect(),
    }
}

fn before_sibling_route(
    fill_log: bool,
) -> Result<(scarlett_flow::engine::State, FiringId, usize), String> {
    let mut graph = graph();
    graph.nodes[2].condition = Some("false".to_owned());
    graph.nodes[0].max_firings = 2;
    graph.nodes[0].condition = Some("generation == 0".to_owned());
    graph.nodes[0].groups.extend([
        Group::first(vec![EdgeId::new(2)]),
        Group::first(vec![EdgeId::new(3)]),
    ]);
    graph
        .edges
        .push(Edge::new(EdgeId::new(2), NodeId::new(0), NodeId::new(2)));
    let mut back = Edge::new(EdgeId::new(3), NodeId::new(0), NodeId::new(0));
    back.back = true;
    graph.edges.push(back);
    let checked = check(graph).map_err(|issues| format!("fixture graph rejected: {issues:?}"))?;
    let mut state = start(checked);
    let mut records = 0usize;
    let (next, out) = event(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    state = next;
    records += out.records.len();
    let (next, out) = event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    records += out.records.len();
    let firing = match out.commands.as_slice() {
        [Command::Admit {
            firing: Some(firing),
            attempt: 1,
        }] => *firing,
        commands => return Err(format!("unexpected admission commands: {commands:?}")),
    };
    let (next, out) = event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    state = next;
    records += out.records.len();
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: actual, node, .. } if *actual == firing && *node == NodeId::new(0))) {
        return Err(format!("unexpected start commands: {:?}", out.commands));
    }
    let (next, out) = event(state, Event::StepStarted { firing, attempt: 1 });
    state = next;
    records += out.records.len();
    while fill_log && records + 4 <= scarlett_flow::limits::MAX_LOG_RECORDS {
        let (next, out) = event(
            state,
            Event::Progress {
                firing,
                attempt: 1,
                value: json!(null),
            },
        );
        if out.records.len() != 1
            || out
                .commands
                .iter()
                .any(|command| matches!(command, Command::Finish { .. } | Command::Start { .. }))
        {
            return Err(format!("unexpected progress frontier output: {out:?}"));
        }
        state = next;
        records += out.records.len();
    }
    if fill_log && records != scarlett_flow::limits::MAX_LOG_RECORDS - 3 {
        return Err(format!("unexpected pre-finish record count: {records}"));
    }
    let mut outcome = Outcome::new(Status::Success, json!({"items": [0, 1, 2, 3]}));
    outcome.kv.insert("retained".to_owned(), json!(42));
    let (next, out) = event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome,
        },
    );
    state = next;
    records += out.records.len();
    if out.records.len() != 1 {
        return Err(format!("unexpected finish records: {:?}", out.records));
    }
    Ok((state, firing, records))
}

#[test]
fn fanout_route_completes_skipped_siblings_when_growth_fits() -> Result<(), String> {
    let (state, firing, _) = before_sibling_route(false)?;
    let (state, out) = event(state, sibling_route(firing));
    assert!(out
        .records
        .iter()
        .any(|r| matches!(r, Record::Expanded { .. })));
    assert!(state
        .completions()
        .map(|(node, generation, _, outcome)| (node, generation, outcome.status))
        .eq([
            (NodeId::new(0), 0, Status::Success),
            (NodeId::new(2), 0, Status::Skipped),
            (NodeId::new(0), 1, Status::Skipped),
        ]));
    Ok(())
}

#[test]
fn fanout_route_quota_retains_host_and_limit_without_growth() -> Result<(), String> {
    let (state, firing, records) = before_sibling_route(true)?;
    let before = state.live().counters();
    let before_nodes = state.live().graph().nodes.len();
    let (state, out) = event(state, sibling_route(firing));
    assert!(state.result(NodeId::new(2)).is_none());
    assert!(state.result_outcome(NodeId::new(2)).is_none());
    let trigger = state.result(NodeId::new(0)).ok_or("missing prior result")?;
    assert_eq!(trigger.status, Status::Success);
    assert_eq!(trigger.generation, 0);
    assert_eq!(trigger.attempts, 1);
    assert_eq!(trigger.output.as_ref(), &json!({"items": [0, 1, 2, 3]}));
    let prior = state
        .result_outcome(NodeId::new(0))
        .ok_or("missing prior outcome")?;
    assert_eq!(prior.status, Status::Success);
    assert_eq!(state.kv(), &prior.kv);
    assert_eq!(state.kv().get("retained"), Some(&json!(42)));
    assert!(state.completions().eq([(NodeId::new(0), 0, 1, prior)]));
    if records + out.records.len() != scarlett_flow::limits::MAX_LOG_RECORDS
        || out.records.as_slice()
            != [
                Record::Host(sibling_route(firing)),
                Record::Error(ErrorKind::Limit),
            ]
        || state.live().counters() != before
        || state.live().graph().nodes.len() != before_nodes
        || !(0..3).all(|node| state.live().active(NodeId::new(node)))
        || out
            .records
            .iter()
            .any(|record| matches!(record, Record::Expanded { .. }))
        || out
            .commands
            .iter()
            .any(|command| matches!(command, Command::Admit { .. } | Command::Start { .. }))
        || out.commands
            != vec![
                Command::Release(ScopeId::new(0)),
                Command::Finish {
                    status: scarlett_flow::engine::RunStatus::Failed,
                    restart: None,
                    never_ran: vec![NodeId::new(1), NodeId::new(2)],
                },
            ]
        || state.status() != scarlett_flow::engine::RunStatus::Failed
    {
        return Err(format!(
            "unexpected quota fallback: records={records}, out={out:?}"
        ));
    }
    Ok(())
}
