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
    pub fn is_empty(&self) -> bool {
        self.frame.is_empty()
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
        assert!(MAX_IDLE_FRAMES < MAX_POOL_CAPACITY);
        if capacity == 0 || capacity > MAX_POOL_CAPACITY {
            return Err("frame pool capacity exceeds limit".to_owned());
        }
        let reserved = if capacity > MAX_IDLE_FRAMES {
            MAX_IDLE_FRAMES
        } else {
            capacity
        };
        let frames = Vec::with_capacity(reserved);
        Ok(Self {
            frames,
            slots,
            capacity,
            available: capacity,
            identity: Rc::new(()),
        })
    }

    pub fn take(&mut self) -> Result<FrameLease, String> {
        assert!(self.available <= self.capacity);
        assert!(self.frames.len() <= MAX_IDLE_FRAMES);
        let remaining = self
            .available
            .checked_sub(1)
            .ok_or_else(|| "frame pool exhausted".to_owned())?;
        let mut frame = match self.frames.pop() {
            Some(idle) => {
                assert_eq!(idle.len(), self.slots);
                idle
            }
            None => Frame::new(self.slots)?,
        };
        frame.reset();
        self.available = remaining;
        assert!(self.available < self.capacity);
        assert!(self.frames.len() <= MAX_IDLE_FRAMES);
        Ok(FrameLease {
            frame,
            pool: Rc::clone(&self.identity),
        })
    }

    pub fn release(&mut self, lease: FrameLease) -> Result<(), FrameLease> {
        assert!(self.available <= self.capacity);
        assert!(self.frames.len() <= MAX_IDLE_FRAMES);
        if !Rc::ptr_eq(&lease.pool, &self.identity) || lease.frame.len() != self.slots {
            assert!(self.available <= self.capacity);
            return Err(lease);
        }
        assert!(self.available < self.capacity);
        assert!(self.frames.len() <= MAX_IDLE_FRAMES);
        let next = match self.available.checked_add(1) {
            Some(count) if count <= self.capacity => count,
            Some(count) => {
                assert!(count <= self.capacity);
                count
            }
            None => return Err(lease),
        };
        let FrameLease { mut frame, pool: _ } = lease;
        frame.reset();
        self.available = next;
        if self.frames.len() < MAX_IDLE_FRAMES {
            assert!(self.frames.len() < MAX_IDLE_FRAMES);
            self.frames.push(frame);
        }
        assert!(self.available <= self.capacity);
        assert!(self.frames.len() <= MAX_IDLE_FRAMES);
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
