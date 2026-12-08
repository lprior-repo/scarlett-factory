//! Native Factory card reads over split storage, including shared versioned snapshots.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use axum::body::Bytes;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder, Row};

use super::factory_board_cursors::{Board, CLOCK_SKEW_MS, Cache, Card};
use super::factory_card_activity_read;
use super::factory_card_search::CardSearch;
use super::factory_filter_options::{self, FilterOptionsError};
use super::factory_http_snapshot::{self, Snapshot};
use super::factory_intake_registry::{RegistryError, registry_snapshot, review_board_in_use};
use super::factory_js_fault::{JsFault, keys_len};
use super::factory_js_text::is_whitespace;
use super::factory_legacy_work_items;
use super::factory_metrics_storage::{
    MetricsStorageError, require_seeded_work, require_stored_work,
};
use super::factory_projects::is_uuid;
use super::factory_session_cards;
use super::factory_work_item_wire::{
    CardWireError, joined_card_wire, stored_on_review, to_wire_work_item,
};

const MAX_FILTER_VALUES: usize = 100;
const BOARD_ORDER: &str = "b.created_at DESC, b.id DESC";
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
/// Split dry-run serves cards from the frozen legacy table instead of the split tables
/// (base.js:906, base.js:1006, cards.js:227-229); native reads only the split tables.
const SPLIT_MODE: &str = "MASTRA_FACTORY_WORK_ITEM_SPLIT";
const ORPHAN_ACTIVITY_CARD: &str = "SELECT b.id::text, b.work_item_id \
    FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL \
    ORDER BY b.created_at DESC, b.id DESC LIMIT 1";
// The original joins the whole project before applying read filters, so the first board row
// without its work row fails the read (`joinCard`, cards.js:57); a delta read joins only the rows
// changed since the cursor (`#listDelta`). Board order picks which row the error names.
const MISSING_WORK: &str = "SELECT b.id::text, b.work_item_id \
    FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL \
        AND ($3::timestamptz IS NULL OR b.changed_at > $3) \
    ORDER BY CASE WHEN $3 IS NOT NULL THEN b.changed_at END ASC, \
        b.created_at DESC, b.id DESC LIMIT 1";

const CARD_COLUMNS: &str = "SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, \
    (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
        FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources";
const CARD_TABLES: &str = " FROM factory_board_items b \
    JOIN factory_work_items w ON w.id::text = b.work_item_id WHERE b.org_id = ";
const SOURCE_FILTER: &str = " AND EXISTS (SELECT 1 FROM factory_work_item_sources s \
    CROSS JOIN LATERAL (SELECT s.source_type || ':' || \
        COALESCE(NULLIF(s.workspace_id, '') || ':', '') AS prefix) scope \
    WHERE s.work_item_id = b.work_item_id \
        AND (s.url = ANY(";
const SOURCE_ID_FILTER: &str = ") OR (CASE WHEN starts_with(s.external_id, scope.prefix) \
        THEN substring(s.external_id FROM char_length(scope.prefix) + 1) \
        ELSE s.external_id END) = ANY(";
const BAD_SESSIONS: &str = "SELECT EXISTS (SELECT 1 FROM factory_board_items \
    WHERE org_id = $1 AND factory_project_id = $2 \
        AND jsonb_typeof(sessions::jsonb) IS DISTINCT FROM 'object')";
const BOARD_VERSION: &str = "SELECT NULLIF(version, '') FROM factory_board_versions \
    WHERE org_id = $1 AND factory_project_id = $2";
const REMOVED_SINCE: &str = "SELECT id::text FROM factory_board_item_tombstones \
    WHERE org_id = $1 AND factory_project_id = $2 AND deleted_at > $3 ORDER BY deleted_at ASC";

