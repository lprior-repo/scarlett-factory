use super::*;
use std::collections::HashMap;

pub(super) const DEFAULT_REQUEST_CONTEXT: &str = "{\"factoryInteractive\":true,\"mastra__messageAuthor\":{\"id\":\"local\",\"name\":\"Local user\"},\"user\":{\"id\":\"local\",\"name\":\"Local user\",\"organizationId\":\"local\",\"organizationMembershipIds\":[\"local\"]}}";
const IDENTITY_CONFLICT_MESSAGE: &str = "One or more dataset item identities conflict with previously accepted items.";
const EXTERNAL_ID_INVALID_MESSAGE: &str = "Dataset item externalId must be a non-empty string.";
const EXTERNAL_ID_TYPE_MESSAGE: &str = "Dataset item externalId must be a string or null.";
const REQUEST_CONTEXT_TYPE_MESSAGE: &str = "Dataset item requestContext must be an object.";
const TOOL_POLICY_MESSAGE: &str = "Dataset item unmockedToolPolicy must be 'allow' or 'deny'.";
const SCORER_IDS_MESSAGE: &str = "Dataset item scorerIds must be an array of strings.";
pub(super) const HISTORY_ROW_CAP: i64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ItemRejection {
    ExternalIdEmpty,
    ExternalIdType,
    InputMissing,
    RequestContextType,
    ToolPolicyInvalid,
    ScorerIdsInvalid,
    NonFinitePayload,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdentityConflictReason {
    Deleted,
    PayloadMismatch,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct IdentityConflict {
    pub index: usize,
    pub external_id: String,
    pub reason: IdentityConflictReason,
}

#[derive(Debug, PartialEq)]
pub(super) enum ItemResolution {
    Replayed {
        first_id: String,
        external_id: String,
    },
    Inserted(usize),
}

#[derive(Debug)]
pub(super) struct InsertPlan {
    pub resolutions: Vec<ItemResolution>,
    pub inserts: Vec<Value>,
}

#[derive(Debug, PartialEq)]
pub(super) enum PlanFailure {
    Corrupt(String),
    Overflow,
    Conflicts(Vec<IdentityConflict>),
}

#[derive(Debug, sqlx::FromRow)]
pub(super) struct HistoryGroup {
    pub external_id: String,
    pub id_count: i64,
    pub row_count: i64,
    pub first_id: String,
    pub first_payload: Value,
    pub current_id: Option<String>,
    pub current_projection: Option<Value>,
}

pub(super) fn reject_item(item: &Value) -> Option<ItemRejection> {
    match item.get("externalId") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.is_empty() => return Some(ItemRejection::ExternalIdEmpty),
        Some(Value::String(_)) => {}
        Some(_) => return Some(ItemRejection::ExternalIdType),
    }
    if item.get("input").filter(|value| !value.is_null()).is_none() {
        return Some(ItemRejection::InputMissing);
    }
    if item
        .get("requestContext")
        .filter(|value| !value.is_object())
        .is_some()
    {
        return Some(ItemRejection::RequestContextType);
    }
    match item.get("unmockedToolPolicy") {
        None => {}
        Some(Value::String(policy)) if policy == "allow" || policy == "deny" => {}
        Some(_) => return Some(ItemRejection::ToolPolicyInvalid),
    }
    if let Some(scorer_ids) = item.get("scorerIds") {
        let valid = scorer_ids.as_array().is_some_and(|items| {
            items
                .iter()
                .all(|item| item.as_str().is_some())
        });
        if !valid {
            return Some(ItemRejection::ScorerIdsInvalid);
        }
    }
    nonfinite_path(item, "item").map(|_| ItemRejection::NonFinitePayload)
}

fn nonfinite_path(value: &Value, path: &str) -> Option<String> {
    match value {
        Value::Number(number) => number
            .as_f64()
            .map_or(true, |value| !value.is_finite())
            .then(|| path.to_owned()),
        Value::Object(map) => map.iter().find_map(|(key, value)| {
            nonfinite_path(value, &format!("{path}.{key}"))
        }),
        Value::Array(items) => items.iter().enumerate().find_map(|(index, value)| {
            nonfinite_path(value, &format!("{path}[{index}]"))
        }),
        _ => None,
    }
}

pub(super) fn item_rejection_response(rejection: ItemRejection, headers: &HeaderMap) -> Response {
    let message = match rejection {
        ItemRejection::ExternalIdEmpty => EXTERNAL_ID_INVALID_MESSAGE,
        ItemRejection::ExternalIdType => EXTERNAL_ID_TYPE_MESSAGE,
        ItemRejection::InputMissing => "input is required",
        ItemRejection::RequestContextType => REQUEST_CONTEXT_TYPE_MESSAGE,
        ItemRejection::ToolPolicyInvalid => TOOL_POLICY_MESSAGE,
        ItemRejection::ScorerIdsInvalid => SCORER_IDS_MESSAGE,
        ItemRejection::NonFinitePayload => "Dataset item payload must be JSON-serializable: non-finite number would become null.",
    };
    native_json(StatusCode::BAD_REQUEST, json!({"error": message}), headers)
}

pub(super) fn identity_conflict_response(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error": IDENTITY_CONFLICT_MESSAGE}),
        headers,
    )
}

