use std::{borrow::Cow, collections::HashSet};

use scarlett_core::contracts::{
    workflow_journal::{
        StateDraft, StateRef, StateVersion, WorkflowJournalError, WorkflowRunEntry,
        materialize_state, state_base_of,
    },
    workflow_projection::pick_state_keys,
    workflow_state::OwnedPatchOp,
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
    #[error("workflow journal exceeds the read budget")]
    Budget,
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
    let state = state_at(&mut tx, version, keys, None).await?;
    tx.commit().await?;
    Ok(match (state, keys) {
        (Some(state), Some(keys)) if state.is_object() => {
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
    state_at(tx, version, None, None).await
}

pub(super) async fn load_referenced_state_bounded(
    tx: &mut Transaction<'_, Postgres>,
    reference: &StateRef,
    budget: &mut JournalReadBudget,
) -> Result<Option<Value>, WorkflowStateReadError> {
    let version = RunVersion {
        workflow_name: Cow::Borrowed(&reference.workflow_name),
        run_id: Cow::Borrowed(&reference.run_id),
        seq: Some(reference.seq),
        draft: reference.draft,
    };
    state_at(tx, version, None, Some(budget)).await
}

fn owned_parent(parent: &StateRef) -> RunVersion<'static> {
    RunVersion {
        workflow_name: Cow::Owned(parent.workflow_name.clone()),
        run_id: Cow::Owned(parent.run_id.clone()),
        seq: Some(parent.seq),
        draft: parent.draft,
    }
}

async fn state_at<'a>(
    tx: &mut Transaction<'_, Postgres>,
    current: RunVersion<'a>,
    keys: Option<&[String]>,
    mut budget: Option<&mut JournalReadBudget>,
) -> Result<Option<Value>, WorkflowStateReadError> {
    let mut parents = HashSet::new();
    let mut children = Vec::new();
    let mut next = Some(current);
    let mut state = None;
    while let Some(current) = next {
        if parents.contains(&current) {
            return Err(WorkflowStateReadError::ReferenceCycle {
                workflow_name: current.workflow_name.into_owned(),
                run_id: current.run_id.into_owned(),
                seq: current.seq,
                draft: current.draft,
            });
        }
        if let Some(budget) = &mut budget {
            budget
                .admit(
                    tx,
                    &current.workflow_name,
                    &current.run_id,
                    seq_as_int(current.seq)?,
                )
                .await?;
        }
        next = match fetch_state_entries(tx, &current, keys).await? {
            None => None,
            Some(rows) => {
                let entries = rows
                    .into_iter()
                    .map(StateEntry::decode)
                    .collect::<Result<Vec<_>, _>>()?;
                if budget.is_some() {
                    JournalReadBudget::check_paths(&entries)?;
                }
                let at = current.seq.map(|seq| StateVersion {
                    seq,
                    draft: current.draft,
                });
                match state_base_of(&entries, at.as_ref())? {
                    Some(parent) => {
                        let parent = owned_parent(parent);
                        parents.insert(current);
                        children.push((entries, at));
                        Some(parent)
                    }
                    None => {
                        state = Some(materialize_state(&entries, at.as_ref(), None)?);
                        None
                    }
                }
            }
        };
    }
    for (entries, at) in children.into_iter().rev() {
        state = Some(materialize_state(&entries, at.as_ref(), state.as_ref())?);
    }
    Ok(state)
}

const STATE_AT_SQL: &str = r#"
SELECT (
    SELECT COALESCE(jsonb_agg(jsonb_build_object(
        'seq', x.seq, 'kind', x.kind, 'payload', CASE
            WHEN $5::text[] IS NULL OR x.projection_unsafe THEN x.payload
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
        SELECT y.seq, y.kind, y.payload,
            CASE WHEN $5::text[] IS NULL THEN false ELSE BOOL_OR(
                (y.kind = 'state' AND jsonb_typeof(y.payload) <> 'object')
                OR (y.kind = 'state-patch' AND CASE WHEN jsonb_typeof(y.payload) = 'array' THEN EXISTS (
                    SELECT 1 FROM jsonb_array_elements(y.payload) op
                    WHERE COALESCE(jsonb_array_length(op -> 'path'), 0) = 0
                        OR jsonb_typeof(op -> 'path' -> 0) <> 'string'
                        OR (op -> 'path' ->> 0) ~ '^(0|[1-9][0-9]{0,9})$') ELSE true END)) OVER () END AS projection_unsafe
        FROM (
            SELECT e.seq, e.kind, e.payload,
                MAX(CASE WHEN e.kind IN ('state', 'state-base') THEN e.seq END) OVER () AS base_seq
            FROM public.scarlett_workflow_run_entries e
            WHERE e.workflow_name = r.workflow_name AND e.run_id = r.run_id
                AND e.kind NOT IN ('step', 'step-patch') AND ($3::int IS NULL OR e.seq <= $3::int)
        ) y
        WHERE $4 OR (y.kind <> 'state-draft' AND (y.base_seq IS NULL OR y.seq >= y.base_seq))
    ) x
)
FROM public.scarlett_workflow_runs r WHERE r.workflow_name = $1 AND r.run_id = $2
"#;

async fn fetch_state_entries(
    tx: &mut Transaction<'_, Postgres>,
    run: &RunVersion<'_>,
    keys: Option<&[String]>,
) -> Result<Option<Vec<StateEntry>>, WorkflowStateReadError> {
    let cutoff = seq_as_int(run.seq)?;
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

fn seq_as_int(seq: Option<u64>) -> Result<Option<i32>, WorkflowStateReadError> {
    seq.map(|seq| i32::try_from(seq).map_err(|_| WorkflowStateReadError::SequenceOutOfRange(seq)))
        .transpose()
}

pub(super) struct JournalReadBudget {
    reads: i64,
    entries: i64,
    bytes: i64,
}

impl JournalReadBudget {
    pub(super) fn check_paths(entries: &[WorkflowRunEntry]) -> Result<(), WorkflowStateReadError> {
        let has_deep_path = entries.iter().any(|entry| {
            let ops = match entry {
                WorkflowRunEntry::StepPatch { ops, .. }
                | WorkflowRunEntry::StatePatch { ops, .. }
                | WorkflowRunEntry::StateDraft {
                    draft: StateDraft::Patch { ops, .. },
                    ..
                } => ops,
                _ => return false,
            };
            ops.iter().any(|op| match op {
                OwnedPatchOp::Set { path, .. } | OwnedPatchOp::Delete { path } => path.len() > 128,
            })
        });
        if has_deep_path {
            return Err(WorkflowStateReadError::Budget);
        }
        Ok(())
    }

    pub(super) fn new(page_rows: i64, bytes: i64) -> Self {
        Self {
            reads: page_rows + 256,
            entries: 16_384,
            bytes,
        }
    }

    pub(super) async fn admit(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        workflow: &str,
        run: &str,
        cutoff: Option<i32>,
    ) -> Result<(), WorkflowStateReadError> {
        if self.reads == 0 {
            return Err(WorkflowStateReadError::Budget);
        }
        self.reads -= 1;
        let (entries, bytes) = sqlx::query_as::<_, (i64, i64)>(r#"
            WITH version_entries AS MATERIALIZED (
                SELECT seq FROM public.scarlett_workflow_run_entries
                WHERE workflow_name = $1 AND run_id = $2
                  AND ($3::int IS NULL OR (seq <= $3 AND kind NOT IN ('step', 'step-patch')))
                LIMIT ($4::bigint + 1)
            ), entry_count AS MATERIALIZED (
                SELECT count(*) AS entries FROM version_entries
            )
            SELECT entries, CASE WHEN entries > $4 THEN 0 ELSE (
                SELECT COALESCE(sum(CASE WHEN pg_column_size(e.payload) > $5::bigint THEN pg_column_size(e.payload)::bigint
                    ELSE COALESCE(octet_length(e.payload::text), 0)::bigint END
                    + COALESCE(octet_length(e.step_id), 0)), 0)::bigint
                FROM version_entries v JOIN public.scarlett_workflow_run_entries e
                  ON e.workflow_name = $1 AND e.run_id = $2 AND e.seq = v.seq
            ) END
            FROM entry_count
        "#)
        .bind(workflow).bind(run).bind(cutoff).bind(self.entries).bind(self.bytes)
        .fetch_one(&mut **tx).await?;
        if entries > self.entries || bytes > self.bytes {
            return Err(WorkflowStateReadError::Budget);
        }
        self.entries -= entries;
        self.bytes -= bytes;
        Ok(())
    }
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
