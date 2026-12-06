//! Read-only PostgreSQL snapshots of storage-v2 workflow state.

use std::{borrow::Cow, collections::HashSet};

use mastra_contracts::{
    workflow_journal::{
        StateRef, StateVersion, WorkflowJournalError, WorkflowRunEntry, materialize_state,
        state_base_of,
    },
    workflow_projection::pick_state_keys,
};
use serde::Deserialize;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction, types::Json};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorkflowStateReadError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("invalid workflow state journal entry: {0}")]
    Entry(#[from] serde_json::Error),
    #[error(transparent)]
    Journal(#[from] WorkflowJournalError),
    #[error("state sequence {0} exceeds PostgreSQL integer range")]
    SequenceOutOfRange(u64),
    #[error("cyclic state-base reference at {workflow_name}/{run_id}@{seq:?} (draft={draft})")]
    ReferenceCycle {
        workflow_name: String,
        run_id: String,
        seq: Option<u64>,
        draft: bool,
    },
}

#[derive(PartialEq, Eq, Hash)]
struct RunVersion<'a> {
    workflow_name: Cow<'a, str>,
    run_id: Cow<'a, str>,
    seq: Option<u64>,
    draft: bool,
}

impl<'a> From<StateRef> for RunVersion<'a> {
    fn from(reference: StateRef) -> Self {
        Self {
            workflow_name: Cow::Owned(reference.workflow_name),
            run_id: Cow::Owned(reference.run_id),
            seq: Some(reference.seq),
            draft: reference.draft,
        }
    }
}

/// Load the latest or inclusive historical state from a coherent read-only snapshot.
/// An absent run returns `None`. An absent referenced parent leaves an empty base.
/// `None` for `keys` retains all state, while `Some(&[])` selects no keys.
///
/// # Errors
/// Returns database failures, malformed journal data, or cycles in state-base references.
pub async fn load_workflow_run_state(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    seq: Option<u64>,
    keys: Option<&[String]>,
) -> Result<Option<Value>, WorkflowStateReadError> {
    let mut tx = begin_read_snapshot(pool).await?;
    let version = RunVersion {
        workflow_name: Cow::Borrowed(workflow_name),
        run_id: Cow::Borrowed(run_id),
        seq,
        draft: false,
    };
    let state = state_at(&mut tx, version, keys).await?;
    tx.commit().await?;
    Ok(match (state, keys) {
        (Some(state), Some(keys)) if js_truthy(&state) => {
            Some(pick_state_keys(&state, Some(keys)).into_owned())
        }
        (state, _) => state,
    })
}

pub(crate) async fn begin_read_snapshot(
    pool: &PgPool,
) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

/// Resolve the precise committed or draft version inside the caller's transaction.
pub(crate) async fn load_referenced_state(
    tx: &mut Transaction<'_, Postgres>,
    reference: &StateRef,
) -> Result<Option<Value>, WorkflowStateReadError> {
    let version = RunVersion {
        workflow_name: Cow::Borrowed(&reference.workflow_name),
        run_id: Cow::Borrowed(&reference.run_id),
        seq: Some(reference.seq),
        draft: reference.draft,
    };
    state_at(tx, version, None).await
}

async fn state_at(
    tx: &mut Transaction<'_, Postgres>,
    mut current: RunVersion<'_>,
    keys: Option<&[String]>,
) -> Result<Option<Value>, WorkflowStateReadError> {
    let mut parents = HashSet::new();
    let mut children = Vec::new();
    let mut state = loop {
        if parents.contains(&current) {
            return Err(WorkflowStateReadError::ReferenceCycle {
                workflow_name: current.workflow_name.into_owned(),
                run_id: current.run_id.into_owned(),
                seq: current.seq,
                draft: current.draft,
            });
        }
        let Some(rows) = fetch_state_entries(tx, &current, keys).await? else {
            break None;
        };
        let entries = rows
            .into_iter()
            .map(StateEntry::decode)
            .collect::<Result<Vec<_>, _>>()?;
        let at = current.seq.map(|seq| StateVersion {
            seq,
            draft: current.draft,
        });
        let Some(parent) = state_base_of(&entries, at.as_ref())? else {
            break Some(materialize_state(&entries, at.as_ref(), None)?);
        };
        let parent = parent.clone();
        parents.insert(current);
        children.push((entries, at));
        current = parent.into();
    };
    for (entries, at) in children.into_iter().rev() {
        state = Some(materialize_state(&entries, at.as_ref(), state.as_ref())?);
    }
    Ok(state)
}

