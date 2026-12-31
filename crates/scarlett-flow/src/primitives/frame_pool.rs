#![forbid(unsafe_code)]

use std::rc::Rc;

use crate::frame::Frame;

const MAX_POOL_CAPACITY: usize = 4_096;
const MAX_IDLE_FRAMES: usize = 16;

#[derive(Debug)]
pub struct FrameLease {
    frame: Frame,
    pool: Rc<()>,
}

impl FrameLease {
    #[must_use]
    pub fn len(&self) -> usize {
        self.frame.len()
    }

    #[must_use]
    pub fn read(&self, slot: crate::ids::SlotId) -> Option<&crate::value::SlotCell> {
        self.frame.read(slot)
    }

    pub fn write(
        &mut self,
        slot: crate::ids::SlotId,
        cell: crate::value::SlotCell,
    ) -> Result<(), String> {
        self.frame.write(slot, cell)
    }
}

#[derive(Debug)]
pub struct FramePool {
    frames: Vec<Frame>,
    slots: usize,
    capacity: usize,
    available: usize,
    identity: Rc<()>,
}

impl FramePool {
    pub fn new(slots: usize, capacity: usize) -> Result<Self, String> {
        if capacity == 0 || capacity > MAX_POOL_CAPACITY {
            return Err("frame pool capacity exceeds limit".to_owned());
        }
        Ok(Self {
            frames: Vec::with_capacity(capacity.min(MAX_IDLE_FRAMES)),
            slots,
            capacity,
            available: capacity,
            identity: Rc::new(()),
        })
    }

    pub fn take(&mut self) -> Result<FrameLease, String> {
        let next = self
            .available
            .checked_sub(1)
            .ok_or_else(|| "frame pool exhausted".to_owned())?;
        let mut frame = match self.frames.pop() {
            Some(frame) => frame,
            None => Frame::new(self.slots)?,
        };
        frame.reset();
        self.available = next;
        Ok(FrameLease {
            frame,
            pool: Rc::clone(&self.identity),
        })
    }

    pub fn release(&mut self, lease: FrameLease) -> Result<(), FrameLease> {
        if !Rc::ptr_eq(&lease.pool, &self.identity) || lease.frame.len() != self.slots {
            return Err(lease);
        }
        let FrameLease { mut frame, pool: _ } = lease;
        frame.reset();
        self.available = self.available.saturating_add(1).min(self.capacity);
        if self.frames.len() < MAX_IDLE_FRAMES {
            self.frames.push(frame);
        }
        Ok(())
    }

    #[must_use]
    pub fn available(&self) -> usize {
        self.available
    }

    #[must_use]
    pub fn idle(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.available == 0
    }

    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }
}
