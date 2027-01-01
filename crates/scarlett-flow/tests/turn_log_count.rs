use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Choice, Command, ErrorKind, Event, Out, Outcome, Record, RunStatus, Status, apply,
    start,
};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId, Rule, Scope, Tier};
use scarlett_flow::limits::{MAX_LOG_BYTES, MAX_LOG_RECORDS};
use serde_json::json;
use std::rc::Rc;

fn test_graph() -> Graph {
    let mut choose = Node::new("choose");
    choose.groups = vec![Group {
        tiers: vec![Tier {
            rule: Rule::First,
            edges: vec![EdgeId::new(0), EdgeId::new(1)],
        }],
        fallthrough_error: false,
    }];
    let mut guarded = Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1));
    guarded.when = Some("${{ run.route == 'left' }}".to_owned());
    guarded.map = Some("${{ {mapped: output[\"値\"], greeting: run.greeting} }}".to_owned());
    let fallback = Edge::new(EdgeId::new(1), NodeId::new(0), NodeId::new(2));
    Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![choose, Node::new("left"), Node::new("right")],
        edges: vec![guarded, fallback],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    }
}

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    check(test_graph()).map_err(|issues| format!("graph rejected: {issues:?}"))
}
fn record_bytes(record: &Record) -> usize {
    serde_json::to_vec(record).map_or(usize::MAX, |bytes| bytes.len())
}

fn add_out(total_records: &mut usize, total_bytes: &mut usize, out: &Out) {
    *total_records += out.records.len();
    *total_bytes += out.records.iter().map(record_bytes).sum::<usize>();
}

#[test]
fn mixed_utf8_hosts_mapped_route_and_error_obey_exact_log_bounds() -> Result<(), String> {
    let mut state = start(checked_graph()?);
    let mut total_records = 0usize;
    let mut total_bytes = 0usize;
    let started = Event::Started {
        context: Rc::new(json!({"route": "left", "greeting": "こんにちは 🌍 café"})),
        entry: None,
        execution: 1,
        max_executions: 1,
    };
    let (next, out) = apply(state, started, Out::default());
    add_out(&mut total_records, &mut total_bytes, &out);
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
    add_out(&mut total_records, &mut total_bytes, &out);
    let firing = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        commands => return Err(format!("unexpected root admission: {commands:?}")),
    };
    state = next;

    let (next, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    add_out(&mut total_records, &mut total_bytes, &out);
    state = next;
    let (next, out) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    add_out(&mut total_records, &mut total_bytes, &out);
    state = next;

    let (next, out) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"値": "完了"})),
        },
        Out::default(),
    );
    add_out(&mut total_records, &mut total_bytes, &out);
    state = next;

    let routed = Event::Routed {
        firing,
        attempt: 1,
        choices: vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(0)),
            draw: None,
            reason: Some("sélection 🌟".to_owned()),
            blocked: false,
        }],
    };
    let (next, out) = apply(state, routed, Out::default());
    let expected_payload = json!({
        "mapped": "完了",
        "greeting": "こんにちは 🌍 café",
    });
    if !out.records.iter().any(|record| {
        matches!(record, Record::Emitted { to, token } if to.get() == 1
            && token.edge.get() == 0
            && token.from == firing
            && token.generation == 0
            && *token.payload == expected_payload)
    }) {
        return Err(format!(
            "route did not emit mapped token: {:?}",
            out.records
        ));
    }
    add_out(&mut total_records, &mut total_bytes, &out);
    state = next;

    let invalid_route = Event::Routed {
        firing,
        attempt: 1,
        choices: vec![Choice {
            group: 0,
            edge: Some(EdgeId::new(1)),
            draw: None,
            reason: None,
            blocked: false,
        }],
    };
    let (next, out) = apply(state, invalid_route, Out::default());
    if out.records.len() != 2
        || !matches!(out.records.first(), Some(Record::Host(Event::Routed {
            firing: host_firing,
            attempt: 1,
            choices,
        })) if *host_firing == firing
            && choices.len() == 1
            && choices[0].group == 0
            && choices[0].edge == Some(EdgeId::new(1))
            && choices[0].draw.is_none()
            && choices[0].reason.is_none()
            && !choices[0].blocked)
        || !matches!(out.records.get(1), Some(Record::Error(ErrorKind::UnknownDecision)))
    {
        return Err(format!("unexpected route error records: {:?}", out.records));
    }
    add_out(&mut total_records, &mut total_bytes, &out);
    state = next;

    let mut value = json!("é🌍漢字".repeat(12_000));
    loop {
        let event = Event::Progress {
            firing,
            attempt: 1,
            value,
        };
        let (next, out) = apply(state, event, Out::default());
        let turn_bytes = out.records.iter().map(record_bytes).sum::<usize>();
        if out.records.len() == 2 {
            if !matches!(out.records.first(), Some(Record::Host(Event::Progress {
                firing: host_firing,
                attempt: 1,
                ..
            })) if *host_firing == firing)
                || !matches!(out.records.get(1), Some(Record::Error(ErrorKind::Limit)))
            {
                return Err(format!("unexpected terminal records: {:?}", out.records));
            }
            if total_records + out.records.len() > MAX_LOG_RECORDS
                || total_bytes + turn_bytes > MAX_LOG_BYTES
                || next.status() != RunStatus::Failed
                || !out
                    .commands
                    .iter()
                    .any(|command| matches!(command, Command::Finish { .. }))
            {
                return Err(format!(
                    "limit frontier exceeded: records {total_records}+{}, bytes {total_bytes}+{turn_bytes}, out {out:?}",
                    out.records.len()
                ));
            }
            return Ok(());
        }
        if out.records.len() != 1
            || !matches!(out.records.first(), Some(Record::Host(Event::Progress {
                firing: host_firing,
                attempt: 1,
                ..
            })) if *host_firing == firing)
            || total_records + out.records.len() > MAX_LOG_RECORDS
        {
            return Err(format!("unexpected count frontier: {out:?}"));
        }
        if total_bytes + turn_bytes > MAX_LOG_BYTES {
            return Err(format!(
                "byte frontier exceeded: {total_bytes} + {turn_bytes}"
            ));
        }
        add_out(&mut total_records, &mut total_bytes, &out);
        value = match out.records.into_iter().next() {
            Some(Record::Host(Event::Progress { value, .. })) => value,
            _ => return Err("missing progress value".to_owned()),
        };
        state = next;
    }
}

