#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::{Extension, Request};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::{Notify, watch};

use scarlett_schedules::domain::{AgentTarget, Schedule, Target, TargetKind, TriggerOutcome};
use scarlett_schedules::events::PostgresTaskEvents;
use scarlett_schedules::http::HttpState;
use scarlett_schedules::ports::{
    Clock, Fire, FireOutcome, Ids, PortError, Principal, PrincipalPort, ProjectResolver,
    ProjectScope, Projects, Scheduler, SystemClock, TargetAccess, TargetCatalog, TaskEvents,
    TaskStreamFilter,
};
use scarlett_schedules::postgres::{PostgresStore, PostgresTaskRunner};
use scarlett_schedules::service::ScheduleService;
use scarlett_schedules::tasks::BackgroundTaskService;

use super::super::request_auth::resolve_request_auth;
use super::super::request_gate;
use super::super::route_dispatch_supervisor::{self, PumpOutcome};
use super::super::agent_generate as generate;
use super::super::agents::agent_is_registered;
use super::super::workflows::workflow_is_registered;
use super::super::workflows::{
    StartError, WorkflowRunStart, is_processor_workflow, persist_scheduled_processor,
};
use super::super::contract::agent_api::stored_scope::StoredScope;
use super::super::contract::{ApiPrincipal, PrincipalKind, ProjectScope as VerifiedProjectScope};
use super::{ProjectReads, native_json};

const CROSS_PROCESS_RECHECK: Duration = Duration::from_secs(5);
const DISPATCH_DEADLINE: Duration = Duration::from_secs(30);
pub(crate) const SCHEDULE_DRAIN_BUDGET: Duration = Duration::from_secs(37);

#[derive(Clone, Default)]
pub(crate) struct ScheduleDispatch {
    wake: Arc<Notify>,
    #[cfg(test)]
    pub(in crate::units) endpoint: Option<generate::ProviderEndpointOverride>,
}

// ---------------------------------------------------------------------------
// HTTP entry point
// ---------------------------------------------------------------------------

pub(super) async fn handle(projects: ProjectReads, request: Request) -> Response {
    let headers = request.headers().clone();
    if !request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            serde_json::json!({"error": "unauthorized"}),
            &headers,
        );
    }
    let dispatch = request.extensions().get::<ScheduleDispatch>().cloned().unwrap_or_default();
    let wakes_dispatch = request.method() != axum::http::Method::GET;
    use tower::ServiceExt;
    match scarlett_schedules::http::router(http_state(&projects, dispatch.clone()))
        .oneshot(request)
        .await
    {
        Ok(response) => {
            if wakes_dispatch && response.status().is_success() {
                dispatch.wake.notify_one();
            }
            response
        }
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({"error": "Internal server error"}),
            &headers,
        ),
    }
}

fn http_state(projects: &ProjectReads, dispatch: ScheduleDispatch) -> HttpState {
    #[cfg(not(test))]
    let _ = dispatch;
    let pool = projects.pool.clone();
    let store = Arc::new(PostgresStore::new(pool.clone()));
    let schedules = Arc::new(ScheduleService::new(
        store.clone(),
        Arc::new(ProductionScheduler {
            projects: projects.clone(),
            #[cfg(test)]
            endpoint: dispatch.endpoint,
        }),
        Arc::new(ProductionCatalog { pool: pool.clone() }),
        store.clone(),
        Arc::new(SystemClock),
        Arc::new(UuidIds),
    ));
    let background_tasks = Arc::new(BackgroundTaskService::new(
        store,
        Arc::new(PostgresTaskRunner::new(pool.clone())),
        Arc::new(PostgresTaskEvents::new(pool)),
    ));
    HttpState {
        schedules,
        background_tasks,
        projects: Arc::new(ProductionProjectResolver {
            pool: projects.pool.clone(),
        }),
        principals: Arc::new(LocalPrincipal),
    }
}

pub(in crate::units) fn service(projects: &ProjectReads) -> Arc<ScheduleService> {
    http_state(projects, ScheduleDispatch::default()).schedules
}

