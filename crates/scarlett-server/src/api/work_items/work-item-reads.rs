use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use axum::body::Bytes;
use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder, Row, Transaction};

use super::board_cursors::{Board, CLOCK_SKEW_MS, Cache, Card};
use super::card_activity_read;
use super::card_search::CardSearch;
use super::filter_options;
use super::http_snapshot::{self, Snapshot};
use super::intake_registry::{RegistryError, registry_snapshot, review_board_in_use};
use super::factory_js_fault::{JsFault, keys_len};
use super::factory_js_text::is_whitespace;
use super::metrics_storage::{
    MetricsStorageError, require_seeded_work_among_boards, require_stored_work_among_boards,
};
use super::projects::is_uuid;
use super::factory_session_cards;
use super::factory_work_item_wire::{
    CardWireError, checked_card, joined_card_wire, stored_on_review,
};

const MAX_FILTER_VALUES: usize = 100;
const BOARD_ORDER: &str = "b.created_at DESC, b.id DESC";
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2::uuid)";
const ORPHAN_ACTIVITY_CARD: &str = "SELECT b.id::text, b.work_item_id \
    FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL \
    ORDER BY b.created_at DESC, b.id DESC LIMIT 1";
const MISSING_WORK: &str = "SELECT b.id::text, b.work_item_id \
    FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL \
        AND ($3::timestamptz IS NULL OR b.changed_at > $3) \
    ORDER BY CASE WHEN $3 IS NOT NULL THEN b.changed_at END ASC, \
        b.created_at DESC, b.id DESC LIMIT 1";

const CARD_COLUMNS: &str = "SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, b.created_at AS sort_created_at, \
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
    #[error("native_route_unavailable")]
    Unavailable,
    #[error("could not load en-US collation data: {0}")]
    Collation(String),
}

impl From<filter_options::SnapshotError> for WorkItemReadError {
    fn from(error: filter_options::SnapshotError) -> Self {
        match error {
            filter_options::SnapshotError::Js(error) => Self::Js(error),
            filter_options::SnapshotError::Collation(error) => Self::Collation(error),
        }
    }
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
    let filter = card_activity_read::since(since)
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
    let activity_work_done = if matches!(filter, Filter::Activity(_)) {
        let (activity_tx, work_done) = prepare_activity(pool, tx, scope).await?;
        tx = activity_tx;
        work_done
    } else {
        true
    };
    let version: Option<String> = sqlx::query_scalar::<_, Option<String>>(BOARD_VERSION)
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
    if let Some(version) = version.filter(|_| activity_work_done) {
        let previous = cache.fresh(scope);
        let board = match previous {
            Some(board) if board.version == version => board,
            previous => {
                let previous = previous.filter(|previous| !previous.shows_review());
                if let Err(error) = missing_work(&mut tx, scope, previous.as_deref()).await {
                    cache.remove(scope);
                    return Err(error);
                }
                let board = refresh(&mut tx, scope, version, previous.as_deref()).await?;
                cache.insert(scope, Arc::clone(&board));
                board
            }
        };
        let since = since.filter(|_| !board.shows_review());
        let removed = if let Some(since) =
            since.filter(|since| !since.canonical || since.millis != board.cursor)
        {
            removed_since(&mut tx, scope, cutoff(since.millis)?).await?
        } else {
            Vec::new()
        };
        tx.commit().await?;
        drop(refresh_lock);
        return read_cached(&board, filter, since, removed);
    }
    cache.remove(scope);
    missing_work(&mut tx, scope, None).await?;
    let uncached_board_id = if matches!(filter, Filter::Whole) {
        Some(snapshot_id())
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
            http_snapshot::board(&cards, &id, None),
        )));
    }
    if let Filter::Unstarted { query, limit } = &filter
        && bad_sessions
    {
        return Ok(unstarted(&cards, query, *limit)?);
    }
    if let Filter::Sessions(wanted) = filter {
        let picked = factory_session_cards::select(&cards, wanted.as_ref())?;
        return Ok(part(picked, None, false));
    }
    if let Filter::Activity(since) = filter {
        return read_activity(&cards, since, activity_work_done);
    }
    if matches!(filter, Filter::Options) {
        return Ok(WorkItemRead::Snapshot(filter_options::snapshot(
            &cards,
        )?));
    }
    Ok(part(
        &cards,
        limit.map(|_| total),
        matches!(filter, Filter::Ids(_)),
    ))
}

