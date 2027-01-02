//! Native signal delta polling for the four observability list routes
//! (`logs`, `metrics`, `scores`, `feedback`). The pinned `@scarlett/pg`
//! `listSignalDelta` reads the transactional outbox `scarlett_signal_changes`
//! (installed by `factory-observability-signal-changes.sql`), orders rows by
//! `(xact_id, cursor_id)`, and applies the row-tuple cursor plus the
//! snapshot horizon. The outbox carries one marker per signal mutation; the
//! newest marker per `(kind, id)` wins regardless of XID allocation order
//! because XID allocation does not track actual write order (a same-key
//! update can commit with an older XID than a later write). The winner is
//! then gated by `(xact_id, cursor_id) > after` and `xact_id < horizon`; a
//! pending winner above the horizon gates its whole key instead of pairing
//! the current payload with a stale cursor. Rows are joined back to the live
//! events table for the current payload, so deleted/rekeyed markers drop
//! out naturally. Every page-mode filter, owner baseline, tenant scope and
//! timestamp bound is applied through the shared `signal_conditions`
//! fragment so delta reads honor exactly the same containment as page mode.

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;
use url::form_urlencoded;

use super::observability_events::{
    AFTER_DELTA_ONLY, Bind, LIMIT_DELTA_ONLY, apply_binds, get, kind_for, parse_query,
    parse_timestamps, response_key, signal_conditions, validation_body,
};
use super::observability_range;
use super::observability_scope::ObservabilityScope;

const DELTA_DEFAULT_LIMIT: i64 = 10;
const DELTA_MIN_LIMIT: i64 = 1;
const DELTA_MAX_LIMIT: i64 = 100;

const INVALID_DELTA_CURSOR: &str = "Invalid observability delta cursor";

/// Rejected page-mode params when delta polling is active. Mirrors pinned
/// trace delta; collected into one validation body before any DB work.
const DELTA_REJECTIONS: &[(&str, &str)] = &[
    ("page", "`page` is not allowed when `mode=delta`"),
    ("perPage", "`perPage` is not allowed when `mode=delta`"),
    ("field", "`field` is not allowed when `mode=delta`"),
    ("direction", "`direction` is not allowed when `mode=delta`"),
];

#[derive(Debug, PartialEq)]
struct DeltaCursor {
    xact: i64,
    cursor: i64,
}

