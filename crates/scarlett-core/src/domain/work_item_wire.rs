use chrono::{DateTime, Datelike, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use thiserror::Error;

const FACTORY_RULE_MATERIALIZATION_KEY: &str = "factoryRuleMaterializationKey";
const FACTORY_PULL_REQUEST_RECONCILIATION_KEY: &str = "factoryPullRequestReconciliation";
const EXTERNAL_SOURCE_MISSING_KEY: &str = "externalSourceMissingAt";
const WIRE_WITHHELD_KEYS: [&str; 3] = [
    FACTORY_RULE_MATERIALIZATION_KEY,
    FACTORY_PULL_REQUEST_RECONCILIATION_KEY,
    EXTERNAL_SOURCE_MISSING_KEY,
];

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

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CardWireError {
    #[error("the card has no work item row")]
    MissingWorkItem,
    #[error("the card sits on a legacy Review placement, which this path does not serve")]
    OlderReviewPlacement,
    #[error("field `{0}` is missing or has an unsupported shape")]
    Shape(&'static str),
    #[error("timestamp `{0}` is not in the supported ISO range")]
    Timestamp(&'static str),
}

pub fn card_wire(board: &Value, work: &Value, sources: &[Value]) -> Result<Value, CardWireError> {
    wire_card(board, work, sources, false)
}

pub fn retained_review_card_wire(
    board: &Value,
    work: &Value,
    sources: &[Value],
) -> Result<Value, CardWireError> {
    wire_card(board, work, sources, true)
}

struct WireInput<'a> {
    board: &'a Map<String, Value>,
    work: &'a Map<String, Value>,
    primary: Option<&'a Map<String, Value>>,
    ordered: Vec<&'a Map<String, Value>>,
    board_kind: Option<&'a str>,
    board_id: Value,
    external: Value,
    source_meta: Option<&'a Map<String, Value>>,
    board_part: Option<Map<String, Value>>,
}

fn source_text<'a>(source: &'a Map<String, Value>, field: &str) -> &'a str {
    match source.get(field).and_then(Value::as_str) {
        Some(text) => text,
        None => "",
    }
}

fn board_metadata_part(
    board_meta: Option<&Map<String, Value>>,
    source_meta: Option<&Map<String, Value>>,
    primary: Option<&Map<String, Value>>,
) -> Option<Map<String, Value>> {
    if board_meta.is_none() && source_meta.is_none() {
        return None;
    }
    let mut map = match board_meta {
        Some(meta) => meta.clone(),
        None => Map::new(),
    };
    if let Some(source_map) = source_meta {
        for (key, value) in source_map {
            map.insert(key.clone(), value.clone());
        }
    }
    Some(
        map.into_iter()
            .filter(|(key, _)| {
                !primary.is_some_and(|source| {
                    owns_provider_key(
                        source_text(source, "integration_id"),
                        source_text(source, "source_type"),
                        key,
                    )
                })
            })
            .collect(),
    )
}

fn source_value(
    primary: Option<&Map<String, Value>>,
    field: &'static str,
    default: Value,
) -> Result<Value, CardWireError> {
    let source = match primary {
        Some(source) => source,
        None => return Ok(default),
    };
    match column(source, field)? {
        Value::Null => Ok(default),
        value => Ok(value.clone()),
    }
}

fn collect_input<'a>(
    board: &'a Value,
    work: &'a Value,
    sources: &'a [Value],
    retained_review: bool,
) -> Result<WireInput<'a>, CardWireError> {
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
        return Err(CardWireError::OlderReviewPlacement);
    }

    let external = match primary {
        Some(source) => external_source_of(source)?,
        None => Value::Null,
    };

    let board_meta = meta_object(column(board, "metadata")?, "metadata")?;
    let source_meta = match primary {
        Some(source) => meta_object(column(source, "metadata")?, "metadata")?,
        None => None,
    };
    let board_part = board_metadata_part(board_meta, source_meta, primary);
    let board_id = column(board, "id")?.clone();

    Ok(WireInput {
        board,
        work,
        primary,
        ordered,
        board_kind,
        board_id,
        external,
        source_meta,
        board_part,
    })
}

