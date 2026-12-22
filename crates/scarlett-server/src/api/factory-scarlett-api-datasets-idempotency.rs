use super::*;
use base64::{
    Engine, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use sqlx::types::Json;

pub(super) const ITEM_RESPONSE_LIMIT: usize = 8 * 1024 * 1024;
const RESERVED_CONTEXT_KEYS: &[&str] = &[
    "scarlett__resourceId",
    "scarlett__threadId",
    "scarlett__scopes",
    "scarlett__knowledgePrincipals",
    "scarlett__user",
    "scarlett__normalizedUser",
    "scarlett__userPermissions",
    "scarlett__userRoles",
    "scarlett__authToken",
    "scarlett__isStudio",
    "scarlett__authMode",
    "scarlett__inheritedMemory",
    "scarlett__factoryMemorySettings",
    "scarlett__durableSegments",
    "scarlett__controllerRunBinding",
    "organizationId",
];
const IDENTITY_CONFLICT_MESSAGE: &str =
    "One or more dataset item identities conflict with previously accepted items.";
const EXTERNAL_ID_INVALID_MESSAGE: &str = "Dataset item externalId must be a non-empty string.";
const EXTERNAL_ID_TYPE_MESSAGE: &str = "Dataset item externalId must be a string or null.";
const REQUEST_CONTEXT_TYPE_MESSAGE: &str = "Dataset item requestContext must be an object.";
const TOOL_POLICY_MESSAGE: &str = "Dataset item unmockedToolPolicy must be 'allow' or 'deny'.";
const SCORER_IDS_MESSAGE: &str = "Dataset item scorerIds must be an array of strings.";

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
    Replayed(usize),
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
    Conflicts(Vec<IdentityConflict>),
    ProjectionLimit,
}

#[derive(Debug, sqlx::FromRow)]
pub(super) struct HistoryGroup {
    pub external_id: String,
    pub open_count: i64,
    pub current_deleted: Option<bool>,
    pub current_projection: Option<String>,
    pub current_projection_bytes: Option<i32>,
    pub projections_fit: bool,
}

pub(super) fn reject_item(item: &Value) -> Option<ItemRejection> {
    match item.get("externalId") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) if text.is_empty() => {
            return Some(ItemRejection::ExternalIdEmpty);
        }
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
        let valid = scorer_ids
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item.as_str().is_some()));
        if !valid {
            return Some(ItemRejection::ScorerIdsInvalid);
        }
    }
    has_nonfinite_number(item).then_some(ItemRejection::NonFinitePayload)
}

