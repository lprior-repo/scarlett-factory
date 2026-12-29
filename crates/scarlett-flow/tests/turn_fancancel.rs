use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Fanout, Graph, Group, Join, Node, NodeId};
use scarlett_flow::ids::{EdgeId, FiringId};
use serde_json::json;

fn checked() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    let mut source = Node::new("source");
    source.join = Join::Any;
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut fan = Node::new("fan");
    fan.join = Join::Any;
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: Some(NodeId::new(3)),
        max_parallel: 1,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut body = Node::new("body");
    body.join = Join::Any;
    body.groups = vec![Group::first(vec![EdgeId::new(2)])];
    let mut finish = Node::new("finish");
    finish.join = Join::Any;
    graph.nodes = vec![source, fan, body, finish];
    graph.edges = vec![
        Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
        Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2)),
        Edge::new(EdgeId::new(2), NodeId::new(2), NodeId::new(3)),
    ];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(3));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn root_kill_does_not_promote_parked_fan_copies() -> Result<(), String> {
    let (state, _) = apply_event(
        start(checked()?),
        Event::Started {
            context: std::rc::Rc::new(json!({"params": {"items": ["a", "b", "c"]}})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let source = FiringId::new(1);
    let (state, source_start) = apply_event(
        state,
        Event::Admitted {
            firing: Some(source),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !source_start.commands.iter().any(|command| matches!(command, Command::Start { firing, node, .. } if *firing == source && *node == NodeId::new(0))) {
        return Err(format!("source start missing: {:?}", source_start.commands));
    }
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: source,
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: source,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
    );
    let (state, expanded) = apply_event(
        state,
        Event::Routed {
            firing: source,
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
    let admitted_copies = expanded
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id), ..
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    let [copy] = admitted_copies.as_slice() else {
        return Err(format!(
            "expected exactly one fan copy admission: {:?}",
            expanded.commands
        ));
    };
    if expanded
        .records
        .iter()
        .all(|record| !matches!(record, Record::Expanded { node, .. } if *node == NodeId::new(1)))
    {
        return Err(format!("fan expansion missing: {:?}", expanded.records));
    }
    let (state, started) = apply_event(
        state,
        Event::Admitted {
            firing: Some(*copy),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !started
        .commands
        .iter()
        .any(|command| matches!(command, Command::Start { firing, .. } if *firing == *copy))
    {
        return Err(format!("active copy start missing: {:?}", started.commands));
    }
    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    if !killed.commands.iter().any(|command| matches!(command, Command::Control { firing, control: Control::Kill } if *firing == *copy)) {
        return Err(format!("active copy kill missing: {:?}", killed.commands));
    }
    if killed.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(id), .. } if *id != *copy)
            || matches!(command, Command::Start { firing, .. } if *firing != *copy)
    }) {
        return Err(format!(
            "parked copy promoted on root kill: {:?}",
            killed.commands
        ));
    }
    let (state, acknowledged) = apply_event(
        state,
        Event::StepStarted {
            firing: *copy,
            attempt: 1,
        },
    );
    if !acknowledged.commands.is_empty() {
        return Err(format!(
            "killed copy acknowledgement emitted work: {:?}",
            acknowledged.commands
        ));
    }
    let (state, completion) = apply_event(
        state,
        Event::Finished {
            firing: *copy,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("late")),
        },
    );
    if completion.commands.iter().any(|command| {
        matches!(
            command,
            Command::Admit {
                firing: Some(_),
                ..
            } | Command::Start { .. }
        )
    }) {
        return Err(format!(
            "parked copy promoted after root kill: {:?}",
            completion.commands
        ));
    }
    if completion
        .records
        .iter()
        .any(|record| matches!(record, Record::Expanded { copies, .. } if !copies.is_empty()))
    {
        return Err(format!(
            "parked copies expanded after root kill: {:?}",
            completion.records
        ));
    }
    if !state.finished() || state.status() != RunStatus::Cancelled {
        return Err(format!(
            "root kill left parked work hanging: {:?}",
            state.status()
        ));
    }
    Ok(())
}
