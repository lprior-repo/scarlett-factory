use async_trait::async_trait;
use serde_json::{Map, Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};

use crate::domain::*;
use crate::events::{TaskNotification, apply_notification_time};
use crate::memory::{snapshot_event, task_event};
use crate::ports::*;

const SCHEDULE_COLUMNS: &str = "id, org_id, project_id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, metadata, created_at, updated_at, run_at, end_at, claim_id, claimed_at";
const TRIGGER_COLUMNS: &str = "id, claim_id, schedule_id, org_id, project_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata";
const TASK_COLUMNS: &str = "id, org_id, project_id, status, tool_name, tool_call_id, args, agent_id, thread_id, resource_id, run_id, result, error, retry_count, max_retries, timeout_ms, suspend_payload, resume_data, metadata, (EXTRACT(EPOCH FROM COALESCE(\"createdAtZ\" AT TIME ZONE 'UTC', \"createdAt\")) * 1000)::bigint AS created_ms, (EXTRACT(EPOCH FROM COALESCE(\"startedAtZ\" AT TIME ZONE 'UTC', \"startedAt\")) * 1000)::bigint AS started_ms, (EXTRACT(EPOCH FROM COALESCE(\"completedAtZ\" AT TIME ZONE 'UTC', \"completedAt\")) * 1000)::bigint AS completed_ms, (EXTRACT(EPOCH FROM COALESCE(\"suspendedAtZ\" AT TIME ZONE 'UTC', \"suspendedAt\")) * 1000)::bigint AS suspended_ms";
const RESUME_TOKEN_KEY: &str = "_scarlett_resume_token";

fn physical_prefix(org: &str, project: uuid::Uuid) -> String {
    let mut org_hex = String::with_capacity(org.len() * 2);
    for byte in org.as_bytes() {
        use std::fmt::Write as _;
        write!(org_hex, "{byte:02x}").expect("writing to a string cannot fail");
    }
    format!("ma18:{org_hex}:{}:", project.simple())
}

fn physical_id(scope: &ProjectScope, id: &str) -> String {
    format!("{}{id}", physical_prefix(&scope.org, scope.project))
}

fn external_id(org: &str, project: uuid::Uuid, id: String) -> Result<String, PortError> {
    id.strip_prefix(&physical_prefix(org, project))
        .map(str::to_owned)
        .ok_or_else(|| {
            PortError::Internal("stored row id does not match its org/project scope".to_owned())
        })
}

fn sql_external_schedule_id(alias: &str) -> String {
    format!(
        "substr({alias}.id, length('ma18:' || encode(convert_to({alias}.org_id, 'UTF8'), 'hex') || ':' || replace({alias}.project_id::text, '-', '') || ':') + 1)"
    )
}

#[derive(Clone)]
pub struct PostgresStore {
    pool: PgPool,
}

impl PostgresStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn event(
        &self,
        scope: &ProjectScope,
        notification: &TaskNotification,
    ) -> Result<Option<Value>, PortError> {
        let row = sqlx::query(&format!("SELECT {TASK_COLUMNS} FROM public.scarlett_background_tasks WHERE org_id = $1 AND project_id = $2 AND id = $3"))
            .bind(&scope.org)
            .bind(scope.project)
            .bind(physical_id(scope, &notification.task_id))
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let task = task_row(&row)?;
        if !notification_matches(&notification.kind, task.status.as_str()) {
            return Ok(None);
        }
        let mut event = task_event(&task, &notification.kind);
        apply_notification_time(&mut event, notification);
        Ok(Some(event))
    }
}

fn notification_matches(kind: &str, status: &str) -> bool {
    match kind {
        "background-task-running" | "background-task-resumed" => status == "running",
        "background-task-completed" => status == "completed",
        "background-task-failed" => matches!(status, "failed" | "timed_out"),
        "background-task-cancelled" => status == "cancelled",
        "background-task-suspended" => status == "suspended",
        _ => false,
    }
}

fn internal(error: sqlx::Error) -> PortError {
    PortError::Internal(error.to_string())
}

fn decode(error: impl std::fmt::Display) -> PortError {
    PortError::Internal(error.to_string())
}

fn string<'a>(value: &'a Value, key: &str) -> Result<&'a str, PortError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| PortError::Internal(format!("schedule target field {key} is not a string")))
}

fn optional_string(value: &Value, key: &str) -> Result<Option<String>, PortError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(PortError::Internal(format!(
            "schedule target field {key} is not a string"
        ))),
    }
}

fn optional_value(value: &Value, key: &str) -> Option<Value> {
    value.get(key).filter(|value| !value.is_null()).cloned()
}

fn optional_attributes(value: Option<&Value>) -> Result<Option<Attributes>, PortError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| PortError::Internal("schedule attributes are not an object".to_owned()))?;
    Ok(Some(Attributes(
        object
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    )))
}

