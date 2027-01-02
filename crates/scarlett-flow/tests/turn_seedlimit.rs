use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Choice, Command, ErrorKind, Event, Out, Outcome, Record, RunStatus, Status, apply, start,
};
use scarlett_flow::graph::{Edge, EdgeId, Fanout, Graph, Group, Node, NodeId, Scope};
use scarlett_flow::ids::FiringId;
use serde_json::json;

const SEED_BYTES: usize = 128 * 1024;
const OVER_LIMIT_ITEMS: usize = 1_500;
const ACCEPTED_ITEMS: usize = 750;
const ITEM_COUNT: usize = ACCEPTED_ITEMS;
const LOG_LIMIT_SEED_BYTES: usize = 76 * 1024;
const LOG_LIMIT_ITEMS: usize = 900;

fn edge(id: u32, from: u32, to: u32) -> Edge {
    Edge::new(EdgeId::new(id), NodeId::new(from), NodeId::new(to))
}

fn checked_graph(item_count: usize) -> scarlett_flow::CheckedGraph {
    let mut source = Node::new("source");
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];

    let mut fan = Node::new("fan");
    fan.fanout = Some(Fanout {
        items: "params.items".to_owned(),
        until: None,
        max_parallel: item_count as u32,
        fail_fast: false,
    });
    fan.groups = vec![Group::first(vec![EdgeId::new(1)])];

    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, fan, Node::new("finish")],
        edges: vec![edge(0, 0, 1), edge(1, 1, 2)],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(2)),
    };
    check(graph).unwrap_or_else(|issues| panic!("graph rejected: {issues:?}"))
}

fn apply_event(
    state: scarlett_flow::engine::State,
    event: Event,
) -> (scarlett_flow::engine::State, Out) {
    apply(state, event, Out::default())
}

#[test]
fn fan_seed_bytes_are_limited_before_copy_admission() {
    fn route_source(
        payload: serde_json::Value,
        item_count: usize,
    ) -> (scarlett_flow::engine::State, Out) {
        let items = (0..item_count).map(|item| json!(item)).collect::<Vec<_>>();
        let context = json!({"params": {"items": items}});
        let (state, _) = apply_event(
            start(checked_graph(item_count)),
            Event::Started {
                context: std::rc::Rc::new(context),
                entry: None,
                execution: 0,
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
                outcome: Outcome::new(Status::Success, payload),
            },
        );
        apply_event(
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
        )
    }

    let (state, out) = route_source(json!("a".repeat(SEED_BYTES)), OVER_LIMIT_ITEMS);
    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::Limit)))
    );
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(_),
            ..
        } | Command::Start { .. }
    )));
    assert!(!out.records.iter().any(|record| matches!(
        record,
        Record::Expanded { copies, .. } if !copies.is_empty()
    )));

    let (state, out) = route_source(json!("a".repeat(1024)), ACCEPTED_ITEMS);
    let admissions = out
        .commands
        .iter()
        .filter_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt,
            } => Some((*firing, *attempt)),
            _ => None,
        })
        .collect::<Vec<_>>();
    let expected = (2..=751)
        .map(|id| (FiringId::new(id), 1))
        .collect::<Vec<_>>();
    assert_eq!(admissions, expected);
    assert_eq!(admissions.len(), ACCEPTED_ITEMS);
    assert!(state.errors().is_empty());
}

#[test]
fn fan_seed_log_limit_is_distinct_from_node_limit() {
    let items = (0..LOG_LIMIT_ITEMS).map(|item| json!(item)).collect::<Vec<_>>();
    let context = json!({"params": {"items": items}});
    let payload = json!("a".repeat(LOG_LIMIT_SEED_BYTES));
    let (state, _) = apply_event(
        start(checked_graph(LOG_LIMIT_ITEMS)),
        Event::Started {
            context: std::rc::Rc::new(context),
            entry: None,
            execution: 0,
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
            outcome: Outcome::new(Status::Success, payload),
        },
    );
    let (state, out) = apply_event(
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
    );

    assert!(
        out.records
            .iter()
            .any(|record| matches!(record, Record::Error(ErrorKind::Limit)))
    );
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    assert!(!out.commands.iter().any(|command| matches!(
        command,
        Command::Admit {
            firing: Some(_),
            ..
        } | Command::Start { .. }
    )));
    assert!(!out.records.iter().any(|record| matches!(
        record,
        Record::Expanded { copies, .. } if !copies.is_empty()
    )));
    assert_eq!(state.status(), RunStatus::Failed);
}
