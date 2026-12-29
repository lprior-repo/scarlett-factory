use scarlett_flow::check::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, Graph, Group, Node, NodeId, ScopeId};
use scarlett_flow::ids::{EdgeId, FiringId};
use serde_json::json;
use std::rc::Rc;

fn cleanup_graph(
    condition: &str,
) -> Result<scarlett_flow::CheckedGraph, Vec<scarlett_flow::Issue>> {
    let mut graph = Graph::default();
    let mut cleanup = Node::new("cleanup");
    cleanup.condition = Some(condition.to_owned());
    cleanup.run_on_cancel = true;
    graph.nodes = vec![Node::new("work"), cleanup];
    graph.edges = vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))];
    graph.nodes[0].groups = vec![Group::first(vec![EdgeId::new(0)])];
    graph.entries = vec![NodeId::new(0)];
    check(graph)
}

fn checked(condition: &str) -> Result<scarlett_flow::CheckedGraph, String> {
    cleanup_graph(condition).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn started(state: State, out: Out) -> (State, Out) {
    apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: Some(NodeId::new(0)),
            execution: 0,
            max_executions: 32,
        },
        out,
    )
}

fn no_errors(out: &Out) -> Result<(), String> {
    if out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(_)))
    {
        return Err(format!("unexpected error records: {:?}", out.records));
    }
    Ok(())
}

#[test]
fn cancelled_cleanup_with_false_condition_is_cancelled_not_skipped() -> Result<(), String> {
    let (state, out) = started(start(checked("false")?), Out::default());
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(0)), out);
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(state, Event::Cancel(Target::Root), out);
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("work-result")),
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(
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
        out,
    );
    no_errors(&out)?;
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| result.status),
        Some(Status::Cancelled)
    );
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Resolve { firing, attempt: 1, .. } if *firing == FiringId::new(2))));
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(_),
            ..
        }
    )));
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![],
        },
        out,
    );
    no_errors(&out)?;
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0)))
    );
    assert_eq!(state.status(), RunStatus::Cancelled);
    assert!(state.finished());
    Ok(())
}

#[test]
fn cancelled_cleanup_condition_can_read_scope_cancelled() -> Result<(), String> {
    let (state, out) = started(start(checked("scope_cancelled")?), Out::default());
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(0)), out);
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(state, Event::Cancel(Target::Root), out);
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value": 7})),
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(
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
        out,
    );
    no_errors(&out)?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(2)),
            attempt: 1
        }]
    );
    let (_state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, inputs, config, .. } if *firing == FiringId::new(2) && *node == NodeId::new(1) && inputs.len() == 1 && *inputs[0].payload == json!({"value": 7}) && **config == json!({}))));
    Ok(())
}

#[test]
fn cancelled_cleanup_with_true_condition_starts_at_boundary() -> Result<(), String> {
    let (state, out) = started(start(checked("true")?), Out::default());
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(state, Event::Acquired(ScopeId::new(0)), out);
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(state, Event::Cancel(Target::Root), out);
    no_errors(&out)?;
    let (state, out) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("work-result")),
        },
        out,
    );
    no_errors(&out)?;
    let (state, out) = apply(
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
        out,
    );
    no_errors(&out)?;
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(2)),
            attempt: 1
        }]
    );
    let (_state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        out,
    );
    no_errors(&out)?;
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, inputs, config, .. } if *firing == FiringId::new(2) && *node == NodeId::new(1) && inputs.len() == 1 && *inputs[0].payload == json!("work-result") && **config == json!({}))));
    Ok(())
}
