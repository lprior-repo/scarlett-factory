use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};
use std::sync::Arc;

use scarlett_durable::timer_queue::TimerQueue;
use scarlett_flow::{Event, State, ids::FiringId, limits::MAX_RUNNING_STEPS};
use serde_json::Value;
use sqlx::PgPool;
use tokio::time::Instant;
use uuid::Uuid;

use self::concurrency::{ConcurrencyController, ConcurrencyError, DispatchAction, RateLimiter};
use super::steps::{Job, Noop, Signals, StepInput, StepKind, results};
use super::store::{
    budget, controls, group, holds, host_chain, inbox,
    observability::Counters,
    rejections::{self, Rejection},
    runs, shard, timers,
    types::{Lease, Message, Save, Scope, ShardLease, StepKey},
    workspaces,
};

mod api;
mod children;
mod comparison;
mod scheduler_replay;
mod question_expiry;
pub mod concurrency;
pub mod policy;
mod receipt_schema;
mod recovery;
mod report;
mod service;
mod turn;
mod visualization;
pub(crate) mod wire;

pub use api::*;
pub use comparison::{compare_run, replay_run, replay_with_decisions};
pub use scheduler_replay::replay_scheduler;
pub use policy::*;
pub use receipt_schema::{post_receipt_migrations, upgrade_receipts};
pub use report::{inspect, inspect_execution};
pub use visualization::{preview, visualize};

#[cfg(test)]
mod receipt_schema_tests;
pub const ENGINE_VERSION: i32 = 1;
const BATCH: usize = 512;
const BATCH_I64: i64 = 512;
pub(super) const TIMER_QUEUE_CAPACITY: usize = 4096;
pub(super) const TIMER_FALLBACK: Duration = Duration::from_secs(5);
pub(super) const TTL: Duration = Duration::from_secs(30);
const TTL_MS: i64 = 30_000;
const _: () = assert!(TTL.as_millis() == 30_000 && TTL_MS == 30_000);

pub(super) struct Active {
    pub lease: Lease,
    pub project: String,
    pub state: State,
    pub context: Value,
    pub spaces: BTreeMap<u32, (String, String)>,
    pub acquiring: BTreeSet<u32>,
    pub readmit: bool,
    pub records_since_snapshot: usize,
    pub bytes_since_snapshot: usize,
}

#[derive(Default)]
pub(super) struct Ready {
    pub events: Vec<Event>,
    pub recheck: BTreeSet<(FiringId, u32)>,
    pub held: bool,
    pub released: bool,
    pub applied: Vec<i64>,
    pub rejected: Vec<Rejection>,
    pub completed: Vec<(StepKey, i64)>,
    pub fired: Vec<(i64, i32, String)>,
}

pub(super) struct Pending {
    pub active: Active,
    pub save: Save,
    pub local: Vec<(StepKey, Job)>,
}

#[derive(Default)]
struct Inputs {
    inbox: Vec<(String, Message)>,
    timers: Vec<(StepKey, String)>,
}

struct Partition {
    lease: ShardLease,
    renewed: Instant,
    timers: TimerQueue<Instant>,
    timer_poll: Instant,
    timer_refresh: bool,
    cold: BTreeMap<Uuid, Lease>,
    active: BTreeMap<Uuid, Active>,
    local: BTreeMap<Uuid, Vec<(StepKey, Event)>>,
}

pub trait Clock: Send + Sync {
    fn monotonic(&self) -> Instant;
    fn wall(&self) -> SystemTime;
}

struct SystemClock;

impl Clock for SystemClock {
    fn monotonic(&self) -> Instant { Instant::now() }
    fn wall(&self) -> SystemTime { SystemTime::now() }
}

pub struct Owner<P: Policy> {
    pool: PgPool,
    clock: Arc<dyn Clock>,
    owner: String,
    machine: String,
    policy: P,
    shards: BTreeMap<i16, Partition>,
    cursor: i16,
    recoveries: u8,
    counters: Counters,
    concurrency: Option<ConcurrencyController>,
    rate_limiter: Option<RateLimiter>,
}

