//! Lazy, atomic copy of one legacy work-item card into the split tables.

use chrono::{DateTime, SecondsFormat, SubsecRound as _, Utc};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use sqlx::{PgConnection, PgPool, types::Json};

use super::factory_metrics_storage::SplitWindow;

const LEGACY_CARD_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE w.org_id = $1 AND w.id::text = $2";
const DONE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.id::text = $1) \
    OR EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id::text = $1)";
const SOURCE_CONFLICT_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_work_item_sources \
    WHERE org_id = $1 AND factory_project_id = $2 AND provider = $3 AND external_id = $4)";

const MIGRATED_BOARD_SQL: &str = "SELECT work_item_id, revision, updated_at, \
    migrated_from_updated_at, migrated_from_hash FROM factory_board_items WHERE id = $1::uuid";
const LOCK_BOARD_SQL: &str = "SELECT revision, updated_at, migrated_from_updated_at, \
    migrated_from_hash FROM factory_board_items WHERE id = $1::uuid FOR UPDATE";
const LOCK_WORK_SQL: &str =
    "SELECT updated_at FROM factory_work_items WHERE id = $1::uuid FOR UPDATE";
const LOCK_SOURCES_SQL: &str = "SELECT id::text, synced_at, updated_at FROM factory_work_item_sources \
    WHERE work_item_id = $1 FOR UPDATE";
const RECOPY_BOARD_SQL: &str = "UPDATE factory_board_items SET org_id = $2, factory_project_id = $3, \
    board = $4, parent_board_item_id = $5, stages = $6, stage_history = $7, sessions = $8, \
    metadata = $9, triage_type = $10, accepted_at = $11, autonomy_armed_at = $12, \
    plans_preapproved_at = $13, revision = GREATEST(revision, $14) + 1, created_by = $15, \
    created_at = $16, updated_at = $17, migrated_from_updated_at = $17, migrated_from_hash = $18, \
    changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
    changed_at + interval '1 millisecond') WHERE id = $1::uuid";
const RECOPY_WORK_SQL: &str = "UPDATE factory_work_items SET title = $2, description = $3, \
    created_at = $4, updated_at = $5, revision = revision + 1 WHERE id = $1::uuid";

/// The split board item a legacy row was last copied into (split-migration.js `migratedBoardItems`).
#[derive(sqlx::FromRow)]
struct MigratedBoardItem {
    work_item_id: String,
    revision: i32,
    updated_at: DateTime<Utc>,
    migrated_from_updated_at: Option<DateTime<Utc>>,
    migrated_from_hash: Option<String>,
}

const HASH_FIELDS: &[&str] = &[
    "id",
    "org_id",
    "factory_project_id",
    "board",
    "external_source",
    "parent_work_item_id",
    "title",
    "stages",
    "stage_history",
    "sessions",
    "metadata",
    "triage_type",
    "accepted_at",
    "autonomy_armed_at",
    "plans_preapproved_at",
    "revision",
    "created_by",
    "created_at",
    "updated_at",
];

const SHARED_PROVIDER_KEYS: &[&str] = &[
    "assignee",
    "assignees",
    "author",
    "createdAt",
    "creator",
    "externalSourceMissingAt",
    "identifier",
    "issueRef",
    "labels",
    "labelColors",
    "number",
    "priority",
    "sourceCreatedAt",
    "state",
    "stateType",
    "updatedAt",
];

struct SourceRow {
    provider: String,
    integration_id: String,
    source_type: String,
    workspace_id: Option<String>,
    external_id: String,
    source_key: String,
    url: Option<String>,
    key: Option<String>,
    state: Option<String>,
    labels: Value,
    author: Option<String>,
    metadata: Option<Value>,
}

struct SplitCard {
    id: String,
    org_id: String,
    project: String,
    work_id: String,
    title: Option<String>,
    description: Option<String>,
    board: Option<String>,
    parent: Option<String>,
    stages: Value,
    stage_history: Value,
    sessions: Value,
    metadata: Option<Value>,
    triage_type: Option<String>,
    accepted_at: Option<DateTime<Utc>>,
    autonomy_armed_at: Option<DateTime<Utc>>,
    plans_preapproved_at: Option<DateTime<Utc>>,
    revision: Option<i32>,
    created_by: Option<String>,
    created_at: Option<DateTime<Utc>>,
    updated_at: Option<DateTime<Utc>>,
    hash: String,
    /// The hash the split card was last copied from, when recopying (`previousHash`).
    previous_hash: Option<String>,
    source: Option<SourceRow>,
}

