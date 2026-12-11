//! Native wire body of one stored nonlegacy card: the vendor's `joinCard` → `toWorkItem` →
//! `toWireWorkItem`, as a pure function over the `to_jsonb` rows of the split tables.
//!
//! Input contract:
//! - Every column of each table, as `to_jsonb` renders it. Missing columns are refused.
//! - `sources` are in `created_at ASC, id ASC` order; origin rows (`role` not `attached`) are
//!   grouped first, stable within each group, exactly as `originFirst` does.
//! - Timestamps without an explicit offset are read as UTC in the isolated oracle.
//!   All timestamps are emitted as JavaScript Date ISO strings with millisecond precision.
//! - Numbers must come from a parser with `float_roundtrip`, so the version hash reads numbers the
//!   way `JSON.parse` does.
//!
//! `card_wire` refuses legacy placements (the retired Review board, or a board-less pull-request
//! card) with `LegacyReviewPlacement`; `joined_card_wire` first presents them as their project
//! reads them. Nothing is written and nothing is partial: any shape this module cannot reproduce
//! returns a typed error.

use chrono::{DateTime, Datelike, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use thiserror::Error;

/// Top-level metadata keys the wire never sends (`publicWorkItemMetadata`).
const FACTORY_RULE_MATERIALIZATION_KEY: &str = "factoryRuleMaterializationKey";
const FACTORY_PULL_REQUEST_RECONCILIATION_KEY: &str = "factoryPullRequestReconciliation";
const EXTERNAL_SOURCE_MISSING_KEY: &str = "externalSourceMissingAt";
const WIRE_WITHHELD_KEYS: [&str; 3] = [
    FACTORY_RULE_MATERIALIZATION_KEY,
    FACTORY_PULL_REQUEST_RECONCILIATION_KEY,
    EXTERNAL_SOURCE_MISSING_KEY,
];

/// Provider facts every provider may report (`SHARED_PROVIDER_METADATA_KEYS`).
const SHARED_PROVIDER_KEYS: [&str; 16] = [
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

/// Why a card cannot be reproduced as the vendor sends it.
#[derive(Debug, Error, PartialEq, Eq)]
pub(super) enum CardWireError {
    #[error("the card has no work item row")]
    MissingWorkItem,
    #[error("the card sits on a legacy Review placement, which this path does not serve")]
    LegacyReviewPlacement,
    #[error("field `{0}` is missing or has an unsupported shape")]
    Shape(&'static str),
    #[error("timestamp `{0}` is not in the supported ISO range")]
    Timestamp(&'static str),
}

/// The wire body of one nonlegacy card. Sources are ordered by `created_at ASC, id ASC`
/// and grouped with origin rows first.
pub(super) fn card_wire(
    board: &Value,
    work: &Value,
    sources: &[Value],
) -> Result<Value, CardWireError> {
    wire_card(board, work, sources, false)
}

/// The wire body of a card the project still keeps on the retired Review board. The shipped
/// wire spreads the joined row unchanged, so the board stays `review` (card-wire.js, legacy-review.js).
pub(super) fn retained_review_card_wire(
    board: &Value,
    work: &Value,
    sources: &[Value],
) -> Result<Value, CardWireError> {
    wire_card(board, work, sources, true)
}

fn wire_card(
    board: &Value,
    work: &Value,
    sources: &[Value],
    retained_review: bool,
) -> Result<Value, CardWireError> {
    let board = object(board, "board")?;
    if work.is_null() {
        return Err(CardWireError::MissingWorkItem);
    }
    let work = object(work, "work")?;
    let ordered = origin_first(sources)?;
    let primary = ordered.first().copied();

    let board_kind = text_or_null(board, "board")?;
    let primary_type = primary
        .and_then(|source| source.get("source_type"))
        .and_then(Value::as_str);
    if !retained_review
        && (board_kind == Some("review")
            || (board_kind.is_none() && primary_type == Some("pull-request")))
    {
        return Err(CardWireError::LegacyReviewPlacement);
    }

    let external = match primary {
        Some(source) => external_source_of(source)?,
        None => Value::Null,
    };

    // `joinCard`: origin source metadata takes precedence over board metadata.
    let board_meta = meta_object(column(board, "metadata")?, "metadata")?;
    let source_meta = match primary {
        Some(source) => meta_object(column(source, "metadata")?, "metadata")?,
        None => None,
    };
    let merged = if board_meta.is_some() || source_meta.is_some() {
        let mut map = board_meta.cloned().unwrap_or_default();
        if let Some(source_map) = source_meta {
            for (key, value) in source_map {
                map.insert(key.clone(), value.clone());
            }
        }
        Some(map)
    } else {
        None
    };
    // `splitCardMetadata`: keys a provider owns leave the board half.
    let board_part: Option<Map<String, Value>> = merged.map(|map| {
        map.into_iter()
            .filter(|(key, _)| {
                !primary.is_some_and(|source| {
                    owns_provider_key(
                        source["integration_id"].as_str().unwrap_or(""),
                        source["source_type"].as_str().unwrap_or(""),
                        key,
                    )
                })
            })
            .collect()
    });

    let board_id = column(board, "id")?.clone();
    let src = |field: &'static str, default: Value| -> Result<Value, CardWireError> {
        match primary {
            None => Ok(default),
            Some(source) => Ok(match column(source, field)? {
                Value::Null => default,
                value => value.clone(),
            }),
        }
    };

    // `toWorkItem`: the work item's sources in origin-first order; facts from the primary one.
    let sources_wire = ordered
        .iter()
        .map(|source| source_wire(source))
        .collect::<Result<Vec<_>, _>>()?;
    let synced_at = match primary {
        Some(source) => timestamp(source, "synced_at")?,
        None => Value::Null,
    };
    // `workItem.metadata` is the primary source's raw metadata, withheld keys removed.
    let work_item_metadata = match source_meta {
        Some(map) => Value::Object(strip_withheld(map)),
        None => Value::Null,
    };

    let mut work_item = Map::new();
    work_item.insert("sources".into(), Value::Array(sources_wire));
    work_item.insert("id".into(), column(work, "id")?.clone());
    work_item.insert("orgId".into(), column(work, "org_id")?.clone());
    work_item.insert(
        "factoryProjectId".into(),
        string_column(work, "factory_project_id")?,
    );
    work_item.insert(
        "provider".into(),
        src("provider", Value::String("factory".into()))?,
    );
    work_item.insert("externalId".into(), src("external_id", board_id.clone())?);
    work_item.insert("key".into(), src("key", Value::Null)?);
    work_item.insert("url".into(), src("url", Value::Null)?);
    work_item.insert("title".into(), column(work, "title")?.clone());
    work_item.insert("state".into(), src("state", Value::Null)?);
    work_item.insert("labels".into(), src("labels", Value::Array(Vec::new()))?);
    work_item.insert("author".into(), src("author", Value::Null)?);
    work_item.insert(
        "parentWorkItemId".into(),
        column(work, "parent_work_item_id")?.clone(),
    );
    work_item.insert("metadata".into(), work_item_metadata);
    work_item.insert("revision".into(), column(work, "revision")?.clone());
    work_item.insert("syncedAt".into(), synced_at);
    work_item.insert("createdAt".into(), timestamp(work, "created_at")?);
    work_item.insert("updatedAt".into(), timestamp(work, "updated_at")?);

    // The card's own metadata: `publicWorkItemMetadata({...workItem.metadata, ...metadata}) ?? {}`.
    let mut outer = Map::new();
    if let Some(map) = source_meta {
        for (key, value) in map {
            outer.insert(key.clone(), value.clone());
        }
    }
    if let Some(part) = &board_part {
        for (key, value) in part {
            outer.insert(key.clone(), value.clone());
        }
    }
    let outer = strip_withheld(&outer);

    let mut card = Map::new();
    card.insert("workItem".into(), Value::Object(work_item));
    card.insert("workItemId".into(), column(work, "id")?.clone());
    card.insert(
        "parentBoardItemId".into(),
        column(board, "parent_board_item_id")?.clone(),
    );
    card.insert("id".into(), board_id);
    card.insert("orgId".into(), column(board, "org_id")?.clone());
    card.insert(
        "factoryProjectId".into(),
        string_column(board, "factory_project_id")?,
    );
    card.insert(
        "board".into(),
        board_kind.map_or(Value::Null, |kind| Value::String(kind.into())),
    );
    card.insert("externalSource".into(), external);
    card.insert(
        "parentWorkItemId".into(),
        column(board, "parent_board_item_id")?.clone(),
    );
    card.insert("title".into(), column(work, "title")?.clone());
    card.insert("description".into(), column(work, "description")?.clone());
    card.insert("stages".into(), column(board, "stages")?.clone());
    card.insert(
        "stageHistory".into(),
        column(board, "stage_history")?.clone(),
    );
    card.insert("sessions".into(), column(board, "sessions")?.clone());
    card.insert("metadata".into(), Value::Object(outer));
    card.insert("triageType".into(), column(board, "triage_type")?.clone());
    card.insert(
        "autonomyArmedAt".into(),
        timestamp(board, "autonomy_armed_at")?,
    );
    card.insert("acceptedAt".into(), timestamp(board, "accepted_at")?);
    card.insert("revision".into(), column(board, "revision")?.clone());
    card.insert("createdBy".into(), column(board, "created_by")?.clone());
    card.insert("createdAt".into(), timestamp(board, "created_at")?);
    card.insert("updatedAt".into(), timestamp(board, "updated_at")?);
    card.insert("changedAt".into(), timestamp(board, "changed_at")?);

    Ok(Value::Object(card))
}

/// The shape every reader of a wire card relies on, checked once where the card is produced:
/// `card_wire` always emits these keys, so a failure here is an unreproducible row, not a request
/// shape the readers should model.
pub(super) fn checked_card(card: &Value) -> Result<(), CardWireError> {
    let card = object(card, "card")?;
    column(card, "id")?
        .as_str()
        .ok_or(CardWireError::Shape("id"))?;
    text_or_null(card, "parentWorkItemId")?;
    column(card, "sessions")?;
    match column(card, "externalSource")? {
        Value::Null | Value::Object(_) => {}
        _ => return Err(CardWireError::Shape("externalSource")),
    }
    let work_item = object(column(card, "workItem")?, "workItem")?;
    let sources = column(work_item, "sources")?
        .as_array()
        .ok_or(CardWireError::Shape("sources"))?;
    for source in sources {
        object(source, "sources")?;
    }
    Ok(())
}

/// Whether a stored row sits on the retired Review board: only such rows ask whether the project
/// still uses it (`#projectsUsingReview`, cards.js:125-141).
pub(super) fn stored_on_review(board: &Value) -> bool {
    board.get("board").and_then(Value::as_str) == Some("review")
}

/// `joinCard` as its project reads it (cards.js:56-89): a retired Review placement reads as Work,
/// `review` shown as `pr-review`, unless the project keeps Review and the row is stored on it
/// (`readLegacyReviewRow`, legacy-review.js:102-130).
pub(super) fn joined_card_wire(
    board: &Value,
    work: &Value,
    sources: &[Value],
    review_in_use: bool,
) -> Result<Value, CardWireError> {
    let row = object(board, "board")?;
    let kind = text_or_null(row, "board")?;
    let primary_type = origin_first(sources)?
        .first()
        .and_then(|source| source.get("source_type"))
        .and_then(Value::as_str);
    if kind != Some("review") && !(kind.is_none() && primary_type == Some("pull-request")) {
        return card_wire(board, work, sources);
    }
    let keep_review = review_in_use && kind == Some("review");
    let mut projected = row.clone();
    projected.insert("board".into(), Value::String("work".into()));
    if !keep_review {
        let Value::Array(stages) = column(row, "stages")? else {
            return Err(CardWireError::Shape("stages"));
        };
        let stages = stages
            .iter()
            .map(|stage| {
                if stage == "review" {
                    Value::String("pr-review".into())
                } else {
                    stage.clone()
                }
            })
            .collect();
        // `workStageHistory` reads a missing history as empty (legacy-review.js:111-116).
        let history = match column(row, "stage_history")? {
            Value::Null => Vec::new(),
            Value::Array(entries) => entries
                .iter()
                .map(|entry| {
                    let mut entry = entry.clone();
                    if let Some(map) = entry.as_object_mut().filter(|map| map["stage"] == "review")
                    {
                        map.insert("stage".into(), Value::String("pr-review".into()));
                    }
                    entry
                })
                .collect(),
            _ => return Err(CardWireError::Shape("stage_history")),
        };
        projected.insert("stages".into(), Value::Array(stages));
        projected.insert("stage_history".into(), Value::Array(history));
    }
    let mut wire = card_wire(&Value::Object(projected), work, sources)?;
    if keep_review {
        wire["board"] = Value::String("review".into());
    }
    Ok(wire)
}

fn object<'a>(
    value: &'a Value,
    field: &'static str,
) -> Result<&'a Map<String, Value>, CardWireError> {
    value.as_object().ok_or(CardWireError::Shape(field))
}

fn column<'a>(
    row: &'a Map<String, Value>,
    field: &'static str,
) -> Result<&'a Value, CardWireError> {
    row.get(field).ok_or(CardWireError::Shape(field))
}