async fn prepare_activity<'pool>(
    pool: &'pool PgPool,
    mut tx: Transaction<'pool, Postgres>,
    (org_id, project_id): (&str, &str),
) -> Result<(Transaction<'pool, Postgres>, bool), WorkItemReadError> {
    let unavailable_registry =
        match require_seeded_work_among_boards(&mut *tx, org_id, project_id).await {
            Ok(()) => None,
            Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
            Err(_) => {
                tx.rollback().await?;
                let registry = registry_snapshot(pool, org_id, project_id).await?;
                tx = begin_read(pool).await?;
                (!registry.prepared).then_some(registry.work.is_some())
            }
        };
    let orphan = sqlx::query_as::<_, (String, String)>(ORPHAN_ACTIVITY_CARD)
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    activity_orphan_error(orphan)?;
    let readiness = require_seeded_work_among_boards(&mut *tx, org_id, project_id).await;
    let work_done = match (readiness, unavailable_registry) {
        (Ok(()), _) => true,
        (Err(MetricsStorageError::Sql(error)), _) => return Err(error.into()),
        (Err(_), Some(false)) => false,
        (Err(_), Some(true)) => {
            require_stored_work_among_boards(&mut *tx, org_id, project_id)
                .await
                .map_err(|error| match error {
                    MetricsStorageError::Sql(error) => error.into(),
                    _ => WorkItemReadError::Unavailable,
                })?;
            true
        }
        (Err(_), None) => return Err(WorkItemReadError::Unavailable),
    };
    Ok((tx, work_done))
}

fn read_activity<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    since: i64,
    work_done: bool,
) -> Result<WorkItemRead, WorkItemReadError> {
    card_activity_read::body(cards, since, work_done)?
        .map(WorkItemRead::Hashed)
        .ok_or(WorkItemReadError::Unavailable)
}

