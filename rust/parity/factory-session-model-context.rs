//! Authenticated model-policy context for the session branch of `GET /web/config/models`.
//!
//! Storage calls mirror the shipped source-control, project, and run-binding domain methods.
//! Request address fields are inputs only; the authenticated principal supplies the tenant.

use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use thiserror::Error;

use super::factory_projects::{
    PackSet, ProjectModelSettings, is_uuid, model_settings, thinking_level,
};

// Factory de-duplicates configured integration handles; the installed schema
// also has a unique session_id, and both repository and connection ids are PKs.
const SOURCE_SESSION_SQL: &str = "WITH session AS MATERIALIZED ( \
        SELECT org_id, user_id, visibility, factory_project_id, project_repository_id \
        FROM source_control_sessions WHERE session_id = $1 \
    ), repository AS MATERIALIZED ( \
        SELECT connection_id FROM factory_project_repositories \
        WHERE id = (SELECT project_repository_id::uuid FROM session) \
    ) \
    SELECT org_id, user_id, visibility, factory_project_id FROM session \
    WHERE EXISTS (SELECT 1 FROM factory_project_source_control_connections \
        WHERE id = (SELECT connection_id::uuid FROM repository) AND integration_id = ANY($2))";

const RUN_BINDINGS_SQL: &str = "SELECT DISTINCT factory_project_id \
    FROM factory_run_bindings \
    WHERE org_id = $1 AND thread_id = $2 AND resource_id = $3 AND session_id = $4 LIMIT 2";

