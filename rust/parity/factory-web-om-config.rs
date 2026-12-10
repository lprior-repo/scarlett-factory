use axum::{
    Extension,
    body::{HttpBody, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use mastra_contracts::model_selection::CredentialScope;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{
    Original, ProjectReads, factory_catalog_routes::local_origin,
    factory_mastra_api_stored_agents::hono_routed_path, factory_model_credential_reads,
    factory_model_projection, factory_projects, factory_route_registry,
    factory_sandbox_env_input::SecretKey, factory_session_model_policy, local_auth_host,
    native_json,
};
use crate::units::hono_decode_component;

const LOCAL: &str = "local";
const MIN_OBSERVATION_THRESHOLD: f64 = 2001.0;
const BODY_LIMIT: usize = 4_718_592;
const BUILD_MODE_DEFAULT_MODEL: &str = "openai/gpt-5.6-sol";
const DEFAULT_OM_MODEL: &str = "google/gemini-3.5-flash";
const GATEWAY_PROVIDER: &str = "mastra-gateway";
const GATEWAY_PREFIX: &str = "mastra/";
const CUSTOM_PREFIX: &str = "mastracode/";

const INVALID_JSON: &str = "Invalid JSON body";
const MISSING_MODEL: &str = "Missing required field: modelId";
const MISSING_THRESHOLDS: &str =
    "Provide observationThreshold and/or reflectionThreshold (positive numbers)";
const BAD_ATTACHMENTS: &str = "value must be 'auto', true, or false";
const NULL_BODY_MESSAGE: &str = "Cannot read properties of null (reading 'sessionId')";

const AUTO_MODEL_BY_PROVIDER: &[(&str, &str)] = &[
    ("google", "google/gemini-2.5-flash"),
    ("anthropic", "anthropic/claude-haiku-4-5"),
    ("openai", "openai/gpt-6-luna"),
    ("openai-codex", "openai/gpt-6-luna"),
    ("deepseek", "deepseek/deepseek-v4-flash"),
];

#[derive(sqlx::FromRow)]
struct Settings {
    observer_model_id: Option<String>,
    reflector_model_id: Option<String>,
    observation_threshold: Option<i32>,
    reflection_threshold: Option<i32>,
    observe_attachments: Option<Value>,
}

struct Input {
    session_id: Option<String>,
    thread_id: Option<String>,
    resource_id: Option<String>,
    factory_id: Option<String>,
    patch: Map<String, Value>,
}

enum Target {
    Read,
    Model { observer: bool },
    Thresholds,
    Attachments,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = hono_routed_path(request.uri().path());
    let method = request.method().clone();
    let target = match (method.clone(), path.as_str()) {
        (Method::GET, "/web/config/om") => Some(Target::Read),
        (Method::PUT, "/web/config/om/thresholds") => Some(Target::Thresholds),
        (Method::PUT, "/web/config/om/observe-attachments") => Some(Target::Attachments),
        (Method::PUT, role) if role.starts_with("/web/config/om/") && role.ends_with("/model") => {
            let middle = &role["/web/config/om/".len()..role.len() - "/model".len()];
            match middle {
                "observer" => Some(Target::Model { observer: true }),
                "reflector" => Some(Target::Model { observer: false }),
                _ => {
                    return bad_request(
                        request.headers(),
                        &format!("Unknown OM role \"{middle}\""),
                    );
                }
            }
        }
        _ => None,
    };
    match target {
        Some(target) if *request.method() != Method::OPTIONS => {
            serve(&storage, target, request).await
        }
        _ => factory_route_registry::fallback(State(original), request).await,
    }
}

async fn serve(storage: &ProjectReads, target: Target, request: Request) -> Response {
    let local = local_auth_host(&request);
    let headers = request.headers().clone();
    let input = match target {
        Target::Read => read_query(&request),
        _ => match read_put(request, &target).await {
            Ok(input) => input,
            Err(response) => return response,
        },
    };
    if !local || !local_origin(&headers) {
        return unauthorised(&headers);
    }
    let pool = &storage.pool;
    let project = match resolve_project(pool, input.factory_id.as_deref(), &headers).await {
        Ok(project) => project,
        Err(response) => return response,
    };
    let scope = match resolve_scope(
        pool,
        storage.integrations,
        &input,
        project.as_ref(),
        &headers,
    )
    .await
    {
        Ok(scope) => scope,
        Err(response) => return response,
    };
    let available = match available_providers(pool, &storage.sandbox_env_key, &scope).await {
        Ok(available) => available,
        Err(error) => return credential_failure(&headers, error),
    };
    let user = input
        .factory_id
        .as_deref()
        .map_or_else(|| LOCAL.to_owned(), |id| format!("factory-project:{id}"));
    if !input.patch.is_empty()
        && let Err(error) = persist(pool, LOCAL, &user, &input.patch).await
    {
        return storage_failure(&headers, error);
    }
    let record = match load(pool, LOCAL, &user).await {
        Ok(record) => record,
        Err(error) => return storage_failure(&headers, error),
    };
    let fallback = project
        .as_ref()
        .and_then(|project| project.default_model_id.as_deref())
        .unwrap_or(BUILD_MODE_DEFAULT_MODEL);
    let config = om_config(record.as_ref(), fallback, &available);
    let body = if matches!(target, Target::Read) {
        json!({"config": config})
    } else {
        json!({"ok": true, "config": config})
    };
    native_json(StatusCode::OK, body, &headers)
}

fn read_query(request: &Request) -> Input {
    let pairs: Vec<(String, String)> =
        form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
            .map(|(key, value)| {
                (
                    hono_decode_component(&key).into_owned(),
                    hono_decode_component(&value).into_owned(),
                )
            })
            .collect();
    let first = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    Input {
        session_id: first("sessionId"),
        thread_id: first("threadId"),
        resource_id: first("resourceId"),
        factory_id: first("factoryId").filter(|id| !id.is_empty()),
        patch: Map::new(),
    }
}

async fn read_put(request: Request, target: &Target) -> Result<Input, Response> {
    let headers = request.headers().clone();
    let (_, body) = request.into_parts();
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return Err(bad_request(&headers, "Request body too large"));
    }
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return Err(bad_request(&headers, "Request body too large"));
    };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let value = match serde_json::from_str::<Value>(text) {
        Ok(value) => value,
        Err(_) => match infinite_threshold(text) {
            Some(name) => {
                return Err(pg_error(
                    &headers,
                    &format!("invalid input syntax for type integer: \"{name}\""),
                ));
            }
            None => return Err(bad_request(&headers, INVALID_JSON)),
        },
    };
    if value.is_null() {
        return Err(internal_error(&headers, NULL_BODY_MESSAGE));
    }
    let text_field = |name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
    let factory_id = match value.get("factoryId") {
        Some(Value::String(id)) if !id.is_empty() => Some(id.clone()),
        _ => None,
    };
    let (session_id, thread_id, resource_id) = (
        text_field("sessionId"),
        text_field("threadId"),
        text_field("resourceId"),
    );
    let mut patch = Map::new();
    match target {
        Target::Model { observer } => {
            let model = match value.get("modelId").and_then(Value::as_str) {
                Some(model) => model.trim(),
                None => return Err(bad_request(&headers, MISSING_MODEL)),
            };
            if model.is_empty() {
                return Err(bad_request(&headers, MISSING_MODEL));
            }
            patch.insert(
                if *observer {
                    "observerModelId"
                } else {
                    "reflectorModelId"
                }
                .into(),
                if model == "auto" {
                    Value::Null
                } else {
                    Value::String(model.to_owned())
                },
            );
        }
        Target::Thresholds => {
            if let Some(name) = infinite_threshold(text).or_else(|| {
                ["observationThreshold", "reflectionThreshold"]
                    .iter()
                    .find(|key| {
                        value.get(key).is_some_and(|threshold| {
                            threshold
                                .as_f64()
                                .or_else(|| threshold.to_string().parse().ok())
                                .is_some_and(f64::is_infinite)
                        })
                    })
                    .map(|_| "Infinity")
            }) {
                return Err(pg_error(
                    &headers,
                    &format!("invalid input syntax for type integer: \"{name}\""),
                ));
            }
            let observation = threshold(value.get("observationThreshold"));
            let reflection = threshold(value.get("reflectionThreshold"));
            if observation.is_none() && reflection.is_none() {
                return Err(bad_request(&headers, MISSING_THRESHOLDS));
            }
            if let Some(observation) = observation
                && observation < MIN_OBSERVATION_THRESHOLD
            {
                return Err(bad_request(
                    &headers,
                    "observationThreshold must be greater than 2000 tokens",
                ));
            }
            for (key, threshold) in [
                ("observationThreshold", observation),
                ("reflectionThreshold", reflection),
            ] {
                if let Some(threshold) = threshold {
                    if threshold > i32::MAX as f64 {
                        return Err(pg_error(
                            &headers,
                            &format!(
                                "value \"{}\" is out of range for type integer",
                                js_number(threshold)
                            ),
                        ));
                    }
                    patch.insert(key.into(), json!(threshold as i64));
                }
            }
        }
        Target::Attachments => {
            let raw = value.get("value");
            let value = match raw {
                Some(Value::String(raw)) if raw == "auto" => json!("auto"),
                Some(Value::Bool(raw)) => json!(raw),
                _ => return Err(bad_request(&headers, BAD_ATTACHMENTS)),
            };
            patch.insert("observeAttachments".into(), value);
        }
        Target::Read => {}
    }
    Ok(Input {
        session_id,
        thread_id,
        resource_id,
        factory_id,
        patch,
    })
}