// ---------------------------------------------------------------------------
// Principal / project resolution
// ---------------------------------------------------------------------------

/// The local single-tenant deployment authenticates as the loopback user and grants
/// every MA18 permission; project membership is enforced by `ProductionProjectResolver`
/// against `projects` rather than by trusting client-supplied headers.
struct LocalPrincipal;

impl PrincipalPort for LocalPrincipal {
    fn from_request(request: &Request) -> Result<Principal, PortError> {
        let auth = resolve_request_auth(request)
            .map_err(|_| PortError::Forbidden("unauthorized".to_owned()))?;
        Ok(Principal {
            org: auth.org_id,
            user: auth.user_id,
            projects: Projects::Any,
            scopes: vec!["*".to_owned()],
            admin: true,
            resource_id: None,
        })
    }

    fn requested_project(request: &Request) -> Option<String> {
        request
            .extensions()
            .get::<super::super::contract::ProjectScope>()
            .map(|scope| scope.project_id().to_string())
    }
}

struct ProductionProjectResolver {
    pool: PgPool,
}

#[async_trait]
impl ProjectResolver for ProductionProjectResolver {
    async fn resolve(
        &self,
        principal: &Principal,
        requested: Option<&str>,
    ) -> Result<ProjectScope, PortError> {
        let requested = requested.ok_or_else(|| {
            PortError::Invalid("x-scarlett-project header is required".to_owned())
        })?;
        let project = uuid::Uuid::parse_str(requested)
            .map_err(|_| PortError::Invalid("x-scarlett-project must be a UUID".to_owned()))?;
        if let Projects::Only(allowed) = &principal.projects
            && !allowed.iter().any(|id| id == requested)
        {
            return Err(PortError::Forbidden(
                "project is not available to this principal".to_owned(),
            ));
        }
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM projects WHERE org_id = $1 AND id = $2)",
        )
        .bind(&principal.org)
        .bind(project)
        .fetch_one(&self.pool)
        .await
        .map_err(|error| PortError::Internal(error.to_string()))?;
        if !owned {
            return Err(PortError::NotFound("Project not found".to_owned()));
        }
        Ok(ProjectScope {
            org: principal.org.clone(),
            project,
        })
    }
}

// ---------------------------------------------------------------------------
// Target catalog
// ---------------------------------------------------------------------------

struct ProductionCatalog {
    pool: PgPool,
}

#[async_trait]
impl TargetCatalog for ProductionCatalog {
    async fn require(
        &self,
        scope: &ProjectScope,
        principal: &Principal,
        kind: TargetKind,
        id: &str,
    ) -> Result<(), PortError> {
        if self
            .authorize(scope, principal, kind, id, TargetAccess::Execute)
            .await?
        {
            Ok(())
        } else {
            Err(PortError::TargetNotFound(
                "Schedule target not found".to_owned(),
            ))
        }
    }