/// Copies the legacy card in the caller's transaction, as `#copyLegacyParent` does.
/// Pending remains sourced from factory-metrics-storage.rs:251-285.
pub(super) async fn copy_legacy_card_on(
    connection: &mut PgConnection,
    window: &SplitWindow,
    org_id: &str,
    card_id: &str,
) -> Result<bool, sqlx::Error> {
    if !window.pending() {
        return Ok(false);
    }
    let Some(row): Option<Value> = sqlx::query_scalar(LEGACY_CARD_SQL)
        .bind(org_id)
        .bind(card_id)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(false);
    };
    copy_legacy_row_on(connection, window, &row).await
}

/// The non-transactional card lookup opens one transaction for all split rows, like
/// cards.js:143-164 and base.js:1005-1017. A unique race is the original's benign no-op.
pub(super) async fn copy_legacy_card(
    pool: &PgPool,
    window: &SplitWindow,
    org_id: &str,
    card_id: &str,
) -> Result<bool, sqlx::Error> {
    if !window.pending() {
        return Ok(false);
    }
    let mut connection = pool.acquire().await?;
    let Some(row): Option<Value> = sqlx::query_scalar(LEGACY_CARD_SQL)
        .bind(org_id)
        .bind(card_id)
        .fetch_optional(&mut *connection)
        .await?
    else {
        return Ok(false);
    };
    drop(connection);
    copy_legacy_row(pool, window, &row).await
}

/// Copies one legacy row in its own transaction: a unique race is the original's benign no-op.
pub(super) async fn copy_legacy_row(
    pool: &PgPool,
    window: &SplitWindow,
    row: &Value,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    match copy_legacy_row_on(&mut transaction, window, row).await {
        Ok(copied) => {
            transaction.commit().await?;
            Ok(copied)
        }
        Err(failure) if unique_violation(&failure) => {
            transaction.rollback().await?;
            Ok(false)
        }
        Err(failure) => {
            transaction.rollback().await?;
            Err(failure)
        }
    }
}

/// Mirrors split-migration.js:263-291: skip invalid/conflicting rows, preserve caller order,
/// and write each card's work/source/board rows in the caller's one transaction.
pub(super) async fn copy_legacy_row_on(
    connection: &mut PgConnection,
    window: &SplitWindow,
    row: &Value,
) -> Result<bool, sqlx::Error> {
    if !window.pending() {
        return Ok(false);
    }
    let Some(card_id) = text(row, "id") else {
        return Ok(false);
    };
    let done: bool = sqlx::query_scalar(DONE_SQL)
        .bind(card_id)
        .fetch_one(&mut *connection)
        .await?;
    let card = if done {
        None
    } else {
        let work_id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
            .fetch_one(&mut *connection)
            .await?;
        split_legacy_work_item(row, &work_id)
    };
    let source_conflict: bool = match card
        .as_ref()
        .and_then(|card| card.source.as_ref().map(|source| (card, source)))
    {
        Some((card, source)) => {
            sqlx::query_scalar(SOURCE_CONFLICT_SQL)
                .bind(&card.org_id)
                .bind(&card.project)
                .bind(&source.provider)
                .bind(&source.external_id)
                .fetch_one(&mut *connection)
                .await?
        }
        None => false,
    };
    match plan_card(done, card, source_conflict) {
        Some(card) => write_card(connection, &card).await,
        None => Ok(false),
    }
}

/// The copy decision for one legacy row: an already-split card (board item or tombstone), a
/// malformed projection, or a source owned by another card is skipped (split-migration.js:263-291).
pub(super) fn plan_card<T>(done: bool, card: Option<T>, source_conflict: bool) -> Option<T> {
    if done || source_conflict { None } else { card }
}