fn decode_target(value: Value) -> Result<Target, PortError> {
    match value.get("type").and_then(Value::as_str) {
        Some("workflow") => Ok(Target::Workflow(WorkflowTarget {
            workflow_id: string(&value, "workflowId")?.to_owned(),
            input_data: optional_value(&value, "inputData"),
            initial_state: optional_value(&value, "initialState"),
            request_context: optional_value(&value, "requestContext"),
            resource_id: optional_string(&value, "resourceId")?,
        })),
        Some("agent") | Some("heartbeat") => {
            let signal_type = optional_string(&value, "signalType")?
                .map(|value| {
                    SignalType::parse(&value).ok_or_else(|| {
                        PortError::Internal("unknown schedule signal type".to_owned())
                    })
                })
                .transpose()?;
            let if_active = match value.get("ifActive").filter(|value| !value.is_null()) {
                Some(active) => {
                    let behavior = optional_string(active, "behavior")?
                        .map(|value| {
                            ActiveBehavior::parse(&value).ok_or_else(|| {
                                PortError::Internal("unknown active behavior".to_owned())
                            })
                        })
                        .transpose()?;
                    Some(IfActive {
                        behavior,
                        attributes: optional_attributes(active.get("attributes"))?,
                    })
                }
                None => None,
            };
            let if_idle = match value.get("ifIdle").filter(|value| !value.is_null()) {
                Some(idle) => {
                    let behavior = optional_string(idle, "behavior")?
                        .map(|value| {
                            IdleBehavior::parse(&value).ok_or_else(|| {
                                PortError::Internal("unknown idle behavior".to_owned())
                            })
                        })
                        .transpose()?;
                    Some(IfIdle {
                        behavior,
                        attributes: optional_attributes(idle.get("attributes"))?,
                        stream_options: optional_value(idle, "streamOptions"),
                        require_claimed_owner: idle
                            .get("requireClaimedOwner")
                            .and_then(Value::as_bool),
                    })
                }
                None => None,
            };
            Ok(Target::Agent(AgentTarget {
                agent_id: string(&value, "agentId")?.to_owned(),
                prompt: string(&value, "prompt")?.to_owned(),
                name: optional_string(&value, "name")?,
                thread_id: optional_string(&value, "threadId")?,
                resource_id: optional_string(&value, "resourceId")?,
                signal_type,
                tag_name: optional_string(&value, "tagName")?,
                attributes: optional_attributes(value.get("attributes"))?,
                if_active,
                if_idle,
                provider_options: optional_value(&value, "providerOptions"),
            }))
        }
        _ => Err(PortError::Internal(
            "unknown schedule target type".to_owned(),
        )),
    }
}

fn insert_present(target: &mut Map<String, Value>, key: &str, value: Option<&Value>) {
    if let Some(value) = value.filter(|value| !value.is_null()) {
        target.insert(key.to_owned(), value.clone());
    }
}

