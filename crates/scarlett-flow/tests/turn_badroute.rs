use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn graph(rule: Rule) -> Graph {
    let mut graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("choose"), Node::new("left"), Node::new("right")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    graph.edges[0].when = Some("1 == 1".to_owned());
    graph.edges[0].weight = 1;
    graph.edges[1].weight = 1;
    graph.nodes[0].groups = vec![Group {
        tiers: vec![Tier {
            rule,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: false,
    }];
    graph
}

fn awaiting_route(rule: Rule) -> Result<State, Vec<scarlett_flow::Issue>> {
    let checked = check(graph(rule))?;
    let state = start(checked);
    let (state, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request":"bad-route"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing: FiringId::new(1),
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"value":7})),
        },
        Out::default(),
    );
    Ok(state)
}

fn route(state: State, choices: Vec<Choice>) -> (State, Out) {
    apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices,
        },
        Out::default(),
    )
}

fn bad_route(rule: Rule, choices: Vec<Choice>) {
    let expected = choices
        .iter()
        .map(|choice| Choice {
            group: choice.group,
            edge: choice.edge,
            draw: choice.draw,
            reason: choice.reason.as_deref().map(str::to_owned),
            blocked: choice.blocked,
        })
        .collect();
    let state = match awaiting_route(rule) {
        Ok(state) => state,
        Err(issues) => {
            assert!(issues.is_empty(), "checked graph rejected: {issues:?}");
            return;
        }
    };
    let (state, out) = route(state, choices);
    assert_eq!(
        out.records.first(),
        Some(&Record::Host(Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: expected,
        }))
    );
    assert_eq!(
        out.records.get(1),
        Some(&Record::Error(ErrorKind::InvalidRouting))
    );
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Applied { .. }))
    );
    assert!(!out.records.iter().any(
        |record| matches!(record, Record::Emitted { token, .. } if token.from == FiringId::new(1))
    ));
    assert!(
        !out.commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    );
    assert!(
        out.commands
            .iter()
            .any(|command| matches!(command, Command::Release(scope) if *scope == ScopeId::new(0)))
    );
    assert_eq!(state.status(), RunStatus::Failed);
    assert_eq!(state.errors(), &[ErrorKind::InvalidRouting]);
    assert!(state.finished());
    assert!(state.held().next().is_none());
    assert!(
        !out.records
            .iter()
            .any(|record| matches!(record, Record::Emitted { .. }))
    );

    let fresh = match awaiting_route(rule) {
        Ok(state) => state,
        Err(issues) => {
            assert!(issues.is_empty(), "checked graph rejected: {issues:?}");
            return;
        }
    };
    let (state, out) = route(
        fresh,
        vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(0)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    );
    assert_eq!(
        out.records.first(),
        Some(&Record::Host(Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        }))
    );
    assert!(out.records.contains(&Record::Applied {
        firing: FiringId::new(1),
        group: 0,
        edge: Some(EdgeId::new(0)),
    }));
    assert!(out.records.contains(&Record::Emitted {
        to: NodeId::new(1),
        token: Token {
            edge: EdgeId::new(0),
            from: FiringId::new(1),
            generation: 0,
            payload: Rc::new(json!({"value":7})),
        },
    }));
    assert!(out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Admit { firing: Some(firing), attempt: 1 } if *firing == FiringId::new(2))));
    assert!(!state.finished());
}

#[test]
fn malformed_choice_count_does_not_leak_a_token() {
    bad_route(Rule::First, Vec::new());
}

#[test]
fn malformed_choice_order_does_not_leak_a_token() {
    bad_route(
        Rule::First,
        vec![Choice {
            group: 1,
            edge: Some(EdgeId::new(0)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    );
}

#[test]
fn wrong_group_edge_does_not_leak_a_token() {
    bad_route(
        Rule::First,
        vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(99)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    );
}

#[test]
fn unexplained_override_does_not_leak_a_token() {
    bad_route(
        Rule::HighestWeight,
        vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(1)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    );
}

#[test]
fn unresolvable_route_is_rejected_without_admitting_a_turn() {
    bad_route(
        Rule::First,
        vec![Choice {
            group: 0,
            edge: None,
            draw: None,
            reason: None,
            blocked: false,
        }],
    );
}
