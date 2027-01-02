//! Native POST percentile bucketing over local score rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js:490-503 getScorePercentilesArgsSchema
//! with scoresFilterSchema + commonFilterFields, pg index.js:21067-21086
//! getScorePercentiles, bucketSql index.js:19956, percentileSelectSql index.js:20068,
//! percentileSeriesFromRows index.js:20071, bucketDate index.js:20062, server adapter
//! parseRouteBody server-adapter-BiJgaEVB.js:1628 with formatZodError error.js:94,
//! observability-new-endpoints-B8cU0TgV.js:1075-1089): the body is a zod object with
//! required `scorerId` string, required `percentiles` array of numbers in [0,1] with at
//! least one item, required `interval` enum (1m|5m|15m|1h|1d), optional `scoreSource`
//! string, and optional `filters` (common filter fields plus nested scorerId union,
//! scoreSource, metadata record, deprecated source). Unknown keys are stripped. The
//! response is `{series}`, one series per requested percentile in input order, each with
//! `points` ordered by UTC-floored bucket ascending and `value` defaulting to 0 when the
//! bucket percentile is null. The pinned latest-version predicate keeps only the newest
//! row per score id; native writers use that score id as the primary key and store only
//! its current row, so the native query omits it. The local/local baseline is ANDed with
//! every condition, so explicit scope filters never widen access. Validation issues
//! follow zod shape order (scorerId, scoreSource, percentiles, interval, filters);
//! malformed JSON reports the raw parse message under field `body`; a whitespace-only
//! body and a non-object root report field `root`.
//!
//! Timestamp bounds coerce through the shared landed observability_date_input::coerce
//! (pinned `z.coerce.date()` ≡ `new Date(value)`, including array join and
//! object-shape issues) and compare the raw timestamp column against the exact
//! bound with the pinned operators (`>=`/`>` start, `<=`/`<` end), matching the
//! landed score aggregate rather than the numeric aggregate's half-open
//! millisecond shift. Older `source` values project through COALESCE for both
//! executionSource and scoreSource comparisons, matching the pinned writer
//! promotion and the landed numeric aggregate projection. The 4096-percentile and
//! 100k-point bounds are native resource guards surfaced as deterministic 503
//! failures after valid schema.
//!
//! After body validation the pinned dispatch merges `{...queryParams, ...body}` and
//! pickParams projects the five schema keys without revalidation. Body wins per key;
//! only optional `scoreSource` falls back to a raw query value (repeated query values
//! become one PostgreSQL array literal in the inferred text parameter). Query `filters`
//! never becomes structured scope: the pinned applyScoreFilters reads properties off the
//! stringified or array value and finds none. `percentiles` and `interval` are
//! zod-required and always present from the body.
//!
//! The percentile query runs on a freshly acquired connection marked close-on-drop
//! before BEGIN. When the request deadline drops the begin future after PostgreSQL
//! accepted BEGIN but before SQLx observed ReadyForQuery, transaction depth stays 0 and
//! the rollback guard queues nothing; the mark guarantees the socket is closed instead of
//! rejoining the pool with an open transaction (sqlx-postgres 0.8.6 transaction.rs begin).
//! A confirmed rollback hands the socket back explicitly via PoolConnection::return_to_pool,
//! which bypasses the mark.

use super::observability_analytics::{
    MAX_PERCENTILES, bucket_expression, encode, interval_seconds, json_type_name, max_buckets,
    root_issue, string_issue, validate_percentiles,
};
use super::observability_numeric_aggregate::{
    AggregateError, DOMAIN_UNAVAILABLE, QUERY_DEADLINE, STATEMENT_TIMEOUT_SQL, TABLE,
    percentile_interval,
};
use super::observability_scope::ObservabilityScope;
use super::observability_score_filters::{
    Bind, Filters, MEASURE_GATE, SCORE_SOURCE_PROJECTION, apply_filters, time_bound,
    validate_filters,
};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};

