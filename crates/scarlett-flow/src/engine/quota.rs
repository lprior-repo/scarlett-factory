#![forbid(unsafe_code)]

use super::State;
use super::protocol::{Admission, Command, ErrorKind, Event, Out, Outcome, Record, RunStatus};
use crate::limits::{MAX_LOG_BYTES, MAX_LOG_RECORDS, MAX_PAYLOAD_BYTES};
use serde::Serialize;
use serde_json::Value;
use std::io::{self, Write};
use std::rc::Rc;

const MAX_DEPTH: usize = 64;
const HOST_WRAPPER_BYTES: usize = b"{\"Host\":}".len();
const LIMIT_RECORD_BYTES: usize = b"{\"Error\":\"Limit\"}".len();
const MAX_DRAIN_NODES: usize = 1_048_576;

const _: () = assert!(MAX_DEPTH >= 1);
const _: () = assert!(MAX_DEPTH <= 1024);
const _: () = assert!(HOST_WRAPPER_BYTES >= 1);
const _: () = assert!(HOST_WRAPPER_BYTES <= 1024);
const _: () = assert!(LIMIT_RECORD_BYTES >= 1);
const _: () = assert!(LIMIT_RECORD_BYTES <= 1024);
const _: () = assert!(MAX_DRAIN_NODES >= 1);

struct Counter {
    bytes: u64,
}

impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let added =
            u64::try_from(bytes.len()).map_err(|_| io::Error::other("serialized size overflow"))?;
        self.bytes = self
            .bytes
            .checked_add(added)
            .ok_or_else(|| io::Error::other("serialized size overflow"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn value_depth(value: &Value, depth: usize) -> bool {
    within_depth(value, MAX_DEPTH.saturating_sub(depth))
}

fn push_children<'a>(current: &'a Value, depth: usize, stack: &mut Vec<(&'a Value, usize)>) {
    match current {
        Value::Array(values) => {
            for item in values {
                stack.push((item, depth + 1));
            }
        }
        Value::Object(values) => {
            for item in values.values() {
                stack.push((item, depth + 1));
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn within_depth(value: &Value, remaining: usize) -> bool {
    let mut stack: Vec<(&Value, usize)> = Vec::new();
    stack.push((value, 0));
    while let Some((current, depth)) = stack.pop() {
        if matches!(current, Value::Array(_) | Value::Object(_)) {
            if depth >= remaining {
                return false;
            }
            push_children(current, depth, &mut stack);
        }
    }
    true
}

fn generated_depth(value: &Value) -> usize {
    let mut max_depth = 0usize;
    let mut stack: Vec<(&Value, usize)> = Vec::new();
    stack.push((value, 1));
    while let Some((current, depth)) = stack.pop() {
        if matches!(current, Value::Array(_) | Value::Object(_)) {
            if depth > max_depth {
                max_depth = depth;
            }
            if depth < MAX_DEPTH {
                push_children(current, depth, &mut stack);
            }
        }
    }
    max_depth
}

fn engine_payload(record: &Record) -> Option<&Value> {
    match record {
        Record::Emitted { token, .. } => Some(&token.payload),
        Record::Expanded { items, .. } => Some(items),
        Record::Host(_) => None,
        Record::Applied { .. } => None,
        Record::FailFast(_) => None,
        Record::Error(_) => None,
    }
}

pub(crate) fn replay_input(state: &State, record: &Record, expected: Option<&Record>) -> bool {
    if let Record::Host(event) = record {
        return admit(state, event).is_some();
    }
    let Some(payload) = engine_payload(record) else {
        return true;
    };
    if !value_depth(payload, 0)
        && !expected
            .and_then(engine_payload)
            .is_some_and(|trusted| within_depth(payload, generated_depth(trusted)))
    {
        return false;
    }
    size(record).is_some_and(|bytes| bytes <= MAX_LOG_BYTES)
}

fn outcome_depth(outcome: &Outcome, depth: usize) -> bool {
    let mut current = Some((outcome, depth));
    while let Some((current_outcome, current_depth)) = current {
        if current_depth > MAX_DEPTH {
            return false;
        }
        if !value_depth(&current_outcome.output, current_depth)
            || !current_outcome
                .kv
                .values()
                .all(|item| value_depth(item, current_depth))
            || !current_outcome
                .metrics
                .values()
                .all(|item| value_depth(item, current_depth))
            || !current_outcome
                .splice
                .iter()
                .flat_map(|splice| &splice.pieces)
                .flat_map(|piece| &piece.nodes)
                .all(|node| value_depth(&node.config, current_depth))
        {
            return false;
        }
        current = current_outcome
            .original
            .as_deref()
            .map(|original| (original, current_depth + 1));
    }
    true
}

pub(super) fn size<T: Serialize>(value: &T) -> Option<usize> {
    let mut counter = Counter { bytes: 0 };
    match serde_json::to_writer(&mut counter, value) {
        Ok(()) => match usize::try_from(counter.bytes) {
            Ok(bytes) => Some(bytes),
            Err(_) => None,
        },
        Err(_) => None,
    }
}

fn values_ok(event: &Event) -> bool {
    match event {
        Event::Started { context, .. } => value_depth(context, 0),
        Event::StartedWithCounts { context, .. } => value_depth(context, 0),
        Event::StartedUnder { context, .. } => value_depth(context, 0),
        Event::Progress { value, .. } => value_depth(value, 0),
        Event::Admitted {
            decision: Admission::Skip(outcome),
            ..
        } => outcome_depth(outcome, 0),
        Event::Finished { outcome, .. } => outcome_depth(outcome, 0),
        Event::Deliver { value, .. } => value_depth(value, 0),
        _ => true,
    }
}

pub(super) fn admit(_state: &State, event: &Event) -> Option<usize> {
    if let Event::StartedWithCounts { prior_firings, .. } = event {
        if prior_firings.len() > crate::limits::ATT3_MAX_GRAPH_NODES {
            return None;
        }
    }
    if !values_ok(event) {
        return None;
    }
    let bytes = size(event)?;
    if bytes <= MAX_PAYLOAD_BYTES {
        Some(bytes)
    } else {
        None
    }
}

enum Drain {
    Value(Value),
    Array(std::vec::IntoIter<Value>),
    Object(serde_json::map::IntoIter),
}

fn drain_scalar(value: Value, pending: &mut Vec<Drain>) {
    match value {
        Value::Array(values) => pending.push(Drain::Array(values.into_iter())),
        Value::Object(values) => pending.push(Drain::Object(values.into_iter())),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

fn discard_value(value: Value, pending: &mut Vec<Drain>) {
    pending.push(Drain::Value(value));
    while let Some(item) = pending.pop() {
        match item {
            Drain::Value(value) => drain_scalar(value, pending),
            Drain::Array(mut values) => {
                if let Some(value) = values.next() {
                    pending.push(Drain::Array(values));
                    pending.push(Drain::Value(value));
                }
            }
            Drain::Object(mut values) => {
                if let Some((_, value)) = values.next() {
                    pending.push(Drain::Object(values));
                    pending.push(Drain::Value(value));
                }
            }
        }
    }
}

fn discard_outcome(outcome: &mut Outcome, pending: &mut Vec<Drain>) {
    let output = std::mem::replace(&mut outcome.output, Rc::new(Value::Null));
    if let Some(value) = Rc::into_inner(output) {
        discard_value(value, pending);
    }
    let kv = std::mem::take(&mut outcome.kv);
    for value in kv.into_values() {
        discard_value(value, pending);
    }
    let metrics = std::mem::take(&mut outcome.metrics);
    for (_, value) in metrics {
        discard_value(value, pending);
    }
    let Some(splice) = std::mem::take(&mut outcome.splice) else {
        return;
    };
    for node in splice.pieces.into_iter().flat_map(|piece| piece.nodes) {
        if let Some(value) = Rc::into_inner(node.config) {
            discard_value(value, pending);
        }
    }
}

pub(super) fn discard(event: Event) {
    let mut pending = Vec::new();
    match event {
        Event::Started { context, .. }
        | Event::StartedUnder { context, .. }
        | Event::StartedWithCounts { context, .. } => {
            if let Some(value) = Rc::into_inner(context) {
                discard_value(value, &mut pending);
            }
        }
        Event::Progress { value, .. } | Event::Deliver { value, .. } => {
            discard_value(value, &mut pending);
        }
        Event::Admitted {
            decision: Admission::Skip(mut outcome),
            ..
        }
        | Event::Finished { mut outcome, .. } => {
            discard_outcome(&mut outcome, &mut pending);
            let mut rest = outcome.original.take();
            while let Some(mut next) = rest {
                discard_outcome(&mut next, &mut pending);
                rest = next.original.take();
            }
        }
        _ => {}
    }
}

fn record_size(record: &Record, accepted: Option<usize>) -> Option<usize> {
    match (record, accepted) {
        (Record::Host(_), Some(event_bytes)) => event_bytes.checked_add(HOST_WRAPPER_BYTES),
        (Record::Error(ErrorKind::Limit), _) => Some(LIMIT_RECORD_BYTES),
        _ => size(record),
    }
}

fn measure_records(out: &Out, accepted: Option<usize>) -> (usize, usize, bool) {
    let mut bytes = 0usize;
    let mut valid = true;
    for (index, record) in out.records.iter().enumerate() {
        let record_bytes = match record_size(record, accepted.filter(|_| index == 0)) {
            Some(record_bytes) => record_bytes,
            None => {
                valid = false;
                break;
            }
        };
        let Some(next_bytes) = bytes.checked_add(record_bytes) else {
            valid = false;
            break;
        };
        bytes = next_bytes;
    }
    (out.records.len(), bytes, valid)
}

fn fits_reserved(state: &State, count: usize, bytes: usize, valid: bool) -> bool {
    if !valid {
        return false;
    }
    if state.finished() {
        return super::guards::fits(state.log_count, count, MAX_LOG_RECORDS)
            && super::guards::fits(state.log_bytes, bytes, MAX_LOG_BYTES);
    }
    let reserve_bytes = MAX_PAYLOAD_BYTES
        .checked_add(HOST_WRAPPER_BYTES)
        .and_then(|value| value.checked_add(LIMIT_RECORD_BYTES));
    reserve_bytes.is_some_and(|reserve| {
        state
            .log_count
            .checked_add(count)
            .is_some_and(|end| end <= MAX_LOG_RECORDS.saturating_sub(2))
            && state
                .log_bytes
                .checked_add(bytes)
                .is_some_and(|end| end <= MAX_LOG_BYTES.saturating_sub(reserve))
    })
}

fn commit_fits(state: &mut State, count: usize, bytes: usize) {
    let Some(next_count) = state.log_count.checked_add(count) else {
        return;
    };
    let Some(next_bytes) = state.log_bytes.checked_add(bytes) else {
        return;
    };
    state.log_count = next_count;
    state.log_bytes = next_bytes;
    state.commit_growth();
}

fn clear_finished_turn(state: &mut State, out: &mut Out, had_finish: bool) -> bool {
    if state.finished() && !had_finish {
        let turn_errors = out
            .records
            .iter()
            .filter(|record| matches!(record, Record::Error(_)))
            .count();
        state
            .errors
            .truncate(state.errors.len().saturating_sub(turn_errors));
        out.records.clear();
        out.commands.clear();
        return true;
    }
    false
}

fn kill_running_firings(
    state: &mut State,
    started_this_turn: &[crate::ids::FiringId],
) -> Vec<crate::ids::FiringId> {
    let firing_count = state.firings.len();
    let mut killed = Vec::new();
    for index in 0..firing_count {
        let id = match u32::try_from(index + 1) {
            Ok(raw) => crate::ids::FiringId::new(raw),
            Err(_) => continue,
        };
        let running = state
            .firing(id)
            .is_some_and(|firing| firing.stage == super::state::Stage::Running);
        if running && !started_this_turn.contains(&id) {
            if let Some(firing) = state.firing_mut(id) {
                firing.killed = true;
                firing.cancelled = true;
            }
            killed.push(id);
        }
        super::state::close(state, id);
    }
    killed
}

fn release_acquired_scopes(state: &mut State, acquired_scopes: &[crate::ids::ScopeId]) {
    for scope in acquired_scopes {
        if let Some(held) = state.held.get_mut(scope.as_usize()) {
            *held = false;
        }
    }
}

fn release_held_scopes(state: &mut State, out: &mut Out) {
    for index in 0..state.held.len() {
        let Some(held) = state.held.get_mut(index) else {
            continue;
        };
        if *held {
            *held = false;
            let scope = match u32::try_from(index) {
                Ok(raw) => crate::ids::ScopeId::new(raw),
                Err(_) => continue,
            };
            out.commands.push(Command::Release(scope));
        }
    }
}

fn never_ran(state: &mut State) -> Vec<crate::ids::NodeId> {
    state
        .slots
        .iter()
        .enumerate()
        .filter_map(|(index, slot)| {
            let node_id = match u32::try_from(index) {
                Ok(raw) => crate::ids::NodeId::new(raw),
                Err(_) => return None,
            };
            (slot.result.is_none() && state.live.active(node_id)).then_some(node_id)
        })
        .collect()
}

fn finish_terminal(state: &mut State, out: &mut Out, had_finish: bool) {
    if !state.finished() || had_finish {
        let status = if state.root_cancel || state.root_kill {
            RunStatus::Cancelled
        } else {
            RunStatus::Failed
        };
        state.status = status;
        state.phase = super::state::Phase::Finished;
        state.restart = None;
        state.errors.push(ErrorKind::Limit);
        out.commands.push(Command::Finish {
            status,
            restart: None,
            never_ran: never_ran(state),
        });
    }
}

fn started_this_turn(out: &Out) -> Vec<crate::ids::FiringId> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Start { firing, .. } => Some(*firing),
            _ => None,
        })
        .collect()
}

fn acquired_scopes(out: &Out) -> Vec<crate::ids::ScopeId> {
    out.commands
        .iter()
        .filter_map(|command| match command {
            Command::Acquire(scope) => Some(*scope),
            _ => None,
        })
        .collect()
}

fn discard_turn_controls(out: &mut Out, acquired_scopes: &[crate::ids::ScopeId]) {
    out.commands.retain(|command| match command {
        Command::Release(scope) => !acquired_scopes.iter().any(|acquired| acquired == scope),
        _ => false,
    });
}

fn push_kill_commands(out: &mut Out, killed: &[crate::ids::FiringId]) {
    for firing in killed {
        out.commands.push(Command::Control {
            firing: *firing,
            control: super::protocol::Control::Kill,
        });
    }
}

fn replace_terminal(state: &mut State, out: &mut Out, accepted: Option<usize>, had_finish: bool) {
    if clear_finished_turn(state, out, had_finish) {
        return;
    }
    if out.records.is_empty() {
        return;
    }
    let Some(first_record) = out.records.first() else {
        return;
    };
    let Some(host_bytes) = record_size(first_record, accepted) else {
        return;
    };
    let Some(retained_bytes) = host_bytes.checked_add(LIMIT_RECORD_BYTES) else {
        return;
    };
    if !super::guards::fits(state.log_count, 2, MAX_LOG_RECORDS) {
        return;
    }
    if !super::guards::fits(state.log_bytes, retained_bytes, MAX_LOG_BYTES) {
        return;
    }
    let turn_errors = out
        .records
        .iter()
        .filter(|record| matches!(record, Record::Error(_)))
        .count();
    state
        .errors
        .truncate(state.errors.len().saturating_sub(turn_errors));
    let started = started_this_turn(out);
    let killed = kill_running_firings(state, &started);
    state.additions.clear();
    state.parked.clear();
    state.queue.clear();
    out.records.truncate(1);
    out.records.push(Record::Error(ErrorKind::Limit));
    let acquired = acquired_scopes(out);
    release_acquired_scopes(state, &acquired);
    discard_turn_controls(out, &acquired);
    push_kill_commands(out, &killed);
    release_held_scopes(state, out);
    finish_terminal(state, out, had_finish);
    let Some(next_count) = state.log_count.checked_add(2) else {
        return;
    };
    let Some(next_bytes) = state.log_bytes.checked_add(retained_bytes) else {
        return;
    };
    state.log_count = next_count;
    state.log_bytes = next_bytes;
}

fn account_inner(state: &mut State, out: &mut Out, accepted: Option<usize>) {
    let (count, bytes, valid) = measure_records(out, accepted);
    if fits_reserved(state, count, bytes, valid) {
        commit_fits(state, count, bytes);
        return;
    }
    state.rollback_growth();
    let had_finish = out
        .commands
        .iter()
        .any(|command| matches!(command, Command::Finish { .. }));
    replace_terminal(state, out, accepted, had_finish);
}

pub(super) fn account(state: &mut State, out: &mut Out, accepted: Option<usize>) {
    account_inner(state, out, accepted);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflowing_two_expansions_restores_without_an_orphaned_resolution() -> Result<(), String> {
        use crate::engine::{Choice, apply, start};
        use crate::graph::{Edge, EdgeId, Fanout, Graph, Group, Join, Node, NodeId};
        use crate::ids::FiringId;

        let graph = || {
            let mut root = Node::new("root");
            root.groups = (0..3)
                .map(|id| Group::first(vec![EdgeId::new(id)]))
                .collect();
            let mut first = Node::new("first");
            let mut second = Node::new("second");
            for fan in [&mut first, &mut second] {
                fan.join = Join::Any;
                fan.fanout = Some(Fanout {
                    items: "[1]".into(),
                    ..Fanout::default()
                });
            }
            let mut skip = Node::new("skip");
            skip.condition = Some("false".into());
            skip.groups = vec![Group::first(vec![EdgeId::new(3)])];
            crate::check(Graph {
                entries: vec![NodeId::new(0)],
                nodes: vec![root, first, skip, second],
                edges: [(0, 1), (0, 2), (0, 3), (2, 3)]
                    .into_iter()
                    .enumerate()
                    .map(|(id, (from, to))| {
                        let edge_id = u32::try_from(id).ok().map(crate::ids::EdgeId::new);
                        let from_id = u32::try_from(from).ok().map(crate::ids::NodeId::new);
                        let to_id = u32::try_from(to).ok().map(crate::ids::NodeId::new);
                        match (edge_id, from_id, to_id) {
                            (Some(edge_id), Some(from_id), Some(to_id)) => {
                                Edge::new(edge_id, from_id, to_id)
                            }
                            _ => unreachable!(),
                        }
                    })
                    .collect(),
                params: Default::default(),
                env: Default::default(),
                ..Graph::default()
            })
            .map_err(|issues| format!("{issues:?}"))
        };
        let mut state = start(graph()?);
        let firing = FiringId::new(1);
        let mut out = Out::default();
        for event in [
            Event::default(),
            Event::Admitted {
                firing: None,
                attempt: 0,
                decision: Admission::Admit,
            },
            Event::Admitted {
                firing: Some(firing),
                attempt: 1,
                decision: Admission::Admit,
            },
            Event::StepStarted { firing, attempt: 1 },
            Event::Finished {
                firing,
                attempt: 1,
                outcome: Outcome::new(super::super::Status::Success, Value::Null),
            },
        ] {
            (state, out) = apply(state, event, out);
        }
        state.log_count = MAX_LOG_RECORDS - 3;
        state.log_bytes = MAX_LOG_RECORDS;
        let choices = (0..3)
            .map(|group| Choice {
                group,
                edge: Some(EdgeId::new(group)),
                draw: None,
                reason: None,
                blocked: false,
            })
            .collect();
        let (state, _) = apply(
            state,
            Event::Routed {
                firing,
                attempt: 1,
                choices,
            },
            out,
        );
        assert_eq!(state.errors(), &[ErrorKind::Limit]);
        let bytes = state.snapshot().map_err(|error| error.to_string())?;
        let restored = State::restore(graph()?, &bytes).map_err(|error| error.to_string())?;
        assert_eq!(restored.live().graph().nodes.len(), 4);
        assert_eq!(restored.status(), RunStatus::Failed);
        assert!(restored.finished());
        assert!(crate::owed(&restored).is_empty());
        Ok(())
    }

    #[test]
    fn terminal_limit_replaces_controls_instead_of_duplicating_them() -> Result<(), String> {
        use crate::engine::{Control, Target, apply, start};
        use crate::graph::{Graph, Node, NodeId};
        use crate::ids::FiringId;

        for stop in [Event::Cancel(Target::Root), Event::Kill(Target::Root)] {
            let graph = crate::check(Graph {
                nodes: vec![Node::new("running")],
                entries: vec![NodeId::new(0)],
                params: Default::default(),
                env: Default::default(),
                ..Graph::default()
            })
            .map_err(|issues| format!("{issues:?}"))?;
            let firing = FiringId::new(1);
            let mut state = start(graph);
            let mut out = Out::default();
            for event in [
                Event::default(),
                Event::Admitted {
                    firing: None,
                    attempt: 0,
                    decision: Admission::Admit,
                },
                Event::Admitted {
                    firing: Some(firing),
                    attempt: 1,
                    decision: Admission::Admit,
                },
                Event::StepStarted { firing, attempt: 1 },
            ] {
                (state, out) = apply(state, event, out);
            }
            state.log_count = MAX_LOG_RECORDS - 2;
            state.log_bytes = state.log_bytes.max(state.log_count);
            (state, out) = apply(state, stop, out);
            assert!(state.finished());
            assert_eq!(state.log_count, MAX_LOG_RECORDS);
            assert_eq!(state.errors(), &[ErrorKind::Limit]);
            assert!(matches!(out.commands.as_slice(), [
                Command::Control { firing: id, control: Control::Kill },
                Command::Release(_),
                Command::Finish { status: RunStatus::Cancelled, .. },
            ] if *id == firing));
            let late = [Record::Host(Event::default())];
            assert!(matches!(
                crate::catch_up(state, &late),
                Err(crate::ReplayMismatch::SuppressedHost { index: 0 })
            ));
        }
        Ok(())
    }

    #[test]
    fn host_accounting_matches_serde_bytes() -> Result<(), &'static str> {
        let event = Event::RejectedPayload;
        let Some(event_bytes) = size(&event) else {
            return Err("event serializes");
        };
        let record = Record::Host(event);
        assert_eq!(record_size(&record, Some(event_bytes)), size(&record));
        Ok(())
    }

    #[test]
    fn host_wrapper_length_handles_escaped_payloads() -> Result<(), &'static str> {
        let event = Event::Progress {
            firing: crate::ids::FiringId::new(1),
            attempt: 0,
            value: Value::String("quote\" slash\\ newline\n".to_owned()),
        };
        let Some(event_bytes) = size(&event) else {
            return Err("event serializes");
        };
        let record = Record::Host(event);
        assert_eq!(record_size(&record, Some(event_bytes)), size(&record));
        Ok(())
    }

    #[test]
    fn limit_record_length_matches_serde() -> Result<(), &'static str> {
        let record = Record::Error(ErrorKind::Limit);
        assert_eq!(LIMIT_RECORD_BYTES, b"{\"Error\":\"Limit\"}".len());
        assert_eq!(Some(LIMIT_RECORD_BYTES), size(&record));
        Ok(())
    }
}
