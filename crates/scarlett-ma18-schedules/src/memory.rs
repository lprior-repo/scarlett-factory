use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::Value;

use crate::domain::*;
use crate::ports::*;

#[derive(Default)]
pub struct MemoryState {
    pub schedules: HashMap<(String, uuid::Uuid, String), Schedule>,
    pub triggers: HashMap<(String, uuid::Uuid, String), Vec<Trigger>>,
    pub tasks: HashMap<(String, uuid::Uuid, String), BackgroundTask>,
    pub fires: Vec<(ProjectScope, Fire)>,
}

/// Process-local, single-writer test store. Its atomic operations do not provide
/// cross-process exactly-once external side effects; schedulers still need claim-id idempotency.
#[derive(Clone, Default)]
pub struct MemoryStore {
    pub state: Arc<Mutex<MemoryState>>,
}

fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, PortError> {
    mutex
        .lock()
        .map_err(|_| PortError::Internal("memory store lock poisoned".to_owned()))
}

fn key(scope: &ProjectScope, id: &str) -> (String, uuid::Uuid, String) {
    (scope.org.clone(), scope.project, id.to_owned())
}

fn trigger_exists(
    state: &MemoryState,
    scope: &ProjectScope,
    schedule_id: &str,
    claim_id: &str,
) -> bool {
    state
        .triggers
        .get(&key(scope, schedule_id))
        .is_some_and(|triggers| triggers.iter().any(|trigger| trigger.claim_id == claim_id))
}

fn claim_conflict() -> PortError {
    PortError::Conflict("Schedule claim conflicts with its current state".to_owned())
}

fn matches_schedule(schedule: &Schedule, filter: &ScheduleFilter) -> bool {
    if let Some(status) = filter.status {
        if schedule.status != status {
            return false;
        }
    } else if schedule.status == Status::Completed {
        return false;
    }
    if filter.agent_id.as_deref().is_some_and(
        |id| !matches!(&schedule.target, Target::Agent(target) if target.agent_id == id),
    ) {
        return false;
    }
    if filter.workflow_id.as_deref().is_some_and(
        |id| !matches!(&schedule.target, Target::Workflow(target) if target.workflow_id == id),
    ) {
        return false;
    }
    if filter.thread_id.as_deref().is_some_and(|id| !matches!(&schedule.target, Target::Agent(target) if target.thread_id.as_deref() == Some(id))) { return false; }
    if filter.name.as_deref().is_some_and(|name| !matches!(&schedule.target, Target::Agent(target) if target.name.as_deref() == Some(name))) { return false; }
    if filter
        .resource_id
        .as_deref()
        .is_some_and(|id| schedule.target.resource_id() != Some(id))
    {
        return false;
    }
    true
}

#[async_trait]
impl ScheduleStore for MemoryStore {
    async fn list(
        &self,
        scope: &ProjectScope,
        filter: &ScheduleFilter,
    ) -> Result<Vec<Schedule>, PortError> {
        let state = lock(&self.state)?;
        let mut schedules = state
            .schedules
            .values()
            .filter(|schedule| {
                schedule.org == scope.org
                    && schedule.project == scope.project
                    && matches_schedule(schedule, filter)
            })
            .cloned()
            .collect::<Vec<_>>();
        schedules.sort_by_key(|schedule| schedule.created_at);
        Ok(schedules)
    }

    async fn get(&self, scope: &ProjectScope, id: &str) -> Result<Option<Schedule>, PortError> {
        Ok(lock(&self.state)?.schedules.get(&key(scope, id)).cloned())
    }

    async fn insert(
        &self,
        scope: &ProjectScope,
        schedule: Schedule,
    ) -> Result<Schedule, PortError> {
        let mut state = lock(&self.state)?;
        let key = key(scope, &schedule.id);
        if state.schedules.contains_key(&key) {
            return Err(PortError::Conflict(format!(
                "schedules.create: a schedule with id \"{}\" already exists. Use update() to modify it or choose a different id.",
                schedule.id
            )));
        }
        state.schedules.insert(key, schedule.clone());
        Ok(schedule)
    }

