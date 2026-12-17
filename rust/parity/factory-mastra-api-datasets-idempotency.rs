use super::*;
use std::collections::HashMap;

pub(super) const DEFAULT_REQUEST_CONTEXT: &str = "{\"factoryInteractive\":true,\"mastra__messageAuthor\":{\"id\":\"local\",\"name\":\"Local user\"},\"user\":{\"id\":\"local\",\"name\":\"Local user\",\"organizationId\":\"local\",\"organizationMembershipIds\":[\"local\"]}}";
const IDENTITY_CONFLICT_MESSAGE: &str = "One or more dataset item identities conflict with previously accepted items.";
const EXTERNAL_ID_INVALID_MESSAGE: &str = "Dataset item externalId must be a non-empty string.";
pub(super) const HISTORY_ROW_CAP: i64 = 4096;
const ITEM_PROJECTION: &str = "jsonb_strip_nulls(to_jsonb(mastra_dataset_items)-'createdAtZ'-'updatedAtZ'-'validTo'-'isDeleted') || jsonb_build_object('externalId',mastra_dataset_items.\"externalId\",'organizationId',mastra_dataset_items.\"organizationId\",'projectId',mastra_dataset_items.\"projectId\")";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ItemRejection {
    ExternalIdEmpty,
    InputMissing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdentityConflictReason {
    Deleted,
    PayloadMismatch,
}

#[derive(Clone, Debug)]
pub(super) struct IdentityConflict {
    pub index: usize,
    pub external_id: String,
    pub reason: IdentityConflictReason,
}

#[derive(Debug, PartialEq)]
pub(super) enum ItemResolution {
    Replayed(String),
    Inserted(usize),
}

#[derive(Debug)]
pub(super) struct InsertPlan {
    pub resolutions: Vec<ItemResolution>,
    pub inserts: Vec<Value>,
}

#[derive(Debug)]
pub(super) enum PlanFailure {
    Corrupt(String),
    Conflicts(Vec<IdentityConflict>),
}

#[derive(Debug, sqlx::FromRow)]
pub(super) struct HistoryGroup {
    pub external_id: String,
    pub id_count: i64,
    pub first_id: String,
    pub first_payload: Value,
    pub current_id: Option<String>,
    pub current_is_deleted: bool,
}

pub(super) fn reject_item(item: &Value) -> Option<ItemRejection> {
    if item
        .get("externalId")
        .and_then(Value::as_str)
        .is_some_and(str::is_empty)
    {
        return Some(ItemRejection::ExternalIdEmpty);
    }
    item.get("input")
        .filter(|value| !value.is_null())
        .is_none()
        .then_some(ItemRejection::InputMissing)
}

pub(super) fn item_rejection_response(rejection: ItemRejection, headers: &HeaderMap) -> Response {
    let message = match rejection {
        ItemRejection::ExternalIdEmpty => EXTERNAL_ID_INVALID_MESSAGE,
        ItemRejection::InputMissing => "input is required",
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

pub(super) fn canonical_external_id(item: &Value) -> Result<Option<String>, ItemRejection> {
    let Some(raw) = item.get("externalId") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    if let Some(text) = raw.as_str() {
        if text.is_empty() {
            return Err(ItemRejection::ExternalIdEmpty);
        }
        return Ok(Some(text.to_owned()));
    }
    if raw.as_bool() == Some(false) {
        return Ok(None);
    }
    if let Some(number) = raw.as_f64() {
        if number == 0.0 {
            return Ok(None);
        }
        if number.fract() == 0.0 && number.abs() <= 9.0e18 {
            return Ok(Some(format!("{}", number as i64)));
        }
        return Ok(Some(format!("{}", number)));
    }
    Ok(serde_json::to_string(raw).ok())
}

fn default_request_context_value() -> Value {
    serde_json::from_str(DEFAULT_REQUEST_CONTEXT).unwrap_or(Value::Null)
}

fn normalized(value: &Value) -> Value {
    match value {
        Value::Number(number) => {
            match number.as_f64().filter(|f| f.fract() == 0.0 && f.abs() <= 9.0e18) {
                Some(f) => json!(f as i64),
                None => json!(number.as_f64().unwrap_or(0.0)),
            }
        }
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

pub(super) fn canonical_submitted_payload(item: &Value, inject_default_context: bool) -> Value {
    let request_context = item
        .get("requestContext")
        .filter(|value| !value.is_null())
        .cloned()
        .or_else(|| inject_default_context.then(default_request_context_value))
        .unwrap_or(Value::Null);
    payload_fields(item, request_context)
}

pub(super) fn canonical_stored_payload(payload: &Value) -> Value {
    let request_context = payload
        .get("requestContext")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    payload_fields(payload, request_context)
}

fn payloads_equal(left: &Value, right: &Value) -> bool {
    normalized(left) == normalized(right)
}

pub(super) fn plan_dataset_items(
    items: &[Value],
    groups: &[HistoryGroup],
    inject_default_context: bool,
) -> Result<InsertPlan, PlanFailure> {
    if let Some(group) = groups.iter().find(|group| group.id_count > 1) {
        return Err(PlanFailure::Corrupt(group.external_id.clone()));
    }
    let accepted: HashMap<&str, &HistoryGroup> = groups
        .iter()
        .map(|group| (group.external_id.as_str(), group))
        .collect();
    let mut conflicts: Vec<IdentityConflict> = Vec::new();
    let mut inserts: Vec<Value> = Vec::new();
    let mut resolutions: Vec<ItemResolution> = Vec::new();
    let mut request_local: HashMap<String, usize> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        let external_id = canonical_external_id(item).ok().flatten();
        let Some(external_id) = external_id else {
            inserts.push(item.clone());
            resolutions.push(ItemResolution::Inserted(inserts.len() - 1));
            continue;
        };
        if let Some(group) = accepted.get(external_id.as_str()) {
            let current_missing = group.current_id.is_none() || group.current_is_deleted;
            if current_missing {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.clone(),
                    reason: IdentityConflictReason::Deleted,
                });
            } else if !payloads_equal(
                &canonical_submitted_payload(item, inject_default_context),
                &canonical_stored_payload(&group.first_payload),
            ) {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.clone(),
                    reason: IdentityConflictReason::PayloadMismatch,
                });
            } else {
                resolutions.push(ItemResolution::Replayed(group.first_id.clone()));
            }
            continue;
        }
        if let Some(&local_index) = request_local.get(external_id.as_str()) {
            let matched = inserts.get(local_index).is_some_and(|local| {
                payloads_equal(
                    &canonical_submitted_payload(item, inject_default_context),
                    &canonical_submitted_payload(local, inject_default_context),
                )
            });
            if !matched {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.clone(),
                    reason: IdentityConflictReason::PayloadMismatch,
                });
            }
            resolutions.push(ItemResolution::Inserted(local_index));
            continue;
        }
        inserts.push(item.clone());
        request_local.insert(external_id.clone(), inserts.len() - 1);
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