fn insert_string(target: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        target.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

fn attributes_value(attributes: &Option<Attributes>) -> Option<Value> {
    attributes.as_ref().map(|attributes| {
        Value::Object(
            attributes
                .0
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        )
    })
}

fn encode_target(target: &Target) -> Value {
    let mut output = Map::new();
    match target {
        Target::Workflow(target) => {
            output.insert("type".to_owned(), json!("workflow"));
            output.insert("workflowId".to_owned(), json!(target.workflow_id));
            insert_present(&mut output, "inputData", target.input_data.as_ref());
            insert_present(&mut output, "initialState", target.initial_state.as_ref());
            insert_present(
                &mut output,
                "requestContext",
                target.request_context.as_ref(),
            );
            insert_string(&mut output, "resourceId", target.resource_id.as_deref());
        }
        Target::Agent(target) => {
            output.insert("type".to_owned(), json!("agent"));
            output.insert("agentId".to_owned(), json!(target.agent_id));
            output.insert("prompt".to_owned(), json!(target.prompt));
            insert_string(&mut output, "name", target.name.as_deref());
            insert_string(&mut output, "threadId", target.thread_id.as_deref());
            insert_string(&mut output, "resourceId", target.resource_id.as_deref());
            insert_string(
                &mut output,
                "signalType",
                target.signal_type.map(SignalType::as_str),
            );
            insert_string(&mut output, "tagName", target.tag_name.as_deref());
            insert_present(
                &mut output,
                "attributes",
                attributes_value(&target.attributes).as_ref(),
            );
            if let Some(active) = &target.if_active {
                let mut value = Map::new();
                insert_string(
                    &mut value,
                    "behavior",
                    active.behavior.map(ActiveBehavior::as_str),
                );
                insert_present(
                    &mut value,
                    "attributes",
                    attributes_value(&active.attributes).as_ref(),
                );
                output.insert("ifActive".to_owned(), Value::Object(value));
            }
            if let Some(idle) = &target.if_idle {
                let mut value = Map::new();
                insert_string(
                    &mut value,
                    "behavior",
                    idle.behavior.map(IdleBehavior::as_str),
                );
                insert_present(
                    &mut value,
                    "attributes",
                    attributes_value(&idle.attributes).as_ref(),
                );
                insert_present(&mut value, "streamOptions", idle.stream_options.as_ref());
                if let Some(required) = idle.require_claimed_owner {
                    value.insert("requireClaimedOwner".to_owned(), json!(required));
                }
                output.insert("ifIdle".to_owned(), Value::Object(value));
            }
            insert_present(
                &mut output,
                "providerOptions",
                target.provider_options.as_ref(),
            );
        }
    }
    Value::Object(output)
}

fn schedule_row(row: &sqlx::postgres::PgRow) -> Result<Schedule, PortError> {
    let org: String = row.try_get("org_id").map_err(internal)?;
    let project: uuid::Uuid = row.try_get("project_id").map_err(internal)?;
    let target: Value = row.try_get("target").map_err(internal)?;
    let cron: String = row.try_get("cron").map_err(internal)?;
    let run_at: Option<i64> = row.try_get("run_at").map_err(internal)?;
    let status: String = row.try_get("status").map_err(internal)?;
    Ok(Schedule {
        id: external_id(&org, project, row.try_get("id").map_err(internal)?)?,
        org,
        project,
        target: decode_target(target)?,
        timing: match run_at {
            Some(run_at) => Timing::RunAt(run_at),
            None => Timing::Cron(cron),
        },
        end_at: row.try_get("end_at").map_err(internal)?,
        timezone: row.try_get("timezone").map_err(internal)?,
        status: Status::parse(&status)
            .ok_or_else(|| PortError::Internal("unknown schedule status".to_owned()))?,
        next_fire_at: row.try_get("next_fire_at").map_err(internal)?,
        last_fire_at: row.try_get("last_fire_at").map_err(internal)?,
        last_run_id: row.try_get("last_run_id").map_err(internal)?,
        metadata: row.try_get("metadata").map_err(internal)?,
        created_at: row.try_get("created_at").map_err(internal)?,
        updated_at: row.try_get("updated_at").map_err(internal)?,
        claim_id: row.try_get("claim_id").map_err(internal)?,
        claimed_at: row.try_get("claimed_at").map_err(internal)?,
    })
}

fn trigger_row(row: &sqlx::postgres::PgRow) -> Result<Trigger, PortError> {
    let outcome: String = row.try_get("outcome").map_err(internal)?;
    let kind: Option<String> = row.try_get("trigger_kind").map_err(internal)?;
    let org: String = row.try_get("org_id").map_err(internal)?;
    let project: uuid::Uuid = row.try_get("project_id").map_err(internal)?;
    let parent_trigger_id: Option<String> = row.try_get("parent_trigger_id").map_err(internal)?;
    Ok(Trigger {
        id: external_id(&org, project, row.try_get("id").map_err(internal)?)?,
        claim_id: row
            .try_get::<Option<String>, _>("claim_id")
            .map_err(internal)?
            .unwrap_or_default(),
        schedule_id: external_id(&org, project, row.try_get("schedule_id").map_err(internal)?)?,
        org: org.clone(),
        project,
        run_id: row.try_get("run_id").map_err(internal)?,
        scheduled_fire_at: row.try_get("scheduled_fire_at").map_err(internal)?,
        actual_fire_at: row.try_get("actual_fire_at").map_err(internal)?,
        outcome: TriggerOutcome::parse(&outcome)
            .ok_or_else(|| PortError::Internal("unknown trigger outcome".to_owned()))?,
        error: row.try_get("error").map_err(internal)?,
        trigger_kind: kind
            .map(|kind| {
                TriggerKind::parse(&kind)
                    .ok_or_else(|| PortError::Internal("unknown trigger kind".to_owned()))
            })
            .transpose()?,
        parent_trigger_id: parent_trigger_id
            .map(|id| external_id(&org, project, id))
            .transpose()?,
        metadata: row.try_get("metadata").map_err(internal)?,
    })
}

fn task_row(row: &sqlx::postgres::PgRow) -> Result<BackgroundTask, PortError> {
    let status: String = row.try_get("status").map_err(internal)?;
    let metadata: Option<Value> = row.try_get("metadata").map_err(internal)?;
    let resume_token = match metadata
        .as_ref()
        .and_then(|metadata| metadata.get(RESUME_TOKEN_KEY))
    {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => Some(Some(value.as_i64().ok_or_else(|| {
            PortError::Internal("background task resume token is not an integer".to_owned())
        })?)),
    };
    let org: String = row.try_get("org_id").map_err(internal)?;
    let project: uuid::Uuid = row.try_get("project_id").map_err(internal)?;
    Ok(BackgroundTask {
        id: external_id(&org, project, row.try_get("id").map_err(internal)?)?,
        org,
        project,
        status: BackgroundStatus::parse(&status)
            .ok_or_else(|| PortError::Internal("unknown background task status".to_owned()))?,
        tool_name: row.try_get("tool_name").map_err(internal)?,
        tool_call_id: row.try_get("tool_call_id").map_err(internal)?,
        args: row.try_get("args").map_err(internal)?,
        agent_id: row.try_get("agent_id").map_err(internal)?,
        thread_id: row.try_get("thread_id").map_err(internal)?,
        resource_id: row.try_get("resource_id").map_err(internal)?,
        run_id: row.try_get("run_id").map_err(internal)?,
        result: row.try_get("result").map_err(internal)?,
        error: row.try_get("error").map_err(internal)?,
        created_at: row.try_get("created_ms").map_err(internal)?,
        started_at: row.try_get("started_ms").map_err(internal)?,
        completed_at: row.try_get("completed_ms").map_err(internal)?,
        retry_count: row.try_get("retry_count").map_err(internal)?,
        max_retries: row.try_get("max_retries").map_err(internal)?,
        timeout_ms: row.try_get("timeout_ms").map_err(internal)?,
        suspend_payload: row.try_get("suspend_payload").map_err(internal)?,
        suspended_at: row.try_get("suspended_ms").map_err(internal)?,
        resume_data: row.try_get("resume_data").map_err(internal)?,
        resume_token,
    })
}

fn task_date_column(column: TaskDateColumn) -> &'static str {
    match column {
        TaskDateColumn::CreatedAt => "COALESCE(\"createdAtZ\" AT TIME ZONE 'UTC', \"createdAt\")",
        TaskDateColumn::StartedAt => "COALESCE(\"startedAtZ\" AT TIME ZONE 'UTC', \"startedAt\")",
        TaskDateColumn::SuspendedAt => {
            "COALESCE(\"suspendedAtZ\" AT TIME ZONE 'UTC', \"suspendedAt\")"
        }
        TaskDateColumn::CompletedAt => {
            "COALESCE(\"completedAtZ\" AT TIME ZONE 'UTC', \"completedAt\")"
        }
    }
}

