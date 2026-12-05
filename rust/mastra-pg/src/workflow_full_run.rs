//! Full and successful-step-summary reads from a coherent workflow journal snapshot.

use std::collections::HashSet;

pub use mastra_contracts::workflow_stored_steps::SuccessfulSteps;
use mastra_contracts::{
    workflow_journal::{WorkflowJournalError, WorkflowRunEntry, state_base_of},
    workflow_projection::{STEP_RESULT_SUMMARY_FIELDS, WorkflowProjectionError},
    workflow_stored_steps::{
        StoredWorkflowRunHeader, WorkflowRunSnapshot, load_workflow_run as project_run,
        materialize_workflow_snapshot,
    },
};
use serde::Deserialize;
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;

use crate::workflow_state_reads::{
    WorkflowStateReadError, begin_read_snapshot, load_referenced_state,
};

#[derive(Debug, Error)]
pub enum WorkflowFullRunError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    StateRead(#[from] WorkflowStateReadError),
    #[error(transparent)]
    Journal(#[from] WorkflowJournalError),
    #[error(transparent)]
    Projection(#[from] WorkflowProjectionError),
    #[error("cannot apply a patch to absent workflow step result {0}")]
    AbsentStepPatch(String),
}

/// Reads the header, state and step results of an existing storage-v2 workflow run.
/// Successful steps may be summarized; input and unsuccessful steps always remain full.
///
/// # Errors
/// Returns database errors or a failure reconstructing persisted state or step patches.
pub async fn load_workflow_run(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    successful_steps: SuccessfulSteps,
) -> Result<Option<Value>, WorkflowFullRunError> {
    let mut tx = begin_read_snapshot(pool).await?;
    let run = load_in_snapshot(&mut tx, workflow_name, run_id, successful_steps).await?;
    tx.commit().await?;
    Ok(run)
}

pub(crate) async fn load_materialized_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    header: Option<Map<String, Value>>,
) -> Result<Option<Value>, WorkflowFullRunError> {
    let Some(run) = read_run(tx, workflow_name, run_id, SuccessfulSteps::Full).await? else {
        return Ok(None);
    };
    Ok(Some(materialize_workflow_snapshot(
        header.unwrap_or(run.header.header),
        &run.entries,
        run.state_base.as_ref(),
    )?))
}

async fn load_in_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    successful_steps: SuccessfulSteps,
) -> Result<Option<Value>, WorkflowFullRunError> {
    let Some(run) = read_run(tx, workflow_name, run_id, successful_steps).await? else {
        return Ok(None);
    };
    Ok(project_run(
        WorkflowRunSnapshot {
            header: Some(&run.header),
            entries: &run.entries,
            state_base: run.state_base.as_ref(),
        },
        successful_steps,
    )?)
}

struct StoredRun {
    header: StoredWorkflowRunHeader,
    entries: Vec<WorkflowRunEntry>,
    state_base: Option<Value>,
}

async fn read_run(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    successful_steps: SuccessfulSteps,
) -> Result<Option<StoredRun>, WorkflowFullRunError> {
    let fields = (successful_steps == SuccessfulSteps::Summary)
        .then_some(STEP_RESULT_SUMMARY_FIELDS.as_slice());
    let row = sqlx::query(FULL_RUN_SQL)
        .bind(workflow_name)
        .bind(run_id)
        .bind(fields)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(row) = row else { return Ok(None) };
    let Json(header): Json<StoredWorkflowRunHeader> = row.try_get("header")?;
    let Json(rows): Json<Vec<StoredEntry>> = row.try_get("entries")?;
    let entries = decode_entries(rows)?;
    let state_base = match state_base_of(&entries, None)? {
        Some(reference) => load_referenced_state(tx, reference).await?,
        None => None,
    };
    Ok(Some(StoredRun {
        header,
        entries,
        state_base,
    }))
}

#[derive(Deserialize)]
struct StoredEntry {
    #[serde(flatten)]
    entry: WorkflowRunEntry,
    absent: bool,
}

fn decode_entries(rows: Vec<StoredEntry>) -> Result<Vec<WorkflowRunEntry>, WorkflowFullRunError> {
    let mut entries = Vec::with_capacity(rows.len());
    let mut absent = HashSet::new();
    for row in rows {
        match row.entry {
            WorkflowRunEntry::Step { step_id, .. } if row.absent => {
                absent.insert(step_id);
            }
            WorkflowRunEntry::StepPatch { step_id, .. } if absent.contains(&step_id) => {
                return Err(WorkflowFullRunError::AbsentStepPatch(step_id));
            }
            entry => entries.push(entry),
        }
    }
    Ok(entries)
}

// Restrict the journal to the entries needed by materialization. Unpatched successful results
// are projected in PostgreSQL, so summary mode does not transfer their output data to Rust.
const FULL_RUN_SQL: &str = r#"
SELECT jsonb_build_object(
    'header', r.header, 'lastSeq', r."lastSeq", 'startStateSeq', r."startStateSeq",
    'runToken', r."runToken", 'stateSeq', r."stateSeq", 'statePatchCount', r."statePatchCount",
    'statePatchBytes', r."statePatchBytes", 'stateBytes', r."stateBytes"
) AS header, (
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
        'seq', x.seq, 'kind', x.kind, 'stepId', x.step_id, 'firstSeq', x.first_seq,
        'absent', x.payload IS NULL
    ) || CASE x.kind
        WHEN 'step' THEN jsonb_build_object('result', CASE
            WHEN $3::text[] IS NOT NULL AND x.step_id <> 'input' AND x.payload ->> 'status' = 'success'
                AND (x.patch_seq IS NULL OR x.patch_seq < x.seq) THEN (
                SELECT COALESCE(jsonb_object_agg(f.key, f.value), '{}'::jsonb)
                FROM jsonb_each(x.payload) f WHERE f.key = ANY($3::text[]))
            ELSE x.payload END)
        WHEN 'state' THEN jsonb_build_object('state', x.payload)
        WHEN 'state-base' THEN jsonb_build_object('base', x.payload)
        ELSE jsonb_build_object('ops', x.payload)
    END ORDER BY x.seq), '[]'::jsonb)
    FROM (
        SELECT e.seq, e.kind, e.step_id, e.payload,
            ROW_NUMBER() OVER (PARTITION BY e.kind, e.step_id ORDER BY e.seq DESC) AS rn,
            MIN(COALESCE(e.first_seq, e.seq)) OVER (PARTITION BY e.kind, e.step_id) AS first_seq,
            MAX(CASE WHEN e.kind = 'step' THEN e.seq END) OVER (PARTITION BY e.step_id) AS step_seq,
            MAX(CASE WHEN e.kind = 'step-patch' THEN e.seq END) OVER (PARTITION BY e.step_id) AS patch_seq,
            MAX(CASE WHEN e.kind IN ('state', 'state-base') THEN e.seq END) OVER () AS base_seq
        FROM public.mastra_workflow_run_entries e
        WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id AND e.kind <> 'state-draft'
    ) x
    WHERE CASE x.kind
        WHEN 'step' THEN x.rn = 1
        WHEN 'step-patch' THEN x.seq > x.step_seq
        ELSE x.base_seq IS NULL OR x.seq >= x.base_seq
    END
) AS entries
FROM public.mastra_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2
"#;
