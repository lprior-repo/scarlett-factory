use std::borrow::Cow;

use scarlett_core::contracts::model_selection::{
    CredentialScope, ModelContext, ProjectModelScope, find_model_pack,
    parse_stored_model_selection, resolve_model_selection,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};

use super::personal_models;
use super::projects::{PackSet, column_thinking_level, default_model, is_uuid, pack_set};

#[derive(Clone, Copy)]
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

    pub(super) fn default_model_id(&self) -> Option<&str> {
        self.default_model.as_str()
    }

    pub(super) fn requested_pack(&self, selection: &Value) -> Option<&Value> {
        let id = if selection["kind"] == "default" {
            self.packs.default_id.as_str()
        } else {
            selection["packId"].as_str()
        };
        find_model_pack(self.packs.packs.as_array()?, id)
    }

    pub(super) fn selected_pack(&self, metadata: Option<&Value>) -> Option<&Value> {
        let stored = metadata
            .and_then(|m| m.get("factoryModelSelection"))
            .and_then(parse_stored_model_selection);
        let current = metadata
            .and_then(|m| m.get("currentModelId")?.as_str())
            .filter(|id| !id.is_empty());
        self.packs.packs.as_array().and_then(|packs| {
            resolve_model_selection(packs, self.packs.default_id.as_str(), stored, current)
        })
    }

    pub(super) fn catalog(self, models: Vec<Value>, metadata: Option<&Value>) -> Value {
        let stored = metadata
            .and_then(|value| value.get("factoryModelSelection"))
            .and_then(parse_stored_model_selection);
        let pack = if stored.is_none() && self.default_model_id().is_some() {
            self.packs.packs.as_array().and_then(|packs| {
                resolve_model_selection(
                    packs,
                    self.packs.default_id.as_str(),
                    None,
                    self.default_model_id(),
                )
            })
        } else {
            self.selected_pack(metadata)
        };
        let selection = pack.and_then(|pack| pack.get("id")).map_or_else(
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
pub(super) struct Project {
    model_scope: Option<String>,
    default_thinking_level: Option<String>,
    default_model_id: Option<String>,
    model_packs: Option<Value>,
    default_model_pack_id: Option<String>,
}

impl Project {
    pub(super) fn packs(self) -> (PackSet, String) {
        let level = column_thinking_level(self.default_thinking_level.as_deref());
        let packs = pack_set(
            self.model_packs,
            self.default_model_pack_id,
            self.default_model_id,
            level,
        );
        (packs, level.to_owned())
    }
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
    let mut conn = pool.acquire().await?;
    check_authority_on(&mut conn, principal, address, integrations).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BindingOwnership {
    WorkItem,
    RunApiInteractive,
    ExperimentTrial,
}

pub(super) async fn check_authority_for(
    pool: &PgPool,
    org: &str,
    principal: &str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Result<(), PolicyDenial>, sqlx::Error> {
    check_run_api_authority_for(
        pool,
        org,
        principal,
        address,
        integrations,
        BindingOwnership::WorkItem,
    )
    .await
}

pub(super) async fn check_run_api_authority_for(
    pool: &PgPool,
    org: &str,
    principal: &str,
    address: Address<'_>,
    integrations: &[&str],
    ownership: BindingOwnership,
) -> Result<Result<(), PolicyDenial>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    Ok(
        authority(&mut conn, org, principal, address, integrations, ownership)
            .await?
            .map(|_| ()),
    )
}

pub(super) async fn check_authority_on(
    conn: &mut PgConnection,
    principal: &str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Result<(), PolicyDenial>, sqlx::Error> {
    check_authority_for_on(conn, principal, principal, address, integrations).await
}

pub(super) async fn check_authority_for_on(
    conn: &mut PgConnection,
    org: &str,
    principal: &str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Result<(), PolicyDenial>, sqlx::Error> {
    Ok(authority(
        conn,
        org,
        principal,
        address,
        integrations,
        BindingOwnership::WorkItem,
    )
    .await?
    .map(|_| ()))
}

pub(super) async fn resolve<'a>(
    pool: &PgPool,
    principal: &'a str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Option<Policy<'a>>, sqlx::Error> {
    resolve_for(pool, principal, principal, address, integrations).await
}

pub(super) async fn resolve_for<'a>(
    pool: &PgPool,
    org: &'a str,
    principal: &'a str,
    address: Address<'_>,
    integrations: &[&str],
) -> Result<Option<Policy<'a>>, sqlx::Error> {
    resolve_run_api_for(
        pool,
        org,
        principal,
        address,
        integrations,
        BindingOwnership::WorkItem,
    )
    .await
}

pub(super) async fn resolve_run_api_for<'a>(
    pool: &PgPool,
    org: &'a str,
    principal: &'a str,
    address: Address<'_>,
    integrations: &[&str],
    ownership: BindingOwnership,
) -> Result<Option<Policy<'a>>, sqlx::Error> {
    let resolved = {
        let mut conn = pool.acquire().await?;
        authority(&mut conn, org, principal, address, integrations, ownership).await?
    };
    let Ok(authority) = resolved else {
        return Ok(None);
    };
    let (owner, scope, packs, default_model, personal_thinking) = match authority {
        Authority::Factory(project) => {
            let (packs, _) = project.packs();
            let default = default_model(&packs)
                .and_then(|model| model.get("modelId"))
                .cloned()
                .unwrap_or(Value::Null);
            (org.into(), CredentialScope::Factory, packs, default, None)
        }
        Authority::Personal(owner) => {
            let defaults = personal_models::get(pool, org, owner.as_ref()).await?;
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
    conn: &mut PgConnection,
    org: &str,
    principal: &'a str,
    address: Address<'_>,
    integrations: &[&str],
    ownership: BindingOwnership,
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
    .fetch_optional(&mut *conn)
    .await?;
    let bindings: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT factory_project_id FROM factory_run_bindings \
         WHERE org_id = $1 AND resource_id = $2 AND session_id = $3 AND thread_id = $4 LIMIT 2",
    )
    .bind(org)
    .bind(address.resource)
    .bind(address.session)
    .bind(address.thread)
    .fetch_all(&mut *conn)
    .await?;
    let binding = match bindings.as_slice() {
        [] => None,
        [id] => Some(id.as_str()),
        _ => return Ok(Err(PolicyDenial::AmbiguousBinding)),
    };
    let selected_id = match (source.as_ref(), binding) {
        (Some(source), _) => {
            if source.org_id != org
                || (source.visibility.as_deref() == Some("private") && source.user_id != principal)
            {
                return Ok(Err(PolicyDenial::SessionUnavailable));
            }
            let Some(project_id) = source.factory_project_id.as_deref() else {
                return Ok(Err(PolicyDenial::OwnershipUnavailable));
            };
            binding.unwrap_or(project_id)
        }
        (None, Some(project)) => {
            let role = match ownership {
                BindingOwnership::WorkItem => None,
                BindingOwnership::RunApiInteractive => Some("run_api"),
                BindingOwnership::ExperimentTrial => Some("experiment_trial"),
            };
            let interactive = role.is_some()
                && address.session == address.thread
                && address.resource == project
                && sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM factory_run_bindings \
                     WHERE org_id=$1 AND factory_project_id=$2 AND session_id=$3 \
                     AND thread_id=$3 AND resource_id=$2 AND role=$4 AND status='active')",
                )
                .bind(org)
                .bind(project)
                .bind(address.session)
                .bind(role)
                .fetch_one(&mut *conn)
                .await?;
            if !interactive
                && (address.session != address.thread
                || (address.resource != project && address.resource != address.session)
                || !sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS (
                       SELECT 1 FROM factory_run_bindings b
                       JOIN factory_pending_starts p ON p.binding_id=b.id::text
                         AND p.org_id=b.org_id AND p.factory_project_id=b.factory_project_id
                       JOIN factory_deferred_decisions d ON d.org_id=b.org_id
                         AND d.factory_project_id=b.factory_project_id AND d.work_item_id=b.work_item_id
                         AND p.kickoff_key LIKE 'decision:' || d.id::text || ':%'
                       WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.session_id=$3
                         AND b.thread_id=$3 AND b.resource_id=$4 AND d.decision->>'type'='invokeSkill'
                         AND NOT EXISTS (SELECT 1 FROM source_control_sessions WHERE session_id=$3)
                     )",
                )
                .bind(org)
                .bind(project)
                .bind(address.session)
                .bind(address.resource)
                .fetch_one(&mut *conn)
                .await?
            )
            {
                return Ok(Err(PolicyDenial::OwnershipUnavailable));
            }
            project
        }
        (None, None)
            if address.resource == principal || address.resource.starts_with("channel:") =>
        {
            return Ok(Ok(Authority::Personal(principal.into())));
        }
        (None, None) if address.resource == address.session => address.resource,
        (None, None) => return Ok(Err(PolicyDenial::OwnershipUnavailable)),
    };
    if !is_uuid(selected_id) {
        return Ok(Err(PolicyDenial::OwnershipUnavailable));
    }
    let project: Option<Project> = sqlx::query_as(
        "SELECT model_scope, default_thinking_level, default_model_id, model_packs, default_model_pack_id \
         FROM projects WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(org)
    .bind(selected_id)
    .fetch_optional(conn)
    .await?;
    let Some(project) = project else {
        return Ok(Err(if source.is_some() {
            PolicyDenial::ModelUnavailable
        } else {
            PolicyDenial::OwnershipUnavailable
        }));
    };
    Ok(Ok({
        let context = if binding.is_some() && ownership == BindingOwnership::WorkItem {
            ModelContext::WorkItemRun
        } else {
            ModelContext::InteractiveSession
        };
        let scope = match project.model_scope.as_deref() {
            Some("factory") => ProjectModelScope::Factory,
            Some("user") => ProjectModelScope::User,
            _ => ProjectModelScope::Hybrid,
        }
        .effective(context);
        match scope {
            CredentialScope::Factory => Authority::Factory(project),
            CredentialScope::User => Authority::Personal(source.map_or_else(
                || Cow::Borrowed(principal),
                |source| Cow::Owned(source.user_id),
            )),
        }
    }))
}
