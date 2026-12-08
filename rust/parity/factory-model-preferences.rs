//! Native local-personal model defaults and model-pack routes.
//! Session model switches return the original unloaded-session conflict (`model-pack-routes.js:221-226`).
//! The successful controller-owned switch and thread-metadata write path (`model-pack-routes.js:232-249`) remains bounded on the controller/sandbox runtime port.

use axum::{
    Extension,
    body::{HttpBody, to_bytes},
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, header::HOST, uri::Authority},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::{net::Ipv4Addr, sync::Arc};
use tokio::sync::OnceCell;

use super::{
    Original, ProjectReads, factory_health,
    factory_pg_collection::{
        self as collection, CollectionSchema, Column, ColumnType, Index, Partial,
    },
    local_auth_host, native_json,
};

const BODY_LIMIT: usize = 4_718_592;
const DEFAULTS_UNAVAILABLE: &str =
    "Default model storage is unavailable — the app database is not configured or failed to start.";
// Shipped `storage/domains/model-defaults/base.js:6-31`.
const USER_DEFAULT_MODELS: CollectionSchema = CollectionSchema {
    name: "user_default_models",
    columns: &[
        Column::new("id", ColumnType::UuidPk),
        Column::new("org_id", ColumnType::Text),
        Column::new("user_id", ColumnType::Text),
        Column::new("model_id", ColumnType::Text),
        Column::new("thinking_level", ColumnType::Text).nullable(),
        Column::new("model_packs", ColumnType::Json).nullable(),
        Column::new("default_model_pack_id", ColumnType::Text).nullable(),
        Column::new("updated_at", ColumnType::Timestamp),
    ],
    unique_indexes: &[Index {
        name: "user_default_models_org_user_key",
        columns: &["org_id", "user_id"],
        partial: Partial::All,
    }],
    indexes: &[],
};
// The original's insert supplies a random UUID primary key (pg dist/index.js:30267).
const UPSERT_DEFAULTS: &str = "INSERT INTO user_default_models (id, org_id, user_id, model_id, thinking_level, model_packs, default_model_pack_id, updated_at) VALUES (gen_random_uuid(), 'local', 'local', $1, $2, $3, $4, now()) ON CONFLICT (org_id, user_id) DO UPDATE SET model_id = EXCLUDED.model_id, thinking_level = EXCLUDED.thinking_level, model_packs = EXCLUDED.model_packs, default_model_pack_id = EXCLUDED.default_model_pack_id, updated_at = EXCLUDED.updated_at";

/// Single-flight: concurrent first requests share one DDL run; a failure is not
/// cached, so a later request retries.
#[derive(Default)]
pub(super) struct Readiness(OnceCell<()>);

async fn ensure_ready(
    pool: &PgPool,
    readiness: &Readiness,
    headers: &HeaderMap,
) -> Result<(), Response> {
    readiness
        .0
        .get_or_try_init(|| collection::ensure_collection(pool, &USER_DEFAULT_MODELS))
        .await
        .map(|&()| ())
        .map_err(|_| {
            native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"model_defaults_unavailable","message":DEFAULTS_UNAVAILABLE}),
                headers,
            )
        })
}
const LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

#[derive(sqlx::FromRow)]
struct Record {
    model_id: String,
    thinking_level: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(readiness): Extension<Arc<Readiness>>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    let path = request.uri().path().to_owned();
    let supported = (path == "/web/config/default-model"
        && matches!(*request.method(), Method::GET | Method::PUT))
        || (path == "/web/config/model-packs" && *request.method() == Method::PUT)
        || (path == "/web/config/session-model" && *request.method() == Method::PUT);
    if !supported {
        if *request.method() == Method::GET {
            return super::factory_route_registry::fallback(State(original), request).await;
        }
        return super::factory_route_registry::not_found(request.headers());
    }
    if path == "/web/config/session-model" && !session_model_host(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    if path != "/web/config/session-model" && !local_auth_host(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    if !super::factory_catalog_routes::local_origin(request.headers()) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    if path == "/web/config/session-model" {
        if let Err(response) = ensure_ready(&storage.pool, &readiness, request.headers()).await {
            return response;
        }
        return set_session_model(&storage.pool, request).await;
    }
    if let Err(response) = ensure_ready(&storage.pool, &readiness, request.headers()).await {
        return response;
    }
    if *request.method() == Method::GET {
        return get(&storage.pool, request.headers()).await;
    }
    let (parts, body) = request.into_parts();
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return bad_body(
            &parts.headers,
            "Request body too large",
            StatusCode::PAYLOAD_TOO_LARGE,
        );
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return bad_body(
                &parts.headers,
                "Request body too large",
                StatusCode::PAYLOAD_TOO_LARGE,
            );
        }
    };
    let parsed = String::from_utf8_lossy(&bytes);
    let parsed = parsed.strip_prefix('\u{feff}').unwrap_or(&parsed);
    let Ok(value) = serde_json::from_str::<Value>(parsed) else {
        return bad_body(&parts.headers, "Invalid JSON body", StatusCode::BAD_REQUEST);
    };
    if path == "/web/config/default-model" {
        return set_default_model(&storage.pool, &parts.headers, &value).await;
    }
    set_model_packs(&storage.pool, &parts.headers, &value).await
}

