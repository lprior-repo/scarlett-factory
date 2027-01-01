use scarlett_flow::check::check;
use scarlett_flow::engine::{Admission, Command, ErrorKind, Event, Out, Record, apply, start};
use scarlett_flow::graph::{Graph, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use scarlett_flow::limits::MAX_RUNNING_STEPS;
use serde_json::json;
use std::rc::Rc;

fn independent_entries() -> Result<scarlett_flow::CheckedGraph, String> {
    let nodes: Vec<Node> = (0..=MAX_RUNNING_STEPS)
        .map(|index| Node::new(format!("step-{index}")))
        .collect();
    let entries: Vec<NodeId> = (0..=MAX_RUNNING_STEPS)
        .map(|index| NodeId::new(index as u32))
        .collect();
    check(Graph {
        params: Default::default(),
        env: Default::default(),
        nodes,
        edges: Vec::new(),
        scopes: vec![Scope::default()],
        entries,
        finish: None,
    })
    .map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn running_step_cap_denies_the_1001st_independent_start() -> Result<(), String> {
    let (state, out) = apply_event(
        start(independent_entries()?),
        Event::Started {
            context: Rc::new(json!({"case": "running-frontier"})),
            entry: None,
            execution: 0,
            max_executions: 1,
        },
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let (mut state, out) = apply_event(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
    );
    let admission_ids: Vec<FiringId> = out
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
    assert_eq!(admission_ids.len(), MAX_RUNNING_STEPS + 1);
    assert_eq!(
        admission_ids,
        (1..=(MAX_RUNNING_STEPS + 1) as u32)
            .map(FiringId::new)
            .collect::<Vec<_>>()
    );

    let mut starts = 0;
    for firing in admission_ids.iter().copied() {
        let (next, out) = apply_event(
            state,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
        );
        state = next;
        let start_count = out
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Start { firing: id, .. } if *id == firing))
            .count();
        assert!(start_count <= 1);
        assert_eq!(
            out.commands
                .iter()
                .filter(|command| matches!(command, Command::Acquire(_)))
                .count(),
            usize::from(starts == 0)
        );
        assert_eq!(
            out.commands
                .iter()
                .filter(|command| matches!(command, Command::Start { .. }))
                .count(),
            start_count
        );
        if firing.get() <= MAX_RUNNING_STEPS as u32 {
            assert_eq!(start_count, 1);
            assert!(
                !out.records
                    .iter()
                    .any(|record| matches!(record, Record::Error(ErrorKind::Limit)))
            );
            starts += start_count;
        } else {
            assert_eq!(firing.get(), (MAX_RUNNING_STEPS + 1) as u32);
            assert_eq!(start_count, 0);
            assert!(
                out.records
                    .iter()
                    .any(|record| matches!(record, Record::Error(ErrorKind::Limit)))
            );
        }
    }
    assert_eq!(starts, MAX_RUNNING_STEPS);
    Ok(())
}
