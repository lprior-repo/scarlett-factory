use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};

use super::super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, original_timestamp,
};
use super::{EPOCH_MICROS_EXPR, Filters, ScorerFilter, Validated, db_error};

const BASELINE_CONDITION: &str = "COALESCE(payload->>'organizationId','local')='local' AND COALESCE(payload->>'userId','local')='local'";
const SCORE_SOURCE: &str = "COALESCE(payload->>'scoreSource', payload->>'source')";
const EXECUTION_SOURCE: &str = "COALESCE(payload->>'executionSource', payload->>'source')";
// PostgreSQL rejects casts that round a nonzero numeric to zero. JSON.parse
// rounds those same values to zero; overflowing measures remain out of scope.
// Guard the cast in its own CASE so planner predicate reordering is harmless.
const MEASURE: &str = "CASE WHEN jsonb_typeof(payload->'score') = 'number' THEN \
    CASE WHEN pg_input_is_valid(payload->>'score', 'double precision') \
         THEN (payload->>'score')::double precision \
         WHEN abs((payload->'score')::numeric) < 1 THEN 0::double precision END END";
const TABLE: &str = "scarlett_observability_events";
const MAX_GROUPS: usize = 1024;
const RAW_DIMENSION_BYTE_BUDGET: usize = 2 * 1024 * 1024;

enum Bind {
    Text(String),
    TextArray(Vec<String>),
    Timestamp(DateTime<Utc>),
    Json(Value),
}

/// Pinned aggregationSql over the score measure: count casts to double
/// precision, last takes the newest score per group ordered by timestamp, and
/// the default branch (including count_distinct) resolves to SUM for scores.
fn aggregation_expression(aggregation: &str) -> &'static str {
    match aggregation {
        "avg" => "AVG(measure)",
        "min" => "MIN(measure)",
        "max" => "MAX(measure)",
        "count" => "COUNT(measure)::double precision",
        _ => "SUM(measure)",
    }
}

/// One resolved group-by key with its pinned select expression: text columns
/// read the payload, the score dimension casts to double precision so grouping
/// matches pinned numeric equality, and the timestamp dimension projects the
/// epoch-microseconds sentinel form so the Rust renderer stays panic-free.
fn dimension_expression(key: &str) -> String {
    match key {
        "score" => "measure".to_owned(),
        "timestamp" => EPOCH_MICROS_EXPR.to_owned(),
        "scoreSource" => SCORE_SOURCE.to_owned(),
        "executionSource" => EXECUTION_SOURCE.to_owned(),
        _ => {
            // GROUP_BY_COLUMNS membership was validated before this runs, so
            // the key is a pinned typed column name spelled as a SQL identifier.
            format!("payload->>'{key}'")
        }
    }
}

