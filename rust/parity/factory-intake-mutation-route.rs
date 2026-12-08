use axum::body::{HttpBody, to_bytes};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::{ProjectReads, factory_audit_write, factory_intake_bindings, factory_intake_config};

const BODY_LIMIT: usize = 65_536;

pub(super) async fn handle(storage: &ProjectReads, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let invalid_json = || {
        super::native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid JSON body"}),
            &parts.headers,
        )
    };
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return super::native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &parts.headers,
        );
    }
    let body = if parts.method == "DELETE" {
        None
    } else {
        match to_bytes(body, BODY_LIMIT).await {
            Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
                Ok(value) => Some(value),
                Err(_) => return invalid_json(),
            },
            Err(_) => return invalid_json(),
        }
    };
    let response = if parts.uri.path() == "/web/intake/config" {
        update_config(&storage.pool, storage.integrations, body, &parts.headers).await
    } else if parts.method == "PUT" {
        put_binding(&storage.pool, storage.integrations, body, &parts.headers).await
    } else {
        delete_binding(
            &storage.pool,
            storage.integrations,
            &parts.uri,
            &parts.headers,
        )
        .await
    };
    match response {
        Ok(response) => response,
        Err(error) => {
            eprintln!("Native intake mutation failed: {error}");
            super::native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                &parts.headers,
            )
        }
    }
}

async fn update_config(
    pool: &PgPool,
    integrations: &[&str],
    body: Option<Value>,
    headers: &axum::http::HeaderMap,
) -> Result<Response, String> {
    let Some(config) = body.and_then(parse_config) else {
        return Ok(super::native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_config"}),
            headers,
        ));
    };
    if !factory_intake_bindings::schema_ready(pool)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(super::native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal server error"}),
            headers,
        ));
    }
    let mut registered = Map::new();
    for (id, selection) in config {
        if integrations.contains(&id.as_str()) {
            registered.insert(id, selection);
        } else if selection.get("enabled") == Some(&Value::Bool(true))
            || selection
                .get("sourceIds")
                .is_some_and(|ids| ids.as_array().is_some_and(|values| !values.is_empty()))
        {
            return Ok(super::native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_config"}),
                headers,
            ));
        }
    }
    let patch = Value::Object(registered.clone());
    factory_intake_config::merge_config(pool, "local", &patch)
        .await
        .map_err(|error| error.to_string())?;
    let metadata: Map<String, Value> = registered
        .iter()
        .map(|(id, selection)| {
            let sources = selection
                .get("sourceIds")
                .and_then(Value::as_array)
                .map_or(Value::Null, |ids| json!(ids.len()));
            (
                id.clone(),
                json!({"enabled":selection.get("enabled"),"sources":sources}),
            )
        })
        .collect();
    audit(
        pool,
        "factory.intake.config_updated",
        "intake_config",
        "local",
        None,
        Value::Object(metadata),
        headers,
    )
    .await?;
    let config = factory_intake_config::get_config(pool, "local", integrations, true)
        .await
        .map_err(|error| error.to_string())?;
    let config = match config {
        Some(config) => super::factory_js_text::json_stringify(&config),
        None => "null".to_owned(),
    };
    Ok(super::native_raw_json(
        StatusCode::OK,
        format!("{{\"config\":{config}}}"),
        headers,
    ))
}

