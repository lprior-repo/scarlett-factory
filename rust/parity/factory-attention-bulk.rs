//! Bulk receipt writes for persisted decisions in the disposable Factory front door.

#![forbid(unsafe_code)]

use axum::Extension;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use futures_util::{StreamExt, TryStreamExt, stream};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_attention_cursor::{
    AttentionCursor, AttentionKind, Position, encode_attention_cursor, parse_attention_cursor,
};
use super::factory_attention_receipts::{now_ms, project_exists, storage_ready};
use super::factory_decision_query::MILLIS_PER_DAY;
use super::factory_intake_rules::project_not_found_body;
use super::factory_projects::is_uuid;
use super::{ProjectReads, local_mutation_request, native_json, query_pairs};

const ORG: &str = "local";
const USER: &str = "local";
const SCAN_SIZE: usize = 50;
const SCAN_BUDGET: usize = 4;
const WRITE_SIZE: usize = 25;
const STATUS_KINDS: [(&str, AttentionKind); 2] = [
    ("failed", AttentionKind::AutomationFailed),
    ("proposed", AttentionKind::AutomationProposed),
];

// Qualify the keyset columns: PostgreSQL can also name the CASE projection `updated_at`.
const PAGE: &str = "SELECT d.id::text, CASE WHEN d.status = 'failed' THEN COALESCE(d.failure_occurrence, 0)::bigint ELSE 0 END, \
    CASE WHEN d.status = 'failed' THEN COALESCE(d.completed_at, d.updated_at) ELSE d.updated_at END \
    FROM factory_deferred_decisions AS d WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.status = $3 \
    AND ($4::int IS NULL OR (d.updated_at, d.id) < ((TIMESTAMP 'epoch' + make_interval(days => $4) \
        + $5::int * INTERVAL '1 millisecond') AT TIME ZONE 'UTC', $6::uuid)) \
    ORDER BY d.updated_at DESC, d.id DESC LIMIT $7";

