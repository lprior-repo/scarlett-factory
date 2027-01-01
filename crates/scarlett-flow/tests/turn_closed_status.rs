use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::{Value, json};
use std::rc::Rc;

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
}

fn admit(state: State, firing: FiringId) -> (State, Out) {
    apply_event(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
    )
}

fn finish_and_route(
    state: State,
    firing: FiringId,
    status: Status,
    output: Value,
    edge: EdgeId,
) -> (State, Out) {
    let (state, _) = apply_event(state, Event::StepStarted { firing, attempt: 1 });
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(status, output),
        },
    );
    apply_event(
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
    )
}

#[test]
fn closed_tolerated_failure_keeps_failure_status_and_mapped_payload_for_late_sibling_join()
-> Result<(), String> {
    let mut failed = Node::new("failed");
    failed.tolerates_failure = true;
    failed.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut succeeded = Node::new("succeeded");
    succeeded.groups = vec![Group::first(vec![EdgeId::new(1)])];
    let mut sink = Node::new("sink");
    sink.join = Join::All;
    sink.config = Rc::new(json!({
        "pre_run_status": "${{ status }}",
        "first_payload": "${{ inputs[0] }}",
        "second_payload": "${{ inputs[1] }}"
    }));
    let mut failed_edge = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(2));
    failed_edge.map = Some("${{ {source: output.source, reason: output.reason} }}".to_owned());
    let mut succeeded_edge = Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2));
    succeeded_edge.map = Some("${{ {source: output.source, value: output.value} }}".to_owned());
    let checked = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![failed, succeeded, sink],
        edges: vec![failed_edge, succeeded_edge],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0), NodeId::new(1)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))?;

    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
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
    let (state, failed_admit) = admit(state, FiringId::new(1));
    assert!(failed_admit.commands.iter().any(
        |command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(1) && *node == NodeId::new(0))
    ));
    let failed_output = json!({"source":"failed", "reason":"known"});
    let (state, failed_out) = finish_and_route(
        state,
        FiringId::new(1),
        Status::Failure,
        failed_output,
        EdgeId::new(0),
    );
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| result.status),
        Some(Status::Failure)
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert!(!failed_out.commands.iter().any(
        |command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))
    ));

    let (state, succeeded_admit) = admit(state, FiringId::new(2));
    assert!(succeeded_admit.commands.iter().any(
        |command| matches!(command, Command::Start { firing, node, .. } if *firing == FiringId::new(2) && *node == NodeId::new(1))
    ));
    let succeeded_output = json!({"source":"succeeded", "value":42});
    let (state, succeeded_out) = finish_and_route(
        state,
        FiringId::new(2),
        Status::Success,
        succeeded_output,
        EdgeId::new(1),
    );
    assert!(succeeded_out.commands.iter().any(
        |command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))
    ));

    let (state, sink_admit) = admit(state, FiringId::new(3));
    let (sink_config, sink_inputs) = sink_admit
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Start {
                firing,
                node,
                config,
                inputs,
                ..
            } if *firing == FiringId::new(3) && *node == NodeId::new(2) => {
                Some((config, inputs))
            }
            _ => None,
        })
        .ok_or_else(|| "sink start command missing".to_owned())?;
    assert_eq!(sink_config["pre_run_status"], json!("failure"));
    assert_eq!(sink_config["first_payload"]["source"], json!("failed"));
    assert_eq!(sink_config["first_payload"]["reason"], json!("known"));
    assert_eq!(sink_config["second_payload"]["source"], json!("succeeded"));
    assert_eq!(sink_config["second_payload"]["value"], json!(42));
    assert_eq!(sink_inputs.len(), 2);
    assert_eq!(
        &*sink_inputs[0].payload,
        &json!({"source":"failed", "reason":"known"})
    );
    assert_eq!(
        &*sink_inputs[1].payload,
        &json!({"source":"succeeded", "value":42})
    );

    let (state, _) = apply_event(
        state,
        Event::StepStarted {
            firing: FiringId::new(3),
            attempt: 1,
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Finished {
            firing: FiringId::new(3),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"sink":"done"})),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(3),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Finish {
            status: RunStatus::Success,
            ..
        }
    )));
    assert!(state
        .result(NodeId::new(0))
        .is_some_and(|result| *result.output == json!({"source":"failed", "reason":"known"})));
    Ok(())
}

#[test]
fn duplicate_closed_route_submission_is_rejected_after_finish() -> Result<(), String> {
    let checked = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("only")],
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(0)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))?;

    let (state, _) = apply_event(
        start(checked),
        Event::Started {
            context: Rc::new(json!({})),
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
    let (state, _) = admit(state, FiringId::new(1));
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
            outcome: Outcome::new(Status::Success, json!({"done":true})),
        },
    );
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
    );

    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(state.errors(), &[ErrorKind::AfterFinish]);
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Finish { .. }
    )));
    Ok(())
}
