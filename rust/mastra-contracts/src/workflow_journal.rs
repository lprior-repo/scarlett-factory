//! Materialization of JSON workflow state from the pinned Core journal contract.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::Value;

use crate::workflow_state::{OwnedPatchOp, PatchApplyError, apply_owned_ops};

/// A state version in a run's journal.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateVersion {
    pub seq: u64,
    #[serde(default)]
    pub draft: bool,
}

/// A nested run's reference to another run's state version.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateRef {
    pub seq: u64,
    #[serde(default)]
    pub draft: bool,
    pub workflow_name: String,
    pub run_id: String,
}

/// The JSON-relevant workflow journal entries.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum WorkflowRunEntry {
    Step {
        seq: u64,
        step_id: String,
        result: Value,
        #[serde(default)]
        first_seq: Option<u64>,
    },
    StepPatch {
        seq: u64,
        step_id: String,
        ops: Vec<OwnedPatchOp>,
    },
    State {
        seq: u64,
        state: Value,
    },
    StatePatch {
        seq: u64,
        ops: Vec<OwnedPatchOp>,
    },
    StateBase {
        seq: u64,
        base: StateRef,
    },
    StateDraft {
        seq: u64,
        #[serde(flatten)]
        draft: StateDraft,
    },
}

/// A snapshot draft or a delta based on another version of the same run.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum StateDraft {
    Full {
        state: Value,
    },
    Patch {
        on: StateVersion,
        ops: Vec<OwnedPatchOp>,
    },
}

impl WorkflowRunEntry {
    pub(crate) fn seq(&self) -> u64 {
        match self {
            Self::Step { seq, .. }
            | Self::StepPatch { seq, .. }
            | Self::State { seq, .. }
            | Self::StatePatch { seq, .. }
            | Self::StateBase { seq, .. }
            | Self::StateDraft { seq, .. } => *seq,
        }
    }
}

/// A draft chain cannot be resolved or a patch falls outside the portable JSON contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkflowJournalError {
    MissingDraft(u64),
    DraftCycle(u64),
    Patch(PatchApplyError),
}

impl std::fmt::Display for WorkflowJournalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingDraft(seq) => {
                write!(formatter, "Storage v2 state draft {seq} is not stored")
            }
            Self::DraftCycle(seq) => {
                write!(formatter, "Storage v2 state draft {seq} has a cyclic base")
            }
            Self::Patch(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for WorkflowJournalError {}

impl From<PatchApplyError> for WorkflowJournalError {
    fn from(error: PatchApplyError) -> Self {
        Self::Patch(error)
    }
}

enum StateBase<'a> {
    Full(&'a Value),
    Ref(&'a StateRef),
}

struct StateChain<'a> {
    base: Option<StateBase<'a>>,
    committed: &'a [WorkflowRunEntry],
}

fn chain<'a>(
    entries: &'a [WorkflowRunEntry],
    at: Option<&StateVersion>,
    mut draft_patch: impl FnMut(&'a [OwnedPatchOp]),
) -> Result<StateChain<'a>, WorkflowJournalError> {
    let mut version = at;
    let mut remaining = entries.len();
    while let Some(current) = version.filter(|current| current.draft) {
        let index = entries
            .binary_search_by_key(&current.seq, WorkflowRunEntry::seq)
            .map_err(|_| WorkflowJournalError::MissingDraft(current.seq))?;
        let WorkflowRunEntry::StateDraft { draft, .. } = &entries[index] else {
            return Err(WorkflowJournalError::MissingDraft(current.seq));
        };
        remaining = remaining
            .checked_sub(1)
            .ok_or(WorkflowJournalError::DraftCycle(current.seq))?;
        match draft {
            StateDraft::Full { state } => {
                return Ok(StateChain {
                    base: Some(StateBase::Full(state)),
                    committed: &[],
                });
            }
            StateDraft::Patch { on, ops } => {
                draft_patch(ops);
                version = Some(on);
            }
        }
    }

    let up_to = version.map_or(entries.len(), |version| {
        entries.partition_point(|entry| entry.seq() <= version.seq)
    });
    let eligible = &entries[..up_to];
    for (index, entry) in eligible.iter().enumerate().rev() {
        let base = match entry {
            WorkflowRunEntry::State { state, .. } => StateBase::Full(state),
            WorkflowRunEntry::StateBase { base, .. } => StateBase::Ref(base),
            _ => continue,
        };
        return Ok(StateChain {
            base: Some(base),
            committed: &eligible[index + 1..],
        });
    }
    Ok(StateChain {
        base: None,
        committed: eligible,
    })
}

/// Return the referenced run-state version that this state chain builds on, if any.
/// Entries must be in strictly increasing sequence order.
///
/// # Errors
/// Returns an error when a referenced draft is absent or cyclic.
pub fn state_base_of<'a>(
    entries: &'a [WorkflowRunEntry],
    at: Option<&StateVersion>,
) -> Result<Option<&'a StateRef>, WorkflowJournalError> {
    match chain(entries, at, |_| {})?.base {
        Some(StateBase::Ref(reference)) => Ok(Some(reference)),
        Some(StateBase::Full(_)) | None => Ok(None),
    }
}

/// Rebuild the latest state or a historical/draft version without mutating the journal or supplied base.
/// Entries must be in strictly increasing sequence order.
///
/// # Errors
/// Returns an error when a referenced draft is absent or cyclic, or a patch is not JSON-portable.
pub fn materialize_state(
    entries: &[WorkflowRunEntry],
    at: Option<&StateVersion>,
    supplied_base: Option<&Value>,
) -> Result<Value, WorkflowJournalError> {
    materialize_state_resolving(entries, at, |_| supplied_base.map(Cow::Borrowed))
}

pub(crate) fn materialize_state_resolving<'a>(
    entries: &[WorkflowRunEntry],
    at: Option<&StateVersion>,
    resolve_base: impl FnOnce(&StateRef) -> Option<Cow<'a, Value>>,
) -> Result<Value, WorkflowJournalError> {
    let mut drafts = Vec::new();
    let state_chain = chain(entries, at, |ops| drafts.push(ops))?;
    let initial = match state_chain.base {
        Some(StateBase::Full(state)) => (!state.is_null()).then(|| state.clone()),
        Some(StateBase::Ref(reference)) => resolve_base(reference)
            .filter(|state| !state.is_null())
            .map(Cow::into_owned),
        None => None,
    }
    .unwrap_or_else(|| Value::Object(serde_json::Map::new()));

    let committed = state_chain
        .committed
        .iter()
        .filter_map(|entry| match entry {
            WorkflowRunEntry::StatePatch { ops, .. } => Some(ops.as_slice()),
            _ => None,
        });
    let ops = committed.chain(drafts.into_iter().rev()).flatten().cloned();
    apply_owned_ops(initial, ops).map_err(WorkflowJournalError::from)
}
