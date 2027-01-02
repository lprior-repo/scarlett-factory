use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn checked() -> Result<CheckedGraph, String> {
    let mut worker = Node::new("worker");
    worker.cancel_group = Some("workers".to_owned());
    worker.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut cleanup = Node::new("cleanup");
    cleanup.run_on_cancel = true;
    cleanup.cancel_group = Some("workers".to_owned());
    cleanup.condition = Some("scope_cancelled".to_owned());
    cleanup.config = Rc::new(json!({"cancelled": "${{ scope_cancelled }}"}));
    let ordinary = Node::new("ordinary");
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![worker, cleanup, ordinary],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("scope cleanup graph rejected: {issues:?}"))
}

#[test]
fn cancelled_named_group_runs_guarded_cleanup_with_scope_config() -> Result<(), String> {
    let (mut state, _) = apply(
        start(checked()?),
        Event::Started {
            context: Rc::new(json!({"request":"cleanup"})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
        Out::default(),
    );
    (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (next, out) = apply(
        state,
        Event::Cancel(Target::Group("workers".to_owned())),
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Control {
            firing: FiringId::new(1),
            control: Control::Cancel
        }]
    );
    let (state, _) = apply(
        next,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Cancelled, json!(null)),
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![
                Choice {
                    group: 0,
                    edge: Some(EdgeId::new(0)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
                Choice {
                    group: 1,
                    edge: Some(EdgeId::new(1)),
                    draw: None,
                    reason: None,
                    blocked: false,
                },
            ],
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), attempt: 1 } if *id == FiringId::new(2))));
    assert!(!out.commands.iter().any(|command| matches!(command, Command::Admit { firing: Some(id), .. } if *id == FiringId::new(3))));
    let (_, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(|command| matches!(command, Command::Start { firing, node, config, .. } if *firing == FiringId::new(2) && *node == NodeId::new(1) && **config == json!({"cancelled": true}))));
    Ok(())
}
