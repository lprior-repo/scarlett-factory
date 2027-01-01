use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph(tolerates_failure: bool) -> scarlett_flow::graph::Graph {
    let mut fan = Node::new("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".into(),
        until: Some(NodeId::new(1)),
        max_parallel: 2,
        fail_fast: true,
    });
    fan.tolerates_failure = tolerates_failure;
    fan.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut finish = Node::new("finish");
    finish.join = Join::Any;
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![fan, finish],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn admitted(graph: Graph) -> Result<(State, Out), String> {
    let checked = check(graph).map_err(|issues| format!("{issues:?}"))?;
    let state = start(checked);
    Ok(apply(
        state,
        Event::Started {
            context: Rc::new(json!({"params": {"items": ["a", "b"]}})),
            entry: None,
            execution: 0,
            max_executions: 32,
        },
        Out::default(),
    ))
}

fn admit_copy(mut state: State, id: FiringId, mut out: Out) -> (State, Out) {
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(id),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    assert!(out
        .commands
        .iter()
        .any(|command| { matches!(command, Command::Start { firing, .. } if *firing == id) }));
    assert!(state.held().any(|scope| scope == ScopeId::new(0)));
    (state, out)
}

#[test]
fn fail_fast_cancels_other_running_copy() -> Result<(), String> {
    let (mut state, mut out) = admitted(graph(false))?;
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let copies: Vec<FiringId> = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(copies.len(), 2);
    let first = copies[0];
    let second = copies[1];
    (state, out) = admit_copy(state, first, out);
    (state, out) = admit_copy(state, second, out);
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
        out,
    );
    let (next_state, next_out) = apply(
        state,
        Event::StepStarted {
            firing: second,
            attempt: 1,
        },
        out,
    );
    out = next_out;
    let (_, next_out) = apply(
        next_state,
        Event::Finished {
            firing: first,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"copy": "a"})),
        },
        out,
    );
    out = next_out;
    let finished = out
        .records
        .iter()
        .position(|record| {
            matches!(
                record,
                Record::Host(Event::Finished { firing, attempt: 1, .. }) if *firing == first
            )
        })
        .ok_or_else(|| "missing finished host record".to_owned())?;
    let fail_fast = out
        .records
        .iter()
        .position(|record| matches!(record, Record::FailFast(node) if *node == NodeId::new(0)))
        .ok_or_else(|| "missing fail-fast record".to_owned())?;
    assert!(finished < fail_fast);
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::Host(Event::Finished { firing, attempt: 1, .. }) if *firing == first))
            .count(),
        1
    );
    assert_eq!(
        out.records
            .iter()
            .filter(|record| matches!(record, Record::FailFast(node) if *node == NodeId::new(0)))
            .count(),
        1
    );
    let cancels: Vec<_> = out
        .commands
        .iter()
        .filter(|command| {
            matches!(command, Command::Control { firing, control: Control::Cancel } if *firing == second)
        })
        .collect();
    assert_eq!(cancels.len(), 1);
    assert_eq!(
        *cancels[0],
        Command::Control {
            firing: second,
            control: Control::Cancel
        }
    );
    Ok(())
}

#[test]
fn failing_child_propagates_failure_to_fan_group() -> Result<(), String> {
    let (mut state, mut out) = admitted(graph(false))?;
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let entries: Vec<NodeId> = out
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, .. } => Some(
                copies
                    .iter()
                    .filter_map(|member| member.first().copied())
                    .collect(),
            ),
            _ => None,
        })
        .ok_or_else(|| "missing expansion record".to_owned())?;
    assert_eq!(entries.len(), 2);
    let copies: Vec<FiringId> = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(copies.len(), 2);
    let first = copies[0];
    let second = copies[1];
    (state, out) = admit_copy(state, first, out);
    (state, out) = admit_copy(state, second, out);
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: second,
            attempt: 1,
        },
        out,
    );
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: first,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"copy": "a"})),
        },
        out,
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: second,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"copy": "b"})),
        },
        out,
    );
    for entry in &entries {
        let result = state
            .result(*entry)
            .ok_or_else(|| "missing failed fan result".to_owned())?;
        assert_eq!(result.status, Status::Failure);
    }
    assert_eq!(state.status(), RunStatus::Failed);
    Ok(())
}