fn threshold(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|threshold| *threshold > 0.0)
        .map(|threshold| threshold.round())
}

fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

fn infinite_threshold(text: &str) -> Option<&'static str> {
    ["observationThreshold", "reflectionThreshold"]
        .iter()
        .find_map(|key| {
            text.match_indices(key).find_map(|(index, _)| {
                let after = text[index + key.len()..].trim_start();
                let number = after.strip_prefix(':')?.trim_start();
                let end = number
                    .find(|character: char| {
                        !(character.is_ascii_digit() || "+-.eE".contains(character))
                    })
                    .unwrap_or(number.len());
                let token = &number[..end];
                (token.parse::<f64>() == Ok(f64::INFINITY)).then_some("Infinity")
            })
        })
}

fn bad_request(headers: &HeaderMap, error: &str) -> Response {
    native_json(StatusCode::BAD_REQUEST, json!({"error": error}), headers)
}

fn pg_error(headers: &HeaderMap, message: &str) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": message}),
        headers,
    )
}

fn internal_error(headers: &HeaderMap, message: &str) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error","message":message}),
        headers,
    )
}

fn unauthorised(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error":"unauthorized"}),
        headers,
    )
}

fn credential_failure(
    headers: &HeaderMap,
    error: factory_model_credential_reads::CredentialReadError,
) -> Response {
    tracing::error!(%error, "OM configuration credential read failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading OM configuration"}),
        headers,
    )
}

