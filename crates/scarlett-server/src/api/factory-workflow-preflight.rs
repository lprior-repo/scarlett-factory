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
            let rows=sqlx::query_as::<_,(String,Value,Value,Value)>(r#"SELECT id,"inputSchema","outputSchema",graph FROM scarlett_workflow_definitions WHERE status='active' AND id=ANY($1)"#).bind(refs.into_iter().collect::<Vec<_>>()).fetch_all(pool).await.map_err(load_error)?;
            for (id, input, output, graph) in rows {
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
        .map_err(load_error)?;
    if let Some(mut cycle) = circular_workflow_ids(&graphs) {
        cycle.sort_unstable();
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

async fn reachable_workflow_graphs(
    pool: &PgPool,
    config: &Value,
    registered: &Value,
    mut graphs: HashMap<String, Vec<String>>,
) -> Result<HashMap<String, Vec<String>>, sqlx::Error> {
    let definitions = config
        .get("dependencies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .chain(std::iter::once(config));
    for definition in definitions {
        let (Some(id), Some(graph)) = (
            definition.get("id").and_then(Value::as_str),
            definition.get("graph").and_then(Value::as_array),
        ) else {
            continue;
        };
        graphs.insert(id.to_owned(), nested_workflow_ids(graph));
    }

    let mut pending = graphs.values().flatten().cloned().collect::<Vec<_>>();
    let mut visited = graphs.keys().cloned().collect::<HashSet<_>>();
    while !pending.is_empty() {
        pending.retain(|id| registered.get(id.as_str()).is_none() && visited.insert(id.clone()));
        if pending.is_empty() {
            break;
        }
        let rows = sqlx::query_as::<_, (String, Value)>(
            r#"SELECT id,graph FROM scarlett_workflow_definitions WHERE status='active' AND id=ANY($1)"#,
        )
        .bind(std::mem::take(&mut pending))
        .fetch_all(pool)
        .await?;
        for (id, graph) in rows {
            let references = graph
                .as_array()
                .map(|graph| nested_workflow_ids(graph))
                .unwrap_or_default();
            pending.extend(references.iter().cloned());
            graphs.insert(id, references);
        }
    }
    Ok(graphs)
}

fn circular_workflow_ids(graphs: &HashMap<String, Vec<String>>) -> Option<Vec<String>> {
    let mut indegrees = graphs
        .keys()
        .map(|id| (id.as_str(), 0usize))
        .collect::<HashMap<_, _>>();
    let mut children = HashMap::<&str, Vec<&str>>::with_capacity(graphs.len());
    for (id, references) in graphs {
        for reference in references {
            if let Some(indegree) = indegrees.get_mut(reference.as_str()) {
                *indegree += 1;
                children
                    .entry(id.as_str())
                    .or_default()
                    .push(reference.as_str());
            }
        }
    }

    let mut ready = indegrees
        .iter()
        .filter_map(|(id, &indegree)| (indegree == 0).then_some(*id))
        .collect::<Vec<_>>();
    let mut visited = 0usize;
    while let Some(id) = ready.pop() {
        visited += 1;
        if let Some(dependencies) = children.get(id) {
            for dependency in dependencies {
                if let Some(indegree) = indegrees.get_mut(dependency) {
                    *indegree -= 1;
                    if *indegree == 0 {
                        ready.push(dependency);
                    }
                }
            }
        }
    }
    (visited < indegrees.len()).then(|| {
        indegrees
            .into_iter()
            .filter(|&(_, indegree)| indegree > 0)
            .map(|(id, _)| id.to_owned())
            .collect()
    })
}
