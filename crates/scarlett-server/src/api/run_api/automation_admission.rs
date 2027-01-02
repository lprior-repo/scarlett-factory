use std::collections::BTreeMap;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use scarlett_runtime::api_runs::definitions::{
    self, DefinitionError, Principal, RunIntent, RunIntentArgs, RunTarget, SystemActorKind,
};
use scarlett_runtime::api_runs::git_materializer::{
    self, AdmissionError, MaterializeError, RevisionRequest,
};
use scarlett_runtime::api_runs::{self, Scope as RunScope, versions};

use super::super::configuration::{
    ConfigurationError, ConfigurationId, ConfigurationKind, Environment, EnvironmentStore,
    lock_environment_for_automation_reference_check,
};
use super::model::{Automation, GitTarget, RunTarget as AutomationTarget, Trigger};
use super::{AutomationHttp, parse_id};
use crate::units::contract::{ApiError, ProjectScope};

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CreateRunRequest {
    pub trigger_id: Option<String>,
    pub goal: Option<String>,
    pub goal_file: Option<String>,
    pub title: Option<String>,
    pub inputs: BTreeMap<String, Value>,
}

pub async fn create_run(
    state: &AutomationHttp,
    scope: &ProjectScope,
    automation_id: &str,
    body: &[u8],
) -> Result<Value, ApiError> {
    if let Some(reason) = crate::run_engine::refusal() {
        return Err(ApiError::with_code(
            StatusCode::SERVICE_UNAVAILABLE,
            reason,
            "run_engine_unavailable",
        ));
    }
    let id = parse_id(automation_id)?;
    let request = parse_request(body)?;
    let automation = state
        .automations
        .get(scope, id.as_str())
        .await
        .map_err(ApiError::from)?;
    let trigger_id = select_trigger(&automation, request.trigger_id.as_deref())?;
    let environment_id = automation
        .environment_id
        .clone()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            ApiError::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                "automation environment is required",
                "automation_environment_required",
            )
        })?;
    load_environment(state, scope, &environment_id).await?;
    let target = match &automation.target {
        AutomationTarget::Git(target) => target.clone(),
        _ => {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation target is not Git-backed",
            ));
        }
    };
    let run_scope =
        RunScope::new(scope.org_id(), scope.project_id().to_string()).map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation project scope is invalid",
            )
        })?;
    let version_scope = versions::ProjectScope::new(scope.org_id(), scope.project_id());
    let target_request = revision_request(&target);
    let target_resolved =
        git_materializer::resolve_revision_at(&state.pool, &run_scope, &target_request)
            .await
            .map_err(ApiError::from)?;
    let source = match &automation.workflow_source {
        Some(source) => {
            let request = revision_request(source);
            let resolved = git_materializer::resolve_revision_at(&state.pool, &run_scope, &request)
                .await
                .map_err(ApiError::from)?;
            Some((request, resolved))
        }
        None => None,
    };
    let packaging = source
        .as_ref()
        .map(|(_, resolved)| resolved)
        .unwrap_or(&target_resolved);
    let version = packaging
        .source
        .package(&packaging.commit, &automation.workflow)
        .map_err(ApiError::from)?;
    let goal = match (request.goal, request.goal_file) {
        (Some(_), Some(_)) => return Err(ApiError::bad_request("choose either goal or goal_file".to_owned())),
        (Some(goal), None) => Some(goal),
        (None, Some(path)) => Some(packaging.source.goal_file(&packaging.commit, &path)?),
        (None, None) => {
            let entry = version.files.get(&version.entrypoint)
                .ok_or_else(|| ApiError::bad_request("missing workflow entrypoint".to_owned()))?;
            let document = scarlett_flow::yaml_guard::parse(entry)
                .map_err(|error| ApiError::bad_request(error.to_string()))?;
            document.value.get("goal").and_then(Value::as_str).map(str::to_owned)
        }
    };
    let stored = versions::create(&state.pool, &version_scope, &version)
        .await
        .map_err(|error| ApiError::from(MaterializeError::from(error)))?;
    let intent = RunIntent {
        workflow_version_id: stored.id,
        target: RunTarget::Git {
            repo: target.repo.clone(),
            branch: target.branch.clone(),
            tag: target.tag.clone(),
            sha: Some(target_resolved.commit.clone()),
        },
        args: RunIntentArgs {
            inputs: request.inputs,
            ..RunIntentArgs::default()
        },
        environment_id: Some(environment_id.clone()),
        manifest_settings: None,
        parent_id: None,
        title: request.title,
        goal,
    };
    let prepared = definitions::prepare_run(intent, &stored)
        .map_err(|error| ApiError::from(MaterializeError::from(error)))?;
    let run_uuid = api_runs::ulid_to_uuid(prepared.run_id().0);
    let pin = git_materializer::pinned_provenance(
        run_uuid,
        &target_resolved,
        &target_request,
        source
            .as_ref()
            .map(|(request, resolved)| (resolved, request)),
    )
    .map_err(ApiError::from)?;
    let principal = Principal::System {
        system_kind: SystemActorKind::Engine,
    };
    let mut transaction = state.pool.begin().await.map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "automation run admission failed",
        )
    })?;
    lock_environment(&mut transaction, scope, &environment_id).await?;
    git_materializer::admit_prepared_in(
        &mut transaction,
        &run_scope,
        &version_scope,
        prepared,
        principal,
        &pin,
    )
    .await
    .map_err(ApiError::from)?;
    insert_automation_run(
        &mut transaction,
        scope,
        &automation,
        &trigger_id,
        run_uuid,
        automation.workflow_source.as_ref(),
        source
            .as_ref()
            .map(|(_, resolved)| resolved.commit.as_str()),
    )
    .await?;
    transaction.commit().await.map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "automation run admission failed",
        )
    })?;
    state
        .automations
        .get_run(scope, id.as_str(), run_uuid)
        .await
        .map_err(ApiError::from)
}