static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;
/// Resource caps surface as deterministic 503 failures after valid schema.
/// Bounded output is capped by bucket rows times requested percentiles; excess
/// returns an explicit 503 instead of silently truncating the series.
pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, String)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        let (status, payload) = root_issue(super::factory_js_text::json_type(body.as_ref()));
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            status,
            encode(&payload),
        )));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err((status, payload)) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete((
                status,
                encode(&payload),
            )));
        }
    };
    apply_query_fallbacks(&mut request, query);
    let Some(scope) = scope else {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            encode(&json!({"error": DOMAIN_UNAVAILABLE})),
        )));
    };
    // Resource guard after valid schema: pinned zod imposes no percentile-count
    // cap, so the native bound is an explicit 503 resource failure rather than a
    // fabricated 400 input issue.
    if request.percentiles.len() > MAX_PERCENTILES {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(
                &json!({"error":"Score percentiles resource limit exceeded: too many percentiles"}),
            ),
        )));
    }
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            encode(&json!({"error":"Score percentiles is busy"})),
        )));
    };
    // Encode after the transaction closes and before the admission permit is
    // released: the point cap bounds the raw body, and js_json applies the same
    // JavaScript number semantics as the landed scalar route.
    let (status, payload) = tokio::time::timeout_at(deadline, percentiles(pool, scope, &request))
        .await
        .map_err(|_| AggregateError::Deadline("percentiles"))??;
    Ok(super::observability_analytics::AdmissionReply::Complete((
        status,
        encode(&payload),
    )))
}

/// Pinned dispatch merge `{...queryParams, ...body}` with pickParams projection:
/// body wins per key and only the optional `scoreSource` falls back to the query
/// string. Query `filters` stays inert because the pinned applyScoreFilters reads
/// properties off the raw string/array value and finds none; `scorerId`,
/// `percentiles`, and `interval` are zod-required and always present from the body.
/// Shared `factory_hono_query::project` reproduces pinned normalizeQueryParams
/// semantics: repeated plain keys keep every value, and bracket children are
/// JSON-stringified only when the plain key is absent.
fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    if request.score_source.is_some() {
        return;
    }
    let projection = super::factory_hono_query::project(query, &["scoreSource"]);
    let Some(values) = projection.get("scoreSource") else {
        return;
    };
    request.score_source = Some(match values.as_slice() {
        [value] => value.clone(),
        _ => super::factory_hono_query::pg_array_text(values),
    });
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    percentiles: Vec<f64>,
    interval: &'static str,
    filters: Option<Filters>,
}

/// Validates in pinned getScorePercentilesArgsSchema shape order so issue emission
/// matches zod: scorerId, scoreSource, percentiles, interval, filters.
fn validate_body(root: &serde_json::Map<String, Value>) -> Result<Validated, (StatusCode, Value)> {
    let mut issues: Vec<(String, String)> = Vec::new();
    let scorer_id = match root.get("scorerId") {
        Some(Value::String(value)) => value.clone(),
        other => {
            issues.push(string_issue("scorerId", other));
            String::new()
        }
    };
    let score_source = match root.get("scoreSource") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        other => {
            issues.push(string_issue("scoreSource", other));
            None
        }
    };
    // Pinned percentilesSchema = z.array(z.number().min(0).max(1)).min(1). The
    // array-level min(1) issue precedes item issues; each item is checked type,
    // then min, then max, in input order.
    let percentiles = validate_percentiles(root.get("percentiles"), &mut issues);
    let interval = percentile_interval(root.get("interval"), &mut issues);
    let filters = match root.get("filters") {
        None => None,
        Some(Value::Object(filters_root)) => Some(validate_filters(filters_root, &mut issues)),
        Some(other) => {
            issues.push((
                "filters".to_owned(),
                format!(
                    "Invalid input: expected object, received {}",
                    json_type_name(other)
                ),
            ));
            None
        }
    };
    if !issues.is_empty() {
        return Err(super::observability_numeric_aggregate::bad_request(issues));
    }
    Ok(Validated {
        scorer_id,
        score_source,
        percentiles,
        interval,
        filters,
    })
}