pub(super) enum WorkItemRead {
    Snapshot(Arc<Snapshot>),
    Delta(Bytes),
    Hashed(String),
    ProjectNotFound,
    InvalidQuery(&'static str),
    Delegate,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum WorkItemReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Wire(#[from] CardWireError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error("the source aggregate is not an array")]
    Sources,
    #[error("Board item {board_id} has no work item {work_item_id}.")]
    MissingWorkItem {
        board_id: String,
        work_item_id: String,
    },
    #[error("the board cursor is outside the supported time range")]
    CursorTimestamp,
    #[error(transparent)]
    Js(#[from] JsFault),
    #[error("PgFactoryStorage: unknown column 'changed_at' on collection 'work_items'")]
    LegacyChangedAt,
}

enum Filter<'a> {
    Whole,
    Ids(Vec<&'a str>),
    Sources(Vec<&'a str>),
    Sessions(Option<HashSet<&'a str>>),
    Unstarted { query: &'a str, limit: usize },
    Activity(i64),
    Options,
}

#[derive(Clone, Copy)]
struct Since {
    millis: i64,
    canonical: bool,
}

impl Since {
    fn parse(value: &str) -> Option<Self> {
        if value.is_empty() || value.len() > 15 || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        Some(Self {
            millis: value.parse().ok()?,
            canonical: value.len() == 1 || !value.starts_with('0'),
        })
    }
}

fn parse_filter<'a>(query: &'a [(Cow<'_, str>, Cow<'_, str>)]) -> Result<Filter<'a>, &'static str> {
    let mut ids = Vec::new();
    let mut sources = Vec::new();
    let mut sessions = HashSet::new();
    let mut scope = None;
    let mut invalid_session = false;
    let mut started = None;
    let mut search = None;
    let mut limit = None;
    for (key, value) in query {
        let value = value.as_ref();
        match key.as_ref() {
            "workItemId" if ids.len() <= MAX_FILTER_VALUES => ids.push(value),
            "source" if sources.len() <= MAX_FILTER_VALUES => sources.push(value),
            "sessionId" => {
                invalid_session |= !valid_scoped_name(value);
                sessions.insert(value);
            }
            "scope" => {
                scope.get_or_insert(value);
            }
            "started" => {
                started.get_or_insert(value);
            }
            "q" => {
                search.get_or_insert(value);
            }
            "limit" => {
                limit.get_or_insert(value);
            }
            // The oracle ignores unrecognized keys and disregards `since` without a version.
            _ => {}
        }
    }
    if invalid_session {
        return Err("invalid_session_id");
    }
    if scope.is_some_and(|value| value != "sessions") {
        return Err("invalid_scope");
    }
    if started.is_some_and(|value| value != "false") {
        return Err("invalid_started");
    }
    if search.is_some_and(|value| value.chars().take(201).count() > 200) {
        return Err("invalid_search");
    }
    if sources.len() > MAX_FILTER_VALUES || sources.iter().any(|value| !valid_scoped_name(value)) {
        return Err("invalid_source");
    }
    if ids.len() > MAX_FILTER_VALUES || !ids.iter().all(|id| is_uuid(id)) {
        return Err("invalid_work_item_id");
    }
    let session_scope = scope.is_some() || !sessions.is_empty();
    if scope.is_some() && !sessions.is_empty() {
        return Err("invalid_scope");
    }
    if started.is_some() && session_scope {
        return Err("invalid_started");
    }
    if search.is_some() && started.is_none() {
        return Err("invalid_search");
    }
    if !sources.is_empty() && (started.is_some() || session_scope) {
        return Err("invalid_source");
    }
    if !ids.is_empty() && (started.is_some() || !sources.is_empty() || session_scope) {
        return Err("invalid_work_item_id");
    }
    if session_scope {
        return Ok(Filter::Sessions(scope.is_none().then_some(sessions)));
    }
    if started.is_some() {
        return Ok(Filter::Unstarted {
            query: search.unwrap_or_default(),
            limit: unstarted_limit(limit),
        });
    }
    if !sources.is_empty() {
        return Ok(Filter::Sources(sources));
    }
    Ok(if ids.is_empty() {
        Filter::Whole
    } else {
        Filter::Ids(ids)
    })
}

fn valid_scoped_name(value: &str) -> bool {
    !value.is_empty() && value.chars().take(513).count() <= 512
}

fn unstarted_limit(value: Option<&str>) -> usize {
    // The schema uses Number.parseInt(value, 10), clamps any finite value, and defaults on NaN
    // or Infinity. Parse only the decimal prefix, including the optional sign.
    let text = value.unwrap_or_default().trim_start_matches(is_whitespace);
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let width = digits.bytes().take_while(u8::is_ascii_digit).count();
    let prefix = &text[..text.len() - digits.len() + width];
    match prefix.parse::<f64>() {
        Ok(n) if n.is_finite() => n.clamp(1.0, 50.0) as usize,
        _ => 20,
    }
}

pub(super) async fn get(
    pool: &PgPool,
    cache: &Cache,
    org_id: &str,
    project_id: &str,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Result<WorkItemRead, WorkItemReadError> {
    read(pool, cache, org_id, project_id, parse_filter(query), query).await
}

pub(super) async fn get_activity(
    pool: &PgPool,
    cache: &Cache,
    org_id: &str,
    project_id: &str,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Result<WorkItemRead, WorkItemReadError> {
    let since = query
        .iter()
        .find(|(key, _)| key == "since")
        .map(|(_, value)| value.as_ref());
    let filter = factory_card_activity_read::since(since)
        .map(Filter::Activity)
        .ok_or("invalid_activity_since");
    read(pool, cache, org_id, project_id, filter, &[]).await
}

pub(super) async fn get_filter_options(
    pool: &PgPool,
    cache: &Cache,
    org_id: &str,
    project_id: &str,
) -> Result<WorkItemRead, WorkItemReadError> {
    read(pool, cache, org_id, project_id, Ok(Filter::Options), &[]).await
}

pub(super) async fn begin_read(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn read(
    pool: &PgPool,
    cache: &Cache,
    org_id: &str,
    project_id: &str,
    filter: Result<Filter<'_>, &'static str>,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Result<WorkItemRead, WorkItemReadError> {
    if !is_uuid(project_id) {
        return Ok(WorkItemRead::ProjectNotFound);
    }
    // Project lookups are UUID-typed, but the board scope compares the raw text, so an
    // uppercase id matches no boards; the original answers that empty scope with 200.
    let scope = (org_id, project_id);
    let refresh_lock = cache.lock(scope).await;
    let mut tx = begin_read(pool).await?;
    if !scoped_project_exists(&mut tx, org_id, project_id).await? {
        return Ok(WorkItemRead::ProjectNotFound);
    }
    let filter = match filter {
        Ok(filter) => filter,
        Err(error) => return Ok(WorkItemRead::InvalidQuery(error)),
    };
    let since = if matches!(filter, Filter::Whole) {
        query
            .iter()
            .find(|(key, _)| key == "since")
            .and_then(|(_, value)| Since::parse(value))
    } else {
        None
    };
    // Split dry-run serves a whole list from the legacy table (`#listWithOps`, base.js:1381-1385);
    // filtered reads stay with the original, which copies legacy rows for id and source-key
    // lookups (cards.js:146-147).
    let legacy = split_dry_run();
    if legacy && !matches!(filter, Filter::Whole) {
        return Ok(WorkItemRead::Delegate);
    }
    // The original builds the full activity board before applying `since`; an orphan therefore
    // fails even when it predates the cursor and the seeded-board fast path cannot serve it.
    let mut activity_work_done = true;
    if matches!(filter, Filter::Activity(_)) {
        // The original's board load seeds a project whose Work board is not stored yet
        // (boards/project-boards.js describe), before it reads the cards. The seed commits
        // outside this read's snapshot, so the snapshot is reopened after it.
        let cold = match require_seeded_work(&mut *tx, org_id, project_id).await {
            Ok(()) => false,
            Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
            // The board migrations throw on a non-iterable `stages` after the seed step
            // (project-boards.js:326-328). The failed seed is logged and the stored rows still
            // compile, so the cold path below serves the read; a card whose `stages` is not an
            // array fails there on `stages.includes` where the original does
            // (routes/work-item-activity.js:7).
            Err(_) => true,
        };
        // A failed seed is logged and the rows still stored compile (project-boards.js:328-330,
        // `#refresh` continues to `#consistentSnapshot`). The Work board is then the stored row,
        // or absent: a card on an absent board has no completed phase (work-item-activity.js:5-8,
        // `boardFlow(undefined)`).
        let mut seed_failed = false;
        let mut work_stored = true;
        if cold {
            tx.rollback().await?;
            let registry = registry_snapshot(pool, org_id, project_id).await?;
            seed_failed = !registry.prepared;
            work_stored = registry.work.is_some();
            tx = begin_read(pool).await?;
        }
        let orphan = sqlx::query_as::<_, (String, String)>(ORPHAN_ACTIVITY_CARD)
            .bind(org_id)
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await?;
        activity_orphan_error(orphan)?;
        match require_seeded_work(&mut *tx, org_id, project_id).await {
            Ok(()) => {}
            Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
            // The board migrations iterate every card's `stages` (project-boards.js:82). A
            // non-iterable one throws inside their transaction, which rolls back and leaves the
            // marker unset, so the stored Work board answers (project-boards.js:318-322).
            Err(_) => {
                if !seed_failed {
                    return Ok(WorkItemRead::Delegate);
                }
                if !work_stored {
                    activity_work_done = false;
                } else {
                    match require_stored_work(&mut *tx, org_id, project_id).await {
                        Ok(()) => {}
                        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
                        Err(_) => return Ok(WorkItemRead::Delegate),
                    }
                }
            }
        }
    }
    let version: Option<String> = sqlx::query_scalar::<_, Option<String>>(BOARD_VERSION)
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
    if let Some(version) =
        version.filter(|_| activity_work_done || !matches!(filter, Filter::Activity(_)))
    {
        let previous = cache.fresh(scope);
        let board = match previous {
            Some(board) if board.version == version => board,
            previous => {
                // Review cards move without a write, so a board showing one is read whole
                // (`#listCached`, base.js:1502).
                let previous = previous.filter(|previous| !previous.shows_review());
                if legacy {
                    // The legacy table has no `changed_at`: a refresh within the TTL is a delta
                    // that throws before it touches the cache (base.js:1398-1412, 1501).
                    if previous.is_some() {
                        return Err(WorkItemReadError::LegacyChangedAt);
                    }
                    let board = legacy_refresh(&mut tx, scope, version).await?;
                    cache.insert(scope, Arc::clone(&board));
                    board
                } else {
                    if let Err(error) = missing_work(&mut tx, scope, previous.as_deref()).await {
                        cache.remove(scope);
                        return Err(error);
                    }
                    let board = refresh(&mut tx, scope, version, previous.as_deref()).await?;
                    cache.insert(scope, Arc::clone(&board));
                    board
                }
            }
        };
        // A board showing Review cards answers only with the whole list: they move without a
        // write (base.js:1445).
        let since = since.filter(|_| !board.shows_review());
        let removed = if let Some(since) =
            since.filter(|since| !since.canonical || since.millis != board.cursor)
        {
            removed_since(&mut tx, scope, cutoff(since.millis)?).await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        // The rows and cursor are now fixed; serialization doesn't need a database connection
        // or to block another request for this board.
        drop(refresh_lock);
        return Ok(read_cached(&board, filter, since, removed)?);
    }
    cache.remove(scope);
    if legacy {
        // Without a board version the original reads the legacy table whole and caches nothing
        // (`#listCached`, base.js:1486-1491); the response carries no cursor.
        let cards = project_cards(&mut tx, scope.0, scope.1).await?;
        let id = snapshot_id(&mut tx).await?;
        tx.commit().await?;
        drop(refresh_lock);
        return Ok(WorkItemRead::Snapshot(Arc::new(
            factory_http_snapshot::board(&cards, &id, None),
        )));
    }
    missing_work(&mut tx, scope, None).await?;
    let uncached_board_id = if matches!(filter, Filter::Whole) {
        Some(snapshot_id(&mut tx).await?)
    } else {
        None
    };
    let bad_sessions: bool = match &filter {
        Filter::Unstarted { .. } => {
            sqlx::query_scalar(BAD_SESSIONS)
                .bind(org_id)
                .bind(project_id)
                .fetch_one(&mut *tx)
                .await?
        }
        _ => false,
    };
    let (limit, search) = match &filter {
        // A non-object `sessions` anywhere makes the unstarted read whole: the original throws or
        // counts per card (see factory-js-fault), which the SQL predicate cannot express.
        Filter::Unstarted { query, limit } if !bad_sessions => {
            let search = (!query.chars().all(is_whitespace)).then(|| CardSearch::new(query));
            (Some(*limit), search)
        }
        _ => (None, None),
    };
    let counted = limit.filter(|_| search.is_none());
    let mut sql = board_query(scope, counted.is_some());
    match &filter {
        Filter::Ids(ids) => {
            sql.push(" AND b.id::text = ANY(").push_bind(ids).push(")");
        }
        Filter::Sources(sources) => {
            sql.push(SOURCE_FILTER)
                .push_bind(sources)
                .push(SOURCE_ID_FILTER)
                .push_bind(sources)
                .push(")))");
        }
        Filter::Unstarted { .. } if !bad_sessions => {
            sql.push(" AND b.sessions::jsonb = '{}'::jsonb");
        }
        Filter::Whole
        | Filter::Sessions(_)
        | Filter::Activity(_)
        | Filter::Options
        | Filter::Unstarted { .. } => {}
    }
    sql.push(" ORDER BY ");
    if limit.is_some() {
        // The oracle sorts by JS milliseconds, stably preserving board order for ties.
        sql.push("date_trunc('milliseconds', b.updated_at) DESC, ");
    }
    sql.push(BOARD_ORDER);
    if let Some(limit) = counted {
        sql.push(" LIMIT ").push_bind(limit as i64);
    }
    let rows = sql.build().fetch_all(&mut *tx).await?;
    let review_in_use = review_in_use(&mut tx, scope, &rows).await?;
    tx.commit().await?;
    drop(refresh_lock);

    let mut total = 0;
    if counted.is_some()
        && let Some(row) = rows.first()
    {
        let count: i64 = row.try_get("total")?;
        total = count as usize;
    }
    let mut cards = Vec::with_capacity(limit.map_or(rows.len(), |limit| rows.len().min(limit)));
    for row in rows {
        let card = wire_row(&row, review_in_use)?;
        if let Some(search) = &search {
            if !search.matches(&card) {
                continue;
            }
            total += 1;
        }
        if limit.is_none_or(|limit| cards.len() < limit) {
            cards.push(card);
        }
    }
    if let Some(id) = uncached_board_id {
        return Ok(WorkItemRead::Snapshot(Arc::new(
            factory_http_snapshot::board(&cards, &id, None),
        )));
    }
    if let Filter::Unstarted { query, limit } = &filter
        && bad_sessions
    {
        return Ok(unstarted(&cards, query, *limit)?);
    }
    if let Filter::Sessions(wanted) = filter {
        return Ok(
            match factory_session_cards::select(&cards, wanted.as_ref())? {
                Some(cards) => part(cards, None, false),
                None => WorkItemRead::Delegate,
            },
        );
    }
    if let Filter::Activity(since) = filter {
        return Ok(read_activity(&cards, since, activity_work_done)?);
    }
    if matches!(filter, Filter::Options) {
        return match factory_filter_options::snapshot(&cards) {
            Ok(snapshot) => Ok(WorkItemRead::Snapshot(snapshot)),
            Err(FilterOptionsError::Js(fault)) => Err(fault.into()),
            Err(_) => Ok(WorkItemRead::Delegate),
        };
    }
    Ok(part(
        &cards,
        limit.map(|_| total),
        matches!(filter, Filter::Ids(_)),
    ))
}

fn read_activity<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    since: i64,
    work_done: bool,
) -> Result<WorkItemRead, JsFault> {
    Ok(factory_card_activity_read::body(cards, since, work_done)?
        .map_or(WorkItemRead::Delegate, WorkItemRead::Hashed))
}

fn part<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    total: Option<usize>,
    versioned: bool,
) -> WorkItemRead {
    WorkItemRead::Snapshot(Arc::new(factory_http_snapshot::work_items(
        cards, total, versioned,
    )))
}

fn board_query<'a>(scope: (&'a str, &'a str), counted: bool) -> QueryBuilder<'a, Postgres> {
    let mut sql = QueryBuilder::new(CARD_COLUMNS);
    if counted {
        sql.push(", count(*) OVER () AS total");
    }
    sql.push(CARD_TABLES)
        .push_bind(scope.0)
        .push(" AND b.factory_project_id = ")
        .push_bind(scope.1);
    sql
}

pub(super) fn split_dry_run() -> bool {
    std::env::var(SPLIT_MODE).as_deref() == Ok("dry-run")
}

async fn missing_work(
    tx: &mut PgConnection,
    (org_id, project_id): (&str, &str),
    previous: Option<&Board>,
) -> Result<(), WorkItemReadError> {
    let card = sqlx::query_as::<_, (String, String)>(MISSING_WORK)
        .bind(org_id)
        .bind(project_id)
        .bind(
            previous
                .map(|previous| cutoff(previous.cursor))
                .transpose()?,
        )
        .fetch_optional(tx)
        .await?;
    activity_orphan_error(card)
}

/// Whether the project keeps the rows stored on Review there, asked only when the joined rows
/// include one (`#projectsUsingReview`, cards.js:125-141).
async fn review_in_use(
    tx: &mut PgConnection,
    (org_id, project_id): (&str, &str),
    rows: &[PgRow],
) -> Result<bool, WorkItemReadError> {
    for row in rows {
        if stored_on_review(&row.try_get::<Value, _>("board")?) {
            return Ok(review_board_in_use(tx, org_id, project_id).await?);
        }
    }
    Ok(false)
}

fn activity_orphan_error(orphan: Option<(String, String)>) -> Result<(), WorkItemReadError> {
    orphan.map_or(Ok(()), |(board_id, work_item_id)| {
        Err(WorkItemReadError::MissingWorkItem {
            board_id,
            work_item_id,
        })
    })
}

async fn snapshot_id(tx: &mut PgConnection) -> Result<String, sqlx::Error> {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(tx)
        .await
}

fn cutoff(cursor: i64) -> Result<DateTime<Utc>, WorkItemReadError> {
    DateTime::from_timestamp_millis(cursor - CLOCK_SKEW_MS)
        .ok_or(WorkItemReadError::CursorTimestamp)
}

async fn removed_since(
    tx: &mut PgConnection,
    (org_id, project_id): (&str, &str),
    cutoff: DateTime<Utc>,
) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(REMOVED_SINCE)
        .bind(org_id)
        .bind(project_id)
        .bind(cutoff)
        .fetch_all(tx)
        .await
}

async fn refresh(
    tx: &mut PgConnection,
    scope: (&str, &str),
    version: String,
    previous: Option<&Board>,
) -> Result<Arc<Board>, WorkItemReadError> {
    let cursor = Utc::now().timestamp_millis();
    let mut sql = board_query(scope, false);
    let mut removed = Vec::new();
    if let Some(previous) = previous {
        let cutoff = cutoff(previous.cursor)?;
        sql.push(" AND b.changed_at > ").push_bind(cutoff);
        removed = removed_since(tx, scope, cutoff).await?;
    } else {
        sql.push(" ORDER BY ").push(BOARD_ORDER);
    }
    let rows = sql.build().fetch_all(&mut *tx).await?;
    let review_in_use = review_in_use(tx, scope, &rows).await?;
    let mut cards = Vec::with_capacity(rows.len());
    for row in rows {
        cards.push(Arc::new(Card::new(wire_row(&row, review_in_use)?)?));
    }
    if let Some(previous) = previous {
        cards = previous.merge(cards, &removed);
    }
    Ok(Arc::new(Board::new(
        version,
        cursor,
        snapshot_id(tx).await?,
        cards,
        previous,
    )))
}

/// The legacy table's whole list as a board (`#listWithOps`, base.js:1381-1386). Never a delta:
/// the original's delta orders and filters by `changed_at`, a column the legacy table lacks.
async fn legacy_refresh(
    tx: &mut PgConnection,
    (org_id, project_id): (&str, &str),
    version: String,
) -> Result<Arc<Board>, WorkItemReadError> {
    let cursor = Utc::now().timestamp_millis();
    let cards = project_cards(tx, org_id, project_id)
        .await?
        .into_iter()
        .map(|wire| Card::new(wire).map(Arc::new))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Arc::new(Board::new(
        version,
        cursor,
        snapshot_id(tx).await?,
        cards,
        None,
    )))
}

/// One joined card (`#join`, cards.js:183-200). Sources join by work item alone, whatever their
/// own scope.
fn wire_row(row: &PgRow, review_in_use: bool) -> Result<Value, WorkItemReadError> {
    let board = row.try_get("board")?;
    let work = row.try_get("work")?;
    let aggregate: Value = row.try_get("sources")?;
    let sources = aggregate.as_array().ok_or(WorkItemReadError::Sources)?;
    Ok(joined_card_wire(&board, &work, sources, review_in_use)?)
}

fn read_cached(
    board: &Board,
    filter: Filter<'_>,
    since: Option<Since>,
    mut removed: Vec<String>,
) -> Result<WorkItemRead, JsFault> {
    if let Some(since) = since {
        if since.canonical && since.millis == board.cursor {
            return Ok(WorkItemRead::Delta(factory_http_snapshot::delta(
                [],
                &[],
                board.check(),
                board.cursor,
            )));
        }
        if !removed.is_empty() {
            let live: HashSet<_> = board.cards.iter().map(|card| card.id()).collect();
            removed.retain(|id| !live.contains(id.as_str()));
        }
        let changed = board
            .cards
            .iter()
            .filter(|card| {
                card.changed_at
                    .is_some_and(|stamp| stamp > since.millis - CLOCK_SKEW_MS)
            })
            .map(|card| &card.wire);
        return Ok(WorkItemRead::Delta(factory_http_snapshot::delta(
            changed,
            &removed,
            board.check(),
            board.cursor,
        )));
    }
    let cards = board.cards.iter().map(|card| &card.wire);
    match filter {
        Filter::Whole => Ok(WorkItemRead::Snapshot(board.full())),
        Filter::Activity(since) => read_activity(cards, since, true),
        Filter::Options => Ok(board
            .filter_options()?
            .map_or(WorkItemRead::Delegate, WorkItemRead::Snapshot)),
        Filter::Ids(ids) => Ok(part(
            board
                .cards
                .iter()
                .filter(|card| ids.contains(&card.id()))
                .map(|card| &card.wire),
            None,
            true,
        )),
        Filter::Sources(sources) => Ok(part(
            cards.filter(|card| from_sources(card, &sources)),
            None,
            false,
        )),
        Filter::Sessions(wanted) => Ok(
            match factory_session_cards::select(cards, wanted.as_ref())? {
                Some(cards) => part(cards, None, false),
                None => WorkItemRead::Delegate,
            },
        ),
        Filter::Unstarted { query, limit } => unstarted(cards, query, limit),
    }
}

fn unstarted<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    query: &str,
    limit: usize,
) -> Result<WorkItemRead, JsFault> {
    let search = (!query.chars().all(is_whitespace)).then(|| CardSearch::new(query));
    let mut found = Vec::new();
    for card in cards {
        if keys_len(card.get("sessions"))? == 0
            && search.as_ref().is_none_or(|search| search.matches(card))
        {
            found.push(card);
        }
    }
    let total = found.len();
    // Four-digit UTC ISO timestamps sort by their JS millisecond value.
    found.sort_by(|a, b| b["updatedAt"].as_str().cmp(&a["updatedAt"].as_str()));
    found.truncate(limit);
    Ok(part(found, Some(total), false))
}

fn from_sources(card: &Value, wanted: &[&str]) -> bool {
    let keys = [
        card.pointer("/externalSource/externalId")
            .and_then(Value::as_str),
        card.pointer("/externalSource/url").and_then(Value::as_str),
        card.pointer("/workItem/url").and_then(Value::as_str),
    ];
    keys.into_iter().flatten().any(|key| wanted.contains(&key))
        || card
            .pointer("/workItem/sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|source| {
                let id = source["externalId"].as_str();
                let unprefixed = id.map(|id| {
                    let after_type = source["sourceType"]
                        .as_str()
                        .and_then(|kind| id.strip_prefix(kind))
                        .and_then(|rest| rest.strip_prefix(':'));
                    after_type
                        .and_then(|rest| {
                            match source["workspaceId"]
                                .as_str()
                                .filter(|workspace| !workspace.is_empty())
                            {
                                Some(workspace) => rest
                                    .strip_prefix(workspace)
                                    .and_then(|rest| rest.strip_prefix(':')),
                                None => Some(rest),
                            }
                        })
                        .unwrap_or(id)
                });
                unprefixed
                    .into_iter()
                    .chain(source["url"].as_str())
                    .any(|key| wanted.contains(&key))
            })
}
/// Result of assembling the scoped board cards for the board-phases collection.
pub(super) enum BoardPhaseCards {
    Cards(Vec<Value>),
    ProjectNotFound,
}

/// Assemble the scoped project card wires used for phase placement and cross-board relations.
/// The phase envelope selects its board from this full, stable list.
pub(super) async fn cards_for_board_phases(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<BoardPhaseCards, WorkItemReadError> {
    if !is_uuid(project_id) {
        return Ok(BoardPhaseCards::ProjectNotFound);
    }
    // Board rows compare the raw text, so an uppercase id matches no cards; the original answers
    // that empty scope with 200 (see `read`).
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !scoped_project_exists(&mut tx, org_id, project_id).await? {
        return Ok(BoardPhaseCards::ProjectNotFound);
    }
    let cards = project_cards(&mut tx, org_id, project_id).await?;
    tx.commit().await?;
    Ok(BoardPhaseCards::Cards(cards))
}

pub(super) async fn scoped_project_exists(
    connection: &mut PgConnection,
    org_id: &str,
    project_id: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(PROJECT_EXISTS)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(connection)
        .await
}

/// Read a project's complete card list (`#listWithOps`, base.js:1381-1385) in the caller's
/// transaction. Split dry-run serves the legacy table (base.js:906, 1006).
pub(super) async fn project_cards(
    connection: &mut PgConnection,
    org_id: &str,
    project_id: &str,
) -> Result<Vec<Value>, WorkItemReadError> {
    if split_dry_run() {
        let cards = factory_legacy_work_items::list(&mut *connection, org_id, project_id).await?;
        return Ok(cards.into_iter().map(to_wire_work_item).collect());
    }
    let scope = (org_id, project_id);
    missing_work(connection, scope, None).await?;
    let rows = board_query(scope, false)
        .push(" ORDER BY ")
        .push(BOARD_ORDER)
        .build()
        .fetch_all(&mut *connection)
        .await?;
    let review_in_use = review_in_use(connection, scope, &rows).await?;
    rows.iter()
        .map(|row| wire_row(row, review_in_use))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{WorkItemReadError, activity_orphan_error};

    #[test]
    fn activity_orphan_keeps_original_missing_work_item_error() {
        let result = activity_orphan_error(Some((
            "72000000-0000-4000-8000-000000000123".to_owned(),
            "72000000-0000-4000-8000-000000000321".to_owned(),
        )));
        assert!(matches!(
            result,
            Err(WorkItemReadError::MissingWorkItem {
                board_id,
                work_item_id,
            }) if board_id == "72000000-0000-4000-8000-000000000123"
                && work_item_id == "72000000-0000-4000-8000-000000000321"
        ));
    }
    #[test]
    fn split_card_wire_preserves_existing_work_rows_outside_board_scope() {
        let board = serde_json::json!({
            "id": "board-id",
            "org_id": "local",
            "factory_project_id": "board-project",
            "parent_board_item_id": null,
            "board": "work",
            "metadata": null,
            "stages": [],
            "stage_history": [],
            "sessions": {},
            "triage_type": null,
            "autonomy_armed_at": null,
            "accepted_at": null,
            "revision": 1,
            "created_by": "test",
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z",
            "changed_at": "2026-01-01T00:00:00Z"
        });
        let work = serde_json::json!({
            "id": "work-id",
            "org_id": "other",
            "factory_project_id": "foreign-project",
            "title": "cross-scope work item",
            "description": null,
            "parent_work_item_id": null,
            "revision": 1,
            "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z"
        });

        let wire = super::joined_card_wire(&board, &work, &[], false)
            .expect("a present split work row can be serialized across scopes");

        assert_eq!(wire["workItem"]["orgId"], "other");
        assert_eq!(wire["workItem"]["factoryProjectId"], "foreign-project");
        assert_eq!(wire["id"], "board-id");
        assert_eq!(wire["factoryProjectId"], "board-project");
    }

    #[test]
    fn review_rows_read_as_work_unless_the_project_keeps_review() {
        let row = |board: serde_json::Value, history: serde_json::Value| {
            serde_json::json!({
                "id": "board-id", "org_id": "local", "factory_project_id": "project",
                "parent_board_item_id": null, "board": board, "metadata": null,
                "stages": ["review", "done"], "stage_history": history, "sessions": {},
                "triage_type": null, "autonomy_armed_at": null, "accepted_at": null,
                "revision": 1, "created_by": "test", "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-01-01T00:00:00Z", "changed_at": null
            })
        };
        let work = serde_json::json!({
            "id": "work-id", "org_id": "local", "factory_project_id": "project",
            "title": "Review card", "description": null, "parent_work_item_id": null,
            "revision": 1, "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z"
        });
        let history = serde_json::json!([{"stage": "review", "by": "local"}, {"stage": "done"}]);
        let review = row("review".into(), history.clone());

        let redundant = super::joined_card_wire(&review, &work, &[], false).expect("redundant");
        assert_eq!(redundant["board"], "work");
        assert_eq!(
            redundant["stages"],
            serde_json::json!(["pr-review", "done"])
        );
        assert_eq!(
            redundant["stageHistory"],
            serde_json::json!([{"stage": "pr-review", "by": "local"}, {"stage": "done"}])
        );

        let kept = super::joined_card_wire(&review, &work, &[], true).expect("kept");
        assert_eq!(kept["board"], "review");
        assert_eq!(kept["stages"], serde_json::json!(["review", "done"]));
        assert_eq!(kept["stageHistory"], history);

        // A board-less pull request sat on Review, but only rows stored on it stay there.
        let source = serde_json::json!({
            "id": "source-id", "org_id": "local", "factory_project_id": "project",
            "work_item_id": "work-id", "provider": "github", "integration_id": "github",
            "source_type": "pull-request", "workspace_id": null, "external_id": "pr-1",
            "source_key": null, "key": null, "url": null, "state": null, "labels": [],
            "author": null, "role": "origin", "metadata": null, "synced_at": null, "revision": 1,
            "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
        });
        let boardless = row(serde_json::Value::Null, serde_json::Value::Null);
        let aliased = super::joined_card_wire(&boardless, &work, &[source], true).expect("aliased");
        assert_eq!(aliased["board"], "work");
        assert_eq!(aliased["stages"], serde_json::json!(["pr-review", "done"]));
        assert_eq!(aliased["stageHistory"], serde_json::json!([]));
    }
}
