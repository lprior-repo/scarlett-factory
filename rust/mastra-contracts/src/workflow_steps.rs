//! Rebuild latest step results from the pinned Core workflow journal contract.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::workflow_journal::WorkflowRunEntry;
use crate::workflow_state::{OwnedPatchOp, PatchApplyError, apply_owned_ops};

struct LatestStep<'a> {
    step_id: &'a str,
    result: &'a Value,
    patches: Vec<&'a [OwnedPatchOp]>,
    first_seq: u64,
}

/// A step result patch falls outside the portable JSON contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkflowStepsError {
    Patch(PatchApplyError),
}

impl std::fmt::Display for WorkflowStepsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Patch(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for WorkflowStepsError {}

impl From<PatchApplyError> for WorkflowStepsError {
    fn from(error: PatchApplyError) -> Self {
        Self::Patch(error)
    }
}

/// Return each step's latest result in first-write order, applying later patches.
///
/// An empty filter selects no steps; `None` selects all steps. Unpatched results borrow
/// directly from their journal entries. Replacement steps discard earlier patches.
///
/// # Errors
/// Returns an error when a patch cannot be applied to its JSON result.
pub fn latest_step_results<'a>(
    entries: &'a [WorkflowRunEntry],
    step_ids: Option<&HashSet<String>>,
) -> Result<Vec<(&'a str, Cow<'a, Value>)>, WorkflowStepsError> {
    latest_step_results_from(entries.iter(), |step_id| {
        step_ids.is_none_or(|ids| ids.contains(step_id))
    })
}

pub(crate) fn latest_step_results_from<'a>(
    entries: impl IntoIterator<Item = &'a WorkflowRunEntry>,
    mut include_step: impl FnMut(&str) -> bool,
) -> Result<Vec<(&'a str, Cow<'a, Value>)>, WorkflowStepsError> {
    let mut positions: HashMap<&str, usize> = HashMap::new();
    let mut latest: Vec<LatestStep<'_>> = Vec::new();
    entries.into_iter().for_each(|entry| match entry {
        WorkflowRunEntry::Step {
            step_id,
            result,
            first_seq,
            seq,
        } => {
            if !include_step(step_id) {
                return;
            }
            let initial_seq = first_seq.unwrap_or(*seq);
            if let Some(index) = positions.get(step_id.as_str()).copied() {
                if let Some(step) = latest.get_mut(index) {
                    step.first_seq = step.first_seq.min(initial_seq);
                    step.result = result;
                    step.patches.clear();
                }
            } else {
                positions.insert(step_id.as_str(), latest.len());
                latest.push(LatestStep {
                    step_id,
                    result,
                    patches: Vec::new(),
                    first_seq: initial_seq,
                });
            }
        }
        WorkflowRunEntry::StepPatch { step_id, ops, .. } => {
            if let Some(index) = positions.get(step_id.as_str()).copied()
                && let Some(step) = latest.get_mut(index)
            {
                step.patches.push(ops);
            }
        }
        _ => {}
    });
    latest.sort_by_key(|step| step.first_seq);
    latest
        .into_iter()
        .map(|step| {
            let result = match step.patches.is_empty() {
                true => Cow::Borrowed(step.result),
                false => {
                    let ops = step.patches.into_iter().flatten().cloned();
                    Cow::Owned(apply_owned_ops(step.result.clone(), ops)?)
                }
            };
            Ok((step.step_id, result))
        })
        .collect()
}
