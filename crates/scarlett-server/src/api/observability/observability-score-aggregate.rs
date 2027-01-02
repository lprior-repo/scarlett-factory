//! Native POST aggregate over local score rows.
//!
//! Pinned contract (server storage-CVkNJ5eB.js:343-460 getScoreAggregateArgsSchema
//! with scoresFilterSchema + commonFilterFields, pg index.js:20814-20989
//! applyScoreFilters/pushScoreIdentity/latestScorePredicate/runScoreAggregateQuery/
//! getScoreAggregate, aggregationSql index.js:19971, shiftRange index.js:20035,
//! changePercent index.js:20057, applyCommonFilters index.js:18794, server adapter
//! parseRouteBody server-adapter-BiJgaEVB.js:1628 with formatZodError
//! error.js:94, observability-new-endpoints-B8cU0TgV.js:1033-1044): the body is a
//! zod object with required `scorerId` string and `aggregation` enum
//! (sum|avg|min|max|count|count_distinct|last), optional `scoreSource` string,
//! optional `filters` (common filter fields plus nested scorerId union,
//! scoreSource, metadata record, deprecated source), and optional
//! `comparePeriod` enum (previous_period|previous_day|previous_week). Unknown
//! keys are stripped. The response is `{value}` or, when comparePeriod is set
//! and filters.timestamp carries both bounds, `{value, previousValue,
//! changePercent}`; comparison shifts both bounds by the period offset and keeps
//! every other filter and exclusivity flag. count_distinct falls through to the
//! pinned default SUM branch; count yields 0 on an empty set and the other
//! aggregations yield null. Both aggregate queries run as scalar subqueries of
//! one statement, so they share a single snapshot. The pinned latest-version
//! predicate keeps only the newest row per score id. Native writers use that
//! score id as the primary key and store only its current row. The local/local
//! baseline is ANDed with every condition, so explicit scope filters never widen
//! access. Validation issues follow zod shape order; malformed JSON reports the
//! raw parse message under field `body`; a whitespace-only body and a
//! non-object root report field `root`.
//!
//! After body validation the pinned dispatch merges `{...queryParams, ...body}`
//! (index.js:3989-4000) and pickParams projects the five schema keys without
//! revalidation. Body wins per key; `scoreSource` and `comparePeriod` fall back
//! to raw query values (comparePeriod is never enum-checked on the query path —
//! unknown strings hit the pinned shiftRange default arm). Node-postgres sends
//! repeated `scoreSource` query values as one PostgreSQL array literal in the
//! inferred text parameter, not a typed array comparison.
//! Query `filters` never becomes structured scope: the pinned applyScoreFilters
//! reads properties off the stringified or array value and finds none.
//!
//! The aggregate runs on a freshly acquired connection marked close-on-drop
//! before BEGIN. When the request deadline drops the begin future after
//! PostgreSQL accepted BEGIN but before SQLx observed ReadyForQuery, transaction
//! depth stays 0 and the rollback guard queues nothing; the mark guarantees the
//! socket is closed instead of rejoining the pool with an open transaction
//! (sqlx-postgres 0.8.6 transaction.rs begin). A confirmed rollback hands the
//! socket back explicitly via PoolConnection::return_to_pool, which bypasses the
//! mark.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool, Row};

use super::factory_hono_query::{pg_array_text, project};
use super::observability_analytics::{
    AGGREGATION_ISSUE, AGGREGATIONS, COMPARE_PERIOD_ISSUE, COMPARE_PERIODS, json_type_name,
    root_issue, static_member, string_issue,
};
use super::observability_numeric_aggregate::{
    AggregateError, STATEMENT_TIMEOUT_SQL, change_percent, finite_or_null,
};
use super::observability_scope::ObservabilityScope;
use super::observability_score_filters::{
    Bind, Filters, MEASURE_GATE, SCORE_SOURCE_PROJECTION as SCORE_SOURCE, apply_filters,
    time_bound, validate_filters,
};

const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);
static ADMISSION: &tokio::sync::Semaphore =
    &super::observability_analytics::OBSERVABILITY_ADMISSION;
const TABLE: &str = "scarlett_observability_events";
const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";

/// Handle `POST /api/observability/scores/aggregate`. The dispatch glue already
/// applied the 262_144-byte body cap and captured the raw content type and query
/// string; validation runs before the local gate so a disabled store still
/// reports pinned 400 issues, then yields the pinned 501 domain-unavailable body.
pub(super) async fn handle(
    pool: &PgPool,
    query: Option<&str>,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
) -> Result<super::observability_analytics::AdmissionReply<(StatusCode, Value)>, AggregateError> {
    let Some(Value::Object(root)) = body else {
        return Ok(super::observability_analytics::AdmissionReply::Complete(
            root_issue(super::factory_js_text::json_type(body.as_ref())),
        ));
    };
    let mut request = match validate_body(&root) {
        Ok(request) => request,
        Err(response) => {
            return Ok(super::observability_analytics::AdmissionReply::Complete(
                response,
            ));
        }
    };
    apply_query_fallbacks(&mut request, query);
    let Some(scope) = scope else {
        return Ok(super::observability_analytics::AdmissionReply::Complete((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        )));
    };
    let Ok((_permit, deadline)) =
        super::observability_analytics::wait_for_admission(ADMISSION, QUERY_DEADLINE).await
    else {
        return Ok(super::observability_analytics::AdmissionReply::Busy((
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Score aggregate is busy"}),
        )));
    };
    tokio::time::timeout_at(deadline, aggregate(pool, scope, &request))
        .await
        .map_err(|_| AggregateError::Deadline("score"))?
        .map(super::observability_analytics::AdmissionReply::Complete)
}

