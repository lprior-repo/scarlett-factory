//! Decision and work-item fixture decoding, used by the decision and consent replays.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use factory_decisions::applicability::{BoardSemantics, SiblingDecision, StageEntry, WorkItemView};
use factory_decisions::decision::DecisionRecord;
use serde_json::Value;

use crate::common::{opt_text, text};

pub fn timestamp(value: &Value, key: &str) -> Result<DateTime<Utc>, String> {
    let raw = text(value, key)?;
    DateTime::parse_from_rfc3339(raw)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|error| format!("bad timestamp `{key}`: {error}"))
}

pub fn opt_timestamp(value: &Value, key: &str) -> Result<Option<DateTime<Utc>>, String> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(_) => timestamp(value, key).map(Some),
    }
}

pub fn record(value: &Value) -> Result<DecisionRecord, String> {
    let attempts = value
        .get("attempts")
        .and_then(Value::as_u64)
        .ok_or_else(|| "missing attempts".to_owned())?;
    Ok(DecisionRecord {
        id: text(value, "id")?.to_owned(),
        evaluation_id: text(value, "evaluationId")?.to_owned(),
        work_item_id: opt_text(value, "workItemId"),
        status: text(value, "status")?.to_owned(),
        failure_code: opt_text(value, "failureCode"),
        attempts: u32::try_from(attempts).map_err(|error| error.to_string())?,
        created_at: timestamp(value, "createdAt")?,
        updated_at: timestamp(value, "updatedAt")?,
        completed_at: opt_timestamp(value, "completedAt")?,
        last_error: opt_text(value, "lastError"),
        decision: value.get("decision").cloned().unwrap_or(Value::Null),
    })
}

fn stage_entry(value: &Value) -> Result<StageEntry, String> {
    Ok(StageEntry {
        stage: text(value, "stage")?.to_owned(),
        entered_at: timestamp(value, "enteredAt")?,
        exited_at: opt_timestamp(value, "exitedAt")?,
    })
}

pub fn work_item(value: &Value) -> Result<WorkItemView, String> {
    let history = value
        .get("stageHistory")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing stageHistory".to_owned())?;
    Ok(WorkItemView {
        id: text(value, "id")?.to_owned(),
        board: text(value, "board")?.to_owned(),
        stage_history: history.iter().map(stage_entry).collect::<Result<_, _>>()?,
    })
}

/// `siblings` rows are `{evaluationId, decision: {type, stage}}`.
pub fn sibling(value: &Value) -> Result<SiblingDecision, String> {
    let decision = value
        .get("decision")
        .ok_or_else(|| "missing decision".to_owned())?;
    Ok(SiblingDecision {
        evaluation_id: text(value, "evaluationId")?.to_owned(),
        kind: text(decision, "type")?.to_owned(),
        stage: opt_text(decision, "stage"),
    })
}

pub fn siblings(value: Option<&Value>) -> Result<Vec<SiblingDecision>, String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(sibling)
        .collect()
}

/// A board table keyed by stage: `{stage: {phaseRole, ...}}`. Only `work` is a Work board here.
pub struct BoardTable(pub BTreeMap<String, Option<String>>);

impl BoardTable {
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "semantics is not an object".to_owned())?;
        Ok(Self(
            object
                .iter()
                .map(|(stage, row)| (stage.clone(), opt_text(row, "phaseRole")))
                .collect(),
        ))
    }
}

impl BoardSemantics for BoardTable {
    fn is_work_board(&self, board: &str) -> bool {
        board == "work"
    }

    fn role_for_phase(&self, _board: &str, stage: &str) -> Option<String> {
        self.0.get(stage).cloned().flatten()
    }
}
