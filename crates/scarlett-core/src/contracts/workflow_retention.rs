use std::collections::{HashMap, HashSet};

use serde::Deserialize;

use crate::contracts::workflow_journal::StateVersion;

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

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowEntryMetadata {
    pub seq: u64,
    pub kind: WorkflowEntryKind,
    #[serde(default)]
    pub on: Option<StateVersion>,
}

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