/// Pinned dispatch merge `{...queryParams, ...body}` (index.js:3989-4000) with
/// pickParams projection (route-builder-Dz18c3qm.js:4091): body wins per key and
/// only optional fields fall back to the query string. Query `filters` stays
/// inert because the pinned applyScoreFilters reads properties off the raw
/// string/array value and finds none; `scorerId` and `aggregation` are
/// zod-required and always present from the body.
fn apply_query_fallbacks(request: &mut Validated, query: Option<&str>) {
    let mut projection = project(query, &["scoreSource", "comparePeriod"]);
    if request.score_source.is_none() {
        request.score_source = projection.shift_remove("scoreSource").and_then(|values| {
            if values.len() == 1 {
                values.into_iter().next()
            } else {
                Some(pg_array_text(&values))
            }
        });
    }
    if request.compare_period.is_none() {
        // A lone empty string is falsy. An array is truthy and does not match
        // a named period, even when all of its elements are empty.
        request.compare_period = projection.shift_remove("comparePeriod").and_then(|values| {
            if values.len() == 1 {
                values.into_iter().next().filter(|value| !value.is_empty())
            } else {
                Some("previous_period".to_owned())
            }
        });
    }
}

struct Validated {
    scorer_id: String,
    score_source: Option<String>,
    aggregation: &'static str,
    filters: Option<Filters>,
    compare_period: Option<String>,
}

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
    let aggregation = match root.get("aggregation").and_then(Value::as_str) {
        Some(name) => match static_member(&AGGREGATIONS, name) {
            Some(static_name) => static_name,
            None => {
                issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
                "sum"
            }
        },
        None => {
            issues.push(("aggregation".to_owned(), AGGREGATION_ISSUE.to_owned()));
            "sum"
        }
    };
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
    let compare_period = root.get("comparePeriod").and_then(|value| {
        let period = value
            .as_str()
            .and_then(|name| static_member(&COMPARE_PERIODS, name));
        if period.is_none() {
            issues.push(("comparePeriod".to_owned(), COMPARE_PERIOD_ISSUE.to_owned()));
        }
        period.map(str::to_owned)
    });
    if !issues.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({
                "error": "Invalid request body",
                "issues": issues
                    .into_iter()
                    .map(|(field, message)| json!({"field": field, "message": message}))
                    .collect::<Vec<_>>()
            }),
        ));
    }
    Ok(Validated {
        scorer_id,
        score_source,
        aggregation,
        filters,
        compare_period,
    })
}

async fn aggregate(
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
                tracing::warn!(%finalize_error, "Score aggregate transaction did not close cleanly");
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
    let previous_window = request
        .compare_period
        .as_deref()
        // Pinned gates the comparison on a truthy comparePeriod.
        .filter(|period| !period.is_empty())
        .and_then(|period| {
            let filters = request.filters.as_ref()?;
            let start_ms = filters.start_ms?;
            let end_ms = filters.end_ms?;
            Some(shift(start_ms, end_ms, period))
        });
    let comparing = previous_window.is_some();
    let mut binds = Vec::new();
    let current = scalar_select(scope, request, None, &mut binds)?;
    let mut sql = format!("SELECT ({current}) AS value");
    if let Some(window) = previous_window {
        let previous = scalar_select(scope, request, Some(window), &mut binds)?;
        sql.push_str(&format!(", ({previous}) AS previous_value"));
    }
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
    let row = query.fetch_one(transaction).await.map_err(db_error)?;
    let value: Option<f64> = row.try_get("value").map_err(db_error)?;
    let previous_value: Option<f64> = if comparing {
        row.try_get("previous_value").map_err(db_error)?
    } else {
        None
    };
    let mut payload = json!({"value": finite_or_null(value)});
    if comparing {
        payload["previousValue"] = finite_or_null(previous_value);
        payload["changePercent"] = change_percent(value, previous_value);
    }
    Ok((StatusCode::OK, payload))
}

fn shift(start_ms: i64, end_ms: i64, period: &str) -> (i64, i64) {
    let offset = match period {
        "previous_day" => 86_400_000_i64,
        "previous_week" => 604_800_000_i64,
        // previous_period shifts by the window duration itself.
        _ => end_ms - start_ms,
    };
    (start_ms - offset, end_ms - offset)
}

fn scalar_select(
    scope: &ObservabilityScope,
    request: &Validated,
    window: Option<(i64, i64)>,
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
        conditions.push(format!("{SCORE_SOURCE} = ${}::text", binds.len()));
    }
    let (start_ms, end_ms) = window.map_or_else(
        || filters.map_or((None, None), |filters| (filters.start_ms, filters.end_ms)),
        |(start, end)| (Some(start), Some(end)),
    );
    if let Some(start_ms) = start_ms {
        conditions.push(time_bound(
            binds,
            start_ms,
            filters.is_some_and(|filters| filters.start_exclusive),
            true,
        )?);
    }
    if let Some(end_ms) = end_ms {
        conditions.push(time_bound(
            binds,
            end_ms,
            filters.is_some_and(|filters| filters.end_exclusive),
            false,
        )?);
    }
    if let Some(filters) = filters {
        apply_filters(&mut conditions, binds, filters);
    }
    let expression =
        super::observability_analytics::aggregate_numeric_expression(request.aggregation, "score");
    let order = if request.aggregation == "last" {
        " ORDER BY timestamp DESC LIMIT 1"
    } else {
        ""
    };
    Ok(format!(
        "SELECT {expression} FROM {TABLE} WHERE {}{order}",
        conditions.join(" AND ")
    ))
}

fn db_error(source: sqlx::Error) -> AggregateError {
    AggregateError::Database {
        signal: "score",
        source,
    }
}
