/// Contract every verified domain engine must implement.
/// Pure, deterministic, zero-allocation, and `#![no_std]` compatible.
pub trait VerifiedStateMachine {
    type Command: Copy;
    type Reply: Copy;
    type Error: Copy;

    fn apply(&mut self, cmd: Self::Command) -> Result<Self::Reply, Self::Error>;
    fn check_invariant(&self) -> bool;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Empty,
    Queued,
    Running,
    Completed,
    Revoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobSlot {
    pub tenant_id: u16,
    pub status: JobStatus,
    pub fence: u64,
    pub idempotency_key: u64,
}

impl JobSlot {
    pub const EMPTY: Self = Self {
        tenant_id: 0,
        status: JobStatus::Empty,
        fence: 0,
        idempotency_key: 0,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlCmd {
    /// Submit a job for `tenant_id` with a client-supplied `idem_key`.
    Submit { tenant_id: u16, idem_key: u64 },
    /// Transition a queued job to Running (must match tenant).
    Start { tenant_id: u16, slot: u16 },
    /// Complete a running job (must present exact active `fence` and matching tenant).
    Complete {
        tenant_id: u16,
        slot: u16,
        fence: u64,
    },
    /// Force-revoke a queued or running job (must match tenant).
    Revoke { tenant_id: u16, slot: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlReply {
    pub slot: u16,
    pub fence: u64,
    pub deduplicated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlError {
    CapacityFull,
    InvalidSlot,
    TenantMismatch, // Cross-tenant access attempt (RBAC violation)
    InvalidTransition,
    StaleFence,
    FenceExhausted,
}

/// Multi-tenant platform control plane with fixed-capacity arena & built-in idempotency.
/// Zero heap allocations; deterministic lowest-free-slot allocation matches `specs/control_plane.qnt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlPlaneEngine<const SLOTS: usize> {
    slots: [JobSlot; SLOTS],
    global_fence: u64,
}

impl<const SLOTS: usize> ControlPlaneEngine<SLOTS> {
    pub const fn new() -> Self {
        Self {
            slots: [JobSlot::EMPTY; SLOTS],
            global_fence: 0,
        }
    }

    #[inline]
    pub const fn global_fence(&self) -> u64 {
        self.global_fence
    }

    #[inline]
    pub const fn slot(&self, idx: usize) -> Option<JobSlot> {
        if idx < SLOTS {
            Some(self.slots[idx])
        } else {
            None
        }
    }

    #[inline]
    pub const fn slots_all(&self) -> &[JobSlot; SLOTS] {
        &self.slots
    }
}

impl<const SLOTS: usize> Default for ControlPlaneEngine<SLOTS> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const SLOTS: usize> VerifiedStateMachine for ControlPlaneEngine<SLOTS> {
    type Command = ControlCmd;
    type Reply = ControlReply;
    type Error = ControlError;

    fn apply(&mut self, cmd: Self::Command) -> Result<Self::Reply, Self::Error> {
        match cmd {
            ControlCmd::Submit {
                tenant_id,
                idem_key,
            } => {
                // 1. Idempotency lookup: return existing (slot, fence) for duplicate (tenant, key)
                let mut i = 0;
                while i < SLOTS {
                    let s = self.slots[i];
                    if s.status != JobStatus::Empty
                        && s.tenant_id == tenant_id
                        && s.idempotency_key == idem_key
                    {
                        let slot_u16 = u16::try_from(i).map_err(|_| ControlError::InvalidSlot)?;
                        return Ok(ControlReply {
                            slot: slot_u16,
                            fence: s.fence,
                            deduplicated: true,
                        });
                    }
                    i += 1;
                }

                // 2. Deterministic lowest-free-slot allocation
                let mut free_idx = None;
                let mut j = 0;
                while j < SLOTS {
                    if self.slots[j].status == JobStatus::Empty {
                        free_idx = Some(j);
                        break;
                    }
                    j += 1;
                }
                let idx = free_idx.ok_or(ControlError::CapacityFull)?;
                let slot_u16 = u16::try_from(idx).map_err(|_| ControlError::InvalidSlot)?;
                let next_fence = self
                    .global_fence
                    .checked_add(1)
                    .ok_or(ControlError::FenceExhausted)?;

                self.global_fence = next_fence;
                self.slots[idx] = JobSlot {
                    tenant_id,
                    status: JobStatus::Queued,
                    fence: next_fence,
                    idempotency_key: idem_key,
                };
                Ok(ControlReply {
                    slot: slot_u16,
                    fence: next_fence,
                    deduplicated: false,
                })
            }

            ControlCmd::Start { tenant_id, slot } => {
                let idx = usize::from(slot);
                if idx >= SLOTS {
                    return Err(ControlError::InvalidSlot);
                }
                let job = &mut self.slots[idx];
                if job.status == JobStatus::Empty {
                    return Err(ControlError::InvalidTransition);
                }
                if job.tenant_id != tenant_id {
                    return Err(ControlError::TenantMismatch);
                }
                if job.status != JobStatus::Queued {
                    return Err(ControlError::InvalidTransition);
                }
                let next_fence = self
                    .global_fence
                    .checked_add(1)
                    .ok_or(ControlError::FenceExhausted)?;
                self.global_fence = next_fence;
                job.status = JobStatus::Running;
                job.fence = next_fence;
                Ok(ControlReply {
                    slot,
                    fence: next_fence,
                    deduplicated: false,
                })
            }

            ControlCmd::Complete {
                tenant_id,
                slot,
                fence,
            } => {
                let idx = usize::from(slot);
                if idx >= SLOTS {
                    return Err(ControlError::InvalidSlot);
                }
                let job = &mut self.slots[idx];
                if job.status != JobStatus::Running {
                    return Err(ControlError::InvalidTransition);
                }
                if job.tenant_id != tenant_id {
                    return Err(ControlError::TenantMismatch);
                }
                if job.fence != fence {
                    return Err(ControlError::StaleFence);
                }
                job.status = JobStatus::Completed;
                Ok(ControlReply {
                    slot,
                    fence: job.fence,
                    deduplicated: false,
                })
            }

            ControlCmd::Revoke { tenant_id, slot } => {
                let idx = usize::from(slot);
                if idx >= SLOTS {
                    return Err(ControlError::InvalidSlot);
                }
                let job = &mut self.slots[idx];
                if job.status != JobStatus::Running && job.status != JobStatus::Queued {
                    return Err(ControlError::InvalidTransition);
                }
                if job.tenant_id != tenant_id {
                    return Err(ControlError::TenantMismatch);
                }
                job.status = JobStatus::Revoked;
                Ok(ControlReply {
                    slot,
                    fence: job.fence,
                    deduplicated: false,
                })
            }
        }
    }

    fn check_invariant(&self) -> bool {
        let mut i = 0;
        while i < SLOTS {
            let s = self.slots[i];
            if s.status == JobStatus::Empty {
                if s.fence != 0 {
                    return false;
                }
            } else {
                if s.fence == 0 || s.fence > self.global_fence {
                    return false;
                }
                let mut k = i + 1;
                while k < SLOTS {
                    let other = self.slots[k];
                    if other.status != JobStatus::Empty
                        && other.tenant_id == s.tenant_id
                        && other.idempotency_key == s.idempotency_key
                    {
                        return false;
                    }
                    k += 1;
                }
            }
            i += 1;
        }
        true
    }
}
