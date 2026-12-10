//! Native routes for Mastra's score API.
//!
//! Route semantics are pinned to the installed `@mastra/server` scores handler
//! (`scores-e2wpnbas.js:18-95,105-300`). The factory runs with score storage
//! disabled (`factory.js:1247` `disableScoreStorage ?? true`, which wires
//! `DiscardingScoresStorage`), so `POST /scores` echoes the normalised score
//! without persisting it and every listing is empty. Entity routes still run
//! the original agent and workflow existence checks first.
//! The code-defined scorer registry is embedded from `factory-mastra-api-scores-registry.json`
//! (`constants-CFWgIaqA.js:1353-1470`).
//! Factory auth and deployer CORS/timeout wrap these API routes
//! (`factory.js:1654-1660`; `server/index.js:5141-5150`).

use axum::{
    Extension,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{SecondsFormat, Utc};
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::factory_mastra_api_agents;
use super::factory_mastra_api_scores_json::{JsObject, JsValue, Malformed, parse};
use super::factory_mastra_api_stored_agents::{get_resolved, invalid_body};
use super::factory_mastra_api_workflows::workflow_map;
use super::{Original, ProjectReads, native_json, native_raw_json};

const BODY_LIMIT: usize = 4_718_592;

const SCORERS: &str = include_str!("factory-mastra-api-scores-registry.json");
const DEFAULT_PAGE: i64 = 0;
const DEFAULT_PER_PAGE: i64 = 10;
const MAX_PER_PAGE: i64 = 100;

/// getScorerById over the embedded scorer registry (resolveTarget, manager-BUIpgltB.js L58).
pub(super) fn scorer_is_registered(scorer_id: &str) -> bool {
    serde_json::from_str::<Value>(SCORERS).is_ok_and(|registry| registry.get(scorer_id).is_some())
}

enum Listing<'a> {
    Run,
    Scorer,
    Entity {
        entity_type: &'a str,
        entity_id: &'a str,
    },
}

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path();
    if path == "/api/scores" {
        return if request.method() == Method::POST {
            save(request).await
        } else {
            not_found()
        };
    }
    if request.method() != Method::GET {
        return not_found();
    }
    if path == "/api/scores/scorers" {
        return registry(request.headers(), None);
    }
    if let Some(id) = path.strip_prefix("/api/scores/scorers/") {
        return registry(request.headers(), Some(id));
    }
    let Some(listing) = listing(path) else {
        return not_found();
    };
    let (page, per_page) = match pagination(request.uri().query()) {
        Ok(pagination) => pagination,
        Err((field, message)) => return invalid_query(request.headers(), field, message),
    };
    if let Listing::Entity {
        entity_type,
        entity_id,
    } = listing
    {
        match entity_error(&storage.pool, entity_type, entity_id).await {
            Ok(None) => {}
            Ok(Some((status, message))) => {
                return native_json(status, json!({"error": message}), request.headers());
            }
            Err(error) => {
                eprintln!("Native score entity lookup error: {error}");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Internal server error"}),
                    request.headers(),
                );
            }
        }
    }
    native_json(
        StatusCode::OK,
        empty_list(page, per_page),
        request.headers(),
    )
}

fn registry(headers: &HeaderMap, scorer_id: Option<&str>) -> Response {
    let registry: Value = match serde_json::from_str(SCORERS) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("Invalid embedded scorer registry: {error}");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                headers,
            );
        }
    };
    let body = match scorer_id {
        Some(id) => match registry.get(id) {
            Some(value) => value.clone(),
            None => Value::Null,
        },
        None => registry,
    };
    native_json(StatusCode::OK, body, headers)
}

fn listing(path: &str) -> Option<Listing<'_>> {
    if path.starts_with("/api/scores/run/") {
        Some(Listing::Run)
    } else if path.starts_with("/api/scores/scorer/") {
        Some(Listing::Scorer)
    } else {
        parse_entity_path(path)
    }
}

fn parse_entity_path(path: &str) -> Option<Listing<'_>> {
    let suffix = path.strip_prefix("/api/scores/entity/")?;
    let (entity_type, entity_id) = suffix.split_once('/')?;
    (!entity_type.is_empty() && !entity_id.is_empty() && !entity_id.contains('/')).then_some(
        Listing::Entity {
            entity_type,
            entity_id,
        },
    )
}

fn query_value<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

fn pagination(query: Option<&str>) -> Result<(i64, i64), (&'static str, &'static str)> {
    let page = match query_value(query, "page") {
        Some(value) => parse_pagination_value(value).map_err(|message| ("page", message))?,
        None => DEFAULT_PAGE,
    };
    let per_page = match query_value(query, "perPage") {
        Some(value) => parse_pagination_value(value).map_err(|message| ("perPage", message))?,
        None => DEFAULT_PER_PAGE,
    };
    Ok((page, per_page.min(MAX_PER_PAGE)))
}