    async fn update(
        &self,
        scope: &ProjectScope,
        schedule: Schedule,
    ) -> Result<Schedule, PortError> {
        let mut state = lock(&self.state)?;
        let key = key(scope, &schedule.id);
        let current = state
            .schedules
            .get_mut(&key)
            .ok_or_else(|| PortError::NotFound("Schedule not found".to_owned()))?;
        *current = schedule.clone();
        Ok(schedule)
    }

    async fn delete(&self, scope: &ProjectScope, id: &str) -> Result<bool, PortError> {
        let mut state = lock(&self.state)?;
        let removed = state.schedules.remove(&key(scope, id)).is_some();
        state.triggers.remove(&key(scope, id));
        Ok(removed)
    }

    async fn list_triggers(
        &self,
        scope: &ProjectScope,
        schedule_id: &str,
        filter: &TriggerFilter,
    ) -> Result<Vec<Trigger>, PortError> {
        let state = lock(&self.state)?;
        let mut triggers = state
            .triggers
            .get(&key(scope, schedule_id))
            .into_iter()
            .flatten()
            .filter(|trigger| {
                filter
                    .from_actual_fire_at
                    .is_none_or(|from| trigger.actual_fire_at >= from)
            })
            .filter(|trigger| {
                filter
                    .to_actual_fire_at
                    .is_none_or(|to| trigger.actual_fire_at < to)
            })
            .cloned()
            .collect::<Vec<_>>();
        triggers.sort_by(|left, right| right.actual_fire_at.cmp(&left.actual_fire_at));
        if let Some(limit) = filter.limit {
            triggers.truncate(limit as usize);
        }
        Ok(triggers)
    }

    async fn claim_due(
        &self,
        scope: &ProjectScope,
        now: i64,
        limit: u32,
        lease_ms: i64,
    ) -> Result<Vec<(Schedule, Fire)>, PortError> {
        let mut state = lock(&self.state)?;
        let mut ids = state
            .schedules
            .values()
            .filter(|schedule| {
                let claim_id = format!(
                    "claim_{}_{}_{}",
                    scope.project, schedule.id, schedule.next_fire_at
                );
                schedule.org == scope.org
                    && schedule.project == scope.project
                    && schedule.status == Status::Active
                    && schedule.next_fire_at <= now
                    && schedule
                        .claimed_at
                        .is_none_or(|claimed| claimed.saturating_add(lease_ms) <= now)
                    && !trigger_exists(&state, scope, &schedule.id, &claim_id)
            })
            .map(|schedule| schedule.id.clone())
            .collect::<Vec<_>>();
        ids.sort();
        ids.truncate(limit as usize);
        let mut claimed = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(schedule) = state.schedules.get_mut(&key(scope, &id)) else {
                continue;
            };
            let fire = Fire {
                schedule_id: id.clone(),
                claim_id: format!("claim_{}_{}_{}", scope.project, id, schedule.next_fire_at),
                scheduled_fire_at: schedule.next_fire_at,
                trigger_kind: TriggerKind::ScheduleFire,
            };
            schedule.claim_id = Some(fire.claim_id.clone());
            schedule.claimed_at = Some(now);
            claimed.push((schedule.clone(), fire));
        }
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
        let mut state = lock(&self.state)?;
        let key = key(scope, &expected.id);
        let current = state
            .schedules
            .get(&key)
            .ok_or_else(|| PortError::NotFound("Schedule not found".to_owned()))?;
        if current.updated_at != expected.updated_at
            || current.claim_id != expected.claim_id
            || current.claimed_at != expected.claimed_at
            || current
                .claimed_at
                .is_some_and(|claimed| claimed.saturating_add(lease_ms) > now)
            || current
                .claim_id
                .as_deref()
                .is_some_and(|claim_id| trigger_exists(&state, scope, &expected.id, claim_id))
        {
            return Err(claim_conflict());
        }
        let current = state
            .schedules
            .get_mut(&key)
            .ok_or_else(|| PortError::NotFound("Schedule not found".to_owned()))?;
        current.claim_id = Some(fire.claim_id.clone());
        current.claimed_at = Some(now);
        Ok(current.clone())
    }

    async fn resume(
        &self,
        scope: &ProjectScope,
        expected: &Schedule,
        resumed: &Schedule,
    ) -> Result<Schedule, PortError> {
        let mut state = lock(&self.state)?;
        let key = key(scope, &expected.id);
        let current = state
            .schedules
            .get(&key)
            .ok_or_else(|| PortError::NotFound("Schedule not found".to_owned()))?;
        if current.status != expected.status
            || current.claim_id != expected.claim_id
            || current.claimed_at != expected.claimed_at
            || current.updated_at != expected.updated_at
            || current.next_fire_at != expected.next_fire_at
        {
            return Err(claim_conflict());
        }
        state.schedules.insert(key, resumed.clone());
        Ok(resumed.clone())
    }

    async fn settle(
        &self,
        scope: &ProjectScope,
        claimed: &Schedule,
        settled: &Schedule,
        trigger: &Trigger,
    ) -> Result<bool, PortError> {
        let mut state = lock(&self.state)?;
        let key = key(scope, &claimed.id);
        if trigger_exists(&state, scope, &claimed.id, &trigger.claim_id) {
            return Ok(false);
        }
        let Some(current) = state.schedules.get(&key) else {
            return Ok(false);
        };
        if current.claim_id != claimed.claim_id
            || current.claimed_at != claimed.claimed_at
            || current.next_fire_at != claimed.next_fire_at
            || current.updated_at != claimed.updated_at
        {
            return Ok(false);
        }
        state
            .triggers
            .entry(key.clone())
            .or_default()
            .push(trigger.clone());
        state.schedules.insert(key, settled.clone());
        Ok(true)
    }
}