fn storage_failure(headers: &HeaderMap, error: sqlx::Error) -> Response {
    tracing::error!(%error, "OM configuration storage failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"error reading OM configuration"}),
        headers,
    )
}

#[derive(sqlx::FromRow)]
struct Project {
    default_model_id: Option<String>,
    model_scope: Option<String>,
}

async fn resolve_project(
    pool: &PgPool,
    factory_id: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<Project>, Response> {
    let Some(factory_id) = factory_id else {
        return Ok(None);
    };
    let unavailable = || {
        native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"factory_unavailable"}),
            headers,
        )
    };
    if !factory_projects::is_uuid(factory_id) {
        return Err(unavailable());
    }
    match sqlx::query_as::<_, Project>(
        "SELECT default_model_id, model_scope FROM factory_projects WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(LOCAL)
    .bind(factory_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(project)) => Ok(Some(project)),
        Ok(None) => Err(native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"factory_project_not_found"}),
            headers,
        )),
        Err(_) => Err(unavailable()),
    }
}

enum Scope {
    User,
    Organization,
    Session { owner: String, organization: bool },
}

async fn resolve_scope(
    pool: &PgPool,
    integrations: &'static [&'static str],
    input: &Input,
    project: Option<&Project>,
    headers: &HeaderMap,
) -> Result<Scope, Response> {
    let (Some(session_id), Some(_)) = (input.session_id.as_deref(), input.thread_id.as_deref())
    else {
        if input.thread_id.is_some() {
            return Err(bad_request(headers, "invalid_session_context"));
        }
        return Ok(match project {
            Some(project) if project.model_scope.as_deref() == Some("user") => Scope::User,
            Some(_) => Scope::Organization,
            None => Scope::User,
        });
    };
    let session_id = session_id.trim();
    let Some(thread) = input
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|thread| !thread.is_empty())
    else {
        return Err(bad_request(headers, "invalid_session_context"));
    };
    if session_id.is_empty() {
        return Err(bad_request(headers, "invalid_session_context"));
    }
    let resource = input
        .resource_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or(session_id);
    let policy = factory_session_model_policy::resolve(
        pool,
        LOCAL,
        factory_session_model_policy::Address {
            resource,
            thread,
            session: session_id,
        },
        integrations,
    )
    .await
    .map_err(|error| storage_failure(headers, error))?;
    let Some(policy) = policy else {
        return Err(native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"session_model_policy_unavailable"}),
            headers,
        ));
    };
    Ok(match policy.scope() {
        CredentialScope::Factory => Scope::Session {
            owner: policy.owner().to_owned(),
            organization: true,
        },
        _ => Scope::Session {
            owner: policy.owner().to_owned(),
            organization: false,
        },
    })
}