pub(super) fn has_nonfinite_number(value: &Value) -> bool {
    match value {
        Value::Number(number) => number.as_f64().is_none_or(|value| !value.is_finite()),
        Value::Object(fields) => fields.values().any(has_nonfinite_number),
        Value::Array(items) => items.iter().any(has_nonfinite_number),
        _ => false,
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
        ItemRejection::NonFinitePayload => {
            "Dataset item payload must be JSON-serializable: non-finite number would become null."
        }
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

pub(super) fn item_external_id(item: &Value) -> Option<&str> {
    item.get("externalId")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(super) fn collect_external_ids(items: &[Value]) -> Vec<String> {
    let mut ids: Vec<&str> = items.iter().filter_map(item_external_id).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().map(str::to_owned).collect()
}

pub(super) fn effective_request_context(
    item: &Value,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Value {
    let mut context = serde_json::Map::new();
    let reads_body = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"))
        && headers
            .get(header::CONTENT_LENGTH)
            .is_none_or(|value| value != "0");
    if reads_body {
        merge_context(&mut context, item.get("requestContext"));
    }
    merge_context(&mut context, query.and_then(decode_query_context).as_ref());
    context.insert("user".to_owned(), json!({
        "id":"local", "name":"Local user", "organizationId":"local", "organizationMembershipIds":[]
    }));
    context.insert(
        "scarlett__messageAuthor".to_owned(),
        json!({"id":"local", "name":"Local user"}),
    );
    context.insert("factoryInteractive".to_owned(), Value::Bool(true));
    Value::Object(context)
}

fn decode_query_context(encoded: &str) -> Option<Value> {
    serde_json::from_str(encoded).ok().or_else(|| {
        let base64 = GeneralPurpose::new(
            &alphabet::STANDARD,
            GeneralPurposeConfig::new()
                .with_decode_padding_mode(DecodePaddingMode::Indifferent)
                .with_decode_allow_trailing_bits(true),
        );
        let standardized: Vec<u8> = encoded
            .bytes()
            .take_while(|byte| *byte != b'=')
            .filter_map(|byte| match byte {
                b'-' => Some(b'+'),
                b'_' => Some(b'/'),
                b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' | b'+' | b'/' => Some(byte),
                _ => None,
            })
            .collect();
        let usable_len = standardized.len() - usize::from(standardized.len() % 4 == 1);
        let bytes = base64.decode(standardized.get(..usable_len)?).ok()?;
        serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok()
    })
}

fn merge_context(context: &mut serde_json::Map<String, Value>, source: Option<&Value>) {
    match source {
        Some(Value::Object(entries)) => context.extend(
            entries
                .iter()
                .filter(|(key, _)| {
                    key.as_str() != "__proto__" && !RESERVED_CONTEXT_KEYS.contains(&key.as_str())
                })
                .map(|(key, value)| (key.clone(), value.clone())),
        ),
        Some(Value::Array(entries)) => context.extend(
            entries
                .iter()
                .enumerate()
                .map(|(index, value)| (index.to_string(), value.clone())),
        ),
        _ => {}
    }
}

fn normalized(value: &Value) -> Value {
    match value {
        Value::Number(number) => match number
            .as_f64()
            .filter(|f| f.fract() == 0.0 && f.abs() <= 9.0e18)
        {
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

fn canonical_payload(payload: &Value, request_context: Option<&Value>) -> Value {
    const FIELDS: [&str; 9] = [
        "input",
        "groundTruth",
        "expectedTrajectory",
        "toolMocks",
        "unmockedToolPolicy",
        "scorerIds",
        "requestContext",
        "metadata",
        "source",
    ];
    Value::Array(
        FIELDS
            .into_iter()
            .map(|field| {
                let value = if field == "requestContext" {
                    request_context.or_else(|| payload.get(field))
                } else {
                    payload.get(field)
                };
                value.map_or(Value::Null, normalized)
            })
            .collect(),
    )
}

pub(super) fn plan_dataset_items(
    items: &[Value],
    groups: &[HistoryGroup],
    single_context: Option<&Value>,
) -> Result<InsertPlan, PlanFailure> {
    if let Some(group) = groups.iter().find(|group| group.open_count > 1) {
        return Err(PlanFailure::Corrupt(group.external_id.clone()));
    }
    if groups.iter().any(|group| !group.projections_fit) {
        return Err(PlanFailure::ProjectionLimit);
    }
    let accepted: HashMap<_, _> = groups
        .iter()
        .enumerate()
        .map(|(index, group)| (group.external_id.as_str(), (index, group)))
        .collect();
    let mut current_payloads = HashMap::new();
    let mut conflicts = Vec::new();
    let mut inserts = Vec::new();
    let mut resolutions = Vec::with_capacity(items.len());
    let mut request_local = HashMap::new();
    for (index, item) in items.iter().enumerate() {
        let Some(external_id) = item_external_id(item) else {
            resolutions.push(ItemResolution::Inserted(inserts.len()));
            inserts.push(normalized(item));
            continue;
        };
        let submitted = canonical_payload(item, single_context);
        if let Some(&(group_index, group)) = accepted.get(external_id) {
            let current = current_payloads
                .entry(group_index)
                .or_insert_with(|| canonical_current_payload(group));
            match current {
                Ok(Some(current)) if *current == submitted => {
                    resolutions.push(ItemResolution::Replayed(group_index))
                }
                Ok(payload) => conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: if payload.is_none() {
                        IdentityConflictReason::Deleted
                    } else {
                        IdentityConflictReason::PayloadMismatch
                    },
                }),
                Err(_) => return Err(PlanFailure::Corrupt(external_id.to_owned())),
            }
        } else if let Some((local_index, first)) = request_local.get(external_id) {
            if *first != submitted {
                conflicts.push(IdentityConflict {
                    index,
                    external_id: external_id.to_owned(),
                    reason: IdentityConflictReason::PayloadMismatch,
                });
            }
            resolutions.push(ItemResolution::Inserted(*local_index));
        } else {
            let local_index = inserts.len();
            inserts.push(normalized(item));
            request_local.insert(external_id, (local_index, submitted));
            resolutions.push(ItemResolution::Inserted(local_index));
        }
    }
    if !conflicts.is_empty() {
        return Err(PlanFailure::Conflicts(conflicts));
    }
    Ok(InsertPlan {
        resolutions,
        inserts,
    })
}

fn canonical_current_payload(group: &HistoryGroup) -> serde_json::Result<Option<Value>> {
    if group.current_deleted != Some(false) {
        return Ok(None);
    }
    group
        .current_projection
        .as_deref()
        .map(|projection| {
            serde_json::from_str(projection).map(|payload| canonical_payload(&payload, None))
        })
        .transpose()
}

const ROW_PROJECTION: &str = "(to_jsonb(m) - 'createdAtZ' - 'updatedAtZ' - 'validTo' - 'isDeleted'\n     - CASE WHEN m.input IS NULL THEN 'input' ELSE '__none__' END\n     - CASE WHEN m.\"groundTruth\" IS NULL THEN 'groundTruth' ELSE '__none__' END\n     - CASE WHEN m.\"expectedTrajectory\" IS NULL THEN 'expectedTrajectory' ELSE '__none__' END\n     - CASE WHEN m.\"toolMocks\" IS NULL THEN 'toolMocks' ELSE '__none__' END\n     - CASE WHEN m.\"unmockedToolPolicy\" IS NULL THEN 'unmockedToolPolicy' ELSE '__none__' END\n     - CASE WHEN m.\"scorerIds\" IS NULL THEN 'scorerIds' ELSE '__none__' END\n     - CASE WHEN m.\"requestContext\" IS NULL THEN 'requestContext' ELSE '__none__' END\n     - CASE WHEN m.metadata IS NULL THEN 'metadata' ELSE '__none__' END\n     - CASE WHEN m.source IS NULL THEN 'source' ELSE '__none__' END)\n     || jsonb_build_object('externalId', m.\"externalId\", 'organizationId', m.\"organizationId\", 'projectId', m.\"projectId\")";

pub(super) async fn fetch_identity_history(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    external_ids: &[String],
) -> sqlx::Result<Vec<HistoryGroup>> {
    let query = format!(
        r#"
        WITH keys AS MATERIALIZED (
            SELECT id, "externalId", "datasetVersion", "validTo", "isDeleted"
            FROM scarlett_dataset_items WHERE "datasetId"=$1 AND "externalId"=ANY($2::text[])
        ), group_stats AS (
            SELECT "externalId", count(DISTINCT id) FILTER (WHERE "validTo" IS NULL) AS open_count
            FROM keys GROUP BY "externalId"
        ), currents AS (
            SELECT DISTINCT ON ("externalId") id, "externalId", "datasetVersion", "isDeleted"
            FROM keys WHERE "validTo" IS NULL ORDER BY "externalId", "datasetVersion" DESC, id DESC
        ), projections AS MATERIALIZED (
            SELECT c."externalId", ({ROW_PROJECTION}) AS body FROM currents c
            JOIN group_stats gs USING ("externalId")
            JOIN scarlett_dataset_items m ON m."datasetId"=$1 AND m.id=c.id AND m."datasetVersion"=c."datasetVersion"
            WHERE gs.open_count=1 AND NOT c."isDeleted"
        ), measured AS MATERIALIZED (
            SELECT *, octet_length(convert_to(body::text,'UTF8')) AS bytes FROM projections
        ), budget AS (
            SELECT COALESCE(sum(bytes),0) <= $3::bigint AS fits FROM measured
        )
        SELECT gs."externalId" AS external_id, gs.open_count, c."isDeleted" AS current_deleted,
               CASE WHEN budget.fits THEN (p.body - 'organizationId' - 'projectId')::text END AS current_projection,
               CASE WHEN budget.fits THEN p.bytes END AS current_projection_bytes,
               budget.fits AS projections_fit
        FROM group_stats gs CROSS JOIN budget LEFT JOIN currents c ON c."externalId"=gs."externalId"
        LEFT JOIN measured p ON p."externalId"=gs."externalId""#
    );
    sqlx::query_as::<_, HistoryGroup>(&query)
        .bind(dataset_id)
        .bind(external_ids)
        .bind(ITEM_RESPONSE_LIMIT as i64)
        .fetch_all(connection)
        .await
}

pub(super) async fn insert_planned_item(
    connection: &mut sqlx::PgConnection,
    dataset_id: &str,
    version: i32,
    item: &Value,
    request_context: Option<&Value>,
    owner: (Option<&str>, Option<&str>),
    projection_limit: usize,
) -> sqlx::Result<Option<(String, i32)>> {
    let query = format!(
        r#"
        WITH inserted AS (
            INSERT INTO scarlett_dataset_items(id,"datasetId","datasetVersion","externalId","organizationId",
                "projectId","isDeleted",input,"groundTruth","requestContext",metadata,source,"expectedTrajectory",
                "toolMocks","unmockedToolPolicy","scorerIds","createdAt","updatedAt")
            VALUES(gen_random_uuid()::text,$1,$2,$3,$13,$14,false,$4::jsonb,$5::jsonb,$6::jsonb,$7::jsonb,
                $8::jsonb,$9::jsonb,$10::jsonb,$11,$12::jsonb,now(),now()) RETURNING *
        ), projected AS MATERIALIZED (
            SELECT ({ROW_PROJECTION}) AS body FROM inserted m
        ), measured AS MATERIALIZED (
            SELECT body, octet_length(convert_to(body::text,'UTF8')) AS bytes FROM projected
        )
        SELECT (body - 'organizationId' - 'projectId')::text, bytes
        FROM measured WHERE bytes <= $15::bigint"#
    );
    let field = |key| item.get(key).map(Json);
    sqlx::query_as::<_, (String, i32)>(&query)
        .bind(dataset_id)
        .bind(version)
        .bind(item_external_id(item))
        .bind(field("input"))
        .bind(field("groundTruth"))
        .bind(request_context.map(Json))
        .bind(field("metadata"))
        .bind(field("source"))
        .bind(field("expectedTrajectory"))
        .bind(field("toolMocks"))
        .bind(item.get("unmockedToolPolicy").and_then(Value::as_str))
        .bind(field("scorerIds"))
        .bind(owner.0)
        .bind(owner.1)
        .bind(projection_limit as i64)
        .fetch_optional(connection)
        .await
}

#[cfg(test)]
#[path = "factory-scarlett-api-datasets-idempotency-tests.rs"]
mod tests;