fn task_matches(task: &BackgroundTask, filter: &TaskFilter) -> bool {
    if filter.task_id.as_deref().is_some_and(|id| task.id != id) {
        return false;
    }
    if filter
        .agent_id
        .as_deref()
        .is_some_and(|id| task.agent_id != id)
    {
        return false;
    }
    if filter.run_id.as_deref().is_some_and(|id| task.run_id != id) {
        return false;
    }
    if filter
        .thread_id
        .as_deref()
        .is_some_and(|id| task.thread_id.as_deref() != Some(id))
    {
        return false;
    }
    if filter
        .resource_id
        .as_deref()
        .is_some_and(|id| task.resource_id.as_deref() != Some(id))
    {
        return false;
    }
    if filter
        .tool_name
        .as_deref()
        .is_some_and(|name| task.tool_name != name)
    {
        return false;
    }
    if filter
        .tool_call_id
        .as_deref()
        .is_some_and(|id| task.tool_call_id != id)
    {
        return false;
    }
    if filter.status.is_some_and(|status| task.status != status) {
        return false;
    }
    let date = match filter.date_filter_by {
        TaskDateColumn::CreatedAt => Some(task.created_at),
        TaskDateColumn::StartedAt => task.started_at,
        TaskDateColumn::SuspendedAt => task.suspended_at,
        TaskDateColumn::CompletedAt => task.completed_at,
    };
    if filter
        .from_date
        .zip(date)
        .is_some_and(|(from, date)| date < from)
    {
        return false;
    }
    if filter
        .to_date
        .zip(date)
        .is_some_and(|(to, date)| date >= to)
    {
        return false;
    }
    true
}

fn task_date(task: &BackgroundTask, column: TaskDateColumn) -> i64 {
    match column {
        TaskDateColumn::CreatedAt => task.created_at,
        TaskDateColumn::StartedAt => task.started_at.unwrap_or(0),
        TaskDateColumn::SuspendedAt => task.suspended_at.unwrap_or(0),
        TaskDateColumn::CompletedAt => task.completed_at.unwrap_or(0),
    }
}