fn push_task_filters<'a>(
    query: &mut QueryBuilder<'a, Postgres>,
    scope: &'a ProjectScope,
    filter: &'a TaskFilter,
) -> Result<(), PortError> {
    query.push(" WHERE org_id = ").push_bind(scope.org.clone());
    query.push(" AND project_id = ").push_bind(scope.project);
    if let Some(id) = &filter.task_id {
        query.push(" AND id = ").push_bind(physical_id(scope, id));
    }
    for (condition, value) in [
        ("agent_id", filter.agent_id.as_ref()),
        ("run_id", filter.run_id.as_ref()),
        ("thread_id", filter.thread_id.as_ref()),
        ("resource_id", filter.resource_id.as_ref()),
        ("tool_name", filter.tool_name.as_ref()),
        ("tool_call_id", filter.tool_call_id.as_ref()),
    ] {
        if let Some(value) = value {
            query
                .push(" AND ")
                .push(condition)
                .push(" = ")
                .push_bind(value.clone());
        }
    }
    if let Some(status) = filter.status {
        query.push(" AND status = ").push_bind(status.as_str());
    }
    let date = task_date_column(filter.date_filter_by);
    if let Some(from) = filter.from_date {
        query
            .push(" AND ")
            .push(date)
            .push(" >= (to_timestamp(")
            .push_bind(from)
            .push("::double precision / 1000.0) AT TIME ZONE 'UTC')");
    }
    if let Some(to) = filter.to_date {
        query
            .push(" AND ")
            .push(date)
            .push(" < (to_timestamp(")
            .push_bind(to)
            .push("::double precision / 1000.0) AT TIME ZONE 'UTC')");
    }
    Ok(())
}

#[async_trait]
impl ScheduleStore for PostgresStore {
    async fn list(
        &self,
        scope: &ProjectScope,
        filter: &ScheduleFilter,
    ) -> Result<Vec<Schedule>, PortError> {
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(SCHEDULE_COLUMNS)
            .push(" FROM public.scarlett_schedules WHERE org_id = ")
            .push_bind(scope.org.clone());
        query.push(" AND project_id = ").push_bind(scope.project);
        if let Some(status) = filter.status {
            query.push(" AND status = ").push_bind(status.as_str());
        } else {
            query.push(" AND status <> 'completed'");
        }
        if let Some(id) = &filter.agent_id {
            query
                .push(" AND target->>'type' IN ('agent','heartbeat') AND target->>'agentId' = ")
                .push_bind(id.clone());
        }
        if let Some(id) = &filter.workflow_id {
            query
                .push(" AND target->>'type' = 'workflow' AND target->>'workflowId' = ")
                .push_bind(id.clone());
        }
        if let Some(id) = &filter.thread_id {
            query
                .push(" AND target->>'threadId' = ")
                .push_bind(id.clone());
        }
        if let Some(id) = &filter.resource_id {
            query
                .push(" AND target->>'resourceId' = ")
                .push_bind(id.clone());
        }
        if let Some(name) = &filter.name {
            query
                .push(" AND target->>'name' = ")
                .push_bind(name.clone());
        }
        query.push(" ORDER BY created_at ASC, id ASC");
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        rows.iter().map(schedule_row).collect()
    }

