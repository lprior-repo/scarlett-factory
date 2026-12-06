//! Shared card facts for intake order comparison and reroute preview.
//! Call only after the caller's migration/readiness gate.
//!
//! Oracle trace: `listShared` -> `#listCached` -> `#listWithOps` reads rows in
//! `(org_id, factory_project_id)` ordered `created_at DESC, id DESC`; it has no status,
//! board, source, or group filter. Order comparison takes the first 200 cards; preview
//! streams every untouched card in that order. Pending legacy rows merge unless split or tombstoned.

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};
use thiserror::Error;

use super::factory_intake_order_compare::ArrivalBoard;
use super::factory_work_item_wire::{CardWireError, card_wire, owns_provider_key};

const INCOMPLETE_SCOPE_SQL: &str = "SELECT EXISTS (\
    SELECT 1 FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND w.id IS NULL)";
const INCOMPLETE_SCOPE_WITH_LEGACY_SQL: &str = "SELECT EXISTS (\
    SELECT 1 FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    LEFT JOIN work_items legacy ON legacy.id = b.id \
        AND legacy.org_id = b.org_id AND legacy.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND w.id IS NULL AND legacy.id IS NULL)";
macro_rules! shared_cards_sql {
    ($filter:literal, $limit:literal) => {
        concat!(
            "SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, b.created_at, b.id::text AS id, \
             FALSE AS legacy, \
             (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
              FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources \
             FROM factory_board_items b \
             JOIN factory_work_items w ON w.id::text = b.work_item_id \
                 AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
             WHERE b.org_id = $1 AND b.factory_project_id = $2 ",
            $filter,
            " ORDER BY b.created_at DESC, b.id DESC ",
            $limit
        )
    };
}

const SAMPLE_SQL: &str = shared_cards_sql!("", "LIMIT 200");
pub(super) const CARD_SQL: &str = shared_cards_sql!("AND b.id = $3::uuid", "LIMIT 1");
const UNTOUCHED_SQL: &str = shared_cards_sql!(
    "AND jsonb_array_length(b.stages) = 1 AND b.sessions = '{}'::jsonb",
    ""
);
pub(super) const SOURCED_SQL: &str = shared_cards_sql!(
    "AND EXISTS (SELECT 1 FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id)",
    ""
);
const SAMPLE_WITH_LEGACY_SQL: &str = "SELECT * FROM (\
    SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, b.created_at, b.id::text AS id, \
        FALSE AS legacy, \
        (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
         FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources \
    FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
    UNION ALL \
    SELECT to_jsonb(w), '{}'::jsonb, w.created_at, w.id::text, TRUE, '[]'::jsonb \
    FROM work_items w WHERE w.org_id = $1 AND w.factory_project_id = $2 \
        AND NOT EXISTS (SELECT FROM factory_board_item_tombstones t WHERE t.id = w.id) \
        AND NOT EXISTS (SELECT FROM factory_board_items b \
            JOIN factory_work_items native_work ON native_work.id::text = b.work_item_id \
                AND native_work.org_id = b.org_id AND native_work.factory_project_id = b.factory_project_id \
            WHERE b.id = w.id AND b.org_id = w.org_id AND b.factory_project_id = w.factory_project_id) \
) AS cards ORDER BY created_at DESC, id DESC LIMIT 200";
pub(super) const UNTOUCHED_WITH_LEGACY_SQL: &str = "SELECT * FROM (\
    SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, b.created_at, b.id::text AS id, \
        FALSE AS legacy, \
        (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
         FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources \
    FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND jsonb_array_length(b.stages) = 1 AND b.sessions = '{}'::jsonb \
    UNION ALL \
    SELECT to_jsonb(w), '{}'::jsonb, w.created_at, w.id::text, TRUE, '[]'::jsonb \
    FROM work_items w WHERE w.org_id = $1 AND w.factory_project_id = $2 \
        AND jsonb_array_length(w.stages) = 1 AND w.sessions = '{}'::jsonb \
        AND NOT EXISTS (SELECT FROM factory_board_item_tombstones t WHERE t.id = w.id) \
        AND NOT EXISTS (SELECT FROM factory_board_items b \
            JOIN factory_work_items native_work ON native_work.id::text = b.work_item_id \
                AND native_work.org_id = b.org_id AND native_work.factory_project_id = b.factory_project_id \
            WHERE b.id = w.id AND b.org_id = w.org_id AND b.factory_project_id = w.factory_project_id) \
) AS cards ORDER BY created_at DESC, id DESC";
pub(super) const SOURCED_WITH_LEGACY_SQL: &str = "SELECT * FROM (\
    SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, b.created_at, b.id::text AS id, \
        FALSE AS legacy, \
        (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
         FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources \
    FROM factory_board_items b JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND EXISTS (SELECT FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) \
    UNION ALL \
    SELECT to_jsonb(w), '{}'::jsonb, w.created_at, w.id::text, TRUE, '[]'::jsonb \
    FROM work_items w WHERE w.org_id = $1 AND w.factory_project_id = $2 \
        AND w.external_source IS NOT NULL \
        AND NOT EXISTS (SELECT FROM factory_board_item_tombstones t WHERE t.id = w.id) \
        AND NOT EXISTS (SELECT FROM factory_board_items b \
            JOIN factory_work_items native_work ON native_work.id::text = b.work_item_id \
                AND native_work.org_id = b.org_id AND native_work.factory_project_id = b.factory_project_id \
            WHERE b.id = w.id AND b.org_id = w.org_id AND b.factory_project_id = w.factory_project_id) \
) AS cards ORDER BY created_at DESC, id DESC";