/// A text column that may be null; any other JSON type is refused.
fn text_or_null<'a>(
    row: &'a Map<String, Value>,
    field: &'static str,
) -> Result<Option<&'a str>, CardWireError> {
    match column(row, field)? {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text)),
        _ => Err(CardWireError::Shape(field)),
    }
}

fn string_column(row: &Map<String, Value>, field: &'static str) -> Result<Value, CardWireError> {
    match column(row, field)? {
        Value::String(text) => Ok(Value::String(text.clone())),
        _ => Err(CardWireError::Shape(field)),
    }
}

/// A `timestamp` column as the JavaScript `Date` the vendor's driver hands out.
fn timestamp(row: &Map<String, Value>, field: &'static str) -> Result<Value, CardWireError> {
    match column(row, field)? {
        Value::Null => Ok(Value::Null),
        Value::String(raw) => js_date_iso(raw)
            .map(Value::String)
            .ok_or(CardWireError::Timestamp(field)),
        _ => Err(CardWireError::Shape(field)),
    }
}

fn js_date_iso(raw: &str) -> Option<String> {
    let at = DateTime::parse_from_rfc3339(raw)
        .map_or_else(
            |_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f").map(|at| at.and_utc()),
            |at| Ok(at.with_timezone(&Utc)),
        )
        .ok()?;
    (0..=9999)
        .contains(&at.year())
        .then(|| at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// A metadata column: null is absent (`!metadata`), an object is spread, anything else is refused.
fn meta_object<'a>(
    value: &'a Value,
    field: &'static str,
) -> Result<Option<&'a Map<String, Value>>, CardWireError> {
    match value {
        Value::Null => Ok(None),
        Value::Object(map) => Ok(Some(map)),
        _ => Err(CardWireError::Shape(field)),
    }
}

