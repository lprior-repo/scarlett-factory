use std::sync::Arc;

use crate::cadence::{following_fire, initial_fire, validate_timezone};
use crate::domain::*;
use crate::ports::*;

pub struct ScheduleService {
    store: Arc<dyn ScheduleStore>,
    scheduler: Arc<dyn Scheduler>,
    catalog: Arc<dyn TargetCatalog>,
    runs: Arc<dyn RunSummaries>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn Ids>,
}

impl ScheduleService {
    pub fn new(
        store: Arc<dyn ScheduleStore>,
        scheduler: Arc<dyn Scheduler>,
        catalog: Arc<dyn TargetCatalog>,
        runs: Arc<dyn RunSummaries>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn Ids>,
    ) -> Self {
        Self {
            store,
            scheduler,
            catalog,
            runs,
            clock,
            ids,
        }
    }

    pub async fn list(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        filter: &ScheduleFilter,
    ) -> Result<SchedulePage, PortError> {
        principal.require(READ_SCHEDULES)?;
        let mut schedules = self.store.list(scope, filter).await?;
        let limit = filter.page_size() as usize;
        let mut next_cursor = None;
        if schedules.len() > limit {
            schedules.truncate(limit);
            next_cursor = schedules.last().map(|schedule| ScheduleCursor {
                created_at: schedule.created_at,
                id: schedule.id.clone(),
            });
        }
        let mut visible = Vec::with_capacity(schedules.len());
        for schedule in schedules {
            if self
                .catalog
                .authorize(
                    scope,
                    principal,
                    schedule.target.kind(),
                    schedule.target.id(),
                    TargetAccess::Read,
                )
                .await?
            {
                visible.push(self.hydrate(scope, schedule).await?);
            }
        }
        Ok(SchedulePage { schedules: visible, next_cursor })
    }

