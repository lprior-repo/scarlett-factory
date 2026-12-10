use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

use super::{
    ProjectReads, Registry, controller_not_found, json_kind, lifecycle::CreateError, native_json,
    session_not_started,
};
use crate::units::{
    factory_session_model_policy as model_context,
    factory_session_reads::guarded_session_resource_with_live, hono_decode_component,
};

const LOCAL: &str = "local";
const AGENT_ID: &str = "code-agent";
const ROUTING_KEY: &str = "__mastraNotificationRouting";
const INVALID_PRIORITY: &str = r#"Invalid option: expected one of "low"|"medium"|"high"|"urgent""#;
const OWNER_UNRESOLVED: &str = "no Factory session row names its owner";
const ORG_UNRESOLVED: &str = "its owner's organization is unresolved";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Priority {
    Low,
    Medium,
    High,
    Urgent,
}

impl Priority {
    const DEFAULT: Self = Self::Medium;

    const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Urgent => "urgent",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Input {
    pub source: String,
    pub kind: String,
    pub summary: String,
    pub priority: Option<Priority>,
    pub payload: Option<Value>,
    pub source_id: Option<String>,
    pub dedupe_key: Option<String>,
    pub coalesce_key: Option<String>,
    pub attributes: Option<Value>,
    pub metadata: Option<Value>,
}

impl Input {
    fn priority(&self) -> Priority {
        self.priority.unwrap_or(Priority::DEFAULT)
    }
}

type Issues = Vec<Value>;

fn issue(field: &str, message: impl std::fmt::Display) -> Value {
    json!({"field":field,"message":message.to_string()})
}

fn kind_issue(field: &str, expected: &str, value: &Value) -> Value {
    issue(
        field,
        format!(
            "Invalid input: expected {expected}, received {}",
            json_kind(value)
        ),
    )
}

fn read_string(
    body: &Map<String, Value>,
    field: &str,
    required: bool,
    issues: &mut Issues,
) -> Option<String> {
    match body.get(field) {
        None if required => {
            issues.push(issue(
                field,
                "Invalid input: expected string, received undefined",
            ));
            None
        }
        None => None,
        Some(Value::String(text)) => Some(text.clone()),
        Some(value) => {
            issues.push(kind_issue(field, "string", value));
            None
        }
    }
}

fn read_record(body: &Map<String, Value>, field: &str, issues: &mut Issues) -> Option<Value> {
    match body.get(field) {
        None => None,
        Some(value @ Value::Object(_)) => Some(value.clone()),
        Some(value) => {
            issues.push(kind_issue(field, "record", value));
            None
        }
    }
}

pub(super) fn parse(body: Option<&Value>) -> Result<Input, Issues> {
    let Some(Value::Object(body)) = body else {
        return Err(vec![issue(
            "root",
            format!(
                "Invalid input: expected object, received {}",
                body.map_or("undefined", json_kind)
            ),
        )]);
    };
    let mut issues = Vec::new();
    let source = read_string(&body, "source", true, &mut issues);
    let kind = read_string(&body, "kind", true, &mut issues);
    let summary = read_string(&body, "summary", true, &mut issues);
    let priority = match body.get("priority") {
        None => Some(None),
        Some(Value::String(text)) => match text.as_str() {
            "low" => Some(Some(Priority::Low)),
            "medium" => Some(Some(Priority::Medium)),
            "high" => Some(Some(Priority::High)),
            "urgent" => Some(Some(Priority::Urgent)),
            _ => None,
        },
        Some(_) => None,
    };
    if priority.is_none() {
        issues.push(issue("priority", INVALID_PRIORITY));
    }
    let payload = body.get("payload").cloned();
    let source_id = read_string(&body, "sourceId", false, &mut issues);
    let dedupe_key = read_string(&body, "dedupeKey", false, &mut issues);
    let coalesce_key = read_string(&body, "coalesceKey", false, &mut issues);
    let attributes = read_record(&body, "attributes", &mut issues);
    let metadata = read_record(&body, "metadata", &mut issues);
    let (Some(source), Some(kind), Some(summary)) = (source, kind, summary) else {
        return Err(issues);
    };
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(Input {
        source,
        kind,
        summary,
        priority: priority.flatten(),
        payload,
        source_id,
        dedupe_key,
        coalesce_key,
        attributes,
        metadata,
    })
}

pub(super) fn caller_metadata(metadata: Option<Value>) -> Option<Value> {
    let Value::Object(mut map) = metadata? else {
        return None;
    };
    map.remove(ROUTING_KEY);
    Some(Value::Object(map))
}

pub(super) struct Target {
    pub resource: String,
    pub thread: String,
}

enum Wake {
    Refused {
        session: String,
        reason: &'static str,
    },
    Run,
}

pub(super) async fn resolve(
    registry: &Registry,
    storage: &ProjectReads,
    session_id: &str,
) -> Result<Option<Target>, CreateError> {
    let integrations = integrations(storage);
    let live = registry.resource_for(session_id).await;
    let resource = guarded_session_resource_with_live(
        &storage.pool,
        session_id,
        integrations,
        live.as_deref(),
    )
    .await?
    .ok_or(CreateError::Denied)?;
    let thread = sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM mastra_threads
        WHERE "resourceId" = $1 AND (id = $2 OR metadata->>'factorySessionId' = $2)
        ORDER BY (id = $2) DESC LIMIT 1"#,
    )
    .bind(&resource)
    .bind(session_id)
    .fetch_optional(&storage.pool)
    .await?;
    let Some(thread) = thread else {
        return Ok(None);
    };
    model_context::check_authority(
        &storage.pool,
        LOCAL,
        model_context::Address {
            session: session_id,
            resource: &resource,
            thread: &thread,
        },
        integrations,
    )
    .await??;
    Ok(Some(Target { resource, thread }))
}