fn strip_withheld(map: &Map<String, Value>) -> Map<String, Value> {
    map.iter()
        .filter(|(key, _)| !WIRE_WITHHELD_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// `toWireWorkItem(item)` (routes/card-wire.js:6-18) over an internal card that is already built
/// as `toWorkItem` emits it: `workItem.metadata` and the card's own metadata (the work item's
/// metadata merged under it) lose the withheld keys. Key order is the card's own, as the spread keeps it.
pub(super) fn to_wire_work_item(mut item: Value) -> Value {
    let Some(card) = item.as_object_mut() else {
        return item;
    };
    let work_metadata = card
        .get("workItem")
        .and_then(|work| work.get("metadata"))
        .cloned()
        .unwrap_or(Value::Null);
    if let Some(work) = card.get_mut("workItem").and_then(Value::as_object_mut) {
        let public = match &work_metadata {
            Value::Object(map) => Value::Object(strip_withheld(map)),
            other => other.clone(),
        };
        work.insert("metadata".into(), public);
    }
    let mut merged = match &work_metadata {
        Value::Object(map) => map.clone(),
        _ => Map::new(),
    };
    if let Some(Value::Object(own)) = card.get("metadata") {
        for (key, value) in own {
            merged.insert(key.clone(), value.clone());
        }
    }
    card.insert("metadata".into(), Value::Object(strip_withheld(&merged)));
    item
}

/// `originFirst`: origin rows (role not `attached`) first, each group in its read order.
fn origin_first(sources: &[Value]) -> Result<Vec<&Map<String, Value>>, CardWireError> {
    let rows = sources
        .iter()
        .map(|source| object(source, "sources"))
        .collect::<Result<Vec<_>, _>>()?;
    let (attached, origin): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|row| row.get("role").and_then(Value::as_str) == Some("attached"));
    Ok(origin.into_iter().chain(attached).collect())
}

/// `externalSourceOf`: the card's external source, or null when it has no source row.
fn external_source_of(source: &Map<String, Value>) -> Result<Value, CardWireError> {
    let source_type = column(source, "source_type")?
        .as_str()
        .ok_or(CardWireError::Shape("source_type"))?;
    let workspace = text_or_null(source, "workspace_id")?.filter(|text| !text.is_empty());
    let external_id = column(source, "external_id")?
        .as_str()
        .ok_or(CardWireError::Shape("external_id"))?;

    let mut out = Map::new();
    out.insert(
        "integrationId".into(),
        column(source, "integration_id")?.clone(),
    );
    out.insert("type".into(), Value::String(source_type.into()));
    if let Some(workspace) = workspace {
        out.insert("workspaceId".into(), Value::String(workspace.into()));
    }
    out.insert(
        "externalId".into(),
        Value::String(unprefixed_external_id(source_type, workspace, external_id).into()),
    );
    if let Some(url) = text_or_null(source, "url")?.filter(|text| !text.is_empty()) {
        out.insert("url".into(), Value::String(url.into()));
    }
    Ok(Value::Object(out))
}

pub(super) fn unprefixed_external_id<'a>(
    source_type: &str,
    workspace: Option<&str>,
    external_id: &'a str,
) -> &'a str {
    let prefixed = external_id
        .strip_prefix(source_type)
        .and_then(|tail| tail.strip_prefix(':'));
    prefixed
        .and_then(|tail| match workspace.filter(|value| !value.is_empty()) {
            Some(workspace) => tail
                .strip_prefix(workspace)
                .and_then(|tail| tail.strip_prefix(':')),
            None => Some(tail),
        })
        .unwrap_or(external_id)
}

