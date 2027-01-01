use scarlett_flow::engine::{Admission, Choice, ErrorKind, Outcome, RunStatus, Status};
use scarlett_flow::graph::{Edge, EdgeId, Graph, Group, Node, NodeId};
use scarlett_flow::ids::FiringId;
use scarlett_flow::{
    CheckedGraph, Command, Event, Out, Record, ReplayMismatch, State, apply, catch_up, check, owed,
    replay, start,
};
use serde_json::{json, to_string};
use std::rc::Rc;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

fn graph(delay: u64) -> TestResult<CheckedGraph> {
    let mut source = Node::new("source");
    source.retry.attempts = 2;
    source.retry.initial_ms = delay;
    source.groups = vec![Group::first(vec![EdgeId::new(0)])];
    let graph = Graph {
        params: Default::default(),
        env: Default::default(),
        nodes: vec![source, Node::new("sink")],
        edges: vec![Edge::new(EdgeId::new(0), NodeId::new(0), NodeId::new(1))],
        entries: vec![NodeId::new(0)],
        finish: Some(NodeId::new(1)),
        ..Graph::default()
    };
    Ok(check(graph).map_err(|issues| format!("workflow rejected: {issues:?}"))?)
}

fn events() -> [Event; 14] {
    let source = FiringId::new(1);
    let sink = FiringId::new(2);
    let admit = |firing, attempt| Event::Admitted {
        firing,
        attempt,
        decision: Admission::Admit,
    };
    let mut success = Outcome::new(Status::Success, json!({"second": 2, "first": 1}));
    success.kv.insert("ticket".to_owned(), json!(42));
    [
        Event::default(),
        admit(None, 0),
        admit(Some(source), 1),
        Event::StepStarted {
            firing: source,
            attempt: 1,
        },
        Event::Finished {
            firing: source,
            attempt: 1,
            outcome: Outcome::new(Status::Failure, json!("transient")),
        },
        Event::Elapsed {
            firing: source,
            attempt: 1,
        },
        admit(Some(source), 2),
        Event::StepStarted {
            firing: source,
            attempt: 2,
        },
        Event::Finished {
            firing: source,
            attempt: 2,
            outcome: success,
        },
        Event::Routed {
            firing: source,
            attempt: 2,
            choices: vec![Choice {
                group: 0,
                edge: Some(EdgeId::new(0)),
                draw: None,
                reason: None,
                blocked: false,
            }],
        },
        admit(Some(sink), 1),
        Event::StepStarted {
            firing: sink,
            attempt: 1,
        },
        Event::Finished {
            firing: sink,
            attempt: 1,
            outcome: Outcome::new(Status::Success, json!("done")),
        },
        Event::Routed {
            firing: sink,
            attempt: 1,
            choices: Vec::new(),
        },
    ]
}

fn projection(state: &State) -> serde_json::Result<String> {
    to_string(&(
        state.finished(),
        state.status(),
        state.errors(),
        state.kv(),
        state.held().collect::<Vec<_>>(),
        state.completions().collect::<Vec<_>>(),
        state.result(NodeId::new(0)),
        state.result(NodeId::new(1)),
        owed(state),
        state.pending_starts(),
    ))
}

struct Turn {
    end: usize,
    view: String,
    commands: String,
}

struct Trace {
    log: Vec<Record>,
    turns: Vec<Turn>,
}

fn uninterrupted() -> TestResult<Trace> {
    let mut state = start(graph(17)?);
    let mut log = Vec::new();
    let mut out = Out::default();
    let mut turns = vec![Turn {
        end: 0,
        view: projection(&state)?,
        commands: to_string(&out.commands)?,
    }];
    for event in events() {
        if let Event::Elapsed { firing, attempt } = &event {
            assert_eq!(
                out.commands,
                [Command::Retry {
                    firing: *firing,
                    attempt: *attempt,
                    delay_ms: 17,
                }]
            );
        }
        (state, out) = apply(state, event, out);
        assert!(state.errors().is_empty(), "{:?}", state.errors());
        log.append(&mut out.records);
        turns.push(Turn {
            end: log.len(),
            view: projection(&state)?,
            commands: to_string(&out.commands)?,
        });
    }
    assert!(state.finished());
    assert_eq!(state.status(), RunStatus::Success);
    assert!(matches!(
        out.commands.last(),
        Some(Command::Finish {
            status: RunStatus::Success,
            ..
        })
    ));
    assert!(owed(&state).is_empty());
    Ok(Trace { log, turns })
}

