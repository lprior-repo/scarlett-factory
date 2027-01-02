use scarlett_flow::check;
use scarlett_flow::engine::{
    apply, start, Admission, Choice, Command, Event, Out, Outcome, State, Status,
};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Rule, Scope, Tier};
use scarlett_flow::ids::FiringId;
use serde_json::json;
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
fn finish(state: State, firing: FiringId, output: &str) -> (State, Out) {
    let state = apply_event(state, Event::StepStarted { firing, attempt: 1 }).0;
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(output)),
        },
    )
}
fn choice(group: u32, edge: u32) -> Choice {
    Choice {
        group,
        edge: Some(EdgeId::new(edge)),
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn no_match_choice(group: u32) -> Choice {
    Choice {
        group,
        edge: None,
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn diamond() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, Node::new("left"), Node::new("right")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2)),
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

#[test]
fn completions_preserve_reverse_sibling_order() -> Result<(), String> {
    let (state, _) = apply_event(
        start(diamond()?),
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
    let (state, source_out) = finish(state, FiringId::new(1), "source");
    let source_choices = source_out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { groups, .. } => Some(
                groups
                    .iter()
                    .enumerate()
                    .filter_map(|(group, route)| {
                        route
                            .candidates
                            .first()
                            .map(|candidate| choice(group as u32, candidate.edge.get()))
                    })
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .ok_or_else(|| "missing source route".to_owned())?;
    assert_eq!(source_choices.len(), 2);
    let (state, routed_out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: source_choices,
        },
    );
    let siblings = routed_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(siblings.len(), 2);
    let mut state = state;
    for (firing, output, expected_node) in [
        (siblings[1], "right", NodeId::new(2)),
        (siblings[0], "left", NodeId::new(1)),
    ] {
        let (next, out) = admit(state, firing);
        assert!(out.commands.iter().any(
            |command| matches!(command, Command::Start { firing: actual, .. } if *actual == firing)
        ));
        let (next, route) = finish(next, firing, output);
        assert!(route.commands.iter().any(|command| matches!(command, Command::Resolve { firing: actual, groups, .. } if *actual == firing && groups.is_empty())));
        let (next, _) = apply_event(
            next,
            Event::Routed {
                firing,
                attempt: 1,
                choices: Vec::new(),
            },
        );
        let completion = next
            .completions()
            .filter(|(node, _, _, _)| *node != NodeId::new(0))
            .last()
            .ok_or_else(|| "missing sibling completion".to_owned())?;
        assert_eq!(completion.0, expected_node);
        assert_eq!(*completion.3.output, json!(output));
        state = next;
    }
    let outputs = state
        .completions()
        .filter(|(node, _, _, _)| *node != NodeId::new(0))
        .map(|(_, _, _, outcome)| &*outcome.output)
        .collect::<Vec<_>>();
    assert_eq!(outputs, vec![&json!("right"), &json!("left")]);
    Ok(())
}

#[test]
fn earlier_success_survives_later_untolerated_failure() -> Result<(), String> {
    let (state, _) = apply_event(
        start(diamond()?),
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
    let (state, source_out) = finish(state, FiringId::new(1), "source");
    let source_choices = source_out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { groups, .. } => Some(
                groups
                    .iter()
                    .enumerate()
                    .filter_map(|(group, route)| {
                        route
                            .candidates
                            .first()
                            .map(|candidate| choice(group as u32, candidate.edge.get()))
                    })
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .ok_or_else(|| "missing source route".to_owned())?;
    let (state, routed_out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: source_choices,
        },
    );
    let siblings = routed_out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(siblings.len(), 2);
    let (state, _) = admit(state, siblings[0]);
    let (state, left_route) = finish(state, siblings[0], "left");
    assert!(left_route.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, groups, .. }
            if *firing == siblings[0] && groups.is_empty()
    )));
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: siblings[0],
            attempt: 1,
            choices: Vec::new(),
        },
    );
    let (state, _) = admit(state, siblings[1]);
    let state = apply_event(
        state,
        Event::StepStarted {
            firing: siblings[1],
            attempt: 1,
        },
    )
    .0;
    let (state, failure_out) = apply_event(
        state,
        Event::Finished {
            firing: siblings[1],
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!("right-failure")),
        },
    );
    assert!(failure_out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, groups, .. }
            if *firing == siblings[1] && groups.is_empty()
    )));
    let (state, final_out) = apply_event(
        state,
        Event::Routed {
            firing: siblings[1],
            attempt: 1,
            choices: Vec::new(),
        },
    );
    let ordered = state
        .completions()
        .filter(|(node, _, _, _)| *node != NodeId::new(0))
        .map(|(node, _, _, outcome)| (node, outcome.status, &*outcome.output))
        .collect::<Vec<_>>();
    assert_eq!(
        ordered,
        vec![
            (NodeId::new(1), Status::Success, &json!("left")),
            (NodeId::new(2), Status::Failure, &json!("right-failure")),
        ]
    );
    assert_eq!(
        state
            .result(NodeId::new(1))
            .map(|result| &*result.output),
        Some(&json!("left"))
    );
    assert_eq!(state.status(), scarlett_flow::engine::RunStatus::Failed);
    assert!(final_out.commands.iter().any(|command| matches!(
        command,
        Command::Finish { status, .. }
            if *status == scarlett_flow::engine::RunStatus::Failed
    )));
    Ok(())
}

