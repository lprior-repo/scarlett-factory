use scarlett_flow::check;
use scarlett_flow::engine::{
    Admission, Command, Event, Out, Outcome, Record, RunStatus, Status, apply, start,
};
use scarlett_flow::graph::{Graph, Node, NodeId};
use scarlett_flow::ids::FiringId;
use serde_json::{Map, json};
use std::collections::BTreeMap;
use std::rc::Rc;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("gate")];
    graph.entries = vec![NodeId::new(0)];
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn outcome() -> Outcome {
    let mut kv = BTreeMap::new();
    kv.insert("provider".to_owned(), json!("edge"));
    kv.insert("count".to_owned(), json!(3));
    Outcome {
        status: Status::PartialSuccess,
        output: Rc::new(json!({
            "message": "degraded",
            "metrics": {"latency_ms": 17, "retries": 0}
        })),
        class: Some("policy_skip".to_owned()),
        kv,
        message: Some("degraded".to_owned()),
        metrics: [
            ("latency_ms".to_owned(), json!(17)),
            ("retries".to_owned(), json!(0)),
        ]
        .into_iter()
        .collect(),
        original: Some(Box::new(Outcome {
            status: Status::Failure,
            output: Rc::new(json!({
                "message": "upstream unavailable",
                "metrics": {"latency_ms": 17}
            })),
            class: Some("upstream".to_owned()),
            kv: BTreeMap::new(),
            message: Some("upstream unavailable".to_owned()),
            metrics: [("latency_ms".to_owned(), json!(17))].into_iter().collect(),
            original: None,
            splice: None,
        })),
        splice: None,
    }
}

#[test]
fn host_skip_retains_partial_outcome_and_routes_without_retry() -> Result<(), String> {
    let state = start(checked_graph()?);
    let (state, out) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"request": "x"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
    );
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    );

    let admitted = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 1,
        decision: Admission::Skip(outcome()),
    };
    let (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Skip(outcome()),
        },
        out,
    );
    assert_eq!(out.records, vec![Record::Host(admitted)]);
    assert!(out.commands.iter().all(|command| {
        !matches!(
            command,
            Command::Acquire(_) | Command::Start { .. } | Command::Retry { .. }
        )
    }));
    assert_eq!(out.commands.len(), 1);
    assert!(matches!(
        out.commands.first(),
        Some(Command::Resolve { firing, attempt: 1, .. }) if *firing == FiringId::new(1)
    ));
    let result = state
        .result(NodeId::new(0))
        .ok_or_else(|| "missing skipped result".to_owned())?;
    assert_eq!(result.status, Status::PartialSuccess);
    assert_eq!(&*result.output, &json!({
        "message": "degraded",
        "metrics": {"latency_ms": 17, "retries": 0}
    }));
    assert_eq!(result.attempts, 1);
    let mut expected_kv = BTreeMap::new();
    expected_kv.insert("provider".to_owned(), json!("edge"));
    expected_kv.insert("count".to_owned(), json!(3));
    assert_eq!(state.kv(), &expected_kv);
    let final_outcome = state
        .result_outcome(NodeId::new(0))
        .ok_or_else(|| "missing skipped outcome".to_owned())?;
    assert_eq!(final_outcome.status, Status::PartialSuccess);
    assert_eq!(final_outcome.class.as_deref(), Some("policy_skip"));
    assert_eq!(final_outcome.message.as_deref(), Some("degraded"));
    assert_eq!(&*final_outcome.output, &json!({
        "message": "degraded",
        "metrics": {"latency_ms": 17, "retries": 0}
    }));
    let mut expected_metrics = Map::new();
    expected_metrics.insert("latency_ms".to_owned(), json!(17));
    expected_metrics.insert("retries".to_owned(), json!(0));
    assert_eq!(final_outcome.metrics, expected_metrics);
    let original = final_outcome
        .original
        .as_deref()
        .ok_or_else(|| "missing original outcome".to_owned())?;
    assert_eq!(original.status, Status::Failure);
    assert_eq!(original.class.as_deref(), Some("upstream"));
    assert_eq!(original.message.as_deref(), Some("upstream unavailable"));
    assert_eq!(&*original.output, &json!({
        "message": "upstream unavailable",
        "metrics": {"latency_ms": 17}
    }));
    let mut original_metrics = Map::new();
    original_metrics.insert("latency_ms".to_owned(), json!(17));
    assert_eq!(original.metrics, original_metrics);

    let (state, out) = apply(
        state,
        Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        },
        out,
    );
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Routed {
            firing: FiringId::new(1),
            attempt: 1,
            choices: Vec::new(),
        })]
    );
    assert_eq!(state.status(), RunStatus::Success);
    assert_eq!(state.errors(), &[]);
    assert!(matches!(
        out.commands.as_slice(),
        [Command::Finish {
            status: RunStatus::Success,
            ..
        }]
    ));
    Ok(())
}
