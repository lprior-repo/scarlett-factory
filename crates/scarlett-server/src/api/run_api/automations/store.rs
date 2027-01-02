use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::super::configuration::{
    ConfigurationError, ConfigurationId, ConfigurationKind,
    lock_environment_for_automation_reference_check,
};
use super::model::{
    Automation, AutomationId, AutomationReplace, GitTarget, RunTarget, ScheduleTrigger, Trigger,
    normalize_replacement, normalize_stored,
};
use crate::units::contract::ProjectScope;

#[derive(Clone, Debug)]
pub struct AutomationStore {
    pool: PgPool,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Validation(String),
    #[error("automation not found: {0}")]
    NotFound(String),
    #[error("automation environment not found: {0}")]
    EnvironmentNotFound(String),
    #[error("automation already exists: {0}")]
    AlreadyExists(String),
    #[error("automation revision is stale: {0}")]
    StaleRevision(String),
    #[error("invalid stored automation: {0}")]
    InvalidStored(String),
    #[error("automation store database operation failed")]
    Database,
}

#[derive(Clone, Debug)]
pub struct AutomationRun {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub title: String,
    pub goal: String,
    pub workflow: Option<String>,
    pub context: Option<Value>,
    pub labels: Value,
    pub status: String,
    pub archived_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub children: u64,
    pub automation_id: String,
    pub automation_name: String,
    pub trigger_id: String,
    pub workflow_source: Option<Value>,
    pub provenance_repository: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub struct RunPage {
    pub limit: i64,
    pub offset: i64,
}

impl AutomationStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn list(&self, scope: &ProjectScope) -> Result<Vec<Automation>, StoreError> {
        let rows = sqlx::query(&format!(
            "{} WHERE a.org = $1 AND a.project = $2 ORDER BY a.id, t.position",
            select_sql()
        ))
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        decode_automations(&rows)
    }

    pub async fn get(&self, scope: &ProjectScope, id: &str) -> Result<Automation, StoreError> {
        let rows = sqlx::query(&format!(
            "{} WHERE a.org = $1 AND a.project = $2 AND a.id = $3 ORDER BY t.position",
            select_sql()
        ))
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        decode_automations(&rows)?
            .into_iter()
            .next()
            .ok_or_else(|| StoreError::NotFound(id.to_owned()))
    }

    pub async fn create(
        &self,
        scope: &ProjectScope,
        id: &str,
        replacement: AutomationReplace,
    ) -> Result<Automation, StoreError> {
        let replacement = normalize_replacement(replacement).map_err(StoreError::Validation)?;
        let automation =
            Automation::new(id.to_owned(), replacement).map_err(StoreError::Validation)?;
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        lock_environment(&mut transaction, scope, &automation).await?;
        insert_automation(&mut transaction, scope, &automation).await?;
        transaction
            .commit()
            .await
            .map_err(|_| StoreError::Database)?;
        Ok(automation)
    }