#[test]
fn completions_retain_two_generations_and_latest_result() -> Result<(), String> {
    let mut loop_node = Node::new("loop");
    loop_node.join = Join::Any;
    loop_node.max_firings = 2;
    loop_node.groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::HighestWeight,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: false,
    }];
    let mut back = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(0));
    back.back = true;
    back.when = Some("true".to_owned());
    back.weight = 1;
    let mut exit = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(1));
    exit.weight = 1;
    let checked = check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![loop_node, Node::new("sink")],
        edges: vec![back, exit],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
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
    let (state, first_route) = finish(state, FiringId::new(1), "first");
    let back_edge = first_route
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { groups, .. } => groups
                .first()?
                .candidates
                .iter()
                .find(|candidate| candidate.edge == EdgeId::new(0))
                .map(|candidate| candidate.edge),
            _ => None,
        })
        .ok_or_else(|| "missing back route".to_owned())?;
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice(0, back_edge.get())],
        },
    );
    let (state, admit_out) = admit(state, FiringId::new(2));
    assert!(admit_out.commands.iter().any(|command| matches!(command,
        Command::Start { firing, .. } if *firing == FiringId::new(2))));
    let (state, second_route) = finish(state, FiringId::new(2), "second");
    let second_proposal = second_route
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Resolve { firing, groups, .. } if *firing == FiringId::new(2) => {
                groups.first()
            }
            _ => None,
        })
        .ok_or_else(|| "missing second route".to_owned())?;
    assert_eq!(
        second_proposal
            .candidates
            .iter()
            .map(|candidate| candidate.edge)
            .collect::<Vec<_>>(),
        vec![EdgeId::new(0), EdgeId::new(1)]
    );
    let (state, routed_second) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![Choice {
                reason: Some("exit to sink".to_owned()),
                ..choice(0, EdgeId::new(1).get())
            }],
        },
    );
    let sink = routed_second
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            } => Some(*id),
            _ => None,
        })
        .ok_or_else(|| "missing fallback firing".to_owned())?;
    let (state, _) = admit(state, sink);
    let (state, sink_route) = finish(state, sink, "fallback");
    assert!(sink_route.commands.iter().any(|command| matches!(command, Command::Resolve { firing, groups, .. } if *firing == sink && groups.is_empty())));
    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: sink,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    let history = state
        .completions()
        .filter(|(node, _, _, _)| *node == NodeId::new(0))
        .map(|(_, generation, attempt, outcome)| (generation, attempt, &*outcome.output))
        .collect::<Vec<_>>();
    assert_eq!(
        history,
        vec![(0, 1, &json!("first")), (1, 1, &json!("second"))]
    );
    assert_eq!(
        state
            .result(NodeId::new(0))
            .map(|result| &*result.output),
        Some(&json!("second"))
    );
    assert_eq!(state.status(), scarlett_flow::engine::RunStatus::Success);
    Ok(())
}
