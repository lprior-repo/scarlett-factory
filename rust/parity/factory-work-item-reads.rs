//! Native Factory card reads. Versioned whole-board cursors still belong to Factory.

use std::borrow::Cow;
use std::collections::HashSet;

use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder, Row};

use super::factory_card_search::CardSearch;
use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;
use super::factory_session_cards;
use super::factory_work_item_wire::{CardWireError, card_wire};

const MAX_FILTER_VALUES: usize = 100;
const BOARD_ORDER: &str = "b.created_at DESC, b.id DESC";
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const LEGACY_TABLE_EXISTS: &str = "SELECT to_regclass('work_items') IS NOT NULL";

// The oracle assembles all cards before selecting IDs; an unmatched work row anywhere in
// this project makes that assembly fail. Review cards also need the legacy board projection.
const NEEDS_ORACLE: &str = "SELECT EXISTS (\
    SELECT 1 FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND (w.id IS NULL OR b.board = 'review'))";

const CARD_COLUMNS: &str = "SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, \
    (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
        FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources";
const CARD_TABLES: &str = " FROM factory_board_items b \
    JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id WHERE b.org_id = ";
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
// Without a stored version Factory does not cache this list and issues no cursor.
const UNCACHED_BOARD_ID: &str = "SELECT gen_random_uuid()::text WHERE NOT EXISTS (\
    SELECT 1 FROM factory_board_versions WHERE org_id = $1 AND factory_project_id = $2 \
        AND version <> '')";

#[derive(Debug)]
pub(super) enum WorkItemRead {
    UncachedBoard {
        cards: Vec<Value>,
        id: String,
    },
    Part {
        cards: Vec<Value>,
        total: Option<usize>,
    },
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
    #[error("the source aggregate is not an array")]
    Sources,
}

enum Filter<'a> {
    Whole,
    Ids(Vec<&'a str>),
    Sources(Vec<&'a str>),
    Sessions(Option<HashSet<&'a str>>),
    Unstarted { query: &'a str, limit: usize },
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
    org_id: &str,
    project_id: &str,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Result<WorkItemRead, WorkItemReadError> {
    let filter = parse_filter(query);
    if !is_uuid(project_id) {
        return Ok(WorkItemRead::ProjectNotFound);
    }
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        // Project lookups are UUID-typed, but the card scope is the raw text.
        return Ok(WorkItemRead::Delegate);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(PROJECT_EXISTS)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Ok(WorkItemRead::ProjectNotFound);
    }
    let filter = match filter {
        Ok(filter) => filter,
        Err(error) => return Ok(WorkItemRead::InvalidQuery(error)),
    };
    let legacy: bool = sqlx::query_scalar(LEGACY_TABLE_EXISTS)
        .fetch_one(&mut *tx)
        .await?;
    if legacy {
        return Ok(WorkItemRead::Delegate);
    }
    let needs_oracle: bool = sqlx::query_scalar(NEEDS_ORACLE)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if needs_oracle {
        return Ok(WorkItemRead::Delegate);
    }
    let uncached_board_id = if matches!(filter, Filter::Whole) {
        let id = sqlx::query_scalar::<_, String>(UNCACHED_BOARD_ID)
            .bind(org_id)
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await?;
        match id {
            Some(id) => Some(id),
            None => return Ok(WorkItemRead::Delegate),
        }
    } else {
        None
    };
    let (limit, search) = match &filter {
        Filter::Unstarted { query, limit } => {
            let bad_sessions: bool = sqlx::query_scalar(BAD_SESSIONS)
                .bind(org_id)
                .bind(project_id)
                .fetch_one(&mut *tx)
                .await?;
            if bad_sessions {
                return Ok(WorkItemRead::Delegate);
            }
            let search = (!query.chars().all(is_whitespace)).then(|| CardSearch::new(query));
            (Some(*limit), search)
        }
        _ => (None, None),
    };
    let counted = limit.filter(|_| search.is_none());
    let versioned = matches!(filter, Filter::Ids(_));
    let mut sql = QueryBuilder::<Postgres>::new(CARD_COLUMNS);
    if counted.is_some() {
        sql.push(", count(*) OVER () AS total");
    }
    sql.push(CARD_TABLES)
        .push_bind(org_id)
        .push(" AND b.factory_project_id = ")
        .push_bind(project_id);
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
        Filter::Whole | Filter::Sessions(_) => {}
        Filter::Unstarted { .. } => {
            sql.push(" AND b.sessions::jsonb = '{}'::jsonb");
        }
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
    tx.commit().await?;

    let mut total = 0;
    if counted.is_some()
        && let Some(row) = rows.first()
    {
        let count: i64 = row.try_get("total")?;
        total = count as usize;
    }
    let mut cards = Vec::with_capacity(limit.map_or(rows.len(), |limit| rows.len().min(limit)));
    for row in rows {
        let board = row.try_get("board")?;
        let work = row.try_get("work")?;
        let aggregate: Value = row.try_get("sources")?;
        let sources = aggregate.as_array().ok_or(WorkItemReadError::Sources)?;
        if sources.iter().any(|source| {
            source.get("org_id").and_then(Value::as_str) != Some(org_id)
                || source.get("factory_project_id").and_then(Value::as_str) != Some(project_id)
        }) {
            return Ok(WorkItemRead::Delegate);
        }
        let card = card_wire(&board, &work, sources, versioned)?;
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
        return Ok(WorkItemRead::UncachedBoard { cards, id });
    }
    if let Filter::Sessions(wanted) = filter {
        let Some(selected) = factory_session_cards::select(cards, wanted.as_ref()) else {
            return Ok(WorkItemRead::Delegate);
        };
        cards = selected;
    }
    Ok(WorkItemRead::Part {
        cards,
        total: limit.map(|_| total),
    })
}
