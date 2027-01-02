use serde_json::Map;

use super::*;

const MAX_CATALOG_ROWS: usize = 512;
const CATALOG_PROBE_ROWS: i64 = 513;

#[derive(Debug, thiserror::Error)]
enum CatalogError {
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error("Scorer catalog exceeds the read budget")]
    Limit,
}

pub(super) async fn list(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    scorer_id: Option<&str>,
) -> Response {
    match load(pool, scope, scorer_id).await {
        Ok(mut scorers) => native_json(StatusCode::OK, match scorer_id {
            Some(id) => scorers.remove(id).unwrap_or(Value::Null),
            None => Value::Object(scorers),
        }, headers),
        Err(CatalogError::Limit) => native_json(StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "Scorer catalog exceeds the read budget"}), headers),
        Err(error) => {
            tracing::error!(%error, "Could not list scorers");
            internal_error(headers)
        }
    }
}

async fn load(
    pool: &PgPool,
    scope: &StoredScope,
    scorer_id: Option<&str>,
) -> Result<Map<String, Value>, CatalogError> {
    let mut scorers = serde_json::from_str::<Map<String, Value>>(SCORERS)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    super::super::stored_judge_runtime::builtin::register(&mut scorers);
    if let Some(id) = scorer_id {
        scorers.retain(|key, _| key == id);
    }
    let definitions = stored_definitions(pool, scope, scorer_id).await?;
    if scorer_id.is_some() && scorers.is_empty() && definitions.is_empty() {
        return Ok(scorers);
    }
    for (id, name, attached) in agent_attachments(pool, scope, scorer_id).await? {
        if super::super::agents::agent_is_registered(&id) {
            continue;
        }
        for_each_config(Some(&attached), |config| {
            attach(&mut scorers, &definitions, config, Some((&id, &name)), None);
        });
    }
    for (id, graph) in workflow_attachments(pool, scope, scorer_id).await? {
        let Some(graph) = graph.as_array() else { continue };
        scarlett_core::contracts::workflow_dynamic_graph::for_each_single_step_entry(graph, |entry| {
            let step = if entry.get("type").and_then(Value::as_str) == Some("step") {
                entry.get("step").unwrap_or(entry)
            } else {
                entry
            };
            let attached = step.get("scorers").or_else(|| entry.get("scorers"))
                .or_else(|| entry.pointer("/options/scorers"));
            for_each_config(attached, |config| {
                attach(&mut scorers, &definitions, config, None, Some(&id));
            });
        });
    }
    Ok(scorers)
}

