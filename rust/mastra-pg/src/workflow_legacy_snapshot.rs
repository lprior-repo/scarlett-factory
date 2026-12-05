use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_write_fence};

#[derive(Debug, Error)]
pub enum WorkflowLegacySnapshotError {
    #[error("PostgreSQL legacy workflow snapshot operation failed")]
    Database(#[from] sqlx::Error),
    #[error("workflow snapshot JSON could not be encoded")]
    Json(#[from] serde_json::Error),
    #[error("workflow snapshot keys collide after PostgreSQL normalization: {0}")]
    NormalizedKeyCollision(String),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
}

/// A v1 snapshot upsert. Timestamps are PostgreSQL-parsable timestamp strings.
pub struct PersistWorkflowSnapshot<'a> {
    pub workflow_name: &'a str,
    pub run_id: &'a str,
    pub resource_id: Option<&'a str>,
    pub snapshot: &'a Value,
    pub created_at: Option<&'a str>,
    pub updated_at: Option<&'a str>,
    /// A missing expected status disables the conflict-update guard.
    pub expected_status: Option<Vec<String>>,
}

/// Persist or update a v1 snapshot; expected status applies only to conflicts.
pub async fn persist_workflow_snapshot(
    pool: &PgPool,
    schema: &str,
    input: PersistWorkflowSnapshot<'_>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<bool, WorkflowLegacySnapshotError> {
    let snapshot_type = snapshot_column_type(pool, schema).await?;
    let snapshot = encode_snapshot(input.snapshot)?;
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    let status_guard = input
        .expected_status
        .as_ref()
        .map_or_else(String::new, |_| {
            let status_expression = status_expression("t.snapshot", &snapshot_type);
            format!(" WHERE {status_expression} = ANY($7::text[])")
        });
    let snapshot_cast = match snapshot_type.as_str() {
        "jsonb" => "$4::jsonb",
        "json" => "$4::json",
        _ => "$4::text",
    };
    let query = format!(
        "INSERT INTO {table} AS t \
         (workflow_name, run_id, \"resourceId\", snapshot, \"createdAt\", \"updatedAt\", \"createdAtZ\", \"updatedAtZ\") \
         VALUES ($1, $2, $3, {snapshot_cast}, COALESCE($5::timestamptz, CURRENT_TIMESTAMP), \
                 COALESCE($6::timestamptz, CURRENT_TIMESTAMP), COALESCE($5::timestamptz, CURRENT_TIMESTAMP), \
                 COALESCE($6::timestamptz, CURRENT_TIMESTAMP)) \
         ON CONFLICT (workflow_name, run_id) DO UPDATE SET \
           \"resourceId\" = COALESCE($3, t.\"resourceId\"), snapshot = {snapshot_cast}, \
           \"updatedAt\" = COALESCE($6::timestamptz, CURRENT_TIMESTAMP), \
           \"updatedAtZ\" = COALESCE($6::timestamptz, CURRENT_TIMESTAMP){status_guard} \
         RETURNING 1 AS written"
    );
    match fence {
        None => run_upsert(pool, &query, &input, &snapshot).await,
        Some(fence) => {
            let mut tx = pool.begin().await?;
            assert_write_fence(&mut tx, fence, "persistWorkflowSnapshot").await?;
            let written = run_upsert_in_transaction(&mut tx, &query, &input, &snapshot).await?;
            tx.commit().await?;
            Ok(written)
        }
    }
}

/// Load a v1 snapshot without converting it into the v2 header/entry model.
pub async fn load_workflow_snapshot_v1(
    pool: &PgPool,
    schema: &str,
    workflow_name: &str,
    run_id: &str,
) -> Result<Option<Value>, WorkflowLegacySnapshotError> {
    let table = qualified_table(schema, "mastra_workflow_snapshot");
    let row = sqlx::query(&format!(
        "SELECT snapshot::text AS snapshot FROM {table} WHERE workflow_name = $1 AND run_id = $2 \
         ORDER BY \"createdAt\" DESC LIMIT 1"
    ))
    .bind(workflow_name)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    match row {
        None => Ok(None),
        Some(row) => row
            .try_get::<Option<String>, _>("snapshot")?
            .as_deref()
            .map(decode_snapshot)
            .transpose()
            .map_err(WorkflowLegacySnapshotError::from),
    }
}

async fn run_upsert(
    pool: &PgPool,
    query: &str,
    input: &PersistWorkflowSnapshot<'_>,
    snapshot: &str,
) -> Result<bool, WorkflowLegacySnapshotError> {
    let row = bind_upsert(sqlx::query(query), input, snapshot)
        .bind_if(input.expected_status.as_ref())
        .fetch_optional(pool)
        .await?;
    Ok(row.is_some())
}

async fn run_upsert_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    query: &str,
    input: &PersistWorkflowSnapshot<'_>,
    snapshot: &str,
) -> Result<bool, WorkflowLegacySnapshotError> {
    let row = bind_upsert(sqlx::query(query), input, snapshot)
        .bind_if(input.expected_status.as_ref())
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row.is_some())
}