pub(super) async fn read_delta_scoped(
    pool: &PgPool,
    scope: &ObservabilityScope,
    path: &str,
    query: &str,
) -> Result<(StatusCode, Value), String> {
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    let resource = match segments.as_slice() {
        ["api", "observability", resource] => *resource,
        ["observability", resource] => *resource,
        _ => return Ok((StatusCode::NOT_FOUND, json!({"error": "Not found"}))),
    };
    let kind = kind_for(resource)?;

    let pairs: Vec<(String, String)> = form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();

    let mut issues: Vec<(String, String)> = Vec::new();
    let mut parsed = parse_query(&pairs, &mut issues, kind);
    // The router already confirmed `mode=delta`; drop the page-only
    // after/limit issues parse_query raised and add delta rejections.
    issues.retain(|(field, message)| {
        !((field == "after" && message == AFTER_DELTA_ONLY)
            || (field == "limit" && message == LIMIT_DELTA_ONLY))
    });
    issues.extend(
        DELTA_REJECTIONS
            .iter()
            .filter(|(key, _)| get(&pairs, key).is_some())
            .map(|(key, message)| ((*key).to_owned(), (*message).to_owned())),
    );
    if !issues.is_empty() {
        return Ok((StatusCode::BAD_REQUEST, validation_body(&issues)));
    }

    let limit = match get(&pairs, "limit") {
        None => DELTA_DEFAULT_LIMIT,
        Some(raw) => match raw.parse::<f64>() {
            Ok(number) if number.is_finite() => {
                if number.fract() != 0.0 {
                    return Ok((
                        StatusCode::BAD_REQUEST,
                        field_issue_body("limit", "Invalid input: expected int, received number"),
                    ));
                }
                if number < DELTA_MIN_LIMIT as f64 {
                    return Ok((
                        StatusCode::BAD_REQUEST,
                        field_issue_body("limit", "Too small: expected number to be >=1"),
                    ));
                }
                if number > DELTA_MAX_LIMIT as f64 {
                    return Ok((
                        StatusCode::BAD_REQUEST,
                        field_issue_body("limit", "Too big: expected number to be <=100"),
                    ));
                }
                number as i64
            }
            _ => {
                return Ok((
                    StatusCode::BAD_REQUEST,
                    field_issue_body("limit", "Invalid input: expected number, received NaN"),
                ));
            }
        },
    };

    let after: Option<DeltaCursor> = match get(&pairs, "after") {
        None => None,
        Some(raw) => match parse_cursor(raw) {
            Some(cursor) => Some(cursor),
            None => {
                return Ok((
                    StatusCode::BAD_REQUEST,
                    json!({"error": INVALID_DELTA_CURSOR}),
                ));
            }
        },
    };

    match parse_timestamps(&pairs) {
        Ok((from, to)) => {
            parsed.from = from;
            parsed.to = to;
        }
        Err(response) => return Ok(response),
    }
    match observability_range::parse("timestamp", get(&pairs, "timestamp")) {
        Ok(time_range) => parsed.time_range = time_range,
        Err(issue) => return Ok((StatusCode::BAD_REQUEST, issue)),
    }

    match after {
        None => {
            let horizon = read_horizon(pool).await?;
            Ok(delta_body(kind, &[], limit, false, horizon))
        }
        Some(after) => {
            let (shared, shared_binds, next) = signal_conditions(scope, &parsed, 4, "e.");
            let projection = if kind == "feedback" {
                super::observability_events::feedback_projection("e.payload", "e.timestamp")
            } else {
                "e.payload".to_owned()
            };
            let changes = scope.change_predicate("c.");
            let join = scope.event_change_join("c", "e");
            let sql = format!(
                "WITH horizon AS (SELECT pg_snapshot_xmin(pg_current_snapshot()) AS xid), cand AS (SELECT c.kind, c.id, c.organization_id, c.project_id, c.xact_id, c.cursor_id FROM scarlett_signal_changes c WHERE c.kind = $1 AND {changes} AND c.xact_id < (SELECT xid FROM horizon) AND (c.xact_id, c.cursor_id) > ($2::text::xid8, $3::bigint) AND NOT EXISTS (SELECT 1 FROM scarlett_signal_changes newer WHERE newer.kind = c.kind AND newer.id = c.id AND newer.organization_id = c.organization_id AND newer.project_id = c.project_id AND newer.cursor_id > c.cursor_id)), page AS (SELECT {projection} AS payload, c.xact_id, c.cursor_id FROM cand c JOIN scarlett_observability_events e ON e.kind = c.kind AND e.id = c.id AND {join} WHERE {} ORDER BY c.xact_id ASC, c.cursor_id ASC LIMIT ${}) SELECT COALESCE(jsonb_agg(jsonb_build_object('item', payload, 'xact', xact_id::text, 'cursor', cursor_id::text) ORDER BY xact_id, cursor_id), '[]'::jsonb) AS items, (SELECT xid::text FROM horizon) AS horizon FROM page",
                shared.join(" AND "),
                next,
            );
            let after_xact = after.xact.to_string();
            let mut items_query = sqlx::query_as::<_, (Value, String)>(&sql);
            items_query = items_query.bind(kind).bind(&after_xact).bind(after.cursor);
            apply_binds!(items_query, shared_binds);
            items_query = items_query.bind(limit + 1);

            let mut tx = pool.begin().await.map_err(db_error)?;
            sqlx::query(super::observability_events::SIGNAL_STATEMENT_TIMEOUT)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            let result = items_query.fetch_one(&mut *tx).await;
            let finalized = tx.rollback().await;
            let row = result.map_err(db_error)?;
            finalized.map_err(db_error)?;
            let Value::Array(rows) = row.0 else {
                return Err("invalid signal delta payload".to_owned());
            };
            let count = usize::try_from(limit).map_err(|_| "invalid signal delta limit")?;
            let has_more = rows.len() > count;
            let mut cursor = row.1;
            let mut delivered = Vec::with_capacity(rows.len().min(count));
            for row in rows.into_iter().take(count) {
                let Value::Object(mut row) = row else {
                    return Err("invalid signal delta payload".to_owned());
                };
                let xact = row
                    .get("xact")
                    .and_then(Value::as_str)
                    .ok_or("invalid delta xact")?;
                let id = row
                    .get("cursor")
                    .and_then(Value::as_str)
                    .ok_or("invalid delta cursor id")?;
                cursor = format!("{xact}:{id}");
                delivered.push(row.shift_remove("item").ok_or("missing delta item")?);
            }
            Ok(delta_body(kind, &delivered, limit, has_more, cursor))
        }
    }
}