#[derive(Default)]
struct Available {
    providers: Vec<String>,
    gateway: bool,
}

async fn available_providers(
    pool: &PgPool,
    key: &SecretKey,
    scope: &Scope,
) -> Result<Available, factory_model_credential_reads::CredentialReadError> {
    let (organization, user) = match scope {
        Scope::Organization => (true, LOCAL),
        Scope::User => (false, LOCAL),
        Scope::Session {
            owner,
            organization,
        } => (*organization, owner.as_str()),
    };
    let catalog =
        factory_model_credential_reads::list_initialized_credentials(pool, LOCAL, user, key)
            .await?;
    let gateway = catalog.status.iter().any(|status| {
        status.provider == GATEWAY_PROVIDER && granted(status) && in_scope(status, organization)
    });
    let providers = catalog
        .status
        .iter()
        .filter(|status| granted(status) && in_scope(status, organization))
        .map(|status| status.provider.clone())
        .collect();
    let mut available = Available { providers, gateway };
    for provider in custom_providers(pool, organization, user).await? {
        available.providers.push(provider);
    }
    Ok(available)
}

fn in_scope(status: &factory_model_credential_reads::CredentialStatus, organization: bool) -> bool {
    match status.scope {
        factory_model_projection::CredentialScope::Org => organization,
        factory_model_projection::CredentialScope::User => !organization,
    }
}

fn granted(status: &factory_model_credential_reads::CredentialStatus) -> bool {
    match status.kind {
        Some(factory_model_projection::CredentialKind::Oauth) => true,
        Some(factory_model_projection::CredentialKind::ApiKey) => {
            status.api_key_nonblank == Some(true)
        }
        _ => false,
    }
}

async fn custom_providers(
    pool: &PgPool,
    organization: bool,
    user: &str,
) -> Result<Vec<String>, sqlx::Error> {
    if organization {
        return sqlx::query_scalar::<_, String>(
            "SELECT provider_id FROM custom_providers WHERE org_id = $1",
        )
        .bind(LOCAL)
        .fetch_all(pool)
        .await;
    }
    sqlx::query_scalar::<_, String>(
        "SELECT provider_id FROM user_custom_providers WHERE org_id = $1 AND user_id = $2",
    )
    .bind(LOCAL)
    .bind(user)
    .fetch_all(pool)
    .await
}

async fn load(pool: &PgPool, org: &str, user: &str) -> Result<Option<Settings>, sqlx::Error> {
    sqlx::query_as::<_, Settings>(
        "SELECT observer_model_id, reflector_model_id, observation_threshold, reflection_threshold, observe_attachments FROM memory_settings WHERE org_id = $1 AND user_id = $2",
    )
    .bind(org)
    .bind(user)
    .fetch_optional(pool)
    .await
}

const UPSERT_SETTINGS: &str = "INSERT INTO memory_settings \
    (id, org_id, user_id, observer_model_id, reflector_model_id, observation_threshold, \
     reflection_threshold, observe_attachments, created_at, updated_at) \
VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, now(), now()) \
ON CONFLICT (org_id, user_id) DO UPDATE SET \
    observer_model_id = CASE WHEN $8 THEN EXCLUDED.observer_model_id ELSE memory_settings.observer_model_id END, \
    reflector_model_id = CASE WHEN $9 THEN EXCLUDED.reflector_model_id ELSE memory_settings.reflector_model_id END, \
    observation_threshold = CASE WHEN $10 THEN EXCLUDED.observation_threshold ELSE memory_settings.observation_threshold END, \
    reflection_threshold = CASE WHEN $11 THEN EXCLUDED.reflection_threshold ELSE memory_settings.reflection_threshold END, \
    observe_attachments = CASE WHEN $12 THEN EXCLUDED.observe_attachments ELSE memory_settings.observe_attachments END, \
    updated_at = now()";

