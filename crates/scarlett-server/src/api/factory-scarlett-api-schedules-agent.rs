#![forbid(unsafe_code)]

use std::{sync::Arc, time::Duration};

use axum::{
    body::{Body, to_bytes},
    extract::Extension,
    http::{HeaderMap, Request, StatusCode, header},
    response::Response,
};
use chrono::Utc;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, postgres::PgTransaction, types::Json};
use tokio::sync::{Notify, watch};

use super::super::{
    ProjectReads,
    factory_request_auth::{RequestAuth, resolve_request_auth},
    factory_route_dispatch_supervisor::{self, PumpOutcome},
    factory_scarlett_api_agent_generate as generate,
    factory_scarlett_api_agents::agent_is_registered,
    factory_scarlett_api_stored_agents::{
        get_resolved_in,
        tool_policy::{ToolPolicy, ToolSupport},
    },
};
use super::{ScheduleRow, database_error, invalid_create_body, native_json, schedule_create};

const STORE_DEADLINE: Duration = Duration::from_secs(3);
pub(super) const BEGIN_READ_COMMITTED: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";
pub(super) const STORE_PG_DEADLINE: &str =
    "SELECT set_config('lock_timeout', '2s', true), set_config('statement_timeout', '2s', true)";
const MAX_OUTSTANDING_CLAIMS: i64 = 32;
const MAX_PROMPT_BYTES: usize = 16 * 1024;
const GENERATE_DEADLINE: Duration = Duration::from_secs(30);
const IDLE_RECHECK: Duration = Duration::from_secs(5);
const ABANDONED_AFTER_MS: i64 = 120_000;
pub(super) const DRAIN_BUDGET: Duration =
    Duration::from_secs(STORE_DEADLINE.as_secs() * 2 + GENERATE_DEADLINE.as_secs() + 1);
const CALLER_KEY: &str = "nativeScheduleCaller";
const CREATE_FIELDS: &[&str] = &[
    "id",
    "agentId",
    "prompt",
    "cron",
    "runAt",
    "endAt",
    "timezone",
    "name",
    "metadata",
    "threadId",
    "resourceId",
    "signalType",
    "tagName",
    "attributes",
    "ifActive",
    "ifIdle",
    "providerOptions",
];
const UNSUPPORTED_FIELDS: &[&str] = &[
    "threadId",
    "resourceId",
    "signalType",
    "tagName",
    "attributes",
    "ifActive",
    "ifIdle",
    "providerOptions",
];

pub(super) fn is_agent(row: &ScheduleRow) -> bool {
    row.target.0["type"] == "agent"
}

pub(super) fn is_native(row: &ScheduleRow) -> bool {
    is_agent(row) && row.target.0.get(CALLER_KEY).is_some()
}

fn owned_by(target: &Value, caller: &RequestAuth) -> bool {
    let owner = &target[CALLER_KEY];
    owner["userId"].as_str() == Some(caller.user_id.as_str())
        && owner["orgId"].as_str() == Some(caller.org_id.as_str())
}

pub(super) fn accessible(row: &ScheduleRow, caller: Option<&RequestAuth>) -> bool {
    !is_native(row) || caller.is_some_and(|caller| owned_by(&row.target.0, caller))
}

pub(super) fn older_failure(target: &Value) -> &'static str {
    let threaded = target["threadId"].as_str().is_some_and(|id| !id.is_empty());
    if threaded && target["resourceId"].as_str().is_none_or(str::is_empty) {
        "resourceId required when threadId is set"
    } else {
        "Scheduled agent execution requires a native controller session binding"
    }
}

pub(super) async fn create(
    pool: &PgPool,
    scope: Option<&super::super::parity::mastra::stored_scope::StoredScope>,
    body: &Map<String, Value>,
    agent_id: &str,
    caller: &RequestAuth,
    headers: &HeaderMap,
) -> Response {
    if let Err(response) = validate_input(body, headers) {
        return response;
    }
    if agent_is_registered(agent_id) {
        return unsupported(
            headers,
            "Registered agent has no standalone scheduled executor",
        );
    }
    let config = match get_resolved_in(pool, scope, agent_id, "published").await {
        Ok(Some(config)) if visible(&config, caller) => config,
        Ok(_) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Agent \"{agent_id}\" not found")}),
                headers,
            );
        }
        Err(error) => {
            tracing::error!(%error, "Could not resolve native scheduled agent");
            return database_error(headers);
        }
    };
    if UNSUPPORTED_FIELDS
        .iter()
        .any(|field| body.contains_key(*field))
    {
        return unsupported_options(headers);
    }
    if !supported_config(&config) || !valid_agent_path(agent_id) {
        return unsupported(
            headers,
            "Agent configuration has no native scheduled executor",
        );
    }
    let mut target = json!({
        "type":"agent", "agentId":agent_id, "prompt":body["prompt"],
        (CALLER_KEY):{"userId":caller.user_id,"orgId":caller.org_id}
    });
    if let Some(name) = body.get("name") {
        target["name"] = name.clone();
    }
    schedule_create::persist(pool, body, target, "agent_", headers).await
}