    async fn authorize(
        &self,
        scope: &ProjectScope,
        principal: &Principal,
        kind: TargetKind,
        id: &str,
        access: TargetAccess,
    ) -> Result<bool, PortError> {
        if kind == TargetKind::Report { return Ok(matches!(id, "daily" | "weekly")); }
        if match kind {
            TargetKind::Workflow => workflow_is_registered(id),
            TargetKind::Agent => agent_is_registered(id),
            TargetKind::Report => false,
        } {
            return Ok(true);
        }
        let resource = match kind {
            TargetKind::Workflow => "stored-workflows",
            TargetKind::Agent => "stored-agents",
            TargetKind::Report => return Ok(false),
        };
        let row = match kind {
            TargetKind::Workflow => sqlx::query(
                "SELECT \"authorId\" AS author, NULL::text AS visibility FROM public.scarlett_workflow_definitions WHERE id = $1 AND org_id = $2 AND project_id = $3",
            ),
            TargetKind::Agent => sqlx::query(
                "SELECT \"authorId\" AS author, visibility FROM public.scarlett_agents WHERE id = $1 AND org_id = $2 AND project_id = $3 AND status = 'published'",
            ),
            TargetKind::Report => return Ok(false),
        }
        .bind(id)
        .bind(&scope.org)
        .bind(scope.project)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| PortError::Internal(error.to_string()))?;
        let Some(row) = row else {
            return Ok(false);
        };
        use sqlx::Row;
        let author: Option<String> = row
            .try_get("author")
            .map_err(|error| PortError::Internal(error.to_string()))?;
        let visibility: Option<String> = row
            .try_get("visibility")
            .map_err(|error| PortError::Internal(error.to_string()))?;
        if matches!(kind, TargetKind::Agent) {
            return Ok(author.is_none()
                || visibility.as_deref() == Some("public")
                || author.as_deref() == Some(principal.user.as_str()));
        }
        Ok(author.is_none()
            || visibility.as_deref() == Some("public")
            || author.as_deref() == Some(principal.user.as_str())
            || principal.admin
            || principal.permits(&format!("{resource}:*"))
            || principal
                .scopes
                .iter()
                .any(|permission| permission == &format!("{resource}:admin"))
            || match access {
                TargetAccess::Read => scoped_target_permission(principal, resource, "read", id),
                TargetAccess::Execute => {
                    scoped_target_permission(principal, resource, "execute", id)
                }
            })
    }
}

fn scoped_target_permission(principal: &Principal, resource: &str, action: &str, id: &str) -> bool {
    let required = format!("{resource}:{action}:{id}");
    principal.scopes.iter().any(|permission| {
        permission.split(':').count() >= 3 && wildcard_matches(permission, &required)
    })
}

fn wildcard_matches(pattern: &str, required: &str) -> bool {
    let pattern = pattern.split(':').collect::<Vec<_>>();
    let required = required.split(':').collect::<Vec<_>>();
    pattern.len() == required.len()
        && pattern
            .iter()
            .zip(required)
            .all(|(pattern, required)| *pattern == "*" || *pattern == required)
}

// ---------------------------------------------------------------------------
// Scheduler: real firing through the production executors
// ---------------------------------------------------------------------------

struct ProductionScheduler {
    projects: ProjectReads,
    #[cfg(test)]
    endpoint: Option<generate::ProviderEndpointOverride>,
}

#[async_trait]
impl Scheduler for ProductionScheduler {
    async fn fire(
        &self,
        scope: &ProjectScope,
        schedule: &Schedule,
        fire: &Fire,
    ) -> Result<FireOutcome, PortError> {
        match &schedule.target {
            Target::Workflow(target) => fire_workflow(&self.projects, schedule, target, fire).await,
            Target::Agent(target) => fire_agent(
                &self.projects,
                scope,
                target,
                fire,
                #[cfg(test)]
                self.endpoint.as_ref(),
            ).await,
            Target::Report(kind) => fire_report(&self.projects, scope, kind, fire).await,
        }
    }
}

async fn fire_report(projects: &ProjectReads, scope: &ProjectScope, kind: &str, fire: &Fire) -> Result<FireOutcome, PortError> {
    let now = chrono::DateTime::from_timestamp_millis(fire.scheduled_fire_at)
        .ok_or_else(|| PortError::Invalid("Invalid report time".into()))?;
    let path = std::env::var_os(scarlett_runtime::goals::GOALS_FILE_ENV).map(std::path::PathBuf::from);
    let report = scarlett_runtime::daily::report(&projects.pool, path.as_deref(), &scope.org, &scope.project.to_string(), None, (now, &chrono::Local))
        .await.map_err(|error| PortError::Internal(error.to_string()))?;
    let value = serde_json::to_value(report).map_err(|error| PortError::Internal(error.to_string()))?;
    sqlx::query("INSERT INTO public.factory_scheduled_reports (org_id,project_id,claim_id,report_kind,scheduled_at,report) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (org_id,project_id,claim_id) DO NOTHING")
        .bind(&scope.org).bind(scope.project).bind(&fire.claim_id).bind(kind).bind(now).bind(value)
        .execute(&projects.pool).await.map_err(|error| PortError::Internal(error.to_string()))?;
    Ok(FireOutcome { run_id: Some(fire.claim_id.clone()), outcome: TriggerOutcome::Published, error: None })
}