impl Trace {
    fn assert_cut(&self, state: &State, cut: usize) -> TestResult<()> {
        let turn = &self.turns[self.turns.partition_point(|turn| turn.end < cut)];
        assert_eq!(state.record_count(), turn.end, "cut {cut}");
        assert_eq!(projection(state)?, turn.view, "cut {cut}");
        assert_eq!(
            to_string(&state.unverified().collect::<Vec<_>>())?,
            to_string(&self.log[cut..turn.end])?,
            "pending at cut {cut}"
        );
        Ok(())
    }

    fn assert_live_tail(&self, mut state: State, cut: usize) -> TestResult<()> {
        let mut next = state.record_count();
        let mut out = Out::default();
        let first = self.turns.partition_point(|turn| turn.end <= next);
        for turn in &self.turns[first..] {
            let Record::Host(event) = &self.log[next] else {
                return Err("missing host at turn boundary".into());
            };
            (state, out) = apply(state, event.to_owned(), out);
            assert_eq!(
                to_string(&out.records)?,
                to_string(&self.log[next..turn.end])?,
                "cut {cut}"
            );
            assert_eq!(to_string(&out.commands)?, turn.commands, "cut {cut}");
            next = turn.end;
            self.assert_cut(&state, next)?;
        }
        Ok(())
    }
}

#[test]
fn every_prefix_recovers_the_same_log_and_commands() -> TestResult<()> {
    let trace = uninterrupted()?;
    let log = &trace.log;
    let mut incremental = replay(graph(17)?, &[])?;
    for cut in 0..=log.len() {
        if cut > 0 {
            incremental = catch_up(incremental, &log[cut - 1..cut])?;
        }
        trace.assert_cut(&incremental, cut)?;
        let prefix = replay(graph(17)?, &log[..cut])?;
        trace.assert_cut(&prefix, cut)?;
        let bytes = prefix.snapshot()?;
        let restored = State::restore(graph(17)?, &bytes)?;
        trace.assert_cut(&restored, cut)?;
        for state in [prefix, restored] {
            let recovered = catch_up(state, &log[cut..])?;
            trace.assert_cut(&recovered, log.len())?;
        }
        trace.assert_live_tail(State::restore(graph(17)?, &bytes)?, cut)?;
    }
    Ok(())
}

#[test]
fn engine_records_require_a_host_and_report_slice_relative_mismatches() -> TestResult<()> {
    let malformed = [
        Record::Error(ErrorKind::InvalidEvent),
        Record::Host(Event::default()),
    ];
    assert!(matches!(
        replay(graph(17)?, &malformed),
        Err(ReplayMismatch::UnexpectedEngineRecord { index: 0, .. })
    ));
    let mut log = uninterrupted()?.log;
    let first = log
        .iter()
        .position(|record| !matches!(record, Record::Host(_)))
        .ok_or("missing engine record")?;
    let prefix = replay(graph(17)?, &log[..first])?;
    let bytes = prefix.snapshot()?;
    let skipped = catch_up(prefix, &log[first + 1..])
        .err()
        .ok_or("skipped pending record")?;
    assert_eq!(skipped.index(), 0);
    let Record::Emitted { token, .. } = &mut log[first] else {
        return Err("missing entry emission".into());
    };
    token.generation += 1;
    let error = replay(graph(17)?, &log)
        .err()
        .ok_or("accepted modified generation")?;
    assert_eq!(error.index(), first);
    assert!(matches!(error, ReplayMismatch::RecordDiffers { .. }));
    let before_host = replay(graph(17)?, &log[..first - 1])?;
    let error = catch_up(before_host, &log[first - 1..])
        .err()
        .ok_or("accepted modified tail")?;
    assert_eq!(error.index(), 1);
    let restored = State::restore(graph(17)?, &bytes)?;
    let error = catch_up(restored, &log[first..])
        .err()
        .ok_or("accepted modified suffix")?;
    assert_eq!(error.index(), 0);
    Ok(())
}