/// Pinned INTERVAL_SECONDS (pg index.js:19939) with the `?? 3600` default arm;
/// zod guarantees a valid enum member before this runs.
/// Pinned bucketSql (pg index.js:19956): UTC floor to the interval boundary.
async fn percentiles(
    pool: &PgPool,
    scope: &ObservabilityScope,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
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
        fetch(&mut transaction, scope, request).await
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
                tracing::warn!(%finalize_error, "Score percentiles transaction did not close cleanly");
            }
            Err(error)
        }
    }
}

async fn fetch(
    transaction: &mut sqlx::PgConnection,
    scope: &ObservabilityScope,
    request: &Validated,
) -> Result<(StatusCode, Value), AggregateError> {
    let mut binds = Vec::new();
    let sql = percentile_select(scope, request, &mut binds)?;
    let mut query = sqlx::query(&sql);
    for bind in binds {
        query = match bind {
            Bind::Text(value) => query.bind(value),
            Bind::TextArray(value) => query.bind(value),
            Bind::Timestamp(value) => query.bind(value),
            Bind::Json(value) => query.bind(value),
            Bind::PercentileArray(value) => query.bind(value),
        };
    }
    let rows = query.fetch_all(transaction).await.map_err(db_error)?;
    // Shared response conversion rejects excess rows instead of truncating.
    // Pinned percentileSeriesFromRows: one series per percentile in input order,
    // points ordered by bucket ascending (SQL ORDER BY bucket), value defaulting
    // to 0 when the bucket percentile is null. The single float8[] column carries
    // each bucket's percentile values in input order, so duplicates and order are
    // preserved without dynamic per-percentile columns.
    super::observability_numeric_aggregate::percentile_response(
        &rows,
        &request.percentiles,
        "Score percentiles result exceeds the response budget",
        db_error,
    )
}

/// Pinned getScorePercentiles SQL (pg index.js:21067-21086): bucket expression plus
/// one percentile_cont ordered by the score measure per requested percentile,
/// grouped and ordered by bucket. The pinned latest-version predicate is omitted
/// because native writers store only the current row per score id.
fn percentile_select(
    scope: &ObservabilityScope,
    request: &Validated,
    binds: &mut Vec<Bind>,
) -> Result<String, AggregateError> {
    let filters = request.filters.as_ref();
    let mut conditions: Vec<String> = vec![
        "kind='score'".to_owned(),
        scope.event_predicate(""),
        MEASURE_GATE.to_owned(),
    ];
    binds.push(Bind::Text(request.scorer_id.clone()));
    conditions.push(format!("payload->>'scorerId' = ${}::text", binds.len()));
    if let Some(value) = &request.score_source {
        binds.push(Bind::Text(value.clone()));
        conditions.push(format!(
            "{SCORE_SOURCE_PROJECTION} = ${}::text",
            binds.len()
        ));
    }
    if let Some(filters) = filters {
        if let Some(start_ms) = filters.start_ms {
            conditions.push(time_bound(binds, start_ms, filters.start_exclusive, true)?);
        }
        if let Some(end_ms) = filters.end_ms {
            conditions.push(time_bound(binds, end_ms, filters.end_exclusive, false)?);
        }
        apply_filters(&mut conditions, binds, filters);
    }
    let bucket = bucket_expression(interval_seconds(request.interval));
    // Single ordered-set invocation with one vector bind: percentile_cont(float8[])
    // returns one array per bucket in input order, preserving duplicates and order,
    // with no per-percentile SQL columns. Verified against local PostgreSQL.
    let percentile_bind = binds.len() + 1;
    binds.push(Bind::PercentileArray(request.percentiles.clone()));
    // Bounded output: at most budget/percentiles bucket rows; fetch detects excess
    // and fails explicitly rather than truncating.
    let max_buckets = max_buckets(request.percentiles.len());
    Ok(format!(
        "SELECT {bucket} AS bucket, percentile_cont(${percentile_bind}::float8[]) WITHIN GROUP (ORDER BY (payload->>'score')::double precision) AS \"values\" FROM {TABLE} WHERE {} GROUP BY bucket ORDER BY bucket LIMIT {}",
        conditions.join(" AND "),
        max_buckets + 1
    ))
}

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "percentiles",
        source,
    }
}