    async fn get(&self, scope: &ProjectScope, id: &str) -> Result<Option<Schedule>, PortError> {
        let row = sqlx::query(&format!("SELECT {SCHEDULE_COLUMNS} FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND id = $3"))
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, id)).fetch_optional(&self.pool).await.map_err(internal)?;
        row.as_ref().map(schedule_row).transpose()
    }

    async fn insert(
        &self,
        scope: &ProjectScope,
        schedule: Schedule,
    ) -> Result<Schedule, PortError> {
        if schedule.org != scope.org || schedule.project != scope.project {
            return Err(PortError::Forbidden(
                "schedule scope does not match the requested project".to_owned(),
            ));
        }
        let cron = match &schedule.timing {
            Timing::Cron(cron) => cron.as_str(),
            Timing::RunAt(_) => "",
        };
        let run_at = match schedule.timing {
            Timing::RunAt(run_at) => Some(run_at),
            Timing::Cron(_) => None,
        };
        let result = sqlx::query("INSERT INTO public.scarlett_schedules (id, org_id, project_id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, metadata, created_at, updated_at, run_at, end_at, claim_id, claimed_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) ON CONFLICT (org_id, project_id, id) DO NOTHING")
            .bind(physical_id(scope, &schedule.id)).bind(&scope.org).bind(scope.project).bind(encode_target(&schedule.target)).bind(cron).bind(&schedule.timezone).bind(schedule.status.as_str()).bind(schedule.next_fire_at).bind(schedule.last_fire_at).bind(&schedule.last_run_id).bind(&schedule.metadata).bind(schedule.created_at).bind(schedule.updated_at).bind(run_at).bind(schedule.end_at).bind(&schedule.claim_id).bind(schedule.claimed_at)
            .execute(&self.pool).await.map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(PortError::Conflict(format!(
                "schedules.create: a schedule with id \"{}\" already exists. Use update() to modify it or choose a different id.",
                schedule.id
            )));
        }
        Ok(schedule)
    }

    async fn update(
        &self,
        scope: &ProjectScope,
        schedule: Schedule,
    ) -> Result<Schedule, PortError> {
        if schedule.org != scope.org || schedule.project != scope.project {
            return Err(PortError::Forbidden(
                "schedule scope does not match the requested project".to_owned(),
            ));
        }
        let cron = match &schedule.timing {
            Timing::Cron(cron) => cron.as_str(),
            Timing::RunAt(_) => "",
        };
        let run_at = match schedule.timing {
            Timing::RunAt(run_at) => Some(run_at),
            Timing::Cron(_) => None,
        };
        let result = sqlx::query("UPDATE public.scarlett_schedules SET target = $4, cron = $5, timezone = $6, status = $7, next_fire_at = $8, last_fire_at = $9, last_run_id = $10, metadata = $11, updated_at = $12, run_at = $13, end_at = $14, claim_id = $15, claimed_at = $16 WHERE org_id = $1 AND project_id = $2 AND id = $3")
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, &schedule.id)).bind(encode_target(&schedule.target)).bind(cron).bind(&schedule.timezone).bind(schedule.status.as_str()).bind(schedule.next_fire_at).bind(schedule.last_fire_at).bind(&schedule.last_run_id).bind(&schedule.metadata).bind(schedule.updated_at).bind(run_at).bind(schedule.end_at).bind(&schedule.claim_id).bind(schedule.claimed_at)
            .execute(&self.pool).await.map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(PortError::NotFound("Schedule not found".to_owned()));
        }
        Ok(schedule)
    }

    async fn delete(&self, scope: &ProjectScope, id: &str) -> Result<bool, PortError> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let deleted = sqlx::query("DELETE FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND id = $3")
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, id)).execute(&mut *tx).await.map_err(internal)?.rows_affected() != 0;
        if deleted {
            sqlx::query("DELETE FROM public.scarlett_schedule_triggers WHERE org_id = $1 AND project_id = $2 AND schedule_id = $3")
                .bind(&scope.org).bind(scope.project).bind(physical_id(scope, id)).execute(&mut *tx).await.map_err(internal)?;
        }
        tx.commit().await.map_err(internal)?;
        Ok(deleted)
    }

    async fn list_triggers(
        &self,
        scope: &ProjectScope,
        schedule_id: &str,
        filter: &TriggerFilter,
    ) -> Result<Vec<Trigger>, PortError> {
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(TRIGGER_COLUMNS)
            .push(" FROM public.scarlett_schedule_triggers WHERE org_id = ")
            .push_bind(scope.org.clone());
        query
            .push(" AND project_id = ")
            .push_bind(scope.project)
            .push(" AND schedule_id = ")
            .push_bind(physical_id(scope, schedule_id));
        if let Some(from) = filter.from_actual_fire_at {
            query.push(" AND actual_fire_at >= ").push_bind(from);
        }
        if let Some(to) = filter.to_actual_fire_at {
            query.push(" AND actual_fire_at < ").push_bind(to);
        }
        query.push(" ORDER BY actual_fire_at DESC, id DESC");
        if let Some(limit) = filter.limit {
            query.push(" LIMIT ").push_bind(i64::from(limit));
        }
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        rows.iter().map(trigger_row).collect()
    }

    async fn claim_due(
        &self,
        scope: &ProjectScope,
        now: i64,
        limit: u32,
        lease_ms: i64,
    ) -> Result<Vec<(Schedule, Fire)>, PortError> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let rows = sqlx::query("WITH due AS (SELECT id FROM public.scarlett_schedules AS s WHERE org_id = $1 AND project_id = $2 AND status = 'active' AND next_fire_at <= $3 AND (claimed_at IS NULL OR claimed_at + $4 <= $3) AND NOT EXISTS (SELECT 1 FROM public.scarlett_schedule_triggers t WHERE t.org_id = s.org_id AND t.project_id = s.project_id AND t.schedule_id = s.id AND t.claim_id = 'claim_' || s.project_id || '_' || s.id || '_' || s.next_fire_at) ORDER BY next_fire_at ASC, id ASC LIMIT $5 FOR UPDATE SKIP LOCKED) UPDATE public.scarlett_schedules AS schedule SET claim_id = 'claim_' || schedule.project_id || '_' || schedule.id || '_' || schedule.next_fire_at, claimed_at = $3 FROM due WHERE schedule.org_id = $1 AND schedule.project_id = $2 AND schedule.id = due.id RETURNING schedule.id, schedule.org_id, schedule.project_id, schedule.target, schedule.cron, schedule.timezone, schedule.status, schedule.next_fire_at, schedule.last_fire_at, schedule.last_run_id, schedule.metadata, schedule.created_at, schedule.updated_at, schedule.run_at, schedule.end_at, schedule.claim_id, schedule.claimed_at")
            .bind(&scope.org).bind(scope.project).bind(now).bind(lease_ms).bind(i64::from(limit)).fetch_all(&mut *tx).await.map_err(internal)?;
        let mut claimed = Vec::with_capacity(rows.len());
        for row in &rows {
            let schedule = schedule_row(row)?;
            let fire = Fire {
                schedule_id: schedule.id.clone(),
                claim_id: schedule.claim_id.clone().ok_or_else(|| {
                    PortError::Internal("claimed schedule has no claim id".to_owned())
                })?,
                scheduled_fire_at: schedule.next_fire_at,
                trigger_kind: TriggerKind::ScheduleFire,
            };
            claimed.push((schedule, fire));
        }
        tx.commit().await.map_err(internal)?;
        Ok(claimed)
    }

    async fn claim_manual(
        &self,
        scope: &ProjectScope,
        expected: &Schedule,
        fire: &Fire,
        now: i64,
        lease_ms: i64,
    ) -> Result<Schedule, PortError> {
        let row = sqlx::query("UPDATE public.scarlett_schedules AS s SET claim_id = $6, claimed_at = $7 WHERE org_id = $1 AND project_id = $2 AND id = $3 AND updated_at = $4 AND next_fire_at = $5 AND claim_id IS NOT DISTINCT FROM $8 AND claimed_at IS NOT DISTINCT FROM $9 AND (claimed_at IS NULL OR claimed_at + $10 <= $7) AND NOT EXISTS (SELECT 1 FROM public.scarlett_schedule_triggers t WHERE t.org_id = s.org_id AND t.project_id = s.project_id AND t.schedule_id = s.id AND t.claim_id = s.claim_id) RETURNING id, org_id, project_id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, metadata, created_at, updated_at, run_at, end_at, claim_id, claimed_at")
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, &expected.id)).bind(expected.updated_at).bind(expected.next_fire_at).bind(&fire.claim_id).bind(now).bind(&expected.claim_id).bind(expected.claimed_at).bind(lease_ms)
            .fetch_optional(&self.pool).await.map_err(internal)?;
        match row {
            Some(row) => schedule_row(&row),
            None => {
                let exists = sqlx::query("SELECT 1 FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND id = $3")
                    .bind(&scope.org).bind(scope.project).bind(physical_id(scope, &expected.id)).fetch_optional(&self.pool).await.map_err(internal)?;
                if exists.is_none() {
                    Err(PortError::NotFound("Schedule not found".to_owned()))
                } else {
                    Err(PortError::Conflict(
                        "Schedule claim conflicts with its current state".to_owned(),
                    ))
                }
            }
        }
    }

    async fn resume(
        &self,
        scope: &ProjectScope,
        expected: &Schedule,
        resumed: &Schedule,
    ) -> Result<Schedule, PortError> {
        let cron = match &resumed.timing {
            Timing::Cron(cron) => cron.as_str(),
            Timing::RunAt(_) => "",
        };
        let run_at = match resumed.timing {
            Timing::RunAt(run_at) => Some(run_at),
            Timing::Cron(_) => None,
        };
        let row = sqlx::query("UPDATE public.scarlett_schedules SET target = $7, cron = $8, timezone = $9, status = $10, next_fire_at = $11, last_fire_at = $12, last_run_id = $13, metadata = $14, updated_at = $15, run_at = $16, end_at = $17, claim_id = $18, claimed_at = $19 WHERE org_id = $1 AND project_id = $2 AND id = $3 AND status = $4 AND claim_id IS NOT DISTINCT FROM $5 AND claimed_at IS NOT DISTINCT FROM $6 AND updated_at = $20 AND next_fire_at = $21 RETURNING id, org_id, project_id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id, metadata, created_at, updated_at, run_at, end_at, claim_id, claimed_at")
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, &expected.id)).bind(expected.status.as_str()).bind(&expected.claim_id).bind(expected.claimed_at).bind(encode_target(&resumed.target)).bind(cron).bind(&resumed.timezone).bind(resumed.status.as_str()).bind(resumed.next_fire_at).bind(&resumed.last_fire_at).bind(&resumed.last_run_id).bind(&resumed.metadata).bind(resumed.updated_at).bind(run_at).bind(resumed.end_at).bind(&resumed.claim_id).bind(resumed.claimed_at).bind(expected.updated_at).bind(expected.next_fire_at)
            .fetch_optional(&self.pool).await.map_err(internal)?;
        match row {
            Some(row) => schedule_row(&row),
            None => {
                let exists = sqlx::query("SELECT 1 FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND id = $3")
                    .bind(&scope.org).bind(scope.project).bind(physical_id(scope, &expected.id)).fetch_optional(&self.pool).await.map_err(internal)?;
                if exists.is_none() {
                    Err(PortError::NotFound("Schedule not found".to_owned()))
                } else {
                    Err(PortError::Conflict(
                        "Schedule claim conflicts with its current state".to_owned(),
                    ))
                }
            }
        }
    }

    async fn settle(
        &self,
        scope: &ProjectScope,
        claimed: &Schedule,
        settled: &Schedule,
        trigger: &Trigger,
    ) -> Result<bool, PortError> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let inserted = sqlx::query("INSERT INTO public.scarlett_schedule_triggers (id, claim_id, schedule_id, org_id, project_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT (org_id, project_id, schedule_id, claim_id) DO NOTHING")
            .bind(physical_id(scope, &trigger.id)).bind(&trigger.claim_id).bind(physical_id(scope, &trigger.schedule_id)).bind(&scope.org).bind(scope.project).bind(&trigger.run_id).bind(trigger.scheduled_fire_at).bind(trigger.actual_fire_at).bind(trigger.outcome.as_str()).bind(&trigger.error).bind(trigger.trigger_kind.map(TriggerKind::as_str)).bind(&trigger.parent_trigger_id).bind(&trigger.metadata)
            .execute(&mut *tx).await.map_err(internal)?.rows_affected();
        if inserted == 0 {
            tx.rollback().await.map_err(internal)?;
            return Ok(false);
        }
        let cron = match &settled.timing {
            Timing::Cron(cron) => cron.as_str(),
            Timing::RunAt(_) => "",
        };
        let run_at = match settled.timing {
            Timing::RunAt(run_at) => Some(run_at),
            Timing::Cron(_) => None,
        };
        let updated = sqlx::query("UPDATE public.scarlett_schedules SET target = $7, cron = $8, timezone = $9, status = $10, next_fire_at = $11, last_fire_at = $12, last_run_id = $13, metadata = $14, updated_at = $15, run_at = $16, end_at = $17, claim_id = $18, claimed_at = $19 WHERE org_id = $1 AND project_id = $2 AND id = $3 AND claim_id IS NOT DISTINCT FROM $4 AND claimed_at IS NOT DISTINCT FROM $5 AND next_fire_at = $6 AND updated_at = $20")
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, &claimed.id)).bind(&claimed.claim_id).bind(claimed.claimed_at).bind(claimed.next_fire_at).bind(encode_target(&settled.target)).bind(cron).bind(&settled.timezone).bind(settled.status.as_str()).bind(settled.next_fire_at).bind(settled.last_fire_at).bind(&settled.last_run_id).bind(&settled.metadata).bind(settled.updated_at).bind(run_at).bind(settled.end_at).bind(&settled.claim_id).bind(settled.claimed_at).bind(claimed.updated_at)
            .execute(&mut *tx).await.map_err(internal)?.rows_affected();
        if updated == 0 {
            tx.rollback().await.map_err(internal)?;
            return Ok(false);
        }
        tx.commit().await.map_err(internal)?;
        Ok(true)
    }
}

