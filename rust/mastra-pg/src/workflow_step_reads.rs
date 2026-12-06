//! Native PostgreSQL reads for selected workflow step results.
//!
//! Each public read is one SQL statement, so the run header and entries share a PostgreSQL
//! statement snapshot. The selected-entry query mirrors Mastra PG's `#stepEntriesSql`.

use std::collections::HashSet;

use mastra_contracts::workflow_journal::WorkflowRunEntry;
use mastra_contracts::workflow_steps::{WorkflowStepsError, latest_step_results};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;

const STEP_ENTRIES: &str = r#"
(
  SELECT COALESCE(jsonb_agg(jsonb_build_object(
    'seq', x.seq, 'first_seq', x.first_seq, 'kind', x.kind, 'step_id', x.step_id,
    'absent', x.payload IS NULL, 'payload', x.payload
  ) ORDER BY x.seq), '[]'::jsonb)
  FROM (
    SELECT e.seq, e.kind, e.step_id, e.payload,
      MAX(CASE WHEN e.kind = 'step' THEN e.seq END) OVER (PARTITION BY e.step_id) AS step_seq,
      MIN(CASE WHEN e.kind = 'step' THEN COALESCE(e.first_seq, e.seq) END)
        OVER (PARTITION BY e.step_id) AS first_seq
    FROM public.mastra_workflow_run_entries e
    WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
      AND e.kind IN ('step', 'step-patch') AND e.step_id = ANY($3::text[])
      AND ($4::int IS NULL OR e.seq <= $4::int)
  ) x
  WHERE x.seq >= x.step_seq
)
"#;

/// Failures loading or reconstructing PostgreSQL workflow step results.
#[derive(Debug, Error)]
pub enum WorkflowStepReadError {
    /// PostgreSQL query or row decoding failed.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// A selected journal row could not be decoded as a workflow step entry.
    #[error("invalid workflow step journal row: {0}")]
    Entry(#[from] serde_json::Error),
    /// A step patch could not be applied to its result.
    #[error(transparent)]
    Steps(#[from] WorkflowStepsError),
    /// A database sequence was outside the workflow contracts' unsigned sequence range.
    #[error("workflow sequence is negative or out of range")]
    Sequence,
    #[error("workflow step row is missing required field {0}")]
    InvalidRow(&'static str),
    #[error("cannot apply a patch to absent workflow step result {0}")]
    AbsentPatch(String),
}

/// Load selected current step results, optionally as of an inclusive sequence cutoff.
///
/// Returns `None` for a missing run or a failed supplied sequence/token guard, and `Some({})`
/// for an existing guarded run with no matching entries (including an empty step ID list).
/// Duplicate and unknown step IDs have no effect.
pub async fn load_workflow_run_steps(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    step_ids: &[String],
    up_to_seq: Option<i32>,
    expected_last_seq: Option<i32>,
    expected_run_token: Option<&str>,
) -> Result<Option<Value>, WorkflowStepReadError> {
    let row = sqlx::query(&format!(
        "SELECT r.\"lastSeq\", r.\"runToken\", {STEP_ENTRIES} AS entries FROM public.mastra_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(step_ids)
    .bind(up_to_seq)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let last_seq: i32 = row.try_get("lastSeq")?;
    let run_token: Option<String> = row.try_get("runToken")?;
    if expected_last_seq.is_some_and(|expected| expected != last_seq)
        || expected_run_token.is_some_and(|expected| run_token.as_deref() != Some(expected))
    {
        return Ok(None);
    }
    project_step_entries(&row).map(Value::Object).map(Some)
}

/// Load one step result together with the workflow run header from one query snapshot.
///
/// Returns `None` only when the run is missing; an existing run with no matching step returns
/// its header and an empty `steps` object. `resourceId` is omitted when SQL NULL.
pub async fn load_workflow_run_step(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    step_id: &str,
) -> Result<Option<Value>, WorkflowStepReadError> {
    let row = sqlx::query(&format!(
        "SELECT jsonb_build_object('header', r.header, 'lastSeq', r.\"lastSeq\", 'startStateSeq', r.\"startStateSeq\", 'runToken', r.\"runToken\", 'stateSeq', r.\"stateSeq\", 'statePatchCount', r.\"statePatchCount\", 'statePatchBytes', r.\"statePatchBytes\", 'stateBytes', r.\"stateBytes\") AS header, r.\"resourceId\", {STEP_ENTRIES} AS entries FROM public.mastra_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind([step_id].as_slice())
    .bind(None::<i32>)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let Json(mut header): Json<Map<String, Value>> = row.try_get("header")?;
    if let Some(resource_id) = row.try_get::<Option<String>, _>("resourceId")? {
        header.insert("resourceId".to_owned(), Value::String(resource_id));
    }
    header.insert(
        "steps".to_owned(),
        Value::Object(project_step_entries(&row)?),
    );
    Ok(Some(Value::Object(header)))
}

/// Read current selected steps without leaving the caller's run-locked transaction.
pub(crate) async fn load_steps_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    step_ids: &[&str],
) -> Result<Map<String, Value>, WorkflowStepReadError> {
    let row = sqlx::query(&format!(
        "SELECT {STEP_ENTRIES} AS entries FROM public.mastra_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .bind(step_ids)
    .bind(None::<i32>)
    .fetch_one(&mut **tx)
    .await?;
    project_step_entries(&row)
}

fn project_step_entries(
    row: &sqlx::postgres::PgRow,
) -> Result<Map<String, Value>, WorkflowStepReadError> {
    let Json(entries): Json<Vec<EntryRow>> = row.try_get("entries")?;
    let (journal, absent_results) = decode_step_entries(entries)?;
    let latest = latest_step_results(&journal, None)?;
    Ok(latest
        .into_iter()
        .filter(|(step_id, _)| !absent_results.contains(*step_id))
        .map(|(step_id, value)| (step_id.to_owned(), value.into_owned()))
        .collect())
}

fn decode_step_entries(
    entries: Vec<EntryRow>,
) -> Result<(Vec<WorkflowRunEntry>, HashSet<String>), WorkflowStepReadError> {
    let mut journal = Vec::with_capacity(entries.len());
    let mut absent_results = HashSet::new();
    for row in entries {
        let seq = u64::try_from(row.seq).map_err(|_| WorkflowStepReadError::Sequence)?;
        let step_id = row
            .step_id
            .ok_or(WorkflowStepReadError::InvalidRow("step_id"))?;
        let journal_entry = match row.kind.as_str() {
            "step" => {
                if row.absent {
                    absent_results.insert(step_id.clone());
                }
                WorkflowRunEntry::Step {
                    seq,
                    step_id,
                    result: row.payload,
                    first_seq: row
                        .first_seq
                        .map(u64::try_from)
                        .transpose()
                        .map_err(|_| WorkflowStepReadError::Sequence)?,
                }
            }
            "step-patch" => {
                if absent_results.contains(&step_id) {
                    return Err(WorkflowStepReadError::AbsentPatch(step_id));
                }
                WorkflowRunEntry::StepPatch {
                    seq,
                    step_id,
                    ops: serde_json::from_value(row.payload)?,
                }
            }
            _ => return Err(WorkflowStepReadError::InvalidRow("kind")),
        };
        journal.push(journal_entry);
    }
    Ok((journal, absent_results))
}

#[derive(serde::Deserialize)]
struct EntryRow {
    seq: i64,
    first_seq: Option<i64>,
    kind: String,
    step_id: Option<String>,
    absent: bool,
    payload: Value,
}
