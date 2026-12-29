use scarlett_flow::{
    check,
    engine::*,
    graph::*,
    ids::{FiringId, ScopeId},
    limits::MAX_PAYLOAD_BYTES,
};
use serde_json::{Map, Value, json};

fn checked_graph() -> Result<CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.nodes[0].scope = ScopeId::new(0);
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

fn active_firing() -> Result<State, String> {
    let mut state = start(checked_graph()?);
    let (next, out) = apply(
        state,
        Event::Started {
            context: json!(null),
            entry: None,
            execution: 1,
            max_executions: 32,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );
    state = next;
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    );
    state = next;
    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    assert!(out.commands.iter().any(
        |command| matches!(command, Command::Start { firing, .. } if *firing == FiringId::new(1))
    ));
    state = next;
    let (state, out) = apply(
        state,
        Event::StepStarted {
            firing: FiringId::new(1),
            attempt: 1,
        },
        Out::default(),
    );
    assert!(out.commands.is_empty());
    Ok(state)
}

fn outcome(metrics: Map<String, Value>, message: Option<String>) -> Outcome {
    Outcome {
        status: Status::Success,
        output: json!({"result": "ok"}),
        metrics,
        message,
        class: None,
        kv: Default::default(),
        original: None,
    }
}

fn finished(outcome: Outcome) -> Event {
    Event::Finished {
        firing: FiringId::new(1),
        attempt: 1,
        outcome,
    }
}

#[test]
fn small_finished_outcome_retains_metrics_and_message_exactly() -> Result<(), String> {
    let mut metrics = Map::new();
    metrics.insert("items".into(), json!(3));
    metrics.insert("latency_ms".into(), json!(12.5));
    let event = finished(outcome(metrics.clone(), Some("complete".into())));
    let (_, out) = apply(active_firing()?, event.clone(), Out::default());

    assert_eq!(out.records, vec![Record::Host(event)]);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, .. } if *firing == FiringId::new(1)
    )));
    let Record::Host(Event::Finished {
        outcome: retained, ..
    }) = &out.records[0]
    else {
        return Err("finished host record was not retained".into());
    };
    assert_eq!(retained.metrics, metrics);
    assert_eq!(retained.message.as_deref(), Some("complete"));
    Ok(())
}

#[test]
fn empty_finished_outcome_retains_empty_metrics_and_no_message() -> Result<(), String> {
    let event = finished(outcome(Map::new(), None));
    let (_, out) = apply(active_firing()?, event.clone(), Out::default());

    assert_eq!(out.records, vec![Record::Host(event)]);
    assert!(out.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, .. } if *firing == FiringId::new(1)
    )));
    let Record::Host(Event::Finished {
        outcome: retained, ..
    }) = &out.records[0]
    else {
        return Err("finished host record was not retained".into());
    };
    assert!(retained.metrics.is_empty());
    assert_eq!(retained.message, None);
    Ok(())
}

#[test]
fn oversized_finished_metrics_and_message_are_rejected_without_retry_or_start() -> Result<(), String>
{
    let mut metrics = Map::new();
    metrics.insert(
        "payload".into(),
        Value::String("x".repeat(MAX_PAYLOAD_BYTES)),
    );
    let event = finished(outcome(metrics, Some("finished".into())));
    let (state, out) = apply(active_firing()?, event, Out::default());

    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}

#[test]
fn deeply_nested_finished_metric_is_rejected_without_persisting_payload() -> Result<(), String> {
    let mut nested = Value::Null;
    for _ in 0..=64 {
        nested = Value::Array(vec![nested]);
    }
    let mut metrics = Map::new();
    metrics.insert("nested".into(), nested);
    let event = finished(outcome(metrics, Some("finished".into())));
    let (state, out) = apply(active_firing()?, event, Out::default());

    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit)
        ]
    );
    assert!(out.commands.is_empty());
    assert_eq!(state.errors(), &[ErrorKind::Limit]);
    Ok(())
}

#[test]
fn rejected_finished_allows_later_valid_result_on_same_firing() -> Result<(), String> {
    let mut metrics = Map::new();
    metrics.insert(
        "payload".into(),
        Value::String("x".repeat(MAX_PAYLOAD_BYTES)),
    );
    let (state, rejected) = apply(
        active_firing()?,
        finished(outcome(metrics, Some("too large".into()))),
        Out::default(),
    );
    assert_eq!(rejected.commands, Vec::<Command>::new());
    assert_eq!(rejected.records[0], Record::Host(Event::RejectedPayload));

    let valid = finished(outcome(
        [("items".to_owned(), json!(1))].into_iter().collect(),
        Some("ok".into()),
    ));
    let (_, accepted) = apply(state, valid.clone(), Out::default());
    assert_eq!(accepted.records, vec![Record::Host(valid)]);
    assert!(accepted.commands.iter().any(|command| matches!(
        command,
        Command::Resolve { firing, .. } if *firing == FiringId::new(1)
    )));
    Ok(())
}