pub(super) fn corrupt_history_response(external_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": format!("Dataset item identity history is corrupt for externalId: {external_id}")}),
        headers,
    )
}

pub(super) fn history_overflow_response(dataset_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": format!("Dataset identity history overflow for dataset: {dataset_id}")}),
        headers,
    )
}

pub(super) fn item_external_id(item: &Value) -> Option<&str> {
    item.get("externalId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(super) fn collect_external_ids(items: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = items
        .iter()
        .filter_map(item_external_id)
        .map(str::to_owned)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn default_request_context_value() -> Value {
    serde_json::from_str(DEFAULT_REQUEST_CONTEXT).unwrap_or(Value::Null)
}

pub(super) fn effective_request_context(item: &Value) -> Value {
    match item.get("requestContext").filter(|value| value.is_object()) {
        Some(Value::Object(caller)) => {
            let mut merged = serde_json::from_str::<serde_json::Map<String, Value>>(
                DEFAULT_REQUEST_CONTEXT,
            )
            .unwrap_or_default();
            for (key, value) in caller {
                merged.insert(key.clone(), value.clone());
            }
            Value::Object(merged)
        }
        _ => default_request_context_value(),
    }
}

pub(super) fn submitted_request_context(item: &Value) -> Value {
    item.get("requestContext")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

fn normalized(value: &Value) -> Value {
    match value {
        Value::Number(number) => match number.as_f64().filter(|f| f.fract() == 0.0 && f.abs() <= 9.0e18) {
            Some(f) => json!(f as i64),
            None => json!(number.as_f64().unwrap_or(0.0)),
        },
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map
                .iter()
                .map(|(key, value)| (key.clone(), normalized(value)))
                .collect();
            entries.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            Value::Object(entries.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(normalized).collect()),
        other => other.clone(),
    }
}

fn payload_fields(payload: &Value, request_context: Value) -> Value {
    json!([
        payload.get("input").cloned().unwrap_or(Value::Null),
        payload.get("groundTruth").cloned().unwrap_or(Value::Null),
        payload.get("expectedTrajectory").cloned().unwrap_or(Value::Null),
        payload.get("toolMocks").cloned().unwrap_or(Value::Null),
        payload.get("unmockedToolPolicy").cloned().unwrap_or(Value::Null),
        payload.get("scorerIds").cloned().unwrap_or(Value::Null),
        request_context,
        payload.get("metadata").cloned().unwrap_or(Value::Null),
        payload.get("source").cloned().unwrap_or(Value::Null),
    ])
}

fn canonical_payload(payload: &Value, request_context: &Value) -> Value {
    payload_fields(&normalized(payload), request_context.clone())
}

pub(super) fn canonical_stored_payload(group: &HistoryGroup) -> Value {
    canonical_payload(
        &group.first_payload,
        &group
            .first_payload
            .get("requestContext")
            .cloned()
            .unwrap_or(Value::Null),
    )
}

fn payloads_equal(left: &Value, right: &Value) -> bool {
    normalized(left) == normalized(right)
}

pub(super) fn plan_dataset_items(
    items: &[Value],
    groups: &[HistoryGroup],
    single_route: bool,
) -> Result<InsertPlan, PlanFailure> {
    if let Some(group) = groups.iter().find(|group| group.id_count > 1) {
        return Err(PlanFailure::Corrupt(group.external_id.clone()));
    }
    if groups.iter().any(|group| group.row_count > HISTORY_ROW_CAP) {
        return Err(PlanFailure::Overflow);
    }
    let accepted: HashMap<&str, &HistoryGroup> = groups
        .iter()
        .map(|group| (group.external_id.as_str(), group))
        .collect();
    let mut conflicts: Vec<IdentityConflict> = Vec::new();
    let mut inserts: Vec<Value> = Vec::new();
    let mut resolutions: Vec<ItemResolution> = Vec::new();
    let mut request_local: HashMap<&str, usize> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        let normalized_item = normalized(item);
        let request_context = if single_route {
            effective_request_context(item)
        } else {
            submitted_request_context(item)
        };
        let submitted = canonical_payload(&normalized_item, &request_context);
        let Some(external_id) = item_external_id(item) else {
            inserts.push(normalized_item);
            resolutions.push(ItemResolution::Inserted(inserts.len() - 1));
            continue;
        };
        if let Some(group) = accepted.get(external_id) {
            if group.current_id.is_none() {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::Deleted,
                });
            } else if !payloads_equal(&submitted, &canonical_stored_payload(group)) {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::PayloadMismatch,
                });
            } else {
                resolutions.push(ItemResolution::Replayed {
                    first_id: group.first_id.clone(),
                    external_id: external_id.to_owned(),
                });
            }
            continue;
        }
        if let Some(&local_index) = request_local.get(external_id) {
            let matched = inserts.get(local_index).is_some_and(|local| {
                payloads_equal(&submitted, &canonical_payload(local, &request_context))
            });
            if !matched {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::PayloadMismatch,
                });
            }
            resolutions.push(ItemResolution::Inserted(local_index));
            continue;
        }
        inserts.push(normalized_item);
        request_local.insert(external_id, inserts.len() - 1);
        resolutions.push(ItemResolution::Inserted(inserts.len() - 1));
    }
    if !conflicts.is_empty() {
        return Err(PlanFailure::Conflicts(conflicts));
    }
    Ok(InsertPlan {
        resolutions,
        inserts,
    })
}