/// split-migration.js `planWorkItemSplit` + `writeCard` for the backfill passes: a legacy row
/// with no split card is inserted as `copy_legacy_row_on` does; a split card whose legacy row
/// changed since its last copy is recopied, unless someone edited the split card after the copy.
pub(super) async fn migrate_legacy_row(
    pool: &PgPool,
    window: &SplitWindow,
    row: &Value,
) -> Result<bool, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    match migrate_row_on(&mut transaction, window, row).await {
        Ok(written) => {
            transaction.commit().await?;
            Ok(written)
        }
        Err(failure) if unique_violation(&failure) => {
            transaction.rollback().await?;
            Ok(false)
        }
        Err(failure) => {
            transaction.rollback().await?;
            Err(failure)
        }
    }
}

async fn migrate_row_on(
    connection: &mut PgConnection,
    window: &SplitWindow,
    row: &Value,
) -> Result<bool, sqlx::Error> {
    if !window.pending() {
        return Ok(false);
    }
    let Some(card_id) = text(row, "id") else {
        return Ok(false);
    };
    let existing: Option<MigratedBoardItem> = sqlx::query_as(MIGRATED_BOARD_SQL)
        .bind(card_id)
        .fetch_optional(&mut *connection)
        .await?;
    let Some(existing) = existing else {
        return copy_legacy_row_on(connection, window, row).await;
    };
    let Some(hash) = legacy_hash(row) else {
        return Ok(false);
    };
    if existing.migrated_from_hash.as_deref() == Some(hash.as_str())
        || changed_since(existing.updated_at, existing.migrated_from_updated_at)
    {
        return Ok(false);
    }
    let Some(mut card) = split_legacy_work_item(row, &existing.work_item_id) else {
        return Ok(false);
    };
    card.revision = Some(existing.revision.max(card.revision.unwrap_or(0)) + 1);
    card.previous_hash = existing.migrated_from_hash;
    write_recopy(connection, &card).await
}

/// True when `updated` is after `baseline`; an absent baseline (split-migration.js `time(null)`)
/// counts as changed.
fn changed_since(updated: DateTime<Utc>, baseline: Option<DateTime<Utc>>) -> bool {
    baseline.is_none_or(|baseline| updated > baseline)
}

/// split-migration.js `writeCard` recopy. Every guard runs before the first write, so a conflict
/// leaves nothing behind in the caller's transaction.
async fn write_recopy(
    connection: &mut PgConnection,
    card: &SplitCard,
) -> Result<bool, sqlx::Error> {
    let Some((_, board_updated, baseline, migrated_hash)) = sqlx::query_as::<
        _,
        (i32, DateTime<Utc>, Option<DateTime<Utc>>, Option<String>),
    >(LOCK_BOARD_SQL)
    .bind(&card.id)
    .fetch_optional(&mut *connection)
    .await?
    else {
        return Ok(false);
    };
    if migrated_hash.as_deref() == Some(card.hash.as_str())
        || migrated_hash != card.previous_hash
        || changed_since(board_updated, baseline)
    {
        return Ok(false);
    }
    let work_updated: Option<DateTime<Utc>> = sqlx::query_scalar(LOCK_WORK_SQL)
        .bind(&card.work_id)
        .fetch_optional(&mut *connection)
        .await?;
    if work_updated.is_some_and(|updated| changed_since(updated, baseline)) {
        return Ok(false);
    }
    let sources: Vec<(String, Option<DateTime<Utc>>, DateTime<Utc>)> =
        sqlx::query_as(LOCK_SOURCES_SQL)
            .bind(&card.work_id)
            .fetch_all(&mut *connection)
            .await?;
    if sources.iter().any(|(id, synced_at, updated)| {
        *id != card.work_id || synced_at.is_some() || changed_since(*updated, baseline)
    }) {
        return Ok(false);
    }
    sqlx::query(RECOPY_BOARD_SQL)
        .bind(&card.id)
        .bind(&card.org_id)
        .bind(&card.project)
        .bind(card.board.as_deref())
        .bind(card.parent.as_deref())
        .bind(Json(card.stages.clone()))
        .bind(Json(card.stage_history.clone()))
        .bind(Json(card.sessions.clone()))
        .bind(card.metadata.clone().map(Json))
        .bind(card.triage_type.as_deref())
        .bind(card.accepted_at)
        .bind(card.autonomy_armed_at)
        .bind(card.plans_preapproved_at)
        .bind(card.revision)
        .bind(card.created_by.as_deref())
        .bind(card.created_at)
        .bind(card.updated_at)
        .bind(&card.hash)
        .execute(&mut *connection)
        .await?;
    sqlx::query(RECOPY_WORK_SQL)
        .bind(&card.work_id)
        .bind(card.title.as_deref())
        .bind(card.description.as_deref())
        .bind(card.created_at)
        .bind(card.updated_at)
        .execute(&mut *connection)
        .await?;
    sqlx::query("DELETE FROM factory_work_item_sources WHERE work_item_id = $1")
        .bind(&card.work_id)
        .execute(&mut *connection)
        .await?;
    if let Some(source) = &card.source {
        insert_source(connection, card, source).await?;
    }
    Ok(true)
}

