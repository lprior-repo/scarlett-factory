//! Prune workflow state journal entries that no live version can read.

use mastra_contracts::workflow_journal::{StateRef, StateVersion};
use mastra_contracts::workflow_retention::{WorkflowEntryMetadata, unused_state_entries};
use sqlx::{PgPool, Postgres, Transaction, types::Json};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorkflowStatePruningError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("invalid workflow state pruning journal data: {0}")]
    Entry(#[from] serde_json::Error),
    #[error("state sequence {0} exceeds PostgreSQL integer range")]
    SequenceOutOfRange(u64),
}

/// Remove state journal entries that cannot be reached from a live state version.
///
/// A run-sequence or optional run-token mismatch is a harmless stale request and changes nothing.
/// Database and malformed-journal failures are returned to the caller.
///
/// # Errors
/// Returns database failures, invalid JSON journal data, or sequences outside PostgreSQL's range.
pub async fn drop_unused_state_entries(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    expected_last_seq: u64,
    expected_run_token: Option<&str>,
    protect_draft_seqs: &[u64],
) -> Result<(), WorkflowStatePruningError> {
    let mut tx = pool.begin().await?;
    let run = sqlx::query_as::<_, (i32, Option<String>, Option<i32>)>(
        r#"SELECT "lastSeq", "runToken", "startStateSeq"
           FROM public.mastra_workflow_runs
           WHERE workflow_name = $1 AND run_id = $2
           FOR UPDATE"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((last_seq, run_token, start_state_seq)) = run else {
        tx.commit().await?;
        return Ok(());
    };
    if u64::try_from(last_seq).ok() != Some(expected_last_seq)
        || expected_run_token.is_some_and(|expected| run_token.as_deref() != Some(expected))
    {
        tx.commit().await?;
        return Ok(());
    }

    let entries = fetch_entries(&mut tx, workflow_name, run_id).await?;
    let refs = fetch_state_base_refs(&mut tx, workflow_name, run_id).await?;
    let mut refs = refs;
    refs.extend(
        protect_draft_seqs
            .iter()
            .copied()
            .map(|seq| StateVersion { seq, draft: true }),
    );
    let unused = unused_state_entries(
        &entries,
        start_state_seq.and_then(|seq| u64::try_from(seq).ok()),
        &refs,
    );
    let unused = unused
        .into_iter()
        .map(|seq| {
            i32::try_from(seq).map_err(|_| WorkflowStatePruningError::SequenceOutOfRange(seq))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !unused.is_empty() {
        sqlx::query(
            r#"DELETE FROM public.mastra_workflow_run_entries
               WHERE workflow_name = $1 AND run_id = $2 AND seq = ANY($3::int[])"#,
        )
        .bind(workflow_name)
        .bind(run_id)
        .bind(unused)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn fetch_entries(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<Vec<WorkflowEntryMetadata>, WorkflowStatePruningError> {
    let rows = sqlx::query_as::<_, (i32, String, Option<Json<StateVersion>>)>(
        r#"SELECT seq, kind, payload -> 'on'
           FROM public.mastra_workflow_run_entries
           WHERE workflow_name = $1 AND run_id = $2
             AND kind NOT IN ('step', 'step-patch')"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter()
        .map(|(seq, kind, on)| {
            let seq = u64::try_from(seq).map_err(|_| {
                WorkflowStatePruningError::SequenceOutOfRange(u64::from(seq.unsigned_abs()))
            })?;
            let kind = serde_json::from_value(serde_json::Value::String(kind))?;
            Ok(WorkflowEntryMetadata {
                seq,
                kind,
                on: on.map(|Json(version)| version),
            })
        })
        .collect()
}

async fn fetch_state_base_refs(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<Vec<StateVersion>, WorkflowStatePruningError> {
    let rows = sqlx::query_scalar::<_, Json<StateRef>>(
        r#"SELECT payload
           FROM public.mastra_workflow_run_entries
           WHERE kind = 'state-base'
             AND (payload ->> 'workflowName', payload ->> 'runId') = ($1, $2)"#,
    )
    .bind(workflow_name)
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|Json(reference)| StateVersion {
            seq: reference.seq,
            draft: reference.draft,
        })
        .collect())
}
