use crate::fleet_config::{FleetConfig, FleetConfigError, FleetLaneConfig};
use crate::fleet_pressure::{PressureMonitor, PressureSnapshot};
use scarlett_core::fleet::{ModelTier, ResourceCharge};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{FleetError, ReserveRequest};
mod grant;
mod snapshot;
mod partition;
pub use grant::{Execution, Grant};
pub use snapshot::project_snapshot;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ComputeProfile {
    toolchains: Vec<String>,
    vram_bytes: Option<i64>,
    price_microusd_per_second: Option<i64>,
    expected_duration_ms: i64,
    locality: String,
}

impl ComputeProfile {
    pub(crate) fn validate(&self) -> Result<(), FleetConfigError> {
        let invalid = |text: &str| text.trim().is_empty() || text.len() > 128 || text.chars().any(char::is_control);
        if self.toolchains.len() > 64 || self.toolchains.iter().any(|s| invalid(s))
            || self.vram_bytes.is_some_and(|n| n < 0) || invalid(&self.locality)
            || self.price_microusd_per_second.is_some_and(|n| !(0..=1_000_000_000).contains(&n))
            || !(1..=86_400_000).contains(&self.expected_duration_ms)
        {
            return Err(FleetConfigError::InvalidField("compute profile"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct Placement<'a> {
    pub org: &'a str,
    pub lane: &'a FleetLaneConfig,
    pub pressure: &'a PressureSnapshot,
    pub tier: &'a str,
}

#[derive(Debug, Serialize, Deserialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
struct Worker {
    worker_id: String,
    cpu_cores: i32,
    memory_bytes: i64,
    disk_bytes: i64,
    vram_bytes: Option<i64>,
    price: Option<i64>,
    duration: Option<i64>,
    available: bool,
    gpu_slots: i32,
    builds: i32,
    active: i64,
    capacity: i32,
    same_repo: bool,
    role_match: bool,
}

impl Worker {
    fn cost(&self) -> Option<i64> {
        self.price?.checked_mul(self.duration?)?.checked_add(999)?.checked_div(1000)
    }

    fn refusal(&self, need: ResourceCharge) -> Option<&'static str> {
        if !self.same_repo || !self.role_match { return Some("Repository or role is outside the worker's trust scope"); }
        if !self.available { return Some("Worker unavailable or pressure sample expired"); }
        if self.active >= i64::from(self.capacity) { return Some("Worker at its active-turn limit"); }
        if self.cpu_cores < 1 || self.builds < i32::from(need.builds) { return Some("Insufficient compiler capacity"); }
        if self.gpu_slots < i32::from(need.gpu_slots) { return Some("Insufficient GPU capacity"); }
        if i64::try_from(need.memory_bytes).map_or(true, |bytes| bytes > self.memory_bytes) { return Some("Insufficient available RAM"); }
        if i64::try_from(need.disk_bytes).map_or(true, |bytes| bytes > self.disk_bytes) { return Some("Insufficient available disk space"); }
        None
    }
}

fn rank(workers: &[Worker], need: ResourceCharge) -> Option<&Worker> {
    workers.iter().filter(|w| w.refusal(need).is_none()).min_by_key(|w| {
        (w.cost().unwrap_or(i64::MAX), w.duration.unwrap_or(i64::MAX), w.active, w.worker_id.as_str())
    })
}

pub async fn advertise(pool: &PgPool, org: &str, lane: &FleetLaneConfig, pressure: &PressureSnapshot,
                       config: &FleetConfig) -> Result<(), FleetError> {
    let profile = lane.compute.as_ref();
    let roles: Vec<_> = lane.routes().iter().map(|route| route.role()).collect();
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4096) as i32;
    let limits = config.policy().budgets;
    let cap = json!({"roles":roles, "repo":lane.repo_id(), "maxActive":lane.max_active(),
        "gpuSlots":lane.gpu_slots().min(limits.gpu_slots), "builds":limits.builds,
        "locality":profile.map_or("local", |p| &p.locality), "duration":profile.map(|p| p.expected_duration_ms)});
    let tools = profile.map_or(&[][..], |p| p.toolchains.as_slice());
    let ram = pressure.budget.memory_bytes.min(limits.memory_bytes);
    let disk = pressure.budget.disk_bytes.min(limits.disk_bytes);
    sqlx::query("INSERT INTO factory_scheduler_workers AS w
        (org_id,factory_project_id,worker_id,capabilities,toolchains,cpu_cores,memory_bytes,vram_bytes,
         disk_bytes,trust_scope,price_microusd_per_second,available)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'project checkout',$10,$11)
        ON CONFLICT (org_id,factory_project_id,worker_id) DO UPDATE SET
        capabilities=excluded.capabilities, toolchains=excluded.toolchains, cpu_cores=excluded.cpu_cores,
        memory_bytes=excluded.memory_bytes, vram_bytes=excluded.vram_bytes, disk_bytes=excluded.disk_bytes,
        price_microusd_per_second=excluded.price_microusd_per_second, available=excluded.available,
        generation=w.generation+CASE WHEN w.capabilities<>excluded.capabilities OR w.available<>excluded.available
        OR w.toolchains<>excluded.toolchains THEN 1 ELSE 0 END, last_seen_at=clock_timestamp()")
        .bind(org).bind(lane.project_id()).bind(lane.key()).bind(cap).bind(json!(tools)).bind(cpus)
        .bind(i64::try_from(ram).map_err(|_| FleetError::InvalidRequest)?).bind(profile.and_then(|p| p.vram_bytes))
        .bind(i64::try_from(disk).map_err(|_| FleetError::InvalidRequest)?)
        .bind(profile.and_then(|p| p.price_microusd_per_second)).bind(pressure.is_ready()).execute(pool).await?;
    Ok(())
}

pub async fn refresh(pool: &PgPool, config: &FleetConfig) -> Result<(), FleetError> {
    for lane in config.lanes() {
        let org: Option<String> = sqlx::query_scalar("SELECT org_id FROM projects WHERE id::text=$1 LIMIT 1")
            .bind(lane.project_id()).fetch_optional(pool).await?;
        let Some(org) = org else { continue };
        let monitor = PressureMonitor::new(lane.pressure().clone()).map_err(|_| FleetError::InvalidRequest)?;
        advertise(pool, &org, lane, &monitor.snapshot(std::time::Instant::now()), config).await?;
        partition::propose(pool, &org, lane).await?;
    }
    Ok(())
}

pub(super) async fn choose(tx: &mut Transaction<'_, Postgres>, placement: Placement<'_>,
                           request: &ReserveRequest<'_>) -> Result<bool, FleetError> {
    let lane = placement.lane;
    if lane.project_id() != request.project_id || lane.repo_id() != request.repo_id {
        return Err(FleetError::InvalidRequest);
    }
    let workers = sqlx::query_as::<_, Worker>("SELECT w.worker_id,w.cpu_cores,w.memory_bytes,w.disk_bytes,w.vram_bytes,
        w.price_microusd_per_second AS price,(w.capabilities->>'duration')::bigint AS duration,
        w.available AND w.last_seen_at > clock_timestamp()-interval '6 minutes' AS available,
        (w.capabilities->>'gpuSlots')::int AS gpu_slots,(w.capabilities->>'builds')::int AS builds,
        (w.capabilities->>'maxActive')::int AS capacity,w.capabilities->>'repo'=$3 AS same_repo,
        (w.capabilities->'roles') ? $4 AS role_match,
        (SELECT count(*) FROM factory_scheduler_decisions d JOIN scarlett_fleet_reservations r
         ON r.project_id=d.factory_project_id AND r.reservation_id=d.inputs->>'reservation'
         AND r.work_id=d.work_item_id AND r.status IN ('reserved','running')
         WHERE d.org_id=w.org_id AND d.factory_project_id=w.factory_project_id AND d.worker_id=w.worker_id) AS active
        FROM factory_scheduler_workers w WHERE w.org_id=$1 AND w.factory_project_id=$2
        ORDER BY (worker_id=$5) DESC,worker_id LIMIT 64 FOR SHARE OF w")
        .bind(placement.org).bind(request.project_id).bind(request.repo_id).bind(request.role).bind(lane.key())
        .fetch_all(&mut **tx).await?;
    let mut need = request.resources;
    if request.model_tier != ModelTier::LocalGpu { need.gpu_slots = 0; }
    let selected = rank(&workers, need);
    let local = workers.iter().find(|w| w.worker_id == lane.key()).ok_or(FleetError::InvalidState)?;
    let wait = if let Some(reason) = local.refusal(need) { Some(reason.to_owned()) }
        else if !placement.pressure.is_ready() { Some("Pressure data is stale".to_owned()) }
        else if let Some(worker) = selected.filter(|w| w.worker_id != lane.key()) {
            Some(format!("Lower-cost or earlier completion available on {}",worker.worker_id))
        } else { partition::place(tx, placement, request).await? };
    let inputs = json!({"workers":workers,"role":request.role,"reservation":request.reservation_id,
        "builds":need.builds,"gpuSlots":need.gpu_slots,"ram":need.memory_bytes,"disk":need.disk_bytes});
    sqlx::query("INSERT INTO factory_scheduler_decisions AS d
        (org_id,factory_project_id,decision_id,work_item_id,worker_id,feasible,reason,rank,inputs,expected_cost_microusd,expected_duration_ms)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
        ON CONFLICT(org_id,factory_project_id,work_item_id) DO UPDATE SET decision_id=excluded.decision_id,
        worker_id=excluded.worker_id,feasible=excluded.feasible,reason=excluded.reason,rank=excluded.rank,
        first_seen_at=CASE WHEN d.inputs->>'reservation'=excluded.inputs->>'reservation' THEN d.first_seen_at ELSE clock_timestamp() END,
        inputs=excluded.inputs,grant_id=NULL,created_at=clock_timestamp(),expected_cost_microusd=excluded.expected_cost_microusd,
        expected_duration_ms=excluded.expected_duration_ms")
        .bind(placement.org).bind(request.project_id).bind(Uuid::new_v4()).bind(request.work_id).bind(lane.key())
        .bind(wait.is_none()).bind(wait.as_deref().unwrap_or("Eligible; waiting for fleet admission"))
        .bind(wait.is_none().then_some(1_i32)).bind(inputs).bind(local.cost()).bind(local.duration)
        .execute(&mut **tx).await?;
    Ok(wait.is_none())
}

pub(super) async fn record(tx: &mut Transaction<'_, Postgres>, p: Placement<'_>, request: &ReserveRequest<'_>,
                           outcome: &super::ReserveOutcome) -> Result<(), FleetError> {
    let (placed, reason) = match outcome {
        super::ReserveOutcome::Granted(_) => (true,"Feasible; selected by estimated cost, completion time, load and worker ID".to_owned()),
        super::ReserveOutcome::Rejected(reason) => (false,format!("Admission refused: {reason:?}")),
        super::ReserveOutcome::Waiting(position) => (false,format!("Waiting for eligible fleet capacity; queue position {}",position.position)),
    };
    sqlx::query("UPDATE factory_scheduler_decisions SET feasible=$4,reason=$5,created_at=clock_timestamp()
        WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
        .bind(p.org).bind(request.project_id).bind(request.work_id).bind(placed).bind(&reason).execute(&mut **tx).await?;
    if placed {
        sqlx::query("UPDATE factory_scheduler_workers SET last_assigned_at=clock_timestamp()
            WHERE org_id=$1 AND factory_project_id=$2 AND worker_id=$3")
            .bind(p.org).bind(request.project_id).bind(p.lane.key()).execute(&mut **tx).await?;
    }
    Ok(())
}