/// `toSource`: a source row as the work item lists it.
fn source_wire(source: &Map<String, Value>) -> Result<Value, CardWireError> {
    let mut out = Map::new();
    for (wire, column_name) in [
        ("id", "id"),
        ("workItemId", "work_item_id"),
        ("provider", "provider"),
        ("integrationId", "integration_id"),
        ("sourceType", "source_type"),
        ("workspaceId", "workspace_id"),
        ("externalId", "external_id"),
        ("sourceKey", "source_key"),
        ("key", "key"),
        ("url", "url"),
        ("state", "state"),
        ("labels", "labels"),
        ("author", "author"),
        ("metadata", "metadata"),
        ("revision", "revision"),
    ] {
        out.insert(wire.into(), column(source, column_name)?.clone());
    }
    out.insert("syncedAt".into(), timestamp(source, "synced_at")?);
    out.insert("createdAt".into(), timestamp(source, "created_at")?);
    out.insert("updatedAt".into(), timestamp(source, "updated_at")?);
    Ok(Value::Object(out))
}

/// `splitCardMetadata` ownership for a card with an external source.
pub(super) fn owns_provider_key(integration: &str, kind: &str, key: &str) -> bool {
    if SHARED_PROVIDER_KEYS.contains(&key) {
        return true;
    }
    if kind == "slack-thread" {
        return false;
    }
    adapter_provider_keys(integration).contains(&key)
}