    pub async fn get(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<(Schedule, Option<RunSummary>), PortError> {
        principal.require(READ_SCHEDULES)?;
        let schedule = self.load(principal, scope, id, TargetAccess::Read).await?;
        self.hydrate(scope, schedule).await
    }

    async fn hydrate(
        &self,
        scope: &ProjectScope,
        schedule: Schedule,
    ) -> Result<(Schedule, Option<RunSummary>), PortError> {
        let summary = match (&schedule.target, &schedule.last_run_id) {
            (Target::Workflow(target), Some(run_id)) => {
                self.runs.get(scope, &target.workflow_id, run_id).await?
            }
            _ => None,
        };
        Ok((schedule, summary))
    }

    pub async fn create(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        mut request: CreateSchedule,
    ) -> Result<Schedule, PortError> {
        principal.require(WRITE_SCHEDULES)?;
        self.catalog
            .require(scope, principal, request.target.kind(), request.target.id())
            .await?;
        ensure_resource(principal, &request.target)?;
        validate_target(&request.target)?;
        let now = self.clock.now_ms();
        let (next_fire_at, completed) = initial_fire(
            &request.timing,
            request.timezone.as_deref(),
            request.end_at,
            now,
        )
        .map_err(|error| PortError::Invalid(format!("schedules.create: {error}")))?;
        let caller_provided = request.id.is_some();
        let id = match request.id.take() {
            Some(raw) => Schedule::normalize_id(&raw, request.target.kind()).ok_or_else(|| {
                PortError::Invalid(format!("schedules.create: id \"{raw}\" is empty after normalization. Provide an id with at least one alphanumeric character."))
            })?,
            None => self.ids.new_id(Schedule::id_prefix(request.target.kind())),
        };
        if caller_provided && self.store.get(scope, &id).await?.is_some() {
            return Err(PortError::Conflict(format!(
                "schedules.create: a schedule with id \"{id}\" already exists. Use update() to modify it or choose a different id."
            )));
        }
        let schedule = Schedule {
            id,
            org: scope.org.clone(),
            project: scope.project,
            owner: Some(principal.user.clone()),
            target: request.target,
            timing: request.timing,
            end_at: request.end_at,
            timezone: request.timezone,
            status: if completed {
                Status::Completed
            } else {
                Status::Active
            },
            next_fire_at,
            last_fire_at: None,
            last_run_id: None,
            metadata: request.metadata,
            created_at: now,
            updated_at: now,
            claim_id: None,
            claimed_at: None,
        };
        self.store.insert(scope, schedule).await
    }

    pub async fn update(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
        patch: UpdateSchedule,
    ) -> Result<Schedule, PortError> {
        principal.require(WRITE_SCHEDULES)?;
        let current = self
            .load(principal, scope, id, TargetAccess::Execute)
            .await?;
        let now = self.clock.now_ms();
        let (mut next, timing_changed, resuming) = apply_patch(current.clone(), patch, now)?;
        if timing_changed || resuming {
            let (fire, completed) = following_fire(&next, now)
                .map_err(|error| PortError::Invalid(format!("schedules.update: {error}")))?;
            if let Some(fire) = fire {
                next.next_fire_at = fire;
            }
            if completed {
                next.status = Status::Completed;
            }
        }
        next.updated_at = now;
        self.store.update(scope, &current, next).await
    }

    pub async fn delete(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<(), PortError> {
        principal.require(DELETE_SCHEDULES)?;
        self.load(principal, scope, id, TargetAccess::Execute)
            .await?;
        if self.store.delete(scope, id).await? {
            Ok(())
        } else {
            Err(PortError::NotFound("Schedule not found".to_owned()))
        }
    }

    pub async fn pause(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<(Schedule, Option<RunSummary>), PortError> {
        principal.require(WRITE_SCHEDULES)?;
        let current = self
            .load(principal, scope, id, TargetAccess::Execute)
            .await?;
        if current.status == Status::Paused {
            return self.hydrate(scope, current).await;
        }
        ensure_not_completed(&current, "pause")?;
        let mut next = current.clone();
        next.status = Status::Paused;
        next.updated_at = self.clock.now_ms();
        let updated = self.store.update(scope, &current, next).await?;
        self.hydrate(scope, updated).await
    }

    pub async fn run(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<Fire, PortError> {
        principal.require(EXECUTE_SCHEDULES)?;
        let schedule = self
            .load(principal, scope, id, TargetAccess::Execute)
            .await?;
        if let Target::Agent(agent) = &schedule.target {
            validate_target(&schedule.target)?;
            self.catalog.require(scope, principal, TargetKind::Agent, &agent.agent_id).await?;
        }
        let now = self.clock.now_ms();
        let prefix = match schedule.target {
            Target::Agent(_) => "manual",
            Target::Workflow(_) => "sched",
            Target::Report(_) => "report",
        };
        let fire = Fire {
            schedule_id: schedule.id.clone(),
            // Unique per manual run: a deterministic claim_id would collide for two
            // distinct runs in the same millisecond and the settle idempotency guard
            // would wrongly reject the second. The claim id doubles as the durable
            // run id, so uniqueness is what makes retries idempotent without
            // conflating independent runs.
            claim_id: format!(
                "{prefix}_{}_{}_{}",
                scope.project,
                schedule.id,
                self.ids.new_id("claim")
            ),
            scheduled_fire_at: now,
            trigger_kind: TriggerKind::Manual,
        };
        let mut trigger = self.trigger(
            &schedule,
            &fire,
            FireOutcome {
                run_id: None,
                outcome: TriggerOutcome::Pending,
                error: None,
            },
            now,
        );
        trigger.run_id = None;
        self.store
            .enqueue_manual(scope, &schedule, &fire, &trigger, now)
            .await?;
        self.execute_one(scope, Some(&fire.claim_id), now).await?;
        Ok(fire)
    }

    pub async fn runs_enabled(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<bool, PortError> {
        principal.require(EXECUTE_SCHEDULES)?;
        self.load(principal, scope, id, TargetAccess::Execute)
            .await?;
        Ok(self.scheduler.runs_enabled())
    }

    pub async fn triggers(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
        filter: &TriggerFilter,
    ) -> Result<Vec<HydratedTrigger>, PortError> {
        let schedule = self.trigger_schedule(principal, scope, id).await?;
        self.triggers_for_schedule(scope, &schedule, filter).await
    }

    pub(crate) async fn trigger_schedule(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<Schedule, PortError> {
        principal.require(READ_SCHEDULES)?;
        self.load(principal, scope, id, TargetAccess::Read).await
    }

    pub(crate) async fn triggers_for_schedule(
        &self,
        scope: &ProjectScope,
        schedule: &Schedule,
        filter: &TriggerFilter,
    ) -> Result<Vec<HydratedTrigger>, PortError> {
        let triggers = self.store.list_triggers_for_schedule(scope, schedule, filter).await?;
        let mut hydrated = Vec::with_capacity(triggers.len());
        for trigger in triggers {
            let run = match (&schedule.target, &trigger) {
                (
                    Target::Workflow(target),
                    Trigger {
                        outcome: TriggerOutcome::Published | TriggerOutcome::Succeeded,
                        run_id: Some(run_id),
                        ..
                    },
                ) => self.runs.get(scope, &target.workflow_id, run_id).await?,
                _ => None,
            };
            hydrated.push(HydratedTrigger { trigger, run });
        }
        Ok(hydrated)
    }

    pub async fn resume(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
    ) -> Result<(Schedule, Option<RunSummary>), PortError> {
        principal.require(EXECUTE_SCHEDULES)?;
        let current = self
            .load(principal, scope, id, TargetAccess::Execute)
            .await?;
        if current.status == Status::Active {
            return self.hydrate(scope, current).await;
        }
        ensure_not_completed(&current, "resume")?;
        let mut next = current.clone();
        let now = self.clock.now_ms();
        let (fire, completed) =
            following_fire(&next, now).map_err(|error| PortError::Internal(error.to_string()))?;
        if let Some(fire) = fire {
            next.next_fire_at = fire;
        }
        next.status = if completed {
            Status::Completed
        } else {
            Status::Active
        };
        next.updated_at = now;
        let updated = self.store.resume(scope, &current, &next).await?;
        self.hydrate(scope, updated).await
    }

    pub async fn dispatch_due(&self, scope: &ProjectScope) -> Result<usize, PortError> {
        let mut dispatched = 0;
        while let Some(pending) = self.claim_next(scope, None).await? {
            dispatched += usize::from(self.execute_pending(scope, pending).await?);
        }
        Ok(dispatched)
    }

    pub async fn claim_next(
        &self,
        scope: &ProjectScope,
        claim_id: Option<&str>,
    ) -> Result<Option<PendingFire>, PortError> {
        if claim_id.is_none() {
            self.store.enqueue_due(scope, self.clock.now_ms(), CLAIM_LIMIT).await?;
        }
        self.store.take_pending(scope, self.clock.now_ms(), claim_id).await
    }

    pub async fn execute_pending(
        &self,
        scope: &ProjectScope,
        pending: PendingFire,
    ) -> Result<bool, PortError> {
        let PendingFire {
            schedule,
            fire,
            mut trigger,
        } = pending;
        if schedule.owner.is_none() {
            let outcome = FireOutcome {
                run_id: None,
                outcome: TriggerOutcome::Failed,
                error: Some("Schedule needs an owner".to_owned()),
            };
            return self.store.finish_pending(scope, &trigger, outcome, self.clock.now_ms()).await;
        }
        let work = self.scheduler.fire(scope, &schedule, &fire);
        tokio::pin!(work);
        let mut renewal = tokio::time::interval(std::time::Duration::from_millis(
            u64::try_from(RECOVERY_LEASE_MS / 3)
                .map_err(|error| PortError::Internal(error.to_string()))?,
        ));
        renewal.tick().await;
        let outcome = loop {
            tokio::select! {
                outcome = &mut work => {
                    break outcome.unwrap_or_else(|error| FireOutcome {
                        run_id: None,
                        outcome: TriggerOutcome::Failed,
                        error: Some(error.to_string()),
                    });
                }
                _ = renewal.tick() => {
                    let now = self.clock.now_ms();
                    match self.store.renew_pending(scope, &trigger, now).await {
                        Ok(Some(renewed)) => {
                            trigger.actual_fire_at = renewed.actual_fire_at;
                        }
                        Ok(None) => {}
                        Err(error) => {
                            tracing::warn!(%error, "Could not renew schedule fire lease");
                        }
                    }
                }
            }
        };
        self.store
            .finish_pending(scope, &trigger, outcome, self.clock.now_ms())
            .await
    }

    async fn execute_one(
        &self,
        scope: &ProjectScope,
        claim_id: Option<&str>,
        now: i64,
    ) -> Result<bool, PortError> {
        let Some(pending) = self.store.take_pending(scope, now, claim_id).await? else {
            return Ok(false);
        };
        self.execute_pending(scope, pending).await
    }

    fn trigger(&self, schedule: &Schedule, fire: &Fire, outcome: FireOutcome, now: i64) -> Trigger {
        Trigger {
            id: self.ids.new_id("trigger_"),
            claim_id: fire.claim_id.clone(),
            schedule_id: schedule.id.clone(),
            org: schedule.org.clone(),
            project: schedule.project,
            run_id: Some(outcome.run_id.unwrap_or_else(|| fire.claim_id.clone())),
            scheduled_fire_at: fire.scheduled_fire_at,
            actual_fire_at: now,
            outcome: outcome.outcome,
            error: outcome.error,
            trigger_kind: Some(fire.trigger_kind),
            parent_trigger_id: None,
            metadata: None,
        }
    }

    async fn load(
        &self,
        principal: &Principal,
        scope: &ProjectScope,
        id: &str,
        access: TargetAccess,
    ) -> Result<Schedule, PortError> {
        let schedule = match self.store.get(scope, id).await? {
            Some(schedule) => Some(schedule),
            None => {
                let kind = if id.starts_with("schedule_") {
                    TargetKind::Workflow
                } else {
                    TargetKind::Agent
                };
                match Schedule::normalize_id(id, kind) {
                    Some(normalized) if normalized != id => {
                        self.store.get(scope, &normalized).await?
                    }
                    _ => None,
                }
            }
        };
        let Some(schedule) = schedule else {
            return Err(PortError::NotFound("Schedule not found".to_owned()));
        };
        if !self
            .catalog
            .authorize(
                scope,
                principal,
                schedule.target.kind(),
                schedule.target.id(),
                access,
            )
            .await?
        {
            return Err(PortError::NotFound("Schedule not found".to_owned()));
        }
        if access == TargetAccess::Execute {
            let owner = schedule.owner.as_deref().ok_or_else(|| PortError::Forbidden("Schedule needs an owner".to_owned()))?;
            if owner != principal.user && !principal.admin {
                return Err(PortError::NotFound("Schedule not found".to_owned()));
            }
        }
        Ok(schedule)
    }
}

fn ensure_resource(principal: &Principal, target: &Target) -> Result<(), PortError> {
    match (principal.resource_id.as_deref(), target.resource_id()) {
        (Some(authenticated), Some(requested)) if authenticated != requested => {
            Err(PortError::Forbidden(
                "Access denied: resourceId does not match the authenticated resource".to_owned(),
            ))
        }
        _ => Ok(()),
    }
}

fn validate_target(target: &Target) -> Result<(), PortError> {
    match target {
        Target::Agent(agent) if agent.thread_id.is_some() && agent.resource_id.is_none() => {
            Err(PortError::Invalid(
                "schedules.create requires `resourceId` when `threadId` is set.".to_owned(),
            ))
        }
        Target::Agent(agent) if agent.thread_id.is_none() => {
            let mut offenders = Vec::new();
            if agent.signal_type.is_some() {
                offenders.push("signalType");
            }
            if agent.if_active.is_some() {
                offenders.push("ifActive");
            }
            if agent.if_idle.is_some() {
                offenders.push("ifIdle");
            }
            if agent.resource_id.is_some() {
                offenders.push("resourceId");
            }
            if offenders.is_empty() {
                Ok(())
            } else {
                Err(PortError::Invalid(format!(
                    "schedules.create: {} require a threadId.",
                    offenders.join(", ")
                )))
            }
        }
        _ => Ok(()),
    }
}

fn ensure_not_completed(schedule: &Schedule, action: &str) -> Result<(), PortError> {
    if schedule.status == Status::Completed {
        Err(PortError::Conflict(format!(
            "schedules.{}: schedule \"{}\" is completed and can no longer be {}.",
            if action == "pause" { "pause" } else { "resume" },
            schedule.id,
            action
        )))
    } else {
        Ok(())
    }
}

fn apply_patch(
    current: Schedule,
    patch: UpdateSchedule,
    now: i64,
) -> Result<(Schedule, bool, bool), PortError> {
    let mut next = current.clone();
    let previous_status = next.status;
    let one_off = matches!(next.timing, Timing::RunAt(_));
    let run_at_provided = patch.run_at.is_some();
    let end_at_provided = patch.end_at.is_some();
    if one_off && (patch.cron.is_some() || patch.end_at.is_some()) {
        return Err(invalid_update(
            "`cron` and `endAt` cannot be set on a one-off (`runAt`) schedule.",
        ));
    }
    if !one_off && patch.run_at.is_some() {
        return Err(invalid_update(
            "`runAt` can only be set on a one-off schedule.",
        ));
    }
    let timing_changed = if one_off {
        patch.run_at.is_some_and(|run_at| {
            Some(run_at)
                != match next.timing {
                    Timing::RunAt(current) => Some(current),
                    _ => None,
                }
        })
    } else {
        patch.cron.is_some() || patch.timezone.is_some() || patch.end_at.is_some()
    };
    if previous_status == Status::Completed && patch.status.is_some() && !timing_changed {
        let action = if patch.status == Some(Status::Paused) {
            "pause"
        } else {
            "resume"
        };
        let gerund = if action == "pause" {
            "paused"
        } else {
            "resumed"
        };
        return Err(PortError::Conflict(format!(
            "schedules.{action}: schedule \"{}\" is completed and can no longer be {gerund}.",
            next.id
        )));
    }
    if let Some(cron) = patch.cron {
        next.timing = Timing::Cron(cron);
    }
    if let Some(run_at) = patch.run_at {
        next.timing = Timing::RunAt(run_at);
    }
    if let Some(end_at) = patch.end_at {
        next.end_at = end_at;
    }
    if let Some(timezone) = patch.timezone {
        if one_off {
            validate_timezone(timezone.as_deref()).map_err(|error| invalid_update(&error.to_string()))?;
        }
        next.timezone = timezone;
    }
    if let Some(metadata) = patch.metadata {
        next.metadata = Some(metadata);
    }
    if let Some(status) = patch.status {
        if status == Status::Completed {
            return Err(PortError::Invalid("Invalid status".to_owned()));
        }
        next.status = if previous_status == Status::Completed && !timing_changed {
            Status::Completed
        } else {
            status
        };
    } else if previous_status == Status::Completed && timing_changed {
        next.status = Status::Active;
    }
    next.target = apply_target_update(current.target, patch.target)?;
    if run_at_provided && matches!(next.timing, Timing::RunAt(run_at) if run_at <= now) {
        return Err(invalid_update(
            "`runAt` must be a valid date or ms epoch timestamp.",
        ));
    }
    if end_at_provided && next.end_at.is_some_and(|end| end <= now) {
        return Err(invalid_update(
            "`endAt` must be a valid timestamp in the future.",
        ));
    }
    if timing_changed || (next.status == Status::Active && previous_status != Status::Active) {
        if let Timing::Cron(cron) = &next.timing {
            crate::cadence::validate_cron(cron, next.timezone.as_deref())
                .map_err(|error| invalid_update(&error.to_string()))?;
        }
    }
    let resuming = next.status == Status::Active && previous_status != Status::Active;
    Ok((next, timing_changed, resuming))
}

fn invalid_update(message: &str) -> PortError {
    PortError::Invalid(format!("schedules.update: {message}"))
}

fn apply_target_update(
    current: crate::Target,
    update: Option<crate::TargetUpdate>,
) -> Result<crate::Target, PortError> {
    let Some(update) = update else {
        return Ok(current);
    };
    let mut next = current;
    match &mut next {
        crate::Target::Report(_) => return Err(invalid_update("Report targets cannot be changed.")),
        crate::Target::Agent(agent) => {
            if update.input_data.is_some()
                || update.initial_state.is_some()
                || update.request_context.is_some()
            {
                return Err(PortError::Invalid(
                    "SCHEDULES_INVALID_AGENT_PATCH".to_owned(),
                ));
            }
            if update.thread_id.is_some() || update.resource_id.is_some() {
                return Err(invalid_update(
                    "`threadId` and `resourceId` cannot be changed on an agent schedule.",
                ));
            }
            if agent.thread_id.is_none() {
                let mut offenders = Vec::new();
                if update.signal_type.is_some() {
                    offenders.push("signalType");
                }
                if update.if_active.is_some() {
                    offenders.push("ifActive");
                }
                if update.if_idle.is_some() {
                    offenders.push("ifIdle");
                }
                if !offenders.is_empty() {
                    return Err(invalid_update(&format!(
                        "{} require a threadId.",
                        offenders.join(", ")
                    )));
                }
            }
            if let Some(prompt) = update.prompt {
                agent.prompt = prompt;
            }
            if let Some(name) = update.name {
                agent.name = name;
            }
            if let Some(signal_type) = update.signal_type {
                agent.signal_type = Some(signal_type);
            }
            if let Some(tag_name) = update.tag_name {
                agent.tag_name = tag_name;
            }
            if let Some(attributes) = update.attributes {
                agent.attributes = Some(attributes);
            }
            if let Some(if_active) = update.if_active {
                agent.if_active = Some(if_active);
            }
            if let Some(if_idle) = update.if_idle {
                agent.if_idle = Some(if_idle);
            }
            if let Some(provider_options) = update.provider_options {
                agent.provider_options = Some(provider_options);
            }
        }
        crate::Target::Workflow(workflow) => {
            if update.prompt.is_some()
                || update.name.is_some()
                || update.signal_type.is_some()
                || update.tag_name.is_some()
                || update.attributes.is_some()
                || update.if_active.is_some()
                || update.if_idle.is_some()
                || update.provider_options.is_some()
            {
                return Err(invalid_update(
                    "agent-only fields only apply to agent schedules.",
                ));
            }
            if let Some(input_data) = update.input_data {
                workflow.input_data = Some(input_data);
            }
            if let Some(initial_state) = update.initial_state {
                workflow.initial_state = Some(initial_state);
            }
            if let Some(request_context) = update.request_context {
                workflow.request_context = Some(request_context);
            }
            if let Some(resource_id) = update.resource_id {
                workflow.resource_id = resource_id;
            }
        }
    }
    Ok(next)
}
