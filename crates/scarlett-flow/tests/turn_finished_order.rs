use scarlett_flow::check;
use scarlett_flow::engine::*;
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Join, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut head = Node::new("head");
    head.join = Join::Any;
    head.max_firings = 2;
    head.groups = vec![
        Group::first(vec![EdgeId::new(0)]),
        Group::first(vec![EdgeId::new(1)]),
    ];
    let mut target = Node::new("target");
    target.join = Join::Any;
    target.max_firings = 2;
    let mut back = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(0));
    back.back = true;
    back.when = Some("generation == 0".to_owned());
    check(Graph {
        nodes: vec![head, target],
        edges: vec![
            Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1)),
            back,
        ],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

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

fn finish(state: State, firing: FiringId, output: serde_json::Value) -> State {
    let state = apply_event(state, Event::StepStarted { firing, attempt: 1 }).0;
    apply_event(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, output),
        },
    )
    .0
}

fn choice(group: u32, edge: Option<u32>) -> Choice {
    Choice {
        group,
        edge: edge.map(EdgeId::new),
        draw: None,
        reason: None,
        blocked: false,
    }
}

fn admitted_ids(out: &Out) -> Vec<FiringId> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .collect()
}

#[test]
fn late_old_route_does_not_replace_newer_target_generation() -> Result<(), String> {
    let (state, _) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request": "finished-order"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let admitted = admitted_ids(&out);
    let [head] = admitted.as_slice() else {
        return Err(format!("missing head admission: {:?}", out.commands));
    };
    let (state, _) = admit(state, *head);
    let state = finish(state, *head, json!({"head": 0}));
    let (state, out) = apply_event(
        state,
        Event::Routed {
            firing: *head,
            attempt: 1,
            choices: vec![choice(0, Some(0)), choice(1, Some(1))],
        },
    );
    let admitted = admitted_ids(&out);
    let [target0, head1] = admitted.as_slice() else {
        return Err(format!(
            "expected target0 and head1 admissions: {:?}",
            out.commands
        ));
    };
    let (state, _) = admit(state, *target0);
    let state = finish(state, *target0, json!({"target": 0}));
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| &*result.output),
        Some(&json!({"target": 0}))
    );
    assert_eq!(
        state
            .result_outcome(NodeId::new(1))
            .map(|outcome| &*outcome.output),
        Some(&json!({"target": 0}))
    );

    let (state, head1_out) = admit(state, *head1);
    let state = finish(state, *head1, json!({"head": 1}));
    let (state, routed_head1) = apply_event(
        state,
        Event::Routed {
            firing: *head1,
            attempt: 1,
            choices: vec![choice(0, Some(0)), choice(1, None)],
        },
    );
    let target1 = routed_head1
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } if *firing != *target0 => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "missing target1 admission".to_owned())?;
    assert!(routed_head1.records.iter().any(|record| matches!(
        record,
        Record::Applied { firing, group: 0, edge: Some(edge) }
            if *firing == *head1 && *edge == EdgeId::new(0)
    )));
    let (state, _) = admit(state, target1);
    let state = finish(state, target1, json!({"target": 1}));
    let history = state
        .completions()
        .filter(|(node, _, _, _)| *node == NodeId::new(1))
        .map(|(_, generation, attempt, outcome)| (generation, attempt, &outcome.output))
        .collect::<Vec<_>>();
    assert_eq!(history.len(), 2);
    assert!(history.iter().any(|(generation, attempt, output)| {
        *generation == 0 && *attempt == 1 && ***output == json!({"target": 0})
    }));
    assert!(history.iter().any(|(generation, attempt, output)| {
        *generation == 1 && *attempt == 1 && ***output == json!({"target": 1})
    }));
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| &*result.output),
        Some(&json!({"target": 1}))
    );
    assert_eq!(
        state
            .result_outcome(NodeId::new(1))
            .map(|outcome| &*outcome.output),
        Some(&json!({"target": 1}))
    );

    let (state, _) = apply_event(
        state,
        Event::Routed {
            firing: *target0,
            attempt: 1,
            choices: Vec::new(),
        },
    );
    assert_eq!(
        state.result(NodeId::new(1)).map(|result| &*result.output),
        Some(&json!({"target": 1}))
    );
    assert_eq!(
        state
            .result_outcome(NodeId::new(1))
            .map(|outcome| &*outcome.output),
        Some(&json!({"target": 1}))
    );
    Ok(())
}

#[test]
fn duplicate_finished_submission_keeps_original_result() -> Result<(), String> {
    let (state, _) = apply_event(
        start(checked_graph()?),
        Event::Started {
            context: Rc::new(json!({"request": "finished-order"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
    );
    let (state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let admitted = admitted_ids(&out);
    let [head] = admitted.as_slice() else {
        return Err(format!("missing head admission: {:?}", out.commands));
    };
    let (state, _) = admit(state, *head);
    let state = finish(state, *head, json!({"head": 0}));
    let state = apply_event(
        state,
        Event::Finished {
            firing: *head,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"head": 1})),
        },
    )
    .0;
    assert_eq!(
        state.result(NodeId::new(0)).map(|result| &*result.output),
        Some(&json!({"head": 0}))
    );
    Ok(())
}
