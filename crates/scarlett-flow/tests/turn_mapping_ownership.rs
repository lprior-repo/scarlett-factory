use scarlett_flow::{check, engine::*, graph::*, ids::FiringId};
use serde_json::json;
use std::rc::Rc;

fn apply_event(state: State, event: Event) -> (State, Out) {
    apply(state, event, Out::default())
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

fn admitted(out: &Out, firing: FiringId) -> bool {
    out.commands.iter().any(|command| {
        matches!(command, Command::Admit { firing: Some(actual), .. } if *actual == firing)
    })
}

fn mapping_graph() -> Result<CheckedGraph, String> {
    let mut entry = Node::new("entry");
    entry.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let mut source = Node::new("source");
    source.groups = vec![
        Group::first(vec![EdgeId::new(1)]),
        Group::first(vec![EdgeId::new(2)]),
    ];
    let left_map = "${{ {route: 'left', output: output.nested.output, input: inputs[0].nested.input, result: nodes.entry.output.nested.input} }}";
    let right_map = "${{ {route: 'right', output: output.nested.output, input: inputs[0].nested.input, result: nodes.entry.output.nested.input} }}";
    let mut left = Edge::new(EdgeId::new(1), NodeId::new(1), NodeId::new(2));
    left.map = Some(left_map.to_owned());
    let mut right = Edge::new(EdgeId::new(2), NodeId::new(1), NodeId::new(3));
    right.map = Some(right_map.to_owned());
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![entry, source, Node::new("left"), Node::new("right")],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            left,
            right,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

#[test]
fn routing_maps_keep_original_output_inputs_and_result_for_both_groups() -> Result<(), String> {
    let (state, _) = apply_event(
        start(mapping_graph()?),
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
    let (state, entry_admit) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(admitted(&entry_admit, FiringId::new(1)) || entry_admit.commands.iter().any(|command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))));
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
            outcome: Outcome::new(
                Status::Success,
                json!({"nested":{"input":"original-input"}}),
            ),
        },
    );
    let (state, source_route) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![choice(0, 0)],
        },
    );
    assert!(source_route.records.iter().any(|record| matches!(record, Record::Emitted { to, token } if *to == NodeId::new(1) && &*token.payload == &json!({"nested":{"input":"original-input"}}))));

    let (state, source_admit) = apply_event(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(2)),
            attempt: 1,
            decision: Admission::Admit,
        },
    );
    assert!(source_admit.commands.iter().any(|command| matches!(command, Command::Start { firing, inputs, .. } if *firing == FiringId::new(2) && inputs.len() == 1 && &*inputs[0].payload == &json!({"nested":{"input":"original-input"}}))));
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
            outcome: Outcome::new(
                Status::Success,
                json!({"nested":{"output":"original-output"}}),
            ),
        },
    );
    let (_, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(2),
            attempt: 1,
            choices: vec![choice(0, 1), choice(1, 2)],
        },
    );
    let mut mapped = out
        .records
        .iter()
        .filter_map(|record| match record {
            Record::Emitted { to, token } => Some((*to, Rc::clone(&token.payload))),
            _ => None,
        })
        .collect::<Vec<_>>();
    mapped.sort_by_key(|(node, _)| node.get());
    assert_eq!(mapped.len(), 2);
    assert_eq!(mapped[0].0, NodeId::new(2));
    assert_eq!(mapped[1].0, NodeId::new(3));
    assert_eq!(
        &*mapped[0].1,
        &json!({"route":"left","output":"original-output","input":"original-input","result":"original-input"})
    );
    assert_eq!(
        &*mapped[1].1,
        &json!({"route":"right","output":"original-output","input":"original-input","result":"original-input"})
    );
    Ok(())
}

#[test]
fn routing_with_no_choices_emits_no_tokens() -> Result<(), String> {
    let (state, _) = apply_event(
        start(mapping_graph()?),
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
            outcome: Outcome::new(Status::Success, json!({"nested":{"input":"original-input"}})),
        },
    );
    let (_, out) = apply_event(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: vec![],
        },
    );
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Emitted { .. })));
    Ok(())
}