/// Projection and hash mirror split-migration.js:39-124; malformed legacy rows are skipped as
/// copyLegacyRows does when splitLegacyWorkItem throws (split-migration.js:269-276).
fn split_legacy_work_item(row: &Value, work_id: &str) -> Option<SplitCard> {
    let id = text(row, "id")?.to_owned();
    let org_id = text(row, "org_id")?.to_owned();
    let project = text(row, "factory_project_id")?.to_owned();
    let hash = legacy_hash(row)?;
    let metadata = row.get("metadata").cloned().unwrap_or(Value::Null);
    let source = source_row(row.get("external_source"), &metadata)?;
    let (provider_metadata, board_metadata) =
        split_metadata(&metadata, source.as_ref().map(|s| s.provider.as_str()))?;
    Some(SplitCard {
        id,
        org_id,
        project,
        work_id: work_id.to_owned(),
        title: optional_text(row, "title"),
        description: optional_text(row, "description"),
        board: optional_text(row, "board"),
        parent: optional_text(row, "parent_work_item_id"),
        stages: json_field(row, "stages"),
        stage_history: json_field(row, "stage_history"),
        sessions: json_field(row, "sessions"),
        metadata: board_metadata,
        triage_type: optional_text(row, "triage_type"),
        accepted_at: timestamp_field(row, "accepted_at"),
        autonomy_armed_at: timestamp_field(row, "autonomy_armed_at"),
        plans_preapproved_at: timestamp_field(row, "plans_preapproved_at"),
        revision: row
            .get("revision")
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok()),
        created_by: optional_text(row, "created_by"),
        created_at: timestamp_field(row, "created_at"),
        updated_at: timestamp_field(row, "updated_at"),
        hash,
        previous_hash: None,
        source: source.map(|mut source| {
            source.metadata = provider_metadata;
            source
        }),
    })
}

/// Adapter selection and provider facts mirror providers/index.js:11-31, base.js:13-45,
/// github.js:3-30, gitlab.js:4-34, jira.js:4-14, linear.js:4-22, slack.js:3-12,
/// and incidentio.js:3-20.
fn source_row(source: Option<&Value>, metadata: &Value) -> Option<Option<SourceRow>> {
    let Some(source) = source.filter(|source| !source.is_null()) else {
        return Some(None);
    };
    let source_type = text(source, "type")?.to_owned();
    let integration_id = text(source, "integrationId")?.to_owned();
    let raw_external_id = text(source, "externalId")?;
    let workspace_id = optional_text(source, "workspaceId");
    let workspace_prefix = workspace_id
        .as_deref()
        .filter(|workspace| !workspace.is_empty())
        .map(|workspace| format!("{workspace}:"))
        .unwrap_or_default();
    let url = optional_text(source, "url");
    let provider = integration_id.clone();
    let key = provider_key(&provider, &source_type, url.as_deref(), metadata);
    let state = provider_state(&provider, metadata);
    let author = provider_author(&provider, metadata);
    let provider_external_id = format!("{source_type}:{workspace_prefix}{raw_external_id}");
    let source_key = format!("{integration_id}:{source_type}:{workspace_prefix}{raw_external_id}");
    Some(Some(SourceRow {
        provider,
        integration_id,
        source_type,
        workspace_id,
        external_id: provider_external_id,
        source_key,
        url,
        key,
        state,
        labels: string_list(metadata.get("labels")),
        author,
        metadata: None,
    }))
}