async fn stored_definitions(
    pool: &PgPool,
    scope: &StoredScope,
    scorer_id: Option<&str>,
) -> Result<Map<String, Value>, CatalogError> {
    let rows = sqlx::query_as::<_, (String, String, Option<String>, String, String)>(
        r#"SELECT d.id,v.name,v.description,v.instructions,
                  concat(v.model->>'provider','/',v.model->>'name')
           FROM public.scarlett_scorer_definitions d
           JOIN public.scarlett_scorer_definition_versions v
             ON v.id=d."activeVersionId" AND v."scorerDefinitionId"=d.id
           WHERE d."organizationId"=$1 AND d."projectId"=$2 AND ($3::text IS NULL OR d.id=$3)
             AND d.status='published' AND v.type='llm-judge' AND v.instructions<>''
             AND v.model->>'provider'<>'' AND v.model->>'name'<>''
           ORDER BY d.id LIMIT $4"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(scorer_id)
    .bind(CATALOG_PROBE_ROWS)
    .fetch_all(pool)
    .await?;
    if rows.len() > MAX_CATALOG_ROWS {
        return Err(CatalogError::Limit);
    }
    Ok(rows.into_iter().map(|(id, name, description, instructions, model)| {
        let description = description.filter(|text| !text.is_empty())
            .unwrap_or_else(|| format!("Custom LLM judge scorer: {name}"));
        let entry = json!({
            "scorer":{"config":{
                "id":id,"name":name,"description":description,"type":"agent",
                "judge":{"model":model,"instructions":instructions}
            }},
            "agentIds":[],"agentNames":[],"workflowIds":[],
            "isRegistered":false,"source":"stored"
        });
        (id, entry)
    }).collect())
}

async fn agent_attachments(
    pool: &PgPool,
    scope: &StoredScope,
    scorer_id: Option<&str>,
) -> Result<Vec<(String, String, Value)>, CatalogError> {
    let rows = sqlx::query_as(
        r#"SELECT a.id,v.name,v.scorers FROM public.scarlett_agents a
           JOIN LATERAL (
               SELECT v.name,v.scorers FROM public.scarlett_agent_versions v
               WHERE v.org_id=a.org_id AND v.project_id=a.project_id AND v."agentId"=a.id
               ORDER BY (v.id=a."activeVersionId") IS TRUE DESC,v."versionNumber" DESC LIMIT 1
           ) v ON TRUE
           WHERE a.org_id=$1 AND a.project_id=$2 AND a.status='published'
             AND (a."authorId" IS NULL OR a."authorId"=$3)
             AND jsonb_typeof(v.scorers)='object'
             AND ($4::text IS NULL OR jsonb_path_exists(v.scorers, '$.* ? (@.scorer == $id)', jsonb_build_object('id',$4)))
           ORDER BY a."createdAt" DESC,a.id LIMIT $5"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(scope.user_id())
    .bind(scorer_id)
    .bind(CATALOG_PROBE_ROWS)
    .fetch_all(pool)
    .await?;
    if rows.len() > MAX_CATALOG_ROWS { return Err(CatalogError::Limit); }
    Ok(rows)
}

async fn workflow_attachments(
    pool: &PgPool,
    scope: &StoredScope,
    scorer_id: Option<&str>,
) -> Result<Vec<(String, Value)>, CatalogError> {
    let rows = sqlx::query_as(
        r#"SELECT id,graph FROM public.scarlett_workflow_definitions
           WHERE org_id=$1 AND project_id=$2 AND status='active'
             AND (CASE WHEN $3::text IS NULL
                  THEN jsonb_path_exists(graph, 'lax $.**.scorers')
                  ELSE jsonb_path_exists(graph, 'lax $.**.scorer ? (@ == $id)', jsonb_build_object('id',$3), true)
                  END)
           ORDER BY id LIMIT $4"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(scorer_id)
    .bind(CATALOG_PROBE_ROWS)
    .fetch_all(pool)
    .await?;
    if rows.len() > MAX_CATALOG_ROWS { return Err(CatalogError::Limit); }
    Ok(rows)
}

fn for_each_config(value: Option<&Value>, mut visit: impl FnMut(&Value)) {
    match value {
        Some(Value::Object(configs)) => configs.values().for_each(visit),
        Some(Value::Array(configs)) => configs.iter().for_each(visit),
        _ => {}
    }
}

fn attach(
    scorers: &mut Map<String, Value>,
    definitions: &Map<String, Value>,
    config: &Value,
    agent: Option<(&str, &str)>,
    workflow: Option<&str>,
) {
    let Some(scorer_id) = config.get("scorer").and_then(Value::as_str) else {
        return;
    };
    let entry = match scorers.get_mut(scorer_id) {
        Some(entry) => entry,
        None => {
            let Some(definition) = definitions.get(scorer_id) else { return };
            scorers.entry(scorer_id.to_owned()).or_insert_with(|| definition.clone())
        }
    };
    let Some(entry) = entry.as_object_mut() else {
        return;
    };
    if let Some(sampling) = config.get("sampling").filter(|value| !value.is_null()) {
        entry.entry("sampling").or_insert_with(|| sampling.clone());
    }
    if let Some((id, name)) = agent {
        for (field, value) in [("agentIds", id), ("agentNames", name)] {
            if let Some(values) = entry.get_mut(field).and_then(Value::as_array_mut) {
                values.push(json!(value));
            }
        }
    }
    if let Some(id) = workflow
        && let Some(values) = entry.get_mut("workflowIds").and_then(Value::as_array_mut)
    {
        values.push(json!(id));
    }
}