#[test]
fn reordered_object_keys_are_not_the_same_record() -> TestResult<()> {
    let mut log = uninterrupted()?.log;
    let index = log
        .iter()
        .position(
            |record| matches!(record, Record::Emitted { token, .. } if token.payload.is_object()),
        )
        .ok_or("missing routed object")?;
    let prefix = replay(graph(17)?, &log[..index])?;
    let Record::Emitted { token, .. } = &mut log[index] else {
        return Err("missing emission".into());
    };
    let reordered = json!({"first": 1, "second": 2});
    assert_eq!(*token.payload, reordered);
    assert_ne!(to_string(&token.payload)?, to_string(&reordered)?);
    token.payload = Rc::new(reordered);
    let error = replay(graph(17)?, &log).err().ok_or("ignored key order")?;
    assert_eq!(error.index(), index);
    assert!(matches!(
        catch_up(prefix, &log[index..]),
        Err(ReplayMismatch::RecordDiffers { index: 0, .. })
    ));
    Ok(())
}

#[test]
fn state_larger_than_the_snapshot_interval_keeps_every_output() -> TestResult<()> {
    let checked = || {
        check(Graph {
            params: Default::default(),
            env: Default::default(),
            nodes: (0..20).map(|id| Node::new(format!("task{id}"))).collect(),
            entries: (0..20).map(NodeId::new).collect(),
            ..Graph::default()
        })
        .map_err(|issues| format!("invalid fixture: {issues:?}"))
    };
    let (state, out) = apply(start(checked()?), Event::default(), Out::default());
    let (mut state, mut out) = apply(
        state,
        Event::Admitted {
            firing: None,
            attempt: 0,
            decision: Admission::Admit,
        },
        out,
    );
    for id in 1..=20 {
        let firing = FiringId::new(id);
        (state, out) = apply(
            state,
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Skip(Outcome::new(
                    Status::Success,
                    json!({
                        "id": id, "data": "x".repeat(220_000),
                    }),
                )),
            },
            out,
        );
        (state, out) = apply(
            state,
            Event::Routed {
                firing,
                attempt: 1,
                choices: Vec::new(),
            },
            out,
        );
    }
    let image = state.snapshot()?;
    assert!(image.len() > scarlett_flow::limits::MAX_SNAPSHOT_BYTES);
    let restored = State::restore(checked()?, &image)?;
    assert!(restored.finished());
    assert_eq!(restored.status(), RunStatus::Success);
    for id in 0..20 {
        let result = restored.result(NodeId::new(id)).ok_or("missing task")?;
        assert_eq!(result.output["id"], id + 1);
        assert_eq!(result.output["data"].as_str().map(str::len), Some(220_000));
    }
    Ok(())
}

#[test]
fn malformed_record_is_rejected_before_recursive_copy_or_serialization() -> TestResult<()> {
    let mut value = serde_json::Value::Null;
    for _ in 0..20_000 {
        value = serde_json::Value::Array(vec![value]);
    }
    let record = Record::Host(Event::Deliver {
        firing: FiringId::new(1),
        value,
    });
    let result = replay(graph(10)?, std::slice::from_ref(&record));
    if let Record::Host(Event::Deliver { mut value, .. }) = record {
        while let serde_json::Value::Array(mut items) = value {
            value = items.pop().ok_or("missing nested item")?;
        }
    }
    assert!(matches!(
        result,
        Err(ReplayMismatch::InvalidRecord { index: 0 })
    ));
    Ok(())
}

#[test]
fn snapshots_require_the_original_graph_and_intact_bytes() -> TestResult<()> {
    let log = uninterrupted()?.log;
    let state = replay(graph(17)?, &log)?;
    let mut bytes = state.snapshot()?;
    assert!(State::restore(graph(17)?, &bytes).is_ok());
    assert!(State::restore(graph(18)?, &bytes).is_err());
    let middle = bytes.len() / 2;
    assert!(State::restore(graph(17)?, &bytes[..middle]).is_err());
    bytes[middle] ^= 1;
    assert!(State::restore(graph(17)?, &bytes).is_err());
    Ok(())
}