async fn set_session_model(pool: &PgPool, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return bad_body(
            headers,
            "Request body too large",
            StatusCode::PAYLOAD_TOO_LARGE,
        );
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return bad_body(
                headers,
                "Request body too large",
                StatusCode::PAYLOAD_TOO_LARGE,
            );
        }
    };
    let parsed = String::from_utf8_lossy(&bytes);
    let parsed = parsed.strip_prefix('\u{feff}').unwrap_or(&parsed);
    let Ok(value) = serde_json::from_str::<Value>(parsed) else {
        return bad_body(headers, "Invalid JSON body", StatusCode::BAD_REQUEST);
    };
    if let Some(message) = session_model_validation_error(&value) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_session_model","message":message}),
            headers,
        );
    }
    // LocalFactoryAuth fixes the user id at "local" (local-auth.js:3-6), and
    // credential-policy.js:17-18,27 accepts that resource without a source session.
    // Unresolvable owners throw in credential-policy.js:38; config.js:704-705
    // maps that policy failure to this 403.
    if value["resourceId"].as_str() != Some("local") {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"session_model_policy_unavailable"}),
            headers,
        );
    }
    // A model choice is always a target (model-pack-routes.js:48-54); without
    // an active controller thread the original returns 409 (lines 221-231).
    if value["selection"]["kind"] == "model" {
        return session_not_running(headers);
    }
    // resolveRoutedModelDefaults.js:34-45 reads this user's persisted model packs.
    let record = match load(pool, "local", "local").await {
        Ok(record) => record,
        Err(error) => return storage_error(error, headers),
    };
    // For a missing pack target the original returns 404 (model-pack-routes.js:216-219).
    if !session_pack_exists(record, &value["selection"]) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({
                "error":"model_pack_not_found",
                "message":"That model pack no longer exists. Reopen the model menu to see the current packs."
            }),
            headers,
        );
    }
    session_not_running(headers)
}

// LocalFactoryAuth.isLocalRequest accepts loopback hostnames (`local-auth.js:8-27`).
fn session_model_host(request: &Request) -> bool {
    if let Some(authority) = request.uri().authority() {
        return session_model_loopback_host(authority.host());
    }
    request
        .headers()
        .get(HOST)
        .and_then(|host| Authority::try_from(host.as_bytes()).ok())
        .is_some_and(|authority| session_model_loopback_host(authority.host()))
}

fn session_model_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .get(host.len().saturating_sub(".localhost".len())..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".localhost"))
        || host == "[::1]"
        || host
            .parse::<Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback())
}

fn session_not_running(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({
            "error":"session_not_running",
            "message":"This session is not running yet. Try again once it has started."
        }),
        headers,
    )
}

fn session_pack_exists(record: Option<Record>, selection: &Value) -> bool {
    let defaults = personal_defaults(record);
    let pack_id = match selection["kind"].as_str() {
        Some("default") => defaults.get("defaultModelPackId").and_then(Value::as_str),
        Some("pack") => selection.get("packId").and_then(Value::as_str),
        _ => return true,
    };
    defaults
        .get("modelPacks")
        .and_then(Value::as_array)
        .is_some_and(|packs| {
            packs.iter().any(|pack| {
                pack.get("id").and_then(Value::as_str) == pack_id
                    && pack
                        .get("models")
                        .and_then(Value::as_array)
                        .is_some_and(|models| !models.is_empty())
            })
        })
}

