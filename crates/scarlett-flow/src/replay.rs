mod alternatives;

pub use alternatives::{AlternativeReplay, AlternativeReplayError, replay_alternative};
pub use crate::engine::owed;
use crate::engine::replay_input;
use crate::{CheckedGraph, Out, Record, State, apply, start};

#[derive(Debug, thiserror::Error)]
pub enum ReplayMismatch {
    #[error("record {index} differs from the engine output")]
    RecordDiffers {
        index: usize,
        expected: Box<Record>,
        actual: Box<Record>,
    },
    #[error("unexpected engine record at index {index}")]
    UnexpectedEngineRecord { index: usize, actual: Box<Record> },
    #[error("invalid record at index {index}")]
    InvalidRecord { index: usize },
    #[error("host event at index {index} produced no record")]
    SuppressedHost { index: usize },
}

impl ReplayMismatch {
    #[must_use]
    pub fn index(&self) -> usize {
        match self {
            Self::RecordDiffers { index, .. }
            | Self::UnexpectedEngineRecord { index, .. }
            | Self::InvalidRecord { index }
            | Self::SuppressedHost { index } => *index,
        }
    }
}

pub fn replay(graph: CheckedGraph, log: &[Record]) -> Result<State, ReplayMismatch> {
    catch_up(start(graph), log)
}

fn host_event_or_unexpected(
    actual: &Record,
    index: usize,
) -> Result<&crate::engine::Event, ReplayMismatch> {
    match actual {
        Record::Host(event) => Ok(event),
        Record::Emitted { .. } => Err(ReplayMismatch::UnexpectedEngineRecord {
            index,
            actual: Box::new(actual.clone()),
        }),
        Record::Applied { .. } => Err(ReplayMismatch::UnexpectedEngineRecord {
            index,
            actual: Box::new(actual.clone()),
        }),
        Record::Expanded { .. } => Err(ReplayMismatch::UnexpectedEngineRecord {
            index,
            actual: Box::new(actual.clone()),
        }),
        Record::FailFast(_) => Err(ReplayMismatch::UnexpectedEngineRecord {
            index,
            actual: Box::new(actual.clone()),
        }),
        Record::Error(_) => Err(ReplayMismatch::UnexpectedEngineRecord {
            index,
            actual: Box::new(actual.clone()),
        }),
    }
}

fn fetch_expected_from_out(
    out: &Out,
    offset: usize,
    index: usize,
) -> Result<(&Record, usize), ReplayMismatch> {
    let record = out.records.get(offset);
    match record {
        Some(record) => {
            let next_offset = offset
                .checked_add(1)
                .ok_or(ReplayMismatch::SuppressedHost { index })?;
            Ok((record, next_offset))
        }
        None => Err(ReplayMismatch::SuppressedHost { index }),
    }
}

fn serialize_expected_and_actual(
    expected: &Record,
    actual: &Record,
    index: usize,
    bytes: &mut Vec<u8>,
) -> Result<bool, ReplayMismatch> {
    bytes.clear();
    serde_json::to_writer(&mut *bytes, expected)
        .map_err(|_| ReplayMismatch::InvalidRecord { index })?;
    let split = bytes.len();
    serde_json::to_writer(&mut *bytes, actual)
        .map_err(|_| ReplayMismatch::InvalidRecord { index })?;
    let (first, second) = bytes.split_at(split);
    Ok(first == second)
}

fn process_one(
    mut state: State,
    mut out: Out,
    mut offset: usize,
    index: usize,
    actual: &Record,
) -> Result<(State, Out, usize), ReplayMismatch> {
    let mut bytes: Vec<u8> = Vec::new();
    let pending = state.replay_pending.pop_front();
    let expected_first = pending.as_ref().or_else(|| out.records.get(offset));
    if !replay_input(&state, actual, expected_first) {
        return Err(ReplayMismatch::InvalidRecord { index });
    }
    if expected_first.is_none() {
        let event = host_event_or_unexpected(actual, index)?;
        (state, out) = apply(state, event.clone(), out);
        offset = 0;
    }
    let expected = match &pending {
        Some(record) => record,
        None => {
            let (record, next_offset) = fetch_expected_from_out(&out, offset, index)?;
            offset = next_offset;
            record
        }
    };
    if !serialize_expected_and_actual(expected, actual, index, &mut bytes)? {
        return Err(ReplayMismatch::RecordDiffers {
            index,
            expected: Box::new(expected.clone()),
            actual: Box::new(actual.clone()),
        });
    }
    Ok((state, out, offset))
}

pub fn catch_up(state: State, tail: &[Record]) -> Result<State, ReplayMismatch> {
    observe_replay(state, tail, |_, _| {})
}

pub fn observe_replay(
    mut state: State,
    tail: &[Record],
    mut before: impl FnMut(&State, &Record),
) -> Result<State, ReplayMismatch> {
    let mut out = Out::default();
    let mut offset = 0usize;
    let count = tail.len();
    for index in 0..count {
        let actual = tail
            .get(index)
            .ok_or(ReplayMismatch::InvalidRecord { index })?;
        before(&state, actual);
        let (next_state, next_out, next_offset) = process_one(state, out, offset, index, actual)?;
        state = next_state;
        out = next_out;
        offset = next_offset;
    }
    let rest = out.records.drain(offset..).collect::<Vec<Record>>();
    state.replay_pending.extend(rest);
    Ok(state)
}
