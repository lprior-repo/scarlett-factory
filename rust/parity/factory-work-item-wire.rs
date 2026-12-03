//! Native wire body of one stored nonlegacy Work card: the vendor's `joinCard` → `toWorkItem` →
//! `toWireWorkItem` → `toVersionedWireWorkItem` chain (`storage/domains/work-items/cards.js`,
//! `storage/domains/work-items/base.js`, `routes/card-wire.js`), as a pure function over the
//! `to_jsonb` rows of one board item, its work item and its source rows.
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
//! Legacy placements (the retired Review board, or a board-less pull-request card) are refused with
//! `LegacyReviewPlacement`; they are not re-derived here. Nothing is written and nothing is partial:
//! any shape this module cannot reproduce returns a typed error.

use chrono::{DateTime, Datelike, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use thiserror::Error;

use super::factory_http_snapshot::{digest, write_js_object};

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

/// The versioned wire body of one nonlegacy Work card. `sources` may arrive in any order that
/// already satisfies `created_at ASC, id ASC`; origin rows are grouped first here.
pub(super) fn versioned_card(
    board: &Value,
    work: &Value,
    sources: &[Value],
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
    if board_kind == Some("review")
        || (board_kind.is_none() && primary_type == Some("pull-request"))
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
            .filter(|(key, _)| !owns_provider_key(&external, key))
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

    // `wireVersion`: a digest of the body as sent, before `version` is added.
    let mut body = String::new();
    write_js_object(&card, &mut body);
    card.insert("version".into(), Value::String(digest(body.as_bytes())));
    Ok(Value::Object(card))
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
    let prefix = match workspace {
        Some(workspace) => format!("{source_type}:{workspace}:"),
        None => format!("{source_type}:"),
    };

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
        Value::String(
            external_id
                .strip_prefix(prefix.as_str())
                .unwrap_or(external_id)
                .into(),
        ),
    );
    if let Some(url) = text_or_null(source, "url")?.filter(|text| !text.is_empty()) {
        out.insert("url".into(), Value::String(url.into()));
    }
    Ok(Value::Object(out))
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

/// `splitCardMetadata` ownership: provider keys of the card's adapter (`workItemProviderAdapter`).
/// A card with no external source uses the Factory adapter, which owns no keys.
fn owns_provider_key(external: &Value, key: &str) -> bool {
    let Some(source) = external.as_object() else {
        return false;
    };
    let integration = source
        .get("integrationId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = source.get("type").and_then(Value::as_str).unwrap_or("");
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
