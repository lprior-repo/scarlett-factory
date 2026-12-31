use scarlett_flow::check::check;
use scarlett_flow::engine::{
    Admission, Command, ErrorKind, Event, Out, Record, RunStatus, apply, start,
};
use scarlett_flow::graph::{Graph, Node, NodeId, ScopeId};
use scarlett_flow::ids::FiringId;
use scarlett_flow::limits::MAX_LOG_RECORDS;
use serde_json::json;

fn checked_graph() -> Result<scarlett_flow::CheckedGraph, String> {
    let mut graph = Graph::default();
    graph.nodes = vec![Node::new("running")];
    graph.nodes[0].scope = ScopeId::new(0);
    graph.entries = vec![NodeId::new(0)];
    graph.finish = Some(NodeId::new(0));
    check(graph).map_err(|issues| format!("graph rejected: {issues:?}"))
}

#[test]
fn running_progress_stops_at_log_frontier() -> Result<(), String> {
    let mut state = start(checked_graph()?);
    let mut out = Out::default();
    let mut records = 0usize;
    (state, out) = apply(
        state,
        Event::Started {
            context: std::rc::Rc::new(json!(null)),
            entry: None,
            execution: 1,
            max_executions: 1,
        },
        out,
    );
    records += out.records.len();
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    let firing = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(firing),
                attempt: 1,
            },
        ] => *firing,
        commands => return Err(format!("unexpected admission commands: {commands:?}")),
    };
    records += out.records.len();
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !matches!(
        out.commands.as_slice(),
        [Command::Acquire(_), Command::Start { firing: actual, .. }] if *actual == firing
    ) {
        return Err(format!("unexpected start commands: {:?}", out.commands));
    }
    records += out.records.len();
    (state, out) = apply(state, Event::StepStarted { firing, attempt: 1 }, out);
    records += out.records.len();
    while records + 3 <= MAX_LOG_RECORDS {
        let (next, progress_out) = apply(
            state,
            Event::Progress {
                firing,
                attempt: 1,
                value: json!(null),
            },
            Out::default(),
        );
        if progress_out
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
            || progress_out
                .records
                .iter()
                .any(|record| matches!(record, Record::Error(_)))
        {
            return Err("progress reached an unexpected frontier".to_owned());
        }
        records += progress_out.records.len();
        state = next;
    }
    let overflow_event = Event::Progress {
        firing,
        attempt: 1,
        value: json!(null),
    };
    let (state, overflow) = apply(state, overflow_event, Out::default());
    if records + overflow.records.len() > MAX_LOG_RECORDS
        || overflow.records.as_slice()
            != [
                Record::Host(Event::Progress {
                    firing,
                    attempt: 1,
                    value: json!(null),
                }),
                Record::Error(ErrorKind::Limit),
            ]
    {
        return Err(format!("invalid limit output: {:?}", overflow.records));
    }
    let finishes = overflow
        .commands
        .iter()
        .filter(|command| matches!(command, Command::Finish { .. }))
        .count();
    if finishes != 1
        || state.status() != RunStatus::Failed
        || state.held().next().is_some()
        || overflow
            .commands
            .iter()
            .any(|command| matches!(command, Command::Start { .. }))
    {
        return Err(format!("invalid overflow settlement: {overflow:?}"));
    }
    let records_at_saturation = records + overflow.records.len();
    let (state, after) = apply(
        state,
        Event::Progress {
            firing: FiringId::new(1),
            attempt: 1,
            value: json!(null),
        },
        Out::default(),
    );
    if !after.records.is_empty()
        || records_at_saturation != records + overflow.records.len()
        || after
            .commands
            .iter()
            .any(|command| matches!(command, Command::Finish { .. } | Command::Start { .. }))
        || state.held().next().is_some()
    {
        return Err("post-overflow progress changed saturated accounting".to_owned());
    }
    Ok(())
}