fn validate_input(body: &Map<String, Value>, headers: &HeaderMap) -> Result<(), Response> {
    if body
        .keys()
        .any(|key| !CREATE_FIELDS.contains(&key.as_str()))
    {
        return Err(invalid_create_body(headers, "root", "Invalid input"));
    }
    checked_prompt(body.get("prompt"))
        .map_err(|error| invalid_create_body(headers, "prompt", error))?;
    for field in ["name", "threadId", "resourceId"] {
        if body.get(field).is_some_and(|value| !value.is_string()) {
            return Err(invalid_create_body(
                headers,
                field,
                "Invalid input: expected string",
            ));
        }
    }
    if body
        .get("threadId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
        && body
            .get("resourceId")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
    {
        return Err(invalid_create_body(
            headers,
            "resourceId",
            "resourceId required when threadId is set",
        ));
    }
    Ok(())
}

pub(super) fn validate_update(
    body: &Map<String, Value>,
    headers: &HeaderMap,
) -> Result<(), Response> {
    if let Some(prompt) = body.get("prompt") {
        checked_prompt(Some(prompt))
            .map_err(|error| invalid_create_body(headers, "prompt", error))?;
    }
    if body.get("name").is_some_and(|v| !v.is_string()) {
        return Err(invalid_create_body(
            headers,
            "name",
            "Invalid input: expected string",
        ));
    }
    if UNSUPPORTED_FIELDS
        .iter()
        .any(|field| body.contains_key(*field))
    {
        return Err(unsupported_options(headers));
    }
    Ok(())
}

fn checked_prompt(value: Option<&Value>) -> Result<&str, &'static str> {
    let prompt = value
        .and_then(Value::as_str)
        .ok_or("Expected a nonempty prompt")?;
    if prompt.len() > MAX_PROMPT_BYTES {
        return Err("Expected a prompt of at most 16384 UTF-8 bytes");
    }
    if prompt.trim().is_empty() {
        return Err("Expected a nonempty prompt");
    }
    Ok(prompt)
}

fn unsupported_options(headers: &HeaderMap) -> Response {
    unsupported(
        headers,
        "Native scheduled generation does not support thread bindings or provider overrides",
    )
}

fn unsupported(headers: &HeaderMap, reason: &str) -> Response {
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({"error":reason}),
        headers,
    )
}

fn visible(config: &Value, caller: &RequestAuth) -> bool {
    config["status"] == "published"
        && (config["authorId"].as_str() == Some(caller.user_id.as_str())
            || config["visibility"] == "public")
}

fn supported_config(config: &Value) -> bool {
    const UNSUPPORTED_CONFIG: &[&str] = &[
        "modelList",
        "tools",
        "workflows",
        "agents",
        "integrationTools",
        "toolProviders",
        "inputProcessors",
        "outputProcessors",
        "scorers",
        "requestContextSchema",
        "mcpClients",
        "workspace",
        "skills",
        "browser",
        "durable",
    ];
    let model = &config["model"];
    config["resolvedVersionId"]
        .as_str()
        .is_some_and(|id| !id.is_empty())
        && config["instructions"].is_string()
        && config["memory"].is_null()
        && model.as_object().is_some_and(|fields| fields.len() == 2)
        && model["provider"] == "openai"
        && model["name"].as_str().is_some_and(|name| {
            !name.is_empty()
                && name.len() <= 256
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
        })
        && ToolPolicy::resolve(config, ToolSupport::TextOnly).is_ok()
        && UNSUPPORTED_CONFIG.iter().all(|field| {
            let value = &config[*field];
            value.is_null()
                || value.as_array().is_some_and(Vec::is_empty)
                || value.as_object().is_some_and(Map::is_empty)
                || (matches!(*field, "browser" | "durable") && value == false)
        })
}

fn valid_agent_path(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

pub(super) enum AdmissionRejection {
    Saturated,
    InvalidPrompt(&'static str),
}

impl AdmissionRejection {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::Saturated => "Scheduled agent queue is full",
            Self::InvalidPrompt(message) => message,
        }
    }
}