    pub async fn replace(
        &self,
        scope: &ProjectScope,
        id: &str,
        expected: &str,
        replacement: AutomationReplace,
    ) -> Result<Automation, StoreError> {
        let replacement = normalize_replacement(replacement).map_err(StoreError::Validation)?;
        let automation =
            Automation::new(id.to_owned(), replacement).map_err(StoreError::Validation)?;
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        lock_automation(&mut transaction, scope, id, expected).await?;
        lock_environment(&mut transaction, scope, &automation).await?;
        let target = git_target(&automation.target)?;
        let source = automation.workflow_source.as_ref();
        sqlx::query(
            "UPDATE public.scarlett_api_automations SET revision = $4, name = $5, description = $6, environment_id = $7, last_error = NULL, target_repository = $8, target_branch = $9, target_tag = $10, target_sha = $11, target_workflow = $12, workflow_source_repository = $13, workflow_source_branch = $14, workflow_source_tag = $15, workflow_source_sha = $16, updated_at = now() WHERE org = $1 AND project = $2 AND id = $3 AND revision = $17",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .bind(&automation.revision)
        .bind(&automation.name)
        .bind(&automation.description)
        .bind(&automation.environment_id)
        .bind(&target.repo)
        .bind(&target.branch)
        .bind(&target.tag)
        .bind(&target.sha)
        .bind(&automation.workflow)
        .bind(source.map(|source| &source.repo))
        .bind(source.map(|source| &source.branch))
        .bind(source.and_then(|source| source.tag.as_ref()))
        .bind(source.and_then(|source| source.sha.as_ref()))
        .bind(expected)
        .execute(&mut *transaction)
        .await
        .map_err(|_| StoreError::Database)?;
        replace_triggers(&mut transaction, scope, id, &automation.triggers).await?;
        transaction
            .commit()
            .await
            .map_err(|_| StoreError::Database)?;
        Ok(automation)
    }

    pub async fn delete(
        &self,
        scope: &ProjectScope,
        id: &str,
        expected: &str,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        lock_automation(&mut transaction, scope, id, expected).await?;
        sqlx::query(
            "DELETE FROM public.scarlett_api_automations WHERE org = $1 AND project = $2 AND id = $3 AND revision = $4",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .bind(expected)
        .execute(&mut *transaction)
        .await
        .map_err(|_| StoreError::Database)?;
        transaction.commit().await.map_err(|_| StoreError::Database)
    }

    pub async fn get_run(
        &self,
        scope: &ProjectScope,
        id: &str,
        run_id: Uuid,
    ) -> Result<Value, StoreError> {
        self.get(scope, id).await?;
        let row = sqlx::query(&format!(
            "{} WHERE ar.org = $1 AND ar.project = $2 AND ar.automation_id = $3 AND ar.run_id = $4",
            run_select_sql()
        ))
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .bind(run_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?
        .ok_or_else(|| StoreError::NotFound(run_id.to_string()))?;
        run_json(&decode_run(&row)?)
    }

    pub async fn list_runs(
        &self,
        scope: &ProjectScope,
        id: &str,
        page: RunPage,
    ) -> Result<(Vec<Value>, i64, bool), StoreError> {
        self.get(scope, id).await?;
        let total = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.scarlett_api_automation_runs ar JOIN public.scarlett_api_runs m ON m.org = ar.org AND m.project_id = ar.project AND m.run_id = ar.run_id JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id WHERE ar.org = $1 AND ar.project = $2 AND ar.automation_id = $3",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        let rows = sqlx::query(&format!(
            "{} WHERE ar.org = $1 AND ar.project = $2 AND ar.automation_id = $3 ORDER BY m.created_at DESC, m.run_id DESC LIMIT $4 OFFSET $5",
            run_select_sql()
        ))
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .bind(page.limit.saturating_add(1))
        .bind(page.offset)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        let limit = usize::try_from(page.limit).unwrap_or(0);
        let has_more = rows.len() > limit;
        let runs = rows
            .iter()
            .take(limit)
            .map(decode_run)
            .map(|run| run.and_then(|run| run_json(&run)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((runs, total, has_more))
    }
}

fn run_select_sql() -> &'static str {
    "SELECT ar.automation_id, ar.trigger_id, ar.automation_name, ar.workflow_source_json, m.run_id, m.parent_run, m.title, m.workflow, m.context, m.labels, m.archived_at, m.created_at, f.status, f.created_at AS started_at, f.finished_at AS completed_at, pr.repository AS provenance_repository, (SELECT count(*) FROM public.scarlett_api_runs c WHERE c.org = m.org AND c.project_id = m.project_id AND c.parent_run = m.run_id) AS children FROM public.scarlett_api_automation_runs ar JOIN public.scarlett_api_runs m ON m.org = ar.org AND m.project_id = ar.project AND m.run_id = ar.run_id JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id LEFT JOIN public.scarlett_api_run_provenance pr ON pr.org = ar.org AND pr.project = ar.project AND pr.run_id = ar.run_id"
}

fn select_sql() -> &'static str {
    "SELECT a.id, a.revision, a.name, a.description, a.environment_id, a.last_error, a.target_repository, a.target_branch, a.target_tag, a.target_sha, a.target_workflow, a.workflow_source_repository, a.workflow_source_branch, a.workflow_source_tag, a.workflow_source_sha, t.id AS trigger_id, t.kind AS trigger_kind, t.enabled AS trigger_enabled, t.expression AS trigger_expression FROM public.scarlett_api_automations a LEFT JOIN public.scarlett_api_automation_triggers t ON t.org = a.org AND t.project = a.project AND t.automation_id = a.id"
}

async fn insert_automation(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    automation: &Automation,
) -> Result<(), StoreError> {
    let target = git_target(&automation.target)?;
    let source = automation.workflow_source.as_ref();
    let result = sqlx::query(
        "INSERT INTO public.scarlett_api_automations (org, project, id, revision, name, description, environment_id, target_repository, target_branch, target_tag, target_sha, target_workflow, workflow_source_repository, workflow_source_branch, workflow_source_tag, workflow_source_sha) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16) ON CONFLICT (org, project, id) DO NOTHING",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(&automation.id)
    .bind(&automation.revision)
    .bind(&automation.name)
    .bind(&automation.description)
    .bind(&automation.environment_id)
    .bind(&target.repo)
    .bind(&target.branch)
    .bind(&target.tag)
    .bind(&target.sha)
    .bind(&automation.workflow)
    .bind(source.map(|source| &source.repo))
    .bind(source.map(|source| &source.branch))
    .bind(source.and_then(|source| source.tag.as_ref()))
    .bind(source.and_then(|source| source.sha.as_ref()))
    .execute(&mut **transaction)
    .await
    .map_err(|_| StoreError::Database)?;
    if result.rows_affected() == 0 {
        return Err(StoreError::AlreadyExists(automation.id.clone()));
    }
    insert_triggers(transaction, scope, &automation.id, &automation.triggers).await
}

async fn insert_triggers(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    id: &str,
    triggers: &[Trigger],
) -> Result<(), StoreError> {
    for (position, trigger) in triggers.iter().enumerate() {
        let position = i32::try_from(position).map_err(|_| StoreError::Database)?;
        let (trigger_id, kind, enabled, expression) = match trigger {
            Trigger::Api(trigger) => (&trigger.id, "api", trigger.enabled, None),
            Trigger::Schedule(ScheduleTrigger {
                id,
                enabled,
                expression,
            }) => (id, "schedule", *enabled, Some(expression)),
        };
        sqlx::query(
            "INSERT INTO public.scarlett_api_automation_triggers (org, project, automation_id, id, kind, enabled, expression, position) VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id)
        .bind(trigger_id)
        .bind(kind)
        .bind(enabled)
        .bind(expression)
        .bind(position)
        .execute(&mut **transaction)
        .await
        .map_err(|_| StoreError::Database)?;
    }
    Ok(())
}

async fn replace_triggers(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    id: &str,
    triggers: &[Trigger],
) -> Result<(), StoreError> {
    sqlx::query(
        "DELETE FROM public.scarlett_api_automation_triggers WHERE org = $1 AND project = $2 AND automation_id = $3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(id)
    .execute(&mut **transaction)
    .await
    .map_err(|_| StoreError::Database)?;
    insert_triggers(transaction, scope, id, triggers).await
}

async fn lock_environment(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    automation: &Automation,
) -> Result<(), StoreError> {
    let environment = automation
        .environment_id
        .as_deref()
        .ok_or_else(|| StoreError::Validation("automation environment is required".to_owned()))?;
    let id = ConfigurationId::new(ConfigurationKind::Environment, environment)
        .map_err(|_| StoreError::Validation("automation environment id is invalid".to_owned()))?;
    let locked = lock_environment_for_automation_reference_check(transaction, scope, &id)
        .await
        .map_err(|error| match error {
            ConfigurationError::Store(_) => StoreError::Database,
            other => StoreError::Validation(other.to_string()),
        })?;
    if locked.is_some() {
        Ok(())
    } else {
        Err(StoreError::EnvironmentNotFound(environment.to_owned()))
    }
}

async fn lock_automation(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    id: &str,
    expected: &str,
) -> Result<(), StoreError> {
    let revision = sqlx::query_scalar::<_, String>(
        "SELECT revision FROM public.scarlett_api_automations WHERE org = $1 AND project = $2 AND id = $3 FOR UPDATE",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| StoreError::Database)?
    .ok_or_else(|| StoreError::NotFound(id.to_owned()))?;
    if revision == expected {
        Ok(())
    } else {
        Err(StoreError::StaleRevision(id.to_owned()))
    }
}

fn decode_automations(rows: &[sqlx::postgres::PgRow]) -> Result<Vec<Automation>, StoreError> {
    let mut pending: Vec<(Automation, AutomationReplace)> = Vec::new();
    for row in rows {
        let id: String = row.try_get("id").map_err(|_| StoreError::Database)?;
        if pending
            .last()
            .is_none_or(|(automation, _)| automation.id != id)
        {
            pending.push(decode_automation(row)?);
        }
        let trigger_id: Option<String> = row
            .try_get("trigger_id")
            .map_err(|_| StoreError::Database)?;
        if let Some(trigger_id) = trigger_id {
            let kind: String = row
                .try_get("trigger_kind")
                .map_err(|_| StoreError::Database)?;
            let enabled: bool = row
                .try_get("trigger_enabled")
                .map_err(|_| StoreError::Database)?;
            let trigger = match kind.as_str() {
                "api" => Trigger::Api(super::model::ApiTrigger {
                    id: trigger_id,
                    enabled,
                }),
                "schedule" => Trigger::Schedule(ScheduleTrigger {
                    id: trigger_id,
                    enabled,
                    expression: row
                        .try_get("trigger_expression")
                        .map_err(|_| StoreError::Database)?,
                }),
                _ => return Err(StoreError::InvalidStored(id)),
            };
            if let Some((_, replacement)) = pending.last_mut() {
                replacement.triggers.push(trigger);
            }
        }
    }
    pending
        .into_iter()
        .map(|(stored, replacement)| {
            AutomationId::new(stored.id.clone())
                .map_err(|_| StoreError::InvalidStored(stored.id.clone()))?;
            let replacement =
                normalize_stored(replacement).map_err(|error| StoreError::InvalidStored(error))?;
            let expected = stored.revision.clone();
            let mut automation = Automation::new(stored.id.clone(), replacement)
                .map_err(StoreError::InvalidStored)?;
            if automation.revision != expected {
                return Err(StoreError::InvalidStored(stored.id));
            }
            automation.last_error = stored.last_error;
            Ok(automation)
        })
        .collect()
}

fn decode_automation(
    row: &sqlx::postgres::PgRow,
) -> Result<(Automation, AutomationReplace), StoreError> {
    let target = GitTarget {
        repo: row
            .try_get("target_repository")
            .map_err(|_| StoreError::Database)?,
        branch: row
            .try_get("target_branch")
            .map_err(|_| StoreError::Database)?,
        tag: row
            .try_get("target_tag")
            .map_err(|_| StoreError::Database)?,
        sha: row
            .try_get("target_sha")
            .map_err(|_| StoreError::Database)?,
    };
    let source = optional_git(row, "workflow_source")?;
    let replacement = AutomationReplace {
        name: row.try_get("name").map_err(|_| StoreError::Database)?,
        description: row
            .try_get("description")
            .map_err(|_| StoreError::Database)?,
        environment_id: row
            .try_get("environment_id")
            .map_err(|_| StoreError::Database)?,
        target: RunTarget::Git(target),
        workflow: row
            .try_get("target_workflow")
            .map_err(|_| StoreError::Database)?,
        workflow_source: source,
        triggers: Vec::new(),
    };
    let stored = Automation {
        id: row.try_get("id").map_err(|_| StoreError::Database)?,
        revision: row.try_get("revision").map_err(|_| StoreError::Database)?,
        name: replacement.name.clone(),
        description: replacement.description.clone(),
        environment_id: replacement.environment_id.clone(),
        last_error: row
            .try_get("last_error")
            .map_err(|_| StoreError::Database)?,
        target: replacement.target.clone(),
        workflow: replacement.workflow.clone(),
        workflow_source: replacement.workflow_source.clone(),
        triggers: Vec::new(),
    };
    Ok((stored, replacement))
}

fn optional_git(
    row: &sqlx::postgres::PgRow,
    prefix: &str,
) -> Result<Option<GitTarget>, StoreError> {
    let repo: Option<String> = row
        .try_get(format!("{prefix}_repository").as_str())
        .map_err(|_| StoreError::Database)?;
    repo.map(|repo| {
        Ok(GitTarget {
            repo,
            branch: row
                .try_get(format!("{prefix}_branch").as_str())
                .map_err(|_| StoreError::Database)?,
            tag: row
                .try_get(format!("{prefix}_tag").as_str())
                .map_err(|_| StoreError::Database)?,
            sha: row
                .try_get(format!("{prefix}_sha").as_str())
                .map_err(|_| StoreError::Database)?,
        })
    })
    .transpose()
}

fn git_target(target: &RunTarget) -> Result<&GitTarget, StoreError> {
    match target {
        RunTarget::Git(target) => Ok(target),
        _ => Err(StoreError::InvalidStored(
            "automation target is not Git-backed".to_owned(),
        )),
    }
}

fn decode_run(row: &sqlx::postgres::PgRow) -> Result<AutomationRun, StoreError> {
    let context: Option<Value> = row.try_get("context").map_err(|_| StoreError::Database)?;
    let goal = context
        .as_ref()
        .and_then(|context| context.get("goal"))
        .and_then(|goal| match goal {
            Value::String(goal) => Some(goal.clone()),
            Value::Object(goal) => goal.get("value").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        })
        .unwrap_or_default();
    let children = row
        .try_get::<i64, _>("children")
        .map_err(|_| StoreError::Database)?;
    Ok(AutomationRun {
        id: row.try_get("run_id").map_err(|_| StoreError::Database)?,
        parent_id: row
            .try_get("parent_run")
            .map_err(|_| StoreError::Database)?,
        title: row.try_get("title").map_err(|_| StoreError::Database)?,
        goal,
        workflow: row.try_get("workflow").map_err(|_| StoreError::Database)?,
        context,
        labels: row.try_get("labels").map_err(|_| StoreError::Database)?,
        status: row.try_get("status").map_err(|_| StoreError::Database)?,
        archived_at: row
            .try_get("archived_at")
            .map_err(|_| StoreError::Database)?,
        created_at: row
            .try_get("created_at")
            .map_err(|_| StoreError::Database)?,
        started_at: row
            .try_get("started_at")
            .map_err(|_| StoreError::Database)?,
        completed_at: row
            .try_get("completed_at")
            .map_err(|_| StoreError::Database)?,
        children: u64::try_from(children).map_err(|_| StoreError::Database)?,
        automation_id: row
            .try_get("automation_id")
            .map_err(|_| StoreError::Database)?,
        automation_name: row
            .try_get("automation_name")
            .map_err(|_| StoreError::Database)?,
        trigger_id: row
            .try_get("trigger_id")
            .map_err(|_| StoreError::Database)?,
        workflow_source: row
            .try_get("workflow_source_json")
            .map_err(|_| StoreError::Database)?,
        provenance_repository: row
            .try_get("provenance_repository")
            .map_err(|_| StoreError::Database)?,
    })
}

fn repository_origin_url(context: Option<&Value>) -> Option<String> {
    context
        .and_then(|context| {
            context
                .get("repository_origin_url")
                .or_else(|| context.get("origin_url"))
        })
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
pub(super) fn repository_name_for_test(origin: &str) -> Option<String> {
    repository_name(origin)
}

fn repository_name(origin: &str) -> Option<String> {
    let owned;
    let path = if let Some(path) = origin
        .strip_prefix("git@")
        .and_then(|remote| remote.split_once(':').map(|(_, path)| path))
    {
        path
    } else {
        owned = url::Url::parse(origin).ok()?;
        owned.path()
    };
    repository_name_from_path(path.trim_matches('/')).map(str::to_owned)
}

fn repository_name_from_path(path: &str) -> Option<&str> {
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut segments = path.rsplit('/').filter(|segment| !segment.is_empty());
    let repository = segments.next()?;
    let Some(owner) = segments.next() else {
        return Some(repository);
    };
    let start = path.len().checked_sub(owner.len() + repository.len() + 1)?;
    path.get(start..)
}

fn repository(context: Option<&Value>) -> Value {
    let Some(origin) = repository_origin_url(context).filter(|origin| !origin.trim().is_empty())
    else {
        return Value::Null;
    };
    let github = [
        "git@github.com:",
        "https://github.com/",
        "http://github.com/",
        "ssh://git@github.com/",
    ]
    .iter()
    .any(|prefix| origin.starts_with(prefix));
    json!({
        "name": repository_name(&origin).unwrap_or_else(|| "unknown".to_owned()),
        "origin_url": origin,
        "provider": if github { "github" } else { "git" },
    })
}

fn lifecycle_status(value: &str) -> Result<Value, StoreError> {
    match value {
        "running" => Ok(json!({"kind": "running"})),
        "success" => Ok(json!({"kind": "succeeded", "reason": "completed"})),
        "failed" => Ok(json!({"kind": "failed", "reason": "workflow_error"})),
        "cancelled" => Ok(json!({"kind": "failed", "reason": "cancelled"})),
        "halted" => Ok(json!({"kind": "failed", "reason": "terminated"})),
        _ => Err(StoreError::Database),
    }
}

pub fn run_json(run: &AutomationRun) -> Result<Value, StoreError> {
    let id = scarlett_runtime::api_runs::uuid_to_ulid(run.id).to_string();
    let elapsed = run.started_at.map(|started_at| {
        run.completed_at
            .unwrap_or_else(Utc::now)
            .signed_duration_since(started_at)
            .num_milliseconds()
            .max(0) as u64
    });
    let status = lifecycle_status(&run.status)?;
    let timing = elapsed.map(|wall_time_ms| {
        json!({
            "wall_time_ms": wall_time_ms,
            "inference_time_ms": 0,
            "tool_time_ms": 0,
            "active_time_ms": 0,
        })
    });
    let mut body = json!({
        "id": id,
        "children_count": run.children,
        "title": run.title,
        "goal": run.goal,
        "workflow": {
            "slug": run.workflow,
            "name": run.workflow,
            "graph_name": Value::Null,
            "node_count": 0,
            "edge_count": 0,
        },
        "automation": {
            "id": run.automation_id,
            "name": run.automation_name,
            "trigger_id": run.trigger_id,
            "workflow_source": run.workflow_source,
        },
        "repository": run.provenance_repository.as_deref().map_or_else(
            || repository(run.context.as_ref()),
            |origin| repository(Some(&json!({"repository_origin_url": origin}))),
        ),
        "created_by": {"kind": "system", "system_kind": "engine"},
        "origin": {"kind": "api"},
        "labels": run.labels,
        "lifecycle": {
            "status": status,
            "approval": Value::Null,
            "pending_control": Value::Null,
            "queue_position": Value::Null,
            "error": Value::Null,
            "archived": run.archived_at.is_some(),
            "archived_at": run.archived_at,
        },
        "sandbox": Value::Null,
        "models": [],
        "source_directory": Value::Null,
        "timestamps": {
            "created_at": run.created_at,
            "started_at": run.started_at,
            "last_event_at": Value::Null,
            "completed_at": run.completed_at,
        },
        "timing": timing,
        "usage": {"tokens": {}},
        "size": "XS",
        "ask_run_api": {
            "available": false,
            "unavailable_reason": "no_sandbox",
            "default_model": Value::Null,
        },
        "diff": Value::Null,
        "pull_request": Value::Null,
        "current_question": Value::Null,
        "superseded_by": Value::Null,
        "retried_from": Value::Null,
        "links": {"web": Value::Null},
    });
    if let (Some(parent), Some(map)) = (run.parent_id, body.as_object_mut()) {
        map.insert(
            "parent_id".to_owned(),
            json!(scarlett_runtime::api_runs::uuid_to_ulid(parent).to_string()),
        );
    }
    Ok(body)
}