async fn wake(pool: &PgPool, target: &Target) -> Result<Wake, sqlx::Error> {
    let stamp = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT metadata->>'factorySessionId' FROM mastra_threads WHERE id = $1"#,
    )
    .bind(&target.thread)
    .fetch_one(pool)
    .await?;
    let mut candidates = Vec::with_capacity(3);
    if let Some(stamp) = stamp.filter(|stamp| !stamp.is_empty()) {
        candidates.push(stamp);
    }
    candidates.push(target.thread.clone());
    if !target.resource.is_empty() {
        candidates.push(target.resource.clone());
    }
    for candidate in candidates {
        let row = sqlx::query_scalar::<_, (Option<String>,)>(
            r#"SELECT org_id FROM source_control_sessions WHERE session_id = $1 LIMIT 1"#,
        )
        .bind(&candidate)
        .fetch_optional(pool)
        .await?;
        let Some((org,)) = row else {
            continue;
        };
        return Ok(if org.is_some_and(|org| !org.trim().is_empty()) {
            Wake::Run
        } else {
            Wake::Refused {
                session: candidate,
                reason: ORG_UNRESOLVED,
            }
        });
    }
    Ok(Wake::Refused {
        session: target.thread.clone(),
        reason: OWNER_UNRESOLVED,
    })
}

fn integrations(storage: &ProjectReads) -> &'static [&'static str] {
    if storage.integrations.contains(&"gitlab") {
        &["github", "gitlab"]
    } else {
        &["github"]
    }
}

const NATIVE_ROUTE_UNAVAILABLE: &str = "native_route_unavailable";

pub(super) async fn send(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    body: Option<&Value>,
    headers: &HeaderMap,
) -> Response {
    let input = match parse(body) {
        Ok(input) => input,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                headers,
            );
        }
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let target = match resolve(registry, storage, &session_id).await {
        Ok(Some(target)) => target,
        Ok(None) | Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(error) => return internal(error, headers),
    };
    let refused = match wake(&storage.pool, &target).await {
        Ok(Wake::Refused { session, reason }) => Some(format!(
            "Factory session {session} can't be woken as its owner: {reason}."
        )),
        Ok(Wake::Run) => None,
        Err(error) => return internal(CreateError::Database(error), headers),
    };
    let notification_id = match create(&storage.pool, &target, &input).await {
        Ok(id) => id,
        Err(error) => return internal(CreateError::Database(error), headers),
    };
    let Some(refusal) = refused else {
        tracing::info!(
            %notification_id,
            "controller notification awaits a native controller run"
        );
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": NATIVE_ROUTE_UNAVAILABLE}),
            headers,
        );
    };
    if let Err(error) = refuse_delivery(&storage.pool, &target, &notification_id, &refusal).await {
        return internal(CreateError::Database(error), headers);
    }
    native_json(
        StatusCode::OK,
        json!({
            "accepted": false,
            "notificationId": notification_id,
            "decision": "defer",
        }),
        headers,
    )
}