fn provider_key(
    provider: &str,
    source_type: &str,
    url: Option<&str>,
    metadata: &Value,
) -> Option<String> {
    match provider {
        "github" => {
            if let Some(key) = github_url_key(url) {
                return Some(key);
            }
            let number_key = if source_type == "pull-request" {
                "githubPullRequestNumber"
            } else {
                "githubIssueNumber"
            };
            number_string(metadata.get(number_key))
                .or_else(|| number_string(metadata.get("number")))
                .map(|number| format!("#{number}"))
        }
        "gitlab" if source_type == "pull-request" => gitlab_url_key(url, "merge_requests", '!')
            .or_else(|| {
                number_string(metadata.get("gitlabMergeRequestIid"))
                    .map(|number| format!("!{number}"))
            }),
        "gitlab" => string_value(metadata.get("identifier"))
            .or_else(|| gitlab_url_key(url, "issues", '#'))
            .or_else(|| gitlab_url_key(url, "work_items", '#'))
            .or_else(|| {
                number_string(metadata.get("gitlabIssueIid")).map(|number| format!("#{number}"))
            }),
        "jira" => {
            string_value(metadata.get("identifier")).or_else(|| string_value(metadata.get("key")))
        }
        "linear" | "incidentio" => string_value(metadata.get("identifier")),
        "slack" => None,
        _ => string_value(metadata.get("identifier")),
    }
}

fn provider_state(provider: &str, metadata: &Value) -> Option<String> {
    match provider {
        "github" | "gitlab" if metadata.get("merged") == Some(&Value::Bool(true)) => {
            Some("merged".to_owned())
        }
        "linear" => string_value(metadata.get("linearState"))
            .or_else(|| string_value(metadata.get("state"))),
        "incidentio" => string_value(metadata.get("incidentioState"))
            .or_else(|| string_value(metadata.get("state"))),
        "slack" => None,
        _ => string_value(metadata.get("state")),
    }
}

fn provider_author(provider: &str, metadata: &Value) -> Option<String> {
    match provider {
        "jira" => {
            string_value(metadata.get("author")).or_else(|| string_value(metadata.get("creator")))
        }
        "linear" => string_value(metadata.get("author"))
            .or_else(|| string_value(metadata.get("creator")))
            .or_else(|| string_value(metadata.get("linearCreator"))),
        "incidentio" => {
            string_value(metadata.get("author")).or_else(|| string_value(metadata.get("creator")))
        }
        _ => string_value(metadata.get("author")),
    }
}

fn split_metadata(
    metadata: &Value,
    provider: Option<&str>,
) -> Option<(Option<Value>, Option<Value>)> {
    if metadata.is_null() {
        return Some((None, None));
    }
    let object = metadata.as_object()?;
    let mut provider_values = Map::new();
    let mut board_values = Map::new();
    for (key, value) in object {
        if is_provider_key(provider, key) {
            provider_values.insert(key.clone(), value.clone());
        } else {
            board_values.insert(key.clone(), value.clone());
        }
    }
    let source = (!provider_values.is_empty()).then_some(Value::Object(provider_values));
    Some((source, Some(Value::Object(board_values))))
}

/// Provider metadata ownership mirrors metadata-keys.js:14-70 and each adapter's provider keys.
fn is_provider_key(provider: Option<&str>, key: &str) -> bool {
    let Some(provider) = provider else {
        return false;
    };
    SHARED_PROVIDER_KEYS.contains(&key)
        || match provider {
            "github" => matches!(
                key,
                "githubRepositoryId"
                    | "githubIssueNumber"
                    | "githubPullRequestNumber"
                    | "githubAssigneesUpdatedAt"
                    | "githubLabelsUpdatedAt"
                    | "draft"
                    | "merged"
                    | "headBranch"
                    | "baseBranch"
                    | "requestedReviewers"
                    | "closesWorkItemIds"
            ),
            "gitlab" => matches!(
                key,
                "gitlabHost"
                    | "gitlabProjectId"
                    | "gitlabIssueIid"
                    | "gitlabMergeRequestIid"
                    | "draft"
                    | "merged"
                    | "headBranch"
                    | "baseBranch"
                    | "requestedReviewers"
                    | "closesWorkItemIds"
            ),
            "jira" => matches!(key, "key" | "site" | "project"),
            "linear" => matches!(
                key,
                "linearIssueId"
                    | "linearProjectId"
                    | "linearState"
                    | "linearStateType"
                    | "linearAssignee"
                    | "linearCreator"
                    | "linearPriority"
                    | "linearTeam"
                    | "team"
                    | "teamKey"
            ),
            "incidentio" => matches!(
                key,
                "incident"
                    | "incidentioIncidentId"
                    | "incidentioItemType"
                    | "incidentioState"
                    | "incidentioStateType"
                    | "incidentioPriority"
                    | "incidentioAssignee"
                    | "incidentioDescription"
                    | "source"
            ),
            _ => false,
        }
}