pub(super) fn collect_external_ids(items: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = items
        .iter()
        .filter_map(|item| canonical_external_id(item).ok().flatten())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub(super) async fn count_identity_history(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    external_ids: &[String],
) -> sqlx::Result<i64> {
    sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"externalId\"=ANY($2::text[])",
    )
    .bind(dataset_id)
    .bind(external_ids)
    .fetch_one(connection)
    .await
}

pub(super) async fn fetch_identity_history(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    external_ids: &[String],
) -> sqlx::Result<Vec<HistoryGroup>> {
    sqlx::query_as::<_, HistoryGroup>(
        "WITH scoped AS (SELECT id, \"externalId\", \"datasetVersion\", \"validTo\", \"isDeleted\", input, \"groundTruth\", \"expectedTrajectory\", \"toolMocks\", \"unmockedToolPolicy\", \"scorerIds\", \"requestContext\", metadata, source FROM mastra_dataset_items WHERE \"datasetId\"=$1 AND \"externalId\"=ANY($2::text[])), id_counts AS (SELECT \"externalId\", count(DISTINCT id) AS id_count FROM scoped GROUP BY \"externalId\"), ranked AS (SELECT s.*, row_number() OVER (PARTITION BY s.\"externalId\" ORDER BY s.\"datasetVersion\" ASC, s.id ASC) AS first_rn, row_number() OVER (PARTITION BY s.\"externalId\" ORDER BY (s.\"validTo\" IS NULL) DESC, s.\"datasetVersion\" DESC, s.id DESC) AS current_rn FROM scoped s), firsts AS (SELECT DISTINCT ON (\"externalId\") \"externalId\" AS f_ext, id AS first_id, jsonb_build_object('input', input, 'groundTruth', \"groundTruth\", 'expectedTrajectory', \"expectedTrajectory\", 'toolMocks', \"toolMocks\", 'unmockedToolPolicy', \"unmockedToolPolicy\", 'scorerIds', \"scorerIds\", 'requestContext', \"requestContext\", 'metadata', metadata, 'source', source) AS first_payload FROM ranked WHERE first_rn=1), currents AS (SELECT DISTINCT ON (\"externalId\") \"externalId\" AS c_ext, id AS current_id, \"isDeleted\" AS current_is_deleted FROM ranked WHERE current_rn=1) SELECT c.\"externalId\" AS external_id, c.id_count, f.first_id, f.first_payload, cu.current_id, cu.current_is_deleted FROM id_counts c JOIN firsts f ON f.f_ext=c.\"externalId\" LEFT JOIN currents cu ON cu.c_ext=c.\"externalId\""
    )
    .bind(dataset_id)
    .bind(external_ids)
    .fetch_all(connection)
    .await
}

pub(super) async fn insert_planned_item(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    version: i32,
    item: &Value,
    external_id: Option<&str>,
    request_context: Option<String>,
) -> sqlx::Result<Value> {
    let query = format!(
        "INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING {ITEM_PROJECTION}"
    );
    sqlx::query_scalar::<_, Value>(&query)
        .bind(dataset_id)
        .bind(version)
        .bind(external_id)
        .bind(json_field(item, "input"))
        .bind(json_field(item, "groundTruth"))
        .bind(request_context)
        .bind(json_field(item, "metadata"))
        .bind(json_field(item, "source"))
        .bind(json_field(item, "expectedTrajectory"))
        .bind(json_field(item, "toolMocks"))
        .bind(item.get("unmockedToolPolicy").and_then(Value::as_str))
        .bind(json_field(item, "scorerIds"))
        .fetch_one(connection)
        .await
}

pub(super) async fn current_item_projection(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    item_id: &str,
) -> sqlx::Result<Option<Value>> {
    let query = format!(
        "SELECT {ITEM_PROJECTION} FROM mastra_dataset_items WHERE mastra_dataset_items.\"datasetId\"=$1 AND mastra_dataset_items.id=$2 AND mastra_dataset_items.\"validTo\" IS NULL AND NOT mastra_dataset_items.\"isDeleted\""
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