#[test]
fn selected_bad_map_records_evaluation_and_emits_null() -> Result<(), String> {
    let mut graph = test_graph();
    graph.edges[0].when = Some("${{ run.route == 'left' }}".to_owned());
    graph.edges[0].map = Some("${{ 1 / 0 }}".to_owned());
    let mut state = start(check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?);
    let (next, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({"route": "left"})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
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
    let firing = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "missing root admission".to_owned())?;
    let (state, _) = apply(
        next,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!({"値": "done"})),
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        Out::default(),
    );
    if out
        .records
        .iter()
        .filter(|record| matches!(record, Record::Error(ErrorKind::Evaluation)))
        .count()
        != 1
    {
        return Err(format!(
            "expected one map evaluation error: {:?}",
            out.records
        ));
    }
    if !out.records.iter().any(
        |record| matches!(record, Record::Emitted { token, .. } if *token.payload == json!(null)),
    ) {
        return Err(format!("expected null mapped payload: {:?}", out.records));
    }
    Ok(())
}

#[test]
fn empty_group_route_is_accepted_without_invalid_routing() -> Result<(), String> {
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![Node::new("source"), Node::new("finish")],
        edges: vec![],
        scopes: vec![Scope::default()],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
    };
    let mut state = start(check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))?);
    let (next, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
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
    let firing = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "missing root admission".to_owned())?;
    let (state, _) = apply(
        next,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::Finished {
            firing,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!(null)),
        },
        Out::default(),
    );
    let (_, out) = apply(
        state,
        Event::Routed {
            firing,
            attempt: 1,
            choices: vec![],
        },
        Out::default(),
    );
    if out
        .records
        .iter()
        .any(|record| matches!(record, Record::Error(ErrorKind::InvalidRouting)))
    {
        return Err(format!("empty groups rejected: {:?}", out.records));
    }
    Ok(())
}


#[test]
fn empty_progress_value_is_recorded() -> Result<(), String> {
    let mut state = start(checked_graph()?);
    let (next, _) = apply(
        state,
        Event::Started {
            context: Rc::new(json!({})),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        Out::default(),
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
    let firing = out
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            } => Some(*firing),
            _ => None,
        })
        .ok_or_else(|| "missing root admission".to_owned())?;
    let (state, _) = apply(
        next,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let (state, _) = apply(
        state,
        Event::StepStarted { firing, attempt: 1 },
        Out::default(),
    );
    let event = Event::Progress {
        firing,
        attempt: 1,
        value: json!(""),
    };
    let (_, out) = apply(state, event, Out::default());
    if !matches!(out.records.as_slice(), [Record::Host(Event::Progress {
        firing: host_firing,
        attempt: 1,
        value,
    })] if *host_firing == firing && value == &json!("")) {
        return Err(format!("empty progress value was not recorded: {:?}", out.records));
    }
    Ok(())
}