fn parse_request(body: &[u8]) -> Result<CreateRunRequest, ApiError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(CreateRunRequest::default());
    }
    serde_json::from_slice(body)
        .map_err(|error| ApiError::bad_request(format!("invalid automation run request: {error}")))
}

fn select_trigger(automation: &Automation, requested: Option<&str>) -> Result<String, ApiError> {
    let disabled = || {
        ApiError::with_code(
            StatusCode::CONFLICT,
            format!("automation `{}` API trigger is disabled", automation.id),
            "automation_api_trigger_disabled",
        )
    };
    match requested {
        Some(requested) => {
            let mut found = None;
            for trigger in &automation.triggers {
                if let Trigger::Api(trigger) = trigger
                    && trigger.id == requested
                {
                    found = Some(trigger.enabled);
                }
            }
            match found {
                Some(true) => Ok(requested.to_owned()),
                Some(false) => Err(disabled()),
                None => Err(ApiError::with_code(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    format!("automation API trigger not found: {requested}"),
                    "automation_api_trigger_not_found",
                )),
            }
        }
        None => automation
            .enabled_api_trigger()
            .map(|trigger| trigger.id.clone())
            .ok_or_else(disabled),
    }
}

async fn load_environment(
    state: &AutomationHttp,
    scope: &ProjectScope,
    environment_id: &str,
) -> Result<Environment, ApiError> {
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    let id = environment_configuration_id(environment_id)?;
    let environment = state
        .environments
        .get(scope.clone(), id.clone())
        .await
        .map_err(|error| match error {
            ConfigurationError::NotFound { .. } => ApiError::with_code(
                status,
                format!("automation environment not found: {id}"),
                "automation_environment_not_found",
            ),
            _ => ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "environment store operation failed",
            ),
        })?;
    if !matches!(environment.settings.provider.as_str(), "docker" | "daytona") {
        return Err(ApiError::with_code(
            status,
            format!(
                "automation environment `{id}` is incompatible; Git-backed automations require Docker or Daytona"
            ),
            "automation_environment_incompatible",
        ));
    }
    state
        .providers
        .check(&environment.settings.provider, status)?;
    Ok(environment)
}

fn environment_configuration_id(value: &str) -> Result<ConfigurationId, ApiError> {
    ConfigurationId::new(ConfigurationKind::Environment, value).map_err(|_| {
        ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            "automation environment id is invalid",
            "automation_environment_invalid",
        )
    })
}

fn revision_request(target: &GitTarget) -> RevisionRequest {
    RevisionRequest {
        repository: target.repo.clone(),
        branch: target.branch.clone(),
        tag: target.tag.clone(),
        sha: target.sha.clone(),
    }
}

async fn lock_environment(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    environment_id: &str,
) -> Result<(), ApiError> {
    let id = environment_configuration_id(environment_id)?;
    let locked = lock_environment_for_automation_reference_check(&mut **transaction, scope, &id)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation environment lock failed",
            )
        })?;
    if locked.is_some() {
        Ok(())
    } else {
        Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("automation environment not found: {id}"),
            "automation_environment_not_found",
        ))
    }
}

async fn insert_automation_run(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    automation: &Automation,
    trigger_id: &str,
    run_id: Uuid,
    source: Option<&GitTarget>,
    resolved_sha: Option<&str>,
) -> Result<(), ApiError> {
    let workflow_source = source.map(serde_json::to_value).transpose().map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "automation workflow source is invalid",
        )
    })?;
    sqlx::query(
        "INSERT INTO public.scarlett_api_automation_runs
         (org, project, automation_id, run_id, trigger_id, automation_name,
          workflow_source_json, workflow_source_resolved_sha)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(&automation.id)
    .bind(run_id)
    .bind(trigger_id)
    .bind(&automation.name)
    .bind(workflow_source)
    .bind(resolved_sha)
    .execute(&mut **transaction)
    .await
    .map_err(|_| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "automation run admission failed",
        )
    })?;
    Ok(())
}

impl From<MaterializeError> for ApiError {
    fn from(error: MaterializeError) -> Self {
        match error {
            MaterializeError::RepositoryNotLinked(repository) => Self::not_found(format!(
                "repository not linked to this project: {repository}"
            )),
            MaterializeError::Database(_) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation repository store operation failed",
            ),
            error @ (MaterializeError::Invalid { .. }
            | MaterializeError::RevisionNotFound(_)
            | MaterializeError::PinMismatch { .. }
            | MaterializeError::Workflow(_)
            | MaterializeError::Version(_)) => Self::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                error.to_string(),
                "automation_workflow_source_invalid",
            ),
            MaterializeError::Definition(error) => Self::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                error.to_string(),
                "automation_run_definition_invalid",
            ),
            error => Self::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                error.to_string(),
                "automation_repository_unavailable",
            ),
        }
    }
}

impl From<AdmissionError> for ApiError {
    fn from(error: AdmissionError) -> Self {
        match error {
            AdmissionError::Materialize(error) => error.into(),
            AdmissionError::Definition(DefinitionError::AlreadyExists(_)) => {
                Self::new(StatusCode::CONFLICT, "automation run already exists")
            }
            AdmissionError::Definition(error) => Self::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                error.to_string(),
                "automation_run_definition_invalid",
            ),
            AdmissionError::Database(_) => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation run admission failed",
            ),
        }
    }
}