const PERSONAL_DEFAULTS_SQL: &str = "SELECT model_id, thinking_level, model_packs, default_model_pack_id \
    FROM user_default_models WHERE org_id = $1 AND user_id = $2";

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Address {
    pub resource_id: String,
    pub thread_id: String,
    pub session_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Principal {
    pub org_id: String,
    pub user_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Scope {
    User,
    Factory,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Tenant {
    pub org_id: String,
    pub user_id: String,
    pub credential_scope: Scope,
}

pub(super) struct PolicyContext {
    pub tenant: Tenant,
    pub factory_project_id: Option<String>,
    factory_default_model_id: Option<Value>,
    factory_packs: PackSet,
}

pub(super) struct ModelDefaults {
    pub default_model_id: Option<Value>,
    pub personal_thinking_level: Option<String>,
    pub packs: PackSet,
}

#[derive(Debug, Error)]
pub(super) enum PolicyError {
    #[error("Factory session is not available to the current user.")]
    SessionUnavailable,
    #[error("Factory session ownership is unavailable.")]
    SessionOwnershipUnavailable,
    #[error("Factory model policy is unavailable.")]
    ModelPolicyUnavailable,
    #[error("Factory session has ambiguous run bindings.")]
    AmbiguousRunBinding,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

#[derive(sqlx::FromRow)]
struct SourceSessionRow {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
    factory_project_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct PersonalDefaultsRow {
    model_id: String,
    thinking_level: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
}

/// `sessionId` defaults to `resourceId`, as in the shipped model-pack address schema.
pub(super) fn address(
    resource_id: Option<&str>,
    thread_id: Option<&str>,
    session_id: Option<&str>,
) -> Option<Address> {
    let resource_id = resource_id.filter(|value| !value.is_empty())?;
    let thread_id = thread_id.filter(|value| !value.is_empty())?;
    let session_id = match session_id {
        Some(value) if !value.is_empty() => value,
        Some(_) => return None,
        None => resource_id,
    };
    Some(Address {
        resource_id: resource_id.to_owned(),
        thread_id: thread_id.to_owned(),
        session_id: session_id.to_owned(),
    })
}

/// Resolve session ownership and the exact credential tenant; storage failures remain distinct.
pub(super) async fn resolve(
    pool: &PgPool,
    address: &Address,
    principal: &Principal,
    integrations: &[&str],
) -> Result<PolicyContext, PolicyError> {
    let source = if integrations.is_empty() {
        None
    } else {
        sqlx::query_as::<_, SourceSessionRow>(SOURCE_SESSION_SQL)
            .bind(&address.session_id)
            .bind(integrations)
            .fetch_optional(pool)
            .await?
    };
    let binding = load_binding(pool, address, principal).await?;
    match source {
        Some(source) => resolve_source_session(pool, source, principal, binding.as_deref()).await,
        None => resolve_without_source(pool, address, principal, binding.is_some()).await,
    }
}

async fn load_binding(
    pool: &PgPool,
    address: &Address,
    principal: &Principal,
) -> Result<Option<String>, PolicyError> {
    let mut projects = sqlx::query_scalar::<_, String>(RUN_BINDINGS_SQL)
        .bind(&principal.org_id)
        .bind(&address.thread_id)
        .bind(&address.resource_id)
        .bind(&address.session_id)
        .fetch_all(pool)
        .await?;
    match projects.len() {
        0 | 1 => Ok(projects.pop()),
        _ => Err(PolicyError::AmbiguousRunBinding),
    }
}

async fn resolve_without_source(
    pool: &PgPool,
    address: &Address,
    principal: &Principal,
    run_bound: bool,
) -> Result<PolicyContext, PolicyError> {
    if !run_bound
        && (address.resource_id == principal.user_id || address.resource_id.starts_with("channel:"))
    {
        return Ok(principal_context(principal));
    }
    if run_bound || address.session_id != address.resource_id || !is_uuid(&address.resource_id) {
        return Err(PolicyError::SessionOwnershipUnavailable);
    }
    let project = model_settings(pool, &address.resource_id)
        .await?
        .filter(|project| project.org_id == principal.org_id)
        .ok_or(PolicyError::SessionOwnershipUnavailable)?;
    Ok(project_context(project, principal.user_id.clone(), false))
}

async fn resolve_source_session(
    pool: &PgPool,
    source: SourceSessionRow,
    principal: &Principal,
    binding: Option<&str>,
) -> Result<PolicyContext, PolicyError> {
    if source.org_id != principal.org_id
        || source.visibility.as_deref() == Some("private") && source.user_id != principal.user_id
    {
        return Err(PolicyError::SessionUnavailable);
    }
    let Some(source_project_id) = source
        .factory_project_id
        .as_deref()
        .filter(|id| !id.is_empty())
    else {
        return Err(PolicyError::SessionOwnershipUnavailable);
    };
    let project = model_settings(pool, binding.unwrap_or(source_project_id))
        .await?
        .filter(|project| project.org_id == source.org_id)
        .ok_or(PolicyError::ModelPolicyUnavailable)?;
    Ok(project_context(project, source.user_id, binding.is_some()))
}

fn project_context(
    mut project: ProjectModelSettings,
    user_id: String,
    run_bound: bool,
) -> PolicyContext {
    let credential_scope = match project.model_scope.as_deref() {
        Some("factory") => Scope::Factory,
        Some("user") => Scope::User,
        _ if run_bound => Scope::Factory,
        _ => Scope::User,
    };
    let (factory_default_model_id, factory_packs) = project.take_models();
    PolicyContext {
        tenant: Tenant {
            org_id: project.org_id,
            user_id,
            credential_scope,
        },
        factory_project_id: Some(project.id),
        factory_default_model_id,
        factory_packs,
    }
}

fn principal_context(principal: &Principal) -> PolicyContext {
    PolicyContext {
        tenant: Tenant {
            org_id: principal.org_id.clone(),
            user_id: principal.user_id.clone(),
            credential_scope: Scope::User,
        },
        factory_project_id: None,
        factory_default_model_id: None,
        factory_packs: PackSet::empty(),
    }
}

/// Personal defaults belong to the resolved owner, not necessarily the caller.
pub(super) async fn resolve_model_defaults(
    pool: &PgPool,
    policy: PolicyContext,
) -> Result<ModelDefaults, sqlx::Error> {
    if policy.tenant.credential_scope == Scope::Factory {
        return Ok(ModelDefaults {
            default_model_id: policy.factory_default_model_id,
            personal_thinking_level: None,
            packs: policy.factory_packs,
        });
    }
    let defaults = sqlx::query_as::<_, PersonalDefaultsRow>(PERSONAL_DEFAULTS_SQL)
        .bind(&policy.tenant.org_id)
        .bind(&policy.tenant.user_id)
        .fetch_optional(pool)
        .await?;
    Ok(match defaults {
        Some(record) => {
            let level = thinking_level(record.thinking_level);
            let packs = PackSet::for_person(
                record.model_packs,
                record.default_model_pack_id,
                &record.model_id,
                &level,
            );
            ModelDefaults {
                default_model_id: Some(Value::String(record.model_id)),
                personal_thinking_level: Some(level),
                packs,
            }
        }
        None => ModelDefaults {
            default_model_id: None,
            personal_thinking_level: None,
            packs: PackSet::empty(),
        },
    })
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Input {
        resource_id: Option<String>,
        thread_id: Option<String>,
        session_id: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Identity {
        org_id: String,
        user_id: String,
    }

    #[derive(Deserialize)]
    struct Receipt {
        name: String,
        principal: Identity,
        integrations: Vec<String>,
        input: Input,
        expected: Value,
    }

    #[tokio::test]
    #[ignore = "requires run-factory-session-model-context-oracle.sh"]
    async fn replay_installed_postgres_policy() {
        let port = std::env::var("SCARLETT_PARITY_PG_PORT")
            .expect("SCARLETT_PARITY_PG_PORT names the runner's private PostgreSQL port");
        let url = format!("postgres://factory:factory@127.0.0.1:{port}/scarlett_session_policy");
        assert_eq!(
            std::env::var("SCARLETT_SESSION_POLICY_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        assert_eq!(
            std::env::var("SCARLETT_SESSION_POLICY_TEST_URL").as_deref(),
            Ok(url.as_str())
        );
        let receipts = std::fs::read_to_string(
            std::env::var("SCARLETT_SESSION_POLICY_RECEIPTS").expect("original receipts path"),
        )
        .expect("original receipts");
        assert!(!receipts.is_empty(), "oracle produced no receipts");
        let pool = PgPool::connect(&url).await.expect("disposable PostgreSQL");
        for line in receipts.lines() {
            let Receipt {
                name,
                principal,
                integrations,
                input,
                expected,
            } = serde_json::from_str(line).expect("original receipt");
            let principal = Principal {
                org_id: principal.org_id,
                user_id: principal.user_id,
            };
            let integrations: Vec<_> = integrations.iter().map(String::as_str).collect();
            let actual = match address(
                input.resource_id.as_deref(),
                input.thread_id.as_deref(),
                input.session_id.as_deref(),
            ) {
                None => json!({ "error": "invalid_session_context" }),
                Some(address) => match resolve(&pool, &address, &principal, &integrations).await {
                    Err(PolicyError::Storage(error)) => {
                        panic!("{name}: policy storage query failed: {error}")
                    }
                    Err(error) => json!({ "error": error.to_string() }),
                    Ok(policy) => {
                        let mut actual = json!({
                            "tenant": policy.tenant,
                            "factoryProjectId": policy.factory_project_id,
                            "factoryDefaultModelId": policy.factory_default_model_id,
                        });
                        let defaults = resolve_model_defaults(&pool, policy)
                            .await
                            .expect("routed model defaults");
                        actual["defaultModelId"] = json!(defaults.default_model_id);
                        actual["personalThinkingLevel"] = json!(defaults.personal_thinking_level);
                        actual["modelPacks"] = defaults.packs.packs;
                        actual["defaultModelPackId"] = defaults.packs.default_id;
                        actual
                    }
                },
            };
            assert_eq!(actual, expected, "{name}");
        }
    }
}
