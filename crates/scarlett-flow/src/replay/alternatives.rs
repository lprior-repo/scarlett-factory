use crate::engine::{Choice, Command, ErrorKind, Event};
use crate::limits::MAX_LOG_RECORDS;
use crate::{CheckedGraph, Out, Record, State, apply, start};

#[derive(Debug, thiserror::Error)]
pub enum AlternativeReplayError {
    #[error("historical log exceeds the record limit")]
    TooManyRecords,
    #[error("historical log is invalid: {0}")]
    InvalidHistory(#[from] super::ReplayMismatch),
    #[error("the proposed decisions diverged at record {index}: {error:?}")]
    Diverged { index: usize, error: ErrorKind },
    #[error("proposed replay produced too many commands")]
    TooManyCommands,
}

pub struct AlternativeReplay {
    pub state: State,
    pub commands: Vec<Command>,
}

pub fn replay_alternative(
    graph: CheckedGraph,
    log: &[Record],
    mut decide: impl FnMut(&Event) -> Option<Vec<Choice>>,
) -> Result<AlternativeReplay, AlternativeReplayError> {
    if log.len() > MAX_LOG_RECORDS {
        return Err(AlternativeReplayError::TooManyRecords);
    }
    super::replay(graph.clone(), log)?;
    let mut state = start(graph);
    let mut commands = Vec::new();
    for (index, record) in log.iter().enumerate() {
        let Record::Host(original) = record else { continue };
        let event = match original {
            Event::Routed { firing, attempt, choices } => Event::Routed {
                firing: *firing,
                attempt: *attempt,
                choices: decide(original).unwrap_or_else(|| choices.clone()),
            },
            _ => original.clone(),
        };
        let (next, mut out) = apply(state, event, Out::default());
        if let Some(Record::Error(error)) = out.records.iter().find(|record| matches!(record, Record::Error(_))) {
            return Err(AlternativeReplayError::Diverged { index, error: *error });
        }
        if out.commands.len() > MAX_LOG_RECORDS.saturating_sub(commands.len()) {
            return Err(AlternativeReplayError::TooManyCommands);
        }
        commands.append(&mut out.commands);
        state = next;
    }
    Ok(AlternativeReplay { state, commands })
}