pub(super) async fn enqueue(
    tx: &mut PgTransaction<'_>,
    row: &ScheduleRow,
    claim: &str,
    slot: i64,
    kind: &str,
) -> sqlx::Result<Result<(), AdmissionRejection>> {
    if let Err(error) = checked_prompt(row.target.0.get("prompt")) {
        return Ok(Err(AdmissionRejection::InvalidPrompt(error)));
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('scarlett:native-schedule-agent-admission', 0))")
        .execute(&mut **tx)
        .await?;
    let outstanding: i64 = sqlx::query_scalar(r#"
        SELECT count(*) FROM (
            SELECT 1 FROM public.scarlett_schedule_triggers
            WHERE outcome IN ('native-agent-pending', 'native-agent-running', 'native-agent-detached-running')
            LIMIT $1
        ) outstanding
    "#)
    .bind(MAX_OUTSTANDING_CLAIMS)
    .fetch_one(&mut **tx)
    .await?;
    if outstanding >= MAX_OUTSTANDING_CLAIMS {
        return Ok(Err(AdmissionRejection::Saturated));
    }
    sqlx::query(
        r#"
        INSERT INTO public.scarlett_schedule_triggers
           (id, schedule_id, scheduled_fire_at, actual_fire_at, outcome, trigger_kind, metadata)
        VALUES ($1,$2,$3,$4,'native-agent-pending',$5,$6)
    "#,
    )
    .bind(claim)
    .bind(&row.id)
    .bind(slot)
    .bind(Utc::now().timestamp_millis())
    .bind(kind)
    .bind(&row.target)
    .execute(&mut **tx)
    .await?;
    Ok(Ok(()))
}

pub(super) async fn detach_running_on_delete(
    tx: &mut PgTransaction<'_>,
    schedule_id: &str,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM public.scarlett_schedule_triggers WHERE schedule_id=$1 AND outcome='native-agent-pending'")
        .bind(schedule_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(r#"
        UPDATE public.scarlett_schedule_triggers SET outcome='native-agent-detached-running', metadata=NULL
        WHERE schedule_id=$1 AND outcome='native-agent-running'
    "#)
    .bind(schedule_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Claim {
    id: String,
    target: Option<Json<Value>>,
}

pub(super) async fn run(
    projects: ProjectReads,
    stopped: watch::Receiver<bool>,
    wake: std::sync::Arc<Notify>,
    #[cfg(test)] endpoint: Option<generate::ProviderEndpointOverride>,
) -> u64 {
    let projects = Arc::new(projects);
    factory_route_dispatch_supervisor::run_owned(wake, stopped, move || {
        let projects = Arc::clone(&projects);
        #[cfg(test)]
        let endpoint = endpoint.clone();
        async move {
            let settled = settle_one(
                projects.as_ref(),
                #[cfg(test)]
                endpoint.as_ref(),
            )
            .await?;
            Ok::<_, WorkError>(if settled {
                PumpOutcome::Settled
            } else {
                PumpOutcome::Idle(Some(IDLE_RECHECK))
            })
        }
    })
    .await
}

#[derive(Debug, thiserror::Error)]
enum WorkError {
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error("scheduled agent store operation timed out; outcome may be indeterminate")]
    StoreDeadline(#[from] tokio::time::error::Elapsed),
}

async fn settle_one(
    projects: &ProjectReads,
    #[cfg(test)] endpoint: Option<&generate::ProviderEndpointOverride>,
) -> Result<bool, WorkError> {
    let pool = &projects.pool;
    let (claim, recovered) = tokio::time::timeout(STORE_DEADLINE, take(pool)).await??;
    let Some(claim) = claim else {
        return Ok(recovered);
    };
    let result = execute(
        projects,
        &claim,
        #[cfg(test)]
        endpoint,
    );
    let outcome = match tokio::time::timeout(GENERATE_DEADLINE, result).await {
        Ok(outcome) => outcome,
        Err(_) => Err("Scheduled agent execution timed out; provider outcome is unknown"),
    };
    tokio::time::timeout(STORE_DEADLINE, finish(pool, &claim, outcome)).await??;
    Ok(true)
}

async fn take(pool: &PgPool) -> sqlx::Result<(Option<Claim>, bool)> {
    let mut tx = pool.begin_with(BEGIN_READ_COMMITTED).await?;
    sqlx::query(STORE_PG_DEADLINE).execute(&mut *tx).await?;
    let recovered = reap_abandoned(&mut tx).await?;
    let claim = sqlx::query_as(
        r#"
        WITH pending AS (
            SELECT id FROM public.scarlett_schedule_triggers WHERE outcome='native-agent-pending'
              AND (org_id IS NULL OR project_id IS NULL)
            ORDER BY actual_fire_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
        )
        UPDATE public.scarlett_schedule_triggers t SET outcome='native-agent-running',
            actual_fire_at=(extract(epoch FROM transaction_timestamp()) * 1000)::bigint
        FROM pending WHERE t.id=pending.id RETURNING t.id, t.metadata AS target
    "#,
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((claim, recovered))
}

async fn reap_abandoned(tx: &mut PgTransaction<'_>) -> sqlx::Result<bool> {
    let stale: Option<(String, bool)> = sqlx::query_as(
        r#"
        SELECT id, outcome='native-agent-running' FROM public.scarlett_schedule_triggers
        WHERE outcome IN ('native-agent-running', 'native-agent-detached-running')
          AND (org_id IS NULL OR project_id IS NULL)
          AND actual_fire_at < (extract(epoch FROM transaction_timestamp()) * 1000)::bigint - $1
        ORDER BY actual_fire_at, id LIMIT 1 FOR UPDATE SKIP LOCKED
    "#,
    )
    .bind(ABANDONED_AFTER_MS)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((id, attached)) = stale {
        settle_running(
            tx,
            &id,
            attached,
            Err("Scheduled agent worker stopped; provider outcome is unknown"),
        )
        .await?;
        return Ok(true);
    }
    Ok(false)
}

async fn finish(
    pool: &PgPool,
    claim: &Claim,
    outcome: Result<String, &'static str>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin_with(BEGIN_READ_COMMITTED).await?;
    sqlx::query(STORE_PG_DEADLINE).execute(&mut *tx).await?;
    let attached: Option<bool> = sqlx::query_scalar(
        r#"
        SELECT outcome='native-agent-running' FROM public.scarlett_schedule_triggers
        WHERE id=$1 AND outcome IN ('native-agent-running', 'native-agent-detached-running')
        FOR UPDATE
    "#,
    )
    .bind(&claim.id)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(attached) = attached {
        settle_running(&mut tx, &claim.id, attached, outcome).await?;
    }
    tx.commit().await
}

async fn settle_running(
    tx: &mut PgTransaction<'_>,
    id: &str,
    attached: bool,
    outcome: Result<String, &'static str>,
) -> sqlx::Result<()> {
    if !attached {
        sqlx::query("DELETE FROM public.scarlett_schedule_triggers WHERE id=$1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        return Ok(());
    }
    let (status, run_id, error) = match outcome {
        Ok(id) => ("succeeded", Some(id), None),
        Err(error) => ("failed", None, Some(error)),
    };
    sqlx::query(r#"
        UPDATE public.scarlett_schedule_triggers SET outcome=$1, run_id=$2, error=$3, metadata=NULL WHERE id=$4
    "#)
    .bind(status)
    .bind(run_id)
    .bind(error)
    .bind(id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn execute(
    projects: &ProjectReads,
    claim: &Claim,
    #[cfg(test)] endpoint: Option<&generate::ProviderEndpointOverride>,
) -> Result<String, &'static str> {
    let target = &claim
        .target
        .as_ref()
        .ok_or("Missing scheduled agent target")?
        .0;
    let agent = target["agentId"]
        .as_str()
        .filter(|id| valid_agent_path(id))
        .ok_or("Invalid scheduled agent ID")?;
    if agent_is_registered(agent)
        || UNSUPPORTED_FIELDS
            .iter()
            .any(|field| target.get(*field).is_some())
    {
        return Err("Scheduled agent target has no native executor");
    }
    let prompt = checked_prompt(target.get("prompt"))?;
    let mut request = Request::post(format!("/api/agents/{agent}/generate"))
        .header(header::HOST, "localhost")
        .header("origin", "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"messages":prompt,"runId":claim.id}).to_string(),
        ))
        .map_err(|_| "Could not build native scheduled agent request")?;
    #[cfg(test)]
    if let Some(endpoint) = endpoint {
        request.extensions_mut().insert(endpoint.clone());
    }
    if !resolve_request_auth(&request).is_ok_and(|caller| owned_by(target, &caller)) {
        return Err("Scheduled agent owner is not authorized");
    }
    let response = generate::handle(Extension(projects.clone()), None, request).await;
    if !response.status().is_success() {
        return Err(match response.status() {
            StatusCode::NOT_FOUND => "Scheduled agent is no longer available to its owner",
            StatusCode::NOT_IMPLEMENTED => "Scheduled agent configuration is no longer supported",
            _ => "Scheduled agent generation failed",
        });
    }
    let body = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .map_err(|_| "Could not read scheduled agent generation result")?;
    let value: Value =
        serde_json::from_slice(&body).map_err(|_| "Invalid scheduled agent generation result")?;
    let has_reply = value["text"].as_str().is_some_and(|text| !text.is_empty());
    value["runId"]
        .as_str()
        .filter(|id| *id == claim.id && value["finishReason"] != "error" && has_reply)
        .map(str::to_owned)
        .ok_or("Scheduled agent generation returned no confirmed run")
}

#[cfg(test)]
#[path = "factory-scarlett-api-schedules-agent-tests.rs"]
mod tests;
