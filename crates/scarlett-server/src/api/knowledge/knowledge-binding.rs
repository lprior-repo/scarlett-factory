use scarlett_runtime::knowledge::KnowledgeError;
use scarlett_runtime::knowledge_access::{
    CompiledScopes, KnowledgeRunIdentity, override_declarations, without_identity_agent_scopes,
};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

fn error(message: impl Into<String>) -> KnowledgeError {
    KnowledgeError(message.into())
}

#[derive(Debug)]
pub(in crate::units) enum BindingError {
    Denied(KnowledgeError),
    Unavailable(KnowledgeError),
}

impl BindingError {
    pub(in crate::units) fn into_error(self) -> KnowledgeError {
        match self {
            Self::Denied(error) | Self::Unavailable(error) => error,
        }
    }
}

impl std::fmt::Display for BindingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Denied(error) | Self::Unavailable(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for BindingError {}

pub(in crate::units) fn identity(context: &KnowledgeExecutionContext) -> KnowledgeRunIdentity<'_> {
    KnowledgeRunIdentity {
        run_scopes: &context.run_scopes,
        agent_id: context.agent_id.as_deref(),
        resource_id: context.resource_id.as_deref(),
        thread_id: context.thread_id.as_deref(),
        persona_role: None,
        persona_team_id: None,
    }
}

pub(in crate::units) fn evaluator(
    context: &KnowledgeExecutionContext,
) -> Result<CompiledScopes, KnowledgeError> {
    if context.instance_key.is_empty() {
        return Err(error(
            "Knowledge tools are not bound to a Knowledge instance for this agent.",
        ));
    }
    CompiledScopes::compile(&context.scopes)
}

pub(in crate::units) fn principals(
    context: &KnowledgeExecutionContext,
) -> Result<Vec<String>, KnowledgeError> {
    evaluator(context)?.run_principals(&identity(context))
}

async fn instance(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    key: &str,
) -> Result<(), BindingError> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_knowledge_instances WHERE org_id = $1 AND project_id = $2 AND knowledge_key = $3)",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(key)
    .fetch_one(pool)
    .await
    .map_err(|cause| {
        BindingError::Unavailable(error(format!("Knowledge instance lookup failed: {cause}")))
    })?
    .then_some(())
    .ok_or_else(|| {
        BindingError::Denied(error(format!(
            "Knowledge instance \"{key}\" not found for this project."
        )))
    })
}

async fn declarations(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    instance_key: &str,
) -> Result<Value, BindingError> {
    let rows = sqlx::query(
        "SELECT declaration_key, config FROM scarlett_knowledge_scope_declarations WHERE org_id = $1 AND project_id = $2 AND instance_key = $3 ORDER BY declaration_key LIMIT 1000",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(instance_key)
    .fetch_all(pool)
    .await
    .map_err(|cause| {
        BindingError::Unavailable(error(format!(
            "Knowledge declaration lookup failed: {cause}"
        )))
    })?;
    let mut merged = serde_json::Map::new();
    for row in rows {
        let key: String = row.try_get("declaration_key").map_err(|cause| {
            BindingError::Unavailable(error(cause.to_string()))
        })?;
        let config: Value = row
            .try_get("config")
            .map_err(|cause| BindingError::Unavailable(error(cause.to_string())))?;
        merged.insert(key, config);
    }
    Ok(Value::Object(merged))
}

fn configuration(agent: &Value) -> Result<Option<(String, Value)>, KnowledgeError> {
    let Some(knowledge) = agent.get("knowledge") else {
        return Ok(None);
    };
    match knowledge {
        Value::String(key) => Ok(Some((key.clone(), Value::Object(Default::default())))),
        Value::Object(config) => {
            let key = config
                .get("knowledge")
                .and_then(Value::as_str)
                .or_else(|| config.get("key").and_then(Value::as_str))
                .ok_or_else(|| error("Knowledge configuration needs a knowledge key."))?;
            let scopes = config
                .get("scopes")
                .cloned()
                .unwrap_or(Value::Object(Default::default()));
            Ok(Some((key.to_owned(), scopes)))
        }
        _ => Err(error("Knowledge configuration must be a string or an object.")),
    }
}

fn run_scopes(agent: &Value, org_id: &str) -> Vec<String> {
    let scopes = agent
        .get("scopes")
        .and_then(Value::as_array)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(Value::as_str)
                .filter(|scope| {
                    !scope.starts_with("resource:")
                        && !scope.starts_with("thread:")
                        && (!scope.starts_with("org:")
                            || scope.strip_prefix("org:") == Some(org_id))
                })
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    without_identity_agent_scopes(&scopes)
}

pub(in crate::units) async fn bind(
    pool: &PgPool,
    org_id: &str,
    project_id: Uuid,
    agent: &Value,
    mut context: KnowledgeExecutionContext,
) -> Result<KnowledgeExecutionContext, BindingError> {
    if org_id != context.org_id || project_id != context.project_id {
        return Err(BindingError::Denied(error(
            "Knowledge binding tenant does not match the verified run scope.",
        )));
    }
    let Some((key, extra_scopes)) = configuration(agent).map_err(BindingError::Denied)? else {
        return Ok(context);
    };
    let project_id = project_id.to_string();
    instance(pool, org_id, &project_id, &key).await?;
    let stored = declarations(pool, org_id, &project_id, &key).await?;
    let scopes = if extra_scopes.as_object().is_some_and(|object| !object.is_empty()) {
        override_declarations(&stored, &extra_scopes).map_err(BindingError::Denied)?
    } else {
        stored
    };
    context.instance_key = key;
    context.run_scopes = run_scopes(agent, org_id);
    context.scopes = scopes;
    Ok(context)
}