fn github_url_key(url: Option<&str>) -> Option<String> {
    let path = http_path(url?)?;
    let mut segments = path.split('/');
    let owner = segments.next()?;
    let repository = segments.next()?;
    let kind = segments.next()?;
    let number = digits_prefix(segments.next()?)?;
    if !matches!(kind, "issues" | "pull") {
        return None;
    }
    Some(format!("{owner}/{repository}#{number}"))
}

fn gitlab_url_key(url: Option<&str>, route: &str, suffix: char) -> Option<String> {
    let path = http_path(url?)?;
    let marker = format!("/-/{route}/");
    let (repository, tail) = path.split_once(&marker)?;
    let number = digits_prefix(tail)?;
    if repository.is_empty() {
        return None;
    }
    Some(format!("{repository}{suffix}{number}"))
}

fn http_path(url: &str) -> Option<&str> {
    let remainder = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let slash = remainder.find('/')?;
    remainder.get(slash + 1..)
}

fn digits_prefix(value: &str) -> Option<&str> {
    let end = value
        .char_indices()
        .find_map(|(index, character)| (!character.is_ascii_digit()).then_some(index))
        .unwrap_or(value.len());
    (end > 0).then(|| value.get(..end)).flatten()
}

fn string_list(value: Option<&Value>) -> Value {
    let mut items = Vec::new();
    if let Some(Value::Array(values)) = value {
        for value in values {
            if let Some(text) = value.as_str() {
                items.push(Value::String(text.to_owned()));
            } else if let Some(text) = value.get("name").and_then(Value::as_str) {
                items.push(Value::String(text.to_owned()));
            }
        }
    }
    Value::Array(items)
}

fn number_string(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_number).map(ToString::to_string)
}

fn string_value(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `writeCard(..., false)` uses a lock row and inserts every split row atomically
/// (split-migration.js:174-193); conflict rows are skipped by copyLegacyRows (263-291).
async fn write_card(connection: &mut PgConnection, card: &SplitCard) -> Result<bool, sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_work_item_split_locks (id, org_id, factory_project_id) \
         VALUES ($1::uuid, $2, $3) ON CONFLICT (id) DO NOTHING",
    )
    .bind(&card.id)
    .bind(&card.org_id)
    .bind(&card.project)
    .execute(&mut *connection)
    .await?;
    let locked: Option<String> = sqlx::query_scalar(
        "SELECT id::text FROM factory_work_item_split_locks WHERE id = $1::uuid FOR UPDATE",
    )
    .bind(&card.id)
    .fetch_optional(&mut *connection)
    .await?;
    if locked.is_none() {
        return Ok(false);
    }
    let done: bool = sqlx::query_scalar(DONE_SQL)
        .bind(&card.id)
        .fetch_one(&mut *connection)
        .await?;
    if done {
        return Ok(false);
    }
    insert_work_item(connection, card).await?;
    if let Some(source) = &card.source {
        insert_source(connection, card, source).await?;
    }
    insert_board_item(connection, card).await?;
    Ok(true)
}

async fn insert_work_item(
    connection: &mut PgConnection,
    card: &SplitCard,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_work_items \
         (id, org_id, factory_project_id, title, description, parent_work_item_id, revision, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, $4, $5, NULL, 1, $6, $7)",
    )
    .bind(&card.work_id)
    .bind(&card.org_id)
    .bind(&card.project)
    .bind(card.title.as_deref())
    .bind(card.description.as_deref())
    .bind(card.created_at)
    .bind(card.updated_at)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

