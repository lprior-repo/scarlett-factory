use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;

fn graph(condition: Option<&str>) -> Graph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut guarded = Node::new("guarded");
    guarded.condition = condition.map(str::to_owned);
    let edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    Graph {
        nodes: vec![source, guarded],
        edges: vec![edge],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn apply_event(state: State, event: Event) -> (State, Out) {
    scarlett_flow::engine::apply(state, event, Out::default())
}

#[test]
fn failure_input_wins_over_skipped_and_success_inputs() -> Result<(), String> {
    let mut sources = vec![
        Node::new("failure"),
        Node::new("skipped"),
        Node::new("success"),
    ];
    for (index, source) in sources.iter_mut().enumerate() {
        source.groups = vec![Group::first(vec![EdgeId::new(index as u32)])];
    }
    let mut guarded = Node::new("guarded");
    guarded.join = Join::All;
    guarded.condition = Some("status == 'failure'".to_owned());
    let graph = Graph {
        nodes: [sources, vec![guarded]].concat(),
        edges: (0..3)
            .map(|index| Edge::new(EdgeId::new(index), NodeId::new(index), NodeId::new(3)))
            .collect(),
        scopes: vec![Scope::default()],
        entries: (0..3).map(NodeId::new).collect(),
        finish: None,
    };
    let checked = match check(graph) {
        Ok(value) => value,
        Err(issues) => return Err(format!("graph rejected: {issues:?}")),
    };
    let (mut state, _) = apply_event(
        start(checked),
        Event::Started {
            context: json!({}),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (next, _) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    state = next;
    for source in 0..3 {
        let id = FiringId::new(source + 1);
        let (next, admitted) = apply_event(
            state,
            Event::Admitted {
                firing: Some(id),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        state = next;
        if !admitted.commands.iter().any(
            |command| matches!(command, Command::Start { firing, attempt: 1, .. } if *firing == id),
        ) {
            return Err(format!("source firing {} was not started", id.get()));
        }
        let (next, _) = apply_event(
            state,
            Event::StepStarted {
                firing: id,
                attempt: 1,
            },
        );
        let status = [Status::Failure, Status::Skipped, Status::Success][source as usize];
        let payload = json!({"status": status.as_str(), "source": source});
        let (next, _) = apply_event(
            next,
            Event::Finished {
                firing: id,
                attempt: 1,
                outcome: Outcome::new(status, payload),
            },
        );
        let (next, routed) = apply_event(
            next,
            Event::Routed {
                firing: id,
                attempt: 1,
                choices: vec![Choice {
                    group: 0,
                    edge: Some(EdgeId::new(source)),
                    draw: None,
                    reason: None,
                    blocked: false,
                }],
            },
        );
        if routed
            .records
            .iter()
            .any(|record| matches!(record, Record::Error(_)))
        {
            return Err(format!("source firing {} routing failed", id.get()));
        }
        state = next;
    }
    let (state, admitted) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(4)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    if admitted
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_)))
    {
        return Err("guarded firing admission failed".to_owned());
    }
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(4),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(4),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"guard": "passed"})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(4),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    if out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_)))
    {
        return Err("guarded firing routing failed".to_owned());
    }
    assert_eq!(
        state.result(NodeId::new(3)).map(|result| result.status),
        Some(Status::Success)
    );
    assert_eq!(
        state
            .result(NodeId::new(3))
            .map(|result| result.output.clone()),
        Some(json!({"guard": "passed"}))
    );
    Ok(())
}

#[test]
fn input_payload_reaches_the_guard_and_preserves_terminal_success() -> Result<(), String> {
    let checked = match check(graph(Some("input.kind == 'go'"))) {
        Ok(value) => value,
        Err(issues) => return Err(format!("graph rejected: {issues:?}")),
    };
    let state = start(checked);
    let (state, out) = apply_event(
        state,
        Event::Started {
            context: json!({"kind": "go"}),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    assert_eq!(out.records.len(), 1);
    assert!(matches!(
        out.records[0],
        Record::Host(Event::Started { .. })
    ));
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: None,
            attempt: 0
        }
    )));

    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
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
            outcome: Outcome::new(Status::Success, json!({"kind": "go"})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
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
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(2),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"done": true})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Success)
    );
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}

#[test]
fn false_expression_guard_emits_skipped_with_exact_input_payload() -> Result<(), String> {
    let checked = match check(graph(Some("input.kind == 'stop'"))) {
        Ok(value) => value,
        Err(issues) => return Err(format!("graph rejected: {issues:?}")),
    };
    let state = start(checked);
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: json!({}),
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
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, attempt: 1, .. } if *firing == FiringId::new(1))));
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
            outcome: Outcome::new(Status::Success, json!({"kind": "go"})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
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
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Skipped)
    );
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| result.output.clone()),
        Some(json!(null))
    );
    Ok(())
}

#[test]
fn status_input_from_non_current_attempt_is_ignored() -> Result<(), String> {
    let checked = match check(graph(None)) {
        Ok(value) => value,
        Err(issues) => return Err(format!("graph rejected: {issues:?}")),
    };
    let state = start(checked);
    let (state, _) = apply_event(
        state,
        Event::Started {
            context: json!({}),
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
    let (state, stale) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 0,
            outcome: Outcome::new(Status::Failure, json!({"stale": true})),
        },
    );
    assert!(
        stale.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"current": true})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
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
    assert!(
        out.records
            .iter()
            .all(|record| !matches!(record, Record::Error(_)))
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Success)
    );
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| result.output.clone()),
        Some(json!({"current": true}))
    );
    Ok(())
}