#[test]
fn tolerated_failure_leaves_sibling_running() -> Result<(), String> {
    let (mut state, mut out) = admitted(graph(true))?;
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let entries: Vec<NodeId> = out
        .records
        .iter()
        .find_map(|record| match record {
            Record::Expanded { copies, .. } => Some(
                copies
                    .iter()
                    .filter_map(|member| member.first().copied())
                    .collect(),
            ),
            _ => None,
        })
        .ok_or_else(|| "missing expansion record".to_owned())?;
    let copies: Vec<FiringId> = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(copies.len(), 2);
    let first = copies[0];
    let second = copies[1];
    (state, out) = admit_copy(state, first, out);
    (state, out) = admit_copy(state, second, out);
    (state, out) = apply(
        state,
        Event::StepStarted {
            firing: first,
            attempt: 1,
        },
        out,
    );
    let (next_state, next_out) = apply(
        state,
        Event::StepStarted {
            firing: second,
            attempt: 1,
        },
        out,
    );
    let (state_after_first, out_after_first) = apply(
        next_state,
        Event::Finished {
            firing: first,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!({"copy": "a"})),
        },
        next_out,
    );
    assert!(!out_after_first
        .records
        .iter()
        .any(|record| matches!(record, Record::FailFast(_))));
    assert!(!out_after_first
        .commands
        .iter()
        .any(|command| matches!(command, Command::Control { .. })));
    let first_edge = out_after_first
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { firing, groups, .. } if *firing == first => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .find(|candidate| candidate.target == NodeId::new(1))
                .map(|candidate| candidate.edge),
            _ => None,
        })
        .ok_or_else(|| "missing first physical route".to_owned())?;
    let (state_after_first_route, out_after_first_route) = apply(
        state_after_first,
        Event::Routed {
            firing: first,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(first_edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        out_after_first,
    );
    let downstream = out_after_first_route
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        });
    let (state_after_downstream, out_after_downstream) = if let Some(id) = downstream {
        let (state, out) = admit_copy(state_after_first_route, id, out_after_first_route);
        let (state, out) = apply(
            state,
            Event::StepStarted {
                firing: id,
                attempt: 1,
            },
            out,
        );
        let (state, out) = apply(
            state,
            Event::Finished {
                firing: id,
                attempt: 1,
                outcome: Outcome::new(Status::Success, json!("finish")),
            },
            out,
        );
        apply(
            state,
            Event::Routed {
                firing: id,
                attempt: 1,
                choices: Vec::new(),
            },
            out,
        )
    } else {
        (state_after_first_route, out_after_first_route)
    };
    let (state_after_second, out_after_second) = apply(
        state_after_downstream,
        Event::Finished {
            firing: second,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"copy": "b"})),
        },
        out_after_downstream,
    );
    let second_edge = out_after_second
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { firing, groups, .. } if *firing == second => groups
                .iter()
                .flat_map(|group| group.candidates.iter())
                .find(|candidate| candidate.target == NodeId::new(1))
                .map(|candidate| candidate.edge),
            _ => None,
        })
        .ok_or_else(|| "missing second physical route".to_owned())?;
    let (final_state, final_out) = apply(
        state_after_second,
        Event::Routed {
            firing: second,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(second_edge),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        out_after_second,
    );
    assert_eq!(final_state.result(NodeId::new(0)), None);
    let sibling_result = final_state
        .result(entries[1])
        .ok_or_else(|| "missing successful sibling result".to_owned())?;
    assert_eq!(sibling_result.status, Status::Success);
    assert!(final_state.errors().is_empty());
    assert_eq!(final_state.status(), RunStatus::Success);
    assert!(!final_out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_))));
    assert!(!final_out
        .records
        .iter()
        .any(|record| matches!(record, Record::FailFast(_))));
    assert!(!final_out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Control { .. })));
    Ok(())
}