impl<P: Policy> Owner<P> {
    pub fn new(pool: PgPool, owner: String, machine: String, policy: P) -> Self {
        assert!(!owner.trim().is_empty());
        assert!(!machine.trim().is_empty());
        let owner = Self {
            pool,
            clock: Arc::new(SystemClock),
            owner,
            machine,
            policy,
            shards: BTreeMap::new(),
            cursor: 0,
            recoveries: 0,
            counters: Counters::default(),
            concurrency: None,
            rate_limiter: None,
        };
        assert_eq!(owner.cursor, 0);
        assert!(owner.shards.is_empty());
        owner
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_concurrency(mut self, controller: ConcurrencyController) -> Self {
        self.concurrency = Some(controller);
        assert!(self.concurrency.is_some());
        assert!(!self.owner.trim().is_empty());
        self
    }

    pub fn with_rate_limiter(mut self, limiter: RateLimiter) -> Self {
        self.rate_limiter = Some(limiter);
        assert!(self.rate_limiter.is_some());
        assert!(!self.owner.trim().is_empty());
        self
    }

    pub fn check_concurrency(
        &mut self,
        key: &str,
        run_id: Uuid,
    ) -> Result<Vec<DispatchAction>, ConcurrencyError> {
        assert!(!key.is_empty());
        let actions = self
            .concurrency
            .as_mut()
            .map_or(Ok(Vec::new()), |controller| {
                controller.submit(run_token(run_id), key)
            });
        assert!(self.concurrency.is_some() || actions.as_ref().map_or(true, Vec::is_empty));
        actions
    }

    pub fn release_concurrency(&mut self, run_id: Uuid) -> Result<(), ConcurrencyError> {
        let released = self
            .concurrency
            .as_mut()
            .map_or(Ok(()), |controller| controller.complete(run_token(run_id)));
        assert!(self.concurrency.is_some() || released.is_ok());
        released
    }

    pub fn check_rate_limit(&mut self, key: &str) -> bool {
        assert!(!key.is_empty());
        let allowed = self
            .rate_limiter
            .as_mut()
            .map_or(true, |limiter| limiter.allow(key, self.clock.monotonic().into_std()));
        assert!(allowed || self.rate_limiter.is_some());
        allowed
    }

    pub fn counters(&self) -> &Counters {
        &self.counters
    }

    pub async fn claim(&mut self, id: i16) -> Result<bool, sqlx::Error> {
        assert!(!self.owner.trim().is_empty());
        let renewed = self.clock.monotonic();
        let Some(lease) =
            shard::claim(&self.pool, id, &self.owner, &[ENGINE_VERSION], TTL_MS).await?
        else {
            return Ok(false);
        };
        self.shards.remove(&id);
        let cold = match shard::live(&self.pool, &lease).await {
            Ok(runs) => runs.into_iter().map(|run| (run.run_id, run)).collect(),
            Err(error) => {
                self.release_entries(&[(lease.shard, lease.lease_no)])
                    .await?;
                return Err(error);
            }
        };
        let mut part = Partition {
            lease,
            renewed,
            timers: TimerQueue::with_capacity(TIMER_QUEUE_CAPACITY),
            timer_poll: self.clock.monotonic(),
            timer_refresh: false,
            cold,
            active: BTreeMap::new(),
            local: BTreeMap::new(),
        };
        match self.refill_timers(&mut part).await {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(error) => {
                self.release_entries(&[(part.lease.shard, part.lease.lease_no)])
                    .await?;
                return Err(error);
            }
        }
        self.shards.insert(id, part);
        assert!(self.shards.contains_key(&id));
        Ok(true)
    }

    pub async fn tick(&mut self) -> Result<usize, sqlx::Error> {
        self.tick_inner(false).await
    }

    pub(super) async fn tick_scheduled(&mut self) -> Result<usize, sqlx::Error> {
        self.tick_inner(true).await
    }

    async fn tick_inner(&mut self, scheduled: bool) -> Result<usize, sqlx::Error> {
        let mut remaining = BATCH;
        assert_eq!(remaining, BATCH);
        let mut saved = 0;
        let mut ids: Vec<_> = self.shards.keys().copied().collect();
        let split = ids.partition_point(|id| *id <= self.cursor);
        ids.rotate_left(split);
        for id in ids {
            let Some(mut part) = self.shards.remove(&id) else {
                continue;
            };
            self.cursor = id;
            let result = self.batch(&mut part, &mut remaining, scheduled).await;
            if !matches!(result, Ok((_, false))) {
                self.shards.insert(id, part);
            }
            saved += result?.0;
            if remaining == 0 {
                break;
            }
        }
        assert!(saved <= BATCH);
        assert!(remaining <= BATCH);
        Ok(saved)
    }

    async fn batch(
        &mut self,
        part: &mut Partition,
        remaining: &mut usize,
        scheduled: bool,
    ) -> Result<(usize, bool), sqlx::Error> {
        assert!(*remaining <= BATCH);
        let check_timers = if scheduled {
            let Some(check) = self.prepare_timers(part).await? else {
                return Ok((0, false));
            };
            check
        } else {
            true
        };
        let mut inputs = self.gather(part, *remaining, check_timers).await?;
        let requested = controls::pending(&self.pool, &part.lease, BATCH_I64).await?;
        for (run, _) in &requested {
            inputs.entry(*run).or_default();
        }
        if !controls::acknowledge(&self.pool, &part.lease, &requested).await? {
            return Ok((0, false));
        }
        let runs: Vec<Uuid> = inputs.keys().take(*remaining).copied().collect();
        let held = holds::among(&self.pool, &runs).await?;
        let mut views = BTreeMap::<String, PolicyView>::new();
        let mut pending = Vec::new();
        for (run, input) in inputs.into_iter().take(*remaining) {
            assert!(*remaining > 0);
            *remaining -= 1;
            if !part.renew_if_due(&self.pool, self.clock.as_ref()).await? {
                return Ok((0, false));
            }
            let Some(mut active) = self.load(part, run).await? else {
                part.local.remove(&run);
                continue;
            };
            if active.context.get("manifest_settings").is_some()
                && let Err(error) =
                    crate::api_runs::run_settings::resolve(&self.pool, active.lease.run_id).await
            {
                match error {
                    crate::api_runs::run_settings::RunSettingsError::Database(error) => {
                        return Err(error);
                    }
                    error => {
                        group::halt(&self.pool, &active.lease, &host_chain::failure(&error)).await?;
                        self.counters.refused(1);
                        part.local.remove(&run);
                        continue;
                    }
                }
            }
            let mut ready = match input
                .translate(
                    &self.pool,
                    &mut active,
                    part.local.get(&run).map(Vec::as_slice),
                )
                .await
            {
                Ok(ready) => ready,
                Err(sqlx::Error::Protocol(_)) => {
                    self.halt(&active.lease).await?;
                    part.local.remove(&run);
                    continue;
                }
                Err(error) => return Err(error),
            };
            ready.held = held.contains(&run);
            self.settle(part, run, active, ready, &mut views, &mut pending).await?;
        }
        let refresh_timers = pending.iter().any(|item| {
            !item.save.timers.is_empty()
                || item.save.finish.is_some()
                || item.save.restart.is_some()
        });
        let (saved, owned) = self.commit_pending(part, pending).await?;
        if !owned {
            return Ok((saved, false));
        }
        if scheduled && (check_timers || (saved > 0 && refresh_timers)) {
            if !self.refill_timers(part).await? {
                return Ok((saved, false));
            }
        }
        if part.cold.is_empty() {
            children::pump(&self.pool, &part.lease).await?;
        }
        Ok((saved, true))
    }

    async fn gather(
        &self,
        part: &mut Partition,
        remaining: usize,
        check_timers: bool,
    ) -> Result<BTreeMap<Uuid, Inputs>, sqlx::Error> {
        let mut inputs = BTreeMap::<Uuid, Inputs>::new();
        for (run, key, msg) in inbox::gather_keyed(&self.pool, &part.lease, BATCH_I64).await? {
            inputs.entry(run).or_default().inbox.push((key, msg));
        }
        if check_timers {
            let due = timers::due(&self.pool, &part.lease, BATCH_I64).await?;
            for (key, kind) in due {
                inputs
                    .entry(key.run_id)
                    .or_default()
                    .timers
                    .push((key, kind));
            }
        }
        let again = part
            .active
            .iter()
            .filter(|(_, active)| active.readmit)
            .map(|(run, _)| run);
        for run in part
            .local
            .keys()
            .chain(part.cold.keys())
            .chain(again)
            .take(remaining)
        {
            inputs.entry(*run).or_default();
        }
        let fresh: Vec<_> = inputs
            .iter()
            .take(remaining)
            .filter(|(run, input)| {
                !part.active.contains_key(run)
                    && input.inbox.first().is_some_and(|(key, _)| key == "start")
            })
            .map(|(&run, _)| run)
            .collect();
        if !fresh.is_empty() {
            recovery::prefetch_starts(&self.pool, part, &fresh).await?;
        }
        Ok(inputs)
    }

    async fn prepare_timers(&self, part: &mut Partition) -> Result<Option<bool>, sqlx::Error> {
        let now = self.clock.monotonic();
        let due = part
            .timers
            .next_payload()
            .is_some_and(|deadline| *deadline <= now);
        let refresh =
            part.timer_refresh || due || (part.timers.is_empty() && now >= part.timer_poll);
        if refresh {
            if !self.refill_timers(part).await? {
                return Ok(None);
            }
        }
        let now = self.clock.monotonic();
        Ok(Some(
            part.timers
                .next_payload()
                .is_some_and(|deadline| *deadline <= now),
        ))
    }

    async fn refill_timers(&self, part: &mut Partition) -> Result<bool, sqlx::Error> {
        let Some(delays) = timers::delays(&self.pool, &part.lease, TIMER_QUEUE_CAPACITY).await?
        else {
            return Ok(false);
        };
        let now = self.clock.monotonic();
        let wall_now = self.clock.wall();
        let hints = timer_hints(delays, now, wall_now);
        part.timer_poll = next_timer_poll(&hints, now);
        part.timers = hints;
        part.timer_refresh = false;
        Ok(true)
    }

    async fn settle(
        &mut self,
        part: &mut Partition,
        run: Uuid,
        active: Active,
        mut ready: Ready,
        views: &mut BTreeMap<String, PolicyView>,
        pending: &mut Vec<Pending>,
    ) -> Result<(), sqlx::Error> {
        if ready.events.is_empty()
            && ready.recheck.is_empty()
            && !ready.released
            && !active.readmit
        {
            return self.idle(part, run, active, &ready).await;
        }
        self.ensure_view(views, &active.project).await?;
        let view = views
            .get_mut(active.project.as_str())
            .ok_or_else(|| sqlx::Error::Protocol("missing policy view".into()))?;
        let rejected = std::mem::take(&mut ready.rejected);
        let position = (active.lease.execution, active.lease.next_seq);
        let prepared =
            turn::prepare(active, ready, &self.policy, view, &self.machine).map(|mut item| {
                item.save.rejected = rejected;
                item
            });
        self.route(part, run, position, prepared, view, pending)
            .await
    }

    async fn idle(
        &self,
        part: &mut Partition,
        run: Uuid,
        active: Active,
        ready: &Ready,
    ) -> Result<(), sqlx::Error> {
        part.local.remove(&run);
        if ready.applied.is_empty()
            || acknowledge(
                &self.pool,
                &part.lease,
                &active.lease,
                &ready.applied,
                &ready.rejected,
                Vec::new(),
            )
            .await?
        {
            part.active.insert(run, active);
        }
        Ok(())
    }

    async fn ensure_view(
        &self,
        views: &mut BTreeMap<String, PolicyView>,
        project: &str,
    ) -> Result<(), sqlx::Error> {
        if views.contains_key(project) {
            return Ok(());
        }
        let remaining = budget::remaining(&self.pool, project)
            .await?
            .map_or(0, |balance| balance.max(0));
        views.insert(
            String::from(project),
            PolicyView {
                project: String::from(project),
                approved: true,
                remaining,
                capacity: MAX_RUNNING_STEPS,
            },
        );
        Ok(())
    }

    async fn route(
        &mut self,
        part: &mut Partition,
        run: Uuid,
        position: (i32, i64),
        prepared: Result<Pending, sqlx::Error>,
        view: &mut PolicyView,
        pending: &mut Vec<Pending>,
    ) -> Result<(), sqlx::Error> {
        match prepared {
            Ok(mut item) if item.save.records.is_empty() => {
                track_acquiring(&mut item.active, &item.save.scopes)?;
                if acknowledge(
                    &self.pool,
                    &part.lease,
                    &item.active.lease,
                    &item.save.applied,
                    &item.save.rejected,
                    item.save.scopes,
                )
                .await?
                {
                    part.active.insert(run, item.active);
                }
            }
            Ok(item) if (0..=view.remaining).contains(&item.save.reserve) => {
                view.remaining -= item.save.reserve;
                pending.push(item);
            }
            Ok(item) => {
                self.halt(&item.active.lease).await?;
                part.local.remove(&run);
            }
            Err(sqlx::Error::Protocol(_)) => {
                if let Some(lease) = runs::view(&self.pool, &part.lease, run).await?
                    && (lease.execution, lease.next_seq) == position
                {
                    self.halt(&lease).await?;
                }
                part.local.remove(&run);
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    async fn commit_pending(
        &mut self,
        part: &mut Partition,
        pending: Vec<Pending>,
    ) -> Result<(usize, bool), sqlx::Error> {
        let mut saved = 0;
        if !pending.is_empty() {
            let batch: Vec<_> = pending
                .iter()
                .map(|item| (&item.active.lease, &item.save))
                .collect();
            let result = group::commit(&self.pool, &batch).await?;
            saved = result.saved.len();
            assert!(saved <= pending.len());
            self.counters.committed_batch(
                result.commits,
                match u64::try_from(saved) {
                    Ok(v) => v,
                    Err(_) => u64::MAX,
                },
            );
            if saved != pending.len() {
                assert!(saved < pending.len());
                let refused = match u64::try_from(pending.len() - saved) {
                    Ok(v) => v,
                    Err(_) => u64::MAX,
                };
                self.counters.refused(refused);
            }
            if !result.stale.is_empty() {
                let mut tx = self.pool.begin().await?;
                if !shard::fence(&mut tx, &part.lease).await? {
                    tx.rollback().await?;
                    return Ok((saved, false));
                }
                tx.commit().await?;
            }
            for item in pending {
                let run = item.active.lease.run_id;
                if result.refresh.binary_search(&run).is_ok()
                    || result.stale.binary_search(&run).is_ok()
                {
                    continue;
                }
                part.local.remove(&run);
                if result.saved.binary_search(&run).is_ok() {
                    part.publish(item).await?;
                }
            }
        }
        Ok((saved, true))
    }

    async fn load(
        &mut self,
        part: &mut Partition,
        run: Uuid,
    ) -> Result<Option<Active>, sqlx::Error> {
        if let Some(active) = part.active.remove(&run) {
            return Ok(Some(active));
        }
        let lease = match part.cold.remove(&run) {
            Some(lease) => lease,
            None => {
                let Some(lease) = runs::view(&self.pool, &part.lease, run).await? else {
                    return Ok(None);
                };
                lease
            }
        };
        if lease.version != ENGINE_VERSION {
            self.counters.refused(1);
            return Ok(None);
        }
        assert_eq!(lease.version, ENGINE_VERSION);
        self.recoveries = (self.recoveries + 1) % 100;
        let loaded = recovery::load(&self.pool, lease, self.recoveries == 0).await?;
        if let Some(active) = &loaded {
            assert_eq!(active.lease.version, ENGINE_VERSION);
        }
        Ok(loaded)
    }

    async fn halt(&self, lease: &Lease) -> Result<(), sqlx::Error> {
        group::halt(&self.pool, lease, &host_chain::reason("invalid workflow turn")).await?;
        self.counters.refused(1);
        Ok(())
    }
}

impl Inputs {
    async fn translate(
        self,
        pool: &PgPool,
        active: &mut Active,
        local: Option<&[(StepKey, Event)]>,
    ) -> Result<Ready, sqlx::Error> {
        let mut ready = Ready::default();
        let messages = if self.inbox.len() == 100 {
            inbox::full_page(pool, &active.lease).await?
        } else {
            self.inbox
        };
        for (key, msg) in messages {
            if key.starts_with("scope:") && !current_scope(pool, &active.lease, &key, &msg).await? {
                ready.applied.push(msg.id);
                continue;
            }
            if let Err(error) = wire::inbox(active, &key, &msg, &mut ready) {
                let Ok(execution) = u32::try_from(active.lease.execution) else {
                    return Err(error.into());
                };
                let Some(reason) = wire::external_rejection(&key, execution) else {
                    return Err(error.into());
                };
                ready.rejected.push(Rejection { key, reason });
                ready.applied.push(msg.id);
            }
        }
        let mut settled = BTreeSet::new();
        for event in &ready.events {
            if let Event::Finished {
                firing, attempt, ..
            } = event
            {
                settled.insert((i64::from(firing.get()), i64::from(*attempt)));
            }
        }
        for (key, kind) in self.timers {
            if current(active, key) && settled.insert((key.firing, i64::from(key.attempt))) {
                if kind != "timeout" || !question_expiry::apply(pool, active, key, &mut ready).await? {
                    wire::timer(key, kind, &mut ready)?;
                }
            }
        }
        if let Some(local) = local {
            for (key, event) in local {
                if current(active, *key) && settled.insert((key.firing, i64::from(key.attempt))) {
                    ready.events.push(event.to_owned());
                    ready.completed.push((*key, 0));
                }
            }
        }
        assert!(ready.applied.iter().all(|id| *id > 0));
        Ok(ready)
    }
}

async fn current_scope(
    pool: &PgPool,
    lease: &Lease,
    key: &str,
    message: &Message,
) -> Result<bool, sqlx::Error> {
    #[derive(serde::Deserialize)]
    struct Receipt<'a> {
        state: &'a str,
        scope: i32,
        execution: i32,
        instance: i32,
        machine: String,
        sandbox_ref: Option<String>,
    }

    let invalid = || sqlx::Error::Protocol("invalid scope receipt".into());
    let receipt: Receipt<'_> = serde_json::from_str(&message.body).map_err(|_| invalid())?;
    assert!(!message.body.is_empty());
    if receipt.execution != lease.execution {
        return Ok(false);
    }
    let latest = sqlx::query_as::<_, (i32, String, Option<String>, Option<String>)>(
        "SELECT instance, state, machine, sandbox_ref FROM flow.scope
         WHERE run_id=$1 AND execution=$2 AND scope=$3 AND shard=$4
         ORDER BY instance DESC LIMIT 1",
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .bind(receipt.scope)
    .bind(lease.shard)
    .fetch_optional(pool)
    .await?;
    let Some((instance, state, machine, sandbox)) = latest else {
        return Ok(false);
    };
    assert!(!state.is_empty());
    if instance != receipt.instance || matches!(state.as_str(), "released" | "releasing") {
        return Ok(false);
    }
    match (state.as_str(), receipt.state) {
        ("held", "acquired")
            if machine.as_ref() == Some(&receipt.machine)
                && sandbox.is_some()
                && sandbox == receipt.sandbox_ref =>
        {
            Ok(true)
        }
        ("failed", "failed") => Ok(true),
        ("failed", "acquired") if !key.ends_with(":lost") => Ok(false),
        _ => Err(invalid()),
    }
}

fn run_token(run_id: Uuid) -> u64 {
    assert_eq!(run_id.as_bytes().len(), 16);
    let mut tail = [0u8; 8];
    tail.copy_from_slice(&run_id.as_bytes()[8..]);
    u64::from_be_bytes(tail)
}

fn next_timer_poll(timers: &TimerQueue<Instant>, now: Instant) -> Instant {
    timers
        .next_payload()
        .copied()
        .unwrap_or(now + TIMER_FALLBACK)
}

fn timer_hints(delays: Vec<i64>, now: Instant, wall_now: SystemTime) -> TimerQueue<Instant> {
    let mut hints = TimerQueue::with_capacity(TIMER_QUEUE_CAPACITY);
    for delay in delays {
        let millis = u64::try_from(delay.max(0)).unwrap_or(u64::MAX);
        let delay = Duration::from_millis(millis);
        let Some(deadline) = now.checked_add(delay) else {
            break;
        };
        let Some(key) = wall_now.checked_add(delay) else {
            break;
        };
        if !hints.try_sleep_until(key, deadline) {
            break;
        }
    }
    hints
}

fn current(active: &Active, key: StepKey) -> bool {
    key.run_id == active.lease.run_id
        && key.execution == active.lease.execution
        && u32::try_from(key.firing)
            .ok()
            .and_then(|id| active.state.attempt(FiringId::new(id)))
            .is_some_and(|(_, attempt)| i32::try_from(attempt) == Ok(key.attempt))
}

impl Partition {
    async fn publish(&mut self, item: Pending) -> Result<(), sqlx::Error> {
        let Pending {
            mut active,
            save,
            local,
        } = item;
        if save.finish.is_some() || save.restart.is_some() {
            return Ok(());
        }
        assert!(!save.records.is_empty());
        track_acquiring(&mut active, &save.scopes)?;
        let record_count = i64::try_from(save.records.len())
            .map_err(|_| sqlx::Error::Protocol("workflow sequence overflow".into()))?;
        active.lease.next_seq = active
            .lease
            .next_seq
            .checked_add(record_count)
            .ok_or_else(|| sqlx::Error::Protocol("workflow sequence overflow".into()))?;
        let run = active.lease.run_id;
        if !local.is_empty() {
            let mut receipts = Vec::with_capacity(local.len());
            for (key, job) in local {
                if job.kind != Noop::NAME || !current(&active, key) {
                    return Err(sqlx::Error::Protocol("invalid owner dispatch".into()));
                }
                let firing = FiringId::new(
                    u32::try_from(key.firing)
                        .map_err(|_| sqlx::Error::Protocol("invalid owner dispatch".into()))?,
                );
                let attempt = u32::try_from(key.attempt)
                    .map_err(|_| sqlx::Error::Protocol("invalid owner dispatch".into()))?;
                let input = StepInput {
                    key,
                    job,
                    claim_no: 0,
                };
                let outcome = results::accept(Noop.run(input, Signals::default()).await);
                receipts.push((
                    key,
                    Event::Finished {
                        firing,
                        attempt,
                        outcome,
                    },
                ));
            }
            self.local.insert(run, receipts);
        }
        self.active.insert(run, active);
        Ok(())
    }
}

fn track_acquiring(active: &mut Active, scopes: &[Scope]) -> Result<(), sqlx::Error> {
    for row in scopes.iter().filter(|row| row.state == "acquiring") {
        let scope = u32::try_from(row.id)
            .map_err(|_| sqlx::Error::Protocol("invalid workspace scope".into()))?;
        active.acquiring.insert(scope);
    }
    Ok(())
}

async fn acknowledge(
    pool: &PgPool,
    authority: &ShardLease,
    lease: &Lease,
    ids: &[i64],
    rejected: &[Rejection],
    scopes: Vec<Scope>,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, authority).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let count = sqlx::query(
        "WITH live AS (
             SELECT run_id FROM flow.run WHERE run_id=$1 AND shard=$2 AND execution=$3
               AND next_seq=$4 AND status IN ('running','waiting-budget') AND engine_version=$5 AND graph_digest=$6
             FOR NO KEY UPDATE
         )
         UPDATE flow.inbox i SET applied_at=clock_timestamp() FROM live
         WHERE i.run_id=live.run_id AND i.shard=$2 AND i.applied_at IS NULL AND i.inbox_id=ANY($7)",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(lease.execution)
    .bind(lease.next_seq)
    .bind(lease.version)
    .bind(&lease.digest)
    .bind(ids)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let expected = match u64::try_from(ids.len()) {
        Ok(v) => v,
        Err(_) => u64::MAX,
    };
    if count == expected {
        rejections::record_in(&mut tx, lease.run_id, lease.execution, rejected).await?;
    }
    if count != expected
        || (!scopes.is_empty() && !workspaces::reserve_pending(&mut tx, lease, scopes).await?)
        || !shard::fence(&mut tx, authority).await?
    {
        tx.rollback().await?;
        return Ok(false);
    }
    assert_eq!(count, expected);
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::flow::owner::concurrency::ConcurrencyStrategy;

    #[test]
    fn populated_queue_poll_uses_earliest_hint_and_empty_queue_is_bounded() {
        let now = Instant::now();
        let mut timers = TimerQueue::new();
        assert_eq!(next_timer_poll(&timers, now), now + TIMER_FALLBACK);
        let earliest = now + Duration::from_secs(30);
        assert!(timers.try_sleep_until(SystemTime::UNIX_EPOCH, earliest));
        assert!(timers.try_sleep_until(
            SystemTime::UNIX_EPOCH + Duration::from_secs(1),
            now + Duration::from_secs(60)
        ));
        assert_eq!(next_timer_poll(&timers, now), earliest);
    }

    #[test]
    fn hints_use_the_post_fetch_clocks_and_wall_clock_keys() {
        let now = Instant::now();
        let wall_now = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let delay = Duration::from_millis(1500);
        let mut timers = timer_hints(vec![1500], now, wall_now);
        assert_eq!(timers.next_payload(), Some(&(now + delay)));
        assert_eq!(next_timer_poll(&timers, now), now + delay);
        assert!(
            timers
                .pop_ready(wall_now + delay - Duration::from_millis(1))
                .is_none()
        );
        let entry = timers
            .pop_ready(wall_now + delay)
            .expect("hint is ready at its wall-clock deadline");
        assert_eq!(entry.into_inner(), now + delay);
    }

    struct TestPolicy;

    impl Policy for TestPolicy {
        fn admit(&self, _view: &PolicyView, _request: &AdmitRequest) -> Reply {
            Reply::Later
        }

        fn route(&self, _view: &PolicyView, _request: &RouteRequest) -> Reply {
            Reply::Later
        }
    }

    #[tokio::test]
    async fn owner_supports_concurrency_and_rate_limiting() {
        let Ok(pool) = PgPool::connect_lazy("postgres://localhost/scarlett") else {
            panic!("connect_lazy failed");
        };
        let Ok(controller) = ConcurrencyController::new(1, ConcurrencyStrategy::CancelInProgress)
        else {
            panic!("ConcurrencyController::new failed");
        };
        let Ok(limiter) = RateLimiter::new(1, 1, Duration::from_secs(1)) else {
            panic!("RateLimiter::new failed");
        };
        let mut owner = Owner::new(pool, "owner".into(), "machine".into(), TestPolicy)
            .with_concurrency(controller)
            .with_rate_limiter(limiter);
        let run_id = Uuid::from_u128(1);

        let Ok(actions) = owner.check_concurrency("key", run_id) else {
            panic!("check_concurrency failed");
        };
        assert!(matches!(actions.as_slice(), [DispatchAction::Start { .. }]));
        assert!(owner.check_rate_limit("key"));
        assert!(!owner.check_rate_limit("key"));
        assert!(owner.release_concurrency(run_id).is_ok());
    }
}
