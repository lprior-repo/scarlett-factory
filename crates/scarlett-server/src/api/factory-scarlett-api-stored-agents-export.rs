use std::{cmp::Ordering, sync::LazyLock};

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use icu_collator::{Collator, CollatorBorrowed};
use icu_locale::locale;
use serde_json::{Map, Value, json};
use sqlx::{Executor, PgPool, Postgres, QueryBuilder};

use super::{
    Head, SNAPSHOT_CONFIG_FIELDS, change_message_issues, denied, editor, invalid_issues, js_trim,
    native_json, read_body, received, resolve_in, response, snapshot_config_issues,
    storage_failure, validation::CODE_AGENT_FIELDS,
};
use crate::units::{
    factory_scarlett_api_agents::agent_is_registered,
    parity::mastra::stored_scope::{StoredAction, StoredResource, StoredScope},
};

fn locale_compare(left: &str, right: &str) -> Ordering {
    static COLLATOR: LazyLock<Option<CollatorBorrowed<'static>>> =
        LazyLock::new(|| Collator::try_new(locale!("en-US").into(), Default::default()).ok());
    COLLATOR.as_ref().map_or_else(
        || left.cmp(right),
        |collator| collator.compare(left, right).then_with(|| left.cmp(right)),
    )
}

fn sort_for_stable_json(value: Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.into_iter().map(sort_for_stable_json).collect()),
        Value::Object(map) => {
            let mut entries = map.into_iter().collect::<Vec<_>>();
            entries.sort_by(|left, right| locale_compare(&left.0, &right.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, entry)| (key, sort_for_stable_json(entry)))
                    .collect(),
            )
        }
        other => other,
    }
}

fn encode_uri_component(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0F)]));
        }
    }
    out
}

pub(super) async fn export(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let body = match export_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let issues = snapshot_config_issues(&body);
    if !issues.is_empty() {
        return invalid_issues(issues, headers);
    }
    match build_export(pool, scope, id, &body, headers).await {
        Ok(export) => native_json(
            StatusCode::OK,
            json!({
                "agentId":id,
                "fileName":export.file_name,
                "content":export.content,
                "config":export.config
            }),
            headers,
        ),
        Err(response) => response,
    }
}

pub(super) struct AgentExport {
    pub(super) file_name: String,
    pub(super) content: String,
    config: Value,
}

pub(super) async fn build_export(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    body: &Map<String, Value>,
    headers: &HeaderMap,
) -> Result<AgentExport, Response> {
    let code_agent = agent_is_registered(id);
    let stored = match resolve_in(pool, scope, id, "draft", None).await {
        Ok(Some(stored)) if Head::of(&stored).allows(scope, StoredAction::Read, id, false) => {
            stored
        }
        Ok(Some(_)) => return Err(denied(headers)),
        Ok(None) if code_agent => Value::Object(Map::new()),
        Ok(None) => {
            return Err(response(
                StatusCode::NOT_FOUND,
                format!("Agent with id {id} not found"),
                headers,
            ));
        }
        Err(error) => return Err(storage_failure(&error, headers)),
    };
    let fields: &[&str] = if code_agent {
        &CODE_AGENT_FIELDS
    } else {
        &SNAPSHOT_CONFIG_FIELDS
    };
    let config = sort_for_stable_json(Value::Object(
        fields
            .iter()
            .filter_map(|field| {
                body.get(*field)
                    .or_else(|| stored.get(*field))
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .collect(),
    ));
    let mut content = serde_json::to_string_pretty(&config).map_err(|_| {
        response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        )
    })?;
    content.push('\n');
    Ok(AgentExport {
        file_name: format!("agents/{}.json", encode_uri_component(id)),
        content,
        config,
    })
}

async fn export_body(
    request: Request,
    headers: &axum::http::HeaderMap,
) -> Result<serde_json::Map<String, Value>, Response> {
    match read_body(request, headers).await {
        Ok(Value::Object(body)) => Ok(body),
        Ok(other) => Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", received(&other))}]}),
            headers,
        )),
        Err(response) => Err(response),
    }
}

fn type_issue(field: &str, kind: &str, value: &Value) -> Option<Value> {
    let valid = if kind == "boolean" {
        value.is_boolean()
    } else {
        value.is_string()
    };
    (!valid).then(|| json!({"field":field,"message":format!("Invalid input: expected {kind}, received {}", received(value))}))
}

fn length_issue(field: &str, value: &Value, min: Option<usize>, max: usize) -> Option<Value> {
    let len = js_trim(value.as_str()?).encode_utf16().count();
    match min {
        Some(min) if len < min => Some(json!({"field":field,"message":format!("Too small: expected string to have >={min} characters")})),
        _ => (len > max).then(|| json!({"field":field,"message":format!("Too big: expected string to have <={max} characters")})),
    }
}

