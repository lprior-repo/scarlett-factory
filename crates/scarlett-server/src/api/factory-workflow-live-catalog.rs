use serde_json::{Map, Value, json};
use sqlx::{PgPool, Row};

use super::factory_scarlett_api_workflows::run_detail;

pub(super) async fn resolve_read(
    pool: &PgPool,
    mut registered: Value,
    segments: &[&str],
) -> Result<Value, sqlx::Error> {
    match segments {
        [] | ["run-counts"] => workflows_for_get(pool, registered).await,
        [raw_id] | [raw_id, "runs"] | [raw_id, "runs", _] => {
            let id = run_detail::decode_segment(raw_id);
            if registered.get(id.as_ref()).is_none()
                && let Some(workflow) = workflow_for_get(pool, &registered, &id).await?
            {
                registered[id.as_ref()] = workflow;
            }
            Ok(registered)
        }
        _ => Ok(registered),
    }
}

const SELECT_ACTIVE: &str = "SELECT to_jsonb(w) AS record FROM scarlett_workflow_definitions w WHERE w.status='active' ORDER BY w.id ASC";
const SELECT_ACTIVE_BY_ID: &str = "SELECT to_jsonb(w) AS record FROM scarlett_workflow_definitions w WHERE w.id=$1 AND w.status='active'";
const SELECT_ACTIVE_FOR_SCOPE: &str = "SELECT to_jsonb(w) AS record FROM scarlett_workflow_definitions w WHERE w.status='active' AND w.\"organizationId\"=$1 AND w.\"projectId\"=$2 ORDER BY w.id ASC";

// Idempotent ownership migration for `scarlett_workflow_definitions`, which
// shipped without org/project columns. The fresh-schema snapshot still lacks
// them; running this before a scoped read keeps unmigrated databases
// fail-closed (the scoped query errors rather than leaking rows) instead of
// falling back to a global scan. Existing rows keep NULL ownership and are
// therefore invisible to every scoped read until re-saved with ownership.
async fn ensure_ownership_columns(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"ALTER TABLE public.scarlett_workflow_definitions
           ADD COLUMN IF NOT EXISTS "organizationId" text,
           ADD COLUMN IF NOT EXISTS "projectId" text"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub(super) async fn list_active_for_scope(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<Vec<Value>, sqlx::Error> {
    ensure_ownership_columns(pool).await?;
    sqlx::query(SELECT_ACTIVE_FOR_SCOPE)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(record)
        .collect()
}


pub(super) async fn list_active(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query(SELECT_ACTIVE)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(record)
        .collect()
}

pub(super) async fn get_active(
    pool: &PgPool,
    workflow_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query(SELECT_ACTIVE_BY_ID)
        .bind(workflow_id)
        .fetch_optional(pool)
        .await?
        .map(record)
        .transpose()
}

pub(super) async fn workflows_for_get(
    pool: &PgPool,
    mut registered: Value,
) -> Result<Value, sqlx::Error> {
    let Some(workflows) = registered.as_object_mut() else {
        return Err(sqlx::Error::Protocol(
            "registered workflow catalog must be a JSON object".to_owned(),
        ));
    };
    for definition in list_active(pool).await? {
        let Some(id) = definition.get("id").and_then(Value::as_str) else {
            return Err(sqlx::Error::Protocol(
                "active workflow definition has no string id".to_owned(),
            ));
        };
        if !workflows.contains_key(id) {
            workflows.insert(id.to_owned(), workflow_response(&definition)?);
        }
    }
    Ok(registered)
}

pub(super) async fn workflow_for_get(
    pool: &PgPool,
    registered: &Value,
    workflow_id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(workflow) = registered.get(workflow_id) {
        return Ok(Some(workflow.clone()));
    }
    get_active(pool, workflow_id)
        .await?
        .map(|definition| workflow_response(&definition))
        .transpose()
}