#[async_trait]
impl BackgroundTaskStore for PostgresStore {
    async fn list(&self, scope: &ProjectScope, filter: &TaskFilter) -> Result<TaskPage, PortError> {
        let mut count =
            QueryBuilder::<Postgres>::new("SELECT COUNT(*) FROM public.scarlett_background_tasks");
        push_task_filters(&mut count, scope, filter)?;
        let total: i64 = count
            .build()
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?
            .try_get(0)
            .map_err(internal)?;
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(TASK_COLUMNS)
            .push(" FROM public.scarlett_background_tasks");
        push_task_filters(&mut query, scope, filter)?;
        query
            .push(" ORDER BY ")
            .push(task_date_column(filter.order_by));
        query
            .push(if filter.descending { " DESC" } else { " ASC" })
            .push(", id ASC");
        if let Some(per_page) = filter.per_page {
            query.push(" LIMIT ").push_bind(i64::from(per_page));
            query
                .push(" OFFSET ")
                .push_bind(i64::from(filter.page.unwrap_or(0).saturating_mul(per_page)));
        }
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        Ok(TaskPage {
            tasks: rows.iter().map(task_row).collect::<Result<Vec<_>, _>>()?,
            total: u64::try_from(total).map_err(decode)?,
        })
    }

    async fn get(
        &self,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<Option<BackgroundTask>, PortError> {
        let row = sqlx::query(&format!("SELECT {TASK_COLUMNS} FROM public.scarlett_background_tasks WHERE org_id = $1 AND project_id = $2 AND id = $3"))
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, id)).fetch_optional(&self.pool).await.map_err(internal)?;
        row.as_ref().map(task_row).transpose()
    }

    async fn snapshot(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<Vec<Value>, PortError> {
        let task_filter = TaskFilter {
            task_id: filter.task_id.clone(),
            agent_id: filter.agent_id.clone(),
            run_id: filter.run_id.clone(),
            thread_id: filter.thread_id.clone(),
            resource_id: if filter.all_resources {
                None
            } else {
                filter.resource_id.clone()
            },
            ..TaskFilter::default()
        };
        let mut query = QueryBuilder::<Postgres>::new("SELECT ");
        query
            .push(TASK_COLUMNS)
            .push(" FROM public.scarlett_background_tasks");
        push_task_filters(&mut query, scope, &task_filter)?;
        query.push(" AND status IN ('running','suspended') ORDER BY \"createdAt\" ASC, id ASC");
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        rows.iter()
            .map(|row| task_row(row).map(|task| snapshot_event(&task)))
            .collect()
    }
}

