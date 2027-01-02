use serde_json::Map;

use super::super::factory_scarlett_api_stored_agents::editor_agents;
use super::*;

pub(super) async fn list(
    pool: &PgPool,
    scope: &EvalScope,
    headers: &HeaderMap,
    scorer_id: Option<&str>,
) -> Response {
    let mut scorers = match load(pool, scope).await {
        Ok(scorers) => scorers,
        Err(error) => {
            tracing::error!(%error, "Could not list scorers");
            return internal_error(headers);
        }
    };
    let body = match scorer_id {
        Some(id) => scorers.remove(id).unwrap_or(Value::Null),
        None => Value::Object(scorers),
    };
    native_json(StatusCode::OK, body, headers)
}

async fn load(pool: &PgPool, scope: &EvalScope) -> Result<Map<String, Value>, sqlx::Error> {
    let mut scorers = serde_json::from_str::<Map<String, Value>>(SCORERS)
        .map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
    let mut definitions = scorers.clone();
    let stored = sqlx::query_as::<_, (String, String, Option<String>, String, String)>(
        r#"SELECT d.id,v.name,v.description,v.instructions,
                  concat(v.model->>'provider','/',v.model->>'name')
           FROM public.scarlett_scorer_definitions d
           JOIN public.scarlett_scorer_definition_versions v
             ON v.id=d."activeVersionId" AND v."scorerDefinitionId"=d.id
           WHERE d."organizationId"=$1 AND d."projectId"=$2
             AND d.status='published' AND v.type='llm-judge' AND v.instructions<>''
             AND v.model->>'provider'<>'' AND v.model->>'name'<>''
           ORDER BY d.id"#,
    )
    .bind(&scope.org_id)
    .bind(&scope.project_id)
    .fetch_all(pool)
    .await?;
    for (id, name, description, instructions, model) in stored {
        let description = description
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| format!("Custom LLM judge scorer: {name}"));
        let entry = json!({
            "scorer":{"config":{
                "id":id,"name":name,"description":description,"type":"agent",
                "judge":{"model":model,"instructions":instructions}
            }},
            "agentIds":[],"agentNames":[],"workflowIds":[],
            "isRegistered":false,"source":"stored"
        });
        definitions.insert(id, entry);
    }
    for agent in editor_agents(pool).await? {
        let (Some(id), Some(attached)) = (agent["id"].as_str(), agent["scorers"].as_object())
        else {
            continue;
        };
        let name = agent["name"].as_str().unwrap_or(id);
        for config in attached.values() {
            attach(
                &mut scorers,
                &definitions,
                config,
                Some((id, name)),
                None,
            );
        }
    }
    for workflow in super::super::factory_workflow_live_catalog::list_active_for_scope(
        pool,
        &scope.org_id,
        &scope.project_id,
    )
    .await?
    {
        let (Some(id), Some(graph)) = (
            workflow.get("id").and_then(Value::as_str),
            workflow.get("graph").and_then(Value::as_array),
        ) else {
            continue;
        };
        scarlett_core::contracts::workflow_dynamic_graph::for_each_single_step_entry(
            graph,
            |entry| {
                let step = if entry.get("type").and_then(Value::as_str) == Some("step") {
                    entry.get("step").unwrap_or(entry)
                } else {
                    entry
                };
                let attached = step
                    .get("scorers")
                    .or_else(|| entry.get("scorers"))
                    .or_else(|| entry.pointer("/options/scorers"));
                for_each_config(attached, |config| {
                    attach(&mut scorers, &definitions, config, None, Some(id));
                });
            },
        );
    }
    Ok(scorers)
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
    let Some(definition) = definitions.get(scorer_id) else {
        return;
    };
    let entry = scorers
        .entry(scorer_id.to_owned())
        .or_insert_with(|| definition.clone());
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