// One statement per vendor write batch. Lock the current decisions before checking status and
// occurrence; the receipt unique key serializes competing inserts. Never replace read_at or
// clear an archive on an existing archived receipt.
const MARK: &str = "WITH current AS (\
    SELECT d.id::text AS source_id, requested.occurrence \
    FROM unnest($6::text[], $7::bigint[]) AS requested(source_id, occurrence) \
    JOIN factory_deferred_decisions d ON d.id = requested.source_id::uuid \
    WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.status = $5 \
        AND ($5 = 'proposed' OR COALESCE(d.failure_occurrence, 0) = requested.occurrence) \
    ORDER BY d.id FOR UPDATE OF d\
    ) INSERT INTO factory_attention_receipts (id, org_id, factory_project_id, user_id, kind, \
        source_id, occurrence, state, read_at, archived_at, created_at, updated_at) \
    SELECT gen_random_uuid(), $1, $2, $3, $4, source_id, occurrence, 'read', $8, NULL, $8, $8 \
    FROM current ON CONFLICT (org_id, factory_project_id, user_id, kind, source_id, occurrence) \
    DO UPDATE SET state = CASE WHEN factory_attention_receipts.state = 'archived' THEN 'archived' ELSE 'read' END, \
        archived_at = CASE WHEN factory_attention_receipts.state = 'archived' \
            THEN COALESCE(factory_attention_receipts.archived_at, EXCLUDED.updated_at) ELSE NULL END, \
        updated_at = EXCLUDED.updated_at";

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST || !local_mutation_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let (Ok(Path(project)), Some(query)) = (path, query_pairs(&request)) else {
        return original::proxy(State(original), request).await;
    };
    let raw_before = query
        .iter()
        .find_map(|(key, value)| (key == "before").then_some(value.as_ref()));
    match mark_all(
        &storage.pool,
        &project,
        raw_before,
        matches!(original, Original::Disabled),
    )
    .await
    {
        Ok(BulkReply::Marked(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(BulkReply::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            project_not_found_body(),
            request.headers(),
        ),
        Ok(BulkReply::InvalidCursor) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_cursor"}),
            request.headers(),
        ),
        // attention.js:177-196 runs ensureReady before marking receipts; missing native
        // receipt storage is an internal storage failure, never a replayable mutation.
        Ok(BulkReply::StorageUnavailable) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"}),
            request.headers(),
        ),
        Err(error) => {
            // A later batch may fail after earlier work committed. Never proxy or retry the request.
            eprintln!("Native attention read-all error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}

enum BulkReply {
    Marked(Value),
    NotFound,
    InvalidCursor,
    StorageUnavailable,
}

async fn mark_all(
    pool: &PgPool,
    project: &str,
    raw_before: Option<&str>,
    native_only: bool,
) -> Result<BulkReply, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(BulkReply::NotFound);
    }
    let mut conn = pool.acquire().await?;
    if !project_exists(&mut conn, ORG, project).await? {
        return Ok(BulkReply::NotFound);
    }
    let Ok(before) = parse_attention_cursor(raw_before) else {
        return Ok(BulkReply::InvalidCursor);
    };
    // In comparison mode only the original owns live parked sessions. A filtered request that
    // excludes that provider can still be handled entirely by the persisted decision path.
    if (!native_only && active(before.as_ref(), AttentionKind::AgentWaiting))
        || !storage_ready(&mut conn, ORG, project).await?
    {
        return Ok(BulkReply::StorageUnavailable);
    }
    drop(conn);
    let now = now_ms()?;
    let next = stream::iter(
        STATUS_KINDS
            .iter()
            .copied()
            .filter(|&(_, kind)| active(before.as_ref(), kind)),
    )
    .then(|(status, kind)| {
        let incoming = before.as_ref().and_then(|cursor| cursor.incoming(kind));
        scan(pool, project, status, kind, now, incoming)
    })
    .try_filter_map(|position| std::future::ready(Ok(position)))
    .try_collect::<Vec<_>>()
    .await?;
    let cursors: Vec<_> = next
        .iter()
        .map(|(kind, position)| (*kind, Some(position)))
        .collect();
    let body = if cursors.is_empty() {
        json!({"ok":true,"hasMore":false})
    } else {
        json!({"ok":true,"hasMore":true,"nextCursor":encode_attention_cursor(&cursors)})
    };
    Ok(BulkReply::Marked(body))
}

fn active(cursor: Option<&AttentionCursor>, kind: AttentionKind) -> bool {
    cursor.is_none_or(|cursor| cursor.contains(kind))
}

type Candidate = (String, i64, DateTime<Utc>);

async fn scan(
    pool: &PgPool,
    project: &str,
    status: &str,
    kind: AttentionKind,
    now: DateTime<Utc>,
    incoming: Option<&Position>,
) -> Result<Option<(AttentionKind, Position)>, sqlx::Error> {
    let last = stream::iter(0..SCAN_BUDGET)
        .map(Ok::<_, sqlx::Error>)
        .try_fold(Some(incoming.cloned()), |cursor, _| async move {
            let Some(cursor) = cursor else {
                return Ok(None);
            };
            let (rows, has_more) = scan_page(pool, project, status, cursor.as_ref()).await?;
            write_batch(pool, project, status, kind, now, &rows).await?;
            if !has_more {
                return Ok(None);
            }
            let last = rows
                .into_iter()
                .next_back()
                .and_then(|(id, _, at)| Position::new(at.timestamp_millis(), id))
                .ok_or_else(|| sqlx::Error::Protocol("invalid attention continuation".into()))?;
            Ok(Some(Some(last)))
        })
        .await?;
    Ok(last.flatten().map(|position| (kind, position)))
}

async fn scan_page(
    pool: &PgPool,
    project: &str,
    status: &str,
    before: Option<&Position>,
) -> Result<(Vec<Candidate>, bool), sqlx::Error> {
    let days = before.map(|position| position.millis().div_euclid(MILLIS_PER_DAY) as i32);
    let millis = before.map(|position| position.millis().rem_euclid(MILLIS_PER_DAY) as i32);
    let mut rows: Vec<Candidate> = sqlx::query_as(PAGE)
        .bind(ORG)
        .bind(project)
        .bind(status)
        .bind(days)
        .bind(millis)
        .bind(before.map(Position::id))
        .bind((SCAN_SIZE + 1) as i64)
        .fetch_all(pool)
        .await?;
    let more = rows.len() > SCAN_SIZE;
    rows.truncate(SCAN_SIZE);
    Ok((rows, more))
}

async fn write_batch(
    pool: &PgPool,
    project: &str,
    status: &str,
    kind: AttentionKind,
    now: DateTime<Utc>,
    rows: &[Candidate],
) -> Result<(), sqlx::Error> {
    stream::iter(rows.chunks(WRITE_SIZE))
        .then(|chunk| async move {
            let (ids, occurrences): (Vec<_>, Vec<_>) = chunk
                .iter()
                .map(|(id, occurrence, _)| (id.as_str(), *occurrence))
                .unzip();
            sqlx::query(MARK)
                .bind(ORG)
                .bind(project)
                .bind(USER)
                .bind(kind.wire())
                .bind(status)
                .bind(ids)
                .bind(occurrences)
                .bind(now)
                .execute(pool)
                .await
                .map(|_| ())
        })
        .try_for_each(|()| std::future::ready(Ok(())))
        .await
}