pub(super) async fn breakdown(
    pool: &PgPool,
    request: &Validated,
    resolved: &[String],
) -> Result<Vec<sqlx::postgres::PgRow>, AggregateError> {
    let mut connection = pool.acquire().await.map_err(db_error)?;
    // Mark before BEGIN: when the request deadline drops the begin future after
    // PostgreSQL accepted BEGIN but before SQLx observed ReadyForQuery, the
    // transaction depth stays 0 and the rollback guard queues nothing. The mark
    // guarantees the socket is closed instead of rejoining the pool with an open
    // transaction (sqlx-postgres 0.8.6 transaction.rs begin).
    connection.close_on_drop();
    let mut transaction = connection
        .begin_with("BEGIN READ ONLY")
        .await
        .map_err(db_error)?;
    let result = async {
        sqlx::query(STATEMENT_TIMEOUT_SQL)
            .execute(&mut *transaction)
            .await
            .map_err(db_error)?;
        fetch(&mut transaction, request, resolved).await
    }
    .await;
    let finalized = transaction.rollback().await.map_err(db_error);
    match result {
        Ok(response) => {
            finalized?;
            // Confirmed rollback and depth back to zero: hand the socket to the
            // pool explicitly (ping + release). return_to_pool takes the live
            // connection out, so the close-on-drop mark is bypassed and the
            // PoolConnection drop only runs pool maintenance.
            connection.return_to_pool().await;
            Ok(response)
        }
        Err(error) => {
            if let Err(finalize_error) = finalized {
                tracing::warn!(%finalize_error, "Score breakdown transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    request: &Validated,
    resolved: &[String],
) -> Result<Vec<sqlx::postgres::PgRow>, AggregateError> {
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        BASELINE_CONDITION.to_owned(),
        "measure IS NOT NULL".to_owned(),
    ];
    let mut binds = Vec::new();
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    // Pinned pushScoreIdentity gates the score source on `!== undefined`.
    if let Some(value) = &request.score_source {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
    }
    if let Some(filters) = request.filters.as_ref() {
        if let Some(start_ms) = filters.start_ms {
            let operator = if filters.start_exclusive { ">" } else { ">=" };
            conditions.push(time_bound(&mut binds, operator, start_ms)?);
        }
        if let Some(end_ms) = filters.end_ms {
            let operator = if filters.end_exclusive { "<" } else { "<=" };
            conditions.push(time_bound(&mut binds, operator, end_ms)?);
        }
        apply_filters(&mut conditions, &mut binds, filters);
    }
    let where_clause = conditions.join(" AND ");
    let sql = grouped_query(request.aggregation, resolved, &where_clause);
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::TextArray(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
        };
    }
    query.fetch_all(transaction).await.map_err(db_error)
}

fn grouped_query(aggregation: &str, resolved: &[String], where_clause: &str) -> String {
    let source =
        format!("{TABLE} CROSS JOIN LATERAL (SELECT {MEASURE} AS measure) AS numeric_score");
    // Fetch one row past the group cap so an exact-limit response is not
    // mistaken for overflow; exceeding MAX_GROUPS reports the documented 500.
    let limit = format!("LIMIT {}", MAX_GROUPS + 1);
    let mut selection = String::new();
    let mut grouping = String::new();
    let mut group_refs = String::new();
    let mut bounded_projection = String::new();
    let mut raw_bytes = "0::bigint".to_owned();
    for (index, key) in resolved.iter().enumerate() {
        let expression = dimension_expression(key);
        if index > 0 {
            selection.push_str(", ");
            grouping.push_str(", ");
            group_refs.push_str(", ");
            bounded_projection.push_str(", ");
        }
        selection.push_str(&format!("{expression} AS group_by_{index}"));
        grouping.push_str(&expression);
        group_refs.push_str(&format!("group_by_{index}"));
        bounded_projection.push_str(&format!(
            "CASE WHEN NOT overflow THEN group_by_{index} END AS group_by_{index}"
        ));
        if !matches!(key.as_str(), "score" | "timestamp") {
            raw_bytes.push_str(&format!(
                " + COALESCE(octet_length(group_by_{index}), 0)::bigint"
            ));
        }
    }
    let grouped = if aggregation == "last" {
        // Pinned last takes the newest score per group ordered by timestamp.
        // DISTINCT ON over the dimension expressions picks exactly one row per
        // group with the real timestamptz column ordering the pick, avoiding
        // array_agg; the outer query orders by value like every aggregation.
        format!(
            "SELECT {group_refs}, score_val AS \"value\" FROM (\
                SELECT DISTINCT ON ({grouping}) {selection}, measure AS score_val \
                FROM {source} WHERE {where_clause} \
                ORDER BY {grouping}, \"timestamp\" DESC\
            ) latest ORDER BY \"value\" DESC NULLS LAST {limit}"
        )
    } else {
        format!(
            "SELECT {selection}, {} AS \"value\" FROM {source} WHERE {where_clause} \
             GROUP BY {grouping} ORDER BY \"value\" DESC NULLS LAST {limit}",
            aggregation_expression(aggregation)
        )
    };
    // Unlike the post-encoding budget, this bound rejects oversized raw text
    // inside PostgreSQL, before any dimension bytes cross into the SQLx pool.
    format!(
        "WITH grouped AS MATERIALIZED ({grouped}), bounded AS (\
           SELECT *, COUNT(*) OVER () > {MAX_GROUPS} OR \
                  SUM({raw_bytes}) OVER () > {RAW_DIMENSION_BYTE_BUDGET} AS overflow \
           FROM grouped\
         ) SELECT overflow, {bounded_projection}, CASE WHEN NOT overflow THEN \"value\" END AS \"value\" \
         FROM bounded ORDER BY bounded.\"value\" DESC NULLS LAST"
    )
}

fn apply_filters(conditions: &mut Vec<String>, binds: &mut Vec<Bind>, filters: &Filters) {
    for (key, value) in &filters.eq {
        binds.push(Bind::Text(value.clone()));
        if key == "executionSource" {
            conditions.push(format!("{EXECUTION_SOURCE} = ${}::text", binds.len()));
        } else {
            conditions.push(format!("payload->>'{key}' = ${}::text", binds.len()));
        }
    }
    if !filters.tags.is_empty() {
        binds.push(Bind::Json(json!(filters.tags)));
        conditions.push(format!("payload->'tags' @> ${}::jsonb", binds.len()));
    }
    match filters.scorer_filter.as_ref() {
        Some(ScorerFilter::Single(value)) => {
            binds.push(Bind::Text(value.clone()));
            conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
        }
        Some(ScorerFilter::Multiple(ids)) if !ids.is_empty() => {
            // The top-level scorer identity already requires equality with a
            // single scorer, so use one array bind for the nested constraint.
            binds.push(Bind::TextArray(ids.clone()));
            conditions.push(format!(
                "payload->>'scorerId' = ANY(${}::text[])",
                binds.len()
            ));
        }
        _ => {}
    }
    if let Some(score_source) = filters
        .score_source
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        binds.push(Bind::Text(score_source.to_owned()));
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
    }
    if let Some(metadata) = &filters.metadata {
        binds.push(Bind::Json(metadata.clone()));
        conditions.push(format!(
            "NOT EXISTS (SELECT 1 FROM jsonb_each(${}::jsonb) AS filter(key, value) \
             WHERE payload->'metadata'->filter.key IS DISTINCT FROM filter.value)",
            binds.len()
        ));
    }
}

fn time_bound(
    binds: &mut Vec<Bind>,
    operator: &str,
    epoch_ms: i64,
) -> Result<String, AggregateError> {
    // Convert only the request's JavaScript Date to milliseconds. The pinned
    // score predicate compares against the unmodified stored instant, so the
    // comparison keeps PostgreSQL's stored precision and the pinned ISO date
    // domain; out-of-domain years surface a specific AggregateError message.
    binds.push(Bind::Timestamp(original_timestamp(epoch_ms)?));
    Ok(format!(
        "timestamp {operator} ${}::timestamptz",
        binds.len()
    ))
}
