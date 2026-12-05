//! State-journal retention analysis from the pinned Core workflow journal contract.

use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::workflow_journal::StateVersion;

/// The journal entry kinds needed to decide which state entries remain live.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WorkflowEntryKind {
    Step,
    StepPatch,
    State,
    StatePatch,
    StateBase,
    StateDraft,
}

/// Lightweight journal information required by state retention analysis.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowEntryMetadata {
    pub seq: u64,
    pub kind: WorkflowEntryKind,
    #[serde(default)]
    pub on: Option<StateVersion>,
}

/// Find state journal sequences that no live version can read.
///
/// The latest version, `start_state_seq` (when set), and each referenced version are live.
/// Draft references keep every existing draft in their chain; a missing link ends that chain.
///
/// Full states and patches older than the newest committed state/base at or before the oldest
/// live committed version are removable. Step entries are never removable by this analysis.
pub fn unused_state_entries(
    entries: &[WorkflowEntryMetadata],
    start_state_seq: Option<u64>,
    refs: &[StateVersion],
) -> Vec<u64> {
    let drafts = entries
        .iter()
        .filter(|entry| entry.kind == WorkflowEntryKind::StateDraft)
        .map(|entry| (entry.seq, entry.on.as_ref()))
        .collect::<HashMap<_, _>>();
    let mut kept_drafts = HashSet::new();
    let oldest = refs
        .iter()
        .fold(start_state_seq.map_or(0, |seq| seq), |oldest, reference| {
            let end = std::iter::successors(Some(reference), |version| {
                if version.draft {
                    drafts.get(&version.seq).and_then(|next| *next)
                } else {
                    None
                }
            })
            .find(|version| !version.draft || !kept_drafts.insert(version.seq));
            match end {
                Some(version) if !version.draft => oldest.min(version.seq),
                _ => oldest,
            }
        });
    let floor = entries
        .iter()
        .filter(|entry| {
            matches!(
                entry.kind,
                WorkflowEntryKind::State | WorkflowEntryKind::StateBase
            ) && entry.seq <= oldest
        })
        .map(|entry| entry.seq)
        .max();

    entries
        .iter()
        .filter(|entry| match entry.kind {
            WorkflowEntryKind::StateDraft => !kept_drafts.contains(&entry.seq),
            WorkflowEntryKind::Step | WorkflowEntryKind::StepPatch => false,
            WorkflowEntryKind::State
            | WorkflowEntryKind::StatePatch
            | WorkflowEntryKind::StateBase => floor.is_some_and(|floor| entry.seq < floor),
        })
        .map(|entry| entry.seq)
        .collect()
}
