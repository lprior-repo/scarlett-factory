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
    let stored = sqlx::query_as::<_, (String, String, Option<String>, String, String)>(
        r#"SELECT d.id,v.name,v.description,v.instructions,
                  concat(v.model->>'provider','/',v.model->>'name')
           FROM public.scarlett_scorer_definitions d
           JOIN public.scarlett_scorer_definition_versions v
             ON v.id=d."activeVersionId" AND v."scorerDefinitionId"=d.id
           WHERE d."organizationId"=$1 AND (d."projectId" IS NULL OR d."projectId"=$2)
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
            "isRegistered":true,"source":"stored"
        });
        scorers.insert(id, entry);
    }
    for agent in editor_agents(pool).await? {
        let (Some(id), Some(attached)) = (agent["id"].as_str(), agent["scorers"].as_object())
        else {
            continue;
        };
        let name = agent["name"].as_str().unwrap_or(id);
        for (scorer_id, config) in attached {
            let Some(entry) = scorers.get_mut(scorer_id).and_then(Value::as_object_mut) else {
                continue;
            };
            if let Some(sampling) = config.get("sampling").filter(|value| !value.is_null()) {
                entry.entry("sampling").or_insert_with(|| sampling.clone());
            }
            for (field, value) in [("agentIds", id), ("agentNames", name)] {
                if let Some(values) = entry.get_mut(field).and_then(Value::as_array_mut) {
                    values.push(json!(value));
                }
            }
        }
    }
    Ok(scorers)
}