async fn insert_source(
    connection: &mut PgConnection,
    card: &SplitCard,
    source: &SourceRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_work_item_sources \
         (id, org_id, factory_project_id, work_item_id, provider, integration_id, source_type, \
          workspace_id, external_id, source_key, url, key, state, labels, author, metadata, role, \
          revision, synced_at, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, $1, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, \
                 'origin', 1, NULL, $16, $17)",
    )
    .bind(&card.work_id)
    .bind(&card.org_id)
    .bind(&card.project)
    .bind(&source.provider)
    .bind(&source.integration_id)
    .bind(&source.source_type)
    .bind(source.workspace_id.as_deref())
    .bind(&source.external_id)
    .bind(&source.source_key)
    .bind(source.url.as_deref())
    .bind(source.key.as_deref())
    .bind(source.state.as_deref())
    .bind(Json(source.labels.clone()))
    .bind(source.author.as_deref())
    .bind(source.metadata.clone().map(Json))
    .bind(card.created_at)
    .bind(card.updated_at)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

async fn insert_board_item(
    connection: &mut PgConnection,
    card: &SplitCard,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, parent_board_item_id, stages, \
          stage_history, sessions, metadata, triage_type, accepted_at, autonomy_armed_at, \
          plans_preapproved_at, revision, created_by, created_at, updated_at, \
          migrated_from_updated_at, migrated_from_hash, changed_at) \
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, \
                 $17, $18, $18, $19, date_trunc('milliseconds', clock_timestamp()))",
    )
    .bind(&card.id)
    .bind(&card.org_id)
    .bind(&card.project)
    .bind(&card.work_id)
    .bind(card.board.as_deref())
    .bind(card.parent.as_deref())
    .bind(Json(card.stages.clone()))
    .bind(Json(card.stage_history.clone()))
    .bind(Json(card.sessions.clone()))
    .bind(card.metadata.clone().map(Json))
    .bind(card.triage_type.as_deref())
    .bind(card.accepted_at)
    .bind(card.autonomy_armed_at)
    .bind(card.plans_preapproved_at)
    .bind(card.revision)
    .bind(card.created_by.as_deref())
    .bind(card.created_at)
    .bind(card.updated_at)
    .bind(&card.hash)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

fn legacy_hash(row: &Value) -> Option<String> {
    let mut copied = Map::new();
    for field in HASH_FIELDS {
        let value = if matches!(
            *field,
            "accepted_at"
                | "autonomy_armed_at"
                | "plans_preapproved_at"
                | "created_at"
                | "updated_at"
        ) {
            timestamp_field(row, field)
                .map(|time| Value::String(time.to_rfc3339_opts(SecondsFormat::Millis, true)))
                .unwrap_or(Value::Null)
        } else {
            row.get(*field).cloned().unwrap_or(Value::Null)
        };
        copied.insert((*field).to_owned(), value);
    }
    let mut canonical = String::new();
    stable_json(&Value::Object(copied), &mut canonical).ok()?;
    Some(format!("{:x}", Sha256::digest(canonical.as_bytes())))
}

/// Recursive stable serialization mirrors base.js:24-30 for the frozen migration projection.
fn stable_json(value: &Value, output: &mut String) -> Result<(), serde_json::Error> {
    match value {
        Value::Null => output.push_str("null"),
        Value::Bool(boolean) => output.push_str(if *boolean { "true" } else { "false" }),
        Value::Number(number) => output.push_str(&number.to_string()),
        Value::String(text) => output.push_str(&serde_json::to_string(text)?),
        Value::Array(items) => {
            output.push('[');
            for (index, item) in items.iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                stable_json(item, output)?;
            }
            output.push(']');
        }
        Value::Object(object) => {
            output.push('{');
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            for (index, key) in keys.into_iter().enumerate() {
                if index != 0 {
                    output.push(',');
                }
                output.push_str(&serde_json::to_string(key)?);
                output.push(':');
                if let Some(entry) = object.get(key) {
                    stable_json(entry, output)?;
                }
            }
            output.push('}');
        }
    }
    Ok(())
}

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn optional_text(row: &Value, key: &str) -> Option<String> {
    text(row, key).map(str::to_owned)
}

fn json_field(row: &Value, key: &str) -> Value {
    row.get(key).cloned().unwrap_or(Value::Null)
}

fn timestamp_field(row: &Value, key: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text(row, key)?)
        .ok()
        .map(|time| time.with_timezone(&Utc).trunc_subsecs(3))
}

fn unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .as_deref()
        == Some("23505")
}
