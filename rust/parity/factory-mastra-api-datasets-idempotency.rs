use super::*;
use std::collections::HashMap;

const DEFAULT_REQUEST_CONTEXT: &str = "{\"factoryInteractive\":true,\"mastra__messageAuthor\":{\"id\":\"local\",\"name\":\"Local user\"},\"user\":{\"id\":\"local\",\"name\":\"Local user\",\"organizationId\":\"local\",\"organizationMembershipIds\":[\"local\"]}}";
const IDENTITY_CONFLICT_MESSAGE: &str = "One or more dataset item identities conflict with previously accepted items.";
const EXTERNAL_ID_INVALID_MESSAGE: &str = "Dataset item externalId must be a non-empty string.";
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

fn default_request_context() -> Value {
    serde_json::from_str(DEFAULT_REQUEST_CONTEXT).unwrap_or(Value::Null)
}

fn normalized(value: &Value) -> Value {
    match value {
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

pub(super) fn canonical_submitted_payload(item: &Value) -> Value {
    let request_context = item
        .get("requestContext")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(default_request_context);
    payload_fields(item, request_context)
}

pub(super) fn canonical_stored_payload(row: &Value) -> Value {
    let request_context = row
        .get("requestContext")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or(Value::Null);
    payload_fields(row, request_context)
}

fn payloads_equal(left: &Value, right: &Value) -> bool {
    normalized(left) == normalized(right)
}

struct AcceptedIdentity<'a> {
    first: Value,
    current: Option<&'a Value>,
}

pub(super) fn plan_dataset_items(
    items: &[Value],
    history: &[Value],
) -> Result<InsertPlan, Vec<IdentityConflict>> {
    let mut accepted: HashMap<&str, AcceptedIdentity> = HashMap::new();
    for row in history {
        let Some(external_id) = row.get("externalId").and_then(Value::as_str) else {
            continue;
        };
        let entry = accepted
            .entry(external_id)
            .or_insert_with(|| AcceptedIdentity {
                first: row.clone(),
                current: None,
            });
        if row.get("validTo").is_none_or(Value::is_null) {
            entry.current = if row
                .get("isDeleted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                None
            } else {
                Some(row)
            };
        }
    }
    let mut conflicts = Vec::new();
    let mut inserts: Vec<Value> = Vec::new();
    let mut resolutions: Vec<ItemResolution> = Vec::new();
    let mut request_local: HashMap<&str, usize> = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        let external_id = item
            .get("externalId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let Some(external_id) = external_id else {
            inserts.push(item.clone());
            resolutions.push(ItemResolution::Inserted(inserts.len() - 1));
            continue;
        };
        if let Some(entry) = accepted.get(external_id) {
            match entry.current {
                None => conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::Deleted,
                }),
                Some(_) if !payloads_equal(
                    &canonical_submitted_payload(item),
                    &canonical_stored_payload(&entry.first),
                ) => conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::PayloadMismatch,
                }),
                Some(current) => resolutions.push(ItemResolution::Replayed(
                    current
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                )),
            }
            continue;
        }
        if let Some(&local_index) = request_local.get(external_id) {
            if !payloads_equal(
                &canonical_submitted_payload(item),
                &canonical_submitted_payload(&inserts[local_index]),
            ) {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::PayloadMismatch,
                });
            }
            resolutions.push(ItemResolution::Inserted(local_index));
            continue;
        }
        inserts.push(item.clone());
        request_local.insert(external_id, inserts.len() - 1);
        resolutions.push(ItemResolution::Inserted(inserts.len() - 1));
    }
    if !conflicts.is_empty() {
        return Err(conflicts);
    }
    Ok(InsertPlan {
        resolutions,
        inserts,
    })
}

pub(super) fn collect_external_ids(items: &[Value]) -> Vec<String> {
    let mut ids: Vec<String> = items
        .iter()
        .filter_map(|item| item.get("externalId").and_then(Value::as_str))
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub(super) async fn fetch_identity_history(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    external_ids: &[String],
) -> sqlx::Result<Vec<Value>> {
    sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('id',mastra_dataset_items.id,'externalId',mastra_dataset_items.\"externalId\",'validTo',mastra_dataset_items.\"validTo\",'isDeleted',mastra_dataset_items.\"isDeleted\",'input',mastra_dataset_items.input,'groundTruth',mastra_dataset_items.\"groundTruth\",'expectedTrajectory',mastra_dataset_items.\"expectedTrajectory\",'toolMocks',mastra_dataset_items.\"toolMocks\",'unmockedToolPolicy',mastra_dataset_items.\"unmockedToolPolicy\",'scorerIds',mastra_dataset_items.\"scorerIds\",'requestContext',mastra_dataset_items.\"requestContext\",'metadata',mastra_dataset_items.metadata,'source',mastra_dataset_items.source) FROM mastra_dataset_items WHERE mastra_dataset_items.\"datasetId\"=$1 AND mastra_dataset_items.\"externalId\"=ANY($2::text[]) ORDER BY mastra_dataset_items.\"datasetVersion\"",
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
) -> sqlx::Result<(String, Value)> {
    let request_context = json_field(item, "requestContext")
        .unwrap_or_else(|| DEFAULT_REQUEST_CONTEXT.to_owned());
    let query = format!(
        "INSERT INTO mastra_dataset_items(id,\"datasetId\",\"datasetVersion\",\"externalId\",\"isDeleted\",input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\") VALUES(gen_random_uuid()::text,$1,$2,$3,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,$8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING mastra_dataset_items.id, {ITEM_PROJECTION}"
    );
    sqlx::query_as::<_, (String, Value)>(&query)
        .bind(dataset_id)
        .bind(version)
        .bind(item.get("externalId").and_then(Value::as_str))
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