const ROW_PROJECTION: &str = "(to_jsonb(m) - 'createdAtZ' - 'updatedAtZ' - 'validTo' - 'isDeleted'\n     - CASE WHEN m.input IS NULL THEN 'input' ELSE '__none__' END\n     - CASE WHEN m.\"groundTruth\" IS NULL THEN 'groundTruth' ELSE '__none__' END\n     - CASE WHEN m.\"expectedTrajectory\" IS NULL THEN 'expectedTrajectory' ELSE '__none__' END\n     - CASE WHEN m.\"toolMocks\" IS NULL THEN 'toolMocks' ELSE '__none__' END\n     - CASE WHEN m.\"unmockedToolPolicy\" IS NULL THEN 'unmockedToolPolicy' ELSE '__none__' END\n     - CASE WHEN m.\"scorerIds\" IS NULL THEN 'scorerIds' ELSE '__none__' END\n     - CASE WHEN m.\"requestContext\" IS NULL THEN 'requestContext' ELSE '__none__' END\n     - CASE WHEN m.metadata IS NULL THEN 'metadata' ELSE '__none__' END\n     - CASE WHEN m.source IS NULL THEN 'source' ELSE '__none__' END)\n     || jsonb_build_object('externalId', m.\"externalId\", 'organizationId', m.\"organizationId\", 'projectId', m.\"projectId\")";