async fn fire_workflow(
    projects: &ProjectReads,
    schedule: &Schedule,
    target: &scarlett_schedules::domain::WorkflowTarget,
    fire: &Fire,
) -> Result<FireOutcome, PortError> {
    if !is_processor_workflow(&target.workflow_id) && !workflow_is_registered(&target.workflow_id) {
        return Ok(FireOutcome {
            run_id: None,
            outcome: TriggerOutcome::Failed,
            error: Some("Scheduled workflow is no longer registered".to_owned()),
        });
    }
    // The run id IS the claim id, so a reclaimed/retried claim resumes the same
    // durable workflow run instead of starting a duplicate (the global
    // (workflow_name, run_id) primary key makes a second insert fail loudly).
    let project_key = schedule.project.to_string();
    let start = WorkflowRunStart {
        workflow_id: &target.workflow_id,
        run_id: &fire.claim_id,
        input_data: target.input_data.clone(),
        initial_state: target.initial_state.clone(),
        request_context: target.request_context.clone(),
        resource_id: target.resource_id.as_deref(),
        project_id: Some(project_key.as_str()),
        schedule_trigger: Some(serde_json::json!({
            "scheduleId": schedule.id,
            "scheduledFireAt": fire.scheduled_fire_at,
            "triggerKind": fire.trigger_kind.as_str(),
        })),
    };
    let mut tx = projects
        .pool
        .begin()
        .await
        .map_err(|error| PortError::Internal(error.to_string()))?;
    match persist_scheduled_processor(&mut tx, start, chrono::Utc::now()).await {
        Ok(value) => {
            tx.commit()
                .await
                .map_err(|error| PortError::Internal(error.to_string()))?;
            let error =
                (value.get("status").and_then(Value::as_str) != Some("success")).then(|| {
                    value
                        .pointer("/error/message")
                        .and_then(Value::as_str)
                        .unwrap_or("Scheduled workflow failed")
                        .to_owned()
                });
            Ok(FireOutcome {
                run_id: Some(fire.claim_id.clone()),
                outcome: if error.is_some() {
                    TriggerOutcome::Failed
                } else {
                    TriggerOutcome::Published
                },
                error,
            })
        }
        Err(StartError::ScheduleCollision) => {
            let _ = tx.rollback().await;
            existing_workflow_outcome(projects, &target.workflow_id, &fire.claim_id, schedule.project).await
        }
        Err(error) => {
            let _ = tx.rollback().await;
            Ok(FireOutcome {
                run_id: None,
                outcome: TriggerOutcome::Failed,
                error: Some(format!("Scheduled workflow run failed: {error}")),
            })
        }
    }
}

