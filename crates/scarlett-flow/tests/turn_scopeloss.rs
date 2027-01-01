use scarlett_flow::{
    check,
    engine::*,
    graph::{Graph, Node, NodeId, Scope},
    ids::{FiringId, ScopeId},
};
use serde_json::json;
use std::rc::Rc;

fn graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut a = Node::new("a");
    a.scope = ScopeId::new(1);
    let mut b = Node::new("b");
    b.scope = ScopeId::new(1);
    let mut c = Node::new("c");
    c.scope = ScopeId::new(0);
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![a, b, c],
        edges: vec![],
        scopes: vec![
            Scope::default(),
            Scope {
                name: "child".to_owned(),
                parent: Some(ScopeId::new(0)),
            },
        ],
        entries: vec![NodeId::new(0), NodeId::new(1), NodeId::new(2)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|e| format!("{e:?}"))
}
fn boot() -> Result<State, String> {
    Ok(apply(
        start(graph()?),
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    )
    .0)
}
fn admit(s: State, id: u32) -> State {
    apply(
        s,
        Event::Admitted {
            firing: Some(FiringId::new(id)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    )
    .0
}
#[test]
fn failed_scope_is_informational_before_step_started_and_all_workers_finish() -> Result<(), String>
{
    let s = boot()?;
    let (s, out) = apply(
        s,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands
            .iter()
            .filter_map(|c| match c {
                Command::Admit {
                    firing: Some(id), ..
                } => Some(*id),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![FiringId::new(1), FiringId::new(2), FiringId::new(3)]
    );
    let s = admit(admit(admit(s, 1), 2), 3);
    let (s, out) = apply(s, Event::ScopeFailed(ScopeId::new(1)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(1)))]
    );
    assert!(out.commands.is_empty());
    assert!(s.errors().is_empty());
    assert_eq!(s.result(NodeId::new(0)), None);
    assert_eq!(s.result(NodeId::new(1)), None);
    assert_eq!(s.result(NodeId::new(2)), None);

    let mut s = s;
    for id in [1, 2, 3] {
        let (next, out) = apply(
            s,
            Event::StepStarted {
                firing: FiringId::new(id),
                attempt: 1,
            },
            Out::default(),
        );
        assert!(out.commands.is_empty());
        s = next;
    }
    for (id, output) in [(1, json!("a")), (2, json!("b")), (3, json!("c"))] {
        let (next, out) = apply(
            s,
            Event::Finished {
                firing: FiringId::new(id),
                attempt: 1,
                outcome: Outcome::new(Status::Success, output),
            },
            Out::default(),
        );
        assert!(out.commands.iter().any(|command| {
            matches!(command, Command::Resolve { firing, groups, .. }
                if *firing == FiringId::new(id) && groups.is_empty())
        }));
        let (next, out) = apply(
            next,
            Event::Routed {
                firing: FiringId::new(id),
                attempt: 1,
                choices: vec![],
            },
            Out::default(),
        );
        assert!(out
            .commands
            .iter()
            .all(|command| { !matches!(command, Command::Start { .. } | Command::Acquire(_)) }));
        s = next;
    }
    assert_eq!(
        s.result(NodeId::new(0)).map(|r| r.status),
        Some(Status::Success)
    );
    assert_eq!(
        s.result(NodeId::new(1)).map(|r| r.status),
        Some(Status::Success)
    );
    assert_eq!(
        s.result(NodeId::new(2)).map(|r| r.status),
        Some(Status::Success)
    );
    assert_eq!(s.status(), RunStatus::Success);
    Ok(())
}

#[test]
fn scope_failure_after_step_started_is_log_only_and_workers_finish() -> Result<(), String> {
    let s = boot()?;
    let (s, _) = apply(
        s,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let s = admit(admit(admit(s, 1), 2), 3);
    let (s, _) = apply(
        s,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (s, _) = apply(
        s,
        Event::StepStarted {
            firing: FiringId::new(2),
            attempt: 1,
        },
        Out::default(),
    );
    let (s, out) = apply(s, Event::ScopeFailed(ScopeId::new(1)), Out::default());
    assert_eq!(
        out.records,
        vec![Record::Host(Event::ScopeFailed(ScopeId::new(1)))]
    );
    assert!(out.commands.is_empty());
    assert!(s.errors().is_empty());
    assert!(s.held().any(|scope| scope == ScopeId::new(1)));
    assert_eq!(s.result(NodeId::new(0)), None);
    assert_eq!(s.result(NodeId::new(1)), None);
    assert_eq!(s.result(NodeId::new(2)), None);

    let mut s = s;
    for (id, output) in [
        (1, json!({"worker": "live"})),
        (2, json!({"sibling": "live"})),
        (3, json!({"separate": "scope"})),
    ] {
        let (next, out) = apply(
            s,
            Event::Finished {
                firing: FiringId::new(id),
                attempt: 1,
                outcome: Outcome::new(Status::Success, output),
            },
            Out::default(),
        );
        assert!(out.commands.iter().any(|command| {
            matches!(command, Command::Resolve { firing, groups, .. }
                if *firing == FiringId::new(id) && groups.is_empty())
        }));
        let (next, routed_out) = apply(
            next,
            Event::Routed {
                firing: FiringId::new(id),
                attempt: 1,
                choices: vec![],
            },
            Out::default(),
        );
        assert!(routed_out
            .commands
            .iter()
            .all(|command| { !matches!(command, Command::Start { .. } | Command::Acquire(_)) }));
        if id == 1 {
            assert!(next.held().any(|scope| scope == ScopeId::new(1)));
        }
        if id == 2 {
            assert!(!next.held().any(|scope| scope == ScopeId::new(1)));
        }
        s = next;
    }
    assert_eq!(
        s.result(NodeId::new(0)).map(|r| r.status),
        Some(Status::Success)
    );
    assert_eq!(
        s.result(NodeId::new(1)).map(|r| r.status),
        Some(Status::Success)
    );
    assert_eq!(
        s.result(NodeId::new(2)).map(|r| r.status),
        Some(Status::Success)
    );
    assert_eq!(
        s.held().filter(|scope| *scope == ScopeId::new(1)).count(),
        0
    );
    assert_eq!(s.status(), RunStatus::Success);
    Ok(())
}