fn workflow_response(definition: &Value) -> Result<Value, sqlx::Error> {
    let Some(id) = definition.get("id").and_then(Value::as_str) else {
        return Err(sqlx::Error::Protocol(
            "active workflow definition has no string id".to_owned(),
        ));
    };
    let Some(graph) = definition.get("graph").and_then(Value::as_array) else {
        return Err(sqlx::Error::Protocol(
            "active workflow definition has no graph array".to_owned(),
        ));
    };
    let Some(input_schema) = definition
        .get("inputSchema")
        .filter(|value| value.is_object())
    else {
        return Err(sqlx::Error::Protocol(
            "active workflow definition has no input schema object".to_owned(),
        ));
    };
    let Some(output_schema) = definition
        .get("outputSchema")
        .filter(|value| value.is_object())
    else {
        return Err(sqlx::Error::Protocol(
            "active workflow definition has no output schema object".to_owned(),
        ));
    };
    let mut response = Map::new();
    response.insert("name".to_owned(), json!(id));
    response.insert("origin".to_owned(), json!("dynamic"));
    response.insert("stepGraph".to_owned(), Value::Array(graph.clone()));
    response.insert("steps".to_owned(), workflow_steps(graph, false));
    response.insert("allSteps".to_owned(), workflow_steps(graph, true));
    response.insert("options".to_owned(), json!({}));
    for field in ["description", "metadata"] {
        if let Some(value) = definition.get(field).filter(|value| !value.is_null()) {
            response.insert(field.to_owned(), value.clone());
        }
    }
    response.insert("inputSchema".to_owned(), json!(input_schema.to_string()));
    response.insert("outputSchema".to_owned(), json!(output_schema.to_string()));
    for field in ["stateSchema", "requestContextSchema"] {
        if let Some(value) = definition.get(field).filter(|value| value.is_object()) {
            response.insert(field.to_owned(), json!(value.to_string()));
        }
    }
    Ok(Value::Object(response))
}

fn workflow_steps(graph: &[Value], include_workflows: bool) -> Value {
    let mut steps = Map::new();
    scarlett_core::contracts::workflow_dynamic_graph::for_each_single_step_entry(graph, |entry| {
        let step = if entry.get("type").and_then(Value::as_str) == Some("step") {
            entry.get("step").unwrap_or(entry)
        } else {
            entry
        };
        let Some(id) = step.get("id").and_then(Value::as_str) else {
            return;
        };
        let mut detail = Map::new();
        detail.insert("id".to_owned(), json!(id));
        for field in [
            "description",
            "inputSchema",
            "outputSchema",
            "stateSchema",
            "resumeSchema",
            "suspendSchema",
            "component",
            "metadata",
        ] {
            if let Some(value) = step.get(field) {
                let value = if field.ends_with("Schema") && value.is_object() {
                    json!(value.to_string())
                } else {
                    value.clone()
                };
                detail.insert(field.to_owned(), value);
            }
        }
        if include_workflows {
            detail.insert(
                "isWorkflow".to_owned(),
                Value::Bool(entry.get("type").and_then(Value::as_str) == Some("workflow")),
            );
        } else if entry.get("type").and_then(Value::as_str) == Some("workflow") {
            detail.insert("isWorkflow".to_owned(), Value::Bool(true));
        }
        steps.insert(id.to_owned(), Value::Object(detail));
    });
    Value::Object(steps)
}

pub(super) async fn builder_listing(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let mut workflows: Vec<_> = super::factory_scarlett_api_workflows::PROCESSORS
        .iter()
        .map(|(id, _)| json!({"id":id}))
        .collect();
    let rows = sqlx::query(r#"SELECT id, description, "inputSchema", "outputSchema" FROM scarlett_workflow_definitions WHERE status='active' ORDER BY id"#).fetch_all(pool).await?;
    for row in rows {
        let id: String = row.try_get("id")?;
        if super::factory_scarlett_api_workflows::is_processor_workflow(&id) {
            continue;
        }
        let mut item = Map::new();
        item.insert("id".into(), Value::String(id));
        if let Some(description) = row.try_get::<Option<String>, _>("description")? {
            item.insert("description".into(), Value::String(description));
        }
        for field in ["inputSchema", "outputSchema"] {
            item.insert(field.into(), row.try_get(field)?);
        }
        workflows.push(Value::Object(item));
    }
    Ok(json!({"workflows":workflows}))
}

fn record(row: sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    row.try_get::<Value, _>("record")
}