async fn existing_workflow_outcome(
    projects: &ProjectReads,
    workflow_id: &str,
    run_id: &str,
    project: uuid::Uuid,
) -> Result<FireOutcome, PortError> {
    let status = sqlx::query_scalar::<_, String>(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3",
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(project.to_string())
    .fetch_optional(&projects.pool)
    .await
    .map_err(|error| PortError::Internal(error.to_string()))?;
    let Some(status) = status else {
        return Err(PortError::Internal(
            "Scheduled workflow collision had no persisted run".to_owned(),
        ));
    };
    let failed = !matches!(status.as_str(), "success" | "running" | "suspended");
    Ok(FireOutcome {
        run_id: Some(run_id.to_owned()),
        outcome: if failed {
            TriggerOutcome::Failed
        } else {
            TriggerOutcome::Published
        },
        error: failed.then(|| format!("Scheduled workflow run finished as {status}")),
    })
}

async fn fire_agent(
    projects: &ProjectReads,
    scope: &ProjectScope,
    target: &AgentTarget,
    fire: &Fire,
    #[cfg(test)] endpoint: Option<&generate::ProviderEndpointOverride>,
) -> Result<FireOutcome, PortError> {
    if target.agent_id.is_empty()
        || !target
            .agent_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    {
        return Ok(FireOutcome {
            run_id: None,
            outcome: TriggerOutcome::Failed,
            error: Some("Invalid scheduled agent ID".to_owned()),
        });
    }
    if !agent_is_registered(&target.agent_id) {
        let available: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_agents WHERE id=$1 AND org_id=$2 AND project_id=$3 AND status='published' AND (visibility='public' OR \"authorId\"='local' OR \"authorId\" IS NULL))",
        )
        .bind(&target.agent_id)
        .bind(&scope.org)
        .bind(scope.project)
        .fetch_one(&projects.pool)
        .await
        .map_err(|error| PortError::Internal(error.to_string()))?;
        if !available {
            return Ok(FireOutcome {
                run_id: None,
                outcome: TriggerOutcome::Failed,
                error: Some("Scheduled agent is no longer available to its owner".to_owned()),
            });
        }
    }
    let mut input = serde_json::json!({
        "messages": target.prompt,
        "runId": fire.claim_id,
    });
    if let (Some(thread), Some(resource)) =
        (target.thread_id.as_deref(), target.resource_id.as_deref())
    {
        input["memory"] = serde_json::json!({"thread": thread, "resource": resource});
    }
    let mut request = Request::post(format!("/api/agents/{}/generate", target.agent_id))
        .header(axum::http::header::HOST, "localhost")
        .header(axum::http::header::ORIGIN, "http://localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(input.to_string()))
        .map_err(|error| PortError::Internal(error.to_string()))?;
    request
        .extensions_mut()
        .insert(VerifiedProjectScope::new(scope.org.clone(), scope.project));
    request.extensions_mut().insert(ApiPrincipal::new(
        scope.org.clone(),
        "local",
        vec![scope.project],
        Some(scope.project),
        PrincipalKind::Local,
    ));
    request
        .extensions_mut()
        .insert(StoredScope::new(scope.org.clone(), scope.project, "local"));
    #[cfg(test)]
    if let Some(endpoint) = endpoint {
        request.extensions_mut().insert(endpoint.clone());
    }
    let response = generate::dispatch(
        projects.clone(),
        None,
        request,
        None,
        None,
    )
    .await;
    if !response.status().is_success() {
        return Ok(FireOutcome {
            run_id: None,
            outcome: TriggerOutcome::Failed,
            error: Some(format!(
                "Scheduled agent generation failed: {}",
                response.status()
            )),
        });
    }
    let body = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .map_err(|error| PortError::Internal(error.to_string()))?;
    let value: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    Ok(agent_result(&value, &fire.claim_id))
}

fn agent_result(value: &Value, claim_id: &str) -> FireOutcome {
    let has_reply = value
        .get("text")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.is_empty());
    match value.get("runId").and_then(Value::as_str) {
        Some(run_id)
            if run_id == claim_id && has_reply && value["finishReason"] != "error" => FireOutcome {
            run_id: Some(run_id.to_owned()),
            outcome: TriggerOutcome::Succeeded,
            error: None,
        },
        _ => FireOutcome {
            run_id: None,
            outcome: TriggerOutcome::Failed,
            error: Some("Scheduled agent generation returned no confirmed run".to_owned()),
        },
    }
}

#[cfg(test)]
#[path = "schedules-project-result-tests.rs"]
mod result_tests;

// ---------------------------------------------------------------------------
// IDs
// ---------------------------------------------------------------------------

struct UuidIds;

impl Ids for UuidIds {
    fn new_id(&self, prefix: &str) -> String {
        format!("{prefix}{}", uuid::Uuid::new_v4().simple())
    }
}

// ---------------------------------------------------------------------------
// Production dispatch loop: makes `dispatch_due` reachable outside tests
// ---------------------------------------------------------------------------

pub(super) async fn run_due(
    projects: ProjectReads,
    shutdown: watch::Receiver<bool>,
    dispatch: ScheduleDispatch,
) -> u64 {
    let wake = Arc::clone(&dispatch.wake);
    let service = http_state(&projects, dispatch).schedules;
    let pool = projects.pool.clone();
    let fires = Arc::new(tokio::sync::Mutex::new(tokio::task::JoinSet::new()));
    let settled = route_dispatch_supervisor::run_owned(wake, shutdown, {
        let fires = Arc::clone(&fires);
        move || {
            let service = Arc::clone(&service);
            let pool = pool.clone();
            let fires = Arc::clone(&fires);
            async move { attempt(&service, &pool, &fires).await }
        }
    })
    .await;
    let mut fires = fires.lock().await;
    while let Some(result) = fires.join_next().await {
        if let Err(error) = result {
            tracing::error!(%error, "Supervised schedule fire task failed");
        }
    }
    settled
}

#[derive(Debug, thiserror::Error)]
enum DispatchError {
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error("scoped schedule dispatch failed: {0}")]
    Service(String),
    #[error("scoped schedule dispatch exceeded its deadline")]
    Deadline,
}