fn resume_metadata(
    metadata: Option<Value>,
    token: std::option::Option<i64>,
) -> Result<Value, PortError> {
    let mut metadata = match metadata {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(metadata)) => metadata,
        Some(_) => {
            return Err(PortError::Internal(
                "background task metadata is not an object".to_owned(),
            ));
        }
    };
    metadata.insert(RESUME_TOKEN_KEY.to_owned(), json!(token));
    Ok(Value::Object(metadata))
}

#[derive(Clone)]
pub struct PostgresTaskRunner {
    pool: PgPool,
}

impl PostgresTaskRunner {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl BackgroundTaskRunner for PostgresTaskRunner {
    async fn resume(
        &self,
        scope: &ProjectScope,
        id: &str,
        resume_data: Value,
        suspended_at: Option<i64>,
    ) -> Result<BackgroundTask, PortError> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let row = sqlx::query(&format!("SELECT {TASK_COLUMNS} FROM public.scarlett_background_tasks WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE"))
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, id)).fetch_optional(&mut *tx).await.map_err(internal)?;
        let Some(row) = row else {
            tx.rollback().await.map_err(internal)?;
            return Err(PortError::NotFound("Background task not found".to_owned()));
        };
        let current = task_row(&row)?;
        let token = match (current.status, suspended_at) {
            (BackgroundStatus::Suspended, token) => token.or(current.suspended_at),
            (_, None) => match current.resume_token {
                Some(token) => token,
                None => suspended_at,
            },
            (_, token) => token,
        };
        if current.resume_token == Some(token) {
            tx.commit().await.map_err(internal)?;
            return Ok(current);
        }
        if current.status != BackgroundStatus::Suspended {
            tx.rollback().await.map_err(internal)?;
            return Err(PortError::Conflict(format!(
                "Background task is {}, not suspended",
                current.status.as_str()
            )));
        }
        if current.suspended_at != token {
            tx.rollback().await.map_err(internal)?;
            return Err(PortError::Conflict(
                "Background task suspension has changed since it was read".to_owned(),
            ));
        }
        let metadata = resume_metadata(row.try_get("metadata").map_err(internal)?, token)?;
        let row = sqlx::query(&format!("UPDATE public.scarlett_background_tasks SET status = 'running', \"startedAt\" = now(), \"startedAtZ\" = now(), \"suspendedAt\" = NULL, \"suspendedAtZ\" = NULL, suspend_payload = NULL, resume_data = $4, metadata = $5 WHERE org_id = $1 AND project_id = $2 AND id = $3 RETURNING {TASK_COLUMNS}"))
            .bind(&scope.org).bind(scope.project).bind(physical_id(scope, id)).bind(&resume_data).bind(metadata)
            .fetch_one(&mut *tx).await.map_err(internal)?;
        let task = task_row(&row)?;
        tx.commit().await.map_err(internal)?;
        Ok(task)
    }
}