async fn persist(
    pool: &PgPool,
    org: &str,
    user: &str,
    patch: &Map<String, Value>,
) -> Result<(), sqlx::Error> {
    let text = |name: &str| patch.get(name).and_then(Value::as_str).map(str::to_owned);
    let number = |name: &str| {
        patch
            .get(name)
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok())
    };
    let json = |name: &str| patch.get(name).cloned();
    let provided = |name: &str| patch.contains_key(name);
    sqlx::query(UPSERT_SETTINGS)
        .bind(org)
        .bind(user)
        .bind(text("observerModelId"))
        .bind(text("reflectorModelId"))
        .bind(number("observationThreshold"))
        .bind(number("reflectionThreshold"))
        .bind(json("observeAttachments"))
        .bind(provided("observerModelId"))
        .bind(provided("reflectorModelId"))
        .bind(provided("observationThreshold"))
        .bind(provided("reflectionThreshold"))
        .bind(provided("observeAttachments"))
        .execute(pool)
        .await
        .map(|_| ())
}

fn om_config(record: Option<&Settings>, fallback_model: &str, available: &Available) -> Value {
    let auto_model_id = auto_om_model_id(fallback_model, &available.providers);
    let observer_model = record.and_then(|record| record.observer_model_id.as_deref());
    let reflector_model = record.and_then(|record| record.reflector_model_id.as_deref());
    let observer_effective = observer_model.unwrap_or(&auto_model_id);
    let reflector_effective = reflector_model.unwrap_or(&auto_model_id);
    json!({
        "observer": role_config(observer_model, observer_effective, available),
        "reflector": role_config(reflector_model, reflector_effective, available),
        "observerModelId": observer_effective,
        "reflectorModelId": reflector_effective,
        "observationThreshold": record
            .and_then(|record| record.observation_threshold)
            .map_or(30_000, |threshold| threshold.max(MIN_OBSERVATION_THRESHOLD as i32)),
        "reflectionThreshold": record.and_then(|record| record.reflection_threshold).unwrap_or(40_000),
        "observeAttachments": record
            .and_then(|record| record.observe_attachments.clone())
            .unwrap_or_else(|| json!("auto")),
    })
}

fn role_config(model: Option<&str>, effective: &str, available: &Available) -> Value {
    let provider = model_provider(effective);
    let status = if available
        .providers
        .iter()
        .any(|candidate| candidate == provider)
        || (effective.starts_with(GATEWAY_PREFIX) && available.gateway)
    {
        "available"
    } else {
        "unavailable"
    };
    json!({
        "model": model.unwrap_or("auto"),
        "effectiveModelId": effective,
        "effectiveModelSource": if model.is_none() { "configured-default" } else { "explicit" },
        "providerStatus": status,
    })
}

fn model_provider(model_id: &str) -> &str {
    let custom = model_id.strip_prefix(CUSTOM_PREFIX).unwrap_or(model_id);
    let routed = custom.strip_prefix(GATEWAY_PREFIX).unwrap_or(custom);
    routed.split('/').next().unwrap_or("")
}

fn auto_om_model_id(current_model_id: &str, available: &[String]) -> String {
    let google = available.iter().any(|provider| provider == "google");
    if current_model_id.is_empty() {
        return DEFAULT_OM_MODEL.to_owned();
    }
    let memory_model_id = current_model_id
        .strip_prefix(CUSTOM_PREFIX)
        .unwrap_or(current_model_id);
    let prefix = memory_model_id
        .strip_prefix(GATEWAY_PREFIX)
        .map(|_| GATEWAY_PREFIX)
        .unwrap_or("");
    let provider = memory_model_id[prefix.len()..]
        .split('/')
        .next()
        .unwrap_or("");
    let picked = if google {
        DEFAULT_OM_MODEL.to_owned()
    } else {
        AUTO_MODEL_BY_PROVIDER
            .iter()
            .find(|(candidate, _)| *candidate == provider)
            .map(|(_, model)| format!("{prefix}{model}"))
            .unwrap_or_else(|| memory_model_id.to_owned())
    };
    if picked == memory_model_id {
        current_model_id.to_owned()
    } else {
        picked
    }
}

#[cfg(test)]
#[path = "factory-web-om-config-tests.rs"]
mod tests;