fn session_model_validation_error(value: &Value) -> Option<&'static str> {
    let Some(object) = value.as_object() else {
        return Some(object_type_error(value));
    };
    if let Some(message) = required_nonempty_string_error(object.get("resourceId")) {
        return Some(message);
    }
    if let Some(message) = required_nonempty_string_error(object.get("threadId")) {
        return Some(message);
    }
    if let Some(session) = object.get("sessionId")
        && !session.is_string()
    {
        return Some(string_type_error(Some(session)));
    }
    let Some(selection_value) = object.get("selection") else {
        return Some("Invalid input: expected object, received undefined");
    };
    let Some(selection) = selection_value.as_object() else {
        return Some(object_type_error(selection_value));
    };
    match selection.get("kind").and_then(Value::as_str) {
        Some("default") => None,
        Some("pack") => required_nonempty_string_error(selection.get("packId")),
        Some("model") => {
            let Some(model_id) = selection.get("modelId") else {
                return Some(string_type_error(None));
            };
            if !model_id.is_string() {
                return Some(string_type_error(Some(model_id)));
            }
            if parse_model_id(model_id).is_none() {
                return Some("Use a provider/model ID, e.g. \"anthropic/claude-opus-5.5\"");
            }
            match selection.get("thinkingLevel") {
                None => None,
                Some(Value::String(level)) if LEVELS.contains(&level.as_str()) => None,
                Some(_) => Some(
                    "Invalid option: expected one of \"off\"|\"low\"|\"medium\"|\"high\"|\"xhigh\"|\"max\"",
                ),
            }
        }
        _ => Some("Invalid discriminator value. Expected 'default' | 'pack' | 'model'"),
    }
}

fn required_nonempty_string_error(value: Option<&Value>) -> Option<&'static str> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => None,
        Some(Value::String(_)) => Some("Too small: expected string to have >=1 characters"),
        other => Some(string_type_error(other)),
    }
}

fn string_type_error(value: Option<&Value>) -> &'static str {
    match value {
        None => "Invalid input: expected string, received undefined",
        Some(Value::Null) => "Invalid input: expected string, received null",
        Some(Value::Bool(_)) => "Invalid input: expected string, received boolean",
        Some(Value::Number(_)) => "Invalid input: expected string, received number",
        Some(Value::Array(_)) => "Invalid input: expected string, received array",
        Some(Value::Object(_)) => "Invalid input: expected string, received object",
        Some(Value::String(_)) => "Invalid input: expected string, received string",
    }
}
fn object_type_error(value: &Value) -> &'static str {
    match value {
        Value::Null => "Invalid input: expected object, received null",
        Value::Bool(_) => "Invalid input: expected object, received boolean",
        Value::Number(_) => "Invalid input: expected object, received number",
        Value::String(_) => "Invalid input: expected object, received string",
        Value::Array(_) => "Invalid input: expected object, received array",
        Value::Object(_) => "Invalid input",
    }
}

async fn get(pool: &PgPool, headers: &HeaderMap) -> Response {
    match load(pool, "local", "local").await {
        Ok(Some(record)) => native_json(StatusCode::OK, personal_defaults(Some(record)), headers),
        Ok(None) => native_json(StatusCode::OK, personal_defaults(None), headers),
        Err(error) => storage_error(error, headers),
    }
}

async fn set_default_model(pool: &PgPool, headers: &HeaderMap, value: &Value) -> Response {
    let Some(model_id) = value.get("modelId").and_then(parse_model_id) else {
        return bad_body(headers, "Invalid modelId", StatusCode::BAD_REQUEST);
    };
    let result = async {
        let current = load(pool, "local", "local").await?;
        let next = with_default_model(current, model_id);
        let first = next
            .get("modelPacks")
            .and_then(Value::as_array)
            .and_then(|packs| packs.first());
        let model_id = first
            .and_then(|pack| pack.get("models"))
            .and_then(Value::as_array)
            .and_then(|models| models.first())
            .and_then(|model| model.get("modelId"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                sqlx::Error::Protocol("personal model pack has no default model".into())
            })?;
        let level = first
            .and_then(|pack| pack.get("models"))
            .and_then(Value::as_array)
            .and_then(|models| models.first())
            .and_then(|model| model.get("thinkingLevel"))
            .and_then(Value::as_str)
            .unwrap_or("medium");
        let default_id = next
            .get("defaultModelPackId")
            .and_then(Value::as_str)
            .unwrap_or("default");
        sqlx::query(UPSERT_DEFAULTS)
            .bind(model_id)
            .bind(level)
            .bind(&next["modelPacks"])
            .bind(default_id)
            .execute(pool)
            .await?;
        Ok::<(), sqlx::Error>(())
    }
    .await;
    match result {
        Ok(()) => native_json(
            StatusCode::OK,
            json!({"ok":true,"modelId":model_id}),
            headers,
        ),
        Err(error) => storage_error(error, headers),
    }
}