fn part<'a>(
    cards: impl IntoIterator<Item = &'a Value>,
    total: Option<usize>,
    versioned: bool,
) -> WorkItemRead {
    WorkItemRead::Snapshot(Arc::new(http_snapshot::work_items(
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

fn snapshot_id() -> String {
    uuid::Uuid::new_v4().to_string()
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
        let created_at: DateTime<Utc> = row.try_get("sort_created_at")?;
        cards.push(Arc::new(Card::new(
            wire_row(&row, review_in_use)?,
            Some(created_at.timestamp_micros()),
        )?));
    }
    if let Some(previous) = previous {
        cards = previous.merge(cards, &removed);
    }
    Ok(Arc::new(Board::new(
        version,
        cursor,
        snapshot_id(),
        cards,
        previous,
    )))
}

fn wire_row(row: &PgRow, review_in_use: bool) -> Result<Value, WorkItemReadError> {
    let board = row.try_get("board")?;
    let work = row.try_get("work")?;
    let aggregate: Value = row.try_get("sources")?;
    let sources = aggregate.as_array().ok_or(WorkItemReadError::Sources)?;
    let wire = joined_card_wire(&board, &work, sources, review_in_use)?;
    checked_card(&wire)?;
    Ok(wire)
}

fn read_cached(
    board: &Board,
    filter: Filter<'_>,
    since: Option<Since>,
    mut removed: Vec<String>,
) -> Result<WorkItemRead, WorkItemReadError> {
    if let Some(since) = since {
        if since.canonical && since.millis == board.cursor {
            return Ok(WorkItemRead::Delta(http_snapshot::delta(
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
        return Ok(WorkItemRead::Delta(http_snapshot::delta(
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
        Filter::Options => Ok(WorkItemRead::Snapshot(board.filter_options()?)),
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
        Filter::Sessions(wanted) => Ok(part(
            factory_session_cards::select(cards, wanted.as_ref())?,
            None,
            false,
        )),
        Filter::Unstarted { query, limit } => Ok(unstarted(cards, query, limit)?),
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
pub(super) enum BoardPhaseCards {
    Cards(Vec<Value>),
    ProjectNotFound,
}

pub(super) async fn cards_for_board_phases(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<BoardPhaseCards, WorkItemReadError> {
    if !is_uuid(project_id) {
        return Ok(BoardPhaseCards::ProjectNotFound);
    }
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

pub(super) async fn project_cards(
    connection: &mut PgConnection,
    org_id: &str,
    project_id: &str,
) -> Result<Vec<Value>, WorkItemReadError> {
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
    use super::{
        Board, Card, Filter, WorkItemRead, WorkItemReadError, activity_orphan_error, project_cards,
        read_cached,
    };
    use super::super::work_item_create_store::{BoardEntry, Filing, Opened};

    #[tokio::test]
    async fn cached_id_filter_matches_card_ids_and_keeps_versioned_object_shape()
    -> Result<(), Box<dyn std::error::Error>> {
        let card = |id: &str, work_item_id: &str| {
            Card::new(
                serde_json::json!({
                    "id": id,
                    "workItemId": work_item_id,
                    "board": "work",
                    "parentWorkItemId": null,
                    "sessions": {},
                    "externalSource": null,
                    "workItem": {"sources": []},
                    "createdAt": "2026-12-17T00:00:00.000Z"
                }),
                None,
            )
            .map(std::sync::Arc::new)
        };
        let board = Board::new(
            "version".to_owned(),
            10,
            "board".to_owned(),
            vec![card("board-a", "work-a")?, card("board-b", "work-b")?],
            None,
        );
        let read = read_cached(
            &board,
            Filter::Ids(vec!["board-b", "board-a", "board-b", "work-a"]),
            None,
            Vec::new(),
        )?;
        let WorkItemRead::Snapshot(snapshot) = read else {
            return Err("expected a work-item snapshot".into());
        };
        let response = snapshot.respond(&axum::http::HeaderMap::new())?;
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        let body: serde_json::Value = serde_json::from_slice(&bytes)?;
        let cards = body["workItems"]
            .as_array()
            .ok_or("workItems must be an array")?;
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0]["id"], "board-a");
        assert_eq!(cards[1]["id"], "board-b");
        assert!(cards.iter().all(|card| card.get("version").is_some()));
        assert!(body.get("total").is_none());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn malformed_legacy_work_item_ids_report_an_orphan() -> Result<(), Box<dyn std::error::Error>> {
        let Some(lab) = crate::fresh_schema::tests::Lab::open("malformed_work_item_id").await?
        else {
            return Ok(());
        };
        let input = serde_json::json!({"title": "Fixture"})
            .as_object()
            .cloned()
            .ok_or("fixture must be an object")?;
        let Opened::Filing(Filing::New(board_id), filing) = super::super::work_item_create_store::file_work_card(
            &lab.pool,
            "local",
            "lewis",
            "fixture-project",
            BoardEntry {
                key: "work",
                initial: "intake",
            },
            input,
        )
        .await?
        else {
            return Err("card was not filed as a new work item".into());
        };
        filing.commit().await?;
        sqlx::query("UPDATE factory_board_items SET work_item_id = 'legacy-work-item' WHERE id = $1::uuid")
            .bind(&board_id)
            .execute(&lab.pool)
            .await?;
        let mut connection = lab.pool.acquire().await?;
        let result = project_cards(&mut connection, "local", "fixture-project").await;
        assert!(matches!(
            result,
            Err(WorkItemReadError::MissingWorkItem {
                board_id: missing_board,
                work_item_id,
            }) if missing_board == board_id && work_item_id == "legacy-work-item"
        ));
        drop(connection);
        lab.finish().await
    }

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
        let history = serde_json::json!([
            {"by": "local"},
            {"stage": "review", "by": "local"},
            {"stage": "done"},
            "legacy entry"
        ]);
        let review = row("review".into(), history.clone());

        let redundant = super::joined_card_wire(&review, &work, &[], false).expect("redundant");
        assert_eq!(redundant["board"], "work");
        assert_eq!(
            redundant["stages"],
            serde_json::json!(["pr-review", "done"])
        );
        assert_eq!(
            redundant["stageHistory"],
            serde_json::json!([
                {"by": "local"},
                {"stage": "pr-review", "by": "local"},
                {"stage": "done"},
                "legacy entry"
            ])
        );

        let kept = super::joined_card_wire(&review, &work, &[], true).expect("kept");
        assert_eq!(kept["board"], "review");
        assert_eq!(kept["stages"], serde_json::json!(["review", "done"]));
        assert_eq!(kept["stageHistory"], history);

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
