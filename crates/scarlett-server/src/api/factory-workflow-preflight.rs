use serde_json::Value;
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

pub(super) enum PreflightError {
    /// Client-fixable definition problems (structure, references, cycles).
    Invalid(String),
    /// Internal failures loading referenced workflows or agents.
    Storage(String),
}

pub(super) async fn validate(pool: &PgPool, config: &Value) -> Result<Vec<usize>, PreflightError> {
    validate_opted_scarlett_workflows(config)?;
    let mut plan = scarlett_core::workflows::prepare(
        config,
        super::factory_scarlett_api_agents::registry(),
        super::factory_scarlett_api_agents::listing("list-available-classifiers"),
    )
    .map_err(PreflightError::Invalid)?;
    let mut refs = std::mem::take(&mut plan.workflows);
    let agents = std::mem::take(&mut plan.agents);
    let mut stored_graphs = HashMap::new();
    let load_error = |error: sqlx::Error| {
        tracing::error!(%error,"workflow references unavailable");
        PreflightError::Storage("Unable to load workflow references".to_owned())
    };
    let registered = if refs.is_empty() {
        Value::Object(Default::default())
    } else {
        let registered = super::factory_scarlett_api_workflows::workflow_map();
        refs.retain(|id| {
            if let Some(workflow) = registered.get(*id) {
                plan.resolve_workflow(
                    (*id).to_owned(),
                    workflow["inputSchema"].clone(),
                    workflow["outputSchema"].clone(),
                );
                false
            } else {
                true
            }
        });
        if !refs.is_empty() {
            let rows=sqlx::query_as::<_,(String,Value,Value,Value,Value)>(r#"SELECT id,"inputSchema","outputSchema",graph,COALESCE(metadata,'{}'::jsonb) FROM scarlett_workflow_definitions WHERE status='active' AND id=ANY($1)"#).bind(refs.clone().into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
            let found = rows
                .iter()
                .map(|(id, _, _, _, _)| id.as_str())
                .collect::<HashSet<_>>();
            if let Some(missing) = refs.iter().find(|id| !found.contains(**id)) {
                return Err(PreflightError::Invalid(format!(
                    "Referenced workflow \"{missing}\" is unavailable."
                )));
            }
            for (id, input, output, graph, metadata) in rows {
                validate_child_metadata(&metadata)?;
                plan.resolve_workflow(id.clone(), input, output);
                if let Some(graph) = graph.as_array() {
                    stored_graphs.insert(id, nested_workflow_ids(graph));
                }
            }
        }
        registered
    };
    if !agents.is_empty() {
        let owned=sqlx::query_scalar::<_,String>(r#"SELECT id FROM scarlett_agents WHERE status='published' AND "authorId"=$1 AND id=ANY($2)"#).bind(super::factory_request_auth::LOCAL_USER_ID).bind(agents.into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
        plan.resolve_agents(owned);
    }
    let order = plan.finish().map_err(PreflightError::Invalid)?;
    let graphs = reachable_workflow_graphs(pool, config, &registered, stored_graphs)
        .await
        .map_err(|error| match error {
            PreflightError::Invalid(message) => PreflightError::Invalid(message),
            PreflightError::Storage(message) => {
                tracing::error!(message, "workflow references unavailable");
                PreflightError::Storage("Unable to load workflow references".to_owned())
            }
        })?;
    if let Some(cycle) = scarlett_core::workflows::dependencies::circular_workflow_ids(&graphs) {
        return Err(PreflightError::Invalid(format!(
            "Dynamic workflow bundle has a circular nested-workflow dependency among: {}.",
            cycle.join(", ")
        )));
    }
    Ok(order)
}

fn nested_workflow_ids(graph: &[Value]) -> Vec<String> {
    scarlett_core::contracts::workflow_dynamic_graph::collect_nested_workflow_ids(graph)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn validate_opted_scarlett_workflows(config: &Value) -> Result<(), PreflightError> {
    let definitions = config
        .get("dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(std::iter::once(config));
    for definition in definitions {
        match scarlett_core::workflows::engine::admit(definition)
            .map_err(PreflightError::Invalid)?
        {
            scarlett_core::workflows::engine::Engine::ScarlettV1 => {
                let graph = definition
                    .get("graph")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        PreflightError::Invalid(
                            "Opted-in workflow graph must be an array.".to_owned(),
                        )
                    })?;
                scarlett_runtime::workflow::native::check(graph)
                    .map_err(PreflightError::Invalid)?;
            }
            scarlett_core::workflows::engine::Engine::Legacy => {}
        }
    }
    Ok(())
}

fn validate_child_metadata(metadata: &Value) -> Result<(), PreflightError> {
    match scarlett_core::workflows::engine::select_engine(Some(metadata))
        .map_err(PreflightError::Invalid)?
    {
        scarlett_core::workflows::engine::Engine::Legacy => Ok(()),
        scarlett_core::workflows::engine::Engine::ScarlettV1 => Err(PreflightError::Invalid(
            "Nested Scarlett workflows are not supported.".to_owned(),
        )),
    }
}

async fn reachable_workflow_graphs(
    pool: &PgPool,
    config: &Value,
    registered: &Value,
    mut graphs: HashMap<String, Vec<String>>,
) -> Result<HashMap<String, Vec<String>>, PreflightError> {
    let mut inline = HashMap::new();
    for definition in config
        .get("dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(std::iter::once(config))
    {
        let (Some(id), Some(graph)) = (
            definition.get("id").and_then(Value::as_str),
            definition.get("graph").and_then(Value::as_array),
        ) else {
            continue;
        };
        inline.insert(id.to_owned(), definition.clone());
        graphs.insert(id.to_owned(), nested_workflow_ids(graph));
    }
    for references in graphs.values() {
        for id in references {
            if let Some(definition) = inline.get(id) {
                validate_child_metadata(definition.get("metadata").unwrap_or(&Value::Null))?;
            }
        }
    }
    let mut pending = graphs.values().flatten().cloned().collect::<Vec<_>>();
    let mut visited = graphs.keys().cloned().collect::<HashSet<_>>();
    if pending.is_empty() {
        return Ok(graphs);
    }
    let mut tx = pool
        .begin()
        .await
        .map_err(|error| PreflightError::Storage(error.to_string()))?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await
        .map_err(|error| PreflightError::Storage(error.to_string()))?;
    while !pending.is_empty() {
        pending.retain(|id| registered.get(id.as_str()).is_none() && visited.insert(id.clone()));
        if pending.is_empty() {
            break;
        }
        let requested = std::mem::take(&mut pending);
        let rows = sqlx::query_as::<_, (String, Value, Value)>(
            r#"SELECT id,graph,COALESCE(metadata,'{}'::jsonb) FROM scarlett_workflow_definitions WHERE status='active' AND id=ANY($1)"#,
        )
        .bind(requested.clone())
        .fetch_all(&mut *tx)
        .await
        .map_err(|error| PreflightError::Storage(error.to_string()))?;
        let found = rows
            .iter()
            .map(|(id, _, _)| id.as_str())
            .collect::<HashSet<_>>();
        if let Some(missing) = requested.iter().find(|id| !found.contains(id.as_str())) {
            return Err(PreflightError::Invalid(format!(
                "Referenced workflow \"{missing}\" is unavailable."
            )));
        }
        for (id, graph, metadata) in rows {
            validate_child_metadata(&metadata)?;
            let references = graph
                .as_array()
                .map(|graph| nested_workflow_ids(graph))
                .unwrap_or_default();
            pending.extend(references.iter().cloned());
            graphs.insert(id, references);
        }
    }
    tx.commit()
        .await
        .map_err(|error| PreflightError::Storage(error.to_string()))?;
    Ok(graphs)
}

#[cfg(test)]
mod tests {
    use super::{PreflightError, validate_child_metadata};
    use serde_json::json;

    #[test]
    fn nested_engine_admission_rejects_malformed_and_unsupported_values() {
        for metadata in [
            json!({"scarlettEngine": null}),
            json!({"scarlettEngine": []}),
            json!({"scarlettEngine": "future-v2"}),
        ] {
            assert!(matches!(
                validate_child_metadata(&metadata),
                Err(PreflightError::Invalid(_))
            ));
        }
        assert!(matches!(
            validate_child_metadata(&json!({"scarlettEngine":"scarlett-v1"})),
            Err(PreflightError::Invalid(message)) if message.contains("Nested Scarlett workflows")
        ));
        assert!(validate_child_metadata(&json!({})).is_ok());
    }
}
