use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelTier {
    Auto,
    SolLow,
    LocalGpu,
    Mid,
    Smart,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceCharge {
    pub builds: u16,
    pub gpu_slots: u16,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

impl ResourceCharge {
    pub const ZERO: Self = Self {
        builds: 0,
        gpu_slots: 0,
        memory_bytes: 0,
        disk_bytes: 0,
    };

    pub fn checked_mul(self, multiplier: u16) -> Option<Self> {
        Some(Self {
            builds: self.builds.checked_mul(multiplier)?,
            gpu_slots: self.gpu_slots.checked_mul(multiplier)?,
            memory_bytes: self.memory_bytes.checked_mul(u64::from(multiplier))?,
            disk_bytes: self.disk_bytes.checked_mul(u64::from(multiplier))?,
        })
    }
    pub fn checked_add(self, other: Self) -> Option<Self> {
        Some(Self {
            builds: self.builds.checked_add(other.builds)?,
            gpu_slots: self.gpu_slots.checked_add(other.gpu_slots)?,
            memory_bytes: self.memory_bytes.checked_add(other.memory_bytes)?,
            disk_bytes: self.disk_bytes.checked_add(other.disk_bytes)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceBudget {
    pub builds: u16,
    pub gpu_slots: u16,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
}

impl ResourceBudget {
    pub const UNLIMITED: Self = Self {
        builds: u16::MAX,
        gpu_slots: u16::MAX,
        memory_bytes: u64::MAX,
        disk_bytes: u64::MAX,
    };

    pub fn contains(self, usage: ResourceCharge) -> bool {
        usage.builds <= self.builds
            && usage.gpu_slots <= self.gpu_slots
            && usage.memory_bytes <= self.memory_bytes
            && usage.disk_bytes <= self.disk_bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FleetPolicy {
    pub global_cap: u16,
    pub sol_low_auto_ratio: u16,
    pub budgets: ResourceBudget,
}

impl FleetPolicy {
    pub const fn sol_low_capacity(&self, running_auto: u32) -> u32 {
        if self.sol_low_auto_ratio == 20 || self.sol_low_auto_ratio >= 99 {
            running_auto / self.sol_low_auto_ratio as u32
        } else {
            0
        }
    }

    pub const fn allows_sol_low(&self, running_auto: u32, active_sol_low: u32) -> bool {
        active_sol_low < self.sol_low_capacity(running_auto)
    }

    pub const fn allows_sol_low_with_reservations(
        &self,
        running_auto: u32,
        running_sol_low: u32,
        reserved_sol_low: u32,
    ) -> bool {
        match running_sol_low.checked_add(reserved_sol_low) {
            Some(active_sol_low) => self.allows_sol_low(running_auto, active_sol_low),
            None => false,
        }
    }

    pub fn remaining_capacity(&self, active_slots: u32) -> Result<u16, FleetError> {
        if active_slots > u32::from(self.global_cap) {
            return Err(FleetError::OverCapacity {
                used: active_slots,
                cap: self.global_cap,
            });
        }
        u16::try_from(u32::from(self.global_cap) - active_slots)
            .map_err(|_| FleetError::AccountingOverflow)
    }

    pub fn new(
        global_cap: u16,
        sol_low_auto_ratio: u16,
        budgets: ResourceBudget,
    ) -> Result<Self, FleetError> {
        if !(1..=400).contains(&global_cap) {
            return Err(FleetError::InvalidGlobalCap(global_cap));
        }
        if sol_low_auto_ratio != 20 && sol_low_auto_ratio < 99 {
            return Err(FleetError::InvalidAutoRatio(sol_low_auto_ratio));
        }
        Ok(Self {
            global_cap,
            sol_low_auto_ratio,
            budgets,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(u64);

impl Timestamp {
    pub const fn from_millis(value: u64) -> Self {
        Self(value)
    }

    pub const fn as_millis(self) -> u64 {
        self.0
    }
}

macro_rules! string_id {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn try_new(value: impl Into<String>) -> Result<Self, FleetError> {
                let value = value.into();
                if value.is_empty() {
                    return Err(FleetError::EmptyIdentity(stringify!($name)));
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

string_id!(WorkId);
string_id!(OwnerId);
string_id!(RepoId);
string_id!(Role);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkState {
    Ready,
    Blocked,
    Parked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItem {
    pub work_id: WorkId,
    pub owner_id: OwnerId,
    pub repo_id: RepoId,
    pub role: Role,
    pub created_at: Timestamp,
    pub requested_resources: ResourceCharge,
    pub model_tier: ModelTier,
    pub state: WorkState,
}

impl WorkItem {
    pub fn new(
        work_id: WorkId,
        owner_id: OwnerId,
        repo_id: RepoId,
        role: Role,
        created_at: Timestamp,
        requested_resources: ResourceCharge,
        model_tier: ModelTier,
    ) -> Self {
        Self {
            work_id,
            owner_id,
            repo_id,
            role,
            created_at,
            requested_resources,
            model_tier,
            state: WorkState::Ready,
        }
    }

    pub fn with_state(mut self, state: WorkState) -> Self {
        self.state = state;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerRecord {
    pub worker_id: String,
    pub owner_id: OwnerId,
    pub repo_id: RepoId,
    pub role: Role,
    pub model_tier: ModelTier,
    pub resources: ResourceCharge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservationRecord {
    pub reservation_id: String,
    pub owner_id: OwnerId,
    pub reserved_slots: u16,
    pub model_tier: ModelTier,
    pub resources: ResourceCharge,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepairAction {
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntakeState {
    Open,
    Frozen {
        reason: String,
        repairs: Vec<RepairAction>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetSnapshot {
    pub running: Vec<WorkerRecord>,
    pub reserved_slots: u16,
    pub reservations: Vec<ReservationRecord>,
    pub backlog: Vec<WorkItem>,
    pub intake: IntakeState,
    pub repo_cursor: Option<RepoId>,
    pub role_cursor: Option<Role>,
}

impl FleetSnapshot {
    pub fn new() -> Self {
        Self {
            running: Vec::new(),
            reserved_slots: 0,
            reservations: Vec::new(),
            backlog: Vec::new(),
            intake: IntakeState::Open,
            repo_cursor: None,
            role_cursor: None,
        }
    }
}

impl Default for FleetSnapshot {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum FleetError {
    #[error("global cap {0} is outside 1..=400")]
    InvalidGlobalCap(u16),
    #[error("unsupported Auto ratio {0}; use 20 or at least 99")]
    InvalidAutoRatio(u16),
    #[error("empty {0} identity")]
    EmptyIdentity(&'static str),
    #[error("fleet accounting overflow")]
    AccountingOverflow,
    #[error("duplicate active owner")]
    DuplicateOwner,
    #[error("active capacity {used} exceeds cap {cap}")]
    OverCapacity { used: u32, cap: u16 },
    #[error("existing resource usage exceeds configured budget")]
    ExistingResourceOverBudget,
    #[error("{0} reservation slots lack model and resource classification")]
    UnclassifiedReservations(u16),
}