#[test]
fn running_progress_stops_at_byte_frontier_with_reserve() -> Result<(), String> {
    let mut state = start(checked_graph()?);
    let mut out = Out::default();
    let mut records = 0usize;
    let mut log_bytes = 0usize;
    let started = Event::Started {
        context: std::rc::Rc::new(json!(null)),
        entry: None,
        execution: 1,
        max_executions: 1,
    };
    (state, out) = apply(state, started, out);
    records += out.records.len();
    log_bytes += out.records.iter().map(record_bytes).sum::<usize>();
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    let firing = match out.commands.as_slice() {
        [
            Command::Admit {
                firing: Some(id),
                attempt: 1,
            },
        ] => *id,
        commands => return Err(format!("unexpected admission commands: {commands:?}")),
    };
    records += out.records.len();
    log_bytes += out.records.iter().map(record_bytes).sum::<usize>();
    (state, out) = apply(
        state,
        Event::Admitted {
            firing: Some(firing),
            attempt: 1,
            decision: Admission::Admit,
        },
        Out::default(),
    );
    if !matches!(out.commands.as_slice(), [Command::Acquire(_), Command::Start { firing: id, .. }] if *id == firing)
    {
        return Err(format!("unexpected start commands: {:?}", out.commands));
    }
    records += out.records.len();
    log_bytes += out.records.iter().map(record_bytes).sum::<usize>();
    (state, out) = apply(state, Event::StepStarted { firing, attempt: 1 }, out);
    records += out.records.len();
    log_bytes += out.records.iter().map(record_bytes).sum::<usize>();
    let mut accepted_progress = 0usize;
    loop {
        let event = Event::Progress {
            firing,
            attempt: 1,
            value: json!("x".repeat(240_000)),
        };
        let (next, progress_out) = apply(state, event, Out::default());
        let turn_bytes = progress_out.records.iter().map(record_bytes).sum::<usize>();
        if progress_out.records.len() == 2 {
            if progress_out.records.as_slice()
                != [
                    Record::Host(Event::Progress {
                        firing,
                        attempt: 1,
                        value: json!("x".repeat(240_000)),
                    }),
                    Record::Error(ErrorKind::Limit),
                ]
            {
                return Err(format!(
                    "invalid byte limit output: {:?}",
                    progress_out.records
                ));
            }
            let host_bytes = record_bytes(&progress_out.records[0]);
            let limit_bytes = record_bytes(&progress_out.records[1]);
            if accepted_progress == 0 {
                return Err("byte frontier rejected progress before accepting any".to_owned());
            }
            let reserve_probe = Event::Progress {
                firing,
                attempt: 1,
                value: json!(null),
            };
            let host_overhead = record_bytes(&Record::Host(reserve_probe))
                .checked_sub(record_bytes(&Record::Host(Event::Progress {
                    firing,
                    attempt: 1,
                    value: json!(null),
                })))
                .ok_or_else(|| "host wrapper is smaller than its event".to_owned())?;
            let reserve = scarlett_flow::limits::MAX_PAYLOAD_BYTES
                .checked_add(host_overhead)
                .and_then(|bytes| bytes.checked_add(record_bytes(&Record::Error(ErrorKind::Limit))))
                .ok_or_else(|| "log reserve overflowed".to_owned())?;
            let reserved_frontier = scarlett_flow::limits::MAX_LOG_BYTES
                .checked_sub(reserve)
                .ok_or_else(|| "log reserve exceeds byte cap".to_owned())?;
            if log_bytes > reserved_frontier
                || log_bytes
                    .checked_add(host_bytes)
                    .is_none_or(|bytes| bytes <= reserved_frontier)
                || log_bytes
                    .checked_add(host_bytes)
                    .and_then(|bytes| bytes.checked_add(limit_bytes))
                    .is_none_or(|bytes| bytes > scarlett_flow::limits::MAX_LOG_BYTES)
            {
                return Err(format!(
                    "byte frontier breached outside exact reserve: {log_bytes} + {host_bytes} + {limit_bytes} (reserve {reserve})"
                ));
            }
            if records + progress_out.records.len() > MAX_LOG_RECORDS {
                return Err("byte frontier did not preserve record reserve".to_owned());
            }
            let finishes = progress_out
                .commands
                .iter()
                .filter(|command| matches!(command, Command::Finish { .. }))
                .count();
            if finishes != 1 || next.status() != RunStatus::Failed {
                return Err(format!(
                    "invalid byte overflow settlement: {progress_out:?}"
                ));
            }
            let saturated_bytes = log_bytes + turn_bytes;
            let remaining_records = MAX_LOG_RECORDS.checked_sub(records + progress_out.records.len()).ok_or_else(|| "record frontier exceeded".to_owned())?;
            let late_event = Event::Progress {
                firing,
                attempt: 1,
                value: json!("x".repeat(240_000)),
            };
            let late_host_bytes = record_bytes(&Record::Host(Event::Progress {
                firing,
                attempt: 1,
                value: json!("x".repeat(240_000)),
            }));
            let remaining_bytes = scarlett_flow::limits::MAX_LOG_BYTES
                .checked_sub(saturated_bytes)
                .ok_or_else(|| "saturated log exceeded byte cap".to_owned())?;
            if late_host_bytes <= remaining_bytes {
                return Err(format!(
                    "late host event did not exceed saturated frontier: {late_host_bytes} <= {remaining_bytes}"
                ));
            }
            let (_, after) = apply(next, late_event, Out::default());
            let remaining_after = remaining_records.checked_sub(after.records.len()).ok_or_else(|| "late event changed record accounting".to_owned())?;
            if !after.records.is_empty()
                || remaining_after != remaining_records
                || after
                    .commands
                    .iter()
                    .any(|command| matches!(command, Command::Finish { .. } | Command::Start { .. }))
            {
                return Err("late progress changed saturated byte accounting".to_owned());
            }
            return Ok(());
        }
        if progress_out.records.len() != 1 {
            return Err(format!(
                "unexpected progress records: {:?}",
                progress_out.records
            ));
        }
        if log_bytes + turn_bytes > scarlett_flow::limits::MAX_LOG_BYTES {
            return Err(format!(
                "accepted records exceeded byte cap: {log_bytes} + {turn_bytes}"
            ));
        }
        accepted_progress += 1;
        records += progress_out.records.len();
        log_bytes += turn_bytes;
        state = next;
    }
}
fn record_bytes(record: &Record) -> usize {
    serde_json::to_vec(record).map_or(usize::MAX, |bytes| bytes.len())
}