#[async_trait]
impl RunSummaries for PostgresStore {
    async fn get(
        &self,
        scope: &ProjectScope,
        workflow_id: &str,
        run_id: &str,
    ) -> Result<Option<RunSummary>, PortError> {
        let schedule = sqlx::query("SELECT 1 FROM public.scarlett_schedule_triggers WHERE org_id = $1 AND project_id = $2 AND schedule_id IN (SELECT id FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND target->>'type' = 'workflow' AND target->>'workflowId' = $3) AND run_id = $4 LIMIT 1")
            .bind(&scope.org).bind(scope.project).bind(workflow_id).bind(run_id).fetch_optional(&self.pool).await.map_err(internal)?;
        if schedule.is_none() {
            return Ok(None);
        }
        let row = sqlx::query("SELECT status, header, (EXTRACT(EPOCH FROM COALESCE(\"createdAtZ\" AT TIME ZONE 'UTC', \"createdAt\")) * 1000)::bigint AS created_ms, (EXTRACT(EPOCH FROM COALESCE(\"updatedAtZ\" AT TIME ZONE 'UTC', \"updatedAt\")) * 1000)::bigint AS updated_ms FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
            .bind(workflow_id).bind(run_id).fetch_optional(&self.pool).await.map_err(internal)?;
        let Some(row) = row else { return Ok(None) };
        let status: String = row.try_get("status").map_err(internal)?;
        let header: Value = row.try_get("header").map_err(internal)?;
        let created_ms: Option<i64> = row.try_get("created_ms").map_err(internal)?;
        let updated_ms: Option<i64> = row.try_get("updated_ms").map_err(internal)?;
        let terminal = matches!(
            status.as_str(),
            "success" | "failed" | "canceled" | "cancelled" | "completed"
        );
        let started_at = created_ms.or_else(|| header.get("startedAt").and_then(Value::as_i64));
        let completed_at = terminal
            .then_some(updated_ms)
            .flatten()
            .or_else(|| header.get("completedAt").and_then(Value::as_i64));
        let duration_ms = started_at
            .zip(completed_at)
            .map(|(started, completed)| completed - started);
        let error = header.get("error").and_then(|error| {
            error.as_str().map(str::to_owned).or_else(|| {
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
        });
        Ok(Some(RunSummary {
            status,
            started_at,
            completed_at,
            duration_ms,
            error,
        }))
    }
}
