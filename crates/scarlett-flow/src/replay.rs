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

pub fn catch_up(mut state: State, tail: &[Record]) -> Result<State, ReplayMismatch> {
    let mut out = Out::default();
    let mut offset = 0;
    let mut bytes = Vec::new();
    for (index, actual) in tail.iter().enumerate() {
        let pending = state.replay_pending.pop_front();
        let expected = pending.as_ref().or_else(|| out.records.get(offset));
        if !replay_input(&state, actual, expected) {
            return Err(ReplayMismatch::InvalidRecord { index });
        }
        if expected.is_none() {
            let Record::Host(event) = actual else {
                return Err(ReplayMismatch::UnexpectedEngineRecord {
                    index,
                    actual: Box::new(actual.to_owned()),
                });
            };
            (state, out) = apply(state, event.to_owned(), out);
            offset = 0;
        }
        let expected = match &pending {
            Some(record) => record,
            None => {
                let record = out
                    .records
                    .get(offset)
                    .ok_or(ReplayMismatch::SuppressedHost { index })?;
                offset += 1;
                record
            }
        };
        bytes.clear();
        serde_json::to_writer(&mut bytes, expected)
            .map_err(|_| ReplayMismatch::InvalidRecord { index })?;
        let split = bytes.len();
        serde_json::to_writer(&mut bytes, actual)
            .map_err(|_| ReplayMismatch::InvalidRecord { index })?;
        if bytes[..split] != bytes[split..] {
            return Err(ReplayMismatch::RecordDiffers {
                index,
                expected: Box::new(expected.to_owned()),
                actual: Box::new(actual.to_owned()),
            });
        }
    }
    state.replay_pending.extend(out.records.drain(offset..));
    Ok(state)
}
