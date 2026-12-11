//! Lazy, atomic copy of one legacy work-item card into the split tables.

use chrono::{DateTime, SecondsFormat, SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::{Connection as _, PgConnection, PgPool, types::Json};

use super::factory_metrics_storage::SplitWindow;

const LEGACY_TABLE_SQL: &str = "SELECT to_regclass('work_items') IS NOT NULL";
const LEGACY_CARD_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE w.org_id = $1 AND w.id::text = $2";
const LEGACY_PROJECT_CARDS_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE w.org_id = $1 AND w.factory_project_id::text = $2 AND w.id::text = ANY($3)";
const DONE_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.id::text = $1) \
    OR EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id::text = $1)";
const SOURCE_CONFLICT_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_work_item_sources \
    WHERE org_id = $1 AND factory_project_id = $2 AND provider = $3 AND external_id = $4)";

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
    /// `None` for a card filed now: cards.js:26-36 clears the migration provenance.
    hash: Option<String>,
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
    let exists: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !exists {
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
    let mut connection = pool.acquire().await?;
    let exists: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !exists {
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
    if !window.pending() {
        return Ok(false);
    }
    drop(connection);
    copy_legacy_row(pool, window, &row).await
}

/// Copies the legacy card on a connection the caller already holds, in its own transaction:
/// a unique race is the original's benign no-op. It never acquires from the pool, so a
/// request holding a connection can copy without a nested acquire.
pub(super) async fn copy_legacy_card_owned(
    connection: &mut PgConnection,
    window: &SplitWindow,
    org_id: &str,
    card_id: &str,
) -> Result<bool, sqlx::Error> {
    let mut transaction = connection.begin().await?;
    match copy_legacy_card_on(&mut transaction, window, org_id, card_id).await {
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

/// Copies the project's legacy cards named by `ids` in one transaction, mirroring `#copyLegacy`
/// (cards.js:146-158): rows scoped to the org and project, split ids skipped by
/// `copy_legacy_row_on`, and a unique race discards the batch as the original's swallowed error.
pub(super) async fn copy_legacy_cards_owned(
    pool: &PgPool,
    window: &SplitWindow,
    org_id: &str,
    project: &str,
    ids: &[&str],
) -> Result<(), sqlx::Error> {
    if !window.pending() || ids.is_empty() {
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    match copy_legacy_project_cards_on(&mut transaction, window, org_id, project, ids).await {
        Ok(()) => {
            transaction.commit().await?;
            Ok(())
        }
        Err(failure) if unique_violation(&failure) => {
            transaction.rollback().await?;
            Ok(())
        }
        Err(failure) => {
            transaction.rollback().await?;
            Err(failure)
        }
    }
}

async fn copy_legacy_project_cards_on(
    connection: &mut PgConnection,
    window: &SplitWindow,
    org_id: &str,
    project: &str,
    ids: &[&str],
) -> Result<(), sqlx::Error> {
    let exists: bool = sqlx::query_scalar(LEGACY_TABLE_SQL)
        .fetch_one(&mut *connection)
        .await?;
    if !exists {
        return Ok(());
    }
    let rows: Vec<Value> = sqlx::query_scalar(LEGACY_PROJECT_CARDS_SQL)
        .bind(org_id)
        .bind(project)
        .bind(ids)
        .fetch_all(&mut *connection)
        .await?;
    for row in &rows {
        copy_legacy_row_on(connection, window, row).await?;
    }
    Ok(())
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
        split_metadata(&metadata, source.as_ref().map(|s| s.provider.as_str()));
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
        hash: Some(hash),
        source: source.map(|mut source| {
            source.metadata = provider_metadata;
            source
        }),
    })
}

/// `toWorkItem(row)` for a legacy row read in dry-run (base.js:175-230) over the split fallback
/// (cards.js:26-36, split-migration.js:63-124). The fallback's work item has no parent, revision 1,
/// and its only source carries the row's timestamps and revision 1. Card fields are raw row values.
pub(super) fn legacy_read_wire(row: &Value) -> Option<Value> {
    let id = text(row, "id")?;
    let card = split_legacy_work_item(row, id)?;
    let created_at = card.created_at.map(iso_millis);
    let updated_at = card.updated_at.map(iso_millis);
    let primary = card.source.as_ref();
    let sources: Vec<Value> = primary
        .map(|source| {
            json!({
                "id": id,
                "workItemId": id,
                "provider": source.provider,
                "integrationId": source.integration_id,
                "sourceType": source.source_type,
                "workspaceId": source.workspace_id,
                "externalId": source.external_id,
                "sourceKey": source.source_key,
                "key": source.key,
                "url": source.url,
                "state": source.state,
                "labels": source.labels,
                "author": source.author,
                "metadata": source.metadata,
                "revision": 1,
                "syncedAt": null,
                "createdAt": created_at,
                "updatedAt": updated_at,
            })
        })
        .into_iter()
        .collect();
    Some(json!({
        "workItem": {
            "sources": sources,
            "id": id,
            "orgId": card.org_id,
            "factoryProjectId": card.project,
            "provider": primary.map_or("factory", |source| source.provider.as_str()),
            "externalId": primary.map_or(id, |source| source.external_id.as_str()),
            "key": primary.and_then(|source| source.key.as_deref()),
            "url": primary.and_then(|source| source.url.as_deref()),
            "title": card.title,
            "state": primary.and_then(|source| source.state.as_deref()),
            "labels": primary.map_or_else(|| json!([]), |source| source.labels.clone()),
            "author": primary.and_then(|source| source.author.as_deref()),
            "parentWorkItemId": null,
            "metadata": primary.and_then(|source| source.metadata.clone()),
            "revision": 1,
            "syncedAt": null,
            "createdAt": created_at,
            "updatedAt": updated_at,
        },
        "workItemId": id,
        "parentBoardItemId": json_field(row, "parent_work_item_id"),
        "id": id,
        "orgId": card.org_id,
        "factoryProjectId": card.project,
        "board": json_field(row, "board"),
        "externalSource": json_field(row, "external_source"),
        "parentWorkItemId": json_field(row, "parent_work_item_id"),
        "title": json_field(row, "title"),
        "description": json_field(row, "description"),
        "stages": json_field(row, "stages"),
        "stageHistory": json_field(row, "stage_history"),
        "sessions": json_field(row, "sessions"),
        "metadata": card.metadata,
        "triageType": json_field(row, "triage_type"),
        "autonomyArmedAt": card.autonomy_armed_at.map(iso_millis),
        "acceptedAt": card.accepted_at.map(iso_millis),
        "revision": json_field(row, "revision"),
        "createdBy": json_field(row, "created_by"),
        "createdAt": created_at,
        "updatedAt": updated_at,
        "changedAt": json_field(row, "changed_at"),
    }))
}

/// Millisecond ISO-8601 UTC, as JSON.stringify writes a JS Date (pg timestamps arrive as Date).
fn iso_millis(time: DateTime<Utc>) -> Value {
    Value::String(time.to_rfc3339_opts(SecondsFormat::Millis, true))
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
    // workItemProviderAdapter (providers/index.js:27-30) picks the Slack adapter for every
    // slack-thread source, whatever its integration; `provider` stays the integration id.
    let adapter = if source_type == "slack-thread" {
        "slack"
    } else {
        provider.as_str()
    };
    let key = provider_key(adapter, &source_type, url.as_deref(), metadata);
    let state = provider_state(adapter, metadata);
    let author = provider_author(adapter, metadata);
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

/// `splitCardMetadata(metadata, providerKeys)` (metadata-keys.js:58-70) for any JSON value. Falsy
/// values (null, false, 0, "") split to nothing. Truthy values enumerate like `Object.entries`:
/// an object's keys, an array's indices, a string's characters; true and numbers have none.
fn split_metadata(metadata: &Value, provider: Option<&str>) -> (Option<Value>, Option<Value>) {
    if is_js_falsy(metadata) {
        return (None, None);
    }
    let mut provider_values = Map::new();
    let mut board_values = Map::new();
    let mut place = |key: String, value: Value| {
        // JS assigns `board[key] = value`; a `__proto__` key sets a prototype and never an own key.
        if key == "__proto__" {
            return;
        }
        if is_provider_key(provider, &key) {
            provider_values.insert(key, value);
        } else {
            board_values.insert(key, value);
        }
    };
    match metadata {
        Value::Object(object) => {
            for (key, value) in object {
                place(key.clone(), value.clone());
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                place(index.to_string(), item.clone());
            }
        }
        Value::String(text) => {
            // Object.entries(string) yields UTF-16 code units. A lone surrogate reaches the database
            // as U+FFFD, the replacement the original's UTF-8 write produces (replay-split-metadata-astral.sh).
            for (index, unit) in text.encode_utf16().enumerate() {
                let character =
                    char::from_u32(u32::from(unit)).unwrap_or(char::REPLACEMENT_CHARACTER);
                place(index.to_string(), Value::String(character.to_string()));
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
    let source = (!provider_values.is_empty()).then_some(Value::Object(provider_values));
    (source, Some(Value::Object(board_values)))
}

/// JS `!value` for a JSON value.
fn is_js_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => matches!(number.as_f64(), Some(n) if n == 0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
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

/// cards.js:233-253 files a new card through `splitCardRows` (cards.js:26-36): the same split as
/// a legacy copy, without migration provenance, in the caller's transaction.
pub(super) async fn insert_split_card(
    connection: &mut PgConnection,
    row: &Value,
    work_id: &str,
) -> Result<bool, sqlx::Error> {
    let Some(mut card) = split_legacy_work_item(row, work_id) else {
        return Ok(false);
    };
    card.hash = None;
    insert_work_item(connection, &card).await?;
    if let Some(source) = &card.source {
        insert_source(connection, &card, source).await?;
    }
    insert_board_item(connection, &card).await?;
    Ok(true)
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
                 $17, $18, $19, $20, date_trunc('milliseconds', clock_timestamp()))",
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
    .bind(card.hash.as_ref().and(card.updated_at))
    .bind(card.hash.as_deref())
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
                .map(iso_millis)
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

pub(super) fn unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .as_deref()
        == Some("23505")
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    use super::source_row;

    /// Expected halves come from the shipped `splitCardMetadata` (metadata-keys.js:58-70) run under
    /// node: `(provider, board)`, with `None` for JS `null`.
    #[test]
    fn split_metadata_matches_js_for_every_json_type() {
        let github = Some("github");
        type Case<'a> = (Value, Option<&'a str>, Option<Value>, Option<Value>);
        let cases: Vec<Case<'_>> = vec![
            (json!(null), github, None, None),
            (json!(false), github, None, None),
            (json!(0), github, None, None),
            (json!(0.0), github, None, None),
            (json!(""), github, None, None),
            (json!(true), github, None, Some(json!({}))),
            (json!(5), github, None, Some(json!({}))),
            (json!(-1.5), github, None, Some(json!({}))),
            (json!("ab"), github, None, Some(json!({"0": "a", "1": "b"}))),
            (json!("ab"), None, None, Some(json!({"0": "a", "1": "b"}))),
            (
                json!("\u{1F600}\u{e9}"),
                github,
                None,
                Some(json!({"0": "\u{FFFD}", "1": "\u{FFFD}", "2": "\u{e9}"})),
            ),
            (json!([]), github, None, Some(json!({}))),
            (
                json!(["x", null, {"a": 1}]),
                github,
                None,
                Some(json!({"0": "x", "1": null, "2": {"a": 1}})),
            ),
            (
                json!({"labels": ["bug"], "author": "me", "board": "todo", "state": "open"}),
                github,
                Some(json!({"labels": ["bug"], "author": "me", "state": "open"})),
                Some(json!({"board": "todo"})),
            ),
            (
                json!({"board": "x", "n": 1}),
                github,
                None,
                Some(json!({"board": "x", "n": 1})),
            ),
            (
                json!({"labels": ["bug"], "board": "x"}),
                None,
                None,
                Some(json!({"labels": ["bug"], "board": "x"})),
            ),
            (
                json!({"__proto__": {"a": 1}, "x": 1, "author": "me"}),
                github,
                Some(json!({"author": "me"})),
                Some(json!({"x": 1})),
            ),
        ];
        for (metadata, provider, want_provider, want_board) in cases {
            assert_eq!(
                split_metadata(&metadata, provider),
                (want_provider, want_board),
                "metadata {metadata} provider {provider:?}"
            );
        }
    }

    #[test]
    fn slack_thread_source_has_no_provider_key_or_state_whatever_its_integration() {
        // workItemProviderAdapter (providers/index.js:27-30): slack-thread selects the Slack
        // adapter, which returns null key and state (providers/slack.js:7-12).
        let source = json!({
            "integrationId": "slack-conn-1",
            "type": "slack-thread",
            "externalId": "1712345.0001"
        });
        let metadata = json!({"identifier": "ENG-42", "state": "open"});
        let row = source_row(Some(&source), &metadata)
            .flatten()
            .expect("slack-thread source is a row");
        assert_eq!(row.provider, "slack-conn-1");
        assert_eq!(row.key, None);
        assert_eq!(row.state, None);
    }
}