async fn attempt(
    service: &Arc<ScheduleService>,
    pool: &PgPool,
    fires: &Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
) -> Result<PumpOutcome, DispatchError> {
    let scopes = tokio::time::timeout(DISPATCH_DEADLINE, due_scopes(pool))
        .await
        .map_err(|_| DispatchError::Deadline)??;
    if scopes.is_empty() {
        let delay = tokio::time::timeout(DISPATCH_DEADLINE, earliest_due(pool))
            .await
            .map_err(|_| DispatchError::Deadline)??
            .map_or(CROSS_PROCESS_RECHECK, |next| {
                let now = SystemClock.now_ms();
                Duration::from_millis(next.saturating_sub(now).max(0) as u64)
                    .min(CROSS_PROCESS_RECHECK)
            });
        return Ok(PumpOutcome::Idle(Some(delay)));
    }
    let mut dispatched = 0usize;
    for scope in scopes {
        let pending = tokio::time::timeout(DISPATCH_DEADLINE, service.claim_next(&scope, None))
            .await
            .map_err(|_| DispatchError::Deadline)?
            .map_err(|error| DispatchError::Service(format!("{error:?}")))?;
        let Some(pending) = pending else {
            continue;
        };
        dispatched += 1;
        let service = Arc::clone(service);
        fires.lock().await.spawn(async move {
            if let Err(error) = service.execute_pending(&scope, pending).await {
                tracing::error!(?error, "Supervised schedule fire settlement failed");
            }
        });
    }
    Ok(if dispatched > 0 {
        PumpOutcome::Settled
    } else {
        PumpOutcome::Idle(Some(CROSS_PROCESS_RECHECK))
    })
}

async fn due_scopes(pool: &PgPool) -> Result<Vec<ProjectScope>, sqlx::Error> {
    let rows: Vec<(String, uuid::Uuid)> = sqlx::query_as(
        "SELECT org_id, project_id FROM public.scarlett_schedules \
         WHERE org_id IS NOT NULL AND project_id IS NOT NULL AND status = 'active' \
         AND next_fire_at <= (extract(epoch FROM transaction_timestamp()) * 1000)::bigint \
         UNION SELECT org_id, project_id FROM public.scarlett_schedule_triggers \
         WHERE org_id IS NOT NULL AND project_id IS NOT NULL AND (outcome = 'pending' \
         OR (outcome = 'running' AND actual_fire_at + 180000 <= \
         (extract(epoch FROM transaction_timestamp()) * 1000)::bigint))",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(org, project)| ProjectScope { org, project })
        .collect())
}

async fn earliest_due(pool: &PgPool) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar::<_, Option<i64>>(
        "SELECT MIN(due) FROM (SELECT next_fire_at AS due FROM public.scarlett_schedules \
         WHERE org_id IS NOT NULL AND project_id IS NOT NULL AND status = 'active' \
         UNION ALL SELECT CASE WHEN outcome = 'pending' THEN actual_fire_at \
         ELSE actual_fire_at + 180000 END FROM public.scarlett_schedule_triggers \
         WHERE org_id IS NOT NULL AND project_id IS NOT NULL \
         AND outcome IN ('pending','running')) pending",
    )
    .fetch_one(pool)
    .await
}
