use scarlett_flow::{check, engine::*, graph::*, ids::FiringId, limits::MAX_PAYLOAD_BYTES};
use serde_json::json;
use std::rc::Rc;

#[test]
fn output_buffers_recycle_without_leaking_records_commands_or_zero_fill() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    let checked = check(graph).map_err(|_| "fixture graph rejected".to_owned())?;
    let mut state = start(checked);
    let started = Event::Started {
        context: Rc::new(json!({"request":"first"})),
        entry: None,
        execution: 1,
        max_executions: 32,
    };
    let mut out = Out {
        records: vec![Record::Error(ErrorKind::Limit)],
        commands: vec![Command::Finish {
            status: RunStatus::Cancelled,
            restart: None,
            never_ran: vec![NodeId::new(0)],
        }],
    };

    (state, out) = apply(state, started, out);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Started {
            context: Rc::new(json!({"request":"first"})),
            entry: None,
            execution: 1,
            max_executions: 32,
        })]
    );
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: None,
            attempt: 0,
        }]
    );

    let admitted = Event::Admitted {
        firing: None,
        attempt: 0,
        decision: Admission::Admit,
    };
    (state, out) = apply(state, admitted, out);
    assert_eq!(
        out.records[0],
        Record::Host(Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        })
    );
    assert_eq!(
        out.records[1],
        Record::Emitted {
            to: NodeId::new(0),
            token: Token {
                edge: EdgeId::new(u32::MAX),
                from: FiringId::new(0),
                generation: 0,
                payload: Rc::new(json!(null)),
            },
        }
    );
    assert_eq!(out.records.len(), 2);
    assert_eq!(
        out.commands,
        vec![Command::Admit {
            firing: Some(FiringId::new(1)),
            attempt: 1,
        }]
    );

    let next = Event::Admitted {
        firing: Some(FiringId::new(1)),
        attempt: 1,
        decision: Admission::Admit,
    };
    let (_state, out) = apply(state, next, out);
    assert_eq!(
        out.records,
        vec![Record::Host(Event::Admitted {
            firing: Some(FiringId::new(1)),
            attempt: 1,
            decision: Admission::Admit,
        })]
    );
    assert_eq!(
        out.commands,
        vec![
            Command::Acquire(ScopeId::new(0)),
            Command::Start {
                firing: FiringId::new(1),
                node: NodeId::new(0),
                attempt: 1,
                generation: 0,
                scope: ScopeId::new(0),
                inputs: vec![Token {
                    edge: EdgeId::new(u32::MAX),
                    from: FiringId::new(0),
                    generation: 0,
                    payload: Rc::new(json!(null)),
                }],
                config: Rc::new(json!({})),
            },
        ]
    );
    Ok(())
}

#[test]
fn oversized_started_payload_recycles_output_without_start_or_retained_data() -> Result<(), String>
{
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    let checked = check(graph).map_err(|_| "fixture graph rejected".to_owned())?;
    let state = start(checked);
    let started = Event::Started {
        context: Rc::new(json!({"oversized": "x".repeat(MAX_PAYLOAD_BYTES + 1)})),
        entry: None,
        execution: 1,
        max_executions: 32,
    };
    let out = Out {
        records: vec![Record::Error(ErrorKind::Fallthrough)],
        commands: vec![Command::Finish {
            status: RunStatus::Cancelled,
            restart: None,
            never_ran: vec![NodeId::new(0)],
        }],
    };

    let (_state, out) = apply(state, started, out);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit),
        ]
    );
    assert!(out.commands.is_empty());
    assert!(!out
        .records
        .iter()
        .any(|record| matches!(record, Record::Host(Event::Started { .. }))));
    assert!(out.records.capacity() >= 2);
    Ok(())
}

#[test]
fn output_buffer_rejects_excess_payload_at_existing_limit() -> Result<(), String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("entry")];
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    let checked = check(graph).map_err(|_| "fixture graph rejected".to_owned())?;
    let state = start(checked);
    let started = Event::Started {
        context: Rc::new(json!({"oversized": "x".repeat(MAX_PAYLOAD_BYTES + 1)})),
        entry: None,
        execution: 1,
        max_executions: 32,
    };
    let out = Out {
        records: Vec::new(),
        commands: Vec::new(),
    };

    let (_state, out) = apply(state, started, out);
    assert_eq!(
        out.records,
        vec![
            Record::Host(Event::RejectedPayload),
            Record::Error(ErrorKind::Limit),
        ]
    );
    assert!(out.commands.is_empty());
    Ok(())
}