fn change_request_extra_issues(body: &serde_json::Map<String, Value>) -> Vec<Value> {
    let fields: [(&str, &str); 2] = [("userName", "string"), ("inspectOnly", "boolean")];
    let mut issues = fields
        .iter()
        .filter_map(|(field, kind)| {
            let value = body.get(*field)?;
            if let Some(issue) = type_issue(field, kind, value) {
                return Some(issue);
            }
            (*field == "userName")
                .then(|| length_issue(field, value, Some(1), 120))
                .flatten()
        })
        .collect::<Vec<_>>();
    issues.extend(change_message_issues(body.get("changeMessage"), true));
    issues
}

pub(super) async fn open_change_request(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let injected = request
        .extensions()
        .get::<editor::StoredAgentEditor>()
        .cloned();
    let body = match export_body(request, headers).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let mut issues = snapshot_config_issues(&body);
    issues.extend(change_request_extra_issues(&body));
    if !issues.is_empty() {
        return invalid_issues(issues, headers);
    }
    let Some(editor) = injected.or_else(editor::StoredAgentEditor::from_process_env) else {
        return response(
            StatusCode::BAD_REQUEST,
            "Source control provider cannot open change requests",
            headers,
        );
    };
    editor.change_request(pool, scope, id, &body, headers).await
}

pub(super) struct Dependents {
    pub(super) visible: Vec<Value>,
    hidden: usize,
}

pub(super) async fn referencing_dependents(
    executor: impl Executor<'_, Database = Postgres>,
    scope: &StoredScope,
    id: &str,
) -> sqlx::Result<Dependents> {
    let mut sql = QueryBuilder::<Postgres>::new(
        "SELECT a.id,v.name,v.agents,(a.\"authorId\" IS NULL OR a.visibility='public' OR a.\"authorId\"=",
    );
    sql.push_bind(scope.user_id()).push(
        ") IS TRUE FROM scarlett_agents a JOIN scarlett_agent_versions v ON v.org_id=a.org_id \
         AND v.project_id=a.project_id AND v.\"agentId\"=a.id AND v.id=a.\"activeVersionId\" \
         WHERE a.status='published' AND v.agents IS NOT NULL AND a.id<>",
    );
    sql.push_bind(id).push(" AND ");
    scope.push(&mut sql, "a");
    sql.push(" ORDER BY a.\"createdAt\" DESC,a.id ASC");
    let rows = sql
        .build_query_as::<(String, String, Value, bool)>()
        .fetch_all(executor)
        .await?;
    let mut dependents = Dependents {
        visible: Vec::new(),
        hidden: 0,
    };
    for (dependent, name, agents, visible) in rows {
        if !references_target(&agents, id) {
            continue;
        }
        if visible {
            dependents.visible.push(json!({"id":dependent,"name":name}));
        } else {
            dependents.hidden += 1;
        }
    }
    Ok(dependents)
}

pub(super) async fn dependents(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Response {
    let head = match Head::load(pool, scope, id).await {
        Ok(Some(head)) => head,
        Ok(None) => {
            return response(
                StatusCode::NOT_FOUND,
                format!("Stored agent with id {id} not found"),
                headers,
            );
        }
        Err(error) => return storage_failure(&error, headers),
    };
    let public = head.public_and_published();
    if !scope.allows(
        StoredResource::Agents,
        StoredAction::Read,
        id,
        head.owner.as_deref(),
        public,
    ) {
        return denied(headers);
    }
    match referencing_dependents(pool, scope, id).await {
        Ok(Dependents { visible, hidden }) => native_json(
            StatusCode::OK,
            json!({"dependents":visible,"hiddenCount":if public { hidden } else { 0 }}),
            headers,
        ),
        Err(error) => storage_failure(&error, headers),
    }
}

fn references_target(sub_agents: &Value, target_id: &str) -> bool {
    match sub_agents {
        Value::Array(variants) => variants.iter().any(|variant| {
            variant.get("value").is_some_and(|value| {
                matches!(value, Value::Object(_) | Value::Array(_)) && has_own(value, target_id)
            })
        }),
        Value::Object(map) => map.contains_key(target_id),
        _ => false,
    }
}

fn has_own(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.contains_key(key),
        Value::Array(items) => {
            key == "length"
                || key
                    .parse::<usize>()
                    .is_ok_and(|index| index < items.len() && index.to_string() == key)
        }
        _ => false,
    }
}