async fn set_model_packs(pool: &PgPool, headers: &HeaderMap, value: &Value) -> Response {
    let (packs, default_id) = match parse_pack_set(value) {
        Ok(set) => set,
        Err(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_model_packs","message":message}),
                headers,
            );
        }
    };
    if packs.as_array().is_some_and(Vec::is_empty) {
        return match sqlx::query(
            "DELETE FROM user_default_models WHERE org_id = 'local' AND user_id = 'local'",
        )
        .execute(pool)
        .await
        {
            Ok(_) => native_json(StatusCode::OK, personal_defaults(None), headers),
            Err(error) => storage_error(error, headers),
        };
    }
    let first = packs.as_array().and_then(|items| {
        items
            .iter()
            .find(|pack| pack.get("id") == Some(&default_id))
    });
    let model = first
        .and_then(|pack| pack.get("models"))
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    let Some(model_id) = model
        .and_then(|item| item.get("modelId"))
        .and_then(Value::as_str)
    else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_model_packs","message":"The default pack must contain a model"}),
            headers,
        );
    };
    let level = model
        .and_then(|item| item.get("thinkingLevel"))
        .and_then(Value::as_str)
        .unwrap_or("medium");
    let Some(default_id_text) = default_id.as_str() else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_model_packs","message":"There is no default pack when there are no packs"}),
            headers,
        );
    };
    match sqlx::query(UPSERT_DEFAULTS)
        .bind(model_id)
        .bind(level)
        .bind(&packs)
        .bind(default_id_text)
        .execute(pool)
        .await
    {
        Ok(_) => native_json(
            StatusCode::OK,
            json!({"modelId":model_id,"thinkingLevel":level,"modelPacks":packs,"defaultModelPackId":default_id}),
            headers,
        ),
        Err(error) => storage_error(error, headers),
    }
}

async fn load(pool: &PgPool, org_id: &str, user_id: &str) -> Result<Option<Record>, sqlx::Error> {
    sqlx::query_as::<_, Record>("SELECT model_id, thinking_level, model_packs, default_model_pack_id FROM user_default_models WHERE org_id = $1 AND user_id = $2")
        .bind(org_id).bind(user_id).fetch_optional(pool).await
}

fn personal_defaults(record: Option<Record>) -> Value {
    match record {
        Some(record) => {
            let level = record
                .thinking_level
                .as_deref()
                .filter(|level| LEVELS.contains(level))
                .unwrap_or("medium");
            let (packs, default_id) = match record.model_packs.filter(|packs| !packs.is_null()) {
                Some(packs) => (
                    packs,
                    record
                        .default_model_pack_id
                        .map_or(Value::Null, Value::String),
                ),
                None => (
                    json!([{"id":"default","name":"Default","models":[{"modelId":record.model_id,"thinkingLevel":level}]}]),
                    json!("default"),
                ),
            };
            json!({"modelId":record.model_id,"thinkingLevel":level,"modelPacks":packs,"defaultModelPackId":default_id})
        }
        None => {
            json!({"modelId":null,"thinkingLevel":null,"modelPacks":[],"defaultModelPackId":null})
        }
    }
}

