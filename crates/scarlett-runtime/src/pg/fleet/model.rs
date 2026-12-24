use scarlett_core::fleet::{BlockReason, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use thiserror::Error;

pub const DEFAULT_LEASE_MS: i64 = 30_000;
pub const MIN_LEASE_MS: i64 = 1_000;
pub const MAX_LEASE_MS: i64 = 3_600_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetPolicyRecord {
    pub policy: FleetPolicy,
    pub generation: i64,
    pub updated_by: String,
    pub reason: String,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntakePauseState {
    pub paused: bool,
    pub actor: Option<String>,
    pub reason: Option<String>,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct ReserveRequest<'a> {
    pub reservation_id: &'a str,
    pub work_id: &'a str,
    pub owner_id: &'a str,
    pub repo_id: &'a str,
    pub role: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub effort: Option<&'a str>,
    pub model_tier: ModelTier,
    pub resources: ResourceCharge,
    pub reserved_slots: u16,
    pub lease_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionQueuePosition {
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
    pub position: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservationFence {
    pub reservation_id: String,
    pub generation: i64,
    pub owner_id: String,
    pub work_id: String,
    pub repo_id: String,
    pub worker_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetReservation {
    pub fence: ReservationFence,
    pub role: String,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub model_tier: ModelTier,
    pub resources: ResourceCharge,
    pub reserved_slots: u16,
    pub lease_expires_at_ms: i64,
    pub state: ReservationState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReservationState {
    Reserved,
    Running,
    Expired,
    Completed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
pub enum ReserveOutcome {
    Granted(FleetReservation),
    Waiting(AdmissionQueuePosition),
    Rejected(BlockReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
pub enum PromotionOutcome {
    Promoted(FleetReservation),
    Rejected(BlockReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalOutcome {
    Succeeded,
    Failed,
    Cancelled,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetReceipt {
    pub fence: ReservationFence,
    pub state: ReservationState,
    pub outcome: TerminalOutcome,
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
}

impl FleetReceipt {
    pub fn identity_value(&self) -> serde_json::Value {
        let mut identity = serde_json::Map::new();
        identity.insert(
            "provider".to_owned(),
            serde_json::Value::String(self.provider.clone()),
        );
        identity.insert(
            "model".to_owned(),
            serde_json::Value::String(self.model.clone()),
        );
        if let Some(effort) = &self.effort {
            identity.insert(
                "effort".to_owned(),
                serde_json::Value::String(effort.clone()),
            );
        }
        serde_json::Value::Object(identity)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedWorker {
    pub worker_id: String,
    pub provider_run_id: Option<String>,
    pub work_id: Option<String>,
    pub owner_id: String,
    pub repo_id: String,
    pub role: String,
    pub model_tier: ModelTier,
    pub resources: ResourceCharge,
}

#[derive(Clone, Debug)]
pub struct ReconcileRequest<'a> {
    pub observation_id: &'a str,
    pub observed_at_ms: i64,
    pub complete: bool,
    pub workers: &'a [ObservedWorker],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileResult {
    pub accepted: bool,
    pub workers_seen: u16,
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockerCount {
    pub reason: BlockReason,
    pub count: u64,
}

pub type FleetThroughput = crate::fleet_metrics::FleetThroughput;

#[derive(Clone, Debug, PartialEq)]
pub struct FleetStatusSnapshot {
    pub observation_complete: bool,
    pub resource_usage: ResourceCharge,
    pub resource_budget: ResourceBudget,
    pub actual_running: u16,
    pub ledger_running: u16,
    pub reserved_slots: u16,
    pub parked: u64,
    pub drift: i64,
    pub oldest_queue_age_ms: Option<i64>,
    pub capacity: u16,
    pub available_slots: u16,
    pub blockers: Vec<BlockerCount>,
    pub running_auto: u16,
    pub running_sol_low: u16,
    pub reserved_auto: u16,
    pub reserved_sol_low: u16,
    pub sol_low_target_max: u16,
    pub sol_low_ratio_drift: i32,
    pub sol_low_auto_ratio: u16,
    pub throughput: FleetThroughput,
    pub policy_generation: i64,
    pub intake: IntakePauseState,
}

#[derive(Debug, Error)]
pub enum FleetError {
    #[error("invalid fleet schema")]
    InvalidSchema,
    #[error("invalid fleet identity or request")]
    InvalidRequest,
    #[error("fleet policy does not match the persisted global policy")]
    PolicyMismatch,
    #[error("fleet policy generation is stale")]
    StalePolicy,
    #[error("fleet reservation is missing or its owner/generation fence is stale")]
    StaleReservation,
    #[error("fleet reservation lease is invalid")]
    InvalidLease,
    #[error("fleet state violates its configured capacity, budget, or ratio")]
    InvalidState,
    #[error("fleet accounting exceeded its supported range")]
    AccountingOverflow,
    #[error("fleet database operation failed")]
    Database(#[from] sqlx::Error),
    #[error("fleet policy is invalid: {0}")]
    Core(#[from] scarlett_core::fleet::FleetError),
    #[error("fleet metrics operation failed")]
    Metrics(#[from] crate::fleet_metrics::FleetMetricsError),
}

pub(crate) fn model_tier_name(tier: ModelTier) -> &'static str {
    match tier {
        ModelTier::Auto => "auto",
        ModelTier::SolLow => "sol_low",
    }
}

pub(crate) fn parse_model_tier(value: &str) -> Result<ModelTier, FleetError> {
    match value {
        "auto" => Ok(ModelTier::Auto),
        "sol_low" => Ok(ModelTier::SolLow),
        _ => Err(FleetError::InvalidState),
    }
}

pub(crate) fn policy_from_values(
    global_cap: i16,
    ratio: i16,
    builds: i32,
    gpu_slots: i32,
    memory_bytes: u64,
    disk_bytes: u64,
) -> Result<FleetPolicy, FleetError> {
    let policy = FleetPolicy::new(
        u16::try_from(global_cap).map_err(|_| FleetError::InvalidState)?,
        u16::try_from(ratio).map_err(|_| FleetError::InvalidState)?,
        ResourceBudget {
            builds: u16::try_from(builds).map_err(|_| FleetError::InvalidState)?,
            gpu_slots: u16::try_from(gpu_slots).map_err(|_| FleetError::InvalidState)?,
            memory_bytes,
            disk_bytes,
        },
    )?;
    Ok(policy)
}
