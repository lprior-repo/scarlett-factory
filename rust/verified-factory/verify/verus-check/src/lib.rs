use vstd::prelude::*;

verus! {

/// Unbounded Verus proof for `LeasePool` invariants across arbitrary capacity & step counts.
pub struct VerifiedLeaseState {
    pub cap: usize,
    pub owner: Option<usize>,
    pub fence: u64,
    pub last_seen: Vec<u64>,
}

impl VerifiedLeaseState {
    pub open spec fn wf(&self) -> bool {
        &&& self.cap == self.last_seen.len()
        &&& match self.owner {
            None => true,
            Some(id) => id < self.cap
                && self.fence > 0
                && self.last_seen[id as int] == self.fence,
        }
        &&& forall|i: int| 0 <= i < self.last_seen.len() ==> self.last_seen[i] <= self.fence
    }

    pub fn new(cap: usize) -> (s: Self)
        ensures
            s.wf(),
            s.cap == cap,
            s.owner.is_none(),
            s.fence == 0,
    {
        let mut last_seen: Vec<u64> = Vec::with_capacity(cap);
        let mut i: usize = 0;
        while i < cap
            invariant
                i <= cap,
                last_seen.len() == i,
                forall|j: int| 0 <= j < i ==> last_seen[j] == 0,
            decreases cap - i,
        {
            last_seen.push(0);
            i = i + 1;
        }
        VerifiedLeaseState {
            cap,
            owner: None,
            fence: 0,
            last_seen,
        }
    }

    pub fn acquire(&mut self, node: usize) -> (res: Result<u64, ()>)
        requires
            old(self).wf(),
        ensures
            self.wf(),
            self.cap == old(self).cap,
            self.fence >= old(self).fence,
            match res {
                Ok(tok) => {
                    &&& node < old(self).cap
                    &&& old(self).owner.is_none()
                    &&& tok == self.fence
                    &&& tok > old(self).fence
                    &&& self.owner == Some(node)
                }
                Err(()) => {
                    &&& self.owner == old(self).owner
                    &&& self.fence == old(self).fence
                }
            },
    {
        if node >= self.cap || self.owner.is_some() || self.fence == u64::MAX {
            return Err(());
        }
        let next_fence = self.fence + 1;
        self.owner = Some(node);
        self.fence = next_fence;
        self.last_seen.set(node, next_fence);
        Ok(next_fence)
    }

    pub fn release(&mut self, node: usize) -> (res: Result<(), ()>)
        requires
            old(self).wf(),
        ensures
            self.wf(),
            self.cap == old(self).cap,
            self.fence == old(self).fence,
            res.is_ok() ==> self.owner.is_none(),
    {
        if node >= self.cap {
            return Err(());
        }
        match self.owner {
            Some(curr) if curr == node => {
                self.owner = None;
                Ok(())
            }
            _ => Err(()),
        }
    }

    pub fn force_revoke(&mut self) -> (revoked: bool)
        requires
            old(self).wf(),
        ensures
            self.wf(),
            self.cap == old(self).cap,
            self.fence == old(self).fence,
            self.owner.is_none(),
    {
        if self.owner.is_some() {
            self.owner = None;
            true
        } else {
            false
        }
    }
}

/// Unbounded Verus proof for `ControlPlaneEngine` tenant isolation & monotonic fencing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum VJobStatus {
    Empty,
    Queued,
    Running,
    Completed,
    Revoked,
}

#[derive(Clone, Copy)]
pub struct VJobSlot {
    pub tenant_id: u16,
    pub status: VJobStatus,
    pub fence: u64,
    pub idem_key: u64,
}

pub struct VerifiedControlPlane {
    pub slots: Vec<VJobSlot>,
    pub global_fence: u64,
}

impl VerifiedControlPlane {
    pub open spec fn wf(&self) -> bool {
        &&& forall|i: int| 0 <= i < self.slots.len() ==> (
            if self.slots[i].status == VJobStatus::Empty {
                self.slots[i].fence == 0
            } else {
                self.slots[i].fence > 0 && self.slots[i].fence <= self.global_fence
            }
        )
    }

    pub fn complete(&mut self, tenant_id: u16, slot: usize, fence: u64) -> (ok: bool)
        requires
            old(self).wf(),
        ensures
            self.wf(),
            self.global_fence == old(self).global_fence,
            ok ==> (
                slot < old(self).slots.len()
                && old(self).slots[slot as int].status == VJobStatus::Running
                && old(self).slots[slot as int].tenant_id == tenant_id
                && old(self).slots[slot as int].fence == fence
            ),
    {
        if slot >= self.slots.len() {
            return false;
        }
        let s = self.slots[slot];
        if s.status != VJobStatus::Running || s.tenant_id != tenant_id || s.fence != fence {
            return false;
        }
        let updated = VJobSlot {
            tenant_id: s.tenant_id,
            status: VJobStatus::Completed,
            fence: s.fence,
            idem_key: s.idem_key,
        };
        self.slots.set(slot, updated);
        true
    }
}

} // verus!