fn with_default_model(record: Option<Record>, model_id: &str) -> Value {
    let defaults = personal_defaults(record);
    let packs = defaults
        .get("modelPacks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let default_id = defaults
        .get("defaultModelPackId")
        .and_then(Value::as_str)
        .unwrap_or("default");
    let mut next = packs;
    let selected = next
        .iter_mut()
        .find(|pack| pack.get("id").and_then(Value::as_str) == Some(default_id));
    if let Some(pack) = selected {
        let Some(models) = pack.get_mut("models").and_then(Value::as_array_mut) else {
            return legacy_pack(model_id);
        };
        let level = models
            .first()
            .and_then(|model| model.get("thinkingLevel"))
            .and_then(Value::as_str)
            .unwrap_or("medium")
            .to_owned();
        let replacement = json!({"modelId":model_id,"thinkingLevel":level});
        let rest: Vec<Value> = models
            .iter()
            .filter(|model| model.get("modelId").and_then(Value::as_str) != Some(model_id))
            .cloned()
            .collect();
        *models = std::iter::once(replacement).chain(rest).collect();
        json!({"modelPacks":next,"defaultModelPackId":default_id})
    } else {
        legacy_pack(model_id)
    }
}

fn legacy_pack(model_id: &str) -> Value {
    json!({"modelPacks":[{"id":"default","name":"Default","models":[{"modelId":model_id,"thinkingLevel":"medium"}]}],"defaultModelPackId":"default"})
}

fn parse_model_id(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    let trimmed = text.trim_matches(super::factory_js_text::is_whitespace);
    let (provider, model) = trimmed.split_once('/')?;
    (trimmed.chars().count() <= 256
        && !provider.is_empty()
        && !provider.chars().any(super::factory_js_text::is_whitespace)
        && model
            .chars()
            .next()
            .is_some_and(|character| !super::factory_js_text::is_whitespace(character))
        && model
            .chars()
            .last()
            .is_some_and(|character| !super::factory_js_text::is_whitespace(character))
        && !model.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
    .then_some(trimmed)
}

fn parse_pack_set(value: &Value) -> Result<(Value, Value), &'static str> {
    let mut packs = Vec::new();
    let source = value
        .get("modelPacks")
        .and_then(Value::as_array)
        .ok_or("Invalid input: expected array, received undefined")?;
    let default_id = value
        .get("defaultModelPackId")
        .cloned()
        .ok_or("Invalid input: expected string, received undefined")?;
    if source.len() > 8 {
        return Err("There can be at most 8 packs");
    }
    if source.is_empty() && !default_id.is_null() {
        return Err("There is no default pack when there are no packs");
    }
    if source.is_empty() {
        return Ok((Value::Array(packs), default_id));
    }
    let mut ids = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for pack in source {
        let id = pack
            .get("id")
            .and_then(Value::as_str)
            .ok_or("Invalid input: expected string, received undefined")?;
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err("A pack ID is 1 to 64 letters, digits, \"-\" or \"_\"");
        }
        if !ids.insert(id) {
            return Err("Two packs cannot share an ID");
        }
        let name = pack
            .get("name")
            .and_then(Value::as_str)
            .ok_or("Invalid input: expected string, received undefined")?
            .trim_matches(super::factory_js_text::is_whitespace);
        if name.is_empty() {
            return Err("A pack needs a name");
        }
        if name.chars().count() > 40 {
            return Err("A pack name is at most 40 characters");
        }
        if !names.insert(name.to_lowercase()) {
            return Err("Two packs cannot share a name");
        }
        let models = pack
            .get("models")
            .and_then(Value::as_array)
            .ok_or("Invalid input: expected array, received undefined")?;
        if models.is_empty() {
            return Err("A pack needs at least one model");
        }
        if models.len() > 4 {
            return Err("A pack holds at most 4 models");
        }
        let mut normalized = Vec::new();
        let mut model_ids = std::collections::HashSet::new();
        for model in models {
            let model_id = model
                .get("modelId")
                .and_then(parse_model_id)
                .ok_or("Use a provider/model ID, e.g. \"anthropic/claude-opus-5.5\"")?;
            let level = model
                .get("thinkingLevel")
                .and_then(Value::as_str)
                .ok_or("Invalid input: expected string, received undefined")?;
            if !LEVELS.contains(&level) {
                return Err(
                    "Invalid option: expected one of \"off\"|\"low\"|\"medium\"|\"high\"|\"xhigh\"|\"max\"",
                );
            }
            if !model_ids.insert(model_id) {
                return Err("A pack cannot list the same model twice");
            }
            normalized.push(json!({"modelId":model_id,"thinkingLevel":level}));
        }
        packs.push(json!({"id":id,"name":name,"models":normalized}));
    }
    let Some(default_id_text) = default_id.as_str() else {
        return Err(if default_id.is_null() {
            "The default pack must be one of the packs"
        } else {
            "Invalid input: expected string, received null"
        });
    };
    if !ids.contains(default_id_text) {
        return Err("The default pack must be one of the packs");
    }
    let patch_input = json!({"modelPacks":packs,"defaultModelPackId":default_id});
    let patch = super::factory_project_patch::ProjectPatch::parse(patch_input)
        .ok_or("Invalid model pack set")?;
    let parsed = patch.packs.ok_or("Invalid model pack set")?;
    Ok((parsed.packs, parsed.default_id))
}

fn storage_error(error: sqlx::Error, headers: &HeaderMap) -> Response {
    let message = match error {
        sqlx::Error::Database(error) => error.message().to_owned(),
        error => error.to_string(),
    };
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":message}),
        headers,
    )
}

fn bad_body(headers: &HeaderMap, message: &str, status: StatusCode) -> Response {
    native_json(status, json!({"error":message}), headers)
}
