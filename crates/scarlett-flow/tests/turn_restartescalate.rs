use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, Event, Out, Outcome, Record, RunStatus, Status, Target, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn restart_graph() -> Graph {
    let mut first = Node::new("first");
    first.join = Join::Any;
    let mut second = Node::new("second");
    second.join = Join::Any;
    let mut restart = Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(0));
    restart.restart = true;
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("root"), first, second],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
            restart,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    graph.nodes[0].groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    graph.nodes[1].groups = vec![Group::first(vec![EdgeId::new(2)])];
    graph
}

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

fn started(
    state: scarlett_flow::engine::State,
    firing: FiringId,
    node: NodeId,
) -> Result<scarlett_flow::engine::State, String> {
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if !out.commands.iter().any(|command| matches!(command, Command::Start { firing: id, node: target, .. } if *id == firing && *target == node)) {
        return Err(format!("missing start for {firing:?} at {node:?}"));
    }
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    Ok(state)
}

#[test]
fn restart_escalates_cancel_to_one_kill_and_finishes_cancelled() -> Result<(), String> {
    let checked =
        check(restart_graph()).map_err(|issues| format!("checker rejected graph: {issues:?}"))?;
    let state = start(checked);
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: Rc::new(json!({"run": 17})),
            entry: None,
            execution: 0,
            max_executions: 2,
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
    let (state, _) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"root": true})),
        },
    );
    let (state, routed) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                scarlett_flow::engine::Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                scarlett_flow::engine::Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
    );
    if routed
        .commands
        .iter()
        .any(|command| matches!(command, Command::Finish { .. }))
    {
        return Err("root finished before sibling work was acknowledged".to_owned());
    }
    let state = started(state, FiringId::new(2), NodeId::new(1))?;
    let state = started(state, FiringId::new(3), NodeId::new(2))?;
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"restart": true})),
        },
    );
    let (state, restart) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![scarlett_flow::engine::Choice {
                group: 0,
                edge: Some(EdgeId::new(2)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
    );
    let cancels = restart.commands.iter().filter(|command| matches!(command, Command::Control { firing, control: scarlett_flow::engine::Control::Cancel } if *firing == FiringId::new(3))).count();
    if cancels != 1 {
        return Err(format!("expected one Cancel, got {cancels}"));
    }
    if restart.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve { .. } | Command::Admit { .. } | Command::Start { .. }
        )
    }) {
        return Err("restart routed after cancellation".to_owned());
    }

    let (state, killed) = apply_event(state, Event::Kill(Target::Root));
    let kills = killed.commands.iter().filter(|command| matches!(command, Command::Control { firing, control: scarlett_flow::engine::Control::Kill } if *firing == FiringId::new(3))).count();
    if kills != 1 {
        return Err(format!("expected one Kill, got {kills}"));
    }
    let (state, repeated) = apply_event(state, Event::Kill(Target::Root));
    let repeated_kills = repeated.commands.iter().filter(|command| {
        matches!(command, Command::Control { firing, control: scarlett_flow::engine::Control::Kill } if *firing == FiringId::new(3))
    }).count();
    if repeated_kills != 1 {
        return Err(format!(
            "expected one repeated Kill for firing 3, got {repeated_kills}"
        ));
    }
    if repeated.commands.iter().any(|command| {
        matches!(command, Command::Control { firing, control: scarlett_flow::engine::Control::Kill } if *firing != FiringId::new(3))
    }) {
        return Err("repeated Kill targeted the wrong firing".to_owned());
    }

    let (state, finished) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"actual": 42})),
        },
    );
    if finished.commands.iter().any(|command| {
        matches!(
            command,
            Command::Resolve { .. } | Command::Admit { .. } | Command::Start { .. }
        )
    }) {
        return Err("killed sibling routed or restarted".to_owned());
    }
    if !finished
        .commands
        .iter()
        .any(|command| matches!(command, Command::Release(_)))
    {
        return Err("scope was not released".to_owned());
    }
    if !finished.commands.iter().any(|command| {
        matches!(
            command,
            Command::Finish {
                status: RunStatus::Cancelled,
                restart: None,
                ..
            }
        )
    }) {
        return Err("run did not finish cancelled without restart".to_owned());
    }
    if state.status() != RunStatus::Cancelled || !state.finished() {
        return Err("state did not finish cancelled".to_owned());
    }
    let result = state
        .result(NodeId::new(2))
        .ok_or_else(|| "missing sibling result".to_owned())?;
    if &*result.output != &json!({"actual": 42}) {
        return Err(format!(
            "sibling output was not preserved: {:?}",
            result.output
        ));
    }
    if finished
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { .. } | Record::Applied { .. }))
    {
        return Err("late finish emitted route records".to_owned());
    }
    Ok(())
}