/// The provider-specific keys per adapter (`providerMetadataKeys`), matched by integration id.
fn adapter_provider_keys(integration: &str) -> &'static [&'static str] {
    match integration {
        "github" => &[
            "githubRepositoryId",
            "githubIssueNumber",
            "githubPullRequestNumber",
            "githubAssigneesUpdatedAt",
            "githubLabelsUpdatedAt",
            "draft",
            "merged",
            "headBranch",
            "baseBranch",
            "requestedReviewers",
            "closesWorkItemIds",
        ],
        "gitlab" => &[
            "gitlabHost",
            "gitlabProjectId",
            "gitlabIssueIid",
            "gitlabMergeRequestIid",
            "draft",
            "merged",
            "headBranch",
            "baseBranch",
            "requestedReviewers",
            "closesWorkItemIds",
        ],
        "jira" => &["key", "site", "project"],
        "linear" => &[
            "linearIssueId",
            "linearProjectId",
            "linearState",
            "linearStateType",
            "linearAssignee",
            "linearCreator",
            "linearPriority",
            "linearTeam",
            "team",
            "teamKey",
        ],
        "incidentio" => &[
            "incident",
            "incidentioIncidentId",
            "incidentioItemType",
            "incidentioState",
            "incidentioStateType",
            "incidentioPriority",
            "incidentioAssignee",
            "incidentioDescription",
            "source",
        ],
        _ => &[],
    }
}
