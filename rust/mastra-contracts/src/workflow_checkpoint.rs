//! Serialization parity is limited to portable JSON values, not JS-only values.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};

use crate::workflow_journal::StateRef;
use crate::workflow_state::{OwnedPatchOp, OwnedSegment};

const STATE_CHECKPOINT_PATCHES: u64 = 100;

/// A typed write to a workflow's state fields; absent fields are distinct from JSON null.
#[derive(Clone, Copy, Debug, Default)]
pub struct WorkflowStateWrite<'a> {
    pub state: Option<&'a Value>,
    pub state_base: Option<&'a StateRef>,
    pub state_patch: Option<&'a [OwnedPatchOp]>,
}

/// Persisted state summary maintained by workflow storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredStateColumns {
    pub state_seq: u64,
    pub state_patch_count: u64,
    pub state_patch_bytes: u64,
    pub state_bytes: Option<u64>,
}

/// State-column changes caused by one workflow write.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateColumnsWrite {
    pub reset: bool,
    pub state_bytes: Option<u64>,
    pub patch_count: u64,
    pub patch_bytes: u64,
}

/// Construct the state-column write for a checkpoint or append.
#[must_use]
pub fn state_columns_write(
    input: WorkflowStateWrite<'_>,
    checkpoint: bool,
) -> Option<StateColumnsWrite> {
    summarize_state_write(
        input.state,
        input.state_base.is_some(),
        || input.state_patch.map(patch_json_length),
        checkpoint,
    )
}

/// Summarize already-encoded state and patch data without rebuilding typed patches.
#[must_use]
pub fn state_columns_write_json(
    state: Option<&Value>,
    has_base: bool,
    patch: Option<&Value>,
    checkpoint: bool,
) -> Option<StateColumnsWrite> {
    summarize_state_write(state, has_base, || patch.map(json_length), checkpoint)
}

fn summarize_state_write(
    state: Option<&Value>,
    has_base: bool,
    patch_bytes: impl FnOnce() -> Option<u64>,
    checkpoint: bool,
) -> Option<StateColumnsWrite> {
    if let Some(state) = state {
        return Some(StateColumnsWrite {
            reset: true,
            state_bytes: Some(json_length(state)),
            patch_count: 0,
            patch_bytes: 0,
        });
    }
    let patch_bytes = patch_bytes();
    let patch_count = u64::from(patch_bytes.is_some());
    let patch_bytes = patch_bytes.unwrap_or(0);
    if has_base {
        return Some(StateColumnsWrite {
            reset: true,
            state_bytes: None,
            patch_count,
            patch_bytes,
        });
    }
    if checkpoint {
        return Some(StateColumnsWrite {
            reset: true,
            state_bytes: Some(2),
            patch_count,
            patch_bytes,
        });
    }
    if patch_count != 0 {
        return Some(StateColumnsWrite {
            reset: false,
            state_bytes: None,
            patch_count,
            patch_bytes,
        });
    }
    None
}

/// Apply the write to persisted columns; an absent write preserves the old values.
#[must_use]
pub fn apply_state_columns_write(
    columns: Option<StoredStateColumns>,
    write: Option<StateColumnsWrite>,
    last_seq: u64,
) -> StoredStateColumns {
    let before = match columns {
        Some(columns) => columns,
        None => StoredStateColumns {
            state_seq: 0,
            state_patch_count: 0,
            state_patch_bytes: 0,
            state_bytes: None,
        },
    };
    let Some(write) = write else {
        return before;
    };
    if write.reset {
        return StoredStateColumns {
            state_seq: last_seq,
            state_patch_count: write.patch_count,
            state_patch_bytes: write.patch_bytes,
            state_bytes: write.state_bytes,
        };
    }
    StoredStateColumns {
        state_seq: last_seq,
        state_patch_count: before.state_patch_count + write.patch_count,
        state_patch_bytes: before.state_patch_bytes + write.patch_bytes,
        state_bytes: before.state_bytes,
    }
}

/// Whether at least 100 patches accumulated or patch bytes exceed the latest full state size.
#[must_use]
pub fn is_state_checkpoint_due(columns: StoredStateColumns) -> bool {
    columns.state_patch_count >= STATE_CHECKPOINT_PATCHES
        || columns
            .state_bytes
            .is_some_and(|state_bytes| columns.state_patch_bytes > state_bytes)
}

fn patch_json_length(ops: &[OwnedPatchOp]) -> u64 {
    2 + ops.iter().map(patch_op_json_length).sum::<u64>() + ops.len().saturating_sub(1) as u64
}

fn patch_op_json_length(op: &OwnedPatchOp) -> u64 {
    match op {
        OwnedPatchOp::Set { path, value } => {
            r#"{"op":"set","path":,"value":}"#.len() as u64
                + path_json_length(path)
                + json_length(value)
        }
        OwnedPatchOp::Delete { path } => {
            r#"{"op":"delete","path":}"#.len() as u64 + path_json_length(path)
        }
    }
}

fn path_json_length(path: &[OwnedSegment]) -> u64 {
    2 + path
        .iter()
        .map(|segment| match segment {
            OwnedSegment::Key(key) => string_json_length(key),
            OwnedSegment::Index(index) => js_number_json_length(*index as f64),
        })
        .sum::<u64>()
        + path.len().saturating_sub(1) as u64
}

pub(crate) fn json_length(value: &Value) -> u64 {
    match value {
        Value::Null => 4,
        Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => number_json_length(number),
        Value::String(string) => string_json_length(string),
        Value::Array(values) => {
            2 + values.iter().map(json_length).sum::<u64>() + values.len().saturating_sub(1) as u64
        }
        Value::Object(fields) => object_json_length(fields),
    }
}

fn object_json_length(fields: &Map<String, Value>) -> u64 {
    let (bytes, _) = fields
        .iter()
        .fold((0_u64, 0_u64), |(sum, count), (key, value)| {
            (
                sum + string_json_length(key) + 1 + json_length(value) + u64::from(count > 0),
                count + 1,
            )
        });
    bytes + 2
}

fn string_json_length(value: &str) -> u64 {
    value.chars().map(string_character_json_length).sum::<u64>() + 2
}

fn string_character_json_length(character: char) -> u64 {
    match character {
        '"' | '\\' | '\u{8}' | '\u{c}' | '\n' | '\r' | '\t' => 2,
        '\u{0}'..='\u{1f}' => 6,
        character => character.len_utf16() as u64,
    }
}

fn number_json_length(number: &Number) -> u64 {
    number
        .as_f64()
        .map_or_else(|| number.to_string().len() as u64, js_number_json_length)
}

fn js_number_json_length(value: f64) -> u64 {
    if value == 0.0 {
        1
    } else {
        ryu_js::Buffer::new().format(value).len() as u64
    }
}