fn work_item_object(input: &WireInput<'_>) -> Result<Map<String, Value>, CardWireError> {
    let work = input.work;
    let primary = input.primary;
    let sources_wire = input
        .ordered
        .iter()
        .map(|source| source_wire(source))
        .collect::<Result<Vec<_>, _>>()?;
    let synced_at = match primary {
        Some(source) => timestamp(source, "synced_at")?,
        None => Value::Null,
    };
    let work_item_metadata = match input.source_meta {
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
        source_value(primary, "provider", Value::String("factory".into()))?,
    );
    work_item.insert(
        "externalId".into(),
        source_value(primary, "external_id", input.board_id.clone())?,
    );
    work_item.insert("key".into(), source_value(primary, "key", Value::Null)?);
    work_item.insert("url".into(), source_value(primary, "url", Value::Null)?);
    work_item.insert("title".into(), column(work, "title")?.clone());
    work_item.insert("state".into(), source_value(primary, "state", Value::Null)?);
    work_item.insert(
        "labels".into(),
        source_value(primary, "labels", Value::Array(Vec::new()))?,
    );
    work_item.insert(
        "author".into(),
        source_value(primary, "author", Value::Null)?,
    );
    work_item.insert(
        "parentWorkItemId".into(),
        column(work, "parent_work_item_id")?.clone(),
    );
    work_item.insert("metadata".into(), work_item_metadata);
    work_item.insert("revision".into(), column(work, "revision")?.clone());
    work_item.insert("syncedAt".into(), synced_at);
    work_item.insert("createdAt".into(), timestamp(work, "created_at")?);
    work_item.insert("updatedAt".into(), timestamp(work, "updated_at")?);
    Ok(work_item)
}

fn card_object(
    input: &WireInput<'_>,
    work_item: Map<String, Value>,
) -> Result<Value, CardWireError> {
    let board = input.board;
    let work = input.work;
    let mut outer = Map::new();
    if let Some(map) = input.source_meta {
        for (key, value) in map {
            outer.insert(key.clone(), value.clone());
        }
    }
    if let Some(part) = &input.board_part {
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
    card.insert("id".into(), input.board_id.clone());
    card.insert("orgId".into(), column(board, "org_id")?.clone());
    card.insert(
        "factoryProjectId".into(),
        string_column(board, "factory_project_id")?,
    );
    card.insert(
        "board".into(),
        input
            .board_kind
            .map_or(Value::Null, |kind| Value::String(kind.into())),
    );
    card.insert("externalSource".into(), input.external.clone());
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

fn wire_card(
    board: &Value,
    work: &Value,
    sources: &[Value],
    retained_review: bool,
) -> Result<Value, CardWireError> {
    let input = collect_input(board, work, sources, retained_review)?;
    let work_item = work_item_object(&input)?;
    card_object(&input, work_item)
}

pub fn checked_card(card: &Value) -> Result<(), CardWireError> {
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

pub fn stored_on_review(board: &Value) -> bool {
    board.get("board").and_then(Value::as_str) == Some("review")
}

pub fn joined_card_wire(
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
        let history = match column(row, "stage_history")? {
            Value::Null => Vec::new(),
            Value::Array(entries) => entries
                .iter()
                .map(|entry| {
                    let mut entry = entry.clone();
                    if let Some(map) = entry.as_object_mut()
                        && map.get("stage").and_then(Value::as_str) == Some("review")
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
        match wire.as_object_mut() {
            Some(card) => {
                card.insert("board".into(), Value::String("review".into()));
            }
            None => return Err(CardWireError::Shape("card")),
        }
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
    let parsed = DateTime::parse_from_rfc3339(raw).map_or_else(
        |_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f").map(|at| at.and_utc()),
        |at| Ok(at.with_timezone(&Utc)),
    );
    let at = match parsed {
        Ok(at) => at,
        Err(_) => return None,
    };
    (0..=9999)
        .contains(&at.year())
        .then(|| at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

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

pub fn unprefixed_external_id<'a>(
    source_type: &str,
    workspace: Option<&str>,
    external_id: &'a str,
) -> &'a str {
    let prefixed = external_id
        .strip_prefix(source_type)
        .and_then(|tail| tail.strip_prefix(':'));
    let stripped = prefixed.and_then(|tail| match workspace.filter(|value| !value.is_empty()) {
        Some(workspace) => tail
            .strip_prefix(workspace)
            .and_then(|tail| tail.strip_prefix(':')),
        None => Some(tail),
    });
    match stripped {
        Some(tail) => tail,
        None => external_id,
    }
}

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

pub fn owns_provider_key(integration: &str, kind: &str, key: &str) -> bool {
    if SHARED_PROVIDER_KEYS.contains(&key) {
        return true;
    }
    if kind == "slack-thread" {
        return false;
    }
    adapter_provider_keys(integration).contains(&key)
}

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