fn parse_config(value: Value) -> Option<Map<String, Value>> {
    let entries = value.as_object()?;
    if entries.len() > 50 {
        return None;
    }
    entries
        .iter()
        .try_fold(Map::new(), |mut result, (id, selection)| {
            if id.is_empty() || id.len() > 128 {
                return None;
            }
            let object = selection.as_object()?;
            let enabled = object.get("enabled")?.as_bool()?;
            let source_ids = object.get("sourceIds").filter(|value| !value.is_null());
            if let Some(ids) = source_ids {
                let list = ids.as_array()?;
                if list.len() > 200
                    || list.iter().any(|id| {
                        id.as_str()
                            .is_none_or(|id| id.is_empty() || id.len() > 1024)
                    })
                {
                    return None;
                }
                let unique: std::collections::HashSet<_> =
                    list.iter().filter_map(Value::as_str).collect();
                if unique.len() != list.len() {
                    return None;
                }
            }
            let mut normalized = Map::new();
            normalized.insert("enabled".into(), json!(enabled));
            normalized.insert(
                "sourceIds".into(),
                source_ids.cloned().map_or(Value::Null, |ids| ids),
            );
            if id == "linear"
                && let Some(mapping) = object.get("repositoryByLinearProject")
            {
                normalized.insert(
                    "repositoryByLinearProject".into(),
                    parse_linear_mapping(mapping)?,
                );
            }
            result.insert(id.clone(), Value::Object(normalized));
            Some(result)
        })
}
fn parse_linear_mapping(value: &Value) -> Option<Value> {
    let entries = value.as_object()?;
    if entries.len() > 200 {
        return None;
    }
    entries
        .iter()
        .try_fold(Map::new(), |mut mapping, (project, slug)| {
            let slug = slug.as_str()?;
            if project.is_empty()
                || project.len() > 1024
                || slug.trim().is_empty()
                || slug.len() > 512
            {
                return None;
            }
            mapping.insert(project.clone(), json!(slug));
            Some(mapping)
        })
        .map(Value::Object)
}

async fn put_binding(
    pool: &PgPool,
    integrations: &[&str],
    body: Option<Value>,
    headers: &axum::http::HeaderMap,
) -> Result<Response, String> {
    let Some(value) = body.and_then(|value| value.as_object().cloned()) else {
        return Ok(invalid_binding(headers));
    };
    let Some(integration) = value.get("integrationId").and_then(Value::as_str) else {
        return Ok(invalid_binding(headers));
    };
    let Some(source) = value.get("sourceId").and_then(Value::as_str) else {
        return Ok(invalid_binding(headers));
    };
    let Some(project) = value.get("factoryProjectId") else {
        return Ok(invalid_binding(headers));
    };
    if !integrations.contains(&integration)
        || integration.is_empty()
        || integration.len() > 256
        || source.is_empty()
        || source.len() > 1024
    {
        return Ok(invalid_binding(headers));
    }
    // Scarlett configures only GitHub/GitLab (`src/mastra/index.ts:49-86`); their intake
    // objects omit the flag (`integrations/github/integration.js:107-120`,
    // `integrations/gitlab/integration.js:34-42`). Jira opts in at :132-140 but is absent.
    if let Some(labels) = value.get("labels").filter(|labels| !labels.is_null()) {
        if !valid_labels(labels) {
            return Ok(invalid_binding(headers));
        }
        return Ok(super::native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_binding","message":format!("{integration} bindings do not support label filters.")}),
            headers,
        ));
    }
    if !factory_intake_bindings::schema_ready(pool)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(super::native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal server error"}),
            headers,
        ));
    }
    let previous_project = if project.is_null() {
        clear_source(pool, "local", integration, source).await?
    } else {
        let Some(project_id) = project.as_str() else {
            return Ok(invalid_binding(headers));
        };
        if project_id.is_empty() || project_id.len() > 256 {
            return Ok(invalid_binding(headers));
        }
        if !factory_intake_bindings::set_binding(
            pool,
            "local",
            "local",
            integration,
            source,
            project_id,
        )
        .await
        .map_err(|error| error.to_string())?
        {
            return Ok(super::native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"factory_project_not_found"}),
                headers,
            ));
        }
        Some(project_id.to_owned())
    };
    audit(
        pool,
        "factory.intake.binding_updated",
        "intake_source",
        &format!("{integration}:{source}"),
        previous_project.as_deref(),
        json!({"factoryProjectId":project,"labels":null}),
        headers,
    )
    .await?;
    bindings_response(pool, headers).await
}

