use scarlett_runtime::knowledge::KnowledgeError;

fn error(message: impl Into<String>) -> KnowledgeError {
    KnowledgeError(message.into())
}
use scarlett_runtime::knowledge_access::{merge_declarations, without_identity_agent_scopes};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use sqlx::PgPool;
use uuid::Uuid;

pub(in crate::units) async fn bind(
    pool: &PgPool,
    org_id: &str,
    project_id: Uuid,
    agent: &serde_json::Value,
    mut context: KnowledgeExecutionContext,
) -> Result<KnowledgeExecutionContext, KnowledgeError> {
    let project_id = project_id.to_string();
    let knowledge = agent.get("knowledge").ok_or_else(|| {
        error("Knowledge tools need run scopes: give the agent or the call `scopes`, or run it with Memory.")
    })?;
    let (instance_key, extra_scopes) = match knowledge {
        serde_json::Value::String(key) => (key.clone(), serde_json::Value::Object(Default::default())),
        serde_json::Value::Object(config) => {
            let key = config
                .get("knowledge")
                .and_then(serde_json::Value::as_str)
                .or_else(|| config.get("key").and_then(serde_json::Value::as_str))
                .ok_or_else(|| error("Knowledge configuration needs a knowledge key."))?;
            let scopes = config
                .get("scopes")
                .cloned()
                .unwrap_or(serde_json::Value::Object(Default::default()));
            (key.to_owned(), scopes)
        }
        _ => return Err(error("Knowledge configuration must be a string or an object.")),
    };
    let instance = sqlx::query_scalar::<_, String>(
        "SELECT id FROM scarlett_knowledge_instances WHERE org_id = $1 AND project_id = $2 AND knowledge_key = $3",
    )
    .bind(org_id)
    .bind(&project_id)
    .bind(&instance_key)
    .fetch_optional(pool)
    .await
    .map_err(|e| error(format!("Knowledge instance lookup failed: {e}")))?
    .ok_or_else(|| error(format!("Knowledge instance \"{instance_key}\" not found for this project.")))?;
    let declarations = sqlx::query(
        "SELECT declaration_key, config FROM scarlett_knowledge_scope_declarations WHERE org_id = $1 AND project_id = $2 AND instance_key = $3",
    )
    .bind(org_id)
    .bind(&project_id)
    .bind(&instance)
    .fetch_all(pool)
    .await
    .map_err(|e| error(format!("Knowledge declaration lookup failed: {e}")))?;
    let mut merged = serde_json::Map::new();
    for row in declarations {
        use sqlx::Row;
        let key: String = row.try_get("declaration_key").map_err(|e| error(e.to_string()))?;
        let config: serde_json::Value = row.try_get("config").map_err(|e| error(e.to_string()))?;
        merged.insert(key, config);
    }
    let base = serde_json::Value::Object(merged);
    let merged = if extra_scopes.as_object().is_some_and(|o| !o.is_empty()) {
        merge_declarations(&base, &extra_scopes)?
    } else {
        base
    };
    let agent_scopes = agent
        .get("scopes")
        .and_then(serde_json::Value::as_array)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(serde_json::Value::as_str)
                .filter(|scope| {
                    !scope.starts_with("resource:")
                        && !scope.starts_with("thread:")
                        && (!scope.starts_with("org:")
                            || scope
                                .strip_prefix("org:")
                                .is_some_and(|id| id == org_id))
                })
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let run_scopes = without_identity_agent_scopes(&agent_scopes);
    if run_scopes.is_empty() && merged.as_object().is_some_and(|o| o.is_empty()) {
        return Err(error(
            "Knowledge tools need run scopes: give the agent or the call `scopes`, or run it with Memory.",
        ));
    }
    context.instance_key = instance;
    context.run_scopes = run_scopes;
    context.scopes = merged;
    Ok(context)
}