const MAX_DELIVERY_ATTEMPTS: i64 = 5;

async fn refuse_delivery(
    pool: &PgPool,
    target: &Target,
    notification_id: &str,
    refusal: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE mastra_notifications SET "deliverAt" = now(), "lastDeliveryAttemptAt" = now(),
        "lastDeliveryError" = $3, "deliveryAttempts" = "deliveryAttempts" + 1,
        status = CASE WHEN "deliveryAttempts" + 1 >= $4 THEN 'failed' ELSE status END
        WHERE "threadId" = $1 AND id = $2"#,
    )
    .bind(&target.thread)
    .bind(notification_id)
    .bind(refusal)
    .bind(MAX_DELIVERY_ATTEMPTS)
    .execute(pool)
    .await?;
    Ok(())
}

async fn create(pool: &PgPool, target: &Target, input: &Input) -> Result<String, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let id = match coalescable(&mut tx, target, input).await? {
        Some(id) => {
            merge(&mut tx, &target.thread, &id, input).await?;
            id
        }
        None => insert(&mut tx, target, input).await?,
    };
    tx.commit().await?;
    Ok(id)
}

async fn merge(
    tx: &mut PgConnection,
    thread: &str,
    id: &str,
    input: &Input,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE mastra_notifications SET summary = $3,
        payload = COALESCE($4::jsonb, payload),
        priority = $5,
        attributes = CASE WHEN $6::jsonb IS NULL THEN attributes
            ELSE COALESCE(attributes, '{}'::jsonb) || $6::jsonb END,
        metadata = CASE WHEN $7::jsonb IS NULL THEN metadata
            ELSE COALESCE(metadata, '{}'::jsonb) || $7::jsonb END,
        "updatedAt" = now(),
        "coalescedCount" = "coalescedCount" + 1
        WHERE "threadId" = $1 AND id = $2"#,
    )
    .bind(thread)
    .bind(id)
    .bind(&input.summary)
    .bind(input.payload.clone().map(sqlx::types::Json))
    .bind(input.priority().as_str())
    .bind(input.attributes.clone().map(sqlx::types::Json))
    .bind(caller_metadata(input.metadata.clone()).map(sqlx::types::Json))
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn insert(
    tx: &mut PgConnection,
    target: &Target,
    input: &Input,
) -> Result<String, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, String>(
        r#"INSERT INTO mastra_notifications ("threadId", id, source, kind, priority, status, summary,
        payload, "resourceId", "agentId", "sourceId", "dedupeKey", "coalesceKey", "coalescedCount", attributes,
        "createdAt", "updatedAt", "deliveryAttempts", metadata)
        VALUES ($1, gen_random_uuid()::text, $2, $3, $4, 'pending', $5, $6, $7, $8, $9, $10, $11, 1, $12,
        now(), now(), 0, $13)
        RETURNING id"#,
    )
    .bind(&target.thread)
    .bind(&input.source)
    .bind(&input.kind)
    .bind(input.priority().as_str())
    .bind(&input.summary)
    .bind(input.payload.clone().map(sqlx::types::Json))
    .bind(&target.resource)
    .bind(AGENT_ID)
    .bind(input.source_id.as_deref())
    .bind(input.dedupe_key.as_deref())
    .bind(input.coalesce_key.as_deref())
    .bind(input.attributes.clone().map(sqlx::types::Json))
    .bind(caller_metadata(input.metadata.clone()).map(sqlx::types::Json))
    .fetch_one(&mut *tx)
    .await?)
}