pub(crate) fn js_truthy(state: &Value) -> bool {
    !(state.is_null()
        || state.as_bool() == Some(false)
        || state.as_str() == Some("")
        || state.as_f64() == Some(0.0))
}

// The aggregate is correlated to the run row: absence differs from an empty journal.
// Keep root patches and drafts whole; their effects cannot be selected by a top-level path.
const STATE_AT_SQL: &str = r#"
SELECT (
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
        'seq', x.seq, 'kind', x.kind, 'payload', CASE
            WHEN $5::text[] IS NULL THEN x.payload
            WHEN x.kind = 'state' AND jsonb_typeof(x.payload) = 'object' THEN (
                SELECT COALESCE(jsonb_object_agg(f.key, f.value), '{}'::jsonb)
                FROM jsonb_each(x.payload) f WHERE f.key = ANY($5::text[]))
            WHEN x.kind = 'state-patch' AND jsonb_typeof(x.payload) = 'array' THEN (
                SELECT COALESCE(jsonb_agg(o.op ORDER BY o.ord), '[]'::jsonb)
                FROM jsonb_array_elements(x.payload) WITH ORDINALITY AS o(op, ord)
                WHERE COALESCE(jsonb_array_length(o.op -> 'path'), 0) = 0
                    OR o.op -> 'path' ->> 0 = ANY($5::text[]))
            ELSE x.payload END
    ) ORDER BY x.seq), '[]'::jsonb)
    FROM (
        SELECT e.seq, e.kind, e.payload,
            MAX(CASE WHEN e.kind IN ('state', 'state-base') THEN e.seq END) OVER () AS base_seq
        FROM public.mastra_workflow_run_entries e
        WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
            AND e.kind NOT IN ('step', 'step-patch') AND ($3::int IS NULL OR e.seq <= $3::int)
    ) x
    WHERE $4 OR (x.kind <> 'state-draft' AND (x.base_seq IS NULL OR x.seq >= x.base_seq))
)
FROM public.mastra_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2
"#;

async fn fetch_state_entries(
    tx: &mut Transaction<'_, Postgres>,
    run: &RunVersion<'_>,
    keys: Option<&[String]>,
) -> Result<Option<Vec<StateEntry>>, WorkflowStateReadError> {
    let cutoff = run
        .seq
        .map(|seq| i32::try_from(seq).map_err(|_| WorkflowStateReadError::SequenceOutOfRange(seq)))
        .transpose()?;
    let entries = sqlx::query_scalar::<_, Json<Vec<StateEntry>>>(STATE_AT_SQL)
        .bind(run.workflow_name.as_ref())
        .bind(run.run_id.as_ref())
        .bind(cutoff)
        .bind(run.draft)
        .bind(keys)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(entries.map(|Json(entries)| entries))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum StateEntry {
    State { seq: u64, payload: Value },
    StatePatch { seq: u64, payload: Value },
    StateBase { seq: u64, payload: Value },
    StateDraft { seq: u64, payload: Value },
}

impl StateEntry {
    fn decode(self) -> Result<WorkflowRunEntry, serde_json::Error> {
        Ok(match self {
            Self::State { seq, payload } => WorkflowRunEntry::State {
                seq,
                state: payload,
            },
            Self::StatePatch { seq, payload } => WorkflowRunEntry::StatePatch {
                seq,
                ops: serde_json::from_value(payload)?,
            },
            Self::StateBase { seq, payload } => WorkflowRunEntry::StateBase {
                seq,
                base: serde_json::from_value(payload)?,
            },
            Self::StateDraft { seq, payload } => WorkflowRunEntry::StateDraft {
                seq,
                draft: serde_json::from_value(payload)?,
            },
        })
    }
}