pub(super) async fn legacy_table_exists(pool: &PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(pool)
        .await
}

/// `listShared` includes uncopied legacy rows while the split adapter is pending
/// (`storage/domains/work-items/cards.js:143-157, 227-231`).
pub(super) fn legacy_card_wire(row: &Value) -> Result<Value, SampleError> {
    // The split adapter copies pending legacy rows and maps them through `toWorkItem`
    // (`storage/domains/work-items/cards.js:143-157`, `base.js:1567`).
    let id = row.get("id").cloned().ok_or(SampleError::Shape)?;
    let source = row
        .get("external_source")
        .cloned()
        .map_or(Value::Null, std::convert::identity);
    let metadata = row
        .get("metadata")
        .cloned()
        .map_or(Value::Null, std::convert::identity);
    let source_present = source.is_object();
    let integration = source
        .get("integrationId")
        .and_then(Value::as_str)
        .map_or("factory", std::convert::identity);
    let kind = source
        .get("type")
        .and_then(Value::as_str)
        .map_or("", std::convert::identity);
    let url = source
        .get("url")
        .and_then(Value::as_str)
        .map_or("", std::convert::identity);
    let workspace = source
        .get("workspaceId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let raw_external_id = source
        .get("externalId")
        .and_then(Value::as_str)
        .map_or("", std::convert::identity);
    let provider_metadata = if source_present {
        metadata.as_object().map_or_else(Map::new, |values| {
            values
                .iter()
                .filter(|(key, _)| owns_provider_key(integration, kind, key))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        })
    } else {
        Map::new()
    };
    let board_metadata = if source_present {
        metadata.as_object().map_or(Value::Null, |values| {
            Value::Object(
                values
                    .iter()
                    .filter(|(key, _)| !owns_provider_key(integration, kind, key))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            )
        })
    } else {
        metadata.clone()
    };
    let display = linked_display(integration, kind, url, &provider_metadata);
    let labels = Value::Array(
        string_list(provider_metadata.get("labels"))
            .into_iter()
            .map(Value::String)
            .collect(),
    );
    let provider_external_id = if workspace.is_some() {
        format!(
            "{kind}:{}:{raw_external_id}",
            workspace.map_or("", std::convert::identity)
        )
    } else {
        format!("{kind}:{raw_external_id}")
    };
    let source_key = if workspace.is_some() {
        format!(
            "{integration}:{kind}:{}:{raw_external_id}",
            workspace.map_or("", std::convert::identity)
        )
    } else {
        format!("{integration}:{kind}:{raw_external_id}")
    };
    let source_metadata = if provider_metadata.is_empty() {
        Value::Null
    } else {
        Value::Object(provider_metadata.clone())
    };
    let sources = if source.is_object() {
        vec![json!({
            "provider":integration,
            "integrationId":integration,
            "sourceType":kind,
            "source_type":kind,
            "workspaceId":workspace,
            "externalId":provider_external_id.clone(),
            "sourceKey":source_key,
            "role":"origin",
            "key":display.key.clone(),
            "url":url,
            "state":display.state,
            "labels":labels.clone(),
            "author":display.author,
            "metadata":source_metadata.clone()
        })]
    } else {
        Vec::new()
    };
    let provider_external_id = if source.is_object() {
        Value::String(provider_external_id)
    } else {
        id.clone()
    };
    Ok(json!({
        "id":id,
        "title":row.get("title").cloned().ok_or(SampleError::Shape)?,
        "board":row.get("board").cloned().map_or(Value::Null, std::convert::identity),
        "metadata":board_metadata,
        "externalSource":source,
        "workItem":{
            "provider":integration,
            "externalId":provider_external_id,
            "key":display.key,
            "state":display.state,
            "author":display.author,
            "labels":labels,
            "metadata":source_metadata,
            "sources":sources
        }
    }))
}

#[derive(Debug, Error)]
pub(super) enum SampleError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Card(#[from] CardWireError),
    #[error("intake scope contains a board item without its split work-item row")]
    IncompleteScope,
    #[error("intake sample row has an invalid stored shape")]
    Shape,
}

/// Returns card facts for the newest 200 rows visible through the split/legacy adapter.
pub(super) async fn sample(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Vec<Map<String, Value>>, SampleError> {
    check_scope(pool, org, project).await?;
    let sql = if legacy_table_exists(pool).await? {
        SAMPLE_WITH_LEGACY_SQL
    } else {
        SAMPLE_SQL
    };
    let rows = sqlx::query(sql)
        .bind(org)
        .bind(project)
        .fetch_all(pool)
        .await?;
    let mut samples = rows
        .iter()
        .map(|row| {
            let board: Value = row.try_get("board")?;
            let is_legacy: bool = row.try_get("legacy")?;
            let card = if is_legacy {
                legacy_card_wire(&board)?
            } else {
                let work: Value = row.try_get("work")?;
                let sources: Value = row.try_get("sources")?;
                card_wire_for_facts(&board, &work, sources.as_array().ok_or(SampleError::Shape)?)?
            };
            Ok((
                row.try_get::<DateTime<Utc>, _>("created_at")?,
                row.try_get::<String, _>("id")?,
                card_rule_facts(&card)?,
            ))
        })
        .collect::<Result<Vec<_>, SampleError>>()?;
    samples.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    samples.truncate(200);
    Ok(samples.into_iter().map(|(_, _, facts)| facts).collect())
}

pub(super) struct UntouchedCard<'boards, 'row> {
    pub(super) current: &'boards ArrivalBoard,
    pub(super) stored: &'row Value,
    pub(super) board: Option<&'row str>,
}

/// Visit cards still at the start of their current board, in shared-list order.
pub(super) async fn untouched_cards<'boards>(
    pool: &PgPool,
    org: &str,
    project: &str,
    boards: &'boards [ArrivalBoard],
    keeps_review: bool,
    mut visit: impl FnMut(UntouchedCard<'boards, '_>, Map<String, Value>) -> Result<(), SampleError>,
) -> Result<(), SampleError> {
    check_scope(pool, org, project).await?;
    let sql = if legacy_table_exists(pool).await? {
        UNTOUCHED_WITH_LEGACY_SQL
    } else {
        UNTOUCHED_SQL
    };
    let mut rows = sqlx::query(sql).bind(org).bind(project).fetch(pool);
    while let Some(row) = rows.try_next().await? {
        let board: Value = row.try_get("board")?;
        let is_legacy: bool = row.try_get("legacy")?;
        let sources: Value = row.try_get("sources")?;
        let sources = sources.as_array().ok_or(SampleError::Shape)?;
        let legacy_card = is_legacy.then(|| legacy_card_wire(&board)).transpose()?;
        let source_rows = legacy_card
            .as_ref()
            .and_then(|card| card["workItem"]["sources"].as_array())
            .map_or(sources.as_slice(), Vec::as_slice);
        let stored_board = board.get("board").and_then(Value::as_str);
        let aliases_review = (stored_board == Some("review") && !keeps_review)
            || boardless_pull_request(stored_board, source_rows);
        let logical_board = if aliases_review {
            Some("work")
        } else {
            stored_board
        };
        let effective_board = logical_board.unwrap_or("work");
        let Some(current) = boards.iter().find(|board| board.id == effective_board) else {
            continue;
        };
        let phase = board["stages"][0].as_str().ok_or(SampleError::Shape)?;
        let phase = if aliases_review && phase == "review" {
            "pr-review"
        } else {
            phase
        };
        if phase == current.initial_phase {
            let card = if let Some(card) = legacy_card {
                card
            } else {
                let work: Value = row.try_get("work")?;
                card_wire_for_facts(&board, &work, sources)?
            };
            visit(
                UntouchedCard {
                    current,
                    stored: &board,
                    board: logical_board,
                },
                card_rule_facts(&card)?,
            )?;
        }
    }
    Ok(())
}

pub(super) async fn check_scope(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<(), SampleError> {
    let sql = if legacy_table_exists(pool).await? {
        INCOMPLETE_SCOPE_WITH_LEGACY_SQL
    } else {
        INCOMPLETE_SCOPE_SQL
    };
    let incomplete: bool = sqlx::query_scalar(sql)
        .bind(org)
        .bind(project)
        .fetch_one(pool)
        .await?;
    if incomplete {
        Err(SampleError::IncompleteScope)
    } else {
        Ok(())
    }
}

pub(super) fn boardless_pull_request(board: Option<&str>, sources: &[Value]) -> bool {
    board.is_none()
        && sources
            .iter()
            .find(|source| source.get("role").and_then(Value::as_str) != Some("attached"))
            .or_else(|| sources.first())
            .and_then(|source| source.get("source_type"))
            .and_then(Value::as_str)
            == Some("pull-request")
}

/// Board is not an intake fact. Let the shared adapter normalize legacy review and
/// boardless pull-request rows while neutralizing only its unrelated placement guard.
pub(super) fn card_wire_for_facts(
    board: &Value,
    work: &Value,
    sources: &[Value],
) -> Result<Value, CardWireError> {
    let board_kind = board.get("board").and_then(Value::as_str);
    if board_kind != Some("review") && !boardless_pull_request(board_kind, sources) {
        return card_wire(board, work, sources);
    }

    let mut board = board
        .as_object()
        .cloned()
        .ok_or(CardWireError::Shape("board"))?;
    board.insert("board".into(), Value::String("work".into()));
    card_wire(&Value::Object(board), work, sources)
}

pub(super) fn card_rule_facts(card: &Value) -> Result<Map<String, Value>, SampleError> {
    let card = card.as_object().ok_or(SampleError::Shape)?;
    let metadata = object_or_empty(card.get("metadata"));
    let work = object_or_empty(card.get("workItem"));
    let sources = if work.is_empty() {
        &[][..]
    } else {
        work.get("sources")
            .and_then(Value::as_array)
            .ok_or(SampleError::Shape)?
    };
    let source = card.get("externalSource").and_then(Value::as_object);
    let normalized = source.map(|source| normalized_provider(source, metadata));
    let pr = pull_request_facts(metadata, source, sources);
    let mut facts = basic_facts(card, work, metadata, source, normalized.as_ref(), pr)?;
    if let Some(source) = source {
        add_source_facts(&mut facts, source, work, normalized.as_ref())?;
    }
    Ok(facts)
}

fn basic_facts(
    card: &Map<String, Value>,
    work: &Map<String, Value>,
    metadata: &Map<String, Value>,
    source: Option<&Map<String, Value>>,
    normalized: Option<&Map<String, Value>>,
    pr: PullRequestFacts,
) -> Result<Map<String, Value>, SampleError> {
    let labels = labels_fact(metadata, work, source.is_some(), normalized);
    let author = if source.is_some() {
        if work.is_empty() {
            normalized.and_then(|source| source.get("author"))
        } else {
            work.get("author")
        }
        .cloned()
        .unwrap_or(Value::Null)
    } else {
        metadata
            .get("author")
            .filter(|value| value.is_string())
            .cloned()
            .unwrap_or(Value::Null)
    };
    let key = fallback_field(work, normalized, "key");
    let state = fallback_field(work, normalized, "state");
    let provider_metadata = work
        .get("metadata")
        .filter(|value| !value.is_null())
        .or_else(|| normalized.and_then(|row| row.get("metadata")))
        .and_then(Value::as_object);
    let mut facts = Map::new();
    facts.insert("item.labels".into(), labels);
    facts.insert(
        "item.title".into(),
        card.get("title").cloned().ok_or(SampleError::Shape)?,
    );
    insert_non_null(&mut facts, "item.author", author);
    insert_non_null(&mut facts, "item.key", key.unwrap_or(Value::Null));
    insert_non_null(&mut facts, "item.state", state.unwrap_or(Value::Null));
    insert_non_null(
        &mut facts,
        "item.pullRequest",
        pr.number.unwrap_or(Value::Null),
    );
    facts.insert(
        "item.assignees".into(),
        Value::Array(assignees(
            if source.is_some() {
                provider_metadata
            } else {
                Some(metadata)
            },
            source.and_then(|source| source.get("integrationId").and_then(Value::as_str)),
        )),
    );
    facts.insert("item.trusted".into(), Value::Bool(author_trusted(metadata)));
    facts.insert("item.hasPullRequest".into(), Value::Bool(pr.attached));
    facts.insert("item.hasIssue".into(), Value::Bool(pr.links_issue));
    if let Some(trusted) = pr.trusted {
        facts.insert("pullRequest.trusted".into(), Value::Bool(trusted));
    }
    if source.is_some_and(is_pull_request_card) {
        facts.insert(
            "pullRequest.fromFactory".into(),
            Value::Bool(metadata.get("fromFactoryCard") == Some(&Value::Bool(true))),
        );
    }

    Ok(facts)
}

fn labels_fact(
    metadata: &Map<String, Value>,
    work: &Map<String, Value>,
    sourced: bool,
    normalized: Option<&Map<String, Value>>,
) -> Value {
    if sourced {
        return work
            .get("labels")
            .filter(|value| !value.is_null())
            .or_else(|| normalized.and_then(|row| row.get("labels")))
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
    }
    Value::Array(
        metadata
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|value| value.is_string())
            .cloned()
            .collect(),
    )
}

fn add_source_facts(
    facts: &mut Map<String, Value>,
    source: &Map<String, Value>,
    work: &Map<String, Value>,
    normalized: Option<&Map<String, Value>>,
) -> Result<(), SampleError> {
    let source_type = source
        .get("type")
        .and_then(Value::as_str)
        .ok_or(SampleError::Shape)?;
    let integration = source
        .get("integrationId")
        .cloned()
        .ok_or(SampleError::Shape)?;
    facts.insert(
        "source.kind".into(),
        Value::String(
            if source_type == "pull-request" {
                "pull_request"
            } else {
                source_type
            }
            .into(),
        ),
    );
    facts.insert("source.integration".into(), integration.clone());
    facts.insert(
        "source.provider".into(),
        work.get("provider")
            .filter(|value| !value.is_null())
            .cloned()
            .or_else(|| normalized.and_then(|row| row.get("provider")).cloned())
            .unwrap_or(integration),
    );
    let key = fallback_field(work, normalized, "key");
    let metadata = work
        .get("metadata")
        .filter(|value| !value.is_null())
        .or_else(|| normalized.and_then(|row| row.get("metadata")));
    if let Some(repository) = repository(source, key.as_ref(), metadata) {
        facts.insert("source.repository".into(), Value::String(repository));
    }
    Ok(())
}

struct PullRequestFacts {
    number: Option<Value>,
    trusted: Option<bool>,
    attached: bool,
    links_issue: bool,
}

fn pull_request_facts(
    metadata: &Map<String, Value>,
    source: Option<&Map<String, Value>>,
    sources: &[Value],
) -> PullRequestFacts {
    let own_pull_request = source.is_some_and(is_pull_request_card);
    let working = if own_pull_request {
        None
    } else {
        working_pull_request(metadata, sources, None)
    };
    let pointer = pointed_pull_request(metadata, sources);
    let number = pointer.clone().or_else(|| {
        working
            .filter(|entry| open_pull_request(entry))
            .and_then(pull_request_number)
            .map(Value::from)
    });
    let session_opened = pointer.as_ref().is_some_and(|number| {
        working
            .and_then(pull_request_number)
            .is_none_or(|working_number| Some(working_number) != number.as_u64())
    });
    let trusted = if own_pull_request {
        Some(author_trusted(metadata))
    } else if session_opened {
        Some(true)
    } else {
        working.map(|entry| trusted_pull_request_source(metadata, entry))
    };
    let attached = (pointer.is_some() && !own_pull_request)
        || if own_pull_request {
            sources
                .iter()
                .skip(1)
                .any(|entry| open_pull_request(entry) && pull_request_number(entry).is_some())
        } else {
            number.is_some()
        };
    let links_issue = sources.iter().any(is_pull_request_source)
        && sources
            .iter()
            .any(|entry| entry.get("sourceType").and_then(Value::as_str) != Some("pull-request"));
    PullRequestFacts {
        number,
        trusted,
        attached,
        links_issue,
    }
}

fn is_pull_request_card(source: &Map<String, Value>) -> bool {
    source.get("type").and_then(Value::as_str) == Some("pull-request")
}

fn normalized_provider(
    source: &Map<String, Value>,
    metadata: &Map<String, Value>,
) -> Map<String, Value> {
    let integration = source
        .get("integrationId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = source.get("type").and_then(Value::as_str).unwrap_or("");
    let url = source.get("url").and_then(Value::as_str).unwrap_or("");
    let mut result = Map::new();
    result.insert("provider".into(), Value::String(integration.into()));
    result.insert(
        "labels".into(),
        Value::Array(
            string_list(metadata.get("labels"))
                .into_iter()
                .map(Value::String)
                .collect(),
        ),
    );
    let LinkedDisplay { key, state, author } = linked_display(integration, kind, url, metadata);
    if let Some(author) = author {
        result.insert("author".into(), Value::String(author.into()));
    }
    if let Some(state) = state {
        result.insert("state".into(), Value::String(state.into()));
    }
    if let Some(key) = key {
        result.insert("key".into(), Value::String(key));
    }
    let provider: Map<String, Value> = metadata
        .iter()
        .filter(|(key, _)| owns_provider_key(integration, kind, key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if !provider.is_empty() {
        result.insert("metadata".into(), Value::Object(provider));
    }
    result
}

pub(super) struct LinkedDisplay<'a> {
    pub(super) key: Option<String>,
    pub(super) state: Option<&'a str>,
    pub(super) author: Option<&'a str>,
}

pub(super) fn linked_display<'a>(
    integration: &str,
    kind: &str,
    url: &str,
    metadata: &'a Map<String, Value>,
) -> LinkedDisplay<'a> {
    let field = |key| nonempty_string(metadata.get(key));
    let provider_author = match integration {
        "linear" => field("creator").or_else(|| field("linearCreator")),
        "jira" | "incidentio" => field("creator"),
        _ => None,
    };
    let author = field("author").or(provider_author);
    let state = match integration {
        _ if kind == "slack-thread" => None,
        "github" | "gitlab" if metadata.get("merged") == Some(&Value::Bool(true)) => Some("merged"),
        "linear" => field("linearState").or_else(|| field("state")),
        "incidentio" => field("incidentioState").or_else(|| field("state")),
        "slack" => None,
        _ => field("state"),
    };
    let key = match integration {
        _ if kind == "slack-thread" => None,
        "github" => github_key(url, metadata, kind),
        "gitlab" => gitlab_key(url, metadata, kind),
        "jira" => field("identifier")
            .or_else(|| field("key"))
            .map(str::to_owned),
        "slack" => None,
        _ => field("identifier").map(str::to_owned),
    };
    LinkedDisplay { key, state, author }
}

fn github_key(url: &str, metadata: &Map<String, Value>, kind: &str) -> Option<String> {
    let url_key = url
        .split_once("//")
        .map(|(_, tail)| tail)
        .and_then(|tail| tail.split_once('/').map(|(_, path)| path))
        .and_then(|path| path.split_once('/'))
        .and_then(|(owner, tail)| tail.split('/').next().map(|repo| (owner, repo)))
        .and_then(|(owner, repo)| {
            let path = url.split_once("//")?.1.split_once('/')?.1;
            let marker = if path.contains("/pull/") {
                "/pull/"
            } else {
                "/issues/"
            };
            let number = path
                .split_once(marker)?
                .1
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            (!number.is_empty()).then(|| format!("{owner}/{repo}#{number}"))
        });
    url_key.or_else(|| {
        let value = non_null(metadata.get(if kind == "pull-request" {
            "githubPullRequestNumber"
        } else {
            "githubIssueNumber"
        }))
        .or_else(|| non_null(metadata.get("number")))?;
        value.as_f64().map(|number| format!("#{number}"))
    })
}

fn gitlab_key(url: &str, metadata: &Map<String, Value>, kind: &str) -> Option<String> {
    if kind != "pull-request"
        && let Some(identifier) = nonempty_string(metadata.get("identifier"))
    {
        return Some(identifier.to_owned());
    }
    let url_key = url
        .split_once("//")
        .map(|(_, tail)| tail)
        .and_then(|tail| tail.split_once('/').map(|(_, path)| path))
        .and_then(|path| {
            let marker = if kind == "pull-request" {
                "/-/merge_requests/"
            } else if path.contains("/-/work_items/") {
                "/-/work_items/"
            } else {
                "/-/issues/"
            };
            let (repo, number) = path.split_once(marker)?;
            let number = number
                .chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>();
            (!number.is_empty()).then(|| {
                format!(
                    "{repo}{}{number}",
                    if kind == "pull-request" { "!" } else { "#" }
                )
            })
        });
    url_key.or_else(|| {
        let number_key = if kind == "pull-request" {
            "gitlabMergeRequestIid"
        } else {
            "gitlabIssueIid"
        };
        metadata
            .get(number_key)?
            .as_f64()
            .map(|number| format!("{}{number}", if kind == "pull-request" { "!" } else { "#" }))
    })
}

fn repository(
    source: &Map<String, Value>,
    key: Option<&Value>,
    metadata: Option<&Value>,
) -> Option<String> {
    let integration = source.get("integrationId")?.as_str()?;
    let key = key.and_then(Value::as_str);
    let field = |name| nonempty_string(metadata.and_then(|metadata| metadata.get(name)));
    let issue_prefix = || {
        let (prefix, number) = key?.rsplit_once('-')?;
        (prefix.starts_with(|c: char| c.is_ascii_alphabetic())
            && prefix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            && !number.is_empty()
            && number.bytes().all(|c| c.is_ascii_digit()))
        .then_some(prefix)
    };
    match integration {
        "github" => github_repository(key?),
        "gitlab" => gitlab_repository(key?),
        "jira" => field("project").or_else(issue_prefix).map(str::to_owned),
        "linear" => field("linearTeam")
            .or_else(|| field("teamKey"))
            .or_else(issue_prefix)
            .map(str::to_owned),
        _ => None,
    }
}

fn github_repository(key: &str) -> Option<String> {
    let (repo, number) = key.split_once('#')?;
    let (owner, name) = repo.split_once('/')?;
    (!owner.is_empty()
        && !name.is_empty()
        && !name.contains('/')
        && !number.is_empty()
        && number.chars().all(|digit| digit.is_ascii_digit()))
    .then(|| repo.to_owned())
}

fn gitlab_repository(key: &str) -> Option<String> {
    let (repo, number) = key.rsplit_once(['#', '!'])?;
    (repo.contains('/')
        && !repo.contains(['#', '!'])
        && !number.is_empty()
        && number.chars().all(|digit| digit.is_ascii_digit()))
    .then(|| repo.to_owned())
}

fn working_pull_request<'a>(
    metadata: &Map<String, Value>,
    sources: &'a [Value],
    except: Option<u64>,
) -> Option<&'a Value> {
    let candidates = || {
        sources
            .iter()
            .filter(|source| is_pull_request_source(source))
            .filter(|source| {
                !closed_unmerged(source)
                    && except.is_none_or(|number| pull_request_number(source) != Some(number))
            })
    };
    let pointer = metadata
        .get("openPullRequestNumber")
        .and_then(Value::as_u64);
    pointer
        .and_then(|number| candidates().find(|source| pull_request_number(source) == Some(number)))
        .or_else(|| {
            candidates().find(|source| {
                open_pull_request(source) && trusted_pull_request_source(metadata, source)
            })
        })
        .or_else(|| candidates().find(|source| trusted_pull_request_source(metadata, source)))
}