fn db_error(error: sqlx::Error) -> String {
    format!("observability signal delta read failed: {error}")
}

fn field_issue_body(field: &str, message: &str) -> Value {
    json!({"error": "Invalid query parameters", "issues": [{"field": field, "message": message}]})
}

fn delta_body(
    kind: &str,
    items: &[Value],
    limit: i64,
    has_more: bool,
    cursor: String,
) -> (StatusCode, Value) {
    let key = response_key(kind);
    (
        StatusCode::OK,
        json!({
            key: items,
            "delta": {"limit": limit, "hasMore": has_more},
            "deltaCursor": cursor,
        }),
    )
}

async fn read_horizon(pool: &PgPool) -> Result<String, String> {
    let row =
        sqlx::query_as::<_, (String,)>("SELECT pg_snapshot_xmin(pg_current_snapshot())::text")
            .fetch_one(pool)
            .await
            .map_err(|error| format!("observability signal horizon read failed: {error}"))?;
    let raw = row.0;
    if !raw.is_empty() && raw.chars().all(|ch| ch.is_ascii_digit()) {
        Ok(raw)
    } else {
        Err(format!("invalid signal horizon: {raw}"))
    }
}

fn parse_cursor(raw: &str) -> Option<DeltaCursor> {
    let parse = |part: &str| {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse::<i64>().ok()
    };
    if let Some((xact, cursor)) = raw.split_once(':') {
        return Some(DeltaCursor {
            xact: parse(xact)?,
            cursor: parse(cursor)?,
        });
    }
    Some(DeltaCursor {
        xact: parse(raw)?,
        cursor: 0,
    })
}

#[cfg(test)]
#[path = "observability-signal-delta-tests.rs"]
mod signal_delta_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_rejections_cover_page_mode_params() {
        assert!(
            DELTA_REJECTIONS.iter().all(|(key, _)| ![
                "after",
                "limit",
                "mode",
                "timestamp",
                "from",
                "to"
            ]
            .contains(key))
        );
        assert_eq!(DELTA_MIN_LIMIT, 1);
        assert_eq!(DELTA_MAX_LIMIT, 100);
        assert_eq!(DELTA_DEFAULT_LIMIT, 10);
    }

    #[test]
    fn parse_cursor_accepts_bare_integer_and_two_parts() {
        assert_eq!(
            parse_cursor("123:456"),
            Some(DeltaCursor {
                xact: 123,
                cursor: 456
            })
        );
        assert_eq!(
            parse_cursor("123"),
            Some(DeltaCursor { xact: 123, cursor: 0 })
        );
        assert_eq!(parse_cursor("123:456:789"), None);
        assert_eq!(parse_cursor("abc:1"), None);
        assert_eq!(parse_cursor("123:abc"), None);
        assert_eq!(parse_cursor("-1:0"), None);
        assert_eq!(parse_cursor("1:-1"), None);
    }
}