async fn coalescable(
    tx: &mut PgConnection,
    target: &Target,
    input: &Input,
) -> Result<Option<String>, sqlx::Error> {
    if input.dedupe_key.is_none() && input.coalesce_key.is_none() {
        return Ok(None);
    }
    Ok(sqlx::query_scalar::<_, String>(r#"SELECT id FROM mastra_notifications
        WHERE "threadId" = $1 AND source = $2 AND kind = $3 AND status = 'pending'
          AND (("agentId" = $4::text) OR ("agentId" IS NULL AND $4::text IS NULL))
          AND (("resourceId" = $5::text) OR ("resourceId" IS NULL AND $5::text IS NULL))
          AND (($6::text IS NOT NULL AND "dedupeKey" = $6::text) OR ($7::text IS NOT NULL AND "coalesceKey" = $7::text))
        ORDER BY "updatedAt" DESC LIMIT 1 FOR UPDATE"#)
        .bind(&target.thread)
        .bind(&input.source)
        .bind(&input.kind)
        .bind(AGENT_ID)
        .bind(&target.resource)
        .bind(input.dedupe_key.as_deref())
        .bind(input.coalesce_key.as_deref())
        .fetch_optional(&mut *tx)
        .await?)
}

fn internal(error: CreateError, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "controller notification storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error sending controller notification"}),
        headers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGINAL: &str = include_str!("controller-notifications-glm-original.json");
    const PREFIXES: [&str; 6] = [
        "malformed_",
        "attached_",
        "dedupe_",
        "coalesce_",
        "full_",
        "reserved_",
    ];

    fn original_requests() -> Result<Vec<Value>, serde_json::Error> {
        let fixture: Value = serde_json::from_str(ORIGINAL)?;
        Ok(fixture["idle"]["requests"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|request| {
                request["name"]
                    .as_str()
                    .is_some_and(|name| PREFIXES.iter().any(|prefix| name.starts_with(prefix)))
            })
            .collect())
    }

    fn native(input: &Value) -> Result<Input, Issues> {
        if let Some(text) = input.as_str() {
            return match serde_json::from_str::<Value>(text) {
                Ok(decoded) => parse(Some(&decoded)),
                Err(_) => parse(None),
            };
        }
        parse(Some(input))
    }

    #[test]
    fn body_validation_matches_original_for_every_captured_request()
    -> Result<(), Box<dyn std::error::Error>> {
        let requests = original_requests()?;
        assert!(requests.len() >= 27, "fixture carries {}", requests.len());
        for request in &requests {
            let name = request["name"].as_str().unwrap_or_default();
            let expected = &request["body"]["issues"];
            if name == "malformed_invalid_json" {
                assert_eq!(
                    expected[0]["field"], "body",
                    "raw JSON parse errors belong to the body reader, not this module"
                );
                continue;
            }
            match native(&request["input"]) {
                Ok(_) => {
                    assert!(
                        expected.is_null(),
                        "{name}: original rejected with {expected}"
                    );
                    assert!(
                        matches!(request["status"].as_u64(), Some(200 | 404)),
                        "{name}: status {}",
                        request["status"]
                    );
                }
                Err(issues) => {
                    assert_eq!(request["status"], 400, "{name}: original accepted");
                    assert_eq!(Value::Array(issues), *expected, "{name}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn stored_priority_matches_sent_priority_or_medium_default()
    -> Result<(), Box<dyn std::error::Error>> {
        let fixture: Value = serde_json::from_str(ORIGINAL)?;
        let requests = original_requests()?;
        for record in fixture["idle"]["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
        {
            let summary = record["summary"].as_str().unwrap_or_default();
            let Some(sent) = requests
                .iter()
                .find(|request| request["input"]["summary"] == summary)
            else {
                continue;
            };
            let priority = match native(&sent["input"]) {
                Ok(parsed) => parsed.priority(),
                Err(issues) => return Err(format!("{summary}: rejected with {issues:?}").into()),
            };
            assert_eq!(record["priority"], priority.as_str(), "{summary}");
        }
        Ok(())
    }

    #[test]
    fn reserved_routing_key_is_stripped_from_caller_metadata()
    -> Result<(), Box<dyn std::error::Error>> {
        let requests = original_requests()?;
        let request = requests
            .iter()
            .find(|request| request["name"] == "reserved_routing_metadata")
            .ok_or("fixture lacks reserved_routing_metadata")?;
        let parsed = native(&request["input"])
            .map_err(|issues| format!("routing metadata rejected with {issues:?}"))?;
        let fixture: Value = serde_json::from_str(ORIGINAL)?;
        let stored = fixture["idle"]["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .find(|record| record["summary"] == "routing spoof")
            .ok_or("fixture lacks the routing spoof record")?;
        assert_eq!(
            caller_metadata(parsed.metadata),
            stored["metadata"].as_object().cloned().map(Value::Object)
        );
        Ok(())
    }

    async fn stored(pool: &PgPool, thread: &str) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let text = sqlx::query_scalar::<_, String>(
            r#"SELECT COALESCE(json_agg(json_build_object(
                'threadId',"threadId",'source',source,'kind',kind,'priority',priority,'status',status,
                'summary',summary,'payload',payload,'resourceId',"resourceId",'agentId',"agentId",
                'sourceId',"sourceId",'dedupeKey',"dedupeKey",'coalesceKey',"coalesceKey",
                'coalescedCount',"coalescedCount",'attributes',attributes,'metadata',metadata,
                'deliveryReason',"deliveryReason",'deliveryAttempts',"deliveryAttempts",
                'lastDeliveryError',"lastDeliveryError",'hasDeliverAt',("deliverAt" IS NOT NULL))
                ORDER BY "createdAt", id),'[]'::json)::text
                FROM mastra_notifications WHERE "threadId" = $1"#,
        )
        .bind(thread)
        .fetch_one(pool)
        .await?;
        Ok(serde_json::from_str(&text)?)
    }

    #[tokio::test]
    #[ignore = "needs the disposable ORIGINAL schema: REPLAY_DATABASE_URL"]
    async fn stored_rows_match_original_after_replay() -> Result<(), Box<dyn std::error::Error>> {
        let url = std::env::var("REPLAY_DATABASE_URL")?;
        let pool = PgPool::connect(&url).await?;
        let fixture: Value = serde_json::from_str(ORIGINAL)?;
        let target = Target {
            resource: "local".to_owned(),
            thread: "glm-notif-thread".to_owned(),
        };
        let expected: Vec<Value> = fixture["idle"]["records"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|record| {
                let mut record = record;
                record.as_object_mut().map(|map| {
                    for key in [
                        "id",
                        "hasDeliveredAt",
                        "hasSummaryAt",
                        "hasDeliveredSignalId",
                        "hasSummarySignalId",
                    ] {
                        map.remove(key);
                    }
                });
                record
            })
            .collect();
        sqlx::query("DELETE FROM mastra_notifications WHERE \"threadId\" = $1")
            .bind(&target.thread)
            .execute(&pool)
            .await?;
        for request in original_requests()? {
            if request["status"] != 200 {
                continue;
            }
            let input = native(&request["input"])
                .map_err(|issues| format!("replay rejected with {issues:?}"))?;
            let id = create(&pool, &target, &input).await?;
            match wake(&pool, &target).await? {
                Wake::Refused { session, reason } => {
                    let refusal =
                        format!("Factory session {session} can't be woken as its owner: {reason}.");
                    refuse_delivery(&pool, &target, &id, &refusal).await?;
                }
                Wake::Run => {}
            }
        }
        let actual = stored(&pool, &target.thread).await?;
        let differences: Vec<String> = actual
            .iter()
            .zip(&expected)
            .filter(|(native, original)| native != original)
            .map(|(native, original)| {
                format!("{}: native {native} original {original}", native["summary"])
            })
            .collect();
        assert!(
            differences.is_empty() && actual.len() == expected.len(),
            "{} rows native vs {} original\n{}",
            actual.len(),
            expected.len(),
            differences.join("\n")
        );
        Ok(())
    }
}