fn pointed_pull_request(metadata: &Map<String, Value>, sources: &[Value]) -> Option<Value> {
    let pointer = metadata.get("openPullRequestNumber")?;
    if !pointer.is_number() {
        return None;
    }
    let source = pointer.as_u64().and_then(|number| {
        sources
            .iter()
            .find(|entry| pull_request_number(entry) == Some(number))
    });
    if source.is_some_and(closed_unmerged) {
        None
    } else {
        Some(pointer.clone())
    }
}

fn pull_request_number(source: &Value) -> Option<u64> {
    let metadata = source.get("metadata").and_then(Value::as_object);
    let value = metadata
        .and_then(|map| non_null(map.get("githubPullRequestNumber")))
        .or_else(|| metadata.and_then(|map| non_null(map.get("gitlabMergeRequestIid"))))
        .or_else(|| metadata.and_then(|map| non_null(map.get("number"))))?;
    let number = value.as_u64()?;
    (number > 0).then_some(number)
}

fn is_pull_request_source(source: &Value) -> bool {
    source.get("sourceType").and_then(Value::as_str) == Some("pull-request")
}

fn open_pull_request(source: &Value) -> bool {
    !settled_status(source)
}

fn closed_unmerged(source: &Value) -> bool {
    let metadata = source.get("metadata").and_then(Value::as_object);
    let state = source.get("state").and_then(Value::as_str).or_else(|| {
        metadata
            .and_then(|map| map.get("state"))
            .and_then(Value::as_str)
    });
    !open_pull_request(source)
        && state != Some("merged")
        && metadata.and_then(|map| map.get("merged")) != Some(&Value::Bool(true))
}