fn parse_pagination_value(value: &str) -> Result<i64, &'static str> {
    let number = if value.is_empty() {
        0.0
    } else {
        value
            .parse::<f64>()
            .map_err(|_| "Invalid input: expected number, received NaN")?
    };
    if !number.is_finite() {
        return Err("Invalid input: expected number, received NaN");
    }
    if number.fract() != 0.0 {
        return Err("Invalid input: expected int, received number");
    }
    if number < 0.0 {
        return Err("Too small: expected number to be >=0");
    }
    if number > i64::MAX as f64 {
        return Err("Too big: expected number to be <=9007199254740991");
    }
    Ok(number as i64)
}

fn invalid_query(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

fn empty_list(page: i64, per_page: i64) -> Value {
    json!({"pagination":{"total":0,"page":page,"perPage":per_page,"hasMore":false},"scores":[]})
}

/// Original `getAgentFromSystem` (AGENT) and `mastra.getWorkflowById` (WORKFLOW)
/// run before the listing; other entity types list nothing.
async fn entity_error(
    pool: &PgPool,
    entity_type: &str,
    entity_id: &str,
) -> Result<Option<(StatusCode, String)>, String> {
    match entity_type {
        "AGENT" => {
            if code_agent_exists(entity_id) {
                return Ok(None);
            }
            match get_resolved(pool, entity_id, "published")
                .await
                .map_err(|error| error.to_string())?
            {
                Some(agent)
                    if agent.get("resolvedVersionId").is_some() && local_user_can_read(&agent) =>
                {
                    Ok(None)
                }
                _ => Ok(Some((
                    StatusCode::NOT_FOUND,
                    format!("Agent with id {entity_id} not found"),
                ))),
            }
        }

        "WORKFLOW" => {
            let workflows = workflow_map().map_err(|error| error.to_string())?;
            if workflows.get(entity_id).is_some() {
                Ok(None)
            } else {
                Ok(Some((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Workflow with id {entity_id} not found"),
                )))
            }
        }
        _ => Ok(None),
    }
}

/// Original `assertReadAccess` (`getAgentFromSystem` access "read") for the single
/// `LocalFactoryAuth` user: caller id `local`, no RBAC permissions. Ownerless and
/// public rows are readable; other rows only by their owner.
fn local_user_can_read(agent: &Value) -> bool {
    let owned_by_local = agent
        .get("authorId")
        .is_none_or(|owner| owner.is_null() || owner.as_str() == Some("local"));
    owned_by_local || agent.get("visibility").and_then(Value::as_str) == Some("public")
}

fn code_agent_exists(agent_id: &str) -> bool {
    let registry = factory_mastra_api_agents::registry();
    ["agentDetails", "agents"].into_iter().any(|view| {
        registry
            .get(view)
            .and_then(Value::as_object)
            .is_some_and(|agents| agents.contains_key(agent_id))
    })
}

async fn save(request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return invalid_body(headers);
    };
    if bytes.is_empty() {
        return invalid_body(headers);
    }
    let body = match parse(&bytes) {
        Ok(body) => body,
        Err(Malformed) => return malformed_body(&bytes, headers),
    };
    let mut object = match body {
        JsValue::Object(object) => object,
        other => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", other.type_name())}]}),
                headers,
            );
        }
    };
    let score = match object.take("score") {
        None => return score_read_error("undefined", headers),
        Some(JsValue::Null) => return score_read_error("null", headers),
        Some(score) => score,
    };
    let stored = stored_score(score);
    native_raw_json(StatusCode::OK, format!("{{\"score\":{stored}}}"), headers)
}

/// The V8 `JSON.parse` message for a body that is not JSON, as the stored routes report it.
fn malformed_body(bytes: &[u8], headers: &HeaderMap) -> Response {
    let decoded = String::from_utf8_lossy(bytes);
    let text = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);
    let message = json_parse_error(text).unwrap_or_default();
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
        headers,
    )
}

fn score_read_error(missing: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": format!("Cannot read properties of {missing} (reading 'id')")}),
        headers,
    )
}

/// Original discarding `saveScore`: `{...score, id: score.id ?? uuid, createdAt, updatedAt}`.
/// Spreading an array or string yields one own property per element or UTF-16 code unit;
/// a number or boolean yields nothing. Returns the stored score as JSON text.
fn stored_score(score: JsValue) -> String {
    let mut fields = match score {
        JsValue::Object(fields) => fields,
        JsValue::Array(items) => index_keys(items),
        JsValue::String(units) => {
            index_keys(units.into_iter().map(|unit| JsValue::String(vec![unit])))
        }
        _ => JsObject::default(),
    };
    let id = match fields.take("id") {
        None | Some(JsValue::Null) => JsValue::text(&Uuid::new_v4().to_string()),
        Some(id) => id,
    };
    let now = timestamp();
    fields.insert("id", id);
    fields.insert("createdAt", JsValue::text(&now));
    fields.insert("updatedAt", JsValue::text(&now));
    fields.to_json()
}

fn timestamp() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn index_keys(values: impl IntoIterator<Item = JsValue>) -> JsObject {
    let mut fields = JsObject::default();
    for (index, value) in values.into_iter().enumerate() {
        fields.insert(&index.to_string(), value);
    }
    fields
}

fn not_found() -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    response
}