trait BindExpectedStatus<'q> {
    fn bind_if(self, statuses: Option<&'q Vec<String>>) -> Self;
}

impl<'q> BindExpectedStatus<'q> for sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments> {
    fn bind_if(self, statuses: Option<&'q Vec<String>>) -> Self {
        match statuses {
            Some(statuses) => self.bind(statuses),
            None => self,
        }
    }
}

fn bind_upsert<'q>(
    query: sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>,
    input: &'q PersistWorkflowSnapshot<'q>,
    snapshot: &'q str,
) -> sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments> {
    query
        .bind(input.workflow_name)
        .bind(input.run_id)
        .bind(input.resource_id)
        .bind(snapshot)
        .bind(input.created_at)
        .bind(input.updated_at)
}

async fn snapshot_column_type(pool: &PgPool, schema: &str) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns \
         WHERE table_schema = $1 AND table_name = 'mastra_workflow_snapshot' \
           AND column_name = 'snapshot'",
    )
    .bind(schema)
    .fetch_one(pool)
    .await
}

fn status_expression(column: &str, snapshot_type: &str) -> String {
    if snapshot_type == "jsonb" {
        format!("{column} ->> 'status'")
    } else {
        format!(
            "regexp_replace({column}::text, '\\\\u(0000|[Dd][89A-Fa-f][0-9A-Fa-f]{{2}})', '', 'g')::jsonb ->> 'status'"
        )
    }
}

fn qualified_table(schema: &str, table: &str) -> String {
    let quoted_schema = schema.replace('"', "\"\"");
    format!("\"{quoted_schema}\".\"{table}\"")
}

fn sanitize_json(value: Value) -> Result<Value, WorkflowLegacySnapshotError> {
    match value {
        Value::String(text) => Ok(Value::String(text.replace('\0', ""))),
        Value::Array(values) => values
            .into_iter()
            .map(sanitize_json)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(values) => sanitize_object(values).map(Value::Object),
        scalar => Ok(scalar),
    }
}

fn sanitize_object(
    values: Map<String, Value>,
) -> Result<Map<String, Value>, WorkflowLegacySnapshotError> {
    values
        .into_iter()
        .try_fold(Map::new(), |mut repaired, (key, value)| {
            let repaired_key = key.replace('\0', "");
            if repaired.contains_key(&repaired_key) {
                return Err(WorkflowLegacySnapshotError::NormalizedKeyCollision(
                    repaired_key,
                ));
            }
            repaired.insert(repaired_key, sanitize_json(value)?);
            Ok(repaired)
        })
}

fn encode_snapshot(snapshot: &Value) -> Result<String, WorkflowLegacySnapshotError> {
    if contains_nul(snapshot) {
        return Ok(serde_json::to_string(&sanitize_json(snapshot.clone())?)?);
    }
    Ok(serde_json::to_string(snapshot)?)
}

fn contains_nul(value: &Value) -> bool {
    match value {
        Value::String(text) => text.contains('\0'),
        Value::Array(values) => values.iter().any(contains_nul),
        Value::Object(values) => values
            .iter()
            .any(|(key, value)| key.contains('\0') || contains_nul(value)),
        _ => false,
    }
}

fn decode_snapshot(raw: &str) -> Result<Value, serde_json::Error> {
    match serde_json::from_str(raw) {
        Ok(snapshot) => Ok(snapshot),
        Err(_) => serde_json::from_str(&repair_surrogate_escapes(raw)),
    }
}

fn repair_surrogate_escapes(raw: &str) -> String {
    let mut repaired = String::with_capacity(raw.len());
    let mut copied = 0;
    for (position, _) in raw.match_indices("\\u") {
        if position < copied {
            continue;
        }
        let slashes = raw[..position]
            .bytes()
            .rev()
            .take_while(|byte| *byte == b'\\')
            .count();
        if slashes % 2 != 0 {
            continue;
        }
        let Some(code) = unicode_escape_at(raw, position) else {
            continue;
        };
        if (0xD800..=0xDBFF).contains(&code)
            && unicode_escape_at(raw, position + 6)
                .is_some_and(|value| (0xDC00..=0xDFFF).contains(&value))
        {
            repaired.push_str(&raw[copied..position + 12]);
            copied = position + 12;
        } else if (0xD800..=0xDFFF).contains(&code) {
            repaired.push_str(&raw[copied..position]);
            repaired.push_str("\\uFFFD");
            copied = position + 6;
        }
    }
    repaired.push_str(&raw[copied..]);
    repaired
}

fn unicode_escape_at(raw: &str, position: usize) -> Option<u16> {
    let digits = raw.get(position..position + 6)?.strip_prefix("\\u")?;
    u16::from_str_radix(digits, 16).ok()
}