async fn delete_binding(
    pool: &PgPool,
    integrations: &[&str],
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
) -> Result<Response, String> {
    let fields: std::collections::HashMap<_, _> = uri
        .query()
        .map(|query| form_urlencoded::parse(query.as_bytes()))
        .into_iter()
        .flatten()
        .collect();
    let (Some(integration), Some(source), Some(project)) = (
        fields.get("integrationId"),
        fields.get("sourceId"),
        fields.get("factoryProjectId"),
    ) else {
        return Ok(invalid_binding(headers));
    };
    if !integrations.contains(&integration.as_ref())
        || integration.is_empty()
        || integration.len() > 256
        || source.is_empty()
        || source.len() > 1024
        || project.is_empty()
        || project.len() > 256
    {
        return Ok(invalid_binding(headers));
    }
    if !factory_intake_bindings::schema_ready(pool)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(super::native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal server error"}),
            headers,
        ));
    }
    if !factory_intake_bindings::clear_binding(pool, "local", integration, source, project)
        .await
        .map_err(|error| error.to_string())?
    {
        return Ok(super::native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"binding_not_found"}),
            headers,
        ));
    }
    audit(
        pool,
        "factory.intake.binding_updated",
        "intake_source",
        &format!("{integration}:{source}"),
        Some(project),
        json!({"factoryProjectId":null,"labels":null}),
        headers,
    )
    .await?;
    bindings_response(pool, headers).await
}

async fn clear_source(
    pool: &PgPool,
    org: &str,
    integration: &str,
    source: &str,
) -> Result<Option<String>, String> {
    let mut transaction = pool.begin().await.map_err(|error| error.to_string())?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *transaction)
        .await
        .map_err(|error| error.to_string())?;
    let old: Option<String> = sqlx::query_scalar("SELECT factory_project_id FROM intake_source_subscriptions WHERE org_id=$1 AND integration_id=$2 AND source_id=$3 ORDER BY created_at ASC, factory_project_id ASC LIMIT 1")
        .bind(org).bind(integration).bind(source).fetch_optional(&mut *transaction).await.map_err(|error| error.to_string())?;
    sqlx::query("DELETE FROM intake_source_subscriptions WHERE org_id=$1 AND integration_id=$2 AND source_id=$3")
        .bind(org).bind(integration).bind(source).execute(&mut *transaction).await.map_err(|error| error.to_string())?;
    transaction
        .commit()
        .await
        .map_err(|error| error.to_string())?;
    Ok(old)
}

async fn bindings_response(
    pool: &PgPool,
    headers: &axum::http::HeaderMap,
) -> Result<Response, String> {
    let body = match factory_intake_bindings::get(pool, "local")
        .await
        .map_err(|error| error.to_string())?
    {
        Some(body) => serde_json::from_str::<Value>(&body).map_err(|error| error.to_string())?,
        None => json!({"bindings":[]}),
    };
    Ok(super::native_json(StatusCode::OK, body, headers))
}

async fn audit(
    pool: &PgPool,
    action: &str,
    target_type: &str,
    target_id: &str,
    project: Option<&str>,
    metadata: Value,
    headers: &axum::http::HeaderMap,
) -> Result<(), String> {
    let project_id = project.map_or("", |value| value);
    factory_audit_write::record(
        pool,
        factory_audit_write::Event {
            org: "local",
            actor: "local",
            project: project_id,
            action,
            targets: json!([{"type":target_type,"id":target_id}]),
            metadata,
        },
        headers,
    )
    .await
    .map_err(|error| error.to_string())
}

fn valid_labels(value: &Value) -> bool {
    let Some(labels) = value.as_array() else {
        return false;
    };
    if labels.is_empty() || labels.len() > 50 {
        return false;
    }
    let normalized = labels.iter().map(Value::as_str).collect::<Option<Vec<_>>>();
    let Some(labels) = normalized else {
        return false;
    };
    labels
        .iter()
        .all(|label| label.len() <= 255 && !label.trim().chars().any(char::is_whitespace))
        && labels.iter().any(|label| !label.trim().is_empty())
}

fn invalid_binding(headers: &axum::http::HeaderMap) -> Response {
    super::native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"invalid_binding"}),
        headers,
    )
}
