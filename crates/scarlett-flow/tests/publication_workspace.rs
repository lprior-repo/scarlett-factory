use scarlett_flow::engine::{Admission, Choice, Outcome, RunStatus, Status};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Scope, ScopeId};
use scarlett_flow::{Command, Event, Out, apply, check, start};
use serde_json::json;
use std::collections::VecDeque;
use std::rc::Rc;

#[test]
fn pending_publication_keeps_other_workspace_until_delivery() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.scopes.push(Scope { name: "work".into(), parent: Some(ScopeId::new(0)) });
    let mut root = Node::new("root");
    root.groups = vec![Group::first(vec![EdgeId::new(0)]), Group::first(vec![EdgeId::new(1)])];
    graph.nodes.push(root);
    let mut work = Node::new("work");
    work.scope = ScopeId::new(1);
    graph.nodes.push(work);
    let mut publish = Node::new("publish");
    publish.kind = "publish".into();
    graph.nodes.push(publish);
    graph.edges.push(Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)));
    graph.edges.push(Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)));
    graph.entries.push(NodeId::new(0));
    let checked = check(graph).map_err(|errors| format!("{errors:?}"))?;
    let mut state = start(checked);
    let mut events = VecDeque::from([Event::Started {
        context: Rc::new(json!({})), entry: None, execution: 1, max_executions: 1,
    }]);
    let mut pending = None;
    let mut released = false;
    while let Some(event) = events.pop_front() {
        let (next, mut out) = apply(state, event, Out::default());
        state = next;
        for command in out.commands.drain(..) {
            match command {
                Command::Admit { firing, attempt } => events.push_back(Event::Admitted { firing, attempt, decision: Admission::Admit }),
                Command::Acquire(scope) => events.push_back(Event::Acquired(scope)),
                Command::Start { firing, node, attempt, .. } => {
                    events.push_back(Event::StepStarted { firing, attempt });
                    if node == NodeId::new(2) {
                        pending = Some((firing, attempt));
                    } else {
                        events.push_back(Event::Finished { firing, attempt, outcome: Outcome::new(Status::Success, json!(null)) });
                    }
                }
                Command::Resolve { firing, attempt, groups, .. } => {
                    let choices = groups.into_iter().map(|group| Choice {
                        group: group.group, edge: group.candidates.first().map(|edge| edge.edge),
                        blocked: false, draw: None, reason: None,
                    }).collect();
                    events.push_back(Event::Routed { firing, attempt, choices });
                }
                Command::Release(scope) if scope == ScopeId::new(1) => released = true,
                Command::Release(_) | Command::Finish { .. } => {}
                other => return Err(format!("unexpected command: {other:?}")),
            }
        }
    }
    let (firing, attempt) = pending.ok_or("publication did not start")?;
    assert!(!released);
    assert!(!state.finished());
    assert!(state.held().any(|scope| scope == ScopeId::new(1)));
    let (next, out) = apply(state, Event::Finished {
        firing, attempt, outcome: Outcome::new(Status::Success, json!({"commit": "confirmed"})),
    }, Out::default());
    let (state, out) = apply(next, Event::Routed { firing, attempt, choices: Vec::new() }, out);
    assert!(out.commands.iter().any(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(1))));
    assert_eq!(state.status(), RunStatus::Success);
    Ok(())
}