pub(super) async fn fetch_identity_history(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    external_ids: &[String],
) -> sqlx::Result<Vec<HistoryGroup>> {
    let query = format!(
        "WITH scoped AS (SELECT id, \"externalId\", \"organizationId\", \"projectId\", \"datasetVersion\", \"validTo\", \"isDeleted\", input, \"groundTruth\", \"expectedTrajectory\", \"toolMocks\", \"unmockedToolPolicy\", \"scorerIds\", \"requestContext\", metadata, source FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"externalId\"=ANY($2::text[])), ranked_all AS (SELECT s.*, row_number() OVER (PARTITION BY s.\"externalId\" ORDER BY s.\"datasetVersion\" ASC, s.id ASC) AS first_rn FROM scoped s), open_ranked AS (SELECT r.id, r.\"externalId\", r.\"datasetVersion\", row_number() OVER (PARTITION BY r.\"externalId\" ORDER BY r.\"datasetVersion\" DESC, r.id DESC) AS current_rn FROM ranked_all r WHERE r.\"validTo\" IS NULL AND NOT r.\"isDeleted\"), group_stats AS (SELECT \"externalId\", count(DISTINCT id) AS id_count, count(*) AS row_count FROM scoped GROUP BY \"externalId\"), firsts AS (SELECT r.\"externalId\" AS f_ext, r.id AS first_id, r.input, r.\"groundTruth\", r.\"expectedTrajectory\", r.\"toolMocks\", r.\"unmockedToolPolicy\", r.\"scorerIds\", r.\"requestContext\", r.metadata, r.source FROM ranked_all r WHERE r.first_rn=1), currents AS (SELECT o.\"externalId\" AS c_ext, o.id AS current_id, {ROW_PROJECTION} AS current_projection FROM open_ranked o JOIN scoped m ON m.id=o.id AND m.\"datasetVersion\"=o.\"datasetVersion\" WHERE o.current_rn=1) SELECT gs.\"externalId\" AS external_id, gs.id_count, gs.row_count, f.first_id, jsonb_build_object('input', f.input, 'groundTruth', f.\"groundTruth\", 'expectedTrajectory', f.\"expectedTrajectory\", 'toolMocks', f.\"toolMocks\", 'unmockedToolPolicy', f.\"unmockedToolPolicy\", 'scorerIds', f.\"scorerIds\", 'requestContext', f.\"requestContext\", 'metadata', f.metadata, 'source', f.source) AS first_payload, c.current_id, c.current_projection FROM group_stats gs JOIN firsts f ON f.f_ext=gs.\"externalId\" LEFT JOIN currents c ON c.c_ext=gs.\"externalId\""
    );
    sqlx::query_as::<_, HistoryGroup>(&query)
        .bind(dataset_id)
        .bind(external_ids)
        .fetch_all(connection)
        .await
}

fn json_field_strict(value: &Value, name: &str) -> Option<String> {
    value
        .get(name)
        .and_then(|field| serde_json::to_string(field).ok())
}

pub(super) async fn insert_planned_item(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    version: i32,
    item: &Value,
    external_id: Option<&str>,
    request_context: Option<Value>,
) -> sqlx::Result<Value> {
    let query = format!(
        "INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING {}",
        ROW_PROJECTION
            .replace("to_jsonb(m)", "to_jsonb(mastra_dataset_items)")
            .replace("m.", "")
    );
    sqlx::query_scalar::<_, Value>(&query)
        .bind(dataset_id)
        .bind(version)
        .bind(external_id)
        .bind(json_field_strict(item, "input"))
        .bind(json_field_strict(item, "groundTruth"))
        .bind(request_context.map(|value| serde_json::to_string(&value).unwrap_or_else(|_| Value::Null.to_string())))
        .bind(json_field_strict(item, "metadata"))
        .bind(json_field_strict(item, "source"))
        .bind(json_field_strict(item, "expectedTrajectory"))
        .bind(json_field_strict(item, "toolMocks"))
        .bind(item.get("unmockedToolPolicy").and_then(Value::as_str))
        .bind(json_field_strict(item, "scorerIds"))
        .fetch_one(connection)
        .await
}

pub(super) async fn current_item_projection(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    item_id: &str,
) -> sqlx::Result<Option<Value>> {
    let query = format!(
        "SELECT {ROW_PROJECTION} FROM mastra_dataset_items m WHERE m.\"datasetId\"=$1 AND m.id=$2 AND m.\"validTo\" IS NULL AND NOT m.\"isDeleted\""
    );
    sqlx::query_scalar::<_, Value>(&query)
        .bind(dataset_id)
        .bind(item_id)
        .fetch_optional(connection)
        .await
}

#[cfg(test)]
#[path = "factory-mastra-api-datasets-idempotency-tests.rs"]
mod tests;