fn settled_status(source: &Value) -> bool {
    let metadata = source.get("metadata").and_then(Value::as_object);
    let state = source.get("state").and_then(Value::as_str).or_else(|| {
        metadata
            .and_then(|map| map.get("state"))
            .and_then(Value::as_str)
    });
    state == Some("merged")
        || metadata.and_then(|map| map.get("merged")) == Some(&Value::Bool(true))
        || state == Some("closed")
}

fn trusted_pull_request_source(metadata: &Map<String, Value>, source: &Value) -> bool {
    let key = format!(
        "{}:{}",
        source.get("provider").and_then(Value::as_str).unwrap_or(""),
        source
            .get("externalId")
            .and_then(Value::as_str)
            .unwrap_or("")
    );
    !metadata
        .get("untrustedPullRequests")
        .and_then(Value::as_array)
        .is_some_and(|values| {
            values
                .iter()
                .any(|value| value.as_str() == Some(key.as_str()))
        })
}

fn author_trusted(metadata: &Map<String, Value>) -> bool {
    metadata.get("authorTrusted") == Some(&Value::Bool(true))
        || metadata.get("factoryAuthored") == Some(&Value::Bool(true))
}

fn assignees(metadata: Option<&Map<String, Value>>, integration: Option<&str>) -> Vec<Value> {
    let Some(metadata) = metadata else {
        return Vec::new();
    };
    let listed = string_list(metadata.get("assignees"));
    if !listed.is_empty() {
        return listed.into_iter().map(Value::String).collect();
    }
    let provider_assignee = match integration {
        Some("linear") => nonempty_string(metadata.get("linearAssignee")),
        Some("incidentio") => nonempty_string(metadata.get("incidentioAssignee")),
        _ => None,
    };
    nonempty_string(metadata.get("assignee"))
        .or(provider_assignee)
        .map(|value| vec![Value::String(value.into())])
        .unwrap_or_default()
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            entry.as_str().map(str::to_owned).or_else(|| {
                entry
                    .as_object()
                    .and_then(|map| map.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        })
        .collect()
}

fn non_null(value: Option<&Value>) -> Option<&Value> {
    value.filter(|entry| !entry.is_null())
}

fn nonempty_string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn fallback_field(
    work: &Map<String, Value>,
    normalized: Option<&Map<String, Value>>,
    field: &str,
) -> Option<Value> {
    work.get(field)
        .filter(|value| !value.is_null())
        .cloned()
        .or_else(|| {
            normalized
                .and_then(|row| row.get(field))
                .filter(|value| !value.is_null())
                .cloned()
        })
}

fn object_or_empty(value: Option<&Value>) -> &Map<String, Value> {
    value
        .and_then(Value::as_object)
        .unwrap_or_else(|| empty_object())
}

fn empty_object() -> &'static Map<String, Value> {
    static EMPTY: std::sync::LazyLock<Map<String, Value>> = std::sync::LazyLock::new(Map::new);
    &EMPTY
}

fn insert_non_null(facts: &mut Map<String, Value>, key: &str, value: Value) {
    if !value.is_null() {
        facts.insert(key.into(), value);
    }
}
#[cfg(test)]
mod tests {
    use super::card_rule_facts;
    use serde_json::{Value, json};

    #[test]
    fn linear_assignee_is_a_rule_fact() {
        let card = json!({
            "title": "Linear issue",
            "metadata": {},
            "externalSource": {
                "type": "issue",
                "integrationId": "linear",
                "url": "https://linear.app/acme/issue/ENG-42"
            },
            "workItem": {
                "provider": "linear",
                "metadata": {"linearAssignee": "Sam"},
                "sources": []
            }
        });

        let facts = card_rule_facts(&card).expect("valid source-shaped card");

        assert_eq!(
            facts.get("item.assignees"),
            Some(&Value::Array(vec![Value::String("Sam".into())]))
        );
    }
}
