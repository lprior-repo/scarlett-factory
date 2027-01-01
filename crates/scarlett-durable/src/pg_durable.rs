use std::collections::BTreeMap;
use std::collections::BTreeSet;

use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutionId(pub u64);

impl ExecutionId {
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }

    fn next(self) -> Self {
        let next = self.0.checked_add(1);
        assert!(next.is_some());
        match next {
            Some(v) => Self(v),
            None => Self(self.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LockToken(pub u64);

impl LockToken {
    pub fn new(value: u64) -> Self {
        Self(value)
    }

    pub fn value(self) -> u64 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEvent {
    OrchestrationStarted {
        instance_id: String,
        execution_id: ExecutionId,
        input: Vec<u8>,
    },
    TaskScheduled {
        task_id: u64,
        name: String,
        input: Vec<u8>,
    },
    TaskCompleted {
        task_id: u64,
        result: Vec<u8>,
    },
    TaskFailed {
        task_id: u64,
        error: String,
    },
    TimerCreated {
        timer_id: u64,
        fire_at: u64,
    },
    TimerFired {
        timer_id: u64,
    },
    SubOrchestrationCreated {
        sub_orchestration_id: u64,
        instance_id: String,
        execution_id: ExecutionId,
        input: Vec<u8>,
    },
    ExternalEventRaised {
        event_name: String,
        payload: Vec<u8>,
    },
    ExecutionCompleted {
        result: Vec<u8>,
    },
    ContinuedAsNew {
        new_execution_id: ExecutionId,
        new_input: Vec<u8>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryEventLog {
    events: Vec<HistoryEvent>,
}

impl HistoryEventLog {
    pub fn new() -> Self {
        assert!(HistoryEventLog::default().events.is_empty());
        Self::default()
    }

    pub fn from_events(events: Vec<HistoryEvent>) -> Self {
        Self { events }
    }

    pub fn append(&mut self, event: HistoryEvent) {
        self.events.push(event);
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn events(&self) -> &[HistoryEvent] {
        &self.events
    }

    pub fn iter(&self) -> impl Iterator<Item = &HistoryEvent> {
        self.events.iter()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReplayCursor {
    position: usize,
}

impl ReplayCursor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn remaining(&self, log: &HistoryEventLog) -> usize {
        log.len().saturating_sub(self.position)
    }

    pub fn next<'a>(&mut self, log: &'a HistoryEventLog) -> Option<&'a HistoryEvent> {
        let event = log.events.get(self.position)?;
        let next = self.position.checked_add(1);
        assert!(next.is_some());
        if let Some(v) = next {
            self.position = v;
        }
        Some(event)
    }

    pub fn reset(&mut self) {
        self.position = 0;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrchestrationInstance {
    pub instance_id: String,
    pub execution_id: ExecutionId,
    pub input: Vec<u8>,
    pub history: HistoryEventLog,
}

impl OrchestrationInstance {
    pub fn new(instance_id: impl Into<String>, input: Vec<u8>) -> Self {
        Self::with_execution(instance_id, ExecutionId::new(1), input)
    }

    pub fn with_execution(
        instance_id: impl Into<String>,
        execution_id: ExecutionId,
        input: Vec<u8>,
    ) -> Self {
        assert!(execution_id.value() >= 1);
        let instance_id = instance_id.into();
        let history = HistoryEventLog::from_events(vec![HistoryEvent::OrchestrationStarted {
            instance_id: instance_id.clone(),
            execution_id,
            input: input.clone(),
        }]);
        Self {
            instance_id,
            execution_id,
            input,
            history,
        }
    }

    pub fn continue_as_new(&mut self, new_input: Vec<u8>) -> HistoryEvent {
        assert!(self.execution_id.value() >= 1);
        self.execution_id = self.execution_id.next();
        let event = HistoryEvent::ContinuedAsNew {
            new_execution_id: self.execution_id,
            new_input: new_input.clone(),
        };
        self.input = new_input.clone();
        self.history = HistoryEventLog::from_events(vec![HistoryEvent::OrchestrationStarted {
            instance_id: self.instance_id.clone(),
            execution_id: self.execution_id,
            input: new_input,
        }]);
        event
    }

    pub fn replay(&self) -> ReplayCursor {
        assert!(!self.history.is_empty());
        ReplayCursor::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Activity {
    pub activity_id: u64,
    pub name: String,
    pub input: Vec<u8>,
}

impl Activity {
    pub fn new(activity_id: u64, name: impl Into<String>, input: Vec<u8>) -> Self {
        Self {
            activity_id,
            name: name.into(),
            input,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timer {
    pub timer_id: u64,
    pub fire_at: u64,
}

impl Timer {
    pub fn new(timer_id: u64, fire_at: u64) -> Self {
        Self { timer_id, fire_at }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrchestrationQueue {
    entries: BTreeMap<String, QueuedOrchestration>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueuedOrchestration {
    instance: OrchestrationInstance,
    lease: Option<LockToken>,
    completed: bool,
}

impl QueuedOrchestration {
    fn new(instance: OrchestrationInstance) -> Self {
        assert!(!instance.history.is_empty());
        Self {
            instance,
            lease: None,
            completed: false,
        }
    }
}

impl OrchestrationQueue {
    pub fn new() -> Self {
        assert!(OrchestrationQueue::default().entries.is_empty());
        Self::default()
    }

    pub fn push(&mut self, instance: OrchestrationInstance) -> Result<(), PgDurableError> {
        let instance_id = instance.instance_id.clone();
        if self.entries.contains_key(&instance_id) {
            return Err(PgDurableError::InstanceAlreadyQueued(instance_id));
        }
        self.entries
            .insert(instance_id, QueuedOrchestration::new(instance));
        Ok(())
    }

    pub fn get(&self, instance_id: &str) -> Option<&OrchestrationInstance> {
        self.entries.get(instance_id).map(|entry| &entry.instance)
    }

    pub fn get_mut(&mut self, instance_id: &str) -> Option<&mut OrchestrationInstance> {
        self.entries
            .get_mut(instance_id)
            .map(|entry| &mut entry.instance)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, instance_id: &str) -> bool {
        self.entries.contains_key(instance_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &OrchestrationInstance)> {
        self.entries
            .iter()
            .map(|(id, entry)| (id.as_str(), &entry.instance))
    }

    fn entry(&self, instance_id: &str) -> Result<&QueuedOrchestration, PgDurableError> {
        self.entries
            .get(instance_id)
            .ok_or_else(|| PgDurableError::InstanceNotFound(instance_id.to_owned()))
    }

    fn entry_mut(&mut self, instance_id: &str) -> Result<&mut QueuedOrchestration, PgDurableError> {
        self.entries
            .get_mut(instance_id)
            .ok_or_else(|| PgDurableError::InstanceNotFound(instance_id.to_owned()))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivityQueue {
    entries: BTreeMap<u64, Activity>,
}

impl ActivityQueue {
    pub fn new() -> Self {
        assert!(ActivityQueue::default().entries.is_empty());
        Self::default()
    }

    pub fn push(&mut self, activity: Activity) -> Result<(), PgDurableError> {
        if self.entries.contains_key(&activity.activity_id) {
            return Err(PgDurableError::ActivityAlreadyQueued(activity.activity_id));
        }
        self.entries.insert(activity.activity_id, activity);
        Ok(())
    }

    pub fn get(&self, activity_id: u64) -> Option<&Activity> {
        self.entries.get(&activity_id)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Activity> {
        self.entries.values()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkItemBatch {
    pub history_events: Vec<HistoryEvent>,
    pub activities: Vec<Activity>,
    pub timers: Vec<Timer>,
    pub sub_orchestrations: Vec<OrchestrationInstance>,
}

impl WorkItemBatch {
    pub fn new() -> Self {
        assert!(WorkItemBatch::default().history_events.is_empty());
        assert!(WorkItemBatch::default().activities.is_empty());
        Self::default()
    }

    pub fn with_history_events(mut self, events: Vec<HistoryEvent>) -> Self {
        self.history_events = events;
        self
    }

    pub fn with_activities(mut self, activities: Vec<Activity>) -> Self {
        self.activities = activities;
        self
    }

    pub fn with_timers(mut self, timers: Vec<Timer>) -> Self {
        self.timers = timers;
        self
    }

    pub fn with_sub_orchestrations(
        mut self,
        sub_orchestrations: Vec<OrchestrationInstance>,
    ) -> Self {
        self.sub_orchestrations = sub_orchestrations;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct WorkItemQueue {
    orchestration_queue: OrchestrationQueue,
    activity_queue: ActivityQueue,
    timers: BTreeMap<u64, Timer>,
    next_lock_token: u64,
}

impl WorkItemQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn enqueue_orchestration(
        &mut self,
        instance: OrchestrationInstance,
    ) -> Result<(), PgDurableError> {
        assert!(!instance.history.is_empty());
        self.orchestration_queue.push(instance)
    }

    pub fn enqueue_activity(&mut self, activity: Activity) -> Result<(), PgDurableError> {
        self.activity_queue.push(activity)
    }

    pub fn enqueue_timer(&mut self, timer: Timer) -> Result<(), PgDurableError> {
        self.insert_timer(timer)
    }

    pub fn orchestration_queue(&self) -> &OrchestrationQueue {
        &self.orchestration_queue
    }

    pub fn orchestration_queue_mut(&mut self) -> &mut OrchestrationQueue {
        &mut self.orchestration_queue
    }

    pub fn activity_queue(&self) -> &ActivityQueue {
        &self.activity_queue
    }

    pub fn timers(&self) -> &BTreeMap<u64, Timer> {
        &self.timers
    }

    pub fn instance(&self, instance_id: &str) -> Option<&OrchestrationInstance> {
        self.orchestration_queue.get(instance_id)
    }

    pub fn lease(&self, instance_id: &str) -> Option<LockToken> {
        self.orchestration_queue
            .entries
            .get(instance_id)
            .and_then(|entry| entry.lease)
    }

    pub fn acquire_work_item(&mut self, instance_id: &str) -> Result<LockToken, PgDurableError> {
        let entry = self.orchestration_queue.entry(instance_id)?;
        if entry.completed {
            return Err(PgDurableError::OrchestrationCompleted);
        }
        if entry.lease.is_some() {
            return Err(PgDurableError::WorkItemAlreadyLocked);
        }
        let token = self.next_token();
        self.orchestration_queue.entry_mut(instance_id)?.lease = Some(token);
        Ok(token)
    }

    pub fn renew_lock(
        &mut self,
        instance_id: &str,
        token: LockToken,
    ) -> Result<LockToken, PgDurableError> {
        let current = self
            .orchestration_queue
            .entry(instance_id)?
            .lease
            .ok_or(PgDurableError::WorkItemNotLocked)?;
        Self::check_token(current, token)?;
        let renewed = self.next_token();
        self.orchestration_queue.entry_mut(instance_id)?.lease = Some(renewed);
        Ok(renewed)
    }

    pub fn complete_work_item(
        &mut self,
        instance_id: &str,
        token: LockToken,
        batch: WorkItemBatch,
    ) -> Result<(), PgDurableError> {
        let mut staged = self.clone();
        staged.complete_work_item_inner(instance_id, token, batch)?;
        *self = staged;
        Ok(())
    }

    pub fn abandon_work_item(
        &mut self,
        instance_id: &str,
        token: LockToken,
    ) -> Result<(), PgDurableError> {
        let current = self
            .orchestration_queue
            .entry(instance_id)?
            .lease
            .ok_or(PgDurableError::WorkItemNotLocked)?;
        Self::check_token(current, token)?;
        self.orchestration_queue.entry_mut(instance_id)?.lease = None;
        Ok(())
    }

    fn next_token(&mut self) -> LockToken {
        let next = self.next_lock_token.checked_add(1);
        assert!(next.is_some());
        if let Some(v) = next {
            self.next_lock_token = v;
        }
        LockToken(self.next_lock_token)
    }

    fn check_token(current: LockToken, supplied: LockToken) -> Result<(), PgDurableError> {
        if current == supplied {
            Ok(())
        } else {
            Err(PgDurableError::StaleLock {
                expected: current,
                actual: supplied,
            })
        }
    }

    fn complete_work_item_inner(
        &mut self,
        instance_id: &str,
        token: LockToken,
        batch: WorkItemBatch,
    ) -> Result<(), PgDurableError> {
        let current = self
            .orchestration_queue
            .entry(instance_id)?
            .lease
            .ok_or(PgDurableError::WorkItemNotLocked)?;
        Self::check_token(current, token)?;
        self.validate_batch(instance_id, &batch)?;
        self.append_history(instance_id, batch.history_events)?;
        self.enqueue_batch_activities(batch.activities)?;
        self.enqueue_batch_timers(batch.timers)?;
        self.enqueue_batch_sub_orchestrations(batch.sub_orchestrations)?;
        let completed = self
            .orchestration_queue
            .entry(instance_id)?
            .instance
            .history
            .events()
            .iter()
            .any(|event| matches!(event, HistoryEvent::ExecutionCompleted { .. }));
        let entry = self.orchestration_queue.entry_mut(instance_id)?;
        entry.lease = None;
        entry.completed = completed;
        Ok(())
    }

    fn validate_batch(
        &self,
        instance_id: &str,
        batch: &WorkItemBatch,
    ) -> Result<(), PgDurableError> {
        self.validate_activities(batch)?;
        self.validate_timers(batch)?;
        self.validate_sub_orchestrations(instance_id, batch)
    }

    fn validate_activities(&self, batch: &WorkItemBatch) -> Result<(), PgDurableError> {
        let mut seen = BTreeSet::new();
        let mut index = 0usize;
        while index < batch.activities.len() {
            let activity = &batch.activities[index];
            if self
                .activity_queue
                .entries
                .contains_key(&activity.activity_id)
                || !seen.insert(activity.activity_id)
            {
                return Err(PgDurableError::ActivityAlreadyQueued(activity.activity_id));
            }
            index += 1;
        }
        Ok(())
    }

    fn validate_timers(&self, batch: &WorkItemBatch) -> Result<(), PgDurableError> {
        let mut seen = BTreeSet::new();
        let mut index = 0usize;
        while index < batch.timers.len() {
            let timer = &batch.timers[index];
            if self.timers.contains_key(&timer.timer_id) || !seen.insert(timer.timer_id) {
                return Err(PgDurableError::TimerAlreadyQueued(timer.timer_id));
            }
            index += 1;
        }
        Ok(())
    }

    fn validate_sub_orchestrations(
        &self,
        instance_id: &str,
        batch: &WorkItemBatch,
    ) -> Result<(), PgDurableError> {
        let mut seen = BTreeSet::new();
        let mut index = 0usize;
        while index < batch.sub_orchestrations.len() {
            let sub = &batch.sub_orchestrations[index];
            let id = &sub.instance_id;
            if id == instance_id
                || self.orchestration_queue.contains(id)
                || !seen.insert(id.clone())
            {
                return Err(PgDurableError::SubOrchestrationAlreadyQueued(id.clone()));
            }
            index += 1;
        }
        Ok(())
    }

    fn append_history(
        &mut self,
        instance_id: &str,
        events: Vec<HistoryEvent>,
    ) -> Result<(), PgDurableError> {
        let instance = self
            .orchestration_queue
            .get_mut(instance_id)
            .ok_or_else(|| PgDurableError::InstanceNotFound(instance_id.to_owned()))?;
        let mut index = 0usize;
        while index < events.len() {
            let event = events[index].clone();
            instance.history.append(event);
            index += 1;
        }
        Ok(())
    }

    fn enqueue_batch_activities(
        &mut self,
        activities: Vec<Activity>,
    ) -> Result<(), PgDurableError> {
        let mut index = 0usize;
        while index < activities.len() {
            let activity = activities[index].clone();
            self.activity_queue.push(activity)?;
            index += 1;
        }
        Ok(())
    }

    fn enqueue_batch_timers(&mut self, timers: Vec<Timer>) -> Result<(), PgDurableError> {
        let mut index = 0usize;
        while index < timers.len() {
            let timer = timers[index].clone();
            self.insert_timer(timer)?;
            index += 1;
        }
        Ok(())
    }

    fn insert_timer(&mut self, timer: Timer) -> Result<(), PgDurableError> {
        if self.timers.contains_key(&timer.timer_id) {
            return Err(PgDurableError::TimerAlreadyQueued(timer.timer_id));
        }
        self.timers.insert(timer.timer_id, timer);
        Ok(())
    }

    fn enqueue_batch_sub_orchestrations(
        &mut self,
        sub_orchestrations: Vec<OrchestrationInstance>,
    ) -> Result<(), PgDurableError> {
        let mut index = 0usize;
        while index < sub_orchestrations.len() {
            let sub = sub_orchestrations[index].clone();
            self.orchestration_queue.push(sub)?;
            index += 1;
        }
        Ok(())
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PgDurableError {
    #[error("orchestration instance not found: {0}")]
    InstanceNotFound(String),
    #[error("orchestration instance already queued: {0}")]
    InstanceAlreadyQueued(String),
    #[error("work item is already locked")]
    WorkItemAlreadyLocked,
    #[error("work item is not locked")]
    WorkItemNotLocked,
    #[error("stale lock token: expected {expected:?}, got {actual:?}")]
    StaleLock {
        expected: LockToken,
        actual: LockToken,
    },
    #[error("orchestration is completed")]
    OrchestrationCompleted,
    #[error("activity already queued: {0}")]
    ActivityAlreadyQueued(u64),
    #[error("timer already queued: {0}")]
    TimerAlreadyQueued(u64),
    #[error("sub-orchestration already queued: {0}")]
    SubOrchestrationAlreadyQueued(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgQueryTemplates {
    pub orchestration_queue: &'static str,
    pub activity_queue: &'static str,
    pub timers: &'static str,
}

impl Default for PgQueryTemplates {
    fn default() -> Self {
        Self {
            orchestration_queue: "SELECT instance_id, execution_id FROM orchestration_queue WHERE lock_token IS NULL AND completed = FALSE ORDER BY instance_id FOR UPDATE SKIP LOCKED",
            activity_queue: "SELECT activity_id, name, input FROM activity_queue WHERE claimed_at IS NULL ORDER BY activity_id FOR UPDATE SKIP LOCKED",
            timers: "SELECT timer_id, fire_at FROM timers WHERE fire_at <= $1 ORDER BY fire_at, timer_id FOR UPDATE SKIP LOCKED",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgSchemaPlan {
    pub ddl: Vec<String>,
    pub queries: PgQueryTemplates,
}

impl Default for PgSchemaPlan {
    fn default() -> Self {
        Self::new()
    }
}

impl PgSchemaPlan {
    pub fn new() -> Self {
        let ddl = vec![
            "CREATE TABLE IF NOT EXISTS instances (instance_id TEXT PRIMARY KEY, execution_id BIGINT NOT NULL, input JSONB NOT NULL, completed BOOLEAN NOT NULL DEFAULT FALSE)".to_owned(),
            "CREATE TABLE IF NOT EXISTS history (instance_id TEXT NOT NULL, execution_id BIGINT NOT NULL, sequence BIGINT NOT NULL, event_type TEXT NOT NULL, payload JSONB NOT NULL, PRIMARY KEY (instance_id, execution_id, sequence))".to_owned(),
            "CREATE TABLE IF NOT EXISTS orchestration_queue (instance_id TEXT PRIMARY KEY, execution_id BIGINT NOT NULL, lock_token BIGINT, completed BOOLEAN NOT NULL DEFAULT FALSE)".to_owned(),
            "CREATE TABLE IF NOT EXISTS activity_queue (activity_id BIGINT PRIMARY KEY, name TEXT NOT NULL, input JSONB NOT NULL, claimed_at TIMESTAMPTZ)".to_owned(),
            "CREATE TABLE IF NOT EXISTS timers (timer_id BIGINT PRIMARY KEY, instance_id TEXT NOT NULL, fire_at BIGINT NOT NULL)".to_owned(),
            "CREATE INDEX IF NOT EXISTS history_instance_execution_sequence_idx ON history (instance_id, execution_id, sequence)".to_owned(),
            "CREATE INDEX IF NOT EXISTS orchestration_queue_ready_idx ON orchestration_queue (instance_id) WHERE lock_token IS NULL AND completed = FALSE".to_owned(),
            "CREATE INDEX IF NOT EXISTS activity_queue_ready_idx ON activity_queue (activity_id) WHERE claimed_at IS NULL".to_owned(),
            "CREATE INDEX IF NOT EXISTS timers_due_idx ON timers (fire_at, timer_id)".to_owned(),
        ];
        Self {
            ddl,
            queries: PgQueryTemplates::default(),
        }
    }

    pub fn ddl_statements(&self) -> &[String] {
        &self.ddl
    }

    pub fn query_templates(&self) -> &PgQueryTemplates {
        assert!(!self.queries.orchestration_queue.is_empty());
        assert!(!self.queries.activity_queue.is_empty());
        &self.queries
    }

    pub fn orchestration_queue_query(&self) -> &'static str {
        assert!(!self.queries.orchestration_queue.is_empty());
        assert!(!self.queries.activity_queue.is_empty());
        self.queries.orchestration_queue
    }

    pub fn activity_queue_query(&self) -> &'static str {
        assert!(!self.queries.activity_queue.is_empty());
        assert!(!self.queries.timers.is_empty());
        self.queries.activity_queue
    }

    pub fn timer_query(&self) -> &'static str {
        assert!(!self.queries.timers.is_empty());
        assert!(!self.queries.orchestration_queue.is_empty());
        self.queries.timers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instance(id: &str) -> OrchestrationInstance {
        OrchestrationInstance::new(id, vec![1, 2, 3])
    }

    fn task_scheduled(task_id: u64) -> HistoryEvent {
        let byte = match u8::try_from(task_id % 256) {
            Ok(v) => v,
            Err(_) => panic!("task id byte conversion failed"),
        };
        HistoryEvent::TaskScheduled {
            task_id,
            name: "work".to_owned(),
            input: vec![byte],
        }
    }

    fn expect_ok<T>(result: Result<T, PgDurableError>) -> T {
        assert!(result.is_ok());
        match result {
            Ok(v) => v,
            Err(_) => panic!("expected Ok"),
        }
    }

    fn expect_some<T>(opt: Option<T>) -> T {
        assert!(opt.is_some());
        match opt {
            Some(v) => v,
            None => panic!("expected Some"),
        }
    }

    #[test]
    fn lock_fencing_rejects_stale_tokens() {
        let mut queue = WorkItemQueue::new();
        expect_ok(queue.enqueue_orchestration(instance("orders")));
        let first = expect_ok(queue.acquire_work_item("orders"));
        let renewed = expect_ok(queue.renew_lock("orders", first));
        assert_ne!(first, renewed);
        assert_eq!(
            queue.complete_work_item("orders", first, WorkItemBatch::new()),
            Err(PgDurableError::StaleLock {
                expected: renewed,
                actual: first,
            })
        );
        assert_eq!(queue.lease("orders"), Some(renewed));
        expect_ok(queue.complete_work_item("orders", renewed, WorkItemBatch::new()));
        assert_eq!(queue.lease("orders"), None);
    }

    #[test]
    fn abandoned_lock_can_be_reacquired_and_old_token_is_stale() {
        let mut queue = WorkItemQueue::new();
        expect_ok(queue.enqueue_orchestration(instance("orders")));
        let first = expect_ok(queue.acquire_work_item("orders"));
        expect_ok(queue.abandon_work_item("orders", first));
        let second = expect_ok(queue.acquire_work_item("orders"));
        assert_ne!(first, second);
        assert!(matches!(
            queue.abandon_work_item("orders", first),
            Err(PgDurableError::StaleLock { .. })
        ));
        expect_ok(queue.abandon_work_item("orders", second));
    }

    #[test]
    fn continue_as_new_preserves_identity_and_truncates_history() {
        let mut instance = instance("orders");
        instance.history.append(task_scheduled(7));
        let old_execution = instance.execution_id;
        let continued = instance.continue_as_new(vec![9, 8]);
        assert_eq!(instance.instance_id, "orders");
        assert_ne!(instance.execution_id, old_execution);
        assert_eq!(instance.input, vec![9, 8]);
        assert_eq!(instance.history.len(), 1);
        assert!(matches!(
            instance.history.events().first(),
            Some(HistoryEvent::OrchestrationStarted { input, .. }) if input == &vec![9, 8]
        ));
        assert!(matches!(
            continued,
            HistoryEvent::ContinuedAsNew {
                new_execution_id,
                new_input,
            } if new_execution_id == instance.execution_id && new_input == vec![9, 8]
        ));
    }

    #[test]
    fn replay_cursor_is_deterministic_and_resettable() {
        let mut log = HistoryEventLog::new();
        log.append(task_scheduled(1));
        log.append(HistoryEvent::TaskCompleted {
            task_id: 1,
            result: vec![4, 5],
        });
        let mut first = ReplayCursor::new();
        let mut second = ReplayCursor::new();
        let mut first_events: Vec<HistoryEvent> = Vec::new();
        let mut index = 0usize;
        while index < log.len() {
            let event = expect_some(first.next(&log));
            first_events.push(event.clone());
            index += 1;
        }
        let mut second_events: Vec<HistoryEvent> = Vec::new();
        let mut index = 0usize;
        while index < log.len() {
            let event = expect_some(second.next(&log));
            second_events.push(event.clone());
            index += 1;
        }
        assert_eq!(first_events, second_events);
        assert_eq!(first_events, log.events());
        assert_eq!(first.remaining(&log), 0);
        first.reset();
        assert_eq!(first.position(), 0);
        assert_eq!(
            expect_some(first.next(&log).cloned()),
            expect_some(log.events().first().cloned())
        );
    }

    #[test]
    fn work_item_batch_commits_history_and_outbound_work_together() {
        let mut queue = WorkItemQueue::new();
        expect_ok(queue.enqueue_orchestration(instance("orders")));
        let token = expect_ok(queue.acquire_work_item("orders"));
        let batch = WorkItemBatch::new()
            .with_history_events(vec![task_scheduled(11)])
            .with_activities(vec![Activity::new(12, "charge", vec![12])])
            .with_timers(vec![Timer::new(13, 100)])
            .with_sub_orchestrations(vec![instance("child")]);
        expect_ok(queue.complete_work_item("orders", token, batch));
        assert_eq!(expect_some(queue.instance("orders")).history.len(), 2);
        assert!(queue.activity_queue().get(12).is_some());
        assert!(queue.timers().contains_key(&13));
        assert!(queue.orchestration_queue().contains("child"));
        assert_eq!(queue.lease("orders"), None);
    }

    #[test]
    fn invalid_batch_rolls_back_every_change() {
        let mut queue = WorkItemQueue::new();
        expect_ok(queue.enqueue_orchestration(instance("orders")));
        expect_ok(queue.enqueue_activity(Activity::new(12, "existing", vec![])));
        let token = expect_ok(queue.acquire_work_item("orders"));
        let before = queue.clone();
        let batch = WorkItemBatch::new()
            .with_history_events(vec![task_scheduled(11)])
            .with_activities(vec![
                Activity::new(14, "new", vec![14]),
                Activity::new(12, "duplicate", vec![12]),
            ]);
        assert_eq!(
            queue.complete_work_item("orders", token, batch),
            Err(PgDurableError::ActivityAlreadyQueued(12))
        );
        assert_eq!(queue.orchestration_queue, before.orchestration_queue);
        assert_eq!(queue.activity_queue, before.activity_queue);
        assert_eq!(queue.timers, before.timers);
        assert_eq!(queue.lease("orders"), Some(token));
    }

    #[test]
    fn execution_completion_releases_lock_and_prevents_reacquire() {
        let mut queue = WorkItemQueue::new();
        expect_ok(queue.enqueue_orchestration(instance("orders")));
        let token = expect_ok(queue.acquire_work_item("orders"));
        expect_ok(
            queue.complete_work_item(
                "orders",
                token,
                WorkItemBatch::new().with_history_events(vec![HistoryEvent::ExecutionCompleted {
                    result: vec![1],
                }]),
            ),
        );
        assert_eq!(queue.lease("orders"), None);
        assert_eq!(
            queue.acquire_work_item("orders"),
            Err(PgDurableError::OrchestrationCompleted)
        );
    }

    #[test]
    fn schema_is_idempotent_and_queries_use_skip_locked() {
        let plan = PgSchemaPlan::new();
        assert!(
            plan.ddl
                .iter()
                .all(|statement| statement.contains("IF NOT EXISTS"))
        );
        assert!(plan.ddl.len() == 9);
        for table in [
            "instances",
            "history",
            "orchestration_queue",
            "activity_queue",
            "timers",
        ] {
            assert!(plan.ddl.iter().any(|statement| statement.contains(table)));
        }
        assert!(
            plan.orchestration_queue_query()
                .contains("FOR UPDATE SKIP LOCKED")
        );
        assert!(
            plan.activity_queue_query()
                .contains("FOR UPDATE SKIP LOCKED")
        );
        assert!(plan.timer_query().contains("FOR UPDATE SKIP LOCKED"));
    }
}