#[async_trait]
impl BackgroundTaskStore for MemoryStore {
    async fn list(&self, scope: &ProjectScope, filter: &TaskFilter) -> Result<TaskPage, PortError> {
        let state = lock(&self.state)?;
        let mut tasks = state
            .tasks
            .values()
            .filter(|task| {
                task.org == scope.org && task.project == scope.project && task_matches(task, filter)
            })
            .cloned()
            .collect::<Vec<_>>();
        tasks.sort_by_key(|task| task_date(task, filter.order_by));
        if filter.descending {
            tasks.reverse();
        }
        let total = tasks.len() as u64;
        if let Some(per_page) = filter.per_page {
            let page = filter.page.unwrap_or(0) as usize;
            let start = page.saturating_mul(per_page as usize);
            tasks = tasks
                .into_iter()
                .skip(start)
                .take(per_page as usize)
                .collect();
        }
        Ok(TaskPage { tasks, total })
    }

    async fn get(
        &self,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<Option<BackgroundTask>, PortError> {
        Ok(lock(&self.state)?.tasks.get(&key(scope, id)).cloned())
    }

    async fn snapshot(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<Vec<Value>, PortError> {
        let state = lock(&self.state)?;
        let mut tasks = state
            .tasks
            .values()
            .filter(|task| {
                task.org == scope.org
                    && task.project == scope.project
                    && matches!(
                        task.status,
                        BackgroundStatus::Running | BackgroundStatus::Suspended
                    )
                    && filter.task_id.as_deref().is_none_or(|id| task.id == id)
                    && filter
                        .agent_id
                        .as_deref()
                        .is_none_or(|id| task.agent_id == id)
                    && filter.run_id.as_deref().is_none_or(|id| task.run_id == id)
                    && filter
                        .thread_id
                        .as_deref()
                        .is_none_or(|id| task.thread_id.as_deref() == Some(id))
                    && (filter.all_resources
                        || filter
                            .resource_id
                            .as_deref()
                            .is_none_or(|id| task.resource_id.as_deref() == Some(id)))
            })
            .collect::<Vec<_>>();
        tasks.sort_by_key(|task| task.created_at);
        Ok(tasks.into_iter().map(snapshot_event).collect())
    }
}

#[derive(Clone)]
pub struct MemoryRunner {
    pub store: MemoryStore,
    pub now_ms: i64,
    pub publications: Arc<Mutex<Vec<Value>>>,
}

impl MemoryRunner {
    pub fn new(store: MemoryStore, now_ms: i64) -> Self {
        Self {
            store,
            now_ms,
            publications: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

#[async_trait]
impl BackgroundTaskRunner for MemoryRunner {
    async fn resume(
        &self,
        scope: &ProjectScope,
        id: &str,
        resume_data: Value,
        suspended_at: Option<i64>,
    ) -> Result<BackgroundTask, PortError> {
        let mut publications = lock(&self.publications)?;
        let mut state = lock(&self.store.state)?;
        let key = key(scope, id);
        let current = state
            .tasks
            .get(&key)
            .cloned()
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))?;
        let token = match (current.status, suspended_at) {
            (BackgroundStatus::Suspended, token) => token.or(current.suspended_at),
            (_, None) => match current.resume_token {
                Some(token) => token,
                None => suspended_at,
            },
            (_, token) => token,
        };
        if current.resume_token == Some(token) {
            return Ok(current);
        }
        if current.status != BackgroundStatus::Suspended {
            return Err(PortError::Conflict(format!(
                "Background task is {}, not suspended",
                current.status.as_str()
            )));
        }
        if current.suspended_at != token {
            return Err(PortError::Conflict(
                "Background task suspension has changed since it was read".to_owned(),
            ));
        }
        let current = state
            .tasks
            .get_mut(&key)
            .ok_or_else(|| PortError::NotFound("Background task not found".to_owned()))?;
        current.status = BackgroundStatus::Running;
        current.started_at = Some(self.now_ms);
        current.suspended_at = None;
        current.suspend_payload = None;
        current.resume_data = Some(resume_data);
        current.resume_token = Some(token);
        let event = task_event(current, "background-task-resumed");
        let current = current.clone();
        drop(state);
        publications.push(event);
        Ok(current)
    }
}

pub fn task_event(task: &BackgroundTask, kind: &str) -> Value {
    let mut payload = serde_json::json!({
        "taskId": task.id,
        "toolName": task.tool_name,
        "toolCallId": task.tool_call_id,
        "agentId": task.agent_id,
        "runId": task.run_id,
        "threadId": task.thread_id,
        "resourceId": task.resource_id,
        "args": task.args,
    });
    match kind {
        "background-task-running" => payload["startedAt"] = Value::from(task.started_at),
        "background-task-resumed" => {
            payload["resumeData"] = task.resume_data.clone().unwrap_or(Value::Null);
            payload["suspendedAt"] = Value::from(task.resume_token.flatten());
        }
        "background-task-completed" => {
            payload["result"] = task.result.clone().unwrap_or(Value::Null);
            payload["completedAt"] = Value::from(task.completed_at);
        }
        "background-task-failed" => {
            payload["error"] = task.error.clone().unwrap_or(Value::Null);
            payload["completedAt"] = Value::from(task.completed_at);
        }
        "background-task-cancelled" => {
            payload["completedAt"] = Value::from(task.completed_at);
        }
        "background-task-suspended" => {
            payload["suspendPayload"] = task.suspend_payload.clone().unwrap_or(Value::Null);
            payload["suspendedAt"] = Value::from(task.suspended_at);
        }
        _ => {}
    }
    serde_json::json!({"type":kind,"payload":payload})
}

pub fn snapshot_event(task: &BackgroundTask) -> Value {
    let kind = if task.status == BackgroundStatus::Suspended {
        "background-task-suspended"
    } else {
        "background-task-running"
    };
    task_event(task, kind)
}

#[derive(Clone)]
struct MemorySubscriber {
    scope: ProjectScope,
    filter: TaskStreamFilter,
    sender: tokio::sync::mpsc::Sender<Result<Value, PortError>>,
}

#[derive(Clone, Default)]
pub struct MemoryEvents {
    subscribers: Arc<Mutex<Vec<MemorySubscriber>>>,
}

fn event_field<'a>(event: &'a Value, field: &str) -> Option<&'a str> {
    event
        .pointer(&format!("/payload/{field}"))
        .or_else(|| event.get(field))
        .and_then(Value::as_str)
}

pub fn task_event_matches(event: &Value, filter: &TaskStreamFilter) -> bool {
    filter
        .task_id
        .as_deref()
        .is_none_or(|id| event_field(event, "taskId") == Some(id))
        && filter
            .agent_id
            .as_deref()
            .is_none_or(|id| event_field(event, "agentId") == Some(id))
        && filter
            .run_id
            .as_deref()
            .is_none_or(|id| event_field(event, "runId") == Some(id))
        && filter
            .thread_id
            .as_deref()
            .is_none_or(|id| event_field(event, "threadId") == Some(id))
        && (filter.all_resources
            || filter
                .resource_id
                .as_deref()
                .is_none_or(|id| event_field(event, "resourceId") == Some(id)))
}

#[async_trait]
impl TaskEvents for MemoryEvents {
    async fn subscribe(
        &self,
        scope: &ProjectScope,
        filter: &TaskStreamFilter,
    ) -> Result<tokio::sync::mpsc::Receiver<Result<Value, PortError>>, PortError> {
        let (sender, receiver) = tokio::sync::mpsc::channel(64);
        lock(&self.subscribers)?.push(MemorySubscriber {
            scope: scope.clone(),
            filter: filter.clone(),
            sender,
        });
        Ok(receiver)
    }
}

impl MemoryEvents {
    pub async fn publish(&self, scope: &ProjectScope, event: Value) -> Result<(), PortError> {
        let subscribers = lock(&self.subscribers)?.clone();
        for subscriber in subscribers {
            if subscriber.scope == *scope
                && task_event_matches(&event, &subscriber.filter)
                && subscriber.sender.send(Ok(event.clone())).await.is_err()
            {
                lock(&self.subscribers)?
                    .retain(|current| !current.sender.same_channel(&subscriber.sender));
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct FixedClock(pub i64);
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

#[derive(Clone, Default)]
pub struct SequentialIds(pub Arc<Mutex<u64>>);
impl Ids for SequentialIds {
    fn new_id(&self, prefix: &str) -> String {
        let mut value = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *value += 1;
        format!("{prefix}{}", *value)
    }
}

#[derive(Clone, Default)]
pub struct AllowCatalog;
#[async_trait]
impl TargetCatalog for AllowCatalog {
    async fn require(
        &self,
        _scope: &ProjectScope,
        _principal: &Principal,
        _kind: TargetKind,
        _id: &str,
    ) -> Result<(), PortError> {
        Ok(())
    }
    async fn authorize(
        &self,
        _scope: &ProjectScope,
        _principal: &Principal,
        _kind: TargetKind,
        _id: &str,
        _access: TargetAccess,
    ) -> Result<bool, PortError> {
        Ok(true)
    }
}

#[derive(Clone, Default)]
pub struct NoRuns;
#[async_trait]
impl RunSummaries for NoRuns {
    async fn get(
        &self,
        _scope: &ProjectScope,
        _workflow_id: &str,
        _run_id: &str,
    ) -> Result<Option<RunSummary>, PortError> {
        Ok(None)
    }
}

#[derive(Clone, Default)]
pub struct MemoryScheduler {
    pub store: MemoryStore,
}
#[async_trait]
impl Scheduler for MemoryScheduler {
    async fn fire(
        &self,
        scope: &ProjectScope,
        _schedule: &Schedule,
        fire: &Fire,
    ) -> Result<FireOutcome, PortError> {
        lock(&self.store.state)?
            .fires
            .push((scope.clone(), fire.clone()));
        Ok(FireOutcome {
            run_id: Some(fire.claim_id.clone()),
            outcome: TriggerOutcome::Published,
            error: None,
        })
    }
}

pub fn principal() -> Principal {
    Principal {
        org: "org".to_owned(),
        user: "user".to_owned(),
        projects: Projects::Any,
        scopes: vec!["*:*".to_owned()],
        admin: false,
        resource_id: None,
    }
}

pub fn scope(project: u128) -> ProjectScope {
    ProjectScope {
        org: "org".to_owned(),
        project: uuid::Uuid::from_u128(project),
    }
}

pub fn workflow_schedule(id: &str, project: uuid::Uuid, now: i64) -> Schedule {
    Schedule {
        id: id.to_owned(),
        org: "org".to_owned(),
        project,
        target: Target::Workflow(WorkflowTarget {
            workflow_id: "wf".to_owned(),
            input_data: None,
            initial_state: None,
            request_context: None,
            resource_id: None,
        }),
        timing: Timing::Cron("0 9 * * *".to_owned()),
        end_at: None,
        timezone: None,
        status: Status::Active,
        next_fire_at: now + 1000,
        last_fire_at: None,
        last_run_id: None,
        metadata: None,
        created_at: now,
        updated_at: now,
        claim_id: None,
        claimed_at: None,
    }
}

pub fn suspended_task(id: &str, project: uuid::Uuid, resource_id: Option<&str>) -> BackgroundTask {
    BackgroundTask {
        id: id.to_owned(),
        org: "org".to_owned(),
        project,
        status: BackgroundStatus::Suspended,
        tool_name: "build".to_owned(),
        tool_call_id: "call".to_owned(),
        args: serde_json::json!({}),
        agent_id: "agent".to_owned(),
        thread_id: None,
        resource_id: resource_id.map(str::to_owned),
        run_id: "run".to_owned(),
        result: None,
        error: None,
        created_at: 1,
        started_at: Some(1),
        completed_at: None,
        retry_count: 0,
        max_retries: 0,
        timeout_ms: 5000,
        suspend_payload: Some(serde_json::json!({"question":"ok?"})),
        suspended_at: Some(2),
        resume_data: None,
        resume_token: None,
    }
}
