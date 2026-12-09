//! Resolve the cold model picker from the local principal and persisted session bindings.

use std::borrow::Cow;

use mastra_contracts::model_selection::{
    CredentialScope, ModelContext, ProjectModelScope, resolve_model_selection,
};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_personal_models;
use super::factory_projects::{PackSet, column_thinking_level, default_model, is_uuid, pack_set};

pub(super) struct Address<'a> {
    pub resource: &'a str,
    pub thread: &'a str,
    pub session: &'a str,
}

pub(super) struct Policy<'a> {
    owner: Cow<'a, str>,
    scope: CredentialScope,
    default_model: Value,
    personal_thinking: Option<String>,
    packs: PackSet,
}

impl Policy<'_> {
    pub(super) fn owner(&self) -> &str {
        &self.owner
    }

    pub(super) const fn scope(&self) -> CredentialScope {
        self.scope
    }

    pub(super) fn catalog(self, models: Vec<Value>) -> Value {
        // No live controller in the native-only cold profile: neither its
        // session model nor a live session's thread metadata can participate.
        let selection = self
            .packs
            .packs
            .as_array()
            .and_then(|packs| {
                resolve_model_selection(packs, self.packs.default_id.as_str(), None, None)
            })
            .and_then(|pack| pack.get("id"))
            .map_or_else(
                || json!({"kind": "model"}),
                |id| json!({"kind": "pack", "packId": id}),
            );
        json!({
            "modelPacks": self.packs.packs,
            "defaultModelPackId": self.packs.default_id,
            "modelSelection": selection,
            "modelScope": match self.scope {
                CredentialScope::Factory => "factory",
                CredentialScope::User => "user",
            },
            "defaultModelId": self.default_model,
            "personalThinkingLevel": self.personal_thinking,
            "models": models,
        })
    }
}

#[derive(sqlx::FromRow)]
struct SourceSession {
    org_id: String,
    user_id: String,
    visibility: Option<String>,
    factory_project_id: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Project {
    model_scope: Option<String>,
    default_thinking_level: Option<String>,
    default_model_id: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
}

enum Authority<'a> {
    Factory(Project),
    Personal(Cow<'a, str>),
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PolicyDenial {
    #[error("Factory session is not available to the current user.")]
    SessionUnavailable,
    #[error("Factory session ownership is unavailable.")]
    OwnershipUnavailable,
    #[error("Factory model policy is unavailable.")]
    ModelUnavailable,
    #[error("Factory session has ambiguous run bindings.")]
    AmbiguousBinding,
}

pub(super) async fn check_authority(
    pool: &PgPool,
    principal: &str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Result<(), PolicyDenial>, sqlx::Error> {
    Ok(authority(pool, principal, address, integrations)
        .await?
        .map(|_| ()))
}

pub(super) async fn resolve<'a>(
    pool: &PgPool,
    principal: &'a str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Option<Policy<'a>>, sqlx::Error> {
    let Ok(authority) = authority(pool, principal, address, integrations).await? else {
        return Ok(None);
    };
    let (owner, scope, packs, default_model, personal_thinking) = match authority {
        Authority::Factory(project) => {
            let packs = pack_set(
                project.model_packs,
                project.default_model_pack_id,
                project.default_model_id,
                column_thinking_level(project.default_thinking_level.as_deref()),
            );
            let default = default_model(&packs)
                .and_then(|model| model.get("modelId"))
                .cloned()
                .unwrap_or(Value::Null);
            (
                principal.into(),
                CredentialScope::Factory,
                packs,
                default,
                None,
            )
        }
        Authority::Personal(owner) => {
            let defaults = factory_personal_models::get(pool, principal, owner.as_ref()).await?;
            (
                owner,
                CredentialScope::User,
                defaults.packs,
                json!(defaults.model_id),
                defaults.thinking,
            )
        }
    };
    Ok(Some(Policy {
        owner,
        scope,
        default_model,
        personal_thinking,
        packs,
    }))
}

async fn authority<'a>(
    pool: &PgPool,
    principal: &'a str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Result<Authority<'a>, PolicyDenial>, sqlx::Error> {
    let source: Option<SourceSession> = sqlx::query_as(
        "SELECT s.org_id, s.user_id, s.visibility, s.factory_project_id \
         FROM source_control_sessions s \
         JOIN factory_project_repositories r ON r.id::text = s.project_repository_id \
         JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id \
         WHERE s.session_id = $1 AND (c.integration_id = 'github' OR c.integration_id = ANY($2))",
    )
    .bind(address.session)
    .bind(integrations)
    .fetch_optional(pool)
    .await?;
    // Historical bindings count for billing policy, even after revocation.
    // Two distinct project IDs are enough to establish ambiguity.
    let bindings: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT factory_project_id FROM factory_run_bindings \
         WHERE org_id = $1 AND resource_id = $2 AND session_id = $3 AND thread_id = $4 LIMIT 2",
    )
    .bind(principal)
    .bind(address.resource)
    .bind(address.session)
    .bind(address.thread)
    .fetch_all(pool)
    .await?;
    let binding = match bindings.as_slice() {
        [] => None,
        [id] => Some(id.as_str()),
        _ => return Ok(Err(PolicyDenial::AmbiguousBinding)),
    };
    let selected_id = match source.as_ref() {
        Some(source) => {
            if source.org_id != principal
                || (source.visibility.as_deref() == Some("private") && source.user_id != principal)
            {
                return Ok(Err(PolicyDenial::SessionUnavailable));
            }
            let Some(project_id) = source.factory_project_id.as_deref() else {
                return Ok(Err(PolicyDenial::OwnershipUnavailable));
            };
            binding.unwrap_or(project_id)
        }
        None if binding.is_some() => return Ok(Err(PolicyDenial::OwnershipUnavailable)),
        None if address.resource == principal || address.resource.starts_with("channel:") => {
            return Ok(Ok(Authority::Personal(principal.into())));
        }
        None if address.resource == address.session => address.resource,
        None => return Ok(Err(PolicyDenial::OwnershipUnavailable)),
    };
    if !is_uuid(selected_id) {
        return Ok(Err(PolicyDenial::OwnershipUnavailable));
    }
    let project: Option<Project> = sqlx::query_as(
        "SELECT model_scope, default_thinking_level, default_model_id, model_packs, default_model_pack_id \
         FROM factory_projects WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(principal)
    .bind(selected_id)
    .fetch_optional(pool)
    .await?;
    let Some(project) = project else {
        return Ok(Err(if source.is_some() {
            PolicyDenial::ModelUnavailable
        } else {
            PolicyDenial::OwnershipUnavailable
        }));
    };
    Ok(Ok({
        let scope = match project.model_scope.as_deref() {
            Some("factory") => ProjectModelScope::Factory,
            Some("user") => ProjectModelScope::User,
            _ => ProjectModelScope::Hybrid,
        }
        .effective(if binding.is_some() {
            ModelContext::WorkItemRun
        } else {
            ModelContext::InteractiveSession
        });
        match scope {
            CredentialScope::Factory => Authority::Factory(project),
            CredentialScope::User => Authority::Personal(source.map_or_else(
                || Cow::Borrowed(principal),
                |source| Cow::Owned(source.user_id),
            )),
        }
    }))